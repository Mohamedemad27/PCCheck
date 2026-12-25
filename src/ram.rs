//! Memory: module list from SMBIOS, bandwidth/latency, and a pattern test for faulty cells.
use crate::cpu;
use crate::disks::Rng;
use crate::model::*;
use crate::win::{self, u16_at, u32_at, Pages};
use std::arch::x86_64::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub slot: String,
    pub maker: String,
    pub part: String,
    pub kind: &'static str,
    pub size: u64,
    pub rated: u32,
    pub running: u32,
    pub millivolts: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Board {
    pub maker: String,
    pub product: String,
    pub system: String,
    pub bios: String,
    pub laptop: bool,
    pub slots: u32,
    pub max_ram: u64,
    pub modules: Vec<Module>,
}

pub fn read_board() -> Board {
    use windows::Win32::System::SystemInformation::*;
    let sig = FIRMWARE_TABLE_PROVIDER(u32::from_be_bytes(*b"RSMB"));
    unsafe {
        let n = GetSystemFirmwareTable(sig, 0, None);
        let mut b = vec![0u8; n as usize];
        GetSystemFirmwareTable(sig, 0, Some(&mut b));
        parse_smbios(b.get(8..).unwrap_or(&[]))
    }
}

fn parse_smbios(t: &[u8]) -> Board {
    let mut out = Board::default();
    let mut p = 0;
    while p + 4 <= t.len() {
        let (kind, len) = (t[p], t[p + 1] as usize);
        if len < 4 || p + len > t.len() || kind == 127 {
            break;
        }
        let f = &t[p..p + len];
        // Strings follow the fixed part, NUL-separated, ending with an extra NUL.
        let mut end = p + len;
        while end + 1 < t.len() && (t[end] != 0 || t[end + 1] != 0) {
            end += 1;
        }
        let strings: Vec<String> = t[p + len..end.min(t.len())].split(|&c| c == 0).map(|s| String::from_utf8_lossy(s).trim().to_string()).collect();
        let s = |o: usize| -> String {
            match f.get(o) {
                Some(&n) if n > 0 => strings.get(n as usize - 1).cloned().unwrap_or_default(),
                _ => String::new(),
            }
        };
        match kind {
            0 => out.bios = format!("{} ({})", s(5), s(8)),
            1 => out.system = format!("{} {}", s(4), s(5)).trim().to_string(),
            2 if out.product.is_empty() => (out.maker, out.product) = (s(4), s(5)),
            3 => out.laptop |= matches!(f.get(5).map(|c| c & 0x7F), Some(8 | 9 | 10 | 14 | 30 | 31 | 32)),
            16 if f.get(5) == Some(&3) => {
                out.slots += u16_at(f, 13) as u32;
                let kb = u32_at(f, 7);
                out.max_ram += if kb == 0x8000_0000 { win::u64_at(f, 15) } else { kb as u64 * 1024 };
            }
            17 => {
                let raw = u16_at(f, 0x0C);
                let size = match raw {
                    0 | 0xFFFF => 0,
                    0x7FFF => (u32_at(f, 0x1C) as u64 & 0x7FFF_FFFF) << 20,
                    v if v & 0x8000 != 0 => (v as u64 & 0x7FFF) << 10,
                    v => (v as u64) << 20,
                };
                if size > 0 {
                    let speed = |o: usize, ext: usize| match u16_at(f, o) {
                        0xFFFF => u32_at(f, ext),
                        v => v as u32,
                    };
                    let kind = match f.get(0x12) {
                        Some(0x12) => "DDR",
                        Some(0x13) => "DDR2",
                        Some(0x18) => "DDR3",
                        Some(0x1A) => "DDR4",
                        Some(0x1D) => "LPDDR3",
                        Some(0x1E) => "LPDDR4",
                        Some(0x22) => "DDR5",
                        Some(0x23) => "LPDDR5",
                        _ => "RAM",
                    };
                    out.modules.push(Module { slot: s(0x10), maker: s(0x17), part: s(0x1A), kind, size, rated: speed(0x15, 0x54), running: speed(0x20, 0x58), millivolts: u16_at(f, 0x26) as u32 });
                }
            }
            _ => {}
        }
        p = end + 2;
    }
    out
}

