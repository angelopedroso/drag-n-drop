use std::{mem, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
use windows::Win32::{
    Globalization::{MultiByteToWideChar, CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS},
    System::Com::{IDataObject, IStream, STREAM_SEEK_SET, TYMED_HGLOBAL, TYMED_ISTREAM},
    UI::Shell::{DragQueryFileW, FD_ATTRIBUTES, FD_FILESIZE, FILEDESCRIPTORW, HDROP},
};

use super::{Formats, Medium, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use drag_n_drop::{application::ReceivedItem, domain::WebLink};

const GLOBAL: u32 = TYMED_HGLOBAL.0 as u32;
const STREAM: u32 = TYMED_ISTREAM.0 as u32;
const MAX_FILE: usize = 64 * 1024 * 1024;
const MAX_BATCH: usize = 128 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
const MAX_DESCRIPTORS: usize = 256;
const DIRECTORY_ATTRIBUTE: u32 = 0x10;

#[derive(Default)]
pub struct DropBatch {
    pub items: Vec<ReceivedItem>,
    pub skipped: usize,
}

pub fn read(data: &IDataObject, formats: Formats) -> DropBatch {
    let paths = file_paths(data);
    if !paths.is_empty() {
        return DropBatch {
            items: paths,
            skipped: 0,
        };
    }

    let links = links(data, formats);
    let virtual_files = virtual_files(data, formats, !links.is_empty());
    if !virtual_files.items.is_empty() {
        return virtual_files;
    }
    if let Some(image) = raw_image(data, formats) {
        return DropBatch {
            items: vec![image],
            skipped: 0,
        };
    }
    if !links.is_empty() {
        return DropBatch {
            items: links.into_iter().map(ReceivedItem::Link).collect(),
            skipped: 0,
        };
    }
    virtual_files
}

fn file_paths(data: &IDataObject) -> Vec<ReceivedItem> {
    let Some(medium) = Medium::read(data, CF_HDROP, -1, GLOBAL) else {
        return Vec::new();
    };
    let Some(handle) = medium.handle() else {
        return Vec::new();
    };
    let drop_handle = HDROP(handle.0);
    let count = unsafe { DragQueryFileW(drop_handle, u32::MAX, None) };
    (0..count)
        .filter_map(|index| {
            let length = unsafe { DragQueryFileW(drop_handle, index, None) } as usize;
            if length == 0 || length > 32_767 {
                return None;
            }
            let mut wide = vec![0; length + 1];
            let written = unsafe { DragQueryFileW(drop_handle, index, Some(&mut wide)) } as usize;
            (written == length).then(|| {
                let path = std::ffi::OsString::from_wide(&wide[..written]);
                ReceivedItem::Path(PathBuf::from(path))
            })
        })
        .collect()
}

#[derive(Debug)]
struct Descriptor {
    name: String,
    size: Option<u64>,
    directory: bool,
}

fn descriptors(bytes: &[u8]) -> Option<Vec<Descriptor>> {
    let count = read_u32(bytes, 0)? as usize;
    let size = mem::size_of::<FILEDESCRIPTORW>();
    let records = bytes.get(4..4 + count.checked_mul(size)?)?;
    if count == 0 || count > MAX_DESCRIPTORS {
        return None;
    }
    Some(
        records
            .chunks_exact(size)
            .map(|record| {
                // FILEGROUPDESCRIPTORW stores the descriptors inline following a DWORD count.
                let descriptor =
                    unsafe { ptr::read_unaligned(record.as_ptr().cast::<FILEDESCRIPTORW>()) };
                let name = descriptor.cFileName;
                let end = name
                    .iter()
                    .position(|&part| part == 0)
                    .unwrap_or(name.len());
                Descriptor {
                    name: String::from_utf16_lossy(&name[..end]),
                    size: (descriptor.dwFlags & FD_FILESIZE.0 as u32 != 0).then_some(
                        (u64::from(descriptor.nFileSizeHigh) << 32)
                            | u64::from(descriptor.nFileSizeLow),
                    ),
                    directory: descriptor.dwFlags & FD_ATTRIBUTES.0 as u32 != 0
                        && descriptor.dwFileAttributes & DIRECTORY_ATTRIBUTE != 0,
                }
            })
            .collect(),
    )
}

fn virtual_files(data: &IDataObject, formats: Formats, has_links: bool) -> DropBatch {
    let Some(medium) = Medium::read(data, formats.descriptor, -1, GLOBAL) else {
        return DropBatch::default();
    };
    let max_description_bytes = 4 + MAX_DESCRIPTORS * mem::size_of::<FILEDESCRIPTORW>() + 64;
    let Some(descriptors) = medium.bytes(max_description_bytes, descriptors) else {
        return DropBatch {
            items: Vec::new(),
            skipped: 1,
        };
    };
    if has_links
        && descriptors
            .iter()
            .all(|descriptor| descriptor.name.to_ascii_lowercase().ends_with(".url"))
    {
        return DropBatch::default();
    }
    let mut result = DropBatch::default();
    let mut remaining = MAX_BATCH;
    for (index, descriptor) in descriptors.into_iter().enumerate() {
        let limit = remaining.min(MAX_FILE);
        if descriptor.directory || descriptor.size.is_some_and(|size| size > limit as u64) {
            result.skipped += 1;
            continue;
        }
        let bytes = [STREAM | GLOBAL, STREAM, GLOBAL]
            .into_iter()
            .find_map(|medium| Medium::read(data, formats.contents, index as i32, medium))
            .and_then(|medium| contents(&medium, descriptor.size, limit));
        match bytes {
            Some(bytes) => {
                remaining -= bytes.len();
                result.items.push(ReceivedItem::File {
                    name: descriptor.name,
                    bytes,
                });
            }
            None => result.skipped += 1,
        }
    }
    result
}

fn contents(medium: &Medium, declared_size: Option<u64>, limit: usize) -> Option<Vec<u8>> {
    if medium.0.tymed == STREAM {
        let stream = unsafe { medium.0.u.pstm.as_ref() }?;
        let bytes = read_stream(stream, limit)?;
        if declared_size.is_some_and(|size| size != bytes.len() as u64) {
            return None;
        }
        return Some(bytes);
    }
    if declared_size == Some(0) {
        return Some(Vec::new());
    }
    medium.bytes(limit.saturating_add(64), |bytes| {
        let size = declared_size.map_or(bytes.len(), |size| size as usize);
        (size <= limit).then_some(())?;
        Some(bytes.get(..size)?.to_vec())
    })
}

fn read_stream(stream: &IStream, limit: usize) -> Option<Vec<u8>> {
    let _ = unsafe { stream.Seek(0, STREAM_SEEK_SET, None) };
    let mut output = Vec::new();
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let read_len = buffer.len().min(limit - output.len() + 1);
        let mut received = 0;
        let status = unsafe {
            stream.Read(
                buffer.as_mut_ptr().cast(),
                read_len as u32,
                Some(&mut received),
            )
        };
        let received = received as usize;
        if status.is_err() || received > read_len || received > limit - output.len() {
            return None;
        }
        output.extend_from_slice(&buffer[..received]);
        if received == 0 || status == windows::Win32::Foundation::S_FALSE {
            return Some(output);
        }
    }
}

fn links(data: &IDataObject, formats: Formats) -> Vec<WebLink> {
    if let Some(link) = text(data, formats.url, utf16).and_then(|value| WebLink::parse(&value)) {
        return vec![link];
    }
    if let Some(link) = text(data, formats.ansi_url, ansi).and_then(|value| WebLink::parse(&value))
    {
        return vec![link];
    }
    if let Some(text) = text(data, formats.uri_list, utf8) {
        let links: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .filter_map(WebLink::parse)
            .collect();
        if !links.is_empty() {
            return links;
        }
    }
    text(data, CF_UNICODETEXT, utf16)
        .and_then(|value| {
            value
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(WebLink::parse)
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default()
}

fn text(
    data: &IDataObject,
    id: u16,
    decode: impl FnOnce(&[u8]) -> Option<String>,
) -> Option<String> {
    Medium::read(data, id, -1, GLOBAL)?.bytes(MAX_TEXT, decode)
}

fn utf16(bytes: &[u8]) -> Option<String> {
    let (pairs, _) = bytes.as_chunks::<2>();
    let units: Vec<_> = pairs
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16(&units).ok()
}

fn utf8(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.split(|byte| *byte == 0).next()?;
    String::from_utf8(bytes.to_vec()).ok()
}

fn ansi(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.split(|byte| *byte == 0).next()?;
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    let length = unsafe { MultiByteToWideChar(CP_ACP, flags, bytes, None) };
    if length <= 0 {
        return None;
    }
    let mut wide = vec![0u16; length as usize];
    (unsafe { MultiByteToWideChar(CP_ACP, flags, bytes, Some(&mut wide)) } == length)
        .then_some(())?;
    String::from_utf16(&wide).ok()
}

fn raw_image(data: &IDataObject, formats: Formats) -> Option<ReceivedItem> {
    for id in [formats.png, formats.mime_png] {
        let Some(medium) = Medium::read(data, id, -1, GLOBAL) else {
            continue;
        };
        if let Some(bytes) = medium.bytes(MAX_FILE, |bytes| {
            bytes
                .starts_with(b"\x89PNG\r\n\x1a\n")
                .then(|| bytes.to_vec())
        }) {
            return Some(ReceivedItem::File {
                name: "Imagem.png".into(),
                bytes,
            });
        }
    }
    for id in [CF_DIBV5, CF_DIB] {
        let Some(medium) = Medium::read(data, id, -1, GLOBAL) else {
            continue;
        };
        if let Some(bytes) = medium.bytes(MAX_FILE, bitmap_file) {
            return Some(ReceivedItem::File {
                name: "Imagem.bmp".into(),
                bytes,
            });
        }
    }
    None
}

fn bitmap_file(dib: &[u8]) -> Option<Vec<u8>> {
    let header = read_u32(dib, 0)? as usize;
    if !matches!(header, 40 | 52 | 56 | 108 | 124) || dib.len() < header {
        return None;
    }
    let width = read_u32(dib, 4)? as i32;
    let height = (read_u32(dib, 8)? as i32).unsigned_abs() as usize;
    let depth = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?) as usize;
    let compression = read_u32(dib, 16)?;
    if width <= 0
        || height == 0
        || !matches!(depth, 1 | 4 | 8 | 16 | 24 | 32)
        || !matches!(compression, 0 | 3 | 6)
    {
        return None;
    }
    let masks = match (header, compression) {
        (40, 3) => 12,
        (40, 6) => 16,
        _ => 0,
    };
    let colors = read_u32(dib, 32)? as usize;
    let colors = if colors == 0 && depth <= 8 {
        1 << depth
    } else {
        colors
    };
    let offset = header
        .checked_add(masks)?
        .checked_add(colors.checked_mul(4)?)?;
    let stride = (width as usize)
        .checked_mul(depth)?
        .div_ceil(32)
        .checked_mul(4)?;
    let end = offset.checked_add(stride.checked_mul(height)?)?;
    if end > dib.len() {
        return None;
    }
    let mut file = Vec::with_capacity(14 + dib.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&((14 + offset) as u32).to_le_bytes());
    file.extend_from_slice(dib);
    Some(file)
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
