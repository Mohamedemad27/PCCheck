//! Ties the readers together: scans the PC, builds the component list and runs one test by id.
use crate::events::Log;
use crate::gpu::Gpu;
use crate::model::*;
use crate::ram::Board;
use crate::{battery, cpu, disks, events, flash, gpu, power, ram, win};

#[derive(Default, Clone)]
pub struct Hardware {
    pub board: Board,
    pub disks: Vec<disks::Disk>,
    pub gpus: Vec<Gpu>,
    pub log: Log,
    pub name: String,
    pub windows: String,
}

fn windows_name() -> String {
    const K: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = win::reg_string(K, "CurrentBuild");
    let mut name = win::reg_string(K, "ProductName");
    if build.parse::<u32>().unwrap_or(0) >= 22000 {
        name = name.replace("Windows 10", "Windows 11"); // Microsoft never updated this value
    }
    format!("{} {} ({})", name, win::reg_string(K, "DisplayVersion"), build)
}

/// `interrupted` is the heavy test that a sudden restart cut off last time, if any.
pub fn scan(interrupted: Option<&str>) -> (Hardware, Vec<Component>) {
    let mut hw = Hardware { name: std::env::var("COMPUTERNAME").unwrap_or_default(), windows: windows_name(), ..Default::default() };
    // A sleeping disk or a slow event log should not hold up the rest.
    std::thread::scope(|s| {
        let log = s.spawn(events::read);
        let gpus = s.spawn(gpu::enumerate);
        let disks = s.spawn(|| {
            let mut v = disks::enumerate();
            v.iter_mut().for_each(disks::read_health);
            v
        });
        hw.board = ram::read_board();
        hw.log = log.join().unwrap_or_default();
        hw.gpus = gpus.join().unwrap_or_default();
        hw.disks = disks.join().unwrap_or_default();
    });

    let mut list = vec![];
    for d in hw.disks.iter().filter(|d| !d.is_flash()) {
        let mut c = disks::component(d);
        if d.is_usb() {
            flash::add_tests(&mut c, d);
        }
        list.push(c);
    }
    list.push(ram::component(&hw.board));
    list.push(cpu::component());
    let display: Vec<_> = hw.log.problems.iter().filter(|p| p.display).cloned().collect();
    list.extend(gpu::components(&hw.gpus, &display));
    list.push(power::component(&hw.log, interrupted, hw.board.laptop));
    list.extend(hw.disks.iter().filter(|d| d.is_flash()).map(flash::component));
    list.extend(battery::components());
    list.push(events::component(&hw.log, &hw.disks.iter().map(|d| d.index).collect::<Vec<_>>()));
    (hw, list)
}

/// Rough running time, for the "about N minutes" on the full-check buttons.
pub fn seconds(id: &TestId) -> u64 {
    match id {
        TestId::DiskQuick(_) => 35,
        TestId::RamSpeed => 10,
        TestId::RamHealth(s) | TestId::Cpu(s) | TestId::GpuVram(_, s) | TestId::GpuStress(_, s) | TestId::Psu(s) => *s + 3,
        _ => 0,
    }
}