pub const SPEED: &str = "قياس سرعة الرامات";
pub const HEALTH: &str = "اختبار سلامة الرامات";

pub fn component(b: &Board) -> Component {
    let mut c = Component::new(Cat::Ram, "الرامات");
    let total: u64 = b.modules.iter().map(|m| m.size).sum();
    let total = if total == 0 { win::memory().0 } else { total };
    c.subtitle = bytes(total as f64);
    if let Some(m) = b.modules.first() {
        c.subtitle += &format!(" · {}", l(m.kind));
        if m.running > 0 {
            c.subtitle += &format!(" · {}", l(format!("{} MT/s", m.running)));
        }
    }
    for m in &b.modules {
        let mut v = format!("{} {} {}", bytes(m.size as f64), l(m.kind), l(format!("{} {}", m.maker, m.part)));
        if m.running > 0 {
            v += &format!(" · {}", l(format!("{} MT/s", m.running)));
        }
        if m.millivolts > 0 {
            v += &format!(" · {}", l(format!("{:.2} V", m.millivolts as f64 / 1000.0)));
        }
        c.add(&format!("مدخل {}", l(&m.slot)), v);
    }
    if b.slots > 0 {
        c.add("المداخل المستخدمة", format!("{} من {}", l(b.modules.len().to_string()), l(b.slots.to_string())));
    }
    if b.max_ram > 0 && b.max_ram >= total {
        c.add("أقصى سعة للبوردة", bytes(b.max_ram as f64));
    }
    if let Some(m) = b.modules.iter().find(|m| m.rated > m.running + 100 && m.running > 0) {
        c.find(Status::Warn, format!("الرامات شغالة على {} وهي بتدعم {}. فعّل XMP أو DOCP من البايوس.", l(format!("{} MT/s", m.running)), l(format!("{} MT/s", m.rated))));
    }
    if b.modules.len() > 1 && b.modules.iter().any(|m| m.size != b.modules[0].size || m.part != b.modules[0].part) {
        c.note("الرامات مش طقم واحد. ده بيشتغل عادي، بس لو ظهرت أخطاء جرّب كل رامة لوحدها.");
    }
    if b.modules.len() == 1 {
        c.note("رامة واحدة يعني Single Channel. رامتين زي بعض بيدّوا سرعة أعلى.");
    }
    c.tests.push(TestDef::new(TestId::RamSpeed, SPEED, "حوالي 10 ثواني", true, true));
    c.tests.push(TestDef::new(TestId::RamHealth(90), HEALTH, "90 ثانية", true, false));
    c.tests.push(TestDef::new(TestId::RamHealth(1200), "اختبار سلامة عميق", "20 دقيقة", false, true));
    c
}

// ---------- speed ----------

#[derive(Clone, Copy)]
enum Kind {
    Read,
    Write,
    Copy,
}

/// Streams over the buffers with non-temporal stores, so the numbers are RAM and not cache.
#[inline(never)]
unsafe fn stream(kind: Kind, a: *mut u64, b: *mut u64, bytes: usize) -> u64 {
    let (src, dst, n) = (a as *const __m128i, b as *mut __m128i, bytes / 64);
    let mut acc = _mm_setzero_si128();
    for i in 0..n {
        let (s, d) = (src.add(i * 4), dst.add(i * 4));
        match kind {
            Kind::Read => {
                let x = _mm_xor_si128(_mm_load_si128(s), _mm_load_si128(s.add(1)));
                let y = _mm_xor_si128(_mm_load_si128(s.add(2)), _mm_load_si128(s.add(3)));
                acc = _mm_xor_si128(acc, _mm_xor_si128(x, y));
            }
            Kind::Write => (0..4).for_each(|k| _mm_stream_si128(d.add(k), acc)),
            Kind::Copy => (0..4).for_each(|k| _mm_stream_si128(d.add(k), _mm_load_si128(s.add(k)))),
        }
    }
    _mm_sfence();
    _mm_cvtsi128_si64(acc) as u64
}

