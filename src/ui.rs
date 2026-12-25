//! The window. Everything is drawn from the model on each paint; clicks map back through `hits`.
use crate::glass::*;
use crate::model::*;
use crate::pc::{self, Hardware};
use crate::{power, report, win};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, ScreenToClient, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const APP: &str = "فاحص الكمبيوتر";

const EDGE: f32 = 14.0;
const SIDE: f32 = 226.0;
const HEAD: f32 = 66.0;
const ISLAND: f32 = 76.0;
const GAP: f32 = 16.0;
const NAV_TOP: f32 = 82.0;
const NAV_ROW: f32 = 45.0;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Summary,
    Cat(Cat),
}
impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Summary => "الملخص",
            Page::Cat(c) => c.title(),
        }
    }
    fn cat(self) -> Option<Cat> {
        match self {
            Page::Summary => None,
            Page::Cat(c) => Some(c),
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum Action {
    Go(Option<Cat>),
    Test(usize, usize),
    Full(bool),
    Stop,
    Report,
    Refresh,
    Toggle(usize),
    Minimize,
    Maximize,
    Close,
}
type Brushwork<'a> = Pen<'a, Action>;

// ---------- state ----------

enum Msg {
    Scanned(Box<(Hardware, Vec<Component>)>),
    Done(usize, TestResult),
}

struct Running {
    label: String,
    ctx: Arc<Ctx>,
}

pub struct App {
    hwnd: HWND,
    hw: Arc<Hardware>,
    pub comps: Vec<Component>,
    interrupted: Option<String>,
    scanning: bool,
    running: Option<Running>,
    queue: VecDeque<(usize, TestDef)>,
    inbox: Arc<Mutex<Vec<Msg>>>,
    page: Page,
    scroll: f32,
    max_scroll: f32,
    mouse: (f32, f32),
    focus: Option<usize>,
    hits: Vec<(Rect, Action)>,
    saved: String,
    factory: ID2D1Factory,
    dw: IDWriteFactory,
    cache: RefCell<Cache>,
    backdrop: Option<Backdrop>,
    theme: Theme,
    /// Where the selected-page pill is now, and when it last moved.
    pill: f32,
    pill_at: Instant,
    target: Option<ID2D1HwndRenderTarget>,
}

impl App {
    pub fn new() -> Result<App> {
        unsafe {
            Ok(App {
                hwnd: HWND::default(),
                hw: Default::default(),
                comps: vec![],
                interrupted: None,
                scanning: true,
                running: None,
                queue: VecDeque::new(),
                inbox: Default::default(),
                page: Page::Summary,
                scroll: 0.0,
                max_scroll: 0.0,
                mouse: (-1.0, -1.0),
                focus: None,
                hits: vec![],
                saved: String::new(),
                factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
                dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                cache: Default::default(),
                backdrop: None,
                theme: if win::dark_apps() { DARK } else { LIGHT },
                pill: -1.0,
                pill_at: Instant::now(),
                target: None,
            })
        }
    }

    fn pages(&self) -> Vec<Page> {
        let mut v = vec![Page::Summary];
        // A desktop has no battery page; every other category stays visible even when empty.
        v.extend(CATS.iter().filter(|c| **c != Cat::Battery || self.comps.iter().any(|x| x.cat == Cat::Battery)).map(|c| Page::Cat(*c)));
        v
    }

    // ---------- painting ----------

    fn pen<'a>(&'a self, rt: &ID2D1RenderTarget, behind: Option<ID2D1Bitmap>, view: (f32, f32)) -> Brushwork<'a> {
        unsafe { rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE) };
        Pen { rt: rt.clone(), factory: &self.factory, dw: &self.dw, cache: &self.cache, theme: self.theme, behind, hits: vec![], mouse: self.mouse, focus: self.focus, dry: false, view }
    }

    fn draw(&mut self, rt: &ID2D1RenderTarget, w: f32, h: f32) -> Result<()> {
        let mut backdrop = self.backdrop.take();
        Backdrop::get(&mut backdrop, rt, w, h, &self.theme)?;
        let back = backdrop.as_ref().unwrap();
        let running = self.running.is_some();

        let area = w - SIDE - EDGE * 2.0;
        let cw = (area - 34.0).min(1060.0);
        let x = (area - cw) / 2.0 + 4.0;

        // Page content, drawn full size and, for glass that floats above it, once more in miniature to blur it.
        let content = |app: &App, rt: &ID2D1RenderTarget| {
            back.draw(rt, w, h);
            let mut p = app.pen(rt, Some(back.soft.clone()), (0.0, h));
            let top = HEAD + 10.0 - app.scroll;
            let end = match app.page {
                Page::Summary => app.draw_summary(&mut p, x, top, cw),
                Page::Cat(c) => app.draw_cat(&mut p, c, x, top, cw),
            };
            (std::mem::take(&mut p.hits), end + app.scroll + 26.0)
        };
        let (mut hits, mut height) = content(self, rt);
        if running {
            height += ISLAND + 14.0;
        }
        self.max_scroll = (height - h).max(0.0);
        if self.scroll > self.max_scroll {
            self.scroll = self.max_scroll;
        }

        let frosted = if self.scroll > 0.5 || running {
            let small = offscreen(rt, w, h, Some(9.0))?;
            unsafe {
                small.BeginDraw();
                content(self, &small);
                small.EndDraw(None, None)?;
                let smaller = offscreen(rt, w, h, Some(15.0))?;
                smaller.BeginDraw();
                smaller.DrawBitmap(&small.GetBitmap()?, Some(&Rect::new(0.0, 0.0, w, h).d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                smaller.EndDraw(None, None)?;
                Some(smaller.GetBitmap()?)
            }
        } else {
            None
        };

        // Header: content melts away under it instead of being cut by a line.
        if let (Some(f), true) = (&frosted, self.scroll > 0.5) {
            let strip = |y: f32, hh: f32, a: f32| unsafe {
                let r = Rect::new(0.0, y, w, hh).d2d();
                rt.DrawBitmap(f, Some(&r), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&r));
            };
            strip(0.0, HEAD - 6.0, 1.0);
            for i in 0..14 {
                strip(HEAD - 6.0 + i as f32 * 2.0, 2.0, 1.0 - (i + 1) as f32 / 15.0);
            }
        }
        // Clicks on content hidden by the header or the island must not go through.
        let floor = if running { h - ISLAND - 18.0 } else { h };
        hits.retain_mut(|(r, _)| {
            let (t, b) = (r.y.max(HEAD - 6.0), (r.y + r.h).min(floor));
            (r.y, r.h) = (t, b - t);
            r.h > 0.0
        });

        let mut p = self.pen(rt, Some(back.soft.clone()), (0.0, h));
        p.hits = hits;
        p.label(self.page.title(), x + 160.0, 19.0, cw - 162.0, 24.0, 700, p.theme.ink, Align::Start);
        self.draw_controls(&mut p);
        self.draw_side(&mut p, w - SIDE - EDGE, h);
        if let Some(r) = &self.running {
            p.behind = frosted.or(Some(back.soft.clone()));
            let iw = cw.min(700.0);
            Self::draw_island(&mut p, r, self.queue.len(), Rect::new(x + (cw - iw) / 2.0, h - ISLAND - 18.0, iw, ISLAND));
        }
        if self.max_scroll > 0.0 {
            let (top, room) = (HEAD, h - HEAD - EDGE);
            let len = (room * h / (h + self.max_scroll)).max(44.0);
            p.fill(Rect::new(4.0, top + self.scroll / self.max_scroll * (room - len), 5.0, len), 2.5, p.theme.ink, 0.25);
        }
        let hits = std::mem::take(&mut p.hits);
        drop(p);
        self.hits = hits;
        self.backdrop = backdrop;
        Ok(())
    }

    /// Close, maximise and minimise, at the left because the window reads right to left.
    fn draw_controls(&self, p: &mut Brushwork) {
        let zoomed = unsafe { IsZoomed(self.hwnd).as_bool() };
        for (i, a) in [Action::Close, Action::Maximize, Action::Minimize].into_iter().enumerate() {
            let r = Rect::new(EDGE + 4.0 + i as f32 * 42.0, 16.0, 34.0, 34.0);
            let hover = p.hit(r, 17.0, a.clone());
            let close = a == Action::Close && hover;
            p.fill(r, 17.0, if close { 0xD92D20 } else { 0xFFFFFF }, if close { 1.0 } else { [[0.55, 0.95], [0.10, 0.22]][p.theme.dark as usize][hover as usize] });
            p.rim(r, 17.0, 0.9);
            let (cx, cy, c) = (r.x + 17.0, r.y + 17.0, if close { 0xFFFFFF } else { p.theme.ink });
            match a {
                Action::Close => {
                    p.line((cx - 4.5, cy - 4.5), (cx + 4.5, cy + 4.5), c, 1.0, 1.5);
                    p.line((cx - 4.5, cy + 4.5), (cx + 4.5, cy - 4.5), c, 1.0, 1.5);
                }
                Action::Maximize if zoomed => {
                    p.outline(Rect::new(cx - 5.0, cy - 2.5, 7.5, 7.5), 2.0, c, 1.0, 1.4);
                    p.line((cx - 1.5, cy - 5.0), (cx + 5.0, cy - 5.0), c, 1.0, 1.4);
                    p.line((cx + 5.0, cy - 5.0), (cx + 5.0, cy + 1.5), c, 1.0, 1.4);
                }
                Action::Maximize => p.outline(Rect::new(cx - 5.0, cy - 5.0, 10.0, 10.0), 2.6, c, 1.0, 1.5),
                _ => p.line((cx - 5.0, cy), (cx + 5.0, cy), c, 1.0, 1.5),
            }
        }
    }

    fn draw_side(&self, p: &mut Brushwork, x: f32, h: f32) {
        let t = p.theme;
        p.glass(Rect::new(x, EDGE, SIDE, h - EDGE * 2.0), 26.0, 1.0);
        p.label(APP, x + 18.0, 30.0, SIDE - 38.0, 18.0, 700, t.ink, Align::Start);
        p.label(&l(&self.hw.name), x + 18.0, 55.0, SIDE - 38.0, 12.0, 400, t.mute, Align::Start);

        let pill = Rect::new(x + 9.0, self.pill, SIDE - 18.0, NAV_ROW - 3.0);
        p.fill(pill, 16.0, t.accent, if t.dark { 0.20 } else { 0.14 });
        p.rim(pill, 16.0, 0.8);
        for (i, page) in self.pages().into_iter().enumerate() {
            let y = EDGE + NAV_TOP + i as f32 * NAV_ROW;
            let r = Rect::new(x + 9.0, y, SIDE - 18.0, NAV_ROW - 3.0);
            let hover = p.hit(r, 16.0, Action::Go(page.cat()));
            let on = self.page == page;
            if hover && !on {
                p.fill(r, 16.0, t.ink, 0.06);
            }
            let c = if on { t.accent } else { t.ink };
            p.icon(page.cat(), x + SIDE - 32.0, y + 21.0, c);
            p.label(page.title(), x + 40.0, y + 10.5, SIDE - 92.0, 14.5, if on { 600 } else { 400 }, c, Align::Start);
            if let Some(s) = page.cat().and_then(|c| self.comps.iter().filter(|x| x.cat == c).map(|x| x.overall()).max()) {
                p.mark(x + 28.0, y + 21.0, 8.0, s);
            }
        }
        let idle = self.running.is_none() && !self.scanning;
        for (i, (name, a)) in [("حفظ التقرير", Action::Report), ("تحديث القايمة", Action::Refresh)].into_iter().enumerate() {
            let r = Rect::new(x + 14.0, h - EDGE - 102.0 + i as f32 * 46.0, SIDE - 28.0, 40.0);
            p.button_sized(r, name, "", Look::Glass, idle.then_some(a));
        }
    }

    /// The running test, floating over the page.
    fn draw_island(p: &mut Brushwork, r: &Running, left: usize, b: Rect) {
        let t = p.theme;
        let (done, live) = r.ctx.progress.lock().unwrap().clone();
        p.glass(b, 38.0, 1.5);
        let (cx, cy) = (b.x + b.w - 40.0, b.y + b.h / 2.0);
        p.ring(cx, cy, 23.0, 5.0, done as f32, t.accent);
        p.text(&l(num(done, 0)), cx - 23.0, cy - 9.5, 46.0, 13.0, 700, t.ink, Align::Center);
        let bw = p.button_width("إيقاف", "");
        p.button(b.x + 18.0 + bw, b.y + 18.0, "إيقاف", "", Look::Glass, Some(Action::Stop));
        let (tx, tw) = (b.x + bw + 34.0, b.w - bw - 34.0 - 78.0);
        let name = if left > 0 { format!("{} · باقي بعده {}", r.label, l(left.to_string())) } else { r.label.clone() };
        p.label(&name, tx, b.y + 16.0, tw, 14.5, 600, t.ink, Align::Start);
        p.label(&live, tx, b.y + 39.0, tw, 12.5, 400, t.mute, Align::Start);
    }

    fn draw_summary(&self, p: &mut Brushwork, x: f32, y0: f32, w: f32) -> f32 {
        let t = p.theme;
        let mut y = y0;
        if self.scanning && self.comps.is_empty() {
            let r = Rect::new(x, y, w, 96.0);
            p.glass(r, 28.0, 1.0);
            p.text("بقرأ مكونات الجهاز...", x + 28.0, y + 34.0, w - 56.0, 18.0, 600, t.ink, Align::Start);
            return y + 96.0;
        }
        let (st, head, sub) = pc::verdict(&self.comps);
        let idle = self.running.is_none() && !self.scanning;
        let hero = |p: &mut Brushwork, y: f32, dry: bool| {
            let was = p.dry;
            p.dry |= dry;
            let mut cy = y + 26.0;
            let tw = w - 150.0;
            p.disc(x + w - 64.0, y + 62.0, 44.0, t.tone(st), 0.14);
            p.mark(x + w - 64.0, y + 62.0, 31.0, st);
            cy += p.text(&head, x + 28.0, cy, tw, 22.0, 700, if st == Status::Unknown { t.ink } else { t.tone(st) }, Align::Start) + 3.0;
            cy += p.text(&sub, x + 28.0, cy, tw, 13.5, 400, t.mute, Align::Start) + 18.0;
            let mut right = x + w - 122.0;
            for (deep, name) in [(false, "فحص سريع شامل"), (true, "فحص عميق شامل")] {
                let secs: u64 = self.plan(deep).iter().map(|(_, t)| pc::seconds(&t.id)).sum();
                right -= p.button(right, cy, name, &format!("حوالي {}", duration(secs as f64)), if deep { Look::Glass } else { Look::Primary }, idle.then_some(Action::Full(deep))) + 12.0;
            }
            cy += 54.0;
            if !self.saved.is_empty() {
                cy += 12.0;
                cy += p.text(&self.saved, x + 28.0, cy, tw, 12.5, 400, t.mute, Align::Start);
            }
            p.dry = was;
            cy + 26.0 - y
        };
        let h = hero(p, y, true);
        p.glass(Rect::new(x, y, w, h), 28.0, 1.0);
        hero(p, y, false);
        y += h + GAP;

        // One tile per part; click to open its page.
        let n = ((w + GAP) / (270.0 + GAP)).floor().clamp(1.0, 4.0);
        let (tw, th) = ((w - GAP * (n - 1.0)) / n, 148.0);
        for (i, c) in self.comps.iter().enumerate() {
            let (col, row) = (i % n as usize, i / n as usize);
            let r = Rect::new(x + w - tw - col as f32 * (tw + GAP), y + row as f32 * (th + GAP), tw, th);
            p.glass(r, 24.0, 1.0);
            if p.hit(r, 24.0, Action::Go(Some(c.cat))) {
                p.fill(r, 24.0, 0xFFFFFF, if t.dark { 0.06 } else { 0.35 });
            }
            let (right, s) = (r.x + r.w - 18.0, c.overall());
            p.icon_tile(Some(c.cat), right, r.y + 18.0);
            let (lx, lw) = (r.x + 18.0, tw - 36.0 - 52.0);
            p.label(c.cat.one(), lx, r.y + 18.0, lw, 12.0, 400, t.mute, Align::Start);
            let title = if c.title == c.cat.title() { c.subtitle.clone() } else { l(&c.title) };
            p.label(&title, lx, r.y + 35.0, lw, 15.0, 600, t.ink, Align::Start);
            if c.title != c.cat.title() {
                p.label(&c.subtitle, r.x + 18.0, r.y + 68.0, tw - 36.0, 12.5, 400, t.mute, Align::Start);
            }
            let text = c.status_text();
            let cw = p.width(text, 12.5, 600) + 44.0;
            p.chip(right - cw, r.y + th - 46.0, s, text);
            if let Some(h) = c.health {
                let (cx, cy) = (r.x + 44.0, r.y + th - 40.0);
                p.ring(cx, cy, 22.0, 5.0, h as f32, t.tone(s));
                p.text(&l(h.to_string()), cx - 22.0, cy - 9.5, 44.0, 13.0, 700, t.ink, Align::Center);
            }
        }
        y += (self.comps.len() as f32 / n).ceil() * (th + GAP);

        let ident: Vec<Metric> = pc::identity(&self.hw).into_iter().map(|(k, v)| Metric { name: k.into(), value: v, st: Status::Unknown }).collect();
        let was = std::mem::replace(&mut p.dry, true);
        let h = p.metrics(&ident, x + 28.0, 0.0, w - 56.0) + 28.0;
        p.dry = was;
        p.glass(Rect::new(x, y, w, h), 24.0, 1.0);
        p.metrics(&ident, x + 28.0, y + 14.0, w - 56.0);
        y + h
    }

    fn draw_cat(&self, p: &mut Brushwork, cat: Cat, x: f32, y0: f32, w: f32) -> f32 {
        let mut y = y0;
        let list: Vec<usize> = (0..self.comps.len()).filter(|&i| self.comps[i].cat == cat).collect();
        if list.is_empty() {
            let s = match cat {
                _ if self.scanning => "بقرأ مكونات الجهاز...",
                Cat::Flash => "مفيش فلاشة متوصلة. وصّل واحدة وهتظهر هنا لوحدها.",
                _ => "مفيش حاجة من النوع ده في الجهاز.",
            };
            p.glass(Rect::new(x, y, w, 84.0), 24.0, 1.0);
            p.icon_tile(Some(cat), x + w - 22.0, y + 22.0);
            p.text(s, x + 28.0, y + 31.0, w - 112.0, 14.5, 400, p.theme.ink, Align::Start);
            return y + 84.0;
        }
        for i in list {
            let was = std::mem::replace(&mut p.dry, true);
            let h = self.draw_card(p, i, x + 26.0, 0.0, w - 52.0) + 26.0;
            p.dry = was;
            if y + h > p.view.0 && y < p.view.1 {
                p.glass(Rect::new(x, y, w, h), 26.0, 1.0);
                self.draw_card(p, i, x + 26.0, y, w - 52.0);
            }
            y += h + GAP;
        }
        y - GAP
    }

    /// Contents of one component; returns the y below the last item.
    fn draw_card(&self, p: &mut Brushwork, i: usize, x: f32, y0: f32, w: f32) -> f32 {
        let t = p.theme;
        let c = &self.comps[i];
        let st = c.overall();
        let mut y = y0 + 24.0;
        let chip = p.chip(x, y, st, c.status_text());
        let lead = if c.health.is_some() { 98.0 } else { 56.0 };
        let (tx, tw) = (x + chip + 16.0, w - lead - chip - 16.0);
        if let Some(h) = c.health {
            let (cx, cy) = (x + w - 40.0, y + 40.0);
            p.ring(cx, cy, 36.0, 8.0, h as f32, t.tone(c.info));
            p.text(&pct(h as f64), cx - 36.0, cy - 13.0, 72.0, 18.0, 700, t.ink, Align::Center);
        } else {
            p.icon_tile(Some(c.cat), x + w, y);
        }
        let mut ty = y + if c.health.is_some() { 6.0 } else { -2.0 };
        ty += p.text(&l(&c.title), tx, ty, tw, 18.0, 700, t.ink, Align::Start) + 1.0;
        ty += p.text(&c.subtitle, tx, ty, tw, 13.0, 400, t.mute, Align::Start) + 2.0;
        if !c.health_note.is_empty() {
            ty += p.text(&c.health_note, tx, ty, tw, 13.0, 400, t.mute, Align::Start);
        }
        y = ty.max(y + if c.health.is_some() { 84.0 } else { 42.0 }) + 10.0;
        y = p.metrics(&c.metrics, x, y, w);
        if !c.findings.is_empty() {
            y += 12.0;
            for f in &c.findings {
                p.mark(x + w - 9.0, y + 10.0, 8.0, f.st);
                let color = if f.st > Status::Good { t.tone(f.st) } else { t.mute };
                y += p.text(&f.text, x, y, w - 28.0, 13.5, 400, color, Align::Start) + 7.0;
            }
        }
        if !c.tests.is_empty() {
            y += 14.0;
            let (mut right, idle) = (x + w, self.running.is_none() && !self.scanning);
            for (k, d) in c.tests.iter().enumerate() {
                let bw = p.button_width(&d.label, &d.duration);
                if right - bw < x && right < x + w {
                    right = x + w;
                    y += 64.0;
                }
                p.button(right, y, &d.label, &d.duration, if k == 0 { Look::Primary } else { Look::Glass }, idle.then_some(Action::Test(i, k)));
                right -= bw + 10.0;
            }
            y += 54.0;
        }
        for r in &c.results {
            y += 16.0;
            let body = |p: &mut Brushwork, y: f32| {
                let (x, w) = (x + 20.0, w - 40.0);
                let s = if r.cancelled && r.st == Status::Unknown { "مكملش" } else { r.st.text() };
                let chip = p.chip(x, y + 16.0, r.st, s);
                let (tx, tw) = (x + chip + 16.0, w - chip - 16.0);
                let mut y = y + 16.0;
                y += p.text(&r.name, tx, y, tw, 14.5, 600, t.ink, Align::Start) + 2.0;
                y += p.text(&r.summary, tx, y, tw, 13.5, 400, if r.st > Status::Good { t.tone(r.st) } else { t.ink }, Align::Start) + 6.0;
                p.metrics(&r.details, x, y, w) + 8.0
            };
            let was = std::mem::replace(&mut p.dry, true);
            let h = body(p, 0.0);
            p.dry = was;
            p.inset(Rect::new(x, y, w, h), 18.0);
            body(p, y);
            y += h;
        }
        if !c.table.is_empty() {
            y += 16.0;
            let s = format!("{} {}", if c.expanded { "إخفاء" } else { "عرض" }, c.table_title);
            p.button(x + w, y, &s, "", Look::Glass, Some(Action::Toggle(i)));
            y += 40.0;
            if c.expanded {
                y += 14.0;
                p.inset(Rect::new(x, y, w, c.table.len() as f32 * 27.0 + 12.0), 18.0);
                y += 6.0;
                let cols = [0.07, 0.35, 0.12, 0.12, 0.12, 0.22];
                for (n, row) in c.table.iter().enumerate() {
                    let mut cx = x + 18.0;
                    for (v, f) in row.iter().zip(cols) {
                        p.label(&l(v), cx, y + 5.0, (w - 36.0) * f - 8.0, 12.5, if n == 0 { 600 } else { 400 }, if n == 0 { t.mute } else { t.ink }, Align::End);
                        cx += (w - 36.0) * f;
                    }
                    y += 27.0;
                    if n + 1 < c.table.len() {
                        p.hairline(x + 18.0, y, w - 36.0);
                    }
                }
                y += 6.0;
            }
        }
        y
    }

    fn pill_target(&self) -> f32 {
        EDGE + NAV_TOP + self.pages().iter().position(|p| *p == self.page).unwrap_or(0) as f32 * NAV_ROW
    }
    /// Moves the selection pill towards its page; true while it is still on its way.
    fn glide(&mut self) -> bool {
        let to = self.pill_target();
        let dt = self.pill_at.elapsed().as_secs_f32().min(0.05);
        self.pill_at = Instant::now();
        let mut animate = windows::core::BOOL(1);
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut animate as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        if self.pill < 0.0 || !animate.as_bool() || (to - self.pill).abs() < 0.6 {
            self.pill = to;
            return false;
        }
        self.pill += (to - self.pill) * (1.0 - (-dt * 17.0).exp());
        true
    }

    // ---------- behaviour ----------

    /// Tests of a full check, in sidebar order.
    fn plan(&self, deep: bool) -> Vec<(usize, TestDef)> {
        self.comps.iter().enumerate().flat_map(|(i, c)| c.tests.iter().filter(move |t| if deep { t.deep } else { t.quick }).map(move |t| (i, t.clone()))).collect()
    }

    fn confirm(&self, text: &str) -> bool {
        unsafe { MessageBoxW(Some(self.hwnd), &HSTRING::from(text), &HSTRING::from(APP), MB_YESNO | MB_ICONWARNING | MB_RTLREADING | MB_RIGHT) == IDYES }
    }

    fn act(&mut self, a: Action) {
        match a {
            Action::Go(cat) => {
                self.page = cat.map_or(Page::Summary, Page::Cat);
                self.scroll = 0.0;
                self.pill_at = Instant::now();
            }
            Action::Minimize | Action::Maximize => unsafe {
                let how = if a == Action::Minimize {
                    SW_MINIMIZE
                } else if IsZoomed(self.hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                };
                // Posted, because resizing sends messages back while this one is being handled.
                let _ = PostMessageW(Some(self.hwnd), WM_SHOW_LATER, WPARAM(how.0 as usize), LPARAM(0));
            },
            Action::Close => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            Action::Toggle(i) => self.comps[i].expanded = !self.comps[i].expanded,
            Action::Stop => {
                self.queue.clear();
                if let Some(r) = &self.running {
                    r.ctx.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::Test(i, k) => {
                let t = self.comps[i].tests[k].clone();
                if t.confirm.as_ref().map_or(true, |c| self.confirm(c)) {
                    self.queue.push_back((i, t));
                    self.next();
                }
            }
            Action::Full(deep) => {
                if self.confirm("الفحص بيحمّل الجهاز لأقصى درجة، ولو الباور ضعيف أو التبريد سيئ الجهاز ممكن يفصل.\n\nاحفظ شغلك واقفل البرامج المفتوحة الأول. الفلاشات مش داخلة في الفحص الشامل، ليها أزرار لوحدها.\n\nنبدأ؟") {
                    self.queue = self.plan(deep).into();
                    self.next();
                }
            }
            Action::Report => {
                self.page = Page::Summary;
                self.scroll = 0.0;
                self.saved = match report::save(&self.hw, &self.comps) {
                    Some(p) => {
                        // Through Explorer, so the browser opens without this program's admin rights.
                        let _ = std::process::Command::new("explorer.exe").arg(&p).spawn();
                        format!("التقرير اتحفظ في {}", l(p.to_string_lossy()))
                    }
                    None => "مقدرتش أحفظ التقرير. اتأكد إن مكان البرنامج فيه مساحة ومش محمي من الكتابة.".into(),
                };
            }
            Action::Refresh => self.scan(),
        }
    }

    fn post(&self) -> impl Fn(Msg) + Send + 'static {
        let (inbox, hwnd) = (self.inbox.clone(), self.hwnd.0 as isize);
        move |m| {
            inbox.lock().unwrap().push(m);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn scan(&mut self) {
        self.scanning = true;
        let (post, cut) = (self.post(), self.interrupted.clone());
        std::thread::spawn(move || post(Msg::Scanned(Box::new(pc::scan(cut.as_deref())))));
    }

    fn next(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some((comp, t)) = self.queue.pop_front() else { return };
        let ctx = Arc::new(Ctx::default());
        self.running = Some(Running { label: t.label.clone(), ctx: ctx.clone() });
        let (post, hw) = (self.post(), self.hw.clone());
        std::thread::spawn(move || post(Msg::Done(comp, pc::run(&t.id, &t.label, &hw, &ctx))));
    }

    fn receive(&mut self) {
        let msgs: Vec<Msg> = self.inbox.lock().unwrap().drain(..).collect();
        for m in msgs {
            match m {
                Msg::Scanned(b) => self.load(b.0, b.1),
                Msg::Done(i, r) => {
                    self.running = None;
                    self.comps[i].set_result(r);
                    self.next();
                }
            }
        }
    }

    /// Takes a fresh scan, keeping test results of parts that are still there.
    pub fn load(&mut self, hw: Hardware, mut comps: Vec<Component>) {
        for c in &mut comps {
            let same = |o: &&Component| o.cat == c.cat && o.title == c.title && o.tests.first().map(|t| &t.id) == c.tests.first().map(|t| &t.id);
            if let Some(old) = self.comps.iter().find(same) {
                c.results = old.results.clone();
                c.expanded = old.expanded;
            }
        }
        (self.hw, self.comps, self.scanning) = (Arc::new(hw), comps, false);
    }

    fn paint(&mut self) {
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            let size = D2D_SIZE_U { width: rc.right.max(1) as u32, height: rc.bottom.max(1) as u32 };
            let dpi = GetDpiForWindow(self.hwnd).max(96) as f32;
            if self.target.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES { r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE, ..Default::default() };
                self.backdrop = None;
                self.target = self.factory.CreateHwndRenderTarget(&props, &D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: self.hwnd, pixelSize: size, presentOptions: D2D1_PRESENT_OPTIONS_NONE }).ok();
            }
            let Some(t) = self.target.clone() else { return };
            let _ = t.Resize(&size);
            t.SetDpi(dpi, dpi);
            let rt: ID2D1RenderTarget = t.cast().unwrap();
            if self.glide() {
                SetTimer(Some(self.hwnd), TIMER_GLIDE, 10, None);
            }
            rt.BeginDraw();
            let ok = self.draw(&rt, size.width as f32 * 96.0 / dpi, size.height as f32 * 96.0 / dpi).is_ok();
            if rt.EndDraw(None, None).is_err() || !ok {
                (self.target, self.backdrop) = (None, None);
            }
        }
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn point(&self, lp: LPARAM) -> (f32, f32) {
        let k = 96.0 / unsafe { GetDpiForWindow(self.hwnd) }.max(96) as f32;
        ((lp.0 & 0xFFFF) as i16 as f32 * k, (lp.0 >> 16 & 0xFFFF) as i16 as f32 * k)
    }
    /// Later hits are drawn on top of earlier ones.
    fn at(&self, pt: (f32, f32)) -> Option<Action> {
        self.hits.iter().rev().find(|h| h.0.has(pt)).map(|h| h.1.clone())
    }

    fn key(&mut self, vk: VIRTUAL_KEY) {
        let view = 420.0;
        match vk {
            VK_DOWN => self.scroll += 60.0,
            VK_UP => self.scroll -= 60.0,
            VK_NEXT => self.scroll += view,
            VK_PRIOR => self.scroll -= view,
            VK_HOME => self.scroll = 0.0,
            VK_END => self.scroll = self.max_scroll,
            VK_TAB if !self.hits.is_empty() => {
                let n = self.hits.len();
                let back = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
                self.focus = Some(match self.focus {
                    None => 0,
                    Some(f) if back => (f + n - 1) % n,
                    Some(f) => (f + 1) % n,
                });
            }
            VK_RETURN | VK_SPACE => {
                if let Some(a) = self.focus.and_then(|f| self.hits.get(f)).map(|h| h.1.clone()) {
                    self.act(a);
                }
            }
            _ => return,
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll);
        self.redraw();
    }
}

// ---------- window ----------

const TIMER_LIVE: usize = 1;
const TIMER_DEVICES: usize = 2;
const TIMER_GLIDE: usize = 3;
const WM_SHOW_LATER: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// Thickness of the invisible border Windows keeps outside a resizable window.
fn frame(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCALCSIZE && wp.0 != 0 {
        // Drop the standard title bar but keep the side borders, so resizing, snapping and the shadow still work.
        let p = lp.0 as *mut NCCALCSIZE_PARAMS;
        let top = (*p).rgrc[0].top;
        let r = DefWindowProcW(hwnd, msg, wp, lp);
        (*p).rgrc[0].top = top + if IsZoomed(hwnd).as_bool() { frame(hwnd) } else { 0 };
        return r;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RefCell<App>;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    // A message box pumps messages while the app is borrowed; painting then simply waits.
    let Ok(mut app) = (*ptr).try_borrow_mut() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            app.paint();
            let _ = EndPaint(hwnd, &ps);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => app.redraw(),
        WM_NCHITTEST => {
            let hit = DefWindowProcW(hwnd, msg, wp, lp);
            if hit.0 != HTCLIENT as isize {
                return hit;
            }
            let mut pt = POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: (lp.0 >> 16 & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            if pt.y < frame(hwnd) && !IsZoomed(hwnd).as_bool() {
                return LRESULT(HTTOP as isize);
            }
            let k = 96.0 / GetDpiForWindow(hwnd).max(96) as f32;
            let p = (pt.x as f32 * k, pt.y as f32 * k);
            // The header, and the top of the sidebar, drag the window.
            return LRESULT(if p.1 < HEAD + 10.0 && app.at(p).is_none() { HTCAPTION } else { HTCLIENT } as isize);
        }
        WM_SHOW_LATER => {
            drop(app);
            let _ = ShowWindow(hwnd, SHOW_WINDOW_CMD(wp.0 as i32));
        }
        WM_SETTINGCHANGE => {
            let theme = if win::dark_apps() { DARK } else { LIGHT };
            if theme != app.theme {
                (app.theme, app.backdrop) = (theme, None);
                app.redraw();
            }
        }
        WM_TIMER if wp.0 == TIMER_GLIDE => {
            let _ = KillTimer(Some(hwnd), TIMER_GLIDE);
            app.redraw();
        }
        WM_APP => {
            app.receive();
            app.redraw();
        }
        WM_TIMER if wp.0 == TIMER_LIVE => {
            // Also picks up a result that arrived while a message box was open.
            let waiting = !app.inbox.lock().unwrap().is_empty();
            if waiting {
                app.receive();
            }
            if waiting || app.running.is_some() {
                app.redraw();
            }
        }
        WM_TIMER if wp.0 == TIMER_DEVICES => {
            // Something was plugged in or out; wait for a quiet moment before rescanning.
            if app.running.is_none() && !app.scanning {
                let _ = KillTimer(Some(hwnd), TIMER_DEVICES);
                app.scan();
                app.redraw();
            }
        }
        WM_DEVICECHANGE => {
            SetTimer(Some(hwnd), TIMER_DEVICES, 1500, None);
        }
        WM_MOUSEMOVE => {
            let pt = app.point(lp);
            if app.at(pt) != app.at(app.mouse) {
                app.redraw();
            }
            app.mouse = pt;
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
        }
        WM_MOUSELEAVE => {
            app.mouse = (-1.0, -1.0);
            app.redraw();
        }
        WM_LBUTTONUP => {
            app.focus = None;
            let pt = app.point(lp);
            if let Some(a) = app.at(pt) {
                app.act(a);
            }
            app.redraw();
        }
        WM_SETCURSOR if lp.0 & 0xFFFF == HTCLIENT as isize => {
            let id = if app.at(app.mouse).is_some() { IDC_HAND } else { IDC_ARROW };
            SetCursor(LoadCursorW(None, id).ok());
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let d = (wp.0 >> 16 & 0xFFFF) as i16 as f32;
            app.scroll = (app.scroll - d * 0.7).clamp(0.0, app.max_scroll);
            app.redraw();
        }
        WM_KEYDOWN => app.key(VIRTUAL_KEY(wp.0 as u16)),
        WM_GETMINMAXINFO => {
            let k = GetDpiForWindow(hwnd).max(96) as i32;
            (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 940 * k / 96, y: 680 * k / 96 };
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            drop(app);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        WM_CLOSE => {
            if app.running.is_some() && !app.confirm("فيه اختبار شغال. تقفل البرنامج؟") {
                return LRESULT(0);
            }
            // Let the test stop by itself so it can remove its files and its "running" mark.
            app.queue.clear();
            if let Some(r) = &app.running {
                r.ctx.cancel.store(true, Ordering::Relaxed);
                let _ = ShowWindow(hwnd, SW_HIDE);
                drop(app);
                for _ in 0..300 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    if (*ptr).try_borrow().map_or(false, |a| a.inbox.lock().unwrap().iter().any(|m| matches!(m, Msg::Done(..)))) {
                        break;
                    }
                }
            } else {
                drop(app);
            }
            let _ = DestroyWindow(hwnd);
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

pub fn run() -> Result<()> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("PCCheckWindow");
        let icon = LoadIconW(Some(inst.into()), PCWSTR(1 as *const u16)).unwrap_or_default();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst.into(), hIcon: icon, lpszClassName: class, ..Default::default() });
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, &HSTRING::from(APP), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 1220, 840, None, None, Some(inst.into()), None)?;
        let k = GetDpiForWindow(hwnd).max(96) as i32;
        let screen = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN) - 60);
        let (w, h) = ((1220 * k / 96).min(screen.0), (840 * k / 96).min(screen.1));
        let _ = SetWindowPos(hwnd, None, (screen.0 - w) / 2, (screen.1 - h) / 2, w, h, SWP_NOZORDER | SWP_FRAMECHANGED);
        // A one-pixel glass margin keeps the system drop shadow on a window without a title bar.
        if let Some(f) = win::dyn_fn("dwmapi.dll", "DwmExtendFrameIntoClientArea") {
            let f: unsafe extern "system" fn(HWND, *const [i32; 4]) -> i32 = std::mem::transmute(f);
            f(hwnd, &[0, 0, 1, 0]);
        }

        let mut app = App::new()?;
        app.hwnd = hwnd;
        app.interrupted = power::interrupted();
        app.scan();
        let app = Box::new(RefCell::new(app));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &*app as *const _ as isize);
        SetTimer(Some(hwnd), TIMER_LIVE, 250, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}

