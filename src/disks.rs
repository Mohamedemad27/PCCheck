//! Physical drives: enumeration, SMART / NVMe health and read-only surface tests.
use crate::model::*;
use crate::win::{self, u16_at, u32_at, u64_at, Handle};
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub struct SmartAttr {
    pub id: u8,
    pub value: u8,
    pub worst: u8,
    pub threshold: u8,
    pub raw: u64,
    pub prefail: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Disk {
    pub index: u32,
    pub bus: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub size: u64,
    pub removable: bool,
    pub rotational: Option<bool>,
    pub letters: Vec<String>,
    /// How SMART was obtained; empty when it was not.
    pub source: &'static str,
    pub attrs: Vec<SmartAttr>,
    pub nvme: Option<Vec<u8>>,
    pub identify: Option<Vec<u8>>,
    /// "Percentage used" from the ATA device statistics log.
    pub endurance_used: Option<u32>,
    /// The drive's own "I am about to fail" flag.
    pub predicts_failure: bool,
}

const NVME: u32 = 17;
const USB: u32 = 7;

impl Disk {
    pub fn is_flash(&self) -> bool {
        self.removable && matches!(self.bus, USB | 12 | 13)
    }
    pub fn is_usb(&self) -> bool {
        self.bus == USB
    }
    fn bus_name(&self) -> String {
        match self.bus {
            1 => "SCSI".into(),
            3 => "ATA".into(),
            USB => "USB".into(),
            8 => "RAID".into(),
            10 => "SAS".into(),
            11 => "SATA".into(),
            12 => "SD".into(),
            13 => "eMMC".into(),
            NVME => "NVMe".into(),
            n => format!("Bus {n}"),
        }
    }
    fn kind(&self) -> &'static str {
        match (self.bus, self.rotational) {
            (NVME, _) => "SSD NVMe",
            (_, Some(true)) => "HDD",
            (_, Some(false)) => "SSD",
            _ => "قرص",
        }
    }
    fn attr(&self, id: u8) -> Option<&SmartAttr> {
        self.attrs.iter().find(|a| a.id == id)
    }
    /// Low 32 bits of a raw value; some makers pack other data in the upper bits.
    fn raw(&self, id: u8) -> Option<u64> {
        self.attr(id).map(|a| a.raw & 0xFFFF_FFFF)
    }
    pub fn path(&self) -> String {
        format!(r"\\.\PhysicalDrive{}", self.index)
    }
}

// ---------- enumeration ----------

const QUERY_PROPERTY: u32 = 0x2D_1400;

fn query_prop(h: &Handle, prop: u32, size: usize) -> Option<Vec<u8>> {
    let mut q = [0u8; 12];
    q[..4].copy_from_slice(&prop.to_le_bytes());
    let mut o = vec![0u8; size];
    win::ioctl(h, QUERY_PROPERTY, &q, &mut o).then_some(o)
}

fn ansi(b: &[u8], off: u32) -> String {
    let off = off as usize;
    if off == 0 || off >= b.len() {
        return String::new();
    }
    let s: String = b[off..].iter().take_while(|&&c| c != 0).filter(|c| (32..127).contains(*c)).map(|&c| c as char).collect();
    s.trim().to_string()
}

pub fn enumerate() -> Vec<Disk> {
    let mut list = vec![];
    for index in 0..32 {
        let mut d = Disk { index, ..Default::default() };
        let Ok(h) = win::open(&d.path(), 0, 0) else { continue };
        let mut geo = [0u8; 256];
        if win::ioctl(&h, 0x7_00A0, &[], &mut geo) {
            d.size = u64_at(&geo, 24);
        }
        if d.size == 0 {
            continue; // empty card-reader slot
        }
        if let Some(b) = query_prop(&h, 0, 1024) {
            d.removable = b[10] != 0;
            d.bus = u32_at(&b, 28);
            let vendor = ansi(&b, u32_at(&b, 12));
            let vendor = if vendor == "ATA" || vendor == "NVMe" { String::new() } else { vendor };
            d.model = format!("{} {}", vendor, ansi(&b, u32_at(&b, 16))).trim().to_string();
            d.firmware = ansi(&b, u32_at(&b, 20));
            d.serial = ansi(&b, u32_at(&b, 24));
        }
        if d.model.is_empty() {
            d.model = format!("Disk {index}");
        }
        d.rotational = if d.bus == NVME { Some(false) } else { query_prop(&h, 7, 12).map(|b| b[8] != 0) };
        list.push(d);
    }
    for letter in win::drive_letters() {
        let Ok(h) = win::open(&format!(r"\\.\{letter}"), 0, 0) else { continue };
        let mut o = [0u8; 256];
        let on: Vec<u32> = if win::ioctl(&h, 0x2D_1080, &[], &mut o) && u32_at(&o, 0) == 7 {
            vec![u32_at(&o, 4)]
        } else if win::ioctl(&h, 0x56_0000, &[], &mut o) {
            // Dynamic volumes may span several disks: VOLUME_DISK_EXTENTS, 24 bytes each.
            (0..u32_at(&o, 0).min(10) as usize).map(|i| u32_at(&o, 8 + i * 24)).collect()
        } else {
            vec![]
        };
        for d in list.iter_mut().filter(|d| on.contains(&d.index)) {
            d.letters.push(letter.clone());
        }
    }
    list
}