fn bandwidth(kind: Kind, bufs: &[(Pages, Pages)], secs: f64) -> f64 {
    let stop = AtomicBool::new(false);
    let total = AtomicU64::new(0);
    let t = Instant::now();
    std::thread::scope(|s| {
        for (a, b) in bufs {
            let (stop, total) = (&stop, &total);
            s.spawn(move || {
                while !stop.load(Relaxed) {
                    std::hint::black_box(unsafe { stream(kind, a.as_u64(), b.as_u64(), a.len) });
                    total.fetch_add(a.len as u64, Relaxed);
                }
            });
        }
        std::thread::sleep(Duration::from_secs_f64(secs));
        stop.store(true, Relaxed);
    });
    total.load(Relaxed) as f64 / t.elapsed().as_secs_f64() / 1e9
}

/// Average time of one dependent load, walking a random cycle through 256 MB.
fn latency_ns() -> Option<f64> {
    const NODES: usize = 4 << 20;
    let mem = Pages::new(NODES * 64)?;
    let p = mem.as_u64();
    let mut order: Vec<u32> = (0..NODES as u32).collect();
    let mut rng = Rng(7);
    for i in (1..NODES).rev() {
        order.swap(i, (rng.next() % i as u64) as usize); // Sattolo: one single cycle
    }
    unsafe {
        for (i, &next) in order.iter().enumerate() {
            *p.add(i * 8) = next as u64 * 8;
        }
        let (mut best, mut at) = (f64::MAX, 0u64);
        for _ in 0..4 {
            let t = Instant::now();
            for _ in 0..1_500_000 {
                at = *p.add(at as usize);
            }
            best = best.min(t.elapsed().as_nanos() as f64 / 1.5e6);
        }
        std::hint::black_box(at);
        Some(best)
    }
}

pub fn speed_test(board: &Board, ctx: &Ctx) -> Result<TestResult, String> {
    let mut r = TestResult::new(SPEED);
    let threads = cpu::physical_cores().clamp(1, 16);
    let each = ((384usize << 20) / threads) & !0xFFFF;
    let mut bufs = vec![];
    for _ in 0..threads {
        let (Some(mut a), Some(mut b)) = (Pages::new(each), Pages::new(each)) else {
            return Err("الذاكرة الفاضية مش كفاية للقياس. اقفل البرامج المفتوحة وجرّب تاني.".into());
        };
        a.slice().fill(1);
        b.slice().fill(2);
        bufs.push((a, b));
    }
    let mut res = [0.0f64; 3];
    for round in 0..3 {
        for (i, (kind, name)) in [(Kind::Read, "القراءة"), (Kind::Write, "الكتابة"), (Kind::Copy, "النسخ")].into_iter().enumerate() {
            if ctx.cancelled() {
                r.cancelled = true;
                r.summary = "اتوقف قبل ما يخلص".into();
                return Ok(r);
            }
            ctx.report((round * 3 + i) as f64 * 9.0, format!("قياس سرعة {name}"));
            res[i] = res[i].max(bandwidth(kind, &bufs, 0.6));
        }
    }
    drop(bufs);
    ctx.report(85.0, "قياس زمن الوصول");
    let lat = latency_ns();

    r.st = Status::Good;
    r.add("القراءة", gbps(res[0]));
    r.add("الكتابة", gbps(res[1]));
    r.add("النسخ", gbps(res[2]));
    if let Some(ns) = lat {
        r.judge("زمن الوصول", l(format!("{} ns", num(ns, 0))), if ns > 170.0 { Status::Warn } else { Status::Good });
    }
    r.summary = format!("قراءة {}، كتابة {}.", gbps(res[0]), gbps(res[1]));
    // One 64-bit channel moves 8 bytes per transfer; more than that proves dual channel.
    let running = board.modules.first().map_or(0, |m| m.running) as f64;
    if running > 0.0 {
        let one = running * 8.0 / 1000.0;
        let best = res[0].max(res[2]);
        r.add("أقصى سرعة لقناة واحدة (نظري)", gbps(one));
        if best > one * 1.05 {
            r.add_st("نظام القنوات", l("Dual Channel"), Status::Good);
        } else if board.modules.len() > 1 {
            r.judge("نظام القنوات", "غالبًا Single Channel", Status::Warn);
            r.summary += " السرعة أقل من المتوقع لرامتين. راجع أماكنهم في كتالوج البوردة.";
        }
        if best < one * 0.45 {
            r.raise(Status::Warn);
            r.summary += " السرعة أقل بكتير من الطبيعي.";
        }
    }
    Ok(r)
}

