use windows::{
    core::{w, Result, PCWSTR},
    Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD,
        },
    },
};

const KEY: PCWSTR = w!("Software\\Drag n drop");
const AUTOMATIC: PCWSTR = w!("ShowOnDrag");

pub fn show_on_drag() -> bool {
    let mut value = 1u32;
    let mut size = std::mem::size_of_val(&value) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            AUTOMATIC,
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut value).cast()),
            Some(&mut size),
        )
    };
    result != ERROR_SUCCESS || value != 0
}

pub fn set_show_on_drag(enabled: bool) -> Result<()> {
    let value = u32::from(enabled);
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            AUTOMATIC,
            REG_DWORD.0,
            Some(std::ptr::from_ref(&value).cast()),
            std::mem::size_of_val(&value) as u32,
        )
        .ok()
    }
}
