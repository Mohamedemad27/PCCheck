//! Graphics card: identity, sensors, video-memory test and a verified full-load test.
use crate::model::*;
use crate::win;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{Interface, PCSTR};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::Fxc::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;

pub const VRAM: &str = "اختبار ذاكرة كارت الشاشة";
pub const STRESS: &str = "اختبار تحميل كارت الشاشة";
const NVIDIA: u32 = 0x10DE;

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub index: usize,
    pub name: String,
    pub vendor: u32,
    pub device: u32,
    pub vram: u64,
    pub luid: LUID,
    pub driver: String,
}

fn adapters() -> Vec<IDXGIAdapter1> {
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return vec![] };
        (0..).map_while(|i| f.EnumAdapters1(i).ok()).collect()
    }
}

pub fn enumerate() -> Vec<Gpu> {
    let mut out: Vec<Gpu> = vec![];
    for (index, a) in adapters().iter().enumerate() {
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        if d.VendorId == 0x1414 || d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
            continue; // Microsoft's software renderer, always present
        }
        if out.iter().any(|g| g.luid == d.AdapterLuid) {
            continue;
        }
        let driver = unsafe { a.CheckInterfaceSupport(&IDXGIDevice::IID) }.map(|v| format!("{}.{}.{}.{}", v >> 48 & 0xFFFF, v >> 32 & 0xFFFF, v >> 16 & 0xFFFF, v & 0xFFFF)).unwrap_or_default();
        out.push(Gpu { index, name: win::wide(&d.Description), vendor: d.VendorId, device: d.DeviceId, vram: d.DedicatedVideoMemory as u64, luid: d.AdapterLuid, driver });
    }
    out
}

/// Drivers hide a slice of the memory; show the size printed on the box.
fn vram_label(b: u64) -> String {
    let gb = b as f64 / (1u64 << 30) as f64;
    if gb > 1.8 && gb.ceil() - gb < 0.25 { l(format!("{} GB", gb.ceil())) } else { bytes(b as f64) }
}

pub fn components(gpus: &[Gpu], display_problems: &[crate::events::Problem]) -> Vec<Component> {
    let mut out = vec![];
    for g in gpus {
        let mut c = Component::new(Cat::Gpu, &g.name);
        c.subtitle = format!("ذاكرة {}", vram_label(g.vram));
        c.add("إصدار التعريف", l(&g.driver));
        let s = Sensors::new(g).sample();
        if let Some(t) = s.temp {
            c.add_st("الحرارة دلوقتي", temp(t), if t > 85.0 { Status::Warn } else { Status::Good });
        }
        if let Some(w) = s.power {
            let lim = s.power_limit.map_or(String::new(), |m| format!(" من {}", l(format!("{} W", num(m, 0)))));
            c.add("استهلاك الكهرباء", format!("{}{lim}", l(format!("{} W", num(w, 0)))));
        }
        if let Some(n) = s.retired_pages.filter(|n| *n > 0) {
            c.find(Status::Bad, format!("الكارت عزل {} صفحة تالفة من ذاكرته.", l(n.to_string())));
        }
        c.tests.push(TestDef::new(TestId::GpuVram(g.index, 45), VRAM, "حوالي 45 ثانية", true, false));
        c.tests.push(TestDef::new(TestId::GpuStress(g.index, 60), STRESS, "دقيقة", true, false));
        c.tests.push(TestDef::new(TestId::GpuVram(g.index, 300), "اختبار ذاكرة عميق", "5 دقايق", false, true));
        c.tests.push(TestDef::new(TestId::GpuStress(g.index, 600), "اختبار تحميل طويل", "10 دقايق", false, true));
        out.push(c);
    }
    for p in display_problems {
        let mut c = Component::new(Cat::Gpu, &p.name);
        c.subtitle = "مش شغال".into();
        if p.code == 43 {
            c.find(Status::Bad, "ويندوز وقف الكارت بسبب عطل (كود 43). ممكن يكون الكارت تالف أو التعريف بايظ.");
        } else {
            c.find(Status::Warn, format!("الكارت مش شغال صح (كود {}). سطّب التعريف الأول.", l(p.code.to_string())));
        }
        out.push(c);
    }
    if out.is_empty() {
        let mut c = Component::new(Cat::Gpu, "كارت الشاشة");
        c.find(Status::Warn, "مفيش تعريف كارت شاشة متسطب. سطّب التعريف وافتح البرنامج تاني عشان أقدر أختبره.");
        out.push(c);
    }
    out
}

