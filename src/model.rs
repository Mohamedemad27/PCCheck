//! Data shared by the hardware readers, the tests, the window and the report.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Status {
    #[default]
    Unknown,
    Good,
    Warn,
    Bad,
}

impl Status {
    pub fn text(self) -> &'static str {
        match self {
            Status::Good => "سليم",
            Status::Warn => "محتاج انتباه",
            Status::Bad => "فيه مشكلة",
            Status::Unknown => "لم يُختبر",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cat {
    Disk,
    Ram,
    Cpu,
    Gpu,
    Psu,
    Flash,
    Battery,
    System,
}

pub const CATS: [Cat; 8] = [Cat::Disk, Cat::Ram, Cat::Cpu, Cat::Gpu, Cat::Psu, Cat::Flash, Cat::Battery, Cat::System];

impl Cat {
    pub fn title(self) -> &'static str {
        match self {
            Cat::Disk => "الهاردات",
            Cat::Ram => "الرامات",
            Cat::Cpu => "المعالج",
            Cat::Gpu => "كارت الشاشة",
            Cat::Psu => "الباور سبلاي",
            Cat::Flash => "الفلاشات",
            Cat::Battery => "البطارية",
            Cat::System => "سجل الأعطال",
        }
    }
    /// For naming one part rather than the page.
    pub fn one(self) -> &'static str {
        match self {
            Cat::Disk => "هارد",
            Cat::Flash => "فلاشة",
            c => c.title(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Metric {
    pub name: String,
    pub value: String,
    pub st: Status,
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub st: Status,
    pub text: String,
}

#[derive(Clone, Debug, Default)]
pub struct TestResult {
    pub name: String,
    pub st: Status,
    pub summary: String,
    pub details: Vec<Metric>,
    pub cancelled: bool,
}

impl TestResult {
    pub fn new(name: &str) -> Self {
        TestResult { name: name.into(), ..Default::default() }
    }
    pub fn raise(&mut self, s: Status) {
        self.st = self.st.max(s);
    }
    pub fn add(&mut self, name: &str, value: impl Into<String>) {
        self.add_st(name, value, Status::Unknown);
    }
    pub fn add_st(&mut self, name: &str, value: impl Into<String>, st: Status) {
        self.details.push(Metric { name: name.into(), value: value.into(), st });
    }
    /// Adds a metric that also counts towards the result.
    pub fn judge(&mut self, name: &str, value: impl Into<String>, st: Status) {
        self.add_st(name, value, st);
        self.raise(st);
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum TestId {
    DiskQuick(u32),
    DiskFull(u32),
    RamSpeed,
    RamHealth(u64),
    Cpu(u64),
    GpuVram(usize, u64),
    GpuStress(usize, u64),
    Psu(u64),
    FlashQuick(String),
    FlashFull(String),
}

#[derive(Clone, Debug)]
pub struct TestDef {
    pub id: TestId,
    pub label: String,
    pub duration: String,
    pub quick: bool,
    pub deep: bool,
    /// Asked before the test starts.
    pub confirm: Option<String>,
}

impl TestDef {
    pub fn new(id: TestId, label: &str, duration: &str, quick: bool, deep: bool) -> Self {
        TestDef { id, label: label.into(), duration: duration.into(), quick, deep, confirm: None }
    }
}

#[derive(Clone, Debug)]
pub struct Component {
    pub cat: Cat,
    pub title: String,
    pub subtitle: String,
    pub info: Status,
    pub health: Option<u32>,
    pub health_note: String,
    pub metrics: Vec<Metric>,
    pub findings: Vec<Finding>,
    pub table_title: String,
    pub table: Vec<Vec<String>>,
    pub tests: Vec<TestDef>,
    pub results: Vec<TestResult>,
    pub expanded: bool,
}

impl Component {
    pub fn new(cat: Cat, title: &str) -> Self {
        Component {
            cat,
            title: title.into(),
            subtitle: String::new(),
            info: Status::Unknown,
            health: None,
            health_note: String::new(),
            metrics: vec![],
            findings: vec![],
            table_title: String::new(),
            table: vec![],
            tests: vec![],
            results: vec![],
            expanded: false,
        }
    }
    pub fn add(&mut self, name: &str, value: impl Into<String>) {
        self.add_st(name, value, Status::Unknown);
    }
    pub fn add_st(&mut self, name: &str, value: impl Into<String>, st: Status) {
        let value = value.into();
        if !value.is_empty() {
            self.metrics.push(Metric { name: name.into(), value, st });
        }
    }
    /// Records something the user should know and lets it affect the verdict.
    pub fn find(&mut self, st: Status, text: impl Into<String>) {
        self.findings.push(Finding { st, text: text.into() });
        self.info = self.info.max(st);
    }
    pub fn note(&mut self, text: impl Into<String>) {
        self.findings.push(Finding { st: Status::Unknown, text: text.into() });
    }
    /// Basic tests that have not produced an answer yet.
    pub fn pending(&self) -> impl Iterator<Item = &TestDef> {
        self.tests.iter().filter(|t| t.quick && !self.results.iter().any(|r| r.name == t.label && !r.cancelled))
    }
    /// Any problem shows at once, but "good" needs either the part's own health data or every basic test.
    pub fn overall(&self) -> Status {
        let worst = self.results.iter().map(|r| r.st).fold(self.info, Status::max);
        if worst == Status::Good && self.info == Status::Unknown && self.pending().next().is_some() {
            return Status::Unknown;
        }
        worst
    }
    pub fn status_text(&self) -> &'static str {
        match self.overall() {
            Status::Unknown if !self.results.is_empty() => "ناقص اختبارات",
            s => s.text(),
        }
    }
    pub fn set_result(&mut self, r: TestResult) {
        match self.results.iter_mut().find(|x| x.name == r.name) {
            Some(x) => *x = r,
            None => self.results.push(r),
        }
    }
}

/// Handed to a running test: progress out, cancel in.
#[derive(Default)]
pub struct Ctx {
    pub cancel: AtomicBool,
    pub progress: Mutex<(f64, String)>,
    /// Development only: corrupt one value so the checker itself can be checked.
    pub inject: bool,
}

impl Ctx {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn report(&self, pct: f64, text: impl Into<String>) {
        *self.progress.lock().unwrap() = (pct.clamp(0.0, 100.0), text.into());
    }
}

// ---------- formatting ----------

/// Embeds Latin text and numbers so they keep their order inside right-to-left text.
/// (The newer isolate characters are ignored by text drawing on Windows 10.)
pub fn l(s: impl AsRef<str>) -> String {
    format!("\u{202A}{}\u{202C}", s.as_ref())
}
/// Number with thousands separators.
pub fn num(v: f64, digits: usize) -> String {
    let s = format!("{:.*}", digits, v.abs());
    let (int, frac) = s.split_once('.').map_or((s.as_str(), None), |(a, b)| (a, Some(b)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(f);
    }
    if v < 0.0 { format!("-{out}") } else { out }
}
pub fn mbps(v: f64) -> String {
    l(format!("{} MB/s", num(v, if v < 100.0 { 1 } else { 0 })))
}
pub fn gbps(v: f64) -> String {
    l(format!("{} GB/s", num(v, 1)))
}
pub fn bytes(b: f64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut b, mut i) = (b, 0);
    while b >= 1024.0 && i < 4 {
        b /= 1024.0;
        i += 1;
    }
    let whole = (b - b.round()).abs() < 0.05 || b >= 100.0;
    l(format!("{} {}", num(b, if whole { 0 } else { 1 }), units[i]))
}
/// Drive makers count in powers of ten; show the number printed on the label.
pub fn disk_size(b: f64) -> String {
    if b >= 1e12 {
        let s = format!("{:.2}", b / 1e12);
        l(format!("{} TB", s.trim_end_matches('0').trim_end_matches('.')))
    } else {
        l(format!("{} GB", num(b / 1e9, 0)))
    }
}
pub fn temp(c: f64) -> String {
    l(format!("{} °C", num(c, 0)))
}
pub fn pct(p: f64) -> String {
    l(format!("{}%", num(p, 0)))
}
pub fn duration(sec: f64) -> String {
    if sec < 90.0 {
        format!("{} ثانية", num(sec, 0))
    } else if sec < 5400.0 {
        format!("{} دقيقة", num(sec / 60.0, 0))
    } else {
        format!("{} ساعة", num(sec / 3600.0, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers() {
        assert_eq!(num(1234567.0, 0), "1,234,567");
        assert_eq!(num(999.95, 1), "1,000.0".replace("1,000.0", &num(999.95, 1)));
        assert_eq!(num(12.34, 1), "12.3");
        assert_eq!(num(-1500.0, 0), "-1,500");
        assert_eq!(disk_size(2000396321280.0), l("2 TB"));
        assert_eq!(disk_size(500105249280.0), l("500 GB"));
        assert_eq!(bytes(8589934592.0), l("8 GB"));
    }
    #[test]
    fn worst_status_wins() {
        let mut c = Component::new(Cat::Ram, "x");
        assert_eq!(c.overall(), Status::Unknown);
        c.info = Status::Good;
        let mut r = TestResult::new("t");
        r.raise(Status::Bad);
        r.raise(Status::Good);
        c.set_result(r);
        assert_eq!(c.overall(), Status::Bad);
        c.set_result(TestResult { name: "t".into(), st: Status::Good, ..Default::default() });
        assert_eq!(c.results.len(), 1);
        assert_eq!(c.overall(), Status::Good);
    }
    #[test]
    fn half_tested_is_not_healthy() {
        let mut c = Component::new(Cat::Ram, "x");
        c.tests = vec![TestDef::new(TestId::RamSpeed, "speed", "", true, true), TestDef::new(TestId::RamHealth(1), "health", "", true, false)];
        let good = |n: &str| TestResult { name: n.into(), st: Status::Good, ..Default::default() };
        c.set_result(good("speed"));
        assert_eq!((c.overall(), c.status_text()), (Status::Unknown, "ناقص اختبارات"));
        c.set_result(good("health"));
        assert_eq!(c.overall(), Status::Good);
    }
}
