//! xbox-headless: plays an original Xbox game without a window you can see, and writes down what happened.
//! xbased.exe plays it, on a Windows desktop of its own that is never shown. This program gives it the buttons, reads the game's clock and memory
//! from outside, and collects the files. It needs no crates: build.py compiles it with rustc.
use std::collections::BTreeMap;
use std::ffi::{OsStr, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
xbox-headless GAME --out FOLDER --frames N [options]
Plays an original Xbox disc image (.iso, .xiso). A frame is 1/60 second of the game's own clock.
  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 START\", \"130 A+STICK:255,128\" or \"140 -\"
  --at 60,120,600   write a picture after these frames
  --every N         the same, after every N frames
  --ram             at those frames, also write the console's memory
  --save FOLDER     start with this data drive (E:), a folder with UDATA and TDATA in it (the folder itself is never changed)
  --clock SECONDS   the console's clock at the start, in seconds since 1970 (default 1009843200: 1 January 2002)
  --limit SECONDS   stop when it takes longer (default: 2 minutes, and 1 second more for every 30 frames)
  --hang SECONDS    stop when the game's clock stands still for so long (default 20)
  --no-sound        do not write sound.wav
";
/// The first eight have the console's own bits. The other eight are pressure-sensitive there, here always pressed all the way.
const NAMES: [&str; 16] = ["UP", "DOWN", "LEFT", "RIGHT", "START", "BACK", "L3", "R3", "A", "B", "X", "Y", "BLACK", "WHITE", "L", "R"];
/// The same in xbased's script (its native/app/win_auto.c).
const THEIRS: [&str; 16] = ["UP", "DOWN", "LEFT", "RIGHT", "START", "BACK", "LS", "RS", "A", "B", "X", "Y", "BLACK", "WHITE", "LT", "RT"];
/// Where the game's part of a disc image can start, as in rust/src/intake.rs.
const PARTS: [u64; 4] = [0, 0x18300000, 0x0FD90000, 0x02080000];
/// xbased keeps the console's memory at the console's own addresses.
const RAM: usize = 0x8000_0000;
const RAM_SIZE: usize = 64 << 20;
/// KeTickCount of its kernel: milliseconds since the console started. Every game gets the same address in xbased 1.4.11.
const TICKS: usize = 0x8001_4700;
/// xbased looks for new commands every 100 ms. A press and its release in one look would cancel each other.
const LOOK: Duration = Duration::from_millis(150);
const PICTURE: (i32, i32) = (640, 480);

type Res<T> = Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Press {
    frame: u32,
    keys: u32,
    sticks: [i32; 4],
}

#[derive(Debug, Default)]
struct Options {
    game: PathBuf,
    out: PathBuf,
    frames: u32,
    input: Option<PathBuf>,
    at: Vec<u32>,
    every: u32,
    ram: bool,
    sound: bool,
    save: Option<PathBuf>,
    clock: i64,
    limit: u32,
    hang: u32,
}

fn number(text: &str, name: &str, low: u64, high: u64) -> Res<u64> {
    text.parse().ok().filter(|n| (low..=high).contains(n)).ok_or_else(|| format!("{name} is wrong: {text}. It goes from {low} to {high}"))
}

fn options(args: &[String]) -> Res<Options> {
    let mut o = Options { clock: 1_009_843_200, sound: true, hang: 20, ..Default::default() };
    let (mut at, mut limit) = (None, None);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--ram" => o.ram = true,
            "--no-sound" => o.sound = false,
            _ if !a.starts_with("--") => {
                if !o.game.as_os_str().is_empty() {
                    return Err(format!("there are two games: {} and {a}", o.game.display()));
                }
                o.game = a.into();
            }
            "--out" | "--input" | "--at" | "--save" | "--frames" | "--every" | "--clock" | "--limit" | "--hang" => {
                let value = args.next().ok_or_else(|| format!("{a} needs a value"))?;
                match a.as_str() {
                    "--out" => o.out = value.into(),
                    "--input" => o.input = Some(value.into()),
                    "--at" => at = Some(value),
                    "--save" => o.save = Some(value.into()),
                    "--frames" => o.frames = number(value, a, 1, 100_000_000)? as u32,
                    "--every" => o.every = number(value, a, 1, 100_000_000)? as u32,
                    "--clock" => o.clock = number(value, a, 1_009_843_200, 4_102_444_799)? as i64, // 2002 to 2099. The console starts no earlier than its own first day
                    "--limit" => limit = Some(number(value, a, 1, 10_000_000)? as u32),
                    _ => o.hang = number(value, a, 1, 100_000)? as u32,
                }
            }
            _ => return Err(format!("unknown option {a}")),
        }
    }
    if o.game.as_os_str().is_empty() || o.out.as_os_str().is_empty() || o.frames == 0 {
        return Err(USAGE.into());
    }
    o.limit = limit.unwrap_or(120 + o.frames / 30);
    if let Some(at) = at {
        o.at = at.split(',').map(|n| number(n, "--at", 1, o.frames as u64).map(|n| n as u32)).collect::<Res<_>>()?;
    }
    if o.every > 0 {
        o.at.extend((1..=o.frames / o.every).map(|n| n * o.every));
    }
    o.at.sort_unstable();
    o.at.dedup();
    Ok(o)
}

