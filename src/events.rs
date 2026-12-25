//! What Windows already recorded: sudden shutdowns, hardware errors, crashes, missing drivers.
use crate::model::*;
use crate::win;
use windows::core::HSTRING;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::System::EventLog::*;

pub const DAYS: u32 = 90;

#[derive(Default, Clone, Debug)]
pub struct Problem {
    pub name: String,
    pub code: u32,
    pub display: bool,
}

#[derive(Default, Clone, Debug)]
pub struct Log {
    pub power_loss: Vec<String>,
    pub blue_screens: Vec<String>,
    pub fatal_hw: Vec<String>,
    pub corrected_mem: Vec<String>,
    pub corrected_other: Vec<String>,
    /// (date, disk number)
    pub disk: Vec<(String, u32)>,
    pub gpu_resets: Vec<String>,
    pub problems: Vec<Problem>,
}

/// Matching events of the System log as XML, newest first.
fn query(filter: &str) -> Vec<String> {
    let ms = DAYS as u64 * 86_400_000;
    let q = format!("*[System[{filter} and TimeCreated[timediff(@SystemTime) <= {ms}]]]");
    let mut out = vec![];
    unsafe {
        let Ok(h) = EvtQuery(None, &HSTRING::from("System"), &HSTRING::from(q), EvtQueryChannelPath.0 | EvtQueryReverseDirection.0) else { return out };
        let mut batch = [0isize; 32];
        let mut n = 0u32;
        while out.len() < 500 && EvtNext(h, &mut batch, 2000, 0, &mut n).is_ok() {
            for &e in &batch[..n as usize] {
                let e = EVT_HANDLE(e);
                let mut buf = vec![0u16; 32 * 1024];
                let (mut used, mut props) = (0u32, 0u32);
                if EvtRender(None, e, EvtRenderEventXml.0, buf.len() as u32 * 2, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut props).is_ok() {
                    out.push(win::wide(&buf));
                }
                let _ = EvtClose(e);
            }
        }
        let _ = EvtClose(h);
    }
    out
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    Some(&s[i..i + s[i..].find(b)?])
}
fn date(xml: &str) -> String {
    between(xml, "SystemTime='", "'").and_then(|t| t.get(..10)).unwrap_or("").to_string()
}
/// Value of a named EventData item; Windows writes either quote style.
fn data(xml: &str, name: &str) -> u64 {
    let v = between(xml, &format!("Name='{name}'>"), "<").or_else(|| between(xml, &format!("Name=\"{name}\">"), "<")).unwrap_or("0").trim();
    v.strip_prefix("0x").map_or_else(|| v.parse().ok(), |h| u64::from_str_radix(h, 16).ok()).unwrap_or(0)
}
fn disk_number(xml: &str) -> u32 {
    between(xml, r"\Device\Harddisk", r"\").and_then(|n| n.parse().ok()).unwrap_or(u32::MAX)
}
fn dates(filter: &str) -> Vec<String> {
    query(filter).iter().map(|x| date(x)).collect()
}

pub fn read() -> Log {
    let mut log = Log::default();
    for x in query("Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)") {
        // 41 covers blue screens and holding the power button too; only the rest is a real power cut.
        if data(&x, "BugcheckCode") != 0 {
            log.blue_screens.push(date(&x));
        } else if data(&x, "PowerButtonTimestamp") == 0 {
            log.power_loss.push(date(&x));
        }
    }
    let whea = |ids: &str| dates(&format!("Provider[@Name='Microsoft-Windows-WHEA-Logger'] and ({ids})"));
    log.fatal_hw = whea("EventID=1 or EventID=18 or EventID=20 or EventID=46");
    log.corrected_mem = whea("EventID=47");
    log.corrected_other = whea("EventID=17 or EventID=19");
    log.disk = query("Provider[@Name='disk'] and (EventID=7 or EventID=11 or EventID=51 or EventID=52 or EventID=153 or EventID=154)").iter().map(|x| (date(x), disk_number(x))).collect();
    log.gpu_resets = dates("Provider[@Name='Display'] and (EventID=4101)");
    log.problems = problem_devices();
    log
}

fn problem_devices() -> Vec<Problem> {
    let mut out = vec![];
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, None, None, DIGCF_PRESENT | DIGCF_ALLCLASSES) else { return out };
        for i in 0.. {
            let mut d = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            let (mut st, mut code) = (CM_DEVNODE_STATUS_FLAGS(0), CM_PROB(0));
            if CM_Get_DevNode_Status(&mut st, &mut code, d.DevInst, 0) != CR_SUCCESS || st.0 & DN_HAS_PROBLEM.0 == 0 {
                continue;
            }
            if code.0 == 22 || code.0 == 45 {
                continue; // disabled on purpose, or unplugged
            }
            let prop = |p| {
                let mut b = [0u8; 1024];
                let _ = SetupDiGetDeviceRegistryPropertyW(set, &d, p, None, Some(&mut b), None);
                let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                win::wide(&w)
            };
            let mut name = prop(SPDRP_FRIENDLYNAME);
            if name.is_empty() {
                name = prop(SPDRP_DEVICEDESC);
            }
            if name.is_empty() {
                name = prop(SPDRP_HARDWAREID);
            }
            out.push(Problem { name, code: code.0, display: prop(SPDRP_CLASS).eq_ignore_ascii_case("Display") });
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    out
}

fn line(v: &[String]) -> String {
    if v.is_empty() {
        return "ولا مرة".into();
    }
    format!("{} مرة، آخرها {}", count(v.len()), l(&v[0]))
}
/// Reading stops at 500 events, so say so instead of showing a cut-off number as exact.
fn count(n: usize) -> String {
    if n >= 500 { format!("أكتر من {}", l("500")) } else { l(n.to_string()) }
}

/// `connected` holds the numbers of the disks present now.
pub fn component(log: &Log, connected: &[u32]) -> Component {
    let mut c = Component::new(Cat::System, "سجل الأعطال");
    c.subtitle = format!("اللي ويندوز سجله آخر {} يوم", l(DAYS.to_string()));
    c.info = Status::Good;
    let mark = |v: &[String], s: Status| if v.is_empty() { Status::Good } else { s };
    c.add_st("انقطاع مفاجئ للجهاز", line(&log.power_loss), mark(&log.power_loss, Status::Warn));
    c.add_st("شاشة زرقا", line(&log.blue_screens), mark(&log.blue_screens, Status::Warn));
    c.add_st("أعطال هاردوير قاتلة", line(&log.fatal_hw), mark(&log.fatal_hw, Status::Bad));
    c.add_st("أخطاء رامات اتصلحت", line(&log.corrected_mem), mark(&log.corrected_mem, Status::Warn));
    c.add_st("أخطاء هاردوير اتصلحت", line(&log.corrected_other), mark(&log.corrected_other, Status::Warn));
    let (here, gone): (Vec<_>, Vec<_>) = log.disk.iter().cloned().partition(|(_, n)| connected.contains(n));
    let only = |v: &[(String, u32)]| v.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
    c.add_st("أخطاء هاردات", line(&only(&here)), mark(&only(&here), Status::Warn));
    c.add_st("كارت الشاشة وقع ورجع", line(&log.gpu_resets), mark(&log.gpu_resets, Status::Warn));
    if !log.power_loss.is_empty() {
        c.find(Status::Warn, "الجهاز فصل فجأة قبل كده. السبب ممكن يكون الباور أو السخونة أو قطع الكهرباء نفسها.");
    }
    if !log.blue_screens.is_empty() {
        c.find(Status::Warn, "ظهرت شاشة زرقا قبل كده. لو اتكررت ابدأ باختبار الرامات.");
    }
    if !log.fatal_hw.is_empty() {
        c.find(Status::Bad, "ويندوز سجل عطل هاردوير قاتل (WHEA). غالبًا المعالج أو البوردة أو كسر سرعة غير مستقر.");
    }
    if !log.corrected_mem.is_empty() {
        c.find(Status::Warn, "الرامات عملت أخطاء اتصلحت تلقائي. شغّل اختبار الرامات العميق.");
    }
    if !log.corrected_other.is_empty() {
        c.find(Status::Warn, "فيه أخطاء هاردوير اتصلحت تلقائي، غالبًا من وصلة PCIe أو المعالج.");
    }
    let mut numbers: Vec<u32> = here.iter().map(|x| x.1).collect();
    numbers.sort();
    numbers.dedup();
    for n in numbers {
        c.find(Status::Warn, format!("فيه أخطاء قراءة أو كتابة متسجلة على هارد رقم {}. اعمل له مسح سطح كامل.", l(n.to_string())));
    }
    if let Some((day, _)) = gone.first() {
        c.note(format!("فيه {} خطأ متسجلين يوم {} على هارد أو فلاشة مش متوصلين دلوقتي. لو لسه عندك، اختبرهم.", count(gone.len()), l(day)));
    }
    if !log.gpu_resets.is_empty() {
        c.find(Status::Warn, "تعريف كارت الشاشة وقف ورجع قبل كده. شغّل اختبار كارت الشاشة.");
    }
    for p in &log.problems {
        let why = if p.code == 28 { "التعريف مش متسطب" } else { "سطّب التعريف من جديد، ولو اتكررت يبقى القطعة نفسها" };
        c.find(Status::Warn, format!("{} مش شغال (كود {}). {}.", l(&p.name), l(p.code.to_string()), why));
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn event_xml() {
        let x = "<Event><System><TimeCreated SystemTime='2026-11-02T10:11:12.1Z'/></System><EventData><Data Name='BugcheckCode'>26</Data><Data Name='PowerButtonTimestamp'>0x1f</Data></EventData></Event>";
        assert_eq!(disk_number(r"<Data>\Device\Harddisk3\DR5</Data>"), 3);
        assert_eq!(date(x), "2026-11-02");
        assert_eq!((data(x, "BugcheckCode"), data(x, "PowerButtonTimestamp"), data(x, "Nope")), (26, 31, 0));
    }
}
