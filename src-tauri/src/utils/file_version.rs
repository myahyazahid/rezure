//! An executable's version, read from its version resource without running
//! it.
//!
//! Asking a binary (`mysqld --version`) is the reliable way when Rezure
//! chose the binary itself. For a folder someone else named — a path an AI
//! app passed over MCP — running whatever `.exe` sits there is not
//! something to do just to learn its version, so this reads the
//! `VS_FIXEDFILEINFO` block Windows' Explorer shows under Details instead.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
};

/// The signature every `VS_FIXEDFILEINFO` starts with.
const FIXED_INFO_SIGNATURE: u32 = 0xFEEF_04BD;

/// `exe`'s file version as `major.minor.patch` (`8.0.30` for MySQL's
/// `8.0.30.0`), or `None` when it has no version resource or can't be read.
pub fn read(exe: &Path) -> Option<String> {
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut handle = 0u32;
    // Safe: `path` is NUL-terminated and outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), &mut handle) };
    if size == 0 {
        return None;
    }
    let mut block = vec![0u8; size as usize];
    // Safe: `block` is exactly the size the call above asked for.
    let read = unsafe { GetFileVersionInfoW(path.as_ptr(), 0, size, block.as_mut_ptr().cast()) };
    if read == 0 {
        return None;
    }

    let root: [u16; 2] = [u16::from(b'\\'), 0];
    let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // Safe: `block` holds the version resource just read, and `info` points
    // into it (or stays null) for as long as `block` lives.
    let found =
        unsafe { VerQueryValueW(block.as_ptr().cast(), root.as_ptr(), &mut info, &mut len) };
    if found == 0 || info.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    // Safe: checked non-null and large enough above; `read_unaligned`
    // because nothing promises the block keeps it aligned.
    let fixed = unsafe { std::ptr::read_unaligned(info.cast::<VS_FIXEDFILEINFO>()) };
    format_fixed(&fixed)
}

/// `major.minor.patch` from a fixed info block, or `None` for one that
/// isn't valid or carries no version at all.
fn format_fixed(fixed: &VS_FIXEDFILEINFO) -> Option<String> {
    if fixed.dwSignature != FIXED_INFO_SIGNATURE {
        return None;
    }
    let major = fixed.dwFileVersionMS >> 16;
    let minor = fixed.dwFileVersionMS & 0xFFFF;
    let patch = fixed.dwFileVersionLS >> 16;
    if major == 0 && minor == 0 && patch == 0 {
        return None;
    }
    Some(format!("{major}.{minor}.{patch}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(ms: u32, ls: u32) -> VS_FIXEDFILEINFO {
        // Safe: an all-zero VS_FIXEDFILEINFO is a valid (empty) value.
        let mut info: VS_FIXEDFILEINFO = unsafe { std::mem::zeroed() };
        info.dwSignature = FIXED_INFO_SIGNATURE;
        info.dwFileVersionMS = ms;
        info.dwFileVersionLS = ls;
        info
    }

    #[test]
    fn the_version_is_major_minor_patch() {
        assert_eq!(
            format_fixed(&fixed(8 << 16, 30 << 16)).as_deref(),
            Some("8.0.30")
        );
        assert_eq!(
            format_fixed(&fixed((10 << 16) | 4, (32 << 16) | 7)).as_deref(),
            Some("10.4.32")
        );
    }

    #[test]
    fn an_empty_or_unsigned_block_has_no_version() {
        assert_eq!(format_fixed(&fixed(0, 0)), None);
        let mut unsigned = fixed(8 << 16, 0);
        unsigned.dwSignature = 0;
        assert_eq!(format_fixed(&unsigned), None);
    }

    /// Every Windows install has a versioned `notepad.exe`.
    #[test]
    fn a_real_executable_reports_its_version() {
        let windir = std::env::var_os("WINDIR").expect("WINDIR is set on Windows");
        let notepad = Path::new(&windir).join("System32").join("notepad.exe");
        let version = read(&notepad).expect("notepad.exe has a version resource");
        assert!(version.split('.').count() == 3, "{version}");
        assert_eq!(read(Path::new(r"C:\no\such\file.exe")), None);
    }
}