// ---------- sensors ----------

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub fan: Option<f64>,
    pub clock: Option<f64>,
    /// (now, maximum) lanes.
    pub pcie_width: Option<(u32, u32)>,
    pub retired_pages: Option<u32>,
    /// The card slowed itself because the power supply told it to.
    pub power_brake: bool,
    pub thermal_slowdown: bool,
}

type NvHandle = *mut c_void;
pub struct Sensors {
    nv: Option<NvHandle>,
    kmt: Option<u32>,
}

macro_rules! dynamic {
    ($dll:expr, $name:expr, fn($($t:ty),*)) => {
        win::dyn_fn($dll, $name).map(|f| std::mem::transmute::<_, unsafe extern "system" fn($($t),*) -> i32>(f))
    };
}

fn nvml() -> &'static str {
    static PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let old = r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll";
        let p = if win::dyn_fn("nvml.dll", "nvmlInit_v2").is_some() { "nvml.dll" } else { old };
        unsafe {
            if let Some(init) = win::dyn_fn(p, "nvmlInit_v2") {
                init();
            }
        }
        p.to_string()
    })
}

impl Sensors {
    pub fn new(g: &Gpu) -> Sensors {
        let nv = if g.vendor == NVIDIA { unsafe { Self::find_nv(g) } } else { None };
        Sensors { nv, kmt: unsafe { Self::open_kmt(g.luid) } }
    }
    unsafe fn find_nv(g: &Gpu) -> Option<NvHandle> {
        let count = dynamic!(nvml(), "nvmlDeviceGetCount_v2", fn(*mut u32))?;
        let by_index = dynamic!(nvml(), "nvmlDeviceGetHandleByIndex_v2", fn(u32, *mut NvHandle))?;
        let pci = dynamic!(nvml(), "nvmlDeviceGetPciInfo_v3", fn(NvHandle, *mut u8))?;
        let mut n = 0;
        if count(&mut n) != 0 {
            return None;
        }
        (0..n).find_map(|i| {
            let mut h = std::ptr::null_mut();
            let mut info = [0u8; 256];
            (by_index(i, &mut h) == 0 && pci(h, info.as_mut_ptr()) == 0 && win::u32_at(&info, 28) == g.device << 16 | g.vendor).then_some(h)
        })
    }
    unsafe fn open_kmt(luid: LUID) -> Option<u32> {
        #[repr(C)]
        struct Open(LUID, u32);
        let open = dynamic!("gdi32.dll", "D3DKMTOpenAdapterFromLuid", fn(*mut Open))?;
        let mut o = Open(luid, 0);
        (open(&mut o) == 0).then_some(o.1)
    }
    pub fn sample(&self) -> Sample {
        let mut s = Sample::default();
        unsafe {
            if let Some(h) = self.nv {
                let get = |name: &str| -> Option<u32> {
                    let mut v = 0;
                    dynamic!(nvml(), name, fn(NvHandle, *mut u32)).filter(|f| f(h, &mut v) == 0).map(|_| v)
                };
                let get2 = |name: &str, kind: u32| -> Option<u32> {
                    let mut v = 0;
                    dynamic!(nvml(), name, fn(NvHandle, u32, *mut u32)).filter(|f| f(h, kind, &mut v) == 0).map(|_| v)
                };
                s.temp = get2("nvmlDeviceGetTemperature", 0).map(f64::from);
                s.power = get("nvmlDeviceGetPowerUsage").map(|v| v as f64 / 1000.0);
                s.power_limit = get("nvmlDeviceGetEnforcedPowerLimit").map(|v| v as f64 / 1000.0);
                s.fan = get("nvmlDeviceGetFanSpeed").map(f64::from);
                s.clock = get2("nvmlDeviceGetClockInfo", 0).map(f64::from);
                s.pcie_width = get("nvmlDeviceGetCurrPcieLinkWidth").zip(get("nvmlDeviceGetMaxPcieLinkWidth"));
                let mut reasons = 0u64;
                if let Some(f) = dynamic!(nvml(), "nvmlDeviceGetCurrentClocksThrottleReasons", fn(NvHandle, *mut u64)) {
                    f(h, &mut reasons);
                }
                s.power_brake = reasons & 0x80 != 0;
                s.thermal_slowdown = reasons & 0x60 != 0;
                if let Some(f) = dynamic!(nvml(), "nvmlDeviceGetRetiredPages", fn(NvHandle, u32, *mut u32, *mut u64)) {
                    let mut n = 0u32;
                    if f(h, 1, &mut n, std::ptr::null_mut()) == 0 || n > 0 {
                        s.retired_pages = Some(n);
                    }
                }
            }
            if s.temp.is_none() {
                self.sample_kmt(&mut s);
            }
        }
        s
    }
    /// The vendor-neutral numbers Task Manager shows (Windows 10 1909 and later).
    unsafe fn sample_kmt(&self, s: &mut Sample) {
        #[repr(C)]
        #[derive(Default)]
        struct PerfData {
            adapter: u32,
            freqs: [u64; 5],
            fan_rpm: u32,
            power: u32,
            temperature: u32,
            state: u8,
        }
        #[repr(C)]
        struct Query(u32, u32, *mut c_void, u32);
        let (Some(h), Some(q)) = (self.kmt, dynamic!("gdi32.dll", "D3DKMTQueryAdapterInfo", fn(*mut Query))) else { return };
        let mut p = PerfData::default();
        let mut a = Query(h, 62, &mut p as *mut _ as *mut c_void, std::mem::size_of::<PerfData>() as u32);
        if q(&mut a) == 0 && (10..1300).contains(&p.temperature) {
            s.temp = Some(p.temperature as f64 / 10.0);
        }
    }
}
#[cfg(feature = "dev")]
impl Sensors {
    /// Temperature through the vendor-neutral route only, as on AMD and Intel cards.
    pub fn neutral_temp(g: &Gpu) -> Option<f64> {
        let mut s = Sample::default();
        unsafe {
            let k = Sensors { nv: None, kmt: Self::open_kmt(g.luid) };
            k.sample_kmt(&mut s);
        }
        s.temp
    }
}
impl Drop for Sensors {
    fn drop(&mut self) {
        unsafe {
            if let (Some(mut h), Some(f)) = (self.kmt, dynamic!("gdi32.dll", "D3DKMTCloseAdapter", fn(*mut u32))) {
                f(&mut h);
            }
        }
    }
}