/// 0,0 (left, up) to 255,255 (right, down), as in the other emulators, to the console's -32767 to 32767 with up above zero.
fn stick(text: &str) -> Option<[i32; 2]> {
    let (x, y) = text.split_once(',')?;
    let read = |t: &str| t.parse::<i32>().ok().filter(|n| (0..=255).contains(n)).map(|n| if n < 128 { (n - 128) * 32767 / 128 } else { (n - 128) * 32767 / 127 });
    Some([read(x)?, -read(y)?])
}

fn keys(text: &str) -> Option<(u32, [i32; 4])> {
    let (mut keys, mut sticks) = (0, [0; 4]);
    if text != "-" {
        // the comma inside STICK:x,y does not matter, a plus never stands in it
        for name in text.split('+') {
            let name = name.to_ascii_uppercase();
            if let Some(at) = name.strip_prefix("STICK:") {
                sticks[..2].copy_from_slice(&stick(at)?);
            } else if let Some(at) = name.strip_prefix("RSTICK:") {
                sticks[2..].copy_from_slice(&stick(at)?);
            } else {
                keys |= 1 << NAMES.iter().position(|n| *n == name)?;
            }
        }
    }
    Some((keys, sticks))
}

fn script(text: &str) -> Res<Vec<Press>> {
    let mut list: Vec<Press> = vec![];
    for (n, line) in text.trim_start_matches('\u{FEFF}').lines().enumerate() {
        let words: Vec<_> = line.split('#').next().unwrap_or_default().split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let press = match words[..] {
            [frame, held] => frame.parse().ok().zip(keys(held)).map(|(frame, (keys, sticks))| Press { frame, keys, sticks }),
            _ => None,
        };
        match press.filter(|p| p.frame > list.last().map_or(0, |l| l.frame)) {
            Some(p) => list.push(p),
            None => return Err(format!("line {} of the button script is wrong. Write FRAME BUTTONS, with frames from 1 and going up", n + 1)),
        }
    }
    Ok(list)
}

fn is_xbox_disc(game: &mut File) -> bool {
    PARTS.iter().any(|part| {
        let mut magic = [0; 20];
        game.seek(SeekFrom::Start(part + 0x10000)).is_ok() && game.read_exact(&mut magic).is_ok() && &magic == b"MICROSOFT*XBOX*MEDIA"
    })
}

