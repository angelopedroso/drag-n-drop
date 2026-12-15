use std::{mem::ManuallyDrop, os::windows::ffi::OsStrExt, path::PathBuf, ptr};
use windows::{
    core::{implement, Error, Result, HRESULT},
    Win32::{
        Foundation::{
            GlobalFree, BOOL, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
            DRAGDROP_S_USEDEFAULTCURSORS, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED,
            E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, OLE_E_ADVISENOTSUPPORTED, S_OK,
        },
        System::{
            Com::{
                IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
                DATADIR_GET, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
            },
            Memory::{GlobalAlloc, GMEM_MOVEABLE, GMEM_ZEROINIT},
            Ole::{
                DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY,
                DROPEFFECT_NONE,
            },
            SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS},
        },
        UI::Shell::SHCreateStdEnumFmtEtc,
    },
};

use super::{format, Formats, LockedGlobal, CF_HDROP, CF_UNICODETEXT};
use drag_n_drop::application::DragPayload;

const GLOBAL: u32 = TYMED_HGLOBAL.0 as u32;

#[derive(Debug, Eq, PartialEq)]
pub enum DragOutcome {
    Dropped,
    Cancelled,
}

pub fn start(payload: DragPayload, formats: Formats) -> Result<DragOutcome> {
    let data = data_object(payload, formats);
    let source: IDropSource = ShelfSource.into();
    let mut effect = DROPEFFECT_NONE;
    let result = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    result.ok()?;
    Ok(
        if result == DRAGDROP_S_DROP && effect.0 & DROPEFFECT_COPY.0 != 0 {
            DragOutcome::Dropped
        } else {
            DragOutcome::Cancelled
        },
    )
}

pub(super) fn data_object(payload: DragPayload, formats: Formats) -> IDataObject {
    let mut entries = vec![(CF_HDROP, file_drop_bytes(&payload.paths))];
    if formats.preferred_effect != 0 {
        entries.push((
            formats.preferred_effect,
            DROPEFFECT_COPY.0.to_le_bytes().to_vec(),
        ));
    }
    // A destination that only accepts text may still take a links-only selection.
    if payload.links.len() == payload.paths.len() && !payload.links.is_empty() {
        let urls: Vec<_> = payload.links.iter().map(|link| link.address()).collect();
        entries.push((CF_UNICODETEXT, utf16_bytes(&urls.join("\r\n"))));
        if formats.uri_list != 0 {
            entries.push((
                formats.uri_list,
                format!("{}\r\n\0", urls.join("\r\n")).into_bytes(),
            ));
        }
        if let [url] = urls.as_slice() {
            if formats.url != 0 {
                entries.push((formats.url, utf16_bytes(url)));
            }
            if formats.ansi_url != 0 && url.is_ascii() {
                entries.push((formats.ansi_url, format!("{url}\0").into_bytes()));
            }
        }
    }
    ShelfData { entries }.into()
}

#[implement(IDropSource)]
struct ShelfSource;

impl IDropSource_Impl for ShelfSource_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, buttons: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if !buttons.contains(MK_LBUTTON) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

#[implement(IDataObject)]
struct ShelfData {
    entries: Vec<(u16, Vec<u8>)>,
}

impl IDataObject_Impl for ShelfData_Impl {
    fn GetData(&self, requested: *const FORMATETC) -> Result<STGMEDIUM> {
        self.QueryGetData(requested).ok()?;
        let requested = unsafe { &*requested };
        let bytes = self
            .entries
            .iter()
            .find(|(id, _)| *id == requested.cfFormat)
            .map(|(_, bytes)| bytes)
            .ok_or_else(|| Error::from_hresult(DV_E_FORMATETC))?;
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) }?;
        let Some(lock) = LockedGlobal::new(handle) else {
            let _ = unsafe { GlobalFree(handle) };
            return Err(Error::from_hresult(E_OUTOFMEMORY));
        };
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), lock.pointer.cast(), bytes.len()) };
        drop(lock);
        Ok(STGMEDIUM {
            tymed: GLOBAL,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(Error::from_hresult(DV_E_TYMED))
    }

    fn QueryGetData(&self, requested: *const FORMATETC) -> HRESULT {
        let Some(requested) = (unsafe { requested.as_ref() }) else {
            return E_POINTER;
        };
        if requested.dwAspect != DVASPECT_CONTENT.0 {
            DV_E_DVASPECT
        } else if requested.lindex != -1 {
            DV_E_LINDEX
        } else if requested.tymed & GLOBAL == 0 {
            DV_E_TYMED
        } else if self.entries.iter().any(|(id, _)| *id == requested.cfFormat) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(&self, input: *const FORMATETC, output: *mut FORMATETC) -> HRESULT {
        let (Some(input), Some(output)) = (unsafe { input.as_ref() }, unsafe { output.as_mut() })
        else {
            return E_POINTER;
        };
        *output = FORMATETC {
            ptd: ptr::null_mut(),
            ..*input
        };
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        let formats: Vec<_> = self
            .entries
            .iter()
            .map(|(id, _)| format(*id, -1, GLOBAL))
            .collect();
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Option<&IAdviseSink>) -> Result<u32> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }
}

