//! What the VB-CABLE setup needs from Windows.

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::{bail, ensure, Context, Result};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED, ERROR_SUCCESS, FILETIME, HANDLE, HWND};
use windows_sys::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
use windows_sys::Win32::Security::WinTrust::{
    WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows_sys::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryInfoKeyW, HKEY_LOCAL_MACHINE, KEY_READ};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{WaitForSingleObject, CREATE_NO_WINDOW, INFINITE};
use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The driver itself, and the entry its setup adds to the list of installed apps.
const DRIVER: &str = r"SYSTEM\CurrentControlSet\Services\VBAudioVACMME";
const LISTED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\VB:VBCABLE {87459874-1236-4469}";

pub fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// When a registry key was last written, if it exists.
fn written_at(key: &str) -> Option<SystemTime> {
    let mut handle = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), 0, KEY_READ, &mut handle) } != ERROR_SUCCESS {
        return None;
    }
    let mut at = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let none = std::ptr::null_mut::<u32>();
    let result = unsafe {
        let r = RegQueryInfoKeyW(handle, std::ptr::null_mut(), none, none, none, none, none, none, none, none, none, &mut at);
        RegCloseKey(handle);
        r
    };
    // Windows counts tenths of a microsecond since 1601.
    let ticks = (at.dwHighDateTime as u64) << 32 | at.dwLowDateTime as u64;
    let since_1970 = Duration::from_micros(ticks / 10).checked_sub(Duration::from_secs(11_644_473_600))?;
    (result == ERROR_SUCCESS).then(|| SystemTime::UNIX_EPOCH + since_1970)
}

pub fn cable_installed() -> bool {
    written_at(DRIVER).is_some() || written_at(LISTED).is_some()
}

pub fn cable_installed_at() -> Option<SystemTime> {
    written_at(LISTED)
}

/// When Windows last restarted. Shutting down and starting again does not count with fast
/// startup, and does not reload drivers either.
pub fn started_at() -> Option<SystemTime> {
    SystemTime::now().checked_sub(Duration::from_millis(unsafe { GetTickCount64() }))
}

/// A program that belongs to Windows, by its full path so nothing else can take its place.
pub fn system_program(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(name)
}

/// Keeps a console program from flashing a window.
pub fn hidden(c: &mut Command) -> &mut Command {
    c.creation_flags(CREATE_NO_WINDOW)
}

/// Holds a program and everything it starts. They all end when this is dropped, or when the app
/// itself ends for any reason.
pub struct Job(HANDLE);

// A handle can be used and closed from any thread.
unsafe impl Send for Job {}

impl Job {
    pub fn holding(process: std::os::windows::io::RawHandle) -> std::io::Result<Self> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let job = Self(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            let limits = std::ptr::from_ref(&limits).cast();
            if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, limits, size) == 0
                || AssignProcessToJobObject(job.0, process) == 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(job)
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Fails unless the file is unchanged since someone whose name contains `signer` signed it.
pub fn check_signature(file: &Path, signer: &str) -> Result<()> {
    let path = wide(file);
    let mut info: WINTRUST_FILE_INFO = unsafe { std::mem::zeroed() };
    info.cbStruct = size_of::<WINTRUST_FILE_INFO>() as u32;
    info.pcwszFilePath = path.as_ptr();
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut info;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    unsafe {
        let trusted = WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast());
        let name = if trusted == 0 { signer_name(&data) } else { None };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast());
        ensure!(trusted == 0, "no valid signature ({trusted:#x})");
        let name = name.context("the signature has no name")?;
        ensure!(name.to_lowercase().contains(signer), "signed by {name}");
    }
    Ok(())
}

/// # Safety
/// `data` must have just been verified and not closed yet.
unsafe fn signer_name(data: &WINTRUST_DATA) -> Option<String> {
    let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
    if provider.is_null() {
        return None;
    }
    let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
    if signer.is_null() {
        return None;
    }
    let cert = WTHelperGetProvCertFromChain(signer, 0);
    if cert.is_null() {
        return None;
    }
    let mut name = [0u16; 256];
    let kind = CERT_NAME_SIMPLE_DISPLAY_TYPE;
    let n = CertGetNameStringW((*cert).pCert, kind, 0, std::ptr::null(), name.as_mut_ptr(), name.len() as u32);
    (n > 1).then(|| String::from_utf16_lossy(&name[..n as usize - 1]))
}

/// Opens a program as administrator and waits until it closes. `false` if the user said no.
pub fn run_as_admin(program: &Path, window: isize) -> Result<bool> {
    let (verb, file) = (wide("runas"), wide(program));
    let folder = wide(program.parent().context("no folder")?);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.hwnd = window as HWND;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpDirectory = folder.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    unsafe {
        let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let opened = ShellExecuteExW(&mut info) != 0;
        let error = GetLastError();
        if com >= 0 {
            CoUninitialize();
        }
        if !opened {
            if error == ERROR_CANCELLED {
                return Ok(false);
            }
            bail!("error {error}");
        }
        if !info.hProcess.is_null() {
            WaitForSingleObject(info.hProcess, INFINITE);
            CloseHandle(info.hProcess);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_when_keys_were_written() {
        let now = SystemTime::now();
        let key = written_at(r"SOFTWARE\Microsoft\Windows\CurrentVersion").unwrap();
        assert!(key < now && key > SystemTime::UNIX_EPOCH + Duration::from_secs(1_400_000_000));
        assert!(written_at(r"SOFTWARE\VoiceClear does not exist").is_none());
        assert!(started_at().unwrap() < now);
    }
}
