//! xbox-headless: plays an original Xbox game without a window you can see, and writes down what happened.
//! Our build of xbased (xbased.patch) plays it, on a clock that counts the game's own instructions, so that every run is the same. It gets a file
//! with orders and ends by itself. This program writes the orders, waits, and turns the results into the files that all our emulators write.
//! It needs no crates: build.py compiles it with rustc.
use std::collections::BTreeMap;
use std::ffi::{OsStr, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::ptr::{null, null_mut};
use std::time::Instant;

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
  --hang SECONDS    stop when the game gets no further for so long (default 20)
  --no-sound        do not write sound.wav
";
/// The first eight have the console's own bits. The other eight are pressure-sensitive there, here always pressed all the way.
const NAMES: [&str; 16] = ["UP", "DOWN", "LEFT", "RIGHT", "START", "BACK", "L3", "R3", "A", "B", "X", "Y", "BLACK", "WHITE", "L", "R"];
/// Where the game's part of a disc image can start, as in rust/src/intake.rs.
const PARTS: [u64; 4] = [0, 0x18300000, 0x0FD90000, 0x02080000];
const RAM_SIZE: u64 = 64 << 20;
/// xbased's clock starts at this second since 1970 in every run. Its setting moves the console's clock from there.
const START: i64 = 1_600_000_000;
/// Before the game shows its first picture, the screen is black.
const DARK: [u32; 2] = [640, 480];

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

/// What xbased has to do, a line each. A button is down during its frame, so from the end of the frame before.
fn orders(o: &Options, presses: &[Press], run: &Path) -> String {
    let mut text = format!("home {}\nout {}\n", run.display(), run.join("out").display());
    for p in presses {
        let pressed: String = (8..16).map(|n| if p.keys >> n & 1 != 0 { " 255" } else { " 0" }).collect();
        let [a, b, c, d] = p.sticks;
        text += &format!("pad {} {}{pressed} {a} {b} {c} {d}\n", p.frame - 1, p.keys & 255);
    }
    for n in &o.at {
        text += &format!("shot {n}\n");
        if o.ram {
            text += &format!("ram {n}\n");
        }
    }
    text + &format!("end {}\n", o.frames)
}

struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

/// xbased's pictures: width, height, and three bytes for a pixel. None when it is not all there.
fn picture(data: &[u8]) -> Option<Picture> {
    let word = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let (width, height, rgb) = (word(0)?, word(4)?, data.get(8..)?);
    if (width, height) == (0, 0) {
        let [width, height] = DARK.map(|n| n as usize);
        return Some(Picture { width, height, rgb: vec![0; width * height * 3] });
    }
    (rgb.len() == width.checked_mul(height)?.checked_mul(3)?).then(|| Picture { width, height, rgb: rgb.to_vec() })
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xCBF29CE484222325, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001B3))
}

/// xbased writes plain samples: stereo, 16 bits, 48000 Hz.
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

/// Only what is needed of Windows, as std has no way to start a program on another desktop.
mod win {
    use super::*;
    pub type Handle = *mut c_void;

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
        pub fn CloseHandle(h: Handle) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn CreateDesktopW(name: *const u16, a: *const u16, b: *const c_void, flags: u32, access: u32, c: *const c_void) -> Handle;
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
            Ok(Player { process: p.process, job })
        }
    }

    /// Its exit code, when it has ended within MS milliseconds.
    fn ended(&self, ms: u32) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle is open as long as self.
        unsafe { (win::WaitForSingleObject(self.process, ms) == 0 && win::GetExitCodeProcess(self.process, &mut code) != 0).then_some(code) }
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

/// Our folder for one run, held by an open file in it. It goes away with this value.
struct Run {
    folder: PathBuf,
    held: Option<File>,
}

impl Run {
    fn hold(folder: &Path) -> std::io::Result<File> {
        OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(folder.join("held"))
    }