/// Buttons that go down or up between two lines of the script, as commands for xbased. 0 seconds lets go at once.
fn commands(from: &Press, to: &Press) -> String {
    let mut text = String::new();
    for (n, name) in THEIRS.iter().enumerate() {
        let bit = 1 << n;
        if (from.keys ^ to.keys) & bit != 0 {
            text += &format!("{name}*{}\n", if to.keys & bit != 0 { 9_999_999 } else { 0 });
        }
    }
    if from.sticks != to.sticks {
        let [a, b, c, d] = to.sticks;
        text += &format!("sticks {a} {b} {c} {d}\n");
    }
    text
}

struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

/// xbased's pictures: 32 bits, first line on top. None when it is not all there yet.
fn bmp(data: &[u8]) -> Option<Picture> {
    let word = |at: usize| data.get(at..at + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (start, width, height) = (word(10)? as usize, word(18)?, word(22)?);
    if !data.starts_with(b"BM") || data.get(28) != Some(&32) || width <= 0 || height >= 0 {
        return None;
    }
    let (width, height) = (width as usize, height.unsigned_abs() as usize);
    let rgb = data.get(start..start + width * height * 4)?.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    Some(Picture { width, height, rgb })
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF29CE484222325, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
}

/// SDL's "disk" sound driver writes plain samples: stereo, 16 bits, 48000 Hz.
fn wav(samples: &[u8]) -> Option<Vec<u8>> {
    let size = u32::try_from(samples.len() / 4 * 4).ok().filter(|n| *n < u32::MAX - 36)?;
    let mut out = Vec::from(*b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    out.extend(48000u32.to_le_bytes());
    out.extend(192000u32.to_le_bytes());
    out.extend(b"\x04\0\x10\0data");
    out.extend(size.to_le_bytes());
    out.extend(&samples[..size as usize]);
    Some(out)
}

/// A PNG without compression, so that this needs no crates.
fn png(p: &Picture) -> Vec<u8> {
    let table: Vec<u32> = (0..256u32).map(|n| (0..8).fold(n, |c, _| if c & 1 == 1 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 })).collect();
    let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut chunk = |name: &[u8; 4], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(name);
        out.extend(body);
        let sum = !out[from..].iter().fold(!0u32, |c, &b| table[((c ^ b as u32) & 255) as usize] ^ (c >> 8));
        out.extend(sum.to_be_bytes());
    };
    let mut head = vec![];
    head.extend((p.width as u32).to_be_bytes());
    head.extend((p.height as u32).to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &head);
    let raw: Vec<u8> = p.rgb.chunks(p.width * 3).flat_map(|line| std::iter::once(0).chain(line.iter().copied())).collect();
    let mut body = vec![0x78, 1];
    let mut blocks = raw.chunks(0xFFFF).peekable();
    while let Some(b) = blocks.next() {
        body.push(blocks.peek().is_none() as u8);
        body.extend((b.len() as u16).to_le_bytes());
        body.extend((!(b.len() as u16)).to_le_bytes());
        body.extend(b);
    }
    let (a, b) = raw.iter().fold((1u32, 0u32), |(a, b), &x| {
        let a = (a + x as u32) % 65521;
        (a, (b + a) % 65521)
    });
    body.extend((b << 16 | a).to_be_bytes());
    chunk(b"IDAT", &body);
    chunk(b"IEND", &[]);
    out
}

