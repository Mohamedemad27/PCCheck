//! Saves everything on screen as one self-contained HTML file.
use crate::model::*;
use crate::pc::{self, Hardware};
use std::path::PathBuf;

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
fn class(s: Status) -> &'static str {
    match s {
        Status::Good => "good",
        Status::Warn => "warn",
        Status::Bad => "bad",
        Status::Unknown => "none",
    }
}
fn rows(m: &[Metric]) -> String {
    m.iter().map(|m| format!("<div><dt>{}</dt><dd class=\"{}\">{}</dd></div>", esc(&m.name), class(m.st), esc(&m.value))).collect()
}

const CSS: &str = "
:root{--ink:#17202b;--mute:#5b6775;--line:#dde2e8;--good:#1b7f4b;--warn:#a85b00;--bad:#b3261e;--none:#66707d}
*{box-sizing:border-box}body{margin:0;background:#f3f5f7;color:var(--ink);font:15px/1.7 'Segoe UI',Tahoma,sans-serif}
main{max-width:920px;margin:0 auto;padding:32px 16px}h1{font-size:26px;margin:0}h2{font-size:18px;margin:0}h3{font-size:15px;margin:16px 0 4px}
.sub{color:var(--mute);margin:0}.card{background:#fff;border:1px solid var(--line);border-radius:10px;padding:20px;margin-top:16px;break-inside:avoid}
.head{display:flex;justify-content:space-between;gap:16px;align-items:start}.pill{border:1px solid currentColor;border-radius:99px;padding:1px 12px;font-size:13px;font-weight:600;white-space:nowrap}
dl{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:0 28px;margin:12px 0 0}dl div{display:flex;justify-content:space-between;gap:16px;border-bottom:1px solid #edf0f3;padding:5px 0}
dt{color:var(--mute)}dd{margin:0;font-weight:600;text-align:left;overflow-wrap:anywhere}ul{margin:12px 0 0;padding-inline-start:20px}
.good{color:var(--good)}.warn{color:var(--warn)}.bad{color:var(--bad)}dd.none{color:inherit}.pill.none,li.none{color:var(--none)}
.health{font-size:30px;font-weight:700}table{border-collapse:collapse;width:100%;font-size:13px;margin-top:8px}td,th{border-bottom:1px solid #edf0f3;padding:3px 8px;text-align:left}
.wide{overflow-x:auto}@media print{body{background:#fff}.card{border-color:#bbb}}";

pub fn html(hw: &Hardware, list: &[Component], when: &str) -> String {
    let (st, head, sub) = pc::verdict(list);
    let ident: String = pc::identity(hw).iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| format!("<div><dt>{k}</dt><dd>{}</dd></div>", esc(v))).collect();
    let mut o = format!(
        "<!DOCTYPE html><html lang=\"ar\" dir=\"rtl\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>تقرير فحص {0}</title><style>{CSS}</style></head><body><main>\
         <h1>تقرير فحص الكمبيوتر</h1><p class=\"sub\">{when}</p>\
         <section class=\"card\"><h2 class=\"{1}\">{2}</h2><p class=\"sub\">{3}</p><dl>{ident}</dl></section>",
        esc(&hw.name),
        class(st),
        esc(&head),
        esc(&sub)
    );
    for cat in CATS {
        for c in list.iter().filter(|c| c.cat == cat) {
            let s = c.overall();
            o += &format!("<section class=\"card\"><div class=\"head\"><div><h2>{}</h2><p class=\"sub\">{} · {}</p></div><span class=\"pill {}\">{}</span></div>", esc(&c.title), cat.title(), esc(&c.subtitle), class(s), c.status_text());
            if let Some(h) = c.health {
                o += &format!("<p class=\"sub\"><span class=\"health {}\">{}</span> {}</p>", class(c.info), pct(h as f64), esc(&c.health_note));
            }
            o += &format!("<dl>{}</dl>", rows(&c.metrics));
            if !c.findings.is_empty() {
                o += "<ul>";
                c.findings.iter().for_each(|f| o += &format!("<li class=\"{}\">{}</li>", class(f.st), esc(&f.text)));
                o += "</ul>";
            }
            for r in &c.results {
                o += &format!("<h3>{} <span class=\"{}\">({})</span></h3><p class=\"sub\">{}</p><dl>{}</dl>", esc(&r.name), class(r.st), if r.cancelled { "مكملش" } else { r.st.text() }, esc(&r.summary), rows(&r.details));
            }
            if !c.table.is_empty() {
                o += &format!("<details><summary>{}</summary><div class=\"wide\"><table dir=\"ltr\">", esc(&c.table_title));
                for (i, row) in c.table.iter().enumerate() {
                    let t = if i == 0 { "th" } else { "td" };
                    o += "<tr>";
                    row.iter().for_each(|v| o += &format!("<{t}>{}</{t}>", esc(v)));
                    o += "</tr>";
                }
                o += "</table></div></details>";
            }
            o += "</section>";
        }
    }
    o + "</main></body></html>"
}

/// (for display, for a file name) local date and time.
pub fn timestamp() -> (String, String) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (
        l(format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)),
        format!("{:04}-{:02}-{:02}_{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute),
    )
}

/// Next to the program (so it travels on the USB stick), or in Documents if that is read-only.
pub fn save(hw: &Hardware, list: &[Component]) -> Option<PathBuf> {
    let (shown, file) = timestamp();
    let text = html(hw, list, &shown);
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("PCCheck Reports")));
    let docs = std::env::var("USERPROFILE").ok().map(|p| PathBuf::from(p).join("Documents").join("PCCheck Reports"));
    [beside, docs].into_iter().flatten().find_map(|dir| {
        std::fs::create_dir_all(&dir).ok()?;
        let p = dir.join(format!("{}_{file}.html", hw.name));
        std::fs::write(&p, &text).ok().map(|_| p)
    })
}
