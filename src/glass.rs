//! The look: a colourful backdrop, frosted panels with bent edges and bright rims, and the drawing helpers.
//! Direct2D runs in software mode on purpose: a faulty card must not take the window down with it.
use crate::model::*;
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::{w, Result};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, Default, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    pub fn grow(&self, d: f32) -> Rect {
        Rect { x: self.x - d, y: self.y - d, w: self.w + d * 2.0, h: self.h + d * 2.0 }
    }
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn round(&self, r: f32) -> D2D1_ROUNDED_RECT {
        let r = r.min(self.h / 2.0).min(self.w / 2.0).max(0.0);
        D2D1_ROUNDED_RECT { rect: self.d2d(), radiusX: r, radiusY: r }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    /// Right edge: where Arabic starts.
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub ink: u32,
    pub mute: u32,
    pub accent: u32,
    /// Panel colour, and its opacity at the top and bottom.
    glass: (u32, f32, f32),
    /// Rim light: bright corner, middle, far corner.
    rim: (f32, f32, f32),
    shadow: f32,
    /// Hairlines and quiet fills, as an opacity of the ink colour.
    pub hair: f32,
}
pub const LIGHT: Theme = Theme { dark: false, ink: 0x0F1829, mute: 0x3F4C60, accent: 0x0A5FE0, glass: (0xFFFFFF, 0.74, 0.58), rim: (1.0, 0.35, 0.85), shadow: 0.020, hair: 0.10 };
pub const DARK: Theme = Theme { dark: true, ink: 0xF1F5FB, mute: 0xB3BFD1, accent: 0x6FB0FF, glass: (0x131C30, 0.58, 0.70), rim: (0.55, 0.08, 0.28), shadow: 0.05, hair: 0.13 };

impl Theme {
    pub fn tone(&self, s: Status) -> u32 {
        match (s, self.dark) {
            (Status::Good, false) => 0x0B6B3A,
            (Status::Warn, false) => 0x8A4700,
            (Status::Bad, false) => 0xB0201A,
            (Status::Unknown, false) => 0x4A566A,
            (Status::Good, true) => 0x5BE39B,
            (Status::Warn, true) => 0xFFC163,
            (Status::Bad, true) => 0xFF8E85,
            (Status::Unknown, true) => 0xAEBACB,
        }
    }
}

fn color(c: u32, a: f32) -> D2D1_COLOR_F {
    let f = |s: u32| ((c >> s) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r: f(16), g: f(8), b: f(0), a }
}
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let f = |s: u32| (((a >> s) & 0xFF) as f32 * (1.0 - t) + ((b >> s) & 0xFF) as f32 * t) as u32;
    f(16) << 16 | f(8) << 8 | f(0)
}
fn v(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn stops(rt: &ID2D1RenderTarget, list: &[(f32, u32, f32)]) -> Result<ID2D1GradientStopCollection> {
    let s: Vec<_> = list.iter().map(|&(p, c, a)| D2D1_GRADIENT_STOP { position: p, color: color(c, a) }).collect();
    unsafe { rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) }
}
fn linear(rt: &ID2D1RenderTarget, a: (f32, f32), b: (f32, f32), list: &[(f32, u32, f32)]) -> Result<ID2D1LinearGradientBrush> {
    let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v(a.0, a.1), endPoint: v(b.0, b.1) };
    unsafe { rt.CreateLinearGradientBrush(&p, None, &stops(rt, list)?) }
}

// ---------- backdrop ----------