// ---------- SMART ----------

pub fn read_health(d: &mut Disk) {
    read_smart(d);
    // Older disks don't tell Windows whether they spin; ask the drive's own data.
    if d.rotational.is_none() {
        let rate = d.identify.as_ref().map_or(0, |id| u16_at(id, 434));
        if rate == 1 {
            d.rotational = Some(false);
        } else if rate > 0x400 && rate < 0xFFFF || d.attr(10).is_some() || d.raw(3).map_or(false, |v| v > 0) {
            d.rotational = Some(true); // a rotation rate, or motor spin-up counters
        }
    }
}

fn read_smart(d: &mut Disk) {
    if d.is_flash() {
        return; // sticks and cards have no SMART, and some hang when asked
    }
    if read_nvme(d) {
        return;
    }
    if let Ok(h) = win::open(&d.path(), win::READ | win::WRITE, 0) {
        let mut found = None;
        if d.bus != USB {
            found = smart_ioctl(&h, 0xD0).filter(|b| plausible(b)).map(|b| ("SMART", b, smart_ioctl(&h, 0xD1)));
            if found.is_none() {
                let rd = |f| ata(&h, [f, 1, 0, 0x4F, 0xC2, 0xA0, 0xB0], false);
                found = rd(0xD0).filter(|b| plausible(b)).map(|b| ("ATA", b, rd(0xD1)));
            }
            d.identify = ata(&h, [0, 1, 0, 0, 0, 0xA0, 0xEC], false);
            // General Purpose log 04h page 7: solid state device statistics.
            if let Some(b) = ata(&h, [0, 1, 4, 7, 0, 0xA0, 0x2F], true).filter(|b| b[2] == 7) {
                let q = u64_at(&b, 8);
                if q >> 62 == 3 {
                    d.endurance_used = Some((q & 0xFF) as u32);
                }
            }
        }
        if found.is_none() {
            found = sat(&h, 0xD0, 0xB0, 0x4F, 0xC2).filter(|b| plausible(b)).map(|b| ("USB-SAT", b, sat(&h, 0xD1, 0xB0, 0x4F, 0xC2)));
            if found.is_some() {
                d.identify = sat(&h, 0, 0xEC, 0, 0);
            }
        }
        if let Some((src, data, thr)) = found {
            d.source = src;
            d.attrs = parse_smart(&data, thr.as_deref());
        }
    }
    // Windows' own failure prediction: works behind some RAID controllers and without admin rights.
    if let Ok(h) = win::open(&d.path(), 0, 0) {
        let mut o = vec![0u8; 516];
        if win::ioctl(&h, 0x2D_1100, &[], &mut o) {
            d.predicts_failure = u32_at(&o, 0) != 0;
            if d.source.is_empty() && plausible(&o[4..]) {
                d.source = "Windows";
                d.attrs = parse_smart(&o[4..], None);
            }
        }
    }
}

fn plausible(b: &[u8]) -> bool {
    let n = (0..30).filter(|i| b[2 + i * 12] != 0).count();
    n >= 3 && b[2] != 0xFF
}

fn parse_smart(data: &[u8], thr: Option<&[u8]>) -> Vec<SmartAttr> {
    let limit = |id: u8| thr.and_then(|t| (0..30).map(|i| 2 + i * 12).find(|&o| t[o] == id).map(|o| t[o + 1])).unwrap_or(0);
    (0..30)
        .map(|i| &data[2 + i * 12..14 + i * 12])
        .filter(|e| e[0] != 0)
        .map(|e| SmartAttr {
            id: e[0],
            prefail: e[1] & 1 != 0,
            value: e[3],
            worst: e[4],
            raw: e[5..11].iter().rev().fold(0, |a, &b| a << 8 | b as u64),
            threshold: limit(e[0]),
        })
        .collect()
}

fn smart_ioctl(h: &Handle, feature: u8) -> Option<Vec<u8>> {
    let mut i = [0u8; 33];
    i[..4].copy_from_slice(&512u32.to_le_bytes());
    i[4..11].copy_from_slice(&[feature, 1, 1, 0x4F, 0xC2, 0xA0, 0xB0]);
    let mut o = vec![0u8; 16 + 512];
    win::ioctl(h, 0x7_C088, &i, &mut o).then(|| o[16..].to_vec())
}

