//! Laptop battery wear, straight from the battery driver.
use crate::model::*;
use crate::win::{self, u32_at};
use windows::core::GUID;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;

const GUID_BATTERY: GUID = GUID::from_u128(0x72631e54_78a4_11d0_bcf7_00aa00b7b32a);

fn paths() -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(Some(&GUID_BATTERY), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE) else { return out };
        for i in 0..8 {
            let mut d = SP_DEVICE_INTERFACE_DATA { cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &GUID_BATTERY, i, &mut d).is_err() {
                break;
            }
            let mut buf = vec![0u32; 512];
            let p = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*p).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &d, Some(p), 2048, None, None).is_ok() {
                let path = std::slice::from_raw_parts(std::ptr::addr_of!((*p).DevicePath) as *const u16, 1000);
                out.push(win::wide(path));
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

pub fn components() -> Vec<Component> {
    paths().iter().filter_map(|p| read(p)).collect()
}

fn read(path: &str) -> Option<Component> {
    let h = win::open(path, win::READ | win::WRITE, 0).ok()?;
    let mut tag = [0u8; 4];
    if !win::ioctl(&h, 0x29_4040, &0u32.to_le_bytes(), &mut tag) || tag == [0; 4] {
        return None;
    }
    let mut q = [0u8; 12];
    q[..4].copy_from_slice(&tag);
    let mut b = [0u8; 36];
    win::ioctl(&h, 0x29_4044, &q, &mut b).then(|| interpret(&b))?
}

/// `b` is a BATTERY_INFORMATION structure.
fn interpret(b: &[u8]) -> Option<Component> {
    let (caps, design, full, cycles) = (u32_at(b, 0), u32_at(b, 12), u32_at(b, 16), u32_at(b, 32));
    if caps & 0x8000_0000 == 0 {
        return None; // a UPS, not the PC's own battery
    }
    let mut c = Component::new(Cat::Battery, "بطارية اللابتوب");
    c.subtitle = l(String::from_utf8_lossy(&b[8..12]).trim_matches(char::from(0)).trim());
    if design == 0 || full == 0 || full == u32::MAX || design == u32::MAX {
        c.note("البطارية مش بتبلّغ عن سعتها، فمش هينفع أحسب نسبة الصحة.");
        return Some(c);
    }
    let health = (full as f64 / design as f64 * 100.0).min(100.0);
    c.health = Some(health.round() as u32);
    c.health_note = "السعة الحالية مقارنة بالسعة وهي جديدة".into();
    c.info = Status::Good;
    let unit = if caps & 0x4000_0000 != 0 { "" } else { " Wh" };
    let show = |v: u32| l(if unit.is_empty() { num(v as f64, 0) } else { format!("{}{}", num(v as f64 / 1000.0, 1), unit) });
    c.add("السعة وهي جديدة", show(design));
    c.add("السعة دلوقتي", show(full));
    if cycles > 0 {
        c.add("دورات الشحن", l(num(cycles as f64, 0)));
    }
    if health < 50.0 {
        c.find(Status::Bad, "البطارية خسرت أكتر من نص سعتها. محتاجة تتغير.");
    } else if health < 75.0 {
        c.find(Status::Warn, "البطارية استهلكت جزء كبير من سعتها.");
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wear() {
        let mut b = [0u8; 36];
        b[..4].copy_from_slice(&0x8000_0000u32.to_le_bytes());
        b[8..12].copy_from_slice(b"LION");
        b[12..16].copy_from_slice(&50_000u32.to_le_bytes());
        b[16..20].copy_from_slice(&30_000u32.to_le_bytes());
        let c = interpret(&b).unwrap();
        assert_eq!((c.health, c.info), (Some(60), Status::Warn));
        b[..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(interpret(&b).is_none());
    }
}