// ---------- health ----------

#[derive(Clone, Copy)]
enum Pattern {
    Fixed(u64),
    /// Different value in every word, so address-line faults show up too.
    Index(u64),
}
const MUL: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Default)]
struct Errors {
    count: AtomicU64,
    bits: AtomicU64,
    first: Mutex<Vec<(u64, u64, u64, bool)>>,
}

const WORDS: usize = 512;

/// One sweep over a chunk: optionally verify, then optionally write, 4 KB at a time.
#[inline(never)]
unsafe fn sweep(p: *mut u64, words: usize, base: u64, pat: Pattern, check: Option<bool>, write: Option<bool>, down: bool, errs: &Errors) {
    let blocks = words / WORDS;
    let mut want = [0u64; WORDS];
    if let Pattern::Fixed(v) = pat {
        want = [v; WORDS];
    }
    for k in 0..blocks {
        let b = if down { blocks - 1 - k } else { k };
        if let Pattern::Index(seed) = pat {
            let mut x = (base + (b * WORDS) as u64).wrapping_mul(MUL);
            for w in want.iter_mut() {
                *w = x ^ seed;
                x = x.wrapping_add(MUL);
            }
        }
        let mem = std::slice::from_raw_parts_mut(p.add(b * WORDS), WORDS);
        if let Some(inv) = check {
            let flip = if inv { !0 } else { 0 };
            let diff = mem.iter().zip(&want).fold(0u64, |a, (m, w)| a | (m ^ w ^ flip));
            if diff != 0 {
                record(mem, &want, flip, errs);
            }
        }
        if let Some(inv) = write {
            let flip = if inv { !0 } else { 0 };
            mem.iter_mut().zip(&want).for_each(|(m, w)| *m = w ^ flip);
        }
    }
}

#[cold]
unsafe fn record(mem: &mut [u64], want: &[u64], flip: u64, errs: &Errors) {
    for (i, w) in want.iter().enumerate() {
        let at = mem.as_ptr().add(i);
        let (got, exp) = (std::ptr::read_volatile(at), w ^ flip);
        if got != exp {
            errs.count.fetch_add(1, Relaxed);
            errs.bits.fetch_or(got ^ exp, Relaxed);
            _mm_clflush(at as *const u8);
            _mm_mfence();
            let again = std::ptr::read_volatile(at) != exp;
            let mut f = errs.first.lock().unwrap();
            if f.len() < 8 {
                f.push((at as u64, exp, got, again));
            }
        }
    }
}

/// Lets this process pin more than the small default amount of memory.
fn allow_locking(total: usize) {
    use windows::Win32::Foundation::{HANDLE, LUID};
    use windows::Win32::Security::*;
    use windows::Win32::System::Memory::SetProcessWorkingSetSizeEx;
    use windows::Win32::System::Memory::SETPROCESSWORKINGSETSIZEEX_FLAGS;
    use windows::Win32::System::Threading::*;
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok).is_ok() {
            let tok = win::Handle(tok);
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, SE_INC_WORKING_SET_NAME, &mut luid).is_ok() {
                let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                let _ = AdjustTokenPrivileges(tok.0, false, Some(&tp), 0, None, None);
            }
        }
        let _ = SetProcessWorkingSetSizeEx(GetCurrentProcess(), total + (64 << 20), total + (256 << 20), SETPROCESSWORKINGSETSIZEEX_FLAGS(0));
    }
}

