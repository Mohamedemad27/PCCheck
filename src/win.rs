//! Thin safe-ish wrappers over the few Win32 calls the readers and tests share.
use std::ffi::c_void;
use std::time::Instant;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::IO::*;

pub const READ: u32 = 0x8000_0000;
pub const WRITE: u32 = 0x4000_0000;
pub const NO_BUFFERING: u32 = 0x2000_0000;
pub const WRITE_THROUGH: u32 = 0x8000_0000;

pub struct Handle(pub HANDLE);
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Opens an existing file or device. The error is the Win32 code.
pub fn open(path: &str, access: u32, flags: u32) -> Result<Handle, u32> {
    open_as(path, access, flags, OPEN_EXISTING)
}
pub fn create(path: &str, flags: u32) -> Result<Handle, u32> {
    open_as(path, WRITE, flags, CREATE_ALWAYS)
}
fn open_as(path: &str, access: u32, flags: u32, disp: FILE_CREATION_DISPOSITION) -> Result<Handle, u32> {
    unsafe {
        CreateFileW(&HSTRING::from(path), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, disp, FILE_FLAGS_AND_ATTRIBUTES(flags), None)
            .map(Handle)
            .map_err(|_| GetLastError().0)
    }
}

pub fn ioctl(h: &Handle, code: u32, input: &[u8], out: &mut [u8]) -> bool {
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h.0,
            code,
            (!input.is_empty()).then_some(input.as_ptr() as *const c_void),
            input.len() as u32,
            (!out.is_empty()).then_some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut ret),
            None,
        )
        .is_ok()
    }
}

/// Reads exactly `n` bytes at `pos`; returns success and the time it took in ms.
pub fn read_at(h: &Handle, pos: u64, buf: &mut [u8]) -> (bool, f64) {
    let mut got = 0u32;
    let mut ov = OVERLAPPED::default();
    ov.Anonymous.Anonymous.Offset = pos as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (pos >> 32) as u32;
    let t = Instant::now();
    let want = buf.len() as u32;
    let ok = unsafe { ReadFile(h.0, Some(buf), Some(&mut got), Some(&mut ov)).is_ok() };
    (ok && got == want, t.elapsed().as_secs_f64() * 1000.0)
}
/// Appends `buf`; the error is the Win32 code.
pub fn write(h: &Handle, buf: &[u8]) -> Result<(), u32> {
    let mut put = 0u32;
    unsafe {
        match WriteFile(h.0, Some(buf), Some(&mut put), None) {
            Ok(()) if put as usize == buf.len() => Ok(()),
            Ok(()) => Err(ERROR_DISK_FULL.0),
            Err(_) => Err(GetLastError().0),
        }
    }
}

/// Page-aligned memory straight from the system, as unbuffered I/O and the RAM test need.
pub struct Pages {
    ptr: *mut u8,
    pub len: usize,
}
unsafe impl Send for Pages {}
unsafe impl Sync for Pages {}
impl Pages {
    pub fn new(len: usize) -> Option<Pages> {
        let ptr = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        (!ptr.is_null()).then_some(Pages { ptr, len })
    }
    /// Pins the pages in physical memory so they cannot be swapped to disk.
    pub fn lock(&self) -> bool {
        unsafe { VirtualLock(self.ptr as *const c_void, self.len).is_ok() }
    }
    pub fn slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
    pub fn as_u64(&self) -> *mut u64 {
        self.ptr as *mut u64
    }
}
impl Drop for Pages {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.ptr as *mut c_void, 0, MEM_RELEASE);
        }
    }
}

/// (total, available) physical memory in bytes.
pub fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut m);
    }
    (m.ullTotalPhys, m.ullAvailPhys)
}

/// How much a test may allocate before Windows starts growing its page file on the system drive.
/// The growth stays until the next restart, so on a nearly full drive it must not happen at all.
/// Video memory counts too: Windows reserves system memory behind it.
pub fn commit_room() -> u64 {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe {
        let _ = GlobalMemoryStatusEx(&mut m);
    }
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    room(m.ullTotalPageFile, m.ullAvailPageFile, volume_space(&drive).map_or(0, |s| s.1))
}
fn room(limit: u64, left: u64, disk_free: u64) -> u64 {
    // Growth begins when about 90% of the limit is in use.
    let quiet = left.saturating_sub(limit / 100 * 13);
    if disk_free > 40 << 30 { u64::MAX } else { quiet }
}
pub const SMALL_DISK: &str = "مساحة هارد الويندوز قليلة، فاتفحص جزء أقل عشان ميتمليش. فضّي مساحة عشان الفحص يغطي أكتر.";

/// Keeps the PC awake while a test runs.
pub fn keep_awake(on: bool) {
    unsafe {
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { ES_CONTINUOUS });
    }
}

pub fn reg_string(path: &str, name: &str) -> String {
    use windows::Win32::System::Registry::*;
    let mut buf = [0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size))
    };
    if ok.is_err() {
        return String::new();
    }
    wide(&buf)
}
pub fn reg_u32(path: &str, name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::*;
    let (mut v, mut size) = (0u32, 4u32);
    let ok = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, &HSTRING::from(path), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut size))
    };
    ok.is_ok().then_some(v)
}

/// Whether the user picked dark apps in Windows settings.
pub fn dark_apps() -> bool {
    use windows::Win32::System::Registry::*;
    let (mut v, mut size) = (1u32, 4u32);
    unsafe {
        let _ = RegGetValueW(HKEY_CURRENT_USER, windows::core::w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), windows::core::w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut size));
    }
    v == 0
}

/// UTF-16 up to the first NUL.
pub fn wide(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n]).trim().to_string()
}

/// Address of a function that may not exist on this PC.
pub fn dyn_fn(dll: &str, name: &str) -> Option<unsafe extern "system" fn() -> isize> {
    use windows::Win32::System::LibraryLoader::*;
    let name = std::ffi::CString::new(name).ok()?;
    unsafe {
        let m = LoadLibraryW(&HSTRING::from(dll)).ok()?;
        GetProcAddress(m, windows::core::PCSTR(name.as_ptr() as *const u8))
    }
}

pub fn drive_letters() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:", (b'A' + i as u8) as char)).collect()
}
/// (total, free) bytes of a volume such as "E:".
pub fn volume_space(letter: &str) -> Option<(u64, u64)> {
    let (mut total, mut free) = (0u64, 0u64);
    let root = HSTRING::from(format!("{letter}\\"));
    unsafe { GetDiskFreeSpaceExW(PCWSTR(root.as_ptr()), None, Some(&mut total), Some(&mut free)).ok()? };
    Some((total, free))
}
pub fn volume_fs(letter: &str) -> String {
    let mut fs = [0u16; 32];
    let root = HSTRING::from(format!("{letter}\\"));
    unsafe {
        let _ = GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut fs));
    }
    wide(&fs)
}

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap()))
}
pub fn u32_at(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap()))
}
pub fn u64_at(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |x| u64::from_le_bytes(x.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    const GB: u64 = 1 << 30;
    #[test]
    fn small_system_drive_limits_allocation() {
        assert_eq!(room(20 * GB, 12 * GB, 100 * GB), u64::MAX);
        let r = room(20 * GB, 12 * GB, 5 * GB);
        assert!(r > 9 * GB && r < 10 * GB);
        assert_eq!(room(20 * GB, GB, 5 * GB), 0);
    }
}