pub fn run(id: &TestId, label: &str, hw: &Hardware, ctx: &Ctx) -> TestResult {
    let heavy = matches!(id, TestId::Cpu(_) | TestId::GpuVram(..) | TestId::GpuStress(..) | TestId::Psu(_));
    win::keep_awake(true);
    if heavy {
        power::mark(label);
    }
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let disk = |i: &u32| hw.disks.iter().find(|d| d.index == *i).ok_or("الهارد مش موجود. حدّث القايمة.".to_string());
        let gpu = |i: &usize| hw.gpus.iter().find(|g| g.index == *i).ok_or("كارت الشاشة مش موجود.".to_string());
        match id {
            TestId::DiskQuick(i) => disk(i).and_then(|d| disks::quick_test(d, &d.path(), ctx)),
            TestId::DiskFull(i) => disk(i).and_then(|d| disks::full_scan(d, &d.path(), ctx)),
            TestId::RamSpeed => ram::speed_test(&hw.board, ctx),
            TestId::RamHealth(s) => ram::health_test(*s, ctx),
            TestId::Cpu(s) => cpu::stress_test(*s, ctx),
            TestId::GpuVram(i, s) => gpu(i).and_then(|g| gpu::vram_test(g, *s, ctx)),
            TestId::GpuStress(i, s) => gpu(i).and_then(|g| gpu::stress_test(g, *s, ctx)),
            TestId::Psu(s) => power::test(&hw.gpus, *s, ctx),
            TestId::FlashQuick(d) => flash::run(flash::QUICK, &format!("{d}\\"), 1 << 30, ctx),
            TestId::FlashFull(d) => flash::run(flash::FULL, &format!("{d}\\"), u64::MAX, ctx),
        }
    }));
    if heavy {
        power::unmark();
    }
    win::keep_awake(false);
    let fail = |text: String| TestResult { cancelled: true, summary: text, ..TestResult::new(label) };
    match outcome {
        Ok(Ok(r)) => r,
        Ok(Err(text)) => {
            let mut r = fail(text);
            // A card that crashes or disappears mid-test is a finding, not a failed measurement.
            if matches!(id, TestId::GpuVram(..) | TestId::GpuStress(..)) && (r.summary.contains("وقع") || r.summary.contains("عن الاستجابة")) {
                (r.st, r.cancelled) = (Status::Bad, false);
            }
            r
        }
        Err(_) => fail("الاختبار وقف بسبب خطأ غير متوقع في البرنامج.".into()),
    }
}

fn names(list: &[&Component]) -> String {
    let mut v: Vec<String> = vec![];
    for c in list {
        let n = if matches!(c.cat, Cat::Disk | Cat::Flash | Cat::Gpu) { l(&c.title) } else { c.cat.title().to_string() };
        if !v.contains(&n) {
            v.push(n);
        }
    }
    v.join("، ")
}

/// One line for the whole PC, plus a second line saying what it rests on.
pub fn verdict(list: &[Component]) -> (Status, String, String) {
    let with = |s: Status| list.iter().filter(|c| c.overall() == s).collect::<Vec<_>>();
    let (bad, warn) = (with(Status::Bad), with(Status::Warn));
    let untested: Vec<&Component> = list.iter().filter(|c| c.pending().next().is_some()).collect();
    let rest = if untested.is_empty() { "كل الاختبارات الأساسية اتعملت.".to_string() } else { format!("لسه مكملش اختباره: {}.", names(&untested)) };
    if !bad.is_empty() {
        let also = if warn.is_empty() { String::new() } else { format!("راجع كمان: {}. ", names(&warn)) };
        (Status::Bad, format!("فيه مشكلة في: {}", names(&bad)), also + &rest)
    } else if !warn.is_empty() {
        (Status::Warn, format!("محتاج تراجع: {}", names(&warn)), rest)
    } else if untested.is_empty() {
        (Status::Good, "الجهاز سليم".into(), rest)
    } else {
        (Status::Unknown, "مفيش مشاكل ظاهرة لحد دلوقتي".into(), rest)
    }
}

pub fn identity(hw: &Hardware) -> Vec<(&'static str, String)> {
    let b = &hw.board;
    let mut v = vec![("اسم الجهاز", l(&hw.name)), ("ويندوز", l(&hw.windows)), ("اللوحة الأم", l(format!("{} {}", b.maker, b.product))), ("البايوس", l(&b.bios))];
    if b.laptop {
        v.insert(1, ("الموديل", l(&b.system)));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verdict_never_claims_health_without_tests() {
        let mut c = Component::new(Cat::Ram, "الرامات");
        c.tests.push(TestDef::new(TestId::RamSpeed, "t", "", true, true));
        assert_eq!(verdict(&[c.clone()]).0, Status::Unknown);
        c.results.push(TestResult { name: "t".into(), cancelled: true, ..Default::default() });
        assert_eq!(verdict(&[c.clone()]).0, Status::Unknown, "a cancelled test proves nothing");
        c.set_result(TestResult { name: "t".into(), st: Status::Good, ..Default::default() });
        assert_eq!(verdict(&[c.clone()]).0, Status::Good);
        c.set_result(TestResult { name: "u".into(), st: Status::Bad, ..Default::default() });
        assert_eq!(verdict(&[c]).0, Status::Bad);
    }
}
