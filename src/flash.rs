//! USB sticks, cards and external drives: real speed, real capacity, and data integrity.
//! Writes only to new files in free space and removes them afterwards.
use crate::disks::Disk;
use crate::model::*;
use crate::win::{self, Pages};
use std::path::PathBuf;
use std::time::Instant;

pub const QUICK: &str = "سرعة وسلامة سريعة";
pub const FULL: &str = "السعة الحقيقية كاملة";
const BLK: usize = 4 << 20;
const FILE: u64 = 1 << 30;
const DIR: &str = "PCCHECK_TEST";
const MUL: u64 = 0x9E37_79B9_7F4A_7C15;

pub fn component(d: &Disk) -> Component {
    let mut c = Component::new(Cat::Flash, &d.model);
    c.subtitle = format!("السعة المكتوبة {}", disk_size(d.size as f64));
    if !d.letters.is_empty() {
        c.subtitle += &format!(" · {}", l(d.letters.join(" ")));
    }
    if let Some((total, free)) = d.letters.first().and_then(|x| win::volume_space(x)) {
        c.add("المساحة الفاضية", format!("{} من {}", bytes(free as f64), bytes(total as f64)));
        c.add("نظام الملفات", l(win::volume_fs(&d.letters[0])));
    }
    c.add("السيريال", l(&d.serial));
    c.note("الفلاشات مش بتبلّغ عن نسبة صحة. الحكم عليها بالكتابة والقراءة والمقارنة.");
    if d.letters.is_empty() {
        c.note("مفيش حرف درايف للفلاشة. اعمل لها فورمات من ويندوز عشان تقدر تختبرها.");
    }
    add_tests(&mut c, d);
    c
}

/// Also used for external USB drives, where fake capacities are just as common.
pub fn add_tests(c: &mut Component, d: &Disk) {
    let Some(letter) = d.letters.first().cloned() else { return };
    let free = win::volume_space(&letter).map_or(0, |s| s.1);
    let warn = "الاختبار بيكتب في المساحة الفاضية بس ويمسح ملفاته بعدها.\n\nلكن لو السعة مغشوشة، الكتابة ممكن تبوّظ الملفات الموجودة. انسخ أي حاجة مهمة من عليها الأول.\n\nنبدأ؟";
    let mut q = TestDef::new(TestId::FlashQuick(letter.clone()), QUICK, "دقيقة أو اتنين", false, false);
    q.confirm = Some(warn.into());
    let mut f = TestDef::new(TestId::FlashFull(letter), FULL, &format!("حوالي {} على USB 3", duration(free as f64 / 1e6 / 30.0 + free as f64 / 1e6 / 90.0)), false, false);
    f.confirm = Some(warn.into());
    c.tests.push(q);
    c.tests.push(f);
}