/// Only what is needed of Windows, as std has no way to start a program on another desktop or to read its memory.
mod win {
    use super::*;
    pub type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    pub struct Rect(pub i32, pub i32, pub i32, pub i32);
    #[repr(C)]
    pub struct Startup {
        pub size: u32,
        pub a: *mut u16,
        pub desktop: *mut u16,
        pub title: *mut u16,
        pub b: [u32; 8],
        pub c: [u16; 2],
        pub d: [Handle; 4],
    }
    #[repr(C)]
    pub struct Started {
        pub process: Handle,
        pub thread: Handle,
        pub pid: u32,
        pub tid: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn CreateProcessW(app: *const u16, line: *mut u16, a: *const c_void, b: *const c_void, inherit: i32, flags: u32, env: *const c_void, dir: *const u16, s: *mut Startup, p: *mut Started) -> i32;
        pub fn CreateJobObjectW(a: *const c_void, name: *const u16) -> Handle;
        pub fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, size: u32) -> i32;
        pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        pub fn ResumeThread(thread: Handle) -> u32;
        pub fn TerminateProcess(process: Handle, code: u32) -> i32;
        pub fn WaitForSingleObject(h: Handle, ms: u32) -> u32;
        pub fn GetExitCodeProcess(process: Handle, code: *mut u32) -> i32;
        pub fn ReadProcessMemory(process: Handle, at: *const c_void, to: *mut c_void, size: usize, got: *mut usize) -> i32;
        pub fn CloseHandle(h: Handle) -> i32;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        pub fn NtSuspendProcess(process: Handle) -> i32;
        pub fn NtResumeProcess(process: Handle) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn CreateDesktopW(name: *const u16, a: *const u16, b: *const c_void, flags: u32, access: u32, c: *const c_void) -> Handle;
        pub fn SetThreadDesktop(desktop: Handle) -> i32;
        pub fn EnumDesktopWindows(desktop: Handle, each: extern "system" fn(Handle, isize) -> i32, with: isize) -> i32;
        pub fn GetWindowThreadProcessId(window: Handle, pid: *mut u32) -> u32;
        pub fn IsWindowVisible(window: Handle) -> i32;
        pub fn GetWindowRect(window: Handle, r: *mut Rect) -> i32;
        pub fn GetClientRect(window: Handle, r: *mut Rect) -> i32;
        pub fn SetWindowPos(window: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
        pub fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    }

    pub fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }
}

/// One word of a Windows command line. A file name has no quotes in it, and none of ours ends in a backslash.
fn word(text: &str) -> String {
    format!("\"{text}\"")
}

/// xbased, playing. It ends with this value, and also when this program is stopped from outside.
struct Player {
    process: win::Handle,
    job: win::Handle,
    pid: u32,
}

