//! Power supply. No PC exposes PSU health to software, so this judges it by evidence:
//! sudden power-offs in the past, and whether the PC survives CPU + GPU load together.
use crate::events::{self, Log};
use crate::gpu::{self, Gpu, Sensors};
use crate::model::*;
use crate::cpu;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const TEST: &str = "اختبار تحميل الباور";

pub fn component(log: &Log, interrupted: Option<&str>, laptop: bool) -> Component {
    let mut c = Component::new(Cat::Psu, if laptop { "الشاحن ودايرة الباور" } else { "الباور سبلاي" });
    c.subtitle = "حكم غير مباشر".into();
    let days = l(events::DAYS.to_string());
    c.add_st(&format!("انقطاع مفاجئ آخر {days} يوم"), if log.power_loss.is_empty() { "ولا مرة".to_string() } else { format!("{} مرة", l(log.power_loss.len().to_string())) }, if log.power_loss.is_empty() { Status::Good } else { Status::Warn });
    if !laptop {
        c.add("خط 12 فولت المسموح", l("11.40 - 12.60 V"));
        c.add("خط 5 فولت المسموح", l("4.75 - 5.25 V"));
        c.add("خط 3.3 فولت المسموح", l("3.14 - 3.47 V"));
    }
    if let Some(t) = interrupted {
        c.find(Status::Bad, format!("الجهاز فصل أو عمل ريستارت في نص \"{t}\". ده أقوى دليل على باور ضعيف أو سخونة."));
    }
    if log.power_loss.len() >= 3 {
        c.find(Status::Warn, "الجهاز فصل فجأة أكتر من مرة. لو الكهرباء عندك مش بتقطع، اشتبه في الباور.");
    }
    c.note("الباور مفيهوش حساس يبلّغ عن صحته، فأي برنامج بيعرض نسبة ليه بيخمّن. الاختبار ده بيحمّل المعالج وكارت الشاشة مع بعض، والباور الضعيف بيفصل الجهاز وقتها.");
    if !laptop {
        c.note("للتأكيد: قارن الفولتات اللي في البايوس أو بالأفوميتر بالحدود المكتوبة فوق.");
    }
    c.tests.push(TestDef::new(TestId::Psu(120), TEST, "دقيقتين", true, false));
    c.tests.push(TestDef::new(TestId::Psu(900), "اختبار تحميل طويل", "15 دقيقة", false, true));
    for t in &mut c.tests {
        t.confirm = Some("الاختبار بيحمّل الجهاز لأقصى درجة، ولو الباور ضعيف الجهاز هيفصل.\n\nاحفظ شغلك واقفل البرامج المفتوحة الأول.\n\nنبدأ؟".into());
    }
    c
}