/// One 512-byte PIO read through IOCTL_ATA_PASS_THROUGH (64-bit layout).
fn ata(h: &Handle, regs: [u8; 7], ext: bool) -> Option<Vec<u8>> {
    let mut b = vec![0u8; 48 + 512];
    b[..2].copy_from_slice(&48u16.to_le_bytes());
    b[2] = if ext { 0x0B } else { 0x03 }; // DRDY | DATA_IN | 48BIT
    b[8..12].copy_from_slice(&512u32.to_le_bytes());
    b[12..16].copy_from_slice(&5u32.to_le_bytes());
    b[24] = 48;
    b[40..47].copy_from_slice(&regs);
    let input = b.clone();
    (win::ioctl(h, 0x4_D02C, &input, &mut b) && b[46] & 1 == 0).then(|| b[48..].to_vec())
}

/// ATA command through a USB-SATA enclosure (SCSI/ATA translation).
fn sat(h: &Handle, feature: u8, cmd: u8, mid: u8, high: u8) -> Option<Vec<u8>> {
    const DATA: usize = 96;
    let mut b = vec![0u8; DATA + 512];
    b[..2].copy_from_slice(&56u16.to_le_bytes());
    b[6..9].copy_from_slice(&[12, 24, 1]);
    b[12..16].copy_from_slice(&512u32.to_le_bytes());
    b[16..20].copy_from_slice(&5u32.to_le_bytes());
    b[24] = DATA as u8;
    b[32] = 64;
    b[36..48].copy_from_slice(&[0xA1, 0x08, 0x0E, feature, 1, 0, mid, high, 0xA0, cmd, 0, 0]);
    let input = b.clone();
    (win::ioctl(h, 0x4_D004, &input, &mut b) && b[2] == 0).then(|| b[DATA..].to_vec())
}

fn read_nvme(d: &mut Disk) -> bool {
    if d.bus != NVME && d.bus != 8 {
        return false;
    }
    let Ok(h) = win::open(&d.path(), 0, 0) else { return false };
    for prop in [50u32, 49] {
        // STORAGE_PROPERTY_QUERY + STORAGE_PROTOCOL_SPECIFIC_DATA: NVMe, log page 02h.
        let mut b = vec![0u8; 48 + 512];
        for (i, v) in [prop, 0, 3, 2, 2, 0, 40, 512].iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut o = vec![0u8; b.len()];
        if win::ioctl(&h, QUERY_PROPERTY, &b, &mut o) && u16_at(&o, 49) != 0 {
            d.nvme = Some(o[48..].to_vec());
            d.source = "NVMe";
            return true;
        }
    }
    false
}

// ---------- interpretation ----------

pub const QUICK: &str = "سرعة القراءة وعينة من السطح";
pub const FULL: &str = "مسح السطح كامل";

pub fn component(d: &Disk) -> Component {
    let mut c = Component::new(Cat::Disk, &d.model);
    c.subtitle = format!("{} · {}", l(d.kind()), disk_size(d.size as f64));
    if !d.letters.is_empty() {
        c.subtitle += &format!(" · {}", l(d.letters.join(" ")));
    }
    c.add("نوع التوصيل", l(d.bus_name()));
    if let Some(log) = &d.nvme {
        from_nvme(log, &mut c);
    } else if !d.attrs.is_empty() {
        from_ata(d, &mut c);
    } else {
        c.note("الهارد ده مش بيبعت بيانات SMART (علبة USB أو كنترولر RAID). اعتمد على اختبار القراءة ومسح السطح.");
    }
    if d.predicts_failure {
        c.find(Status::Bad, "ويندوز بيتوقع إن الهارد ده هيقف قريب. انقل البيانات فورًا.");
    }
    c.add("السيريال", l(&d.serial));
    c.add("الفيرموير", l(&d.firmware));

    let speed = if d.bus == NVME { 1500.0 } else if d.rotational == Some(true) { 130.0 } else { 400.0 };
    c.tests.push(TestDef::new(TestId::DiskQuick(d.index), QUICK, "حوالي 40 ثانية", true, true));
    c.tests.push(TestDef::new(TestId::DiskFull(d.index), FULL, &format!("حوالي {}", duration(d.size as f64 / 1e6 / speed)), false, false));
    c
}

fn hours(c: &mut Component, h: u64) {
    if h < 200_000 {
        // some drives count minutes; don't show nonsense
        c.add("ساعات التشغيل", format!("{} ساعة", l(num(h as f64, 0))));
    }
}

