mod incoming;
mod outgoing;

use std::{
    cell::Cell,
    ffi::c_void,
    ptr, slice,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use windows::{
    core::{implement, Result},
    Win32::{
        Foundation::{HGLOBAL, POINTL},
        System::{
            Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                IDropTarget, IDropTarget_Impl, ReleaseStgMedium, DROPEFFECT, DROPEFFECT_COPY,
                DROPEFFECT_LINK, DROPEFFECT_NONE,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
    },
};

use super::wide;
pub use incoming::DropBatch;
pub use outgoing::{start, DragOutcome};

pub const CF_HDROP: u16 = 15;
const CF_UNICODETEXT: u16 = 13;
const CF_DIB: u16 = 8;
const CF_DIBV5: u16 = 17;

#[derive(Clone, Copy)]
pub struct Formats {
    descriptor: u16,
    contents: u16,
    url: u16,
    ansi_url: u16,
    uri_list: u16,
    png: u16,
    mime_png: u16,
    preferred_effect: u16,
}

impl Formats {
    pub fn register() -> Self {
        let format =
            |name: &str| unsafe { RegisterClipboardFormatW(wide(name).as_pcwstr()) as u16 };
        Self {
            descriptor: format("FileGroupDescriptorW"),
            contents: format("FileContents"),
            url: format("UniformResourceLocatorW"),
            ansi_url: format("UniformResourceLocator"),
            uri_list: format("text/uri-list"),
            png: format("PNG"),
            mime_png: format("image/png"),
            preferred_effect: format("Preferred DropEffect"),
        }
    }

    fn candidates(self) -> [u16; 10] {
        [
            CF_HDROP,
            self.descriptor,
            self.png,
            self.mime_png,
            CF_DIBV5,
            CF_DIB,
            self.url,
            self.ansi_url,
            self.uri_list,
            CF_UNICODETEXT,
        ]
    }
}

pub struct DropCallbacks {
    pub preview: Box<dyn Fn(bool)>,
    pub receive: Box<dyn Fn(DropBatch) -> bool>,
    pub exporting: Arc<AtomicBool>,
}

#[implement(IDropTarget)]
struct ShelfTarget {
    formats: Formats,
    callbacks: DropCallbacks,
    accepted: Cell<DROPEFFECT>,
}

pub fn target(formats: Formats, callbacks: DropCallbacks) -> IDropTarget {
    ShelfTarget {
        formats,
        callbacks,
        accepted: Cell::new(DROPEFFECT_NONE),
    }
    .into()
}

impl IDropTarget_Impl for ShelfTarget_Impl {
    fn DragEnter(
        &self,
        data: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let allowed = unsafe { effect.as_ref().copied().unwrap_or(DROPEFFECT_NONE) };
        let accepted = if self.callbacks.exporting.load(Ordering::Acquire) {
            DROPEFFECT_NONE
        } else {
            data.map_or(DROPEFFECT_NONE, |data| {
                choose_effect(self.formats, data, allowed)
            })
        };
        self.accepted.set(accepted);
        set_effect(effect, accepted);
        (self.callbacks.preview)(accepted != DROPEFFECT_NONE);
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        set_effect(effect, self.accepted.get());
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.accepted.set(DROPEFFECT_NONE);
        (self.callbacks.preview)(false);
        Ok(())
    }

    fn Drop(
        &self,
        data: Option<&IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let accepted = self.accepted.replace(DROPEFFECT_NONE);
        set_effect(effect, DROPEFFECT_NONE);
        (self.callbacks.preview)(false);
        if let Some(data) = data.filter(|_| {
            accepted != DROPEFFECT_NONE && !self.callbacks.exporting.load(Ordering::Acquire)
        }) {
            if (self.callbacks.receive)(incoming::read(data, self.formats)) {
                set_effect(effect, accepted);
            }
        }
        Ok(())
    }
}

fn choose_effect(formats: Formats, data: &IDataObject, allowed: DROPEFFECT) -> DROPEFFECT {
    let has = |id| {
        id != 0
            && unsafe {
                data.QueryGetData(&format(id, -1, TYMED_HGLOBAL.0 as u32))
                    == windows::Win32::Foundation::S_OK
            }
    };
    if allowed.0 & DROPEFFECT_COPY.0 != 0 && formats.candidates().into_iter().any(has) {
        DROPEFFECT_COPY
    } else if allowed.0 & DROPEFFECT_LINK.0 != 0
        && [
            formats.url,
            formats.ansi_url,
            formats.uri_list,
            CF_UNICODETEXT,
        ]
        .into_iter()
        .any(has)
    {
        DROPEFFECT_LINK
    } else {
        DROPEFFECT_NONE
    }
}

fn set_effect(output: *mut DROPEFFECT, effect: DROPEFFECT) {
    if let Some(output) = unsafe { output.as_mut() } {
        *output = effect;
    }
}

fn format(id: u16, index: i32, medium: u32) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed: medium,
    }
}

struct Medium(STGMEDIUM);

impl Medium {
    fn read(data: &IDataObject, id: u16, index: i32, medium: u32) -> Option<Self> {
        if id == 0 {
            return None;
        }
        unsafe { data.GetData(&format(id, index, medium)).ok().map(Self) }
    }

    fn handle(&self) -> Option<HGLOBAL> {
        if self.0.tymed != TYMED_HGLOBAL.0 as u32 {
            return None;
        }
        let handle = unsafe { self.0.u.hGlobal };
        (!handle.is_invalid()).then_some(handle)
    }

    fn bytes<T>(&self, limit: usize, read: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
        let handle = self.handle()?;
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || size > limit || size > isize::MAX as usize {
            return None;
        }
        let lock = LockedGlobal::new(handle)?;
        let bytes = unsafe { slice::from_raw_parts(lock.pointer.cast::<u8>(), size) };
        read(bytes)
    }
}

impl Drop for Medium {
    fn drop(&mut self) {
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

struct LockedGlobal {
    handle: HGLOBAL,
    pointer: *mut c_void,
}

impl LockedGlobal {
    fn new(handle: HGLOBAL) -> Option<Self> {
        let pointer = unsafe { GlobalLock(handle) };
        (!pointer.is_null()).then_some(Self { handle, pointer })
    }
}

impl Drop for LockedGlobal {
    fn drop(&mut self) {
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}
