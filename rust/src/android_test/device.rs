//! An Android emulator without a window, and the app in it. Only this one is ever spoken to: every adb command names it.
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use crate::cmd;
use crate::common::{Res, head, tail};
use crate::leash::{self, Out, Problem, Program};

pub const FOLDER: &str = "files/emulator-test";
/// Seconds without an answer or without a new frame. A PC that is busy with other things has needed more than a minute.
const PATIENCE: u64 = 180;

/// A program that runs beside this one until it is dropped.
struct Beside { wanted: Arc<AtomicBool>, thread: Option<JoinHandle<()>> }
impl Beside {
    fn start(exe: &Path, args: Vec<std::ffi::OsString>, said: std::fs::File) -> Beside {
        let wanted = Arc::new(AtomicBool::new(true));
        let (exe, asked) = (exe.to_owned(), wanted.clone());
        let thread = thread::spawn(move || {
            let Ok(errors) = said.try_clone() else { return };
            let _ = Program::new(exe).args(args).out(Out::Files(said, errors)).while_wanted(move || asked.load(Relaxed)).run();
        });
        Beside { wanted, thread: Some(thread) }
    }
    fn runs(&self) -> bool { self.thread.as_ref().is_some_and(|t| !t.is_finished()) }
}
impl Drop for Beside {
    fn drop(&mut self) {
        self.wanted.store(false, Relaxed);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

pub struct Device {
    adb: PathBuf,
    serial: String,
    folder: PathBuf,
    emulator: Option<Beside>,
    _server: Option<Beside>,
    _place: std::fs::File,
    _turn: std::fs::File,
}

fn taken(port: u16) -> bool { TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok() }

/// A free port for an emulator, which uses it and the one after it. It stays ours as long as the file is open: two tests may start at the same time.
fn place() -> Res<(u16, std::fs::File)> {
    (5580u16..=5680).step_by(2).find_map(|port| {
        let file = std::fs::File::create(std::env::temp_dir().join(format!("rom2rust-emulator-{port}.lock"))).ok()?;
        (file.try_lock().is_ok() && !taken(port) && !taken(port + 1)).then_some((port, file))
    }).ok_or_else(|| "No free place for another emulator.".into())
}

/// One test at a time on this PC: two emulators have used up its memory. The other one waits here, for as long as it takes.
fn turn(file: &Path) -> Res<std::fs::File> {
    let lock = std::fs::File::create(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if lock.try_lock().is_err() {
        println!("Another emulator test is running. This one waits until it is over.");
        lock.lock().map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(lock)
}

/// What an emulator needs on this PC, in GB: memory that is free, and what Windows can still promise to programs.
/// It takes almost 7 of the second. With less than twice that, the emulator froze and other programs crashed.
const NEEDS: [f64; 2] = [5.0, 14.0];
/// Waits for that. Without it other programs of the user would fail, so then nothing is started.
fn room(mut free: impl FnMut() -> [f64; 2], patience: Duration, pause: Duration) -> Res<()> {
    let begun = Instant::now();
    loop {
        let now = free();
        if now[0] >= NEEDS[0] && now[1] >= NEEDS[1] { return Ok(()) }
        if begun.elapsed() >= patience { return Err(format!("NOT TESTED: the emulator needs {} GB of free memory and {} GB that Windows can still give out. There are {:.1} and {:.1}. Close other programs and start the test again.", NEEDS[0], NEEDS[1], now[0], now[1])) }
        if begun.elapsed() < pause { println!("Waiting for memory: {:.1} GB are free and Windows can still give out {:.1}. The emulator needs {} and {}.", now[0], now[1], NEEDS[0], NEEDS[1]) }
        sleep(pause);
    }
}

/// The first of the names, unless one is asked for.
pub fn choose(list: &str, wanted: Option<&str>) -> Res<String> {
    let names: Vec<&str> = list.lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains(char::is_whitespace) && !l.contains('|')).collect();
    match wanted {
        Some(w) if names.contains(&w) => Ok(w.into()),
        Some(w) => Err(format!("There is no virtual device {w}. There are: {}", names.join(", "))),
        None => names.first().map(|n| (*n).into()).ok_or_else(|| "NOT TESTED: there is no virtual device. Make one in Android Studio's Device Manager, with an x86_64 image.".into()),
    }
}

impl Device {
    /// Starts it and waits until Android is ready. It keeps nothing: the virtual device is the same afterwards.
    pub fn start(sdk: &Path, wanted: Option<&str>, screen: &str, folder: &Path) -> Res<Device> {
        let (emulator, adb) = (sdk.join("emulator/emulator.exe"), sdk.join("platform-tools/adb.exe"));
        for (tool, name) in [(&emulator, "Android Emulator"), (&adb, "Android SDK Platform-Tools")] {
            if !tool.is_file() { return Err(format!("NOT TESTED: {} is missing. Install \"{name}\" in Android Studio's SDK Manager.", tool.display())) }
        }
        let avd = choose(&leash::output(&cmd![&emulator, "-list-avds"], folder, 60)?.text, wanted)?;
        let turn = turn(&std::env::temp_dir().join("rom2rust-android-test.lock"))?;
        room(|| { let free = crate::batch::free_memory(); [free, crate::batch::free_promise()] }, Duration::from_secs(1800), Duration::from_secs(15))?;
        let log = |name: &str| std::fs::File::create(folder.join(name)).map_err(|e| e.to_string());
        // Somebody's server stays as it is. Without one, ours runs until the test is over.
        let server = if taken(5037) { None } else {
            let s = Beside::start(&adb, cmd!["nodaemon", "server"], log("adb.log")?);
            let end = Instant::now() + Duration::from_secs(20);
            while !taken(5037) && Instant::now() < end { sleep(Duration::from_millis(200)) }
            Some(s)
        };
        let (port, place) = place()?;
        println!("Emulator: {avd}, without a window, as emulator-{port}");
        let args = cmd!["-avd", &avd, "-port", port.to_string(), "-no-window", "-read-only", "-no-snapshot", "-no-boot-anim", "-no-audio", "-gpu", "host", "-cores", "4"];
        let device = Device { adb, serial: format!("emulator-{port}"), folder: folder.into(), emulator: Some(Beside::start(&emulator, args, log("emulator.log")?)), _server: server, _place: place, _turn: turn };
        let end = Instant::now() + Duration::from_secs(300);
        while device.shell("getprop sys.boot_completed; pm path android").map(|t| t.starts_with('1') && t.contains("package:")) != Ok(true) {
            if !device.emulator.as_ref().unwrap().runs() {
                let text = std::fs::read_to_string(folder.join("emulator.log")).unwrap_or_default();
                return Err(format!("The emulator ended while it started. {}", tail(text.trim(), 600)));
            }
            if Instant::now() > end { return Err("Android was not ready in the emulator after five minutes.".into()) }
            sleep(Duration::from_secs(1));
        }
        // No help text and no window about a slow Android over the picture (the log still tells), no sleep, and always the same screen.
        device.shell(&format!("settings put secure immersive_mode_confirmations confirmed; settings put global hide_error_dialogs 1; svc power stayon true; wm size {screen}; logcat -G 16M; input keyevent 82"))?;
        Ok(device)
    }

    fn run(&self, args: Vec<std::ffi::OsString>, seconds: u64) -> Res<Vec<u8>> {
        let mut tries = 0;
        let done = loop {
            match Program::new(&self.adb).args(["-s", &self.serial]).args(&args).out(Out::Kept).at_most(Duration::from_secs(seconds)).run() {
                Ok(done) => break done,
                Err(Problem::TooSlow) => return Err(format!("The emulator did not answer for {seconds} seconds.")),
                // Windows has no room for one more program (error 1450, 1455 or 8). Nothing was done yet, so the same is asked again.
                Err(Problem::Other(e)) if tries < 30 && matches!(e.raw_os_error(), Some(8 | 1450 | 1455)) => { tries += 1; sleep(Duration::from_secs(2)) }
                Err(e) => return Err(format!("adb: {e}")),
            }
        };
        if done.code != 0 { return Err(format!("adb {}: {}{}", args[0].display(), leash::lines(&done.err).trim(), head(leash::lines(&done.out).trim(), 600))) }
        Ok(done.out)
    }

    pub fn shell(&self, command: &str) -> Res<String> { self.run(cmd!["shell", command], PATIENCE).map(|o| leash::lines(&o).trim().to_owned()) }
    pub fn install(&self, apk: &Path) -> Res<()> { self.run(cmd!["install", "-r", "-t", apk], 300).map(drop) }
    pub fn screenshot(&self, to: &Path) -> Res<()> { std::fs::write(to, self.run(cmd!["exec-out", "screencap", "-p"], PATIENCE)?).map_err(|e| e.to_string()) }
    /// Width and height of the screen as it is now. Android may still turn it while an app starts, so it has to stay the same for a second.
    /// The app's own note is no help: it can be from before its window had a size.
    pub fn size(&self) -> Res<[f32; 2]> {
        let mut before = None;
        for _ in 0..20 {
            let now = png_size(&self.run(cmd!["exec-out", "screencap", "-p"], PATIENCE)?);
            if now.is_some() && now == before { return Ok(now.unwrap()) }
            before = now;
            sleep(Duration::from_secs(1));
        }
        Err("The size of the emulator's screen does not stay the same.".into())
    }
    pub fn log(&self) -> Res<String> { self.run(cmd!["logcat", "-d", "-b", "main,system,crash", "-v", "threadtime"], PATIENCE).map(|o| leash::lines(&o)) }

    /// The bytes of one of the app's own files. Empty when it is not there.
    pub fn file(&self, package: &str, path: &str) -> Res<Vec<u8>> { self.run(cmd!["exec-out", format!("run-as {package} cat {path} 2>/dev/null || true")], PATIENCE) }

    /// Puts one of the app's own files in its place, as the app itself would have written it.
    pub fn put(&self, package: &str, path: &str, data: &[u8]) -> Res<()> {
        let here = self.folder.join("put.bin");
        std::fs::write(&here, data).map_err(|e| e.to_string())?;
        self.run(cmd!["push", &here, "/data/local/tmp/rom2rust-put.bin"], PATIENCE)?;
        let folder = path.rsplit_once('/').map_or(".", |p| p.0);
        self.shell(&format!("chmod 644 /data/local/tmp/rom2rust-put.bin; run-as {package} mkdir -p {folder}; run-as {package} cp /data/local/tmp/rom2rust-put.bin {path}"))?;
        let _ = std::fs::remove_file(&here);
        if self.file(package, path)? == data { Ok(()) } else { Err(format!("{path} did not get into the app.")) }
    }

    /// Starts the app with orders for the test: texts/emulator_test.rs reads them.
    pub fn launch(&self, package: &str, activity: &str, orders: &str) -> Res<()> {
        let here = self.folder.join("run.txt");
        std::fs::write(&here, orders).map_err(|e| e.to_string())?;
        self.shell(&format!("am force-stop {package}; logcat -c -b main,system,crash; run-as {package} rm -rf {FOLDER}; run-as {package} mkdir -p {FOLDER}"))?;
        self.run(cmd!["push", &here, "/data/local/tmp/rom2rust-run.txt"], PATIENCE)?;
        self.shell(&format!("chmod 644 /data/local/tmp/rom2rust-run.txt; run-as {package} cp /data/local/tmp/rom2rust-run.txt {FOLDER}/run.txt"))?;
        if self.file(package, &format!("{FOLDER}/run.txt"))? != orders.as_bytes() { return Err("The orders for the test did not get into the app.".into()) }
        self.front(package, activity)
    }
    pub fn front(&self, package: &str, activity: &str) -> Res<()> {
        let said = self.shell(&format!("am start -W -n {package}/{activity}"))?;
        if said.contains("Error") { Err(said) } else { Ok(()) }
    }
    pub fn process(&self, package: &str) -> Res<String> { self.shell(&format!("pidof {package} || true")) }
    pub fn events(&self, package: &str) -> Res<Events> { self.file(package, &format!("{FOLDER}/events.tsv")).map(|b| Events::parse(&leash::lines(&b))) }

    /// Waits for something in the app's notes. It gives up when the app is gone, was started again, or shows no progress for a long time.
    pub fn wait(&self, package: &str, wanted: impl Fn(&Events) -> bool) -> Res<Events> {
        let (mut last, mut since, mut seen) = (0, Instant::now(), false);
        loop {
            let events = self.events(package)?;
            let now = format!("at frame {}", events.frame());
            if let Some(why) = events.0.iter().find(|e| e[0] == "refused") { return Err(format!("The app refused the test: {}", why[1..].join(" "))) }
            if events.count("started") > 1 { return Err(format!("Android had to start the app again, {now}.")) }
            if wanted(&events) { return Ok(events) }
            // On a slow device the new process has no name yet: only one that was there can be gone.
            let there = !self.process(package)?.is_empty();
            seen |= there || events.count("started") > 0;
            if seen && !there { return Err(format!("The app ended by itself {now}.")) }
            if events.0.len() != last { (last, since) = (events.0.len(), Instant::now()) }
            if since.elapsed() > Duration::from_secs(PATIENCE) { return Err(format!("The app made no progress for {PATIENCE} seconds, {now}.")) }
            sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.run(cmd!["emu", "kill"], 20);
        let end = Instant::now() + Duration::from_secs(20);
        while self.emulator.as_ref().is_some_and(Beside::runs) && Instant::now() < end { sleep(Duration::from_millis(200)) }
        self.emulator = None; // and if it did not listen, Windows ends it
    }
}

/// The app's notes in events.tsv: one word for what happened, and its values.
#[derive(Clone, Debug, Default)]
pub struct Events(pub Vec<Vec<String>>);
impl Events {
    pub fn parse(text: &str) -> Events { Events(text.lines().filter(|l| !l.is_empty()).map(|l| l.split('\t').map(str::to_owned).collect()).collect()) }
    pub fn count(&self, what: &str) -> usize { self.0.iter().filter(|e| e[0] == what).count() }
    pub fn last(&self, what: &str) -> Option<&Vec<String>> { self.0.iter().rfind(|e| e[0] == what) }
    /// Whether the app paused once more than in `before`. On a busy PC, Android can pause an app while it is still starting it.
    pub fn paused_since(&self, before: &Events) -> bool { self.count("pause") > before.count("pause") }
    /// The last frame that it told.
    pub fn frame(&self) -> u32 { self.0.iter().filter(|e| ["at", "pause", "done"].contains(&e[0].as_str())).filter_map(|e| e.get(1)?.parse().ok()).max().unwrap_or(0) }
}

fn png_size(png: &[u8]) -> Option<[f32; 2]> {
    let part = |i: usize| Some(u32::from_be_bytes(png.get(i..i + 4)?.try_into().ok()?) as f32);
    if png.starts_with(b"\x89PNG") { Some([part(16)?, part(20)?]) } else { None }
}

/// A place on the touch screen, and what the game must get from it.
#[derive(Clone, Debug, PartialEq)]
pub struct Tap { pub name: String, pub from: [f32; 2], pub to: [f32; 2], pub wants: Wants }
#[derive(Clone, Debug, PartialEq)]
pub enum Wants { Bits(u32), Right, Menu }

/// The quick menu's button of game_base. No console has this bit.
const MENU: u32 = 1 << 31;

/// Where the on-screen controls are on this display: as `Touch::circle` in game_base has it.
pub fn taps(events: &Events, [w, h]: [f32; 2]) -> Vec<Tap> {
    let mut out = vec![];
    for e in events.0.iter().filter(|e| e[0] == "control" && e.len() == 11) {
        let bits = |i: usize| e[i].parse::<u32>().unwrap_or(0);
        let part = |i: usize| e[i].parse::<f32>().unwrap_or(0.0) * w.min(h);
        let (x, y, r) = (part(8), part(9), part(10));
        let m = match e[7].as_str() { "TopLeft" => [x, y], "TopRight" => [w - x, y], "BottomLeft" => [x, h - y], "BottomRight" => [w - x, h - y], _ => [w / 2.0 + x, h - y] };
        let tap = |name: String, to: [f32; 2], wants| Tap { name, from: if wants == Wants::Right { m } else { to }, to, wants };
        match e[2].as_str() {
            "button" => out.push(tap(e[1].clone(), m, if bits(3) == MENU { Wants::Menu } else { Wants::Bits(bits(3)) })),
            "dpad" => for (i, name, x, y) in [(3, "up", 0.0, -0.7), (4, "down", 0.0, 0.7), (5, "left", -0.7, 0.0), (6, "right", 0.7, 0.0)] {
                out.push(tap(format!("{} {name}", e[1]), [m[0] + x * r, m[1] + y * r], Wants::Bits(bits(i))));
            },
            // Well past the edge: a busy PC misses the last moment before the finger leaves.
            _ => out.push(tap(e[1].clone(), [m[0] + 2.0 * r, m[1]], Wants::Right)),
        }
    }
    out.sort_by_key(|t| t.wants == Wants::Menu); // last: the game rests while the menu is open
    out
}

/// What the game got after the first `before` notes. None: it is not over yet.
pub fn got(events: &Events, before: usize, wants: &Wants) -> Option<bool> {
    let held: Vec<(u32, f32)> = events.0.iter().skip(before).filter(|e| e[0] == "held" && e.len() == 5).map(|e| (e[2].parse().unwrap_or(0), e[3].parse().unwrap_or(0.0))).collect();
    let (last, during) = held.split_last()?;
    if *last != (0, 0.0) || during.is_empty() { return None }
    Some(match wants {
        Wants::Bits(b) => during.iter().all(|d| d.0 == *b),
        Wants::Right => during.iter().all(|d| d.0 == 0) && during.iter().any(|d| d.1 > 0.9),
        Wants::Menu => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_is_chosen_by_name() {
        let list = "INFO    | Storing crashdata in: C:\\x\nOne_API_37\nTwo\n";
        assert_eq!((choose(list, None), choose(list, Some("Two"))), (Ok("One_API_37".into()), Ok("Two".into())));
        assert!(choose(list, Some("Three")).unwrap_err().contains("One_API_37, Two") && choose("", None).is_err());
    }

    #[test]
    fn two_tests_never_get_the_same_emulator() {
        let (first, second) = (place().unwrap(), place().unwrap());
        assert!(first.0 != second.0 && first.0 % 2 == 0);
    }

    #[test]
    fn the_second_test_waits_for_the_first() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("turn.lock");
        let first = turn(&file).unwrap();
        thread::scope(|s| {
            let second = s.spawn(|| turn(&file).unwrap());
            sleep(Duration::from_millis(300));
            assert!(!second.is_finished());
            drop(first);
            second.join().unwrap();
        });
    }

    #[test]
    fn without_memory_nothing_is_started() {
        let mut rows = [[1.0, 30.0], [20.0, 9.0], [6.0, 15.0]].into_iter();
        assert_eq!(room(|| rows.next().unwrap(), Duration::from_secs(60), Duration::ZERO), Ok(()));
        assert!(rows.next().is_none());
        assert!(room(|| [2.0, 30.0], Duration::ZERO, Duration::ZERO).unwrap_err().starts_with("NOT TESTED"));
    }

    #[test]
    fn a_screenshot_tells_the_screens_size() {
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".as_slice(), &1920u32.to_be_bytes(), &1080u32.to_be_bytes()].concat();
        assert_eq!((png_size(&png), png_size(&png[..20]), png_size(b"")), (Some([1920.0, 1080.0]), None, None));
    }

    #[test]
    fn touches_land_on_the_controls() {
        let events = Events::parse("started\ncontrol\tMENU\tbutton\t2147483648\t0\t0\t0\tBottom\t0\t0.08\t0.055\ncontrol\tD-pad\tdpad\t64\t128\t32\t16\tBottomLeft\t0.27\t0.32\t0.2\ncontrol\tA\tbutton\t1\t0\t0\t0\tBottomRight\t0.16\t0.4\t0.1\ncontrol\tstick\tstick\t0\t0\t0\t0\tTopLeft\t0.2\t0.2\t0.1\n");
        let taps = taps(&events, [1920.0, 1080.0]);
        assert_eq!(taps.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["D-pad up", "D-pad down", "D-pad left", "D-pad right", "A", "stick", "MENU"]);
        assert!((taps[4].to[0] - (1920.0 - 172.8)).abs() < 0.01 && (taps[4].to[1] - 648.0).abs() < 0.01 && taps[4].wants == Wants::Bits(1));
        assert!(taps[0].to[1] < taps[1].to[1] && taps[0].wants == Wants::Bits(64) && taps[6].wants == Wants::Menu);
        assert!(taps[5].to[0] > taps[5].from[0]);
    }

    #[test]
    fn a_press_must_arrive_alone_and_end() {
        let notes = |t: &str| Events::parse(&format!("held\t1\t1\t0.00\t0.00\n{t}"));
        let a = Wants::Bits(8);
        assert_eq!(got(&notes(""), 1, &a), None);
        assert_eq!(got(&notes("held\t5\t8\t0.00\t0.00\n"), 1, &a), None); // still held
        assert_eq!(got(&notes("held\t5\t8\t0.00\t0.00\nheld\t9\t0\t0.00\t0.00\n"), 1, &a), Some(true));
        assert_eq!(got(&notes("held\t5\t9\t0.00\t0.00\nheld\t9\t0\t0.00\t0.00\n"), 1, &a), Some(false));
        assert_eq!(got(&notes("held\t5\t0\t0.95\t0.00\nheld\t9\t0\t0.00\t0.00\n"), 1, &Wants::Right), Some(true));
    }

    #[test]
    fn notes_tell_the_last_frame() {
        let e = Events::parse("started\nat\t30\npause\t37\n");
        assert_eq!((e.frame(), e.count("started"), e.last("pause").map(|p| p[1].as_str())), (37, 1, Some("37")));
    }
}