fn wear(c: &mut Component, life: u32) {
    c.health = Some(life);
    if life <= 10 {
        c.find(Status::Bad, "عمر الـ SSD قرب يخلص. انقل البيانات المهمة.");
    } else if life < 50 {
        c.find(Status::Warn, "الـ SSD استهلك أكتر من نص عمره.");
    }
}

fn from_nvme(g: &[u8], c: &mut Component) {
    let (critical, spare, spare_min, used) = (g[0], g[3], g[4], g[5] as u32);
    let t = u16_at(g, 1) as f64 - 273.0;
    let media = u64_at(g, 160);
    c.info = Status::Good;
    c.health_note = "العمر المتبقي، من الهارد نفسه".into();
    wear(c, 100u32.saturating_sub(used));
    if spare < spare_min {
        c.find(Status::Bad, format!("الخلايا الاحتياطية خلصت ({}).", pct(spare as f64)));
    }
    if critical & 4 != 0 {
        c.find(Status::Bad, "الهارد نفسه بيبلّغ إن اعتماديته قلت.");
    }
    if critical & 8 != 0 {
        c.find(Status::Bad, "الهارد دخل وضع القراءة فقط.");
    }
    if media > 0 {
        c.find(Status::Warn, format!("متسجل عليه {} خطأ في سلامة البيانات.", l(num(media as f64, 0))));
    }
    let ts = if t >= 75.0 { Status::Bad } else if t >= 65.0 { Status::Warn } else { Status::Good };
    if ts > Status::Good {
        c.find(ts, format!("حرارة الـ SSD عالية ({}). محتاج تهوية أو هيت سينك.", temp(t)));
    }
    c.add_st("الحرارة", temp(t), ts);
    hours(c, u64_at(g, 128));
    c.add("مرات التشغيل", l(num(u64_at(g, 112) as f64, 0)));
    c.add("إجمالي الكتابة", l(format!("{} TB", num(u64_at(g, 48) as f64 * 512e3 / 1e12, 1))));
    c.add("إجمالي القراءة", l(format!("{} TB", num(u64_at(g, 32) as f64 * 512e3 / 1e12, 1))));
    c.add_st("الخلايا الاحتياطية", pct(spare as f64), if spare < spare_min { Status::Bad } else { Status::Good });
    c.add_st("أخطاء البيانات", l(num(media as f64, 0)), if media > 0 { Status::Warn } else { Status::Good });
    c.add("انقطاع الكهرباء المفاجئ", format!("{} مرة", l(num(u64_at(g, 144) as f64, 0))));
}

/// Makers publish no percentage for hard disks. This score only reflects the counters known to predict failure.
fn hdd_score(pending: u64, uncorrectable: u64, reallocated: u64, reported: u64, tripped: bool) -> u32 {
    let mut s = 100.0f64;
    let mut take = |n: u64, base: f64, per: f64, cap: f64| {
        if n > 0 {
            s -= (base + n as f64 * per).min(cap);
        }
    };
    take(pending, 12.0, 1.0, 50.0);
    if uncorrectable != pending {
        take(uncorrectable, 12.0, 1.0, 50.0);
    }
    take(reallocated, 8.0, 0.25, 45.0);
    take(reported, 3.0, 0.5, 20.0);
    if tripped {
        s = s.min(10.0);
    }
    s.max(0.0) as u32
}

/// Remaining life of a SATA SSD as (percent, where it came from).
fn ssd_life(d: &Disk) -> Option<(u32, String)> {
    if let Some(u) = d.endurance_used {
        return Some((100u32.saturating_sub(u), "Device Statistics".into()));
    }
    let m = d.model.to_uppercase();
    let order: &[u8] = if m.contains("SAMSUNG") {
        &[177, 231, 202]
    } else if m.contains("INTEL") {
        &[233, 231]
    } else if m.contains("CRUCIAL") || m.starts_with("CT") || m.contains("MICRON") {
        &[202, 231]
    } else {
        &[231, 202, 169, 177]
    };
    order.iter().find_map(|&id| {
        let a = d.attr(id)?;
        let v = if id == 169 { (a.raw & 0xFF) as u32 } else { a.value as u32 };
        (v <= 100).then(|| (v, format!("SMART #{id}")))
    })
}

