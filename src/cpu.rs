//! Processor: identity, a verified full-load stress engine, and clock/temperature sampling.
use crate::disks::Rng;
use crate::model::*;
use crate::win;
use std::arch::x86_64::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::System::Performance::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;

const KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
pub const STRESS: &str = "اختبار تحميل المعالج";

/// (processor group, bit) of every logical processor.
fn logical_list() -> Vec<(u16, u32)> {
    unsafe { (0..GetActiveProcessorGroupCount()).flat_map(|g| (0..GetActiveProcessorCount(g)).map(move |b| (g, b))).collect() }
}
pub fn logical_cores() -> usize {
    logical_list().len().max(1)
}
pub fn physical_cores() -> usize {
    let mut len = 0u32;
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut len);
        let mut b = vec![0u64; len as usize / 8 + 1];
        if GetLogicalProcessorInformationEx(RelationProcessorCore, Some(b.as_mut_ptr() as *mut _), &mut len).is_err() {
            return logical_cores();
        }
        let bytes = std::slice::from_raw_parts(b.as_ptr() as *const u8, len as usize);
        let (mut o, mut n) = (0, 0);
        while o + 8 <= bytes.len() {
            let size = win::u32_at(bytes, o + 4) as usize;
            if size == 0 {
                break;
            }
            n += 1;
            o += size;
        }
        n.max(1)
    }
}
pub fn lower_priority() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}
fn pin(group: u16, bit: u32) {
    let a = GROUP_AFFINITY { Mask: 1usize << bit, Group: group, ..Default::default() };
    unsafe {
        let _ = SetThreadGroupAffinity(GetCurrentThread(), &a, None);
    }
}

pub fn name() -> String {
    win::reg_string(KEY, "ProcessorNameString")
}

pub fn component() -> Component {
    let mut c = Component::new(Cat::Cpu, &name());
    c.subtitle = format!("{} كور · {} ثريد", l(physical_cores().to_string()), l(logical_cores().to_string()));
    if let Some(mhz) = win::reg_u32(KEY, "~MHz") {
        c.add("السرعة الأساسية", l(format!("{:.2} GHz", mhz as f64 / 1000.0)));
    }
    c.add("تعليمات الاختبار", l(if has_avx2() { "AVX2 + FMA" } else { "SSE2" }));
    c.tests.push(TestDef::new(TestId::Cpu(60), STRESS, "دقيقة", true, false));
    c.tests.push(TestDef::new(TestId::Cpu(600), "اختبار تحميل طويل", "10 دقايق", false, true));
    c
}

// ---------- the load ----------

fn has_avx2() -> bool {
    is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")
}

const ITERS: usize = 60_000;
const FLOPS_AVX: f64 = (ITERS * 10 * 4 * 2) as f64;
const FLOPS_SSE: f64 = (ITERS * 6 * 2 * 2) as f64;

/// Deterministic maths that keeps the vector units and L1 cache busy; same seed, same answer, on every core.
fn work(seed: u64, table: &[f64; 512], avx: bool) -> u64 {
    unsafe {
        if avx {
            work_avx(seed, table)
        } else {
            work_sse(seed, table)
        }
    }
}

#[target_feature(enable = "avx2,fma")]
unsafe fn work_avx(seed: u64, table: &[f64; 512]) -> u64 {
    let start = 1.0 + (seed % 1000) as f64 / 1000.0;
    let mut a = [_mm256_setzero_pd(); 10];
    for (i, x) in a.iter_mut().enumerate() {
        *x = _mm256_set1_pd(start + i as f64);
    }
    let m = _mm256_set1_pd(0.999_999_7);
    let mut n = seed | 1;
    for i in 0..ITERS {
        let p = table.as_ptr().add((i * 4) & 0x1FC);
        let v = _mm256_loadu_pd(p);
        for x in a.iter_mut() {
            *x = _mm256_fmadd_pd(*x, m, v);
        }
        n = n.wrapping_mul(0x5851_F42D_4C95_7F2D).rotate_left(17) ^ i as u64;
    }
    let mut out = n;
    for x in a {
        let mut t = [0f64; 4];
        _mm256_storeu_pd(t.as_mut_ptr(), x);
        out = t.iter().fold(out, |h, v| (h ^ v.to_bits()).wrapping_mul(0x100_0000_01B3));
    }
    out
}