/// The wallpaper, once sharp and once as it looks through frosted glass.
pub struct Backdrop {
    key: (u32, u32, u32, bool),
    sharp: ID2D1Bitmap,
    pub soft: ID2D1Bitmap,
}
impl Backdrop {
    pub fn get(slot: &mut Option<Backdrop>, rt: &ID2D1RenderTarget, w: f32, h: f32, theme: &Theme) -> Result<()> {
        let mut dpi = (0.0, 0.0);
        unsafe { rt.GetDpi(&mut dpi.0, &mut dpi.1) };
        let key = (w as u32, h as u32, dpi.0 as u32, theme.dark);
        if slot.as_ref().map_or(true, |b| b.key != key) {
            let sharp = offscreen(rt, w, h, None)?;
            paint_backdrop(&sharp, w, h, theme, false)?;
            let soft = offscreen(rt, w, h, Some(4.0))?;
            paint_backdrop(&soft, w, h, theme, true)?;
            *slot = Some(unsafe { Backdrop { key, sharp: sharp.GetBitmap()?, soft: soft.GetBitmap()? } });
        }
        Ok(())
    }
    pub fn draw(&self, rt: &ID2D1RenderTarget, w: f32, h: f32) {
        unsafe { rt.DrawBitmap(&self.sharp, Some(&Rect::new(0.0, 0.0, w, h).d2d()), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
    }
}

/// A same-size drawing surface, optionally with fewer pixels, which is what makes later upscaling blur it.
pub fn offscreen(rt: &ID2D1RenderTarget, w: f32, h: f32, shrink: Option<f32>) -> Result<ID2D1BitmapRenderTarget> {
    let size = D2D_SIZE_F { width: w, height: h };
    let px = shrink.map(|s| D2D_SIZE_U { width: (w / s).ceil().max(1.0) as u32, height: (h / s).ceil().max(1.0) as u32 });
    unsafe { rt.CreateCompatibleRenderTarget(Some(&size), px.as_ref().map(|p| p as *const _), None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE) }
}

fn paint_backdrop(rt: &ID2D1RenderTarget, w: f32, h: f32, t: &Theme, soft: bool) -> Result<()> {
    let full = Rect::new(0.0, 0.0, w, h).d2d();
    let radial = |cx: f32, cy: f32, r: f32, light: f32, list: &[(f32, u32, f32)]| -> Result<()> {
        let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: v(cx, cy), gradientOriginOffset: v(-r * light, -r * light), radiusX: r, radiusY: r };
        unsafe {
            let b = rt.CreateRadialGradientBrush(&p, None, &stops(rt, list)?)?;
            rt.FillEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, &b);
        }
        Ok(())
    };
    unsafe {
        rt.BeginDraw();
        let base = if t.dark { [(0.0, 0x0A1226, 1.0), (0.55, 0x0C1A30, 1.0), (1.0, 0x0A2230, 1.0)] } else { [(0.0, 0xDCE9FF, 1.0), (0.55, 0xEAF3FB, 1.0), (1.0, 0xFBEFE8, 1.0)] };
        rt.FillRectangle(&full, &linear(rt, (0.0, 0.0), (w, h), &base)?);
    }
    let k = w.max(h);
    let glow = if t.dark { 0.55 } else { 0.75 };
    let washes: [(f32, f32, f32, u32); 4] = if t.dark {
        [(0.08, 0.02, 0.55, 0x1D56C9), (0.95, 0.25, 0.42, 0x0B7F86), (0.20, 1.02, 0.48, 0x0D6D7C), (0.85, 1.0, 0.36, 0x9A4326)]
    } else {
        [(0.08, 0.02, 0.55, 0x8DBBFF), (0.95, 0.25, 0.42, 0x8FE6E0), (0.20, 1.02, 0.48, 0x9BE3EE), (0.85, 1.0, 0.36, 0xFFC3A3)]
    };
    for (x, y, r, c) in washes {
        radial(x * w, y * h, r * k, 0.0, &[(0.0, c, glow), (1.0, c, 0.0)])?;
    }
    // Clear-edged drops: crisp in the gaps, blurred wherever a glass panel covers them.
    let drops: [(f32, f32, f32, u32); 5] = [(0.02, 0.30, 0.105, 0x2F7BFF), (0.50, 0.035, 0.060, 0x22BFC4), (0.755, 0.62, 0.085, 0xFF8A5C), (0.30, 0.93, 0.120, 0x20B8C9), (0.97, 0.93, 0.095, 0x3C86FF)];
    for (x, y, r, c) in drops {
        let c = if t.dark { mix(c, 0x0A1226, 0.35) } else { mix(c, 0xFFFFFF, 0.18) };
        let (hi, r) = (mix(c, 0xFFFFFF, if t.dark { 0.30 } else { 0.62 }), r * k);
        if soft {
            radial(x * w, y * h, r * 1.35, 0.20, &[(0.0, hi, 0.95), (0.45, c, 0.80), (1.0, c, 0.0)])?;
        } else {
            radial(x * w, y * h, r, 0.32, &[(0.0, hi, 1.0), (0.62, c, 0.95), (0.93, mix(c, 0xFFFFFF, 0.25), 0.95), (0.992, mix(c, 0xFFFFFF, 0.55), 0.95), (1.0, c, 0.0)])?;
        }
    }
    unsafe { rt.EndDraw(None, None) }
}