impl Player {
    fn start(exe: &Path, args: &[String], desktop: &str) -> Res<Player> {
        let line = [word(&exe.to_string_lossy())].into_iter().chain(args.iter().map(|a| word(a))).collect::<Vec<_>>().join(" ");
        let (mut line, mut desktop, dir) = (win::wide(line.as_ref()), win::wide(desktop.as_ref()), win::wide(exe.parent().unwrap_or(Path::new(".")).as_os_str()));
        let mut s = win::Startup { size: size_of::<win::Startup>() as u32, a: null_mut(), desktop: desktop.as_mut_ptr(), title: null_mut(), b: [0; 8], c: [0; 2], d: [null_mut(); 4] };
        let mut p = win::Started { process: null_mut(), thread: null_mut(), pid: 0, tid: 0 };
        // SAFETY: every pointer is to a value that lives until the calls return. The limits are JOBOBJECT_EXTENDED_LIMIT_INFORMATION, 144 bytes.
        unsafe {
            if win::CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 0, 4, null(), dir.as_ptr(), &mut s, &mut p) == 0 {
                return Err(format!("{}: {}", exe.display(), std::io::Error::last_os_error()));
            }
            let job = win::CreateJobObjectW(null(), null());
            let mut limits = [0u32; 36];
            limits[4] = 0x2000; // the programs in it end when its last handle closes
            win::SetInformationJobObject(job, 9, limits.as_ptr().cast(), 144);
            win::AssignProcessToJobObject(job, p.process);
            win::ResumeThread(p.thread);
            win::CloseHandle(p.thread);
            Ok(Player { process: p.process, job, pid: p.pid })
        }
    }

    /// Its exit code, when it has ended within MS milliseconds.
    fn ended(&self, ms: u32) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle is open as long as self.
        unsafe { (win::WaitForSingleObject(self.process, ms) == 0 && win::GetExitCodeProcess(self.process, &mut code) != 0).then_some(code) }
    }

    fn read(&self, at: usize, to: &mut [u8]) -> bool {
        let mut got = 0;
        // SAFETY: Windows checks the address in the other program, and writes no more than the length of TO.
        unsafe { win::ReadProcessMemory(self.process, at as *const c_void, to.as_mut_ptr().cast(), to.len(), &mut got) != 0 && got == to.len() }
    }

    fn ticks(&self) -> Option<u32> {
        let mut b = [0; 4];
        self.read(TICKS, &mut b).then(|| u32::from_le_bytes(b))
    }

    /// The console's whole memory, with the game standing still meanwhile. A page that xbased has not made yet is zeros.
    fn memory(&self) -> Vec<u8> {
        let mut all = vec![0; RAM_SIZE];
        // SAFETY: the handle is open as long as self.
        unsafe { win::NtSuspendProcess(self.process) };
        for (n, page) in all.chunks_mut(0x10000).enumerate() {
            if !self.read(RAM + n * 0x10000, page) {
                for (m, small) in page.chunks_mut(0x1000).enumerate() {
                    self.read(RAM + n * 0x10000 + m * 0x1000, small);
                }
            }
        }
        // SAFETY: as above.
        unsafe { win::NtResumeProcess(self.process) };
        all
    }

    /// The console's own picture size, instead of one that depends on the screen of this PC.
    fn small_window(&self, desktop: win::Handle) -> bool {
        extern "system" fn each(window: win::Handle, with: isize) -> i32 {
            // SAFETY: WITH is the pair below, which lives until EnumDesktopWindows returns.
            unsafe {
                let found = &mut *(with as *mut (u32, bool));
                let mut pid = 0;
                win::GetWindowThreadProcessId(window, &mut pid);
                if pid == found.0 && win::IsWindowVisible(window) != 0 {
                    let (mut all, mut inside) = Default::default();
                    win::GetWindowRect(window, &mut all);
                    win::GetClientRect(window, &mut inside);
                    let edge = (all.2 - all.0 - inside.2, all.3 - all.1 - inside.3);
                    found.1 |= win::SetWindowPos(window, null_mut(), 0, 0, PICTURE.0 + edge.0, PICTURE.1 + edge.1, 0x14) != 0;
                }
            }
            1
        }
        let mut found = (self.pid, false);
        // SAFETY: the desktop is open for the whole run.
        unsafe { win::EnumDesktopWindows(desktop, each, &mut found as *mut _ as isize) };
        found.1
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: both handles are ours and are closed only here.
        unsafe {
            win::TerminateProcess(self.process, 1);
            win::WaitForSingleObject(self.process, 5000);
            win::CloseHandle(self.process);
            win::CloseHandle(self.job);
        }
    }
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

fn seconds(name: &str, or: u64) -> Duration {
    Duration::from_secs(std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or))
}