pub fn health_test(secs: u64, ctx: &Ctx) -> Result<TestResult, String> {
    const CHUNK: usize = 64 << 20;
    let mut r = TestResult::new(HEALTH);
    let (total, avail) = win::memory();
    // Leave Windows room to breathe: a starved PC would swap and freeze.
    let reserve = (total / 10).clamp(700 << 20, 3 << 30);
    let (wanted, room) = (avail.saturating_sub(reserve), win::commit_room());
    let budget = wanted.min(room) as usize / CHUNK * CHUNK;
    if budget < CHUNK * 2 {
        return Err(if room < wanted { "مساحة هارد الويندوز قليلة جدًا على الاختبار ده. فضّي مساحة أو اعمل ريستارت وجرّب تاني." } else { "الذاكرة الفاضية قليلة جدًا. اقفل البرامج المفتوحة وجرّب تاني." }.into());
    }
    allow_locking(budget);
    let mut chunks: Vec<Pages> = vec![];
    let mut locked = true;
    for i in 0..budget / CHUNK {
        if ctx.cancelled() {
            break;
        }
        ctx.report(0.0, format!("حجز الذاكرة: {}", bytes((i * CHUNK) as f64)));
        let Some(c) = Pages::new(CHUNK) else { break };
        if !c.lock() {
            if i == 0 {
                locked = false;
            }
            if locked {
                break;
            }
            if i >= budget / CHUNK / 2 {
                break; // not pinned: stay far from swapping
            }
        }
        chunks.push(c);
        if win::memory().1 < reserve / 2 {
            break;
        }
    }
    if chunks.is_empty() {
        return Err("مقدرتش أحجز ذاكرة للاختبار.".into());
    }

    let covered = chunks.len() * CHUNK;
    let threads = cpu::logical_cores().clamp(1, 32).min(chunks.len());
    let errs = Errors::default();
    let start = Instant::now();
    let limit = secs as f64;
    let mut rng = Rng(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64));
    let (mut passes, mut moved, mut first) = (0u32, 0u64, true);

    'outer: loop {
        let patterns = [Pattern::Fixed(0), Pattern::Index(rng.next()), Pattern::Fixed(0x5555_5555_5555_5555), Pattern::Fixed(rng.next())];
        for (pi, pat) in patterns.into_iter().enumerate() {
            // Moving inversions: every cell is read as 0 and 1, in both directions.
            let steps = [(None, Some(false), false), (Some(false), Some(true), false), (Some(true), Some(false), true), (Some(false), None, false)];
            for (si, (check, write, down)) in steps.into_iter().enumerate() {
                std::thread::scope(|s| {
                    for t in 0..threads {
                        let (chunks, errs) = (&chunks, &errs);
                        s.spawn(move || {
                            cpu::lower_priority();
                            for (i, c) in chunks.iter().enumerate().skip(t).step_by(threads) {
                                if ctx.cancelled() {
                                    return;
                                }
                                unsafe { sweep(c.as_u64(), CHUNK / 8, (i * CHUNK / 8) as u64, pat, check, write, down, errs) };
                            }
                        });
                    }
                });
                if ctx.inject && first {
                    unsafe { *chunks[0].as_u64().add(12345) ^= 1 << 17 };
                }
                first = false;
                if ctx.cancelled() {
                    break 'outer;
                }
                moved += covered as u64;
                let el = start.elapsed().as_secs_f64();
                let n = errs.count.load(Relaxed);
                let part = (passes as f64 + (pi * 4 + si + 1) as f64 / 16.0) * 100.0;
                ctx.report((el / limit * 100.0).min(if passes == 0 { part.min(99.0) } else { 99.9 }), format!("بيفحص {} · لفة {} · أخطاء: {}", bytes(covered as f64), l((passes + 1).to_string()), l(n.to_string())));
                if n > 100_000 || (passes > 0 && el >= limit) {
                    break 'outer;
                }
            }
        }
        passes += 1;
        if start.elapsed().as_secs_f64() >= limit {
            break;
        }
    }

    let n = errs.count.load(Relaxed);
    r.add("الذاكرة اللي اتفحصت", format!("{} من {}", bytes(covered as f64), bytes(total as f64)));
    r.add("لفات كاملة", l(passes.to_string()));
    r.add("بيانات اتراجعت", bytes(moved as f64));
    r.add_st("الأخطاء", l(num(n as f64, 0)), if n > 0 { Status::Bad } else { Status::Good });
    if n > 0 {
        r.add("البتات الغلط", l(format!("{:016X}", errs.bits.load(Relaxed))));
        for (at, exp, got, again) in errs.first.lock().unwrap().iter() {
            r.add(if *again { "خطأ ثابت" } else { "خطأ عابر" }, l(format!("{at:X}: {exp:016X} -> {got:016X}")));
        }
        r.st = Status::Bad;
        r.summary = "الرامات فيها أخطاء. جرّب كل رامة لوحدها عشان تعرف التالفة، ولو كسر السرعة أو XMP شغال اقفله وعيد.".into();
    } else if passes == 0 {
        r.cancelled = true;
        r.summary = "اتوقف قبل لفة كاملة، والنتيجة مش كفاية للحكم.".into();
    } else {
        r.st = Status::Good;
        r.summary = format!("{} من غير أي خطأ. الجزء اللي ويندوز شاغله مش بيتفحص من هنا.", bytes(covered as f64));
        if ctx.cancelled() {
            r.summary = format!("{} الاختبار اتوقف بدري بعد {} لفة كاملة.", r.summary, l(passes.to_string()));
        }
        if room < wanted {
            r.summary = format!("{} {}", r.summary, win::SMALL_DISK);
        }
        if !locked {
            r.add_st("تثبيت الذاكرة", "ويندوز مسمحش، اتفحص جزء أقل", Status::Unknown);
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_finds_a_flipped_bit() {
        let words = WORDS * 8;
        let mem = Pages::new(words * 8).unwrap();
        let p = mem.as_u64();
        for pat in [Pattern::Fixed(0), Pattern::Fixed(0x5555), Pattern::Index(99)] {
            for down in [false, true] {
                let e = Errors::default();
                unsafe {
                    sweep(p, words, 1000, pat, None, Some(false), down, &e);
                    sweep(p, words, 1000, pat, Some(false), Some(true), down, &e);
                    sweep(p, words, 1000, pat, Some(true), Some(false), !down, &e);
                    sweep(p, words, 1000, pat, Some(false), None, down, &e);
                    assert_eq!(e.count.load(Relaxed), 0);
                    *p.add(777) ^= 1 << 40;
                    sweep(p, words, 1000, pat, Some(false), None, down, &e);
                }
                assert_eq!((e.count.load(Relaxed), e.bits.load(Relaxed)), (1, 1 << 40));
                assert!(e.first.lock().unwrap()[0].3, "the fault is still there on re-read");
            }
        }
    }
    #[test]
    fn index_pattern_differs_between_addresses() {
        let mem = Pages::new(WORDS * 16).unwrap();
        let e = Errors::default();
        unsafe {
            sweep(mem.as_u64(), WORDS * 2, 0, Pattern::Index(1), None, Some(false), false, &e);
            sweep(mem.as_u64(), WORDS * 2, 8, Pattern::Index(1), Some(false), None, false, &e);
        }
        assert_eq!(e.count.load(Relaxed), WORDS as u64 * 2, "a shifted address must never look right");
    }
    #[test]
    fn smbios_module() {
        let mut f = vec![0u8; 0x28];
        (f[0], f[1]) = (17, 0x28);
        f[0x0C..0x0E].copy_from_slice(&8192u16.to_le_bytes());
        (f[0x10], f[0x12], f[0x17], f[0x1A]) = (1, 0x1A, 2, 3);
        f[0x15..0x17].copy_from_slice(&3600u16.to_le_bytes());
        f[0x20..0x22].copy_from_slice(&2133u16.to_le_bytes());
        f.extend_from_slice(b"DIMM_A2\0Maker\0PN-1 \0\0");
        f.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
        let b = parse_smbios(&f);
        assert_eq!(b.modules.len(), 1);
        let m = &b.modules[0];
        assert_eq!((m.slot.as_str(), m.part.as_str(), m.kind, m.size >> 30, m.rated, m.running), ("DIMM_A2", "PN-1", "DDR4", 8, 3600, 2133));
        assert_eq!(component(&b).info, Status::Warn, "running below rated speed is worth a warning");
    }
}