// ---------- pen ----------

/// Objects worth keeping between frames.
#[derive(Default)]
pub struct Cache {
    formats: HashMap<(u32, u32), IDWriteTextFormat>,
    layouts: HashMap<(String, u32, u32, u32, u8), (IDWriteTextLayout, f32, f32)>,
    round: Option<ID2D1StrokeStyle>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Primary,
    Glass,
}

pub struct Pen<'a, A: Clone> {
    pub rt: ID2D1RenderTarget,
    pub factory: &'a ID2D1Factory,
    pub dw: &'a IDWriteFactory,
    pub cache: &'a RefCell<Cache>,
    pub theme: Theme,
    /// What glass shows behind itself.
    pub behind: Option<ID2D1Bitmap>,
    pub hits: Vec<(Rect, A)>,
    pub mouse: (f32, f32),
    pub focus: Option<usize>,
    /// Measure only: same layout code, nothing drawn.
    pub dry: bool,
    /// Visible part of the scrolling area.
    pub view: (f32, f32),
}

impl<A: Clone> Pen<'_, A> {
    fn brush(&self, c: u32, a: f32) -> ID2D1SolidColorBrush {
        unsafe { self.rt.CreateSolidColorBrush(&color(c, a), None).unwrap() }
    }
    pub fn fill(&self, r: Rect, radius: f32, c: u32, a: f32) {
        if !self.dry {
            unsafe { self.rt.FillRoundedRectangle(&r.round(radius), &self.brush(c, a)) };
        }
    }
    pub fn outline(&self, r: Rect, radius: f32, c: u32, a: f32, width: f32) {
        if !self.dry {
            unsafe { self.rt.DrawRoundedRectangle(&r.grow(-width / 2.0).round(radius), &self.brush(c, a), width, None) };
        }
    }
    fn round_caps(&self) -> ID2D1StrokeStyle {
        let mut c = self.cache.borrow_mut();
        c.round
            .get_or_insert_with(|| unsafe {
                let p = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, miterLimit: 1.0, ..Default::default() };
                self.factory.CreateStrokeStyle(&p, None).unwrap()
            })
            .clone()
    }
    pub fn line(&self, a: (f32, f32), b: (f32, f32), c: u32, alpha: f32, width: f32) {
        if !self.dry {
            unsafe { self.rt.DrawLine(v(a.0, a.1), v(b.0, b.1), &self.brush(c, alpha), width, &self.round_caps()) };
        }
    }
    pub fn hairline(&self, x: f32, y: f32, w: f32) {
        self.fill(Rect::new(x, y, w, 1.0), 0.0, self.theme.ink, self.theme.hair);
    }

    /// Frosted panel: shadow, blurred background, edges that bend it, tint, and a lit rim.
    pub fn glass(&self, r: Rect, radius: f32, strength: f32) {
        if self.dry || r.y > self.view.1 + 40.0 || r.y + r.h < self.view.0 - 40.0 {
            return;
        }
        let t = &self.theme;
        for i in (1..=6).rev() {
            let d = i as f32 * 2.6;
            self.fill(Rect { y: r.y + 7.0, ..r }.grow(d), radius + d, 0x0A1A3A, t.shadow * strength);
        }
        unsafe {
            if let Some(bmp) = &self.behind {
                let p = D2D1_BITMAP_BRUSH_PROPERTIES { extendModeX: D2D1_EXTEND_MODE_CLAMP, extendModeY: D2D1_EXTEND_MODE_CLAMP, interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR };
                if let Ok(b) = self.rt.CreateBitmapBrush(bmp, Some(&p), None) {
                    self.rt.FillRoundedRectangle(&r.round(radius), &b);
                    // Near the edge a thick pane shows what lies further away: sample it from outside the panel.
                    for (w, k, a) in [(16.0, 1.05, 0.55), (9.0, 1.12, 0.7), (4.0, 1.22, 0.8)] {
                        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                        b.SetTransform(&Matrix3x2 { M11: 1.0 / k, M12: 0.0, M21: 0.0, M22: 1.0 / k, M31: cx - cx / k, M32: cy - cy / k });
                        b.SetOpacity(a);
                        self.rt.DrawRoundedRectangle(&r.grow(-w / 2.0).round(radius - w / 2.0), &b, w, None);
                    }
                }
            }
            let (c, a, z) = t.glass;
            if let Ok(b) = linear(&self.rt, (r.x, r.y), (r.x, r.y + r.h), &[(0.0, c, a), (1.0, c, z)]) {
                self.rt.FillRoundedRectangle(&r.round(radius), &b);
            }
            let sheen = r.h.min(90.0);
            if let Ok(b) = linear(&self.rt, (r.x, r.y), (r.x, r.y + sheen), &[(0.0, 0xFFFFFF, if t.dark { 0.10 } else { 0.35 }), (1.0, 0xFFFFFF, 0.0)]) {
                self.rt.FillRoundedRectangle(&r.round(radius), &b);
            }
            self.rim(r, radius, 1.0);
        }
    }
    /// Light catching the edge, strongest at the top right.
    pub fn rim(&self, r: Rect, radius: f32, k: f32) {
        if self.dry {
            return;
        }
        let (a, m, z) = self.theme.rim;
        let span = r.h.min(r.w);
        let list = [(0.0, 0xFFFFFF, a * k), (0.35, 0xFFFFFF, m * k), (0.7, 0xFFFFFF, m * k), (1.0, 0xFFFFFF, z * k)];
        if let Ok(b) = linear(&self.rt, (r.x + r.w, r.y), (r.x + r.w - span * 0.7, r.y + r.h), &list) {
            unsafe { self.rt.DrawRoundedRectangle(&r.grow(-0.7).round(radius), &b, 1.4, None) };
        }
        if !self.theme.dark {
            self.outline(r.grow(0.6), radius, 0x1D3A6B, 0.07, 1.0);
        }
    }
    /// Quiet area inside a panel.
    pub fn inset(&self, r: Rect, radius: f32) {
        let (c, a) = if self.theme.dark { (0xFFFFFF, 0.05) } else { (0xFFFFFF, 0.42) };
        self.fill(r, radius, c, a);
        self.outline(r, radius, self.theme.ink, 0.06, 1.0);
    }

    fn layout(&self, s: &str, w: f32, size: f32, weight: u32, align: Align, single: bool) -> (IDWriteTextLayout, f32, f32) {
        let mut cache = self.cache.borrow_mut();
        let key = (s.to_string(), (w * 4.0) as u32, (size * 10.0) as u32, weight, align as u8 + if single { 8 } else { 0 });
        if let Some(l) = cache.layouts.get(&key) {
            return l.clone();
        }
        if cache.layouts.len() > 3000 {
            cache.layouts.clear();
        }
        let f = cache
            .formats
            .entry((key.2, weight))
            .or_insert_with(|| unsafe {
                let f = self.dw.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("ar")).unwrap();
                let _ = f.SetReadingDirection(DWRITE_READING_DIRECTION_RIGHT_TO_LEFT);
                f
            })
            .clone();
        let text: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        let l = unsafe {
            let t = self.dw.CreateTextLayout(&text, &f, w.max(1.0), 10_000.0).unwrap();
            let _ = t.SetTextAlignment(match align {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            });
            if single {
                let _ = t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                if let Ok(sign) = self.dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = t.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign);
                }
            }
            let _ = t.GetMetrics(&mut m);
            (t, m.widthIncludingTrailingWhitespace, m.height)
        };
        cache.layouts.insert(key, l.clone());
        l
    }
    #[allow(clippy::too_many_arguments)]
    fn put(&self, s: &str, x: f32, y: f32, w: f32, size: f32, weight: u32, c: u32, align: Align, single: bool) -> f32 {
        let (t, _, h) = self.layout(s, w, size, weight, align, single);
        if !self.dry && y + h > self.view.0 && y < self.view.1 {
            unsafe { self.rt.DrawTextLayout(v(x, y), &t, &self.brush(c, 1.0), D2D1_DRAW_TEXT_OPTIONS_NONE) };
        }
        h
    }
    /// Draws wrapped text and returns its height.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, s: &str, x: f32, y: f32, w: f32, size: f32, weight: u32, c: u32, align: Align) -> f32 {
        self.put(s, x, y, w, size, weight, c, align, false)
    }
    /// One line, cut with an ellipsis when it doesn't fit.
    #[allow(clippy::too_many_arguments)]
    pub fn label(&self, s: &str, x: f32, y: f32, w: f32, size: f32, weight: u32, c: u32, align: Align) -> f32 {
        self.put(s, x, y, w, size, weight, c, align, true)
    }
    pub fn width(&self, s: &str, size: f32, weight: u32) -> f32 {
        self.layout(s, 4000.0, size, weight, Align::Start, false).1.ceil()
    }

    pub fn disc(&self, cx: f32, cy: f32, r: f32, c: u32, a: f32) {
        self.fill(Rect::new(cx - r, cy - r, r * 2.0, r * 2.0), r, c, a);
    }
    /// Shape as well as colour, so the status never depends on colour alone.
    pub fn mark(&self, cx: f32, cy: f32, r: f32, s: Status) {
        if self.dry {
            return;
        }
        let c = self.theme.tone(s);
        let box_ = Rect::new(cx - r, cy - r, r * 2.0, r * 2.0);
        if let Ok(b) = linear(&self.rt, (cx, cy - r), (cx, cy + r), &[(0.0, mix(c, 0xFFFFFF, 0.22), 1.0), (1.0, c, 1.0)]) {
            unsafe { self.rt.FillRoundedRectangle(&box_.round(r), &b) };
        }
        if r > 12.0 {
            self.rim(box_, r, 0.8);
        }
        let ink = if self.theme.dark { 0x0A1226 } else { 0xFFFFFF };
        let k = r / 9.0;
        let ln = |a: (f32, f32), b: (f32, f32)| self.line((cx + a.0 * k, cy + a.1 * k), (cx + b.0 * k, cy + b.1 * k), ink, 1.0, 1.7 * k);
        match s {
            Status::Good => {
                ln((-3.8, 0.3), (-1.2, 3.0));
                ln((-1.2, 3.0), (4.0, -2.8));
            }
            Status::Warn => {
                ln((0.0, -4.2), (0.0, 0.8));
                ln((0.0, 3.9), (0.0, 4.0));
            }
            Status::Bad => {
                ln((-2.9, -2.9), (2.9, 2.9));
                ln((-2.9, 2.9), (2.9, -2.9));
            }
            Status::Unknown => ln((-3.4, 0.0), (3.4, 0.0)),
        }
    }
    /// Circular gauge that fills clockwise from the top.
    pub fn ring(&self, cx: f32, cy: f32, r: f32, width: f32, pct: f32, c: u32) {
        if self.dry {
            return;
        }
        unsafe {
            self.rt.DrawEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, &self.brush(self.theme.ink, self.theme.hair), width, None);
            let k = (pct / 100.0).clamp(0.0, 1.0);
            if k <= 0.004 {
                return;
            }
            if k >= 0.999 {
                self.rt.DrawEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, &self.brush(c, 1.0), width, None);
                return;
            }
            let a = k * std::f32::consts::TAU;
            let draw = || -> Result<()> {
                let g = self.factory.CreatePathGeometry()?;
                let s = g.Open()?;
                s.BeginFigure(v(cx, cy - r), D2D1_FIGURE_BEGIN_HOLLOW);
                s.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(cx + r * a.sin(), cy - r * a.cos()),
                    size: D2D_SIZE_F { width: r, height: r },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: if k > 0.5 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                });
                s.EndFigure(D2D1_FIGURE_END_OPEN);
                s.Close()?;
                self.rt.DrawGeometry(&g, &self.brush(c, 1.0), width, &self.round_caps());
                Ok(())
            };
            let _ = draw();
        }
    }

    pub fn hit(&mut self, r: Rect, radius: f32, a: A) -> bool {
        if self.dry {
            return false;
        }
        let top = r.y.max(self.view.0);
        let seen = Rect { y: top, h: (r.y + r.h).min(self.view.1) - top, ..r };
        if seen.h <= 0.0 {
            return false;
        }
        self.hits.push((seen, a));
        if self.focus == Some(self.hits.len() - 1) {
            self.outline(r.grow(4.0), radius + 4.0, self.theme.accent, 1.0, 2.5);
        }
        seen.has(self.mouse)
    }
    pub fn button_width(&self, label: &str, sub: &str) -> f32 {
        self.width(label, 14.0, 600).max(self.width(sub, 12.0, 400)) + 40.0
    }
    /// Capsule button whose right edge is `right`; returns its width.
    pub fn button(&mut self, right: f32, y: f32, label: &str, sub: &str, look: Look, action: Option<A>) -> f32 {
        let w = self.button_width(label, sub);
        self.button_sized(Rect::new(right - w, y, w, if sub.is_empty() { 40.0 } else { 54.0 }), label, sub, look, action);
        w
    }
    pub fn button_sized(&mut self, r: Rect, label: &str, sub: &str, look: Look, action: Option<A>) {
        let on = action.is_some();
        let hover = action.map_or(false, |a| self.hit(r, r.h / 2.0, a));
        let (accent, dark) = (self.theme.accent, self.theme.dark);
        let (fg, fg2) = match (on, look) {
            (false, _) => (mix(self.theme.mute, if dark { 0x131C30 } else { 0xFFFFFF }, 0.35), mix(self.theme.mute, if dark { 0x131C30 } else { 0xFFFFFF }, 0.35)),
            (_, Look::Primary) => (0xFFFFFF, 0xE4EEFF),
            _ => (accent, self.theme.mute),
        };
        if !self.dry {
            if on && look == Look::Primary {
                for i in (1..=5).rev() {
                    let d = i as f32 * 2.0;
                    self.fill(Rect { y: r.y + 5.0, ..r }.grow(d), 99.0, 0x0A5FE0, 0.05);
                }
                let (a, b) = if hover { (0x1C6BEA, 0x0750C4) } else { (0x2F7CF6, 0x0A5FE0) };
                if let Ok(g) = linear(&self.rt, (r.x, r.y), (r.x, r.y + r.h), &[(0.0, a, 1.0), (1.0, b, 1.0)]) {
                    unsafe { self.rt.FillRoundedRectangle(&r.round(99.0), &g) };
                }
                self.rim(r, 99.0, 0.6);
            } else {
                let a = match (on, hover, dark) {
                    (false, ..) => 0.0,
                    (_, true, false) => 0.95,
                    (_, false, false) => 0.55,
                    (_, true, true) => 0.20,
                    (_, false, true) => 0.10,
                };
                self.fill(r, 99.0, 0xFFFFFF, a);
                if on {
                    self.rim(r, 99.0, 0.9);
                }
                self.outline(r, 99.0, if on { accent } else { self.theme.ink }, if on { 0.28 } else { 0.10 }, 1.0);
            }
        }
        let th = self.layout(label, r.w, 14.0, 600, Align::Center, false).2;
        if sub.is_empty() {
            self.text(label, r.x, r.y + (r.h - th) / 2.0 - 0.5, r.w, 14.0, 600, fg, Align::Center);
        } else {
            self.text(label, r.x, r.y + 8.0, r.w, 14.0, 600, fg, Align::Center);
            self.text(sub, r.x, r.y + 28.5, r.w, 12.0, 400, fg2, Align::Center);
        }
    }
    /// Status chip; returns its width.
    pub fn chip(&self, left: f32, y: f32, s: Status, text: &str) -> f32 {
        let c = self.theme.tone(s);
        let w = self.width(text, 12.5, 600) + 44.0;
        self.fill(Rect::new(left, y, w, 28.0), 14.0, c, if self.theme.dark { 0.17 } else { 0.13 });
        self.mark(left + w - 15.0, y + 14.0, 8.0, s);
        self.text(text, left + 12.0, y + 5.5, w - 40.0, 12.5, 600, c, Align::Start);
        w
    }

    /// Line icon in a 20-unit box, drawn from strokes so it needs no icon font.
    pub fn icon(&self, cat: Option<Cat>, cx: f32, cy: f32, c: u32) {
        if self.dry {
            return;
        }
        let (x, y) = (cx - 10.0, cy - 10.0);
        let b = |l: f32, t: f32, w: f32, h: f32, r: f32| self.outline(Rect::new(x + l, y + t, w, h), r, c, 1.0, 1.6);
        let ln = |p: &[(f32, f32)]| p.windows(2).for_each(|s| self.line((x + s[0].0, y + s[0].1), (x + s[1].0, y + s[1].1), c, 1.0, 1.6));
        match cat {
            None => {
                for (l, t) in [(1.5, 1.5), (11.0, 1.5), (1.5, 11.0), (11.0, 11.0)] {
                    b(l, t, 7.5, 7.5, 2.4);
                }
            }
            Some(Cat::Disk) => {
                b(3.0, 1.0, 14.0, 18.0, 3.5);
                b(6.0, 3.8, 8.0, 8.0, 4.0);
                ln(&[(6.8, 15.6), (9.0, 15.6)]);
            }
            Some(Cat::Ram) => {
                b(0.8, 4.5, 18.4, 9.0, 2.0);
                for i in 0..3 {
                    ln(&[(5.0 + i as f32 * 5.0, 7.5), (5.0 + i as f32 * 5.0, 10.5)]);
                }
                for i in 0..4 {
                    ln(&[(4.0 + i as f32 * 4.0, 16.0), (4.0 + i as f32 * 4.0, 16.8)]);
                }
            }
            Some(Cat::Cpu) => {
                b(3.8, 3.8, 12.4, 12.4, 2.8);
                b(7.4, 7.4, 5.2, 5.2, 1.4);
                for i in [7.4, 12.6] {
                    ln(&[(i, 1.0), (i, 2.4)]);
                    ln(&[(i, 17.6), (i, 19.0)]);
                    ln(&[(1.0, i), (2.4, i)]);
                    ln(&[(17.6, i), (19.0, i)]);
                }
            }
            Some(Cat::Gpu) => {
                b(2.6, 4.0, 16.6, 10.6, 2.6);
                b(7.4, 5.8, 7.0, 7.0, 3.5);
                ln(&[(1.0, 2.4), (1.0, 17.6)]);
                ln(&[(6.0, 17.2), (12.0, 17.2)]);
            }
            Some(Cat::Psu) => ln(&[(11.5, 1.5), (4.5, 11.2), (9.6, 11.2), (8.5, 18.5), (15.5, 8.6), (10.4, 8.6), (11.5, 1.5)]),
            Some(Cat::Flash) => {
                b(4.4, 7.0, 11.2, 12.0, 2.8);
                ln(&[(6.6, 6.6), (6.6, 1.6), (13.4, 1.6), (13.4, 6.6)]);
                ln(&[(8.9, 4.0), (8.9, 4.1)]);
                ln(&[(11.1, 4.0), (11.1, 4.1)]);
            }
            Some(Cat::Battery) => {
                b(1.0, 5.2, 15.6, 9.6, 2.8);
                ln(&[(18.8, 8.4), (18.8, 11.6)]);
                ln(&[(4.6, 8.6), (4.6, 11.4)]);
                ln(&[(7.8, 8.6), (7.8, 11.4)]);
            }
            Some(Cat::System) => ln(&[(1.0, 10.5), (5.0, 10.5), (7.6, 4.0), (11.4, 16.6), (13.8, 10.5), (19.0, 10.5)]),
        }
    }
    pub fn icon_tile(&self, cat: Option<Cat>, right: f32, y: f32) {
        let r = Rect::new(right - 40.0, y, 40.0, 40.0);
        self.fill(r, 13.0, self.theme.accent, if self.theme.dark { 0.18 } else { 0.12 });
        self.icon(cat, r.x + 20.0, r.y + 20.0, self.theme.accent);
    }

    /// Name/value pairs in two columns; long values take a full row. Returns the new y.
    pub fn metrics(&self, list: &[Metric], x: f32, mut y: f32, w: f32) -> f32 {
        let gap = 36.0;
        let two = w > 560.0;
        let cell = if two { (w - gap) / 2.0 } else { w };
        let (mut col, mut row_h) = (0, 0.0f32);
        for (n, m) in list.iter().enumerate() {
            let name_w = self.width(&m.name, 13.5, 400);
            let wide = two && name_w + self.width(&m.value, 13.5, 600) + 16.0 > cell;
            if wide && col == 1 {
                y += row_h;
                col = 0;
            }
            let cw = if wide { w } else { cell };
            let cx = if wide || !two { x } else if col == 0 { x + w - cell } else { x };
            if col == 0 {
                row_h = 0.0;
            }
            let c = if m.st > Status::Good { self.theme.tone(m.st) } else { self.theme.ink };
            let h1 = self.text(&m.name, cx + cw - name_w - 2.0, y + 8.0, name_w + 2.0, 13.5, 400, self.theme.mute, Align::Start);
            let h2 = self.text(&m.value, cx, y + 8.0, cw - name_w - 16.0, 13.5, 600, c, Align::End);
            let h = h1.max(h2) + 16.0;
            // No rule under the last row.
            if n + if two { 2 } else { 1 } < list.len() || (two && n + 2 == list.len() && col == 1) {
                self.hairline(cx, y + h - 1.0, cw);
            }
            row_h = row_h.max(h);
            if wide || !two || col == 1 {
                y += row_h;
                col = 0;
            } else {
                col = 1;
            }
        }
        if col == 1 {
            y += row_h;
        }
        y
    }
}