fn play(o: &Options) -> Res<u8> {
    let game = std::path::absolute(&o.game).map_err(|e| format!("{}: {e}", o.game.display()))?;
    if !is_xbox_disc(&mut File::open(&game).map_err(|e| format!("{}: {e}", o.game.display()))?) {
        return Err(format!("{} is not a disc image of an original Xbox game", o.game.display()));
    }
    let presses = match &o.input {
        Some(p) => script(&fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?)?,
        None => vec![],
    };
    if let Some(save) = o.save.as_ref().filter(|s| !s.is_dir()) {
        return Err(format!("--save needs a folder: {}", save.display()));
    }
    if o.save.as_ref().is_some_and(|s| fs::canonicalize(s).ok() == fs::canonicalize(o.out.join("end.sav")).ok()) {
        return Err("--save is the end.sav that this run would write over. Give another --out".into());
    }
    let home = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("xbased");
    let exe = home.join("xbased.exe");
    if !exe.is_file() {
        return Err(format!("{} is missing. Make it with: python {}", exe.display(), home.with_file_name("build.py").display()));
    }
    let say = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(&o.out).map_err(|e| say(&o.out, e))?;

    // One at a time: xbased has one log, and two that start together sometimes stand still.
    let lock = home.join("run.lock");
    let mut told = false;
    let _lock = loop {
        match OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(&lock) {
            Ok(f) => break f,
            Err(e) if e.raw_os_error() == Some(32) => {
                if !told {
                    println!("Another run is busy, waiting for it");
                }
                told = true;
                sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(say(&lock, e)),
        }
    };
    let run = home.join("run");
    let (drive, orders, log, sound) = (run.join("hdd/Partition1"), run.join("orders.txt"), home.join("xbased.log"), run.join("sound.raw"));
    let name = format!("xbox-headless-{}", std::process::id());
    // SAFETY: plain calls. The desktop is closed by Windows when this program and xbased have ended. This thread has no windows yet.
    let desktop = unsafe {
        win::SetProcessDpiAwarenessContext(-4);
        let d = win::CreateDesktopW(win::wide(name.as_ref()).as_ptr(), null(), null(), 0, 0x1000_0000, null());
        if d.is_null() || win::SetThreadDesktop(d) == 0 {
            return Err(format!("Windows gives no desktop to play on: {}", std::io::Error::last_os_error()));
        }
        // xbased gets these from us
        std::env::set_var("XBASED_AUTO_CMD", &orders);
        std::env::set_var("XBASED_AUTO_DIR", &run);
        // never the speakers: to a file, or nowhere
        std::env::set_var("SDL_AUDIO_DRIVER", if o.sound { "disk" } else { "dummy" });
        std::env::set_var("SDL_AUDIO_DISK_OUTPUT_FILE", &sound);
        std::env::remove_var("XBASED_AUTO");
        std::env::remove_var("XBASED_AUTO_T0");
        std::env::remove_var("XBASED_CONFIG");
        d
    };

    let mut tries = 0;
    let player = loop {
        tries += 1;
        // Only run/hle stays: xbased's shaders. With them it hardly ever stands still at the start, without them often.
        for old in fs::read_dir(&run).into_iter().flatten().flatten().filter(|e| e.file_name() != "hle") {
            let old = old.path();
            if old.is_dir() { fs::remove_dir_all(&old) } else { fs::remove_file(&old) }.map_err(|e| say(&old, e))?;
        }
        fs::create_dir_all(&drive).and_then(|_| File::create(&orders)).map_err(|e| say(&run, e))?;
        if let Some(save) = &o.save {
            copy(save, &drive).map_err(|e| say(save, e))?;
        }
        let _ = fs::remove_file(&log);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_millis() as i64;
        let args = [
            game.to_string_lossy().into_owned(), format!("hdd={}", run.join("hdd").display()), format!("clock={}", o.clock * 1000 - now),
            "tz=0".into(), "lang=1".into(), "fullscreen=0".into(), "volume=100".into(), "mutebg=0".into(), "net=off".into(), "scale=1".into(), "shaders=sync".into(), "showfps=0".into(), "vsync=0".into(),
        ];
        let player = Player::start(&exe, &args, &name)?;
        let begin = Instant::now();
        let started = loop {
            if player.ended(20).is_some() {
                break false;
            }
            if fs::read(&log).is_ok_and(|l| String::from_utf8_lossy(&l).contains("in push-buffer mode")) && player.ticks().is_some_and(|t| t > 0) {
                break true;
            }
            if begin.elapsed() > seconds("XBOX_HEADLESS_START", 8) {
                break false;
            }
        };
        if started {
            break player;
        }
        drop(player);
        if tries == 6 {
            let _ = fs::copy(&log, o.out.join("log.txt"));
            println!("0 frames. IT DID NOT START in {tries} tries, see log.txt");
            return Ok(1);
        }
    };

    let begin = Instant::now();
    let mut order = OpenOptions::new().append(true).open(&orders).map_err(|e| say(&orders, e))?;
    let mut held = Press { frame: 0, keys: 0, sticks: [0; 4] };
    let mut done = vec![held]; // what was held, and from which frame it really was
    let mut hashes = BTreeMap::new();
    let (mut presses, mut wanted) = (presses.into_iter().peekable(), o.at.iter().copied().peekable());
    let mut memories = o.at.iter().copied().filter(|_| o.ram).peekable();
    let mut waiting: Option<(u32, Instant)> = None;
    let (mut before, mut past, mut moved, mut sent, mut frame, mut late) = (0u32, 0u64, Instant::now(), None::<Instant>, 0u32, 0u32);
    let (mut small, mut looked) = (false, Instant::now());
    let end = loop {
        if let Some(code) = player.ended(3) {
            break if code == 0 { ". The game ended itself" } else { ". THE GAME CRASHED, see log.txt" };
        }
        if !small {
            small = player.small_window(desktop);
        }
        if let Some(t) = player.ticks().filter(|t| *t != before) {
            if t < before {
                past += before as u64; // the game started another of its programs, and with it the console's clock
            }
            (before, moved) = (t, Instant::now());
            frame = ((past + t as u64) * 60 / 1000).min(u32::MAX as u64) as u32;
        }
        if let Some(n) = memories.next_if(|n| *n <= frame) {
            let file = o.out.join(format!("{n:06}.main.bin"));
            fs::write(&file, player.memory()).map_err(|e| say(&file, e))?;
        }
        if sent.is_none_or(|s| s.elapsed() > LOOK) {
            if let Some(p) = presses.next_if(|p| p.frame <= frame + 1) {
                order.write_all(commands(&held, &p).as_bytes()).map_err(|e| say(&orders, e))?;
                (held, sent) = (p, Some(Instant::now()));
                done.push(Press { frame: p.frame.max(frame), ..p });
            }
        }
        if let Some((n, since)) = waiting {
            let from = run.join(format!("shot_{n:06}.bmp"));
            if let Some(p) = fs::read(&from).ok().and_then(|d| bmp(&d)) {
                let file = o.out.join(format!("{n:06}.png"));
                fs::write(&file, png(&p)).map_err(|e| say(&file, e))?;
                let _ = fs::remove_file(&from);
                hashes.insert(n, fnv(&p.rgb));
                late = late.max(frame.saturating_sub(n));
                waiting = None;
            } else if since.elapsed() > Duration::from_secs(10) {
                break ". XBASED GIVES NO PICTURE, see log.txt";
            }
        } else if let Some(n) = wanted.next_if(|n| *n <= frame) {
            order.write_all(format!("shot {n:06}\n").as_bytes()).map_err(|e| say(&orders, e))?;
            waiting = Some((n, Instant::now()));
        } else if frame >= o.frames && memories.peek().is_none() {
            break "";
        }
        if moved.elapsed().as_secs() >= o.hang as u64 {
            break ". THE GAME HANGS, see log.txt";
        }
        if begin.elapsed().as_secs() >= o.limit as u64 {
            break ". STOPPED: it took longer than --limit";
        }
        if looked.elapsed().as_secs() >= 1 {
            looked = Instant::now();
            if fs::read(&log).is_ok_and(|l| String::from_utf8_lossy(&l).contains("core: stopped")) {
                break ". THE GAME STOPPED ON AN ERROR, see log.txt";
            }
        }
    };
    let took = begin.elapsed().as_secs_f64();
    if end.is_empty() {
        let _ = order.write_all(b"quit\n"); // it writes its files
        player.ended(5000);
    }
    drop(player);

    let last = frame.min(o.frames);
    let mut table = String::from("frame\tkeys\tstick\trstick\tpicture\n");
    let mut now = 0;
    for n in 1..=last {
        while done.get(now + 1).is_some_and(|p| p.frame <= n) {
            now += 1;
        }
        let Press { keys, sticks: [a, b, c, d], .. } = done[now];
        let picture = hashes.get(&n).map_or("-".into(), |h: &u64| format!("{h:016x}"));
        table += &format!("{n}\t{keys}\t{a},{b}\t{c},{d}\t{picture}\n");
    }
    let file = o.out.join("frames.tsv");
    fs::write(&file, table).map_err(|e| say(&file, e))?;
    fs::copy(&log, o.out.join("log.txt")).map_err(|e| say(&log, e))?;
    if o.sound && let Ok(samples) = fs::read(&sound) {
        let file = o.out.join("sound.wav");
        fs::write(&file, wav(&samples).ok_or("too much for one sound file, add --no-sound")?).map_err(|e| say(&file, e))?;
    }
    if fs::read_dir(&drive).is_ok_and(|mut d| d.next().is_some()) {
        let to = o.out.join("end.sav");
        if to.exists() {
            fs::remove_dir_all(&to).map_err(|e| say(&to, e))?;
        }
        copy(&drive, &to).map_err(|e| say(&to, e))?;
    }
    let again = if tries > 1 { format!(" (it stood still at the start, try {tries} went well)") } else { String::new() };
    let after = if late > 0 { format!(". Pictures up to {late} frames late") } else { String::new() };
    println!("{last} frames in {took:.1} s{again}{after}{end}");
    Ok(if end.is_empty() || end.contains("ended itself") { 0 } else { 3 })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match options(&args).and_then(|o| play(&o)) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("xbox-headless: {}", e.trim_end());
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Res<Options> {
        options(&text.split(' ').map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_script_becomes_buttons_and_sticks() {
        let s = script("\u{FEFF}# start\n1 START\r\n\n5 a+stick:255,0+RSTICK:0,255 # both\n9 -\n").unwrap();
        assert_eq!(s, [
            Press { frame: 1, keys: 16, sticks: [0; 4] },
            Press { frame: 5, keys: 256, sticks: [32767, 32767, -32767, -32767] },
            Press { frame: 9, keys: 0, sticks: [0; 4] },
        ]);
        assert_eq!(keys("STICK:128,128"), Some((0, [0; 4])));
    }

    #[test]
    fn a_wrong_script_is_refused_with_its_line() {
        for wrong in ["0 A", "5 A\n5 B", "1", "1 A B", "1 Q", "1 A+", "1 +A", "1 STICK:256,0", "1 STICK:1", "x A"] {
            let last = wrong.lines().count();
            assert!(script(wrong).unwrap_err().starts_with(&format!("line {last} ")), "{wrong}");
        }
    }

    #[test]
    fn options_are_checked() {
        let o = args("game.iso --out o --frames 100 --at 7,40 --every 40 --ram").unwrap();
        assert_eq!((o.at, o.ram, o.sound, o.limit), (vec![7, 40, 80], true, true, 123));
        for wrong in ["game.iso --out o", "game.iso --out o --frames 0", "game.iso --out o --frames 5 --at 6", "a b --out o --frames 5", "a --out o --frames 5 --bios b", "a --frames 5 --out"] {
            assert!(args(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn only_what_changes_is_ordered() {
        let s = script("1 A+L\n2 A+R3+STICK:255,128\n3 -\n").unwrap();
        let none = Press { frame: 0, keys: 0, sticks: [0; 4] };
        assert_eq!(commands(&none, &s[0]), "A*9999999\nLT*9999999\n");
        assert_eq!(commands(&s[0], &s[1]), "RS*9999999\nLT*0\nsticks 32767 0 0 0\n");
        assert_eq!(commands(&s[1], &s[2]), "RS*0\nA*0\nsticks 0 0 0 0\n");
        assert_eq!(commands(&s[2], &s[2]), "");
    }

    #[test]
    fn half_a_picture_is_no_picture() {
        let mut file = vec![0; 54];
        file[..2].copy_from_slice(b"BM");
        (file[10], file[18], file[28]) = (54, 2, 32);
        file[22..26].copy_from_slice(&(-1i32).to_le_bytes());
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(bmp(&file).unwrap().rgb, [3, 2, 1, 6, 5, 4]);
        assert!(bmp(&file[..60]).is_none());
    }
}
