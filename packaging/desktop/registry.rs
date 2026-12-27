//! The per-user entry Windows shows under Installed apps. The Microsoft Store
//! and winget both find, upgrade and remove the app through it.
use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, path::Path, ptr};

pub const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\LockerDesktop";
const CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
const SET_VALUE: u32 = 2;
const TEXT: u32 = 1;
const NUMBER: u32 = 4;

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegCreateKeyExW(
        root: isize,
        path: *const u16,
        reserved: u32,
        class: *const u16,
        options: u32,
        access: u32,
        security: *const u8,
        key: *mut isize,
        created: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
        key: isize,
        name: *const u16,
        reserved: u32,
        kind: u32,
        data: *const u8,
        size: u32,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn done(code: i32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code))
    }
}

/// Write or refresh the entry. `locker uninstall` removes it again.
pub fn register(base: &Path, version: &str) -> io::Result<()> {
    let cli = base.join(r"bin\locker.exe");
    let remove = format!("\"{}\" uninstall", cli.display());
    let text: [(&str, Vec<u16>); 8] = [
        ("DisplayName", wide("Locker Desktop")),
        ("DisplayVersion", wide(version)),
        ("Publisher", wide("Locker")),
        ("DisplayIcon", wide(base.join(r"bin\locker-desktop.exe"))),
        ("InstallLocation", wide(base)),
        ("UninstallString", wide(&remove)),
        ("QuietUninstallString", wide(&remove)),
        ("URLInfoAbout", wide("https://locker.wiki")),
    ];
    let mut key = 0;
    done(unsafe {
        RegCreateKeyExW(
            CURRENT_USER,
            wide(KEY).as_ptr(),
            0,
            ptr::null(),
            0,
            SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    })?;
    let mut result = Ok(());
    for (name, value) in &text {
        let code = unsafe {
            RegSetValueExW(
                key,
                wide(name).as_ptr(),
                0,
                TEXT,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        };
        result = result.and(done(code));
    }
    for name in ["NoModify", "NoRepair"] {
        let one = 1u32.to_le_bytes();
        let code = unsafe { RegSetValueExW(key, wide(name).as_ptr(), 0, NUMBER, one.as_ptr(), 4) };
        result = result.and(done(code));
    }
    unsafe { RegCloseKey(key) };
    result
}