fn from_ata(d: &Disk, c: &mut Component) {
    let ssd = d.rotational == Some(false);
    let (realloc, pending, unc, crc, reported) = (d.raw(5), d.raw(197), d.raw(198), d.raw(199).unwrap_or(0), d.raw(187).unwrap_or(0));
    let tripped = d.attrs.iter().find(|a| a.prefail && a.threshold > 0 && a.value > 0 && a.value <= a.threshold);
    let (p, u, r) = (pending.unwrap_or(0), unc.unwrap_or(0), realloc.unwrap_or(0));
    c.info = Status::Good;

    if ssd {
        match ssd_life(d) {
            Some((life, src)) => {
                c.health_note = format!("العمر المتبقي من {}", l(src));
                wear(c, life);
            }
            None => c.health_note = "الـ SSD ده مش بيبلّغ عن نسبة العمر المتبقي".into(),
        }
        if p > 0 || u > 0 || reported > 0 {
            c.find(Status::Warn, "متسجل عليه أخطاء قراءة مش بتتصلح.");
        }
    } else {
        c.health = Some(hdd_score(p, u, r, reported, tripped.is_some()));
        c.health_note = "تقدير من عدادات الأعطال في SMART".into();
        let level = |n: u64, bad: u64| if n > bad { Status::Bad } else { Status::Warn };
        if p > 0 {
            c.find(level(p, 20), format!("{} سيكتور معلّق: الهارد مش عارف يقراهم، وده أهم علامة إنه بيموت.", l(num(p as f64, 0))));
        }
        if u > 0 && u != p {
            c.find(level(u, 20), format!("{} سيكتور تالف ومش بيتصلح.", l(num(u as f64, 0))));
        }
        if r > 0 {
            c.find(level(r, 100), format!("{} سيكتور تالف اتبدل من الاحتياطي.", l(num(r as f64, 0))));
        }
        if reported > 0 {
            c.find(Status::Warn, format!("{} خطأ قراءة وصل للويندوز قبل كده.", l(num(reported as f64, 0))));
        }
    }
    if let Some(a) = tripped {
        c.find(Status::Bad, format!("الهارد نفسه بيحذر من عطل قريب ({}). انقل البيانات فورًا.", l(attr_name(a.id))));
    }
    if crc > 0 {
        let s = format!("{} خطأ في نقل البيانات. غالبًا من كابل الساتا مش من الهارد، وممكن يكونوا قدام.", l(num(crc as f64, 0)));
        if crc > 200 { c.find(Status::Warn, s) } else { c.note(s) }
    }
    if let Some(t) = d.raw(194).or(d.raw(190)).map(|t| (t & 0xFF) as f64).filter(|t| *t > 0.0 && *t < 120.0) {
        let (warn, bad) = if ssd { (60.0, 70.0) } else { (50.0, 60.0) };
        let ts = if t >= bad { Status::Bad } else if t >= warn { Status::Warn } else { Status::Good };
        c.add_st("الحرارة", temp(t), ts);
        if ts > Status::Good {
            c.find(ts, format!("حرارة الهارد عالية ({}).", temp(t)));
        }
    }
    if let Some(h) = d.raw(9) {
        hours(c, h);
        if !ssd && (40_000..200_000).contains(&h) {
            c.note("الهارد اشتغل وقت طويل. حتى لو سليم، خلي عندك نسخة احتياطية.");
        }
    }
    if let Some(n) = d.raw(12) {
        c.add("مرات التشغيل", l(num(n as f64, 0)));
    }
    for (name, v) in [("سيكتورات اتبدلت", realloc), ("سيكتورات معلّقة", pending), ("سيكتورات تالفة", unc)] {
        if let Some(n) = v {
            c.add_st(name, l(num(n as f64, 0)), if n > 0 { Status::Warn } else { Status::Good });
        }
    }
    if let Some(id) = &d.identify {
        let (cap, cur) = (u16_at(id, 152), (u16_at(id, 154) >> 1 & 7) as usize);
        let max = if cap & 8 != 0 { 3 } else if cap & 4 != 0 { 2 } else { 1 };
        let names = ["", "1.5 Gb/s", "3 Gb/s", "6 Gb/s"];
        if cap != 0xFFFF && (1..=3).contains(&cur) {
            c.add_st("سرعة وصلة SATA", l(names[cur]), if cur < max { Status::Warn } else { Status::Good });
            if cur < max && ssd {
                c.find(Status::Warn, format!("الـ SSD شغال على {} وهو بيدعم {}. غيّر الكابل أو مدخل الساتا.", l(names[cur]), l(names[max])));
            }
        }
    }
    c.table_title = "كل بيانات SMART".into();
    c.table.push(["ID", "Attribute", "Value", "Worst", "Limit", "Raw"].map(String::from).to_vec());
    for a in &d.attrs {
        c.table.push(vec![a.id.to_string(), attr_name(a.id).into(), a.value.to_string(), a.worst.to_string(), a.threshold.to_string(), a.raw.to_string()]);
    }
}