unsafe fn work_sse(seed: u64, table: &[f64; 512]) -> u64 {
    let start = 1.0 + (seed % 1000) as f64 / 1000.0;
    let mut a = [_mm_setzero_pd(); 6];
    for (i, x) in a.iter_mut().enumerate() {
        *x = _mm_set1_pd(start + i as f64);
    }
    let m = _mm_set1_pd(0.999_999_7);
    let mut n = seed | 1;
    for i in 0..ITERS {
        let v = _mm_loadu_pd(table.as_ptr().add((i * 2) & 0x1FE));
        for x in a.iter_mut() {
            *x = _mm_add_pd(_mm_mul_pd(*x, m), v);
        }
        n = n.wrapping_mul(0x5851_F42D_4C95_7F2D).rotate_left(17) ^ i as u64;
    }
    let mut out = n;
    for x in a {
        let mut t = [0f64; 2];
        _mm_storeu_pd(t.as_mut_ptr(), x);
        out = t.iter().fold(out, |h, v| (h ^ v.to_bits()).wrapping_mul(0x100_0000_01B3));
    }
    out
}

fn table() -> [f64; 512] {
    let mut r = Rng(42);
    std::array::from_fn(|_| r.unit() * 1e-3 - 5e-4)
}

/// Correct answers, by majority of several different cores so one bad core cannot define "right".
fn references(avx: bool) -> Vec<u64> {
    let cores = logical_list();
    let picks: Vec<_> = (0..5).map(|i| cores[i * cores.len() / 5 % cores.len()]).collect();
    let votes: Vec<Vec<u64>> = std::thread::scope(|s| {
        let hs: Vec<_> = picks
            .iter()
            .map(|&(g, b)| {
                s.spawn(move || {
                    pin(g, b);
                    let t = table();
                    (0..16).map(|i| work(i * 7919 + 1, &t, avx)).collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    (0..16)
        .map(|i| {
            let col: Vec<u64> = votes.iter().map(|v| v[i]).collect();
            *col.iter().max_by_key(|x| col.iter().filter(|y| y == x).count()).unwrap()
        })
        .collect()
}

/// Runs verified work on every logical processor until dropped.
pub struct Load {
    stop: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub units: Arc<AtomicU64>,
    pub errors: Arc<Vec<AtomicU64>>,
    threads: Vec<JoinHandle<()>>,
    avx: bool,
}
impl Load {
    pub fn start(inject: bool) -> Load {
        let avx = has_avx2();
        let refs = Arc::new(references(avx));
        let list = logical_list();
        let mut load = Load {
            stop: Default::default(),
            pause: Default::default(),
            units: Default::default(),
            errors: Arc::new(list.iter().map(|_| AtomicU64::new(0)).collect()),
            threads: vec![],
            avx,
        };
        load.threads = list
            .into_iter()
            .enumerate()
            .map(|(n, (g, b))| {
                let (stop, pause, units, errors, refs) = (load.stop.clone(), load.pause.clone(), load.units.clone(), load.errors.clone(), refs.clone());
                std::thread::spawn(move || {
                    pin(g, b);
                    lower_priority();
                    let t = table();
                    let mut i = n as u64;
                    while !stop.load(Relaxed) {
                        if pause.load(Relaxed) {
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                        let k = i % 16;
                        let mut got = work(k * 7919 + 1, &t, avx);
                        if inject && n == 1 && i == n as u64 + 100 {
                            got ^= 1;
                        }
                        if got != refs[k as usize] {
                            errors[n].fetch_add(1, Relaxed);
                        }
                        units.fetch_add(1, Relaxed);
                        i += 1;
                    }
                })
            })
            .collect();
        load
    }
    pub fn total_errors(&self) -> u64 {
        self.errors.iter().map(|e| e.load(Relaxed)).sum()
    }
    /// "0, 3" style list of logical processors that computed something wrong.
    pub fn bad_cores(&self) -> String {
        let v: Vec<String> = self.errors.iter().enumerate().filter(|(_, e)| e.load(Relaxed) > 0).map(|(i, _)| i.to_string()).collect();
        v.join(", ")
    }
    pub fn gflops(&self, units: u64, secs: f64) -> f64 {
        units as f64 * if self.avx { FLOPS_AVX } else { FLOPS_SSE } / secs / 1e9
    }
}
impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

// ---------- sensors Windows offers without a driver ----------

pub struct Perf {
    q: PDH_HQUERY,
    perf: PDH_HCOUNTER,
    freq: PDH_HCOUNTER,
    zone: PDH_HCOUNTER,
}
impl Perf {
    pub fn new() -> Option<Perf> {
        unsafe {
            let mut p = Perf { q: Default::default(), perf: Default::default(), freq: Default::default(), zone: Default::default() };
            if PdhOpenQueryW(None, 0, &mut p.q) != 0 {
                return None;
            }
            PdhAddEnglishCounterW(p.q, w!(r"\Processor Information(_Total)\% Processor Performance"), 0, &mut p.perf);
            PdhAddEnglishCounterW(p.q, w!(r"\Processor Information(_Total)\Processor Frequency"), 0, &mut p.freq);
            PdhAddEnglishCounterW(p.q, w!(r"\Thermal Zone Information(*)\High Precision Temperature"), 0, &mut p.zone);
            PdhCollectQueryData(p.q);
            Some(p)
        }
    }
    fn value(&self, c: PDH_HCOUNTER) -> Option<f64> {
        let mut v = PDH_FMT_COUNTERVALUE::default();
        unsafe { (PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE, None, &mut v) == 0 && v.CStatus == 0).then(|| v.Anonymous.doubleValue) }
    }
    /// (effective clock in MHz, hottest thermal zone in °C), averaged since the previous call.
    pub fn sample(&self) -> (Option<f64>, Option<f64>) {
        unsafe { PdhCollectQueryData(self.q) };
        let mhz = self.value(self.perf).zip(self.value(self.freq)).map(|(p, f)| p * f / 100.0).filter(|m| *m > 100.0);
        (mhz, self.zones())
    }
    fn zones(&self) -> Option<f64> {
        let (mut size, mut n) = (0u32, 0u32);
        unsafe {
            PdhGetFormattedCounterArrayW(self.zone, PDH_FMT_DOUBLE, &mut size, &mut n, None);
            if size == 0 {
                return None;
            }
            let mut b = vec![0u64; size as usize / 8 + 1];
            let p = b.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(self.zone, PDH_FMT_DOUBLE, &mut size, &mut n, Some(p)) != 0 {
                return None;
            }
            // Many boards report a fixed dummy value; keep only believable temperatures.
            std::slice::from_raw_parts(p, n as usize).iter().map(|i| i.FmtValue.Anonymous.doubleValue / 10.0 - 273.15).filter(|t| (30.0..115.0).contains(t)).reduce(f64::max)
        }
    }
}
impl Drop for Perf {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.q) };
    }
}

pub fn stress_test(secs: u64, ctx: &Ctx) -> Result<TestResult, String> {
    let mut r = TestResult::new(STRESS);
    ctx.report(0.0, "تجهيز الاختبار");
    let perf = Perf::new();
    let load = Load::start(ctx.inject);
    let start = Instant::now();
    let mut rates: Vec<f64> = vec![];
    let (mut clocks, mut hottest, mut coolest) = (vec![], 0.0f64, f64::MAX);
    let mut last = (Instant::now(), 0u64);
    while start.elapsed().as_secs() < secs && !ctx.cancelled() {
        std::thread::sleep(Duration::from_millis(1000));
        let units = load.units.load(Relaxed);
        rates.push(load.gflops(units - last.1, last.0.elapsed().as_secs_f64()));
        last = (Instant::now(), units);
        let (mhz, zone) = perf.as_ref().map_or((None, None), |p| p.sample());
        clocks.extend(mhz);
        if let Some(t) = zone {
            hottest = hottest.max(t);
            coolest = coolest.min(t);
        }
        let mut s = format!("حمل كامل على {} ثريد", l(load.errors.len().to_string()));
        if let Some(m) = mhz {
            s += &format!(" · {}", l(format!("{:.2} GHz", m / 1000.0)));
        }
        s += &format!(" · أخطاء: {}", l(load.total_errors().to_string()));
        ctx.report(start.elapsed().as_secs_f64() / secs as f64 * 100.0, s);
    }
    let (errors, bad) = (load.total_errors(), load.bad_cores());
    drop(load);

    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    r.add_st("أخطاء حسابية", l(num(errors as f64, 0)), if errors > 0 { Status::Bad } else { Status::Good });
    let steady = rates.get(2..).unwrap_or(&[]);
    r.add("قوة الحساب", l(format!("{} GFLOPS", num(avg(steady), 0))));
    if clocks.len() > 3 {
        r.add("متوسط السرعة تحت الحمل", l(format!("{:.2} GHz", avg(&clocks[2..]) / 1000.0)));
    }
    let (mut drop_pct, mut throttled) = (0.0, false);
    if steady.len() >= 20 {
        let k = (steady.len() / 4).min(15);
        drop_pct = (1.0 - avg(&steady[steady.len() - k..]) / avg(&steady[..k])) * 100.0;
        // Losing boost speed after a while is normal, above all on laptops. Falling below the base clock is not.
        let base = win::reg_u32(KEY, "~MHz").unwrap_or(0) as f64;
        let tail = &clocks[clocks.len() - (clocks.len() / 4).max(1).min(clocks.len())..];
        throttled = drop_pct > 15.0 && !tail.is_empty() && avg(tail) < base * 0.9;
        r.add_st("انخفاض الأداء مع الوقت", pct(drop_pct.max(0.0)), if throttled { Status::Warn } else { Status::Good });
    }
    // A zone that never moves under full load is not measuring the processor.
    if hottest > 0.0 && hottest - coolest > 1.0 {
        r.add_st("حرارة اللوحة", temp(hottest), if hottest > 95.0 { Status::Warn } else { Status::Unknown });
    }
    if errors > 0 {
        r.add("الثريد اللي غلط", l(bad));
        r.st = Status::Bad;
        r.summary = "المعالج بيطلع نتايج غلط تحت الحمل. الغي كسر السرعة، راجع التبريد، وعيد الاختبار.".into();
    } else if ctx.cancelled() {
        r.cancelled = true;
        r.summary = "اتوقف قبل ما يخلص، ومفيش أخطاء لحد هنا.".into();
    } else if throttled {
        r.st = Status::Warn;
        r.summary = format!("الحسابات سليمة، بس السرعة نزلت تحت الأساسية والأداء قل {}. غالبًا التبريد محتاج تنضيف أو معجون جديد.", pct(drop_pct));
    } else {
        r.st = Status::Good;
        r.summary = "استحمل الحمل الكامل من غير أخطاء.".into();
    }
    Ok(r)
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn work_is_repeatable_and_seed_dependent() {
        let t = table();
        for avx in [false, has_avx2()] {
            assert_eq!(work(5, &t, avx), work(5, &t, avx));
            assert_ne!(work(5, &t, avx), work(6, &t, avx));
        }
    }
}