struct Cleanup(PathBuf);
impl Cleanup {
    fn run(&self) {
        for i in 0..100_000 {
            if std::fs::remove_file(self.0.join(format!("pccheck_{i:05}.bin"))).is_err() {
                break;
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}
impl Drop for Cleanup {
    fn drop(&mut self) {
        self.run();
    }
}

fn fill(buf: &mut [u8], first_word: u64, seed: u64) {
    let mut x = first_word.wrapping_mul(MUL);
    for w in buf.chunks_exact_mut(8) {
        w.copy_from_slice(&(x ^ seed).to_le_bytes());
        x = x.wrapping_add(MUL);
    }
}

/// Fake drives silently overwrite old data once the real chip is full, so a large share comes back
/// wrong without any read error. What survived plus what was already there is about the real size.
fn fake_capacity(used: u64, checked: u64, good: u64, bad: u64, read_errors: u64) -> Option<u64> {
    (read_errors == 0 && bad as f64 > checked as f64 * 0.05).then_some(used + good)
}

/// `root` is a folder on the drive under test; `limit` caps how much is written.
pub fn run(name: &str, root: &str, limit: u64, ctx: &Ctx) -> Result<TestResult, String> {
    let mut r = TestResult::new(name);
    let drive = &root[..2.min(root.len())];
    let (total, free) = win::volume_space(drive).ok_or("مقدرتش أقرا مساحة الدرايف")?;
    let target = limit.min(free.saturating_sub(32 << 20)) / BLK as u64 * BLK as u64;
    if target < 64 << 20 {
        return Err("المساحة الفاضية قليلة. فضّي 100 ميجا على الأقل وجرّب تاني.".into());
    }
    let dir = PathBuf::from(root).join(DIR);
    let clean = Cleanup(dir.clone());
    clean.run(); // leftovers of an interrupted run
    std::fs::create_dir_all(&dir).map_err(|_| "الدرايف محمي من الكتابة أو مش بيستجيب.".to_string())?;
    let path = |i: u64| dir.join(format!("pccheck_{i:05}.bin")).to_string_lossy().to_string();
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);

    let mut pages = Pages::new(BLK * 2).ok_or("الذاكرة مش كفاية")?;
    let (out, back) = pages.slice().split_at_mut(BLK);
    let words = BLK as u64 / 8;

    // Write everything first, so a fake chip has to wrap around before we look.
    let (mut written, mut write_err) = (0u64, None);
    let t = Instant::now();
    let mut file = None;
    while written < target && !ctx.cancelled() {
        if written % FILE == 0 {
            drop(file.take());
            match win::create(&path(written / FILE), win::NO_BUFFERING | win::WRITE_THROUGH) {
                Ok(f) => file = Some(f),
                Err(e) => {
                    write_err = Some(e);
                    break;
                }
            }
        }
        fill(out, written / BLK as u64 * words, seed);
        if ctx.inject && written == 5 * BLK as u64 {
            out[1000] ^= 4;
        }
        if let Err(e) = win::write(file.as_ref().unwrap(), out) {
            write_err = Some(e);
            break;
        }
        written += BLK as u64;
        let sp = written as f64 / 1e6 / t.elapsed().as_secs_f64();
        ctx.report(written as f64 / target as f64 * 60.0, format!("كتابة {} من {} · {}", bytes(written as f64), bytes(target as f64), mbps(sp)));
    }
    drop(file.take());
    let wspeed = written as f64 / 1e6 / t.elapsed().as_secs_f64();
    if write_err == Some(112) && written > 0 {
        write_err = None; // simply full: judge what was written
    }

    let (mut checked, mut good, mut bad, mut read_err, mut first_bad) = (0u64, 0u64, 0u64, 0u64, None);
    let t = Instant::now();
    while checked < written && !ctx.cancelled() {
        if checked % FILE == 0 {
            drop(file.take());
            file = win::open(&path(checked / FILE), win::READ, win::NO_BUFFERING).ok();
        }
        fill(out, checked / BLK as u64 * words, seed);
        let ok = file.as_ref().map_or(false, |f| win::read_at(f, checked % FILE, back).0);
        if !ok {
            read_err += 1;
        }
        // Judge in 64 KB pieces so one bad cell doesn't condemn 4 MB.
        for (a, b) in out.chunks(65536).zip(back.chunks(65536)) {
            if ok && a == b {
                good += 65536;
            } else {
                bad += 65536;
                first_bad.get_or_insert(checked);
            }
        }
        checked += BLK as u64;
        let sp = checked as f64 / 1e6 / t.elapsed().as_secs_f64();
        ctx.report(60.0 + checked as f64 / written as f64 * 40.0, format!("مراجعة {} من {} · {} · تالف: {}", bytes(checked as f64), bytes(written as f64), mbps(sp), bytes(bad as f64)));
        if read_err > 50 {
            break;
        }
    }
    let rspeed = checked as f64 / 1e6 / t.elapsed().as_secs_f64();
    drop(file);
    ctx.report(100.0, "مسح ملفات الاختبار");
    drop(clean);

    if written > 0 {
        r.add_st("سرعة الكتابة", mbps(wspeed), if wspeed < 6.0 { Status::Warn } else { Status::Unknown });
    }
    if checked > 0 {
        r.add_st("سرعة القراءة", mbps(rspeed), if rspeed < 15.0 { Status::Warn } else { Status::Unknown });
    }
    r.add("اتكتب واتراجع", format!("{} من {} فاضية", bytes(checked as f64), bytes(free as f64)));
    r.add_st("بيانات رجعت غلط", bytes(bad as f64), if bad > 0 { Status::Bad } else { Status::Good });
    if bad > 0 {
        r.st = Status::Bad;
        if let Some(real) = fake_capacity(total - free, checked, good, bad, read_err) {
            let real = real as f64;
            r.add_st("السعة الحقيقية تقريبًا", disk_size(real), Status::Bad);
            r.summary = format!("السعة مغشوشة: مكتوب {} والحقيقي حوالي {}.", disk_size(total as f64), disk_size(real));
        } else {
            r.summary = "فيها خلايا تالفة. متحطش عليها حاجة مهمة.".into();
        }
    } else if let Some(e) = write_err {
        r.st = Status::Bad;
        r.summary = format!("الكتابة وقفت بخطأ بعد {} (كود {}).", bytes(written as f64), l(e.to_string()));
    } else if ctx.cancelled() {
        r.cancelled = true;
        r.summary = "اتوقف قبل ما يخلص، ومفيش تلف لحد هنا.".into();
    } else {
        r.st = if wspeed < 6.0 { Status::Warn } else { Status::Good };
        r.summary = if limit < free {
            format!("سليمة في عينة {}. عشان تتأكد من السعة كلها شغّل اختبار السعة الحقيقية.", bytes(checked as f64))
        } else {
            "كل المساحة الفاضية اتكتبت ورجعت صح. السعة حقيقية.".to_string()
        };
        if wspeed < 6.0 {
            r.summary += " الكتابة بطيئة جدًا.";
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    const GB: u64 = 1 << 30;
    #[test]
    fn fake_versus_faulty() {
        // "64 GB" stick with an 8 GB chip, empty: only the last 8 GB written survive.
        assert_eq!(fake_capacity(0, 60 * GB, 8 * GB, 52 * GB, 0), Some(8 * GB));
        // A few bad cells, or a drive that reports its errors, is faulty rather than fake.
        assert_eq!(fake_capacity(0, 60 * GB, 60 * GB - 65536, 65536, 0), None);
        assert_eq!(fake_capacity(0, 60 * GB, 8 * GB, 52 * GB, 3), None);
    }
    #[test]
    fn blocks_differ_by_position() {
        let (mut a, mut b) = (vec![0u8; 4096], vec![0u8; 4096]);
        fill(&mut a, 0, 9);
        fill(&mut b, 512, 9);
        assert_ne!(a, b);
        fill(&mut b, 0, 9);
        assert_eq!(a, b);
    }
}