/// Development only: paints one page to a BMP so it can be looked at without a screen.
#[cfg(feature = "dev")]
pub fn snapshot(app: &mut App, page: Option<Cat>, scroll: f32, w: u32, h: u32, path: &str, running: bool, dark: bool) -> Result<()> {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, ..Default::default() };
        let rt = app.factory.CreateWicBitmapRenderTarget(&bmp, &props)?;
        if running {
            let ctx = Arc::new(Ctx::default());
            ctx.report(42.0, format!("بيفحص {} · لفة {} · أخطاء: {}", bytes(6.5e9), l("2"), l("0")));
            app.running = Some(Running { label: "اختبار سلامة الرامات".into(), ctx });
        } else {
            app.running = None;
        }
        app.page = page.map_or(Page::Summary, Page::Cat);
        (app.scroll, app.backdrop, app.theme) = (scroll, None, if dark { DARK } else { LIGHT });
        app.pill = app.pill_target();
        for i in 0..3 {
            let t = Instant::now();
            rt.BeginDraw();
            app.draw(&rt, w as f32, h as f32)?; // more than once: the first pass learns the scroll range
            rt.EndDraw(None, None)?;
            if i == 2 {
                println!("{path}: frame {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let mut px = vec![0u8; (w * h * 4) as usize];
        bmp.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        // Minimal 32-bit BMP, top row first.
        let mut f = b"BM".to_vec();
        for v in [54 + px.len() as u32, 0, 54, 40, w, (h as i32).wrapping_neg() as u32, 1 | 32 << 16, 0, px.len() as u32, 0, 0, 0, 0] {
            f.extend(v.to_le_bytes());
        }
        f.extend(px);
        std::fs::write(path, f).unwrap();
        Ok(())
    }
}