// ---------- Direct3D plumbing ----------

struct Engine {
    adapter: IDXGIAdapter1,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    constants: ID3D11Buffer,
    errors: (ID3D11Buffer, ID3D11UnorderedAccessView),
    staging: ID3D11Buffer,
    fence: ID3D11Query,
}
type Buf = (ID3D11Buffer, ID3D11UnorderedAccessView);

fn hr(e: windows::core::Error) -> String {
    match e.code().0 as u32 {
        0x887A_0005 | 0x887A_0006 | 0x887A_0007 | 0x887A_0020 => "كارت الشاشة وقع في نص الاختبار والتعريف اتعمل له إعادة تشغيل.".into(),
        c => format!("كارت الشاشة رفض العملية (كود {}).", l(format!("{c:08X}"))),
    }
}

impl Engine {
    fn new(index: usize) -> Result<Engine, String> {
        unsafe {
            let adapter = adapters().into_iter().nth(index).ok_or("كارت الشاشة مش موجود")?;
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))
                .map_err(|_| "الكارت أو التعريف مش بيدعم DirectX 11، فمش هينفع أختبره.".to_string())?;
            let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
            let constants = raw_buffer(&dev, 16, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER.0 as u32, 0, 0, 0)?;
            let errors = gpu_buffer(&dev, 16)?;
            let staging = raw_buffer(&dev, 16, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32, 0, 0)?;
            let mut fence = None;
            dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut fence)).map_err(hr)?;
            let e = Engine { adapter, dev, ctx, constants, errors, staging, fence: fence.unwrap() };
            e.clear_errors();
            Ok(e)
        }
    }
    fn shader(&self, entry: &str) -> Result<ID3D11ComputeShader, String> {
        let src = include_str!("gpu.hlsl");
        let entry = std::ffi::CString::new(entry).unwrap();
        unsafe {
            let (mut code, mut log) = (None, None);
            D3DCompile(src.as_ptr() as *const c_void, src.len(), None, None, None, PCSTR(entry.as_ptr() as *const u8), windows::core::s!("cs_5_0"), D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &mut code, Some(&mut log)).map_err(|e| {
                let text = log.map(|b: ID3DBlob| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).to_string());
                format!("{} {}", hr(e), text.unwrap_or_default())
            })?;
            let code = code.unwrap();
            let mut cs = None;
            self.dev.CreateComputeShader(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()), None, Some(&mut cs)).map_err(hr)?;
            Ok(cs.unwrap())
        }
    }
    fn clear_errors(&self) {
        unsafe { self.ctx.ClearUnorderedAccessViewUint(&self.errors.1, &[0; 4]) };
    }
    fn dispatch(&self, cs: &ID3D11ComputeShader, consts: [u32; 4], a: &Buf, b: Option<&Buf>, groups: (u32, u32)) {
        unsafe {
            self.ctx.UpdateSubresource(&self.constants, 0, None, consts.as_ptr() as *const c_void, 0, 0);
            let views = [Some(a.1.clone()), b.map(|b| b.1.clone()), Some(self.errors.1.clone())];
            self.ctx.CSSetUnorderedAccessViews(0, 3, Some(views.as_ptr()), None);
            self.ctx.CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.ctx.CSSetShader(cs, None);
            self.ctx.Dispatch(groups.0, groups.1, 1);
        }
    }
    /// Waits for everything submitted so far.
    fn finish(&self) -> Result<(), String> {
        unsafe {
            self.ctx.End(&self.fence);
            self.ctx.Flush();
            let t = Instant::now();
            loop {
                let mut done = windows::core::BOOL(0);
                self.ctx.GetData(&self.fence, Some(&mut done as *mut _ as *mut c_void), 4, 0).map_err(hr)?;
                if done.as_bool() {
                    break;
                }
                self.dev.GetDeviceRemovedReason().map_err(hr)?;
                if t.elapsed().as_secs() > 20 {
                    return Err("كارت الشاشة وقف عن الاستجابة.".into());
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            self.dev.GetDeviceRemovedReason().map_err(hr)
        }
    }
    /// (mismatches, OR of the wrong bits) since the last clear.
    fn read_errors(&self) -> Result<(u32, u32), String> {
        unsafe {
            self.ctx.CopyResource(&self.staging, &self.errors.0);
            self.finish()?;
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).map_err(hr)?;
            let v = std::slice::from_raw_parts(m.pData as *const u32, 2);
            let out = (v[0], v[1]);
            self.ctx.Unmap(&self.staging, 0);
            Ok(out)
        }
    }
    fn shares_system_memory(&self) -> bool {
        let mut o = D3D11_FEATURE_DATA_D3D11_OPTIONS2::default();
        unsafe {
            let _ = self.dev.CheckFeatureSupport(D3D11_FEATURE_D3D11_OPTIONS2, &mut o as *mut _ as *mut c_void, std::mem::size_of_val(&o) as u32);
        }
        o.UnifiedMemoryArchitecture.as_bool()
    }
    /// Video memory we may use without pushing other programs (or ourselves) out to system RAM.
    fn free_vram(&self) -> u64 {
        unsafe {
            let Ok(a) = self.adapter.cast::<IDXGIAdapter3>() else { return 512 << 20 };
            let mut i = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            let _ = a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut i);
            i.Budget.saturating_sub(i.CurrentUsage)
        }
    }
}