pub fn test(gpus: &[Gpu], secs: u64, ctx: &Ctx) -> Result<TestResult, String> {
    let mut r = TestResult::new(TEST);
    if on_battery() {
        return Err("الجهاز شغال على البطارية. وصّل الشاحن وعيد الاختبار.".into());
    }
    ctx.report(0.0, "تجهيز الاختبار");
    let sensors: Vec<Sensors> = gpus.iter().map(Sensors::new).collect();
    let cpu_load = cpu::Load::start(false);
    let gpu_loads: Vec<gpu::Load> = gpus.iter().map(|g| gpu::Load::start(g.index, false)).collect();
    let start = Instant::now();
    let (mut max_w, mut max_t, mut brake, mut hot) = (0.0f64, 0.0f64, false, false);
    let total = secs as f64;
    let mut sampled = Instant::now();
    while start.elapsed().as_secs_f64() < total && !ctx.cancelled() {
        std::thread::sleep(Duration::from_millis(100));
        let el = start.elapsed().as_secs_f64();
        // Steady load first, then sharp on/off swings: weak supplies fail on the jumps.
        let swings = el > total * 0.6;
        let off = swings && (el % 4.0) > 3.0;
        cpu_load.pause.store(off, Relaxed);
        gpu_loads.iter().for_each(|g| g.pause.store(off, Relaxed));
        if sampled.elapsed().as_millis() < 1000 {
            continue;
        }
        sampled = Instant::now();
        let mut watts = 0.0;
        for s in &sensors {
            let s = s.sample();
            watts += s.power.unwrap_or(0.0);
            max_t = max_t.max(s.temp.unwrap_or(0.0));
            brake |= s.power_brake;
        }
        max_w = max_w.max(watts);
        let mut t = if swings { "حمل متقطع على المعالج والكارت" } else { "حمل ثابت على المعالج والكارت" }.to_string();
        if watts > 0.0 {
            t += &format!(" · الكارت {}", l(format!("{} W", num(watts, 0))));
        }
        if max_t > 0.0 {
            t += &format!(" · {}", temp(max_t));
        }
        ctx.report(el / total * 100.0, t);
        if max_t >= gpu::HOT {
            hot = true;
            break;
        }
        if gpu_loads.iter().any(|g| g.failure().is_some()) {
            break;
        }
    }
    let ran = start.elapsed().as_secs_f64();
    let cpu_err = cpu_load.total_errors();
    let gpu_err: u64 = gpu_loads.iter().map(|g| g.errors.load(Relaxed)).sum();
    let failure = gpu_loads.iter().find_map(|g| g.failure());
    drop(cpu_load);
    drop(gpu_loads);

    r.add("مدة الحمل", duration(ran));
    r.add_st("أخطاء المعالج", l(cpu_err.to_string()), if cpu_err > 0 { Status::Bad } else { Status::Good });
    r.add_st("أخطاء كارت الشاشة", l(gpu_err.to_string()), if gpu_err > 0 { Status::Bad } else { Status::Good });
    if max_w > 0.0 {
        r.add("أعلى سحب للكارت", l(format!("{} W", num(max_w, 0))));
    }
    if max_t > 0.0 {
        r.add("أعلى حرارة للكارت", temp(max_t));
    }
    if brake {
        r.judge("إشارة ضعف باور من الكارت", "ظهرت", Status::Warn);
    }
    if let Some(f) = failure {
        r.st = Status::Bad;
        r.summary = f;
    } else if cpu_err + gpu_err > 0 {
        r.st = Status::Bad;
        r.summary = "ظهرت أخطاء لما المعالج والكارت اشتغلوا مع بعض. لو كل واحد فيهم سليم لوحده، يبقى الشك في الباور.".into();
    } else if hot {
        r.st = Status::Warn;
        r.summary = "وقفت الاختبار بسبب حرارة الكارت، فمش كفاية للحكم على الباور.".into();
    } else if ctx.cancelled() {
        r.cancelled = true;
        r.st = Status::Unknown;
        r.summary = "اتوقف قبل ما يخلص، والجهاز كان ثابت لحد هنا.".into();
    } else if brake {
        r.summary = "الجهاز كمّل، بس الكارت بلّغ عن ضعف في التغذية. راجع كابلات الباور.".into();
    } else {
        r.st = Status::Good;
        r.summary = "الجهاز استحمل الحمل الكامل والتغيّر السريع من غير ما يفصل.".into();
    }
    Ok(r)
}

fn on_battery() -> bool {
    use windows::Win32::System::Power::*;
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).is_ok() && s.ACLineStatus == 0 }
}

// ---------- "did the PC die during a test?" ----------

fn marker() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into())).join("PCCheck").join("running.txt")
}
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
/// Notes on disk that a heavy test is running, so a sudden power-off leaves evidence.
pub fn mark(test: &str) {
    use std::io::Write;
    let p = marker();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    if let Ok(mut f) = std::fs::File::create(p) {
        let _ = write!(f, "{}\n{}\n", now(), test);
        let _ = f.sync_all();
    }
}
pub fn unmark() {
    let p = marker();
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_dir(p.parent().unwrap());
}
/// Name of the heavy test that a restart cut off, if any.
pub fn interrupted() -> Option<String> {
    let text = std::fs::read_to_string(marker()).ok()?;
    unmark();
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    cut_off(&text, now().saturating_sub(up))
}
fn cut_off(text: &str, booted: u64) -> Option<String> {
    let mut lines = text.lines();
    let at: u64 = lines.next()?.trim().parse().ok()?;
    let name = lines.next()?.to_string();
    (booted > at).then_some(name) // otherwise only the program was closed, not the PC
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_reboot_counts() {
        assert_eq!(cut_off("1000\nx\n", 1500), Some("x".into()));
        assert_eq!(cut_off("1000\nx\n", 500), None);
        assert_eq!(cut_off("junk", 500), None);
    }
}
