//! Development-only command line: prints what the readers see and runs single tests.
use crate::model::*;
use crate::*;

fn plain(s: &str) -> String {
    s.replace(['\u{202A}', '\u{202C}'], "")
}
pub fn show(c: &Component) {
    println!("## {:?} | {} | {} | {:?} | health {:?} {}", c.cat, plain(&c.title), plain(&c.subtitle), c.overall(), c.health, plain(&c.health_note));
    c.metrics.iter().for_each(|m| println!("   {} = {} [{:?}]", plain(&m.name), plain(&m.value), m.st));
    c.findings.iter().for_each(|f| println!("   * [{:?}] {}", f.st, plain(&f.text)));
    c.table.iter().for_each(|r| println!("   | {}", r.join(" | ")));
}
fn result(r: Result<TestResult, String>) {
    match r {
        Err(e) => println!("ERR {}", plain(&e)),
        Ok(r) => {
            println!("=> {} [{:?}] cancelled={} {}", r.name, r.st, r.cancelled, plain(&r.summary));
            r.details.iter().for_each(|m| println!("   {} = {} [{:?}]", plain(&m.name), plain(&m.value), m.st));
        }
    }
}

pub fn run(args: &[String]) -> bool {
    let Some(cmd) = args.first() else { return false };
    let inject = args.iter().any(|a| a == "--inject");
    let ctx = Ctx { inject, ..Default::default() };
    let n: u64 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(10);
    let gpus = gpu::enumerate();
    match cmd.as_str() {
        "info" => {
            let log = events::read();
            let board = ram::read_board();
            println!("{board:#?}\n{gpus:#?}");
            let mut numbers = vec![];
            for mut d in disks::enumerate() {
                numbers.push(d.index);
                disks::read_health(&mut d);
                println!("disk {} bus {} removable {} rot {:?} source '{}' letters {:?}", d.index, d.bus, d.removable, d.rotational, d.source, d.letters);
                show(&disks::component(&d));
            }
            show(&ram::component(&board));
            show(&cpu::component());
            gpu::components(&gpus, &[]).iter().for_each(show);
            show(&power::component(&log, None, board.laptop));
            show(&events::component(&log, &numbers));
            println!("batteries: {}", battery::components().len());
        }
        // ui <folder>: real scan plus sample results, one BMP per page, and the report
        "ui" => {
            let (hw, mut comps) = pc::scan(None);
            samples(&mut comps);
            let dir = &args[1];
            std::fs::write(format!("{dir}/report.html"), report::html(&hw, &comps, &report::timestamp().0)).unwrap();
            println!("saved: {:?}", report::save(&hw, &comps));
            let mut app = ui::App::new().unwrap();
            app.load(hw, comps);
            let mut shot = |n: &str, cat, scroll, w, h, run, dark| ui::snapshot(&mut app, cat, scroll, w, h, &format!("{dir}/{n}.bmp"), run, dark).unwrap();
            shot("summary", None, 0.0, 1204, 830, false, false);
            shot("summary-dark", None, 0.0, 1204, 830, false, true);
            shot("summary-small", None, 9999.0, 940, 680, true, false);
            shot("disk", Some(Cat::Disk), 0.0, 1204, 830, false, false);
            shot("disk-end", Some(Cat::Disk), 9999.0, 1204, 830, false, true);
            shot("ram", Some(Cat::Ram), 60.0, 1204, 700, true, false);
            shot("ram-dark", Some(Cat::Ram), 0.0, 1204, 830, true, true);
            shot("gpu", Some(Cat::Gpu), 0.0, 1204, 830, false, false);
            shot("psu", Some(Cat::Psu), 0.0, 1204, 830, false, false);
            shot("flash", Some(Cat::Flash), 0.0, 1204, 830, false, false);
            shot("system", Some(Cat::System), 0.0, 1204, 830, false, false);
        }
        "temps" => gpus.iter().for_each(|g| println!("{}: maker {:?}, neutral {:?}", g.name, gpu::Sensors::new(g).sample().temp, gpu::Sensors::neutral_temp(g))),
        "ramspeed" => result(ram::speed_test(&ram::read_board(), &ctx)),
        "ram" => result(ram::health_test(n, &ctx)),
        "cpu" => result(cpu::stress_test(n, &ctx)),
        "vram" => result(gpu::vram_test(&gpus[0], n, &ctx)),
        "gpu" => result(gpu::stress_test(&gpus[0], n, &ctx)),
        "psu" => result(power::test(&gpus, n, &ctx)),
        // flash <MB> <folder>
        "flash" => result(flash::run(flash::QUICK, &args[2], n << 20, &ctx)),
        // disk <file>: the read tests against a plain file instead of a raw drive
        "disk" | "scan" => {
            let size = std::fs::metadata(&args[1]).unwrap().len();
            let d = disks::Disk { size, rotational: Some(true), ..Default::default() };
            result(if cmd == "disk" { disks::quick_test(&d, &args[1], &ctx) } else { disks::full_scan(&d, &args[1], &ctx) });
        }
        _ => return false,
    }
    true
}

/// Made-up results and a made-up USB stick, only to look at every state of the window.
fn samples(list: &mut Vec<Component>) {
    let mut r = TestResult::new(ram::HEALTH);
    r.judge("الأخطاء", l("3"), Status::Bad);
    r.add("الذاكرة اللي اتفحصت", format!("{} من {}", bytes(6.5e9), bytes(17.1e9)));
    r.add("خطأ ثابت", l("1E1AE7481C8: 0000000000000000 -> 0000000000020000"));
    r.summary = "الرامات فيها أخطاء. جرّب كل رامة لوحدها عشان تعرف التالفة، ولو كسر السرعة أو XMP شغال اقفله وعيد.".into();
    let mut g = TestResult::new(gpu::STRESS);
    g.judge("أعلى حرارة", temp(88.0), Status::Warn);
    g.add_st("أخطاء حسابية", l("0"), Status::Good);
    g.summary = "كمّل من غير أخطاء، بس فيه ملاحظات تحت.".into();
    let mut c = TestResult::new(cpu::STRESS);
    c.judge("أخطاء حسابية", l("0"), Status::Good);
    c.summary = "استحمل الحمل الكامل من غير أخطاء.".into();
    for x in list.iter_mut() {
        match x.cat {
            Cat::Ram => x.set_result(r.clone()),
            Cat::Gpu => x.set_result(g.clone()),
            Cat::Cpu => x.set_result(c.clone()),
            _ => {}
        }
    }
    if let Some(d) = list.iter_mut().rfind(|c| c.cat == Cat::Disk && !c.table.is_empty()) {
        d.expanded = true;
    }
    let d = disks::Disk { index: 9, bus: 7, removable: true, model: "Generic Flash Disk".into(), size: 64_000_000_000, letters: vec!["C:".into()], serial: "0123456789".into(), ..Default::default() };
    let mut f = flash::component(&d);
    let mut r = TestResult::new(flash::FULL);
    r.judge("بيانات رجعت غلط", bytes(5.5e10), Status::Bad);
    r.add_st("السعة الحقيقية تقريبًا", bytes(8.0e9), Status::Bad);
    r.summary = format!("السعة مغشوشة: مكتوب {} والحقيقي حوالي {}.", bytes(6.4e10), bytes(8.0e9));
    f.set_result(r);
    let at = list.len() - 1;
    list.insert(at, f);
}