fn raw_buffer(dev: &ID3D11Device, size: u32, usage: D3D11_USAGE, bind: u32, cpu: u32, misc: u32, stride: u32) -> Result<ID3D11Buffer, String> {
    let d = D3D11_BUFFER_DESC { ByteWidth: size, Usage: usage, BindFlags: bind, CPUAccessFlags: cpu, MiscFlags: misc, StructureByteStride: stride };
    let mut b = None;
    unsafe { dev.CreateBuffer(&d, None, Some(&mut b)).map_err(hr)? };
    Ok(b.unwrap())
}
fn gpu_buffer(dev: &ID3D11Device, size: u32) -> Result<Buf, String> {
    let b = raw_buffer(dev, size, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS.0 as u32, 0, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32, 4)?;
    let mut v = None;
    unsafe { dev.CreateUnorderedAccessView(&b, None, Some(&mut v)).map_err(hr)? };
    Ok((b, v.unwrap()))
}

// ---------- video memory ----------

pub fn vram_test(g: &Gpu, secs: u64, ctx: &Ctx) -> Result<TestResult, String> {
    const CHUNK: u64 = 128 << 20;
    const GROUPS: u32 = (CHUNK / 4 / 1024) as u32;
    let mut r = TestResult::new(VRAM);
    ctx.report(0.0, "تجهيز الاختبار");
    let e = Engine::new(g.index)?;
    let (fill, check) = (e.shader("fill")?, e.shader("check")?);
    let shared = e.shares_system_memory();
    let wanted = if shared { (win::memory().1 / 4).min(1 << 30) } else { e.free_vram() / 100 * 88 };
    let room = win::commit_room();
    let budget = wanted.min(room);
    let mut bufs: Vec<Buf> = vec![];
    while (bufs.len() as u64 + 1) * CHUNK <= budget {
        match gpu_buffer(&e.dev, CHUNK as u32) {
            Ok(b) => bufs.push(b),
            Err(_) => break,
        }
    }
    if bufs.is_empty() {
        return Err(if room < wanted { "مساحة هارد الويندوز قليلة جدًا على الاختبار ده. فضّي مساحة أو اعمل ريستارت وجرّب تاني." } else { "ذاكرة الكارت الفاضية قليلة. اقفل الألعاب والبرامج وجرّب تاني." }.into());
    }
    let covered = bufs.len() as u64 * CHUNK;

    // Throughput: copy one half of the buffers onto the other.
    let mut speed = 0.0;
    if bufs.len() >= 2 {
        let copies = 24;
        for _ in 0..3 {
            e.finish()?;
            let t = Instant::now();
            for i in 0..copies {
                unsafe { e.ctx.CopyResource(&bufs[i % 2].0, &bufs[1 - i % 2].0) };
            }
            e.finish()?;
            speed = f64::max(speed, copies as f64 * CHUNK as f64 * 2.0 / t.elapsed().as_secs_f64() / 1e9);
        }
    }

    let start = Instant::now();
    let (mut passes, mut bad, mut bits, mut seed) = (0u32, 0u64, 0u32, 1u32);
    'outer: loop {
        for mode in 0..6u32 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            for stage in [&fill, &check] {
                for (i, b) in bufs.iter().enumerate() {
                    e.dispatch(stage, [mode, seed, (i as u64 * CHUNK / 4) as u32, 0], b, None, (GROUPS, 1));
                    if i % 4 == 3 {
                        e.finish()?;
                    }
                    if ctx.cancelled() {
                        break 'outer;
                    }
                }
                if ctx.inject && passes == 0 && mode == 0 {
                    let at = D3D11_BOX { left: 400, top: 0, front: 0, right: 404, bottom: 1, back: 1 };
                    unsafe { e.ctx.UpdateSubresource(&bufs[0].0, 0, Some(&at), &0x20u32 as *const u32 as *const c_void, 0, 0) };
                }
            }
            let (n, b) = e.read_errors()?;
            e.clear_errors();
            bad += n as u64;
            bits |= b;
            let el = start.elapsed().as_secs_f64();
            ctx.report((el / secs as f64 * 100.0).min(99.0), format!("بيفحص {} · لفة {} · أخطاء: {}", bytes(covered as f64), l((passes + 1).to_string()), l(bad.to_string())));
        }
        passes += 1;
        if start.elapsed().as_secs() >= secs || bad > 1_000_000 {
            break;
        }
    }

    r.add("الذاكرة اللي اتفحصت", format!("{} من {}", bytes(covered as f64), vram_label(g.vram.max(covered))));
    r.add("لفات كاملة", l(passes.to_string()));
    if speed > 0.0 {
        r.add("سرعة ذاكرة الكارت", gbps(speed));
    }
    r.add_st("الأخطاء", l(num(bad as f64, 0)), if bad > 0 { Status::Bad } else { Status::Good });
    if bad > 0 {
        r.add("البتات الغلط", l(format!("{bits:08X}")));
        r.st = Status::Bad;
        r.summary = "ذاكرة كارت الشاشة فيها أخطاء. ده بيظهر كنقط أو خطوط أو كراش في الألعاب.".into();
    } else if passes == 0 {
        r.cancelled = true;
        r.summary = "اتوقف قبل لفة كاملة، والنتيجة مش كفاية للحكم.".into();
    } else {
        r.st = Status::Good;
        r.summary = if shared { "سليمة. الكارت مدمج وبياخد ذاكرته من الرامات، فاتفحصت عينة بس.".into() } else { format!("{} من غير أي خطأ.", bytes(covered as f64)) };
        if room < wanted {
            r.summary = format!("{} {}", r.summary, win::SMALL_DISK);
        }
        if ctx.cancelled() {
            r.summary = format!("{} الاختبار اتوقف بدري بعد {} لفة كاملة.", r.summary, l(passes.to_string()));
        }
    }
    Ok(r)
}