    fn new(all: &Path) -> std::io::Result<Run> {
        // what an earlier run left behind that was stopped from outside. Nobody holds it any more
        for old in fs::read_dir(all).into_iter().flatten().flatten().map(|e| e.path()) {
            if Run::hold(&old).is_ok() {
                let _ = fs::remove_dir_all(&old);
            }
        }
        let folder = all.join(std::process::id().to_string());
        fs::create_dir_all(folder.join("out"))?;
        Ok(Run { held: Some(Run::hold(&folder)?), folder })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.held = None;
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The frame that a run came to, and how often something reached the game that another run may not have, and what.
fn came_to(file: &Path) -> Option<(u32, u32, String)> {
    let text = fs::read_to_string(file).ok()?;
    let mut words = text.split_whitespace();
    let (frame, _cycles, doubts) = (words.next()?.parse().ok()?, words.next()?, words.next()?.parse().ok()?);
    Some((frame, doubts, words.next().unwrap_or_default().into()))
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

    let all = home.join("runs");
    let run = Run::new(&all).map_err(|e| say(&all, e))?;
    let (drive, order, log, made) = (run.folder.join("hdd/Partition1"), run.folder.join("orders.txt"), run.folder.join("xbased.log"), run.folder.join("out"));
    fs::create_dir_all(&drive).and_then(|_| fs::write(&order, orders(o, &presses, &run.folder))).map_err(|e| say(&run.folder, e))?;
    if let Some(save) = &o.save {
        copy(save, &drive).map_err(|e| say(save, e))?;
    }
    let name = format!("xbox-headless-{}", std::process::id());
    // SAFETY: plain calls. The desktop is closed by Windows when this program and xbased have ended. Nothing else runs in this program.
    unsafe {
        if win::CreateDesktopW(win::wide(name.as_ref()).as_ptr(), null(), null(), 0, 0x1000_0000, null()).is_null() {
            return Err(format!("Windows gives no desktop to play on: {}", std::io::Error::last_os_error()));
        }
        // xbased gets its settings from us alone
        for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_str().is_some_and(|n| n.starts_with("XBASED_") || n.starts_with("NC_"))) {
            std::env::remove_var(name);
        }
        std::env::set_var("XBASED_SIM", &order);
        std::env::set_var("SDL_AUDIO_DRIVER", "dummy"); // never the speakers
    }
    let args = [
        game.to_string_lossy().into_owned(), format!("hdd={}", run.folder.join("hdd").display()), format!("clock={}", (o.clock - START) * 1000),
        "tz=0".into(), "lang=1".into(), "fullscreen=0".into(), "volume=0".into(), "net=off".into(), "scale=1".into(), "shaders=sync".into(), "showfps=0".into(), "vsync=0".into(),
    ];
    let player = Player::start(&exe, &args, &name)?;
    let (begin, mut moved, mut now) = (Instant::now(), Instant::now(), None);
    let end = loop {
        if let Some(code) = player.ended(50) {
            break match code {
                0 => "",
                4 => ". The game ended itself",
                3 => ". THE GAME STOPPED ON AN ERROR, see log.txt",
                _ => ". XBASED CRASHED, see log.txt",
            };
        }
        // xbased writes this file after every second of the game
        let seen = fs::metadata(made.join("now")).and_then(|m| m.modified()).ok();
        if seen != now {
            (now, moved) = (seen, Instant::now());
        }
        if moved.elapsed().as_secs() >= o.hang as u64 {
            break ". THE GAME HANGS, see log.txt";
        }
        if begin.elapsed().as_secs() >= o.limit as u64 {
            break ". STOPPED: it took longer than --limit";
        }
    };
    let took = begin.elapsed().as_secs_f64();
    drop(player);
    let (frame, doubts, why) = came_to(&made.join("done")).or_else(|| came_to(&made.join("now"))).unwrap_or_default();

    let mut hashes = BTreeMap::new();
    for n in &o.at {
        if let Some(p) = fs::read(made.join(format!("{n:06}.rgb"))).ok().and_then(|d| picture(&d)) {
            let file = o.out.join(format!("{n:06}.png"));
            fs::write(&file, png(&p)).map_err(|e| say(&file, e))?;
            hashes.insert(*n, fnv(&p.rgb));
        }
        let from = made.join(format!("{n:06}.ram"));
        if fs::metadata(&from).is_ok_and(|m| m.len() == RAM_SIZE) {
            let file = o.out.join(format!("{n:06}.main.bin"));
            let _ = fs::remove_file(&file);
            fs::rename(&from, &file).or_else(|_| fs::copy(&from, &file).map(|_| ())).map_err(|e| say(&file, e))?;
        }
    }

    let last = frame.min(o.frames);
    let mut table = String::from("frame\tkeys\tstick\trstick\tpicture\n");
    let (mut held, mut presses) = (Press { frame: 0, keys: 0, sticks: [0; 4] }, presses.into_iter().peekable());
    for n in 1..=last {
        held = presses.next_if(|p| p.frame == n).unwrap_or(held);
        let Press { keys, sticks: [a, b, c, d], .. } = held;
        let picture = hashes.get(&n).map_or("-".into(), |h: &u64| format!("{h:016x}"));
        table += &format!("{n}\t{keys}\t{a},{b}\t{c},{d}\t{picture}\n");
    }
    let file = o.out.join("frames.tsv");
    fs::write(&file, table).map_err(|e| say(&file, e))?;
    let _ = fs::copy(&log, o.out.join("log.txt"));
    if o.sound && let Ok(samples) = fs::read(made.join("sound.raw")) {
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
    let doubt = if doubts > 0 { format!(". NOT SURE TO BE THE SAME NEXT TIME: {doubts} x {why}") } else { String::new() };
    println!("{last} frames in {took:.1} s{doubt}{end}");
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
    fn what_xbased_is_told() {
        let o = args("game.iso --out o --frames 9 --at 5,9 --ram").unwrap();
        let text = orders(&o, &script("1 START+A+R\n4 STICK:255,128\n").unwrap(), Path::new("r"));
        let lines: Vec<_> = text.lines().skip(2).collect();
        assert_eq!(lines, ["pad 0 16 255 0 0 0 0 0 0 255 0 0 0 0", "pad 3 0 0 0 0 0 0 0 0 0 32767 0 0 0", "shot 5", "ram 5", "shot 9", "ram 9", "end 9"]);
    }

    #[test]
    fn half_a_picture_is_no_picture() {
        let file = [2, 0, 0, 0, 1, 0, 0, 0, 1, 2, 3, 4, 5, 6];
        assert_eq!(picture(&file).unwrap().rgb, [1, 2, 3, 4, 5, 6]);
        assert!(picture(&file[..13]).is_none());
        let dark = picture(&[0; 8]).unwrap();
        assert_eq!((dark.width, dark.height, dark.rgb.len()), (640, 480, 921600));
    }
}
