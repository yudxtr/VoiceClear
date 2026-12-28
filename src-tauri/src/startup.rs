//! "Start with Windows": the per-user Run entry, the same one Task Manager lists.
//! The uninstaller removes it, because the entry is named after the product.

use anyhow::{bail, Result};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_ANY,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Windows deletes these entries as it starts them.
const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
/// Where Task Manager remembers that the user switched an entry off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn read(key: &str, name: &str) -> Option<Vec<u8>> {
    let mut data = vec![0u8; 2048];
    let mut size = data.len() as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_ANY,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    data.truncate(size as usize);
    (result == ERROR_SUCCESS).then_some(data)
}

fn delete(key: &str, name: &str) -> Result<()> {
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => bail!("Windows refused the change (error {e})"),
    }
}

pub fn is_on(name: &str) -> bool {
    // An odd first byte means switched off in Task Manager.
    read(RUN, name).is_some() && !read(APPROVED, name).is_some_and(|v| v.first().is_some_and(|b| b % 2 == 1))
}

pub fn set(name: &str, on: bool) -> Result<()> {
    if !on {
        return delete(RUN, name);
    }
    write(RUN, name, "--tray")?;
    delete(APPROVED, name)
}

/// Starts the app one time after the next sign-in, with this argument.
pub fn open_once(name: &str, argument: &str) -> Result<()> {
    write(RUN_ONCE, name, argument)
}

fn write(key: &str, name: &str, argument: &str) -> Result<()> {
    let command = wide(&format!("\"{}\" {argument}", std::env::current_exe()?.display()));
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            command.as_ptr().cast(),
            (command.len() * 2) as u32,
        )
    };
    if result != ERROR_SUCCESS {
        bail!("Windows refused the change (error {result})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_once_after_a_restart() {
        let name = "VoiceClear self-test";
        open_once(name, "--cable").unwrap();
        let written = read(RUN_ONCE, name);
        delete(RUN_ONCE, name).unwrap();
        let text: Vec<u16> = written.unwrap().chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let exe = std::env::current_exe().unwrap();
        assert_eq!(String::from_utf16_lossy(&text), format!("\"{}\" --cable\0", exe.display()));
        assert!(read(RUN_ONCE, name).is_none());
    }
}