// ---------- full load ----------

/// Runs verified compute work on one card until dropped.
pub struct Load {
    stop: Arc<AtomicBool>,
    pub pause: Arc<AtomicBool>,
    pub errors: Arc<AtomicU64>,
    pub rounds: Arc<AtomicU64>,
    pub fatal: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}
impl Load {
    pub fn start(index: usize, inject: bool) -> Load {
        let mut load = Load { stop: Default::default(), pause: Default::default(), errors: Default::default(), rounds: Default::default(), fatal: Default::default(), thread: None };
        let (stop, pause, errors, rounds, fatal) = (load.stop.clone(), load.pause.clone(), load.errors.clone(), load.rounds.clone(), load.fatal.clone());
        load.thread = Some(std::thread::spawn(move || {
            if let Err(e) = burn(index, inject, &stop, &pause, &errors, &rounds) {
                *fatal.lock().unwrap() = Some(e);
            }
        }));
        load
    }
    pub fn failure(&self) -> Option<String> {
        self.fatal.lock().unwrap().clone()
    }
}
impl Drop for Load {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn burn(index: usize, inject: bool, stop: &AtomicBool, pause: &AtomicBool, errors: &AtomicU64, rounds: &AtomicU64) -> Result<(), String> {
    const AREA: u32 = 1024 * 1024 * 4;
    const GROUPS: (u32, u32) = (128, 128);
    let e = Engine::new(index)?;
    let (burn, compare) = (e.shader("burn")?, e.shader("compare")?);
    let (out, reference, noise) = (gpu_buffer(&e.dev, AREA)?, gpu_buffer(&e.dev, AREA)?, gpu_buffer(&e.dev, AREA)?);
    e.dispatch(&e.shader("fill")?, [5, 77, 0, 0], &noise, None, (AREA / 4 / 1024, 1));
    // Grow the work until one batch takes ~20 ms: long enough to load the card, short enough to keep the desktop usable.
    let mut iters = 16u32;
    loop {
        let t = Instant::now();
        e.dispatch(&burn, [0, 1, 0, iters], &reference, Some(&noise), GROUPS);
        e.finish()?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if ms > 20.0 || iters >= 1 << 20 {
            break;
        }
        iters = (iters as f64 * (24.0 / ms.max(1.0)).clamp(1.5, 8.0)) as u32;
    }
    e.dispatch(&burn, [0, 1, 0, iters], &reference, Some(&noise), GROUPS);
    e.clear_errors();
    let mut n = 0u64;
    while !stop.load(Relaxed) {
        if pause.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        for _ in 0..3 {
            let seed = if inject && n == 10 { 2 } else { 1 };
            e.dispatch(&burn, [0, seed, 0, iters], &out, Some(&noise), GROUPS);
            e.dispatch(&compare, [0, 0, 0, 0], &out, Some(&reference), GROUPS);
            n += 1;
        }
        let (bad, _) = e.read_errors()?;
        errors.store(bad as u64, Relaxed);
        rounds.store(n, Relaxed);
    }
    Ok(())
}

pub const HOT: f64 = 95.0;

pub fn stress_test(g: &Gpu, secs: u64, ctx: &Ctx) -> Result<TestResult, String> {
    let mut r = TestResult::new(STRESS);
    ctx.report(0.0, "تجهيز الاختبار");
    let sensors = Sensors::new(g);
    let load = Load::start(g.index, ctx.inject);
    let start = Instant::now();
    let (mut max_t, mut max_w, mut slowed, mut brake, mut too_hot, mut width) = (0.0f64, 0.0f64, 0u32, false, false, None);
    let mut rates = vec![];
    let mut last = (Instant::now(), 0u64);
    while start.elapsed().as_secs() < secs && !ctx.cancelled() && load.failure().is_none() {
        std::thread::sleep(Duration::from_millis(1000));
        let s = sensors.sample();
        let n = load.rounds.load(Relaxed);
        rates.push((n - last.1) as f64 / last.0.elapsed().as_secs_f64());
        last = (Instant::now(), n);
        max_t = max_t.max(s.temp.unwrap_or(0.0));
        max_w = max_w.max(s.power.unwrap_or(0.0));
        slowed += s.thermal_slowdown as u32;
        brake |= s.power_brake;
        if start.elapsed().as_secs() > 5 {
            width = s.pcie_width.or(width);
        }
        let mut t = "حمل كامل على الكارت".to_string();
        if let Some(c) = s.temp {
            t += &format!(" · {}", temp(c));
        }
        if let Some(w) = s.power {
            t += &format!(" · {}", l(format!("{} W", num(w, 0))));
        }
        t += &format!(" · أخطاء: {}", l(load.errors.load(Relaxed).to_string()));
        ctx.report(start.elapsed().as_secs_f64() / secs as f64 * 100.0, t);
        if max_t >= HOT {
            too_hot = true;
            break;
        }
    }
    let (errors, failure) = (load.errors.load(Relaxed), load.failure());
    drop(load);

    r.add_st("أخطاء حسابية", l(num(errors as f64, 0)), if errors > 0 { Status::Bad } else { Status::Good });
    let steady = rates.get(3..).unwrap_or(&[]);
    let mut shared = false;
    if steady.len() >= 16 {
        let k = steady.len() / 4;
        let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let d = (1.0 - avg(&steady[steady.len() - k..]) / avg(&steady[..k])) * 100.0;
        // Another program using the card slows this test too, so a drop only counts next to real heat.
        let heat = slowed > 2 || max_t >= 83.0;
        r.judge("انخفاض الأداء مع الوقت", pct(d.max(0.0)), if d > 15.0 && heat { Status::Warn } else { Status::Good });
        shared = d > 15.0 && !heat;
    }
    if max_t > 0.0 {
        r.judge("أعلى حرارة", temp(max_t), if max_t >= HOT { Status::Bad } else if max_t >= 86.0 { Status::Warn } else { Status::Good });
    } else {
        r.add("أعلى حرارة", "الكارت مش بيبلّغ عنها");
    }
    if max_w > 0.0 {
        r.add("أعلى استهلاك", l(format!("{} W", num(max_w, 0))));
    }
    if let Some((now, max)) = width {
        // Many cards are wired for x8 only and still claim x16, so x8 alone proves nothing.
        r.judge("وصلة PCIe تحت الحمل", l(format!("x{now}")), if now <= 4 && max > 4 { Status::Warn } else { Status::Good });
    }
    if slowed > 2 {
        r.judge("بطّأ نفسه من السخونة", format!("{} ثانية", l(slowed.to_string())), Status::Warn);
    }
    if brake {
        r.judge("إشارة ضعف باور", "ظهرت", Status::Warn);
    }
    if let Some(f) = failure {
        r.st = Status::Bad;
        r.summary = f;
    } else if errors > 0 {
        r.st = Status::Bad;
        r.summary = "الكارت بيطلع نتايج غلط تحت الحمل. الغي كسر السرعة وراجع التبريد وعيد الاختبار.".into();
    } else if too_hot {
        r.summary = "وقفت الاختبار لأن الحرارة وصلت لحد خطر. التبريد محتاج صيانة.".into();
    } else if ctx.cancelled() {
        r.cancelled = true;
        r.st = Status::Unknown;
        r.summary = "اتوقف قبل ما يخلص، ومفيش أخطاء لحد هنا.".into();
    } else {
        r.raise(Status::Good);
        r.summary = if r.st == Status::Good && shared {
            "كمّل من غير أخطاء ومن غير سخونة. الأداء نزل في النص، غالبًا برنامج تاني كان بيستخدم الكارت. اقفل البرامج وعيد لو عايز رقم أدق.".into()
        } else if r.st == Status::Good { "استحمل الحمل الكامل من غير أخطاء.".into() } else { "كمّل من غير أخطاء، بس فيه ملاحظات تحت.".into() };
    }
    Ok(r)
}
