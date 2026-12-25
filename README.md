<p align="center">
  <img src="docs/icon.png" width="96" alt="">
</p>
<h1 align="center">PCCheck</h1>
<p align="center">
  <b>Check the health of any Windows PC from a USB stick.</b><br>
  Drives, RAM, processor, graphics card, power supply, battery and USB sticks, in one small program.
</p>
<p align="center">
  <a href="https://github.com/Mohamedemad27/PCCheck/releases/latest/download/PCCheck.exe"><b>⬇ Download PCCheck.exe</b></a><br>
  <sub>1.6 MB · Windows 10 and 11 (64-bit) · nothing to install</sub>
</p>
<p align="center"><b>English</b> · <a href="README.ar.md">العربية</a></p>

<p align="center"><img src="docs/summary.png" width="800" alt="PCCheck's summary page: three drives with their health percentages, and cards for the RAM, processor, graphics card, power supply and crash log"></p>

The program itself is in Arabic. The buttons you need are translated below.

## How to use it

1. Copy `PCCheck.exe` to a USB stick, or straight to the PC you want to check, and open it.
2. Windows asks for administrator rights, which reading the drives needs. Choose **Yes**.
3. Drive health, temperatures and past crashes appear within seconds. For the rest, start a full check:

| Button | What it does | Time |
|---|---|---|
| **فحص سريع شامل** (quick full check) | Every basic test, one after the other | About 8 minutes |
| **فحص عميق شامل** (deep full check) | The same parts under load for much longer, for faults that come and go | About an hour |
| **حفظ التقرير** (save the report) | Saves everything as one HTML page, in a `PCCheck Reports` folder next to the program | |

Both checks take longer on a PC with more drives or graphics cards. You can also open one part from the list on the right
and run only its tests. That is also where the USB stick tests and the whole-surface drive scan are, because the full
checks leave them out.

> [!WARNING]
> The processor, graphics and power tests push the PC as hard as it goes. A PC with a weak power supply can switch off
> in the middle, which is what the test is there to find out; open PCCheck again and it says which test the PC died in.
Save your work and close other programs first.

If Windows says *"Windows protected your PC"*, choose **More info**, then **Run anyway**. It says this about new programs
that aren't signed with a paid certificate.

## What it checks

| Part | What it reads | What it tests |
|---|---|---|
| **Drives** | Health, temperature, hours of use and bad sectors, from the drive's own SMART or NVMe data | Read speed, access time and a sample of the surface. Separately, a scan of the whole surface, which takes hours on a big drive |
| **RAM** | Each module's size, type and speed, and whether it runs below its rated speed | Real speed, latency and dual channel, then a search for faulty memory (90 seconds or 20 minutes) |
| **Processor** | Model, cores and base speed | Full load on every core with every answer checked, and whether it slows down from heat |
| **Graphics card** | Memory size, driver, temperature and power draw | Its memory, then full load with every answer checked |
| **Power supply** | Sudden switch-offs in the last 90 days | Processor and graphics card at full load together, steady and then in sudden jumps |
| **USB sticks and external drives** | Size, free space and file system | Real speed, whether files come back intact, and whether the capacity is real or fake |
| **Laptop battery** | Capacity now against capacity when new, and charge cycles | |
| **Crash log** | Blue screens, hardware errors, drive errors, graphics driver resets and devices that don't work | |

<p align="center"><img src="docs/ram.png" width="800" alt="The RAM page after a speed test: read 35.0 GB/s, write 27.5 GB/s, 117 ns, dual channel"></p>

## Reading the result

| Label | Meaning |
|---|---|
| 🟢 **سليم** | Good: it passed all its basic tests |
| 🟡 **محتاج انتباه** | Needs attention: the part's page says what was found and what to do |
| 🔴 **فيه مشكلة** | There is a problem |
| ⚪ **لم يُختبر** / **ناقص اختبارات** | Not tested yet, or some basic tests are left |

Drives and the battery get their label from what they report about themselves, so they can show one before any test.

## Is it safe for my files?

- **Drives are only read.** No drive test writes to them.
- **The USB test writes only to free space**, and deletes its files afterwards. If the stick has a fake capacity, though,
  writing can damage files already on it, so copy off anything important first. The program reminds you before it starts.
- **Nothing is sent anywhere.** The program has no network code. A saved report does contain the PC's name and the drives'
  serial numbers, so look through it before you share it.

## What it can't tell you

- **The power supply's health as a number.** No PC can measure that from software. PCCheck looks for past switch-offs and
  whether the PC survives full load. To be sure, compare the voltages with the limits on the program's power page.
- **An exact percentage for a hard disk.** Hard disks don't report one, so PCCheck estimates it from the counters that
  warn of failure. SSD percentages come from the SSD itself.
- **All of the RAM.** The part Windows is using can't be tested while Windows runs. For a final answer on a suspicious
  PC, use a tool that starts before Windows, such as [Memtest86+](https://memtest.org).
- **Drives behind some USB cases and RAID controllers.** These hide the health data, but the read tests still work.

## Tested on

Version 1.0.0 has run on one desktop with Windows 10: a Ryzen 5 5600X, 16 GB of DDR4, an RTX 3050, an NVMe SSD and two
SATA hard disks. Not tried yet:

- Windows 11, laptops, and AMD or Intel graphics
- The USB test on a real stick, and the drive read tests on a real drive (both were checked on ordinary files)

If you run it on any of these, [tell us how it went](https://github.com/Mohamedemad27/PCCheck/issues/new), in English or
Arabic.

## Build it yourself

PCCheck is written in Rust on the Windows APIs directly, with no UI framework. You need:

- The Rust **GNU** toolchain: `rustup toolchain install stable-x86_64-pc-windows-gnu`. Version 1.0.0 was built with
  Rust 1.101.
- `dlltool.exe` from [MSYS2](https://www.msys2.org)'s MinGW-w64 (`pacman -S mingw-w64-x86_64-binutils`).

In PowerShell:

```powershell
git clone https://github.com/Mohamedemad27/PCCheck.git
cd PCCheck
$env:RUSTFLAGS = "-C dlltool=C:\msys64\mingw64\bin\dlltool.exe"
$env:PATH = "$(rustc +stable-x86_64-pc-windows-gnu --print sysroot)\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"
cargo +stable-x86_64-pc-windows-gnu build --release                # target\release\pc-check.exe
cargo +stable-x86_64-pc-windows-gnu test --release --features dev  # the unit tests
```

Keep MSYS2's own `gcc` out of your `PATH` while building: linking with GCC 12 produced a program that crashed. The `dev`
feature builds a version without the administrator prompt, and with a command line for running single tests, such as
`pc-check.exe ram 30`.

| Files | What's in them |
|---|---|
| `disks.rs`, `ram.rs`, `cpu.rs`, `gpu.rs`, `gpu.hlsl`, `power.rs`, `flash.rs`, `battery.rs`, `events.rs` | Reading and testing each part |
| `pc.rs`, `model.rs` | Putting the parts together, and the final verdict |
| `ui.rs`, `glass.rs` | The window and its Liquid Glass look, drawn by the processor so a faulty graphics card can't break it |
| `report.rs` | The HTML report |