fn attr_name(id: u8) -> &'static str {
    match id {
        1 => "Read Error Rate",
        2 => "Throughput",
        3 => "Spin-Up Time",
        4 => "Start/Stop Count",
        5 => "Reallocated Sectors",
        7 => "Seek Error Rate",
        9 => "Power-On Hours",
        10 => "Spin Retry Count",
        11 => "Calibration Retry",
        12 => "Power Cycles",
        169 => "Remaining Life",
        170 => "Reserved Blocks",
        171 | 181 => "Program Fail Count",
        172 | 182 => "Erase Fail Count",
        173 | 177 => "Wear Leveling",
        174 => "Unexpected Power Loss",
        179 => "Used Reserved Blocks",
        183 => "SATA Downshift",
        184 => "End-to-End Error",
        187 => "Reported Uncorrectable",
        188 => "Command Timeout",
        189 => "High Fly Writes",
        190 => "Airflow Temperature",
        191 => "G-Sense Error",
        192 => "Power-Off Retract",
        193 => "Load Cycle Count",
        194 => "Temperature",
        195 => "ECC Recovered",
        196 => "Reallocation Events",
        197 => "Pending Sectors",
        198 => "Offline Uncorrectable",
        199 => "CRC Errors (cable)",
        200 => "Write Error Rate",
        202 => "Percent Lifetime",
        230 => "Drive Life",
        231 => "SSD Life Left",
        232 => "Available Reserve",
        233 => "Media Wearout",
        240 => "Head Flying Hours",
        241 => "Total Written",
        242 => "Total Read",
        _ => "Vendor specific",
    }
}

// ---------- read tests (never write) ----------

/// Small deterministic generator, enough for picking positions and patterns.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn open_raw(path: &str) -> Result<Handle, String> {
    win::open(path, win::READ, win::NO_BUFFERING).map_err(|e| match e {
        5 => "محتاج تشغيل البرنامج كمسؤول (Administrator).".to_string(),
        e => format!("مقدرتش أفتح الهارد (كود {}).", l(e.to_string())),
    })
}

pub fn quick_test(d: &Disk, path: &str, ctx: &Ctx) -> Result<TestResult, String> {
    const BLK: usize = 2 << 20;
    let mut r = TestResult::new(QUICK);
    let hdd = d.rotational == Some(true);
    let mut pages = win::Pages::new(BLK).ok_or("الذاكرة مش كفاية")?;
    let buf = pages.slice();
    let h = open_raw(path)?;
    let blocks = d.size / BLK as u64;
    if blocks < 16 {
        return Err("القرص صغير جدًا على الاختبار.".into());
    }
    let last = blocks - 1;
    win::read_at(&h, 0, buf); // wakes a sleeping disk before timing starts

    let (mut errors, mut slow, mut worst) = (0u32, 0u32, 0.0f64);
    let mut zones = vec![];
    for z in 0..5u64 {
        ctx.report(z as f64 * 9.0, format!("سرعة القراءة عند {} من الهارد", pct(z as f64 * 25.0)));
        let mut b = (last as f64 * z as f64 / 4.0 * 0.995) as u64;
        win::read_at(&h, b * BLK as u64, buf);
        let (t, mut done) = (Instant::now(), 0u64);
        while t.elapsed().as_millis() < 2500 && b + 1 < last && !ctx.cancelled() {
            b += 1;
            if win::read_at(&h, b * BLK as u64, buf).0 { done += BLK as u64 } else { errors += 1 }
        }
        if done > 0 {
            zones.push(done as f64 / 1e6 / t.elapsed().as_secs_f64());
        }
    }

    let mut rng = Rng(12345);
    let n = if hdd { 250 } else { 4000 };
    let (mut sum, mut ok) = (0.0, 0);
    for i in 0..n {
        if ctx.cancelled() {
            break;
        }
        if i % 50 == 0 {
            ctx.report(45.0 + 15.0 * i as f64 / n as f64, "زمن الوصول العشوائي");
        }
        let pos = rng.next() % (last * (BLK as u64 / 4096)) * 4096;
        let (good, ms) = win::read_at(&h, pos, &mut buf[..4096]);
        if good {
            sum += ms;
            ok += 1;
        } else {
            errors += 1;
        }
    }

    let n = if hdd { 500 } else { 2000 };
    for i in 0..n {
        if ctx.cancelled() {
            break;
        }
        if i % 10 == 0 {
            ctx.report(60.0 + 40.0 * i as f64 / n as f64, format!("عينة من السطح: {} من {}", l(i.to_string()), l(n.to_string())));
        }
        let b = ((i as f64 + rng.unit()) / n as f64 * last as f64) as u64;
        let (good, ms) = win::read_at(&h, b * BLK as u64, &mut buf[..1 << 20]);
        if !good {
            errors += 1;
        } else {
            worst = worst.max(ms);
            slow += (ms > 500.0) as u32;
        }
    }
    if ctx.cancelled() {
        r.cancelled = true;
        r.summary = "اتوقف قبل ما يخلص".into();
        return Ok(r);
    }

    let max = zones.iter().cloned().fold(0.0, f64::max);
    let min = zones.iter().cloned().fold(f64::MAX, f64::min);
    let lat = sum / ok.max(1) as f64;
    let expect = if d.bus == NVME { 900.0 } else if d.is_usb() { 25.0 } else if hdd { 90.0 } else { 350.0 };
    let mut speed = if max < expect * 0.5 { Status::Bad } else if max < expect { Status::Warn } else { Status::Good };
    if d.is_usb() {
        speed = speed.min(Status::Warn); // may only be a USB 2 port
    }
    let lat_st = if lat > if hdd { 30.0 } else { 1.5 } { Status::Warn } else { Status::Good };
    r.st = Status::Good;
    r.judge("أعلى سرعة قراءة", mbps(max), speed);
    r.add("أقل سرعة قراءة", mbps(if min == f64::MAX { 0.0 } else { min }));
    r.judge("زمن الوصول", l(format!("{} ms", num(lat, 2))), lat_st);
    r.add("أبطأ بلوك", l(format!("{} ms", num(worst, 0))));
    r.judge("أخطاء قراءة", l(errors.to_string()), if errors > 0 { Status::Bad } else { Status::Good });
    if slow > 0 {
        r.judge("بلوكات بطيئة جدًا", l(slow.to_string()), Status::Warn);
    }
    r.summary = if errors > 0 {
        "فيه أماكن مش بتتقري. انقل البيانات واعمل مسح كامل.".into()
    } else if speed > Status::Good {
        format!("القراءة أبطأ من الطبيعي للنوع ده ({}).", mbps(max))
    } else if slow > 0 || lat_st > Status::Good {
        "شغال، بس فيه أماكن بطيئة. لو الهارد كان مشغول وقتها عيد الاختبار.".into()
    } else {
        format!("القراءة سليمة، وأعلى سرعة {}.", mbps(max))
    };
    Ok(r)
}

