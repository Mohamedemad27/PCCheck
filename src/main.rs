#![cfg_attr(not(feature = "dev"), windows_subsystem = "windows")]
mod battery;
mod cpu;
#[cfg(feature = "dev")]
mod dev;
mod disks;
mod events;
mod flash;
mod glass;
mod gpu;
mod model;
mod pc;
mod power;
mod ram;
mod report;
mod ui;
mod win;

fn main() {
    #[cfg(feature = "dev")]
    if dev::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        return;
    }
    if let Err(e) = ui::run() {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::*;
        unsafe { MessageBoxW(None, &HSTRING::from(format!("البرنامج مقدرش يفتح: {e}")), &HSTRING::from(ui::APP), MB_ICONERROR | MB_RTLREADING | MB_RIGHT) };
    }
}