fn file_drop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&20u32.to_le_bytes()); // DROPFILES.pFiles
    bytes.extend_from_slice(&[0; 12]); // DROPFILES.pt and DROPFILES.fNC
    bytes.extend_from_slice(&1u32.to_le_bytes()); // DROPFILES.fWide
    for path in paths {
        bytes.extend(
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .flat_map(u16::to_le_bytes),
        );
    }
    bytes.extend_from_slice(&[0; 2]);
    bytes
}

fn utf16_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::{ole::incoming, wide};
    use drag_n_drop::{application::ReceivedItem, domain::WebLink};
    use std::{
        fs,
        time::{Duration, Instant},
    };
    use windows::Win32::{
        Foundation::POINTL,
        System::{
            Com::CoTaskMemFree,
            Ole::{IDropTarget, OleInitialize, OleUninitialize},
        },
        UI::Shell::{IShellFolder, SHBindToParent, SHParseDisplayName},
    };

    #[test]
    fn windows_ole_preserves_unicode_paths_and_exposes_links_as_text() {
        unsafe { OleInitialize(None).unwrap() };
        let formats = Formats::register();
        let paths = vec![
            PathBuf::from(r"C:\Arquivos\Foto – São Paulo.png"),
            PathBuf::from(r"C:\Pasta com espaço"),
        ];
        let data = data_object(
            DragPayload {
                paths: paths.clone(),
                links: vec![],
            },
            formats,
        );
        let items = incoming::read(&data, formats).items;
        let decoded: Vec<_> = items
            .into_iter()
            .map(|item| match item {
                ReceivedItem::Path(path) => path,
                _ => panic!("expected a Windows path"),
            })
            .collect();
        assert_eq!(decoded, paths);
        assert!(unsafe { data.EnumFormatEtc(DATADIR_GET.0 as u32) }.is_ok());
        let link = WebLink::parse("https://exemplo.org/ação").unwrap();
        let data = data_object(
            DragPayload {
                paths: vec![r"C:\exemplo.org.url".into()],
                links: vec![link],
            },
            formats,
        );
        let medium = super::super::Medium::read(&data, formats.url, -1, GLOBAL).unwrap();
        let text = medium.bytes(256, |bytes| Some(bytes.to_vec())).unwrap();
        assert!(text.starts_with(&utf16_bytes("https://exemplo.org/a%C3%A7%C3%A3o")));
        drop(medium);
        drop(data);
        unsafe { OleUninitialize() };
    }

    #[test]
    fn incoming_browser_image_uses_image_data_when_a_url_is_also_available() {
        let formats = Formats::register();
        let png = b"\x89PNG\r\n\x1a\n";
        let url = "https://exemplo.org/imagem.png";
        let data: IDataObject = ShelfData {
            entries: vec![(formats.png, png.to_vec()), (formats.url, utf16_bytes(url))],
        }
        .into();
        let batch = incoming::read(&data, formats);
        match batch.items.as_slice() {
            [ReceivedItem::File { name, bytes }] => {
                assert_eq!(name, "Imagem.png");
                assert!(bytes.starts_with(png));
            }
            _ => panic!("the offered image bytes should take precedence over the link"),
        }

        let link_only: IDataObject = ShelfData {
            entries: vec![(formats.url, utf16_bytes(url))],
        }
        .into();
        let batch = incoming::read(&link_only, formats);
        assert!(
            matches!(batch.items.as_slice(), [ReceivedItem::Link(link)] if link.address() == url)
        );
    }

    #[test]
    fn windows_shell_copies_the_batch_without_consuming_the_originals() {
        unsafe { OleInitialize(None).unwrap() };
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let filename = "relatório á.txt";
        let folder = "Pasta de teste";
        fs::write(source.path().join(filename), b"file").unwrap();
        fs::create_dir(source.path().join(folder)).unwrap();
        fs::write(source.path().join(folder).join("item.txt"), b"folder").unwrap();
        let data = data_object(
            DragPayload {
                paths: vec![source.path().join(filename), source.path().join(folder)],
                links: vec![],
            },
            Formats::register(),
        );
        let path = wide(destination.path().to_str().unwrap());
        unsafe {
            let mut pidl = ptr::null_mut();
            SHParseDisplayName(path.as_pcwstr(), None, &mut pidl, 0, None).unwrap();
            let mut child = ptr::null_mut();
            let parent: IShellFolder = SHBindToParent(pidl, Some(&mut child)).unwrap();
            let target: IDropTarget = parent.GetUIObjectOf(None, &[child], None).unwrap();
            CoTaskMemFree(Some(pidl.cast()));
            let point = POINTL::default();
            let mut effect = DROPEFFECT_COPY;
            target
                .DragEnter(&data, MK_LBUTTON, point, &mut effect)
                .unwrap();
            assert_ne!(effect.0 & DROPEFFECT_COPY.0, 0);
            target
                .Drop(&data, MODIFIERKEYS_FLAGS(0), point, &mut effect)
                .unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        let copied = destination.path().join(folder).join("item.txt");
        while !copied.is_file() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            fs::read(destination.path().join(filename)).unwrap(),
            b"file"
        );
        assert_eq!(fs::read(copied).unwrap(), b"folder");
        assert!(source.path().join(filename).is_file());
        assert!(source.path().join(folder).join("item.txt").is_file());
        drop(data);
        unsafe { OleUninitialize() };
    }
}