pub fn full_scan(d: &Disk, path: &str, ctx: &Ctx) -> Result<TestResult, String> {
    const BLK: usize = 4 << 20;
    const SUB: usize = 64 << 10;
    let mut r = TestResult::new(FULL);
    let mut pages = win::Pages::new(BLK).ok_or("الذاكرة مش كفاية")?;
    let buf = pages.slice();
    let h = open_raw(path)?;
    let end = d.size / BLK as u64 * BLK as u64;
    let (mut pos, mut bad, mut slow, mut very_slow) = (0u64, 0u32, 0u32, 0u32);
    let mut bad_at = vec![];
    let start = Instant::now();
    let mut ui = Instant::now();
    while pos < end && !ctx.cancelled() && bad < 500 {
        let (ok, ms) = win::read_at(&h, pos, buf);
        if ok {
            very_slow += (ms > 1000.0) as u32;
            slow += (ms > 300.0 && ms <= 1000.0) as u32;
        } else {
            for o in (0..BLK).step_by(SUB) {
                if ctx.cancelled() {
                    break;
                }
                if !win::read_at(&h, pos + o as u64, &mut buf[..SUB]).0 {
                    bad += 1;
                    if bad_at.len() < 8 {
                        bad_at.push(format!("{} GB", num((pos + o as u64) as f64 / 1e9, 2)));
                    }
                }
            }
        }
        pos += BLK as u64;
        if ui.elapsed().as_millis() > 300 {
            ui = Instant::now();
            let sp = pos as f64 / 1e6 / start.elapsed().as_secs_f64();
            ctx.report(
                100.0 * pos as f64 / end as f64,
                format!("{} من {} · {} · باقي {} · أجزاء تالفة: {}", disk_size(pos as f64), disk_size(end as f64), mbps(sp), duration((end - pos) as f64 / 1e6 / sp), l(bad.to_string())),
            );
        }
    }
    r.add("متوسط السرعة", mbps(pos as f64 / 1e6 / start.elapsed().as_secs_f64().max(0.001)));
    r.add("اتفحص", format!("{} من {}", disk_size(pos as f64), disk_size(end as f64)));
    r.add_st("أجزاء تالفة (64KB)", l(bad.to_string()), if bad > 0 { Status::Bad } else { Status::Good });
    r.add_st("أبطأ من ثانية", l(very_slow.to_string()), if very_slow > 5 { Status::Warn } else { Status::Good });
    r.add("بطيئة", l(slow.to_string()));
    if !bad_at.is_empty() {
        r.add("أماكن التلف", l(bad_at.join(", ")));
    }
    if bad > 0 {
        r.st = Status::Bad;
        r.summary = "فيه باد سيكتور. الهارد ده مش آمن للبيانات.".into();
    } else if pos < end {
        r.cancelled = true;
        r.summary = format!("اتوقف عند {}، ومفيش تلف لحد هنا.", pct(100.0 * pos as f64 / end as f64));
    } else if very_slow > 5 {
        r.st = Status::Warn;
        r.summary = "مفيش باد سيكتور، بس فيه أماكن بطيئة جدًا.".into();
    } else {
        r.st = Status::Good;
        r.summary = "السطح كله اتقرا من غير أي خطأ.".into();
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(list: &[(u8, u8, u8, u64)]) -> Vec<u8> {
        let mut b = vec![0u8; 512];
        for (i, (id, flags, val, raw)) in list.iter().enumerate() {
            let o = 2 + i * 12;
            b[o] = *id;
            b[o + 1] = *flags;
            b[o + 3] = *val;
            b[o + 4] = *val;
            b[o + 5..o + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        b
    }
    fn hdd(list: &[(u8, u8, u8, u64)], limits: &[(u8, u8, u8, u64)]) -> Component {
        let mut thr = vec![0u8; 512];
        for (i, (id, _, limit, _)) in limits.iter().enumerate() {
            thr[2 + i * 12] = *id;
            thr[3 + i * 12] = *limit;
        }
        let attrs = parse_smart(&table(list), Some(&thr));
        component(&Disk { rotational: Some(true), size: 1_000_000_000_000, attrs, source: "SMART", ..Default::default() })
    }

    #[test]
    fn healthy_hdd() {
        let c = hdd(&[(5, 1, 100, 0), (9, 0, 90, 0x1234_0000_2710), (194, 0, 65, 0x0012_0000_0023), (197, 0, 100, 0), (198, 0, 100, 0)], &[(5, 0, 36, 0)]);
        assert_eq!((c.health, c.info), (Some(100), Status::Good));
        assert!(c.metrics.iter().any(|m| m.value.contains("35 °C")));
        assert!(c.metrics.iter().any(|m| m.value.contains("10,000")), "hours must ignore the packed upper bits");
    }
    #[test]
    fn failing_hdd() {
        let c = hdd(&[(5, 1, 100, 4), (9, 0, 90, 5), (197, 0, 100, 60), (198, 0, 100, 60)], &[]);
        assert_eq!(c.info, Status::Bad);
        assert!(c.health.unwrap() < 50);
        let c = hdd(&[(5, 1, 20, 0), (9, 0, 90, 5), (197, 0, 100, 0)], &[(5, 0, 36, 0)]);
        assert_eq!((c.health, c.info), (Some(10), Status::Bad), "a tripped threshold overrides everything");
    }
    #[test]
    fn ssd_life_sources() {
        let mk = |model: &str, a: &[(u8, u8, u8, u64)]| Disk { model: model.into(), rotational: Some(false), attrs: parse_smart(&table(a), None), ..Default::default() };
        assert_eq!(ssd_life(&mk("Samsung SSD 860", &[(177, 0, 93, 120), (5, 1, 100, 0), (9, 0, 9, 1)])).unwrap().0, 93);
        assert_eq!(ssd_life(&mk("CT500MX500", &[(202, 0, 71, 29), (5, 1, 100, 0), (9, 0, 9, 1)])).unwrap().0, 71);
        assert_eq!(ssd_life(&mk("Generic", &[(5, 1, 100, 0), (9, 0, 9, 1), (12, 0, 9, 1)])), None);
        let mut d = mk("Any", &[(231, 0, 50, 0)]);
        d.endurance_used = Some(4);
        assert_eq!(ssd_life(&d).unwrap().0, 96);
    }
    #[test]
    fn nvme_log() {
        let mut g = vec![0u8; 512];
        g[1..3].copy_from_slice(&318u16.to_le_bytes());
        (g[3], g[4], g[5]) = (100, 10, 7);
        g[48..56].copy_from_slice(&20_000_000u64.to_le_bytes());
        let c = component(&Disk { bus: NVME, nvme: Some(g.clone()), size: 500_000_000_000, ..Default::default() });
        assert_eq!((c.health, c.info), (Some(93), Status::Good));
        assert!(c.metrics.iter().any(|m| m.value.contains("45 °C")) && c.metrics.iter().any(|m| m.value.contains("10.2 TB")));
        (g[0], g[3], g[5]) = (4, 3, 120);
        let c = component(&Disk { bus: NVME, nvme: Some(g), size: 500_000_000_000, ..Default::default() });
        assert_eq!((c.health, c.info), (Some(0), Status::Bad));
    }
}
