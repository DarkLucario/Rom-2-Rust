//! Only in the test build that `rom2rust android-test` makes in a folder of its own. The app for players does not have this file.
//!
//! It stands between the app and the game: buttons come from a script by the game's own frame number, and the pictures that the game
//! draws are written down. How fast the device is changes nothing. Without files/emulator-test/run.txt the app plays as always.
use crate::{base::{saves::Saves, touch::Kind, Game, Input, Io, Setup}, gamepad::Button};
use std::{fmt::Display, fs::{self, File, OpenOptions}, io::{BufWriter, Write}, path::PathBuf, sync::OnceLock, time::Instant};

static FOLDER: OnceLock<PathBuf> = OnceLock::new();
/// Before the game starts: where the app keeps its files.
pub fn begin(files: Option<PathBuf>) { let _ = FOLDER.set(files.unwrap_or_default().join("emulator-test")); }

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Held { bits: u32, touch: Option<[u16; 2]>, stick: [f32; 2] }

/// What run.txt asks for: `watch`, or `frames N`, `at 60,600` and the lines of the script.
#[derive(Debug, Default, PartialEq)]
struct Plan { watch: bool, frames: u32, at: Vec<u32>, script: Vec<(u32, Held)> }
impl Plan {
    fn read(text: &str, name: impl Fn(&str) -> Option<u32>) -> Result<Self, String> {
        let mut plan = Self::default();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (first, rest) = line.split_once(' ').unwrap_or((line, ""));
            let number = |t: &str| t.parse::<u32>().map_err(|_| format!("not a number in the script: {line}"));
            match first {
                "watch" => plan.watch = true,
                "frames" => plan.frames = number(rest)?,
                "at" => plan.at = rest.split(',').filter(|x| !x.is_empty()).map(number).collect::<Result<_, _>>()?,
                _ => {
                    let mut held = Held::default();
                    for part in rest.split('+').filter(|p| *p != "-") {
                        let pair = |t: &str| t.split_once(',').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))).ok_or(format!("not a place in the script: {line}"));
                        if let Some(at) = part.strip_prefix("TOUCH:") { let (x, y) = pair(at)?; held.touch = Some([x as u16, y as u16]) }
                        else if let Some(at) = part.strip_prefix("STICK:") { let (x, y) = pair(at)?; held.stick = [x, y] }
                        else { held.bits |= name(part).ok_or(format!("this app has no button {part}"))? }
                    }
                    plan.script.push((number(first)?, held));
                }
            }
        }
        if plan.watch || plan.frames > 0 { Ok(plan) } else { Err("the script has no length".into()) }
    }
    fn held(&self, frame: u32) -> Held { self.script[..self.script.partition_point(|s| s.0 <= frame)].last().map_or(Held::default(), |s| s.1) }
}

/// The same names as in the button scripts of the emulators in headless/.
fn button(setup: &Setup, name: &str) -> Option<u32> {
    let cross = [("UP", Button::Up), ("DOWN", Button::Down), ("LEFT", Button::Left), ("RIGHT", Button::Right)];
    setup.buttons.iter().find(|b| b.0 == name).map(|b| b.1).or_else(|| cross.iter().find(|c| c.0 == name).map(|c| setup.profile.bound(c.1))).filter(|bits| *bits != 0)
}

fn hash(bytes: impl Iterator<Item = u8>) -> u64 { bytes.fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3)) }

/// Of the part that the original's screen has: the middle, when the app shows more at the sides. Once with 15 bits for a colour, once with R, G and B.
fn hashes(pixels: &[u32], width: usize, original: usize) -> [u64; 2] {
    let side = width.saturating_sub(original) / 2;
    let middle = || pixels.chunks(width.max(1)).flat_map(move |line| line.iter().skip(side).take(original));
    [hash(middle().flat_map(|p| ((p >> 3 & 31 | p >> 6 & 0x3E0 | p >> 9 & 0x7C00) as u16).to_le_bytes())), hash(middle().flat_map(|p| { let [r, g, b, _] = p.to_le_bytes(); [r, g, b] }))]
}

/// A run that writes down what happens.
struct Run { folder: PathBuf, plan: Plan, events: File, list: BufWriter<File>, sound: BufWriter<File>, frame: u32, last: Held, loudest: u16, width: usize }
impl Run {
    /// None: play as always.
    fn start(setup: &Setup) -> Option<Self> {
        let folder = FOLDER.get()?.clone();
        let text = fs::read_to_string(folder.join("run.txt")).ok()?;
        let events = folder.join("events.tsv");
        let again = events.exists();
        let mut events = OpenOptions::new().create(true).append(true).open(events).expect("events.tsv");
        writeln!(events, "started").ok()?;
        if again { return None } // Android has started the app a second time. The first run's files stay as they are.
        for c in &setup.touch {
            let (label, kind) = match c.kind {
                Kind::Button { bits, label } => (label, format!("button\t{bits}\t0\t0\t0")),
                Kind::Dpad { up, down, left, right } => ("D-pad", format!("dpad\t{up}\t{down}\t{left}\t{right}")),
                Kind::Stick => ("stick", "stick\t0\t0\t0\t0".into()),
            };
            writeln!(events, "control\t{label}\t{kind}\t{:?}\t{}\t{}\t{}", c.corner, c.x, c.y, c.r).ok()?;
        }
        let plan = match Plan::read(&text, |name| button(setup, name)) { Ok(plan) => plan, Err(why) => { writeln!(events, "refused\t{why}").ok()?; return None } };
        let mut list = BufWriter::new(File::create(folder.join("frames.tsv")).expect("frames.tsv"));
        writeln!(list, "frame\tkeys\tpicture\trgb\tmicroseconds").ok()?;
        let sound = BufWriter::new(File::create(folder.join("sound.raw")).expect("sound.raw"));
        Some(Self { folder, plan, events, list, sound, frame: 0, last: Held::default(), loudest: 0, width: setup.width })
    }
    fn say(&mut self, what: impl Display) { let _ = writeln!(self.events, "{what}"); }

    fn frame<G: Game>(&mut self, game: &mut G, io: &mut Io) {
        if self.plan.watch {
            self.frame += 1;
            let now = Held { bits: io.input.held, touch: io.input.touch, stick: io.input.stick };
            if now != self.last {
                let [x, y] = now.stick;
                self.say(format!("held\t{}\t{}\t{x:.2}\t{y:.2}", self.frame, now.bits));
                self.last = now;
            }
            if self.frame % 10 == 0 { self.say(format!("at\t{}", self.frame)) }
            return game.frame(io);
        }
        if self.frame >= self.plan.frames { io.sound.resize(io.samples * 2, 0); return } // the game rests at the script's end
        let (n, now) = (self.frame + 1, self.plan.held(self.frame + 1));
        io.input = Input { held: now.bits, pressed: now.bits & !self.last.bits, stick: now.stick, touch: now.touch };
        io.speed = 1;
        io.back = false;
        let begin = Instant::now();
        game.frame(io);
        let took = begin.elapsed().as_micros();
        (self.frame, self.last) = (n, now);
        self.loudest = io.sound.iter().fold(self.loudest, |l, s| l.max(s.unsigned_abs()));
        // As the game gave it, before the app changes its speed for the device.
        let mut heard = Vec::with_capacity(io.sound.len() * 2);
        for s in io.sound.iter() { heard.extend(s.to_le_bytes()) }
        if let Err(e) = self.sound.write_all(&heard) { self.say(format!("refused\tno sound of frame {n}: {e}")) }
        let (width, height) = (io.screen.width, io.screen.height);
        let [five, rgb] = hashes(&io.screen.pixels, width, self.width);
        let _ = writeln!(self.list, "{n}\t{}\t{five:016x}\t{rgb:016x}\t{took}", now.bits);
        if self.plan.at.contains(&n) {
            let mut all = [(width as u32).to_le_bytes(), (height as u32).to_le_bytes()].concat();
            all.extend(io.screen.pixels.iter().flat_map(|p| p.to_le_bytes()));
            if let Err(e) = fs::write(self.folder.join(format!("{n:06}.raw")), all) { self.say(format!("refused\tno picture of frame {n}: {e}")) }
        }
        let done = n == self.plan.frames;
        if done || n % 10 == 0 { let _ = (self.list.flush(), self.sound.flush()); self.say(format!("at\t{n}")) }
        if done { self.say(format!("done\t{n}\t{}", self.loudest)) }
    }
}

pub struct Tested<G> { game: G, run: Option<Run> }
impl<G: Game> Game for Tested<G> {
    fn setup() -> Setup { G::setup() }
    fn new(saves: &Saves) -> Self { Self { run: Run::start(&G::setup()), game: G::new(saves) } }
    fn music() -> Option<fn(&mut Vec<i16>)> { G::music() }
    fn frame(&mut self, io: &mut Io) { match &mut self.run { Some(run) => run.frame(&mut self.game, io), None => self.game.frame(io) } }
    fn rows(&self) -> Vec<crate::base::menu::Row> { self.game.rows() }
    fn choose(&mut self, key: &str, value: usize, saves: &Saves) -> Result<(), &'static str> { self.game.choose(key, value, saves) }
    fn goes_back(&self) -> bool { self.game.goes_back() }
    fn pause(&mut self, saves: &Saves) {
        self.game.pause(saves);
        if let Some(run) = &mut self.run { let _ = run.list.flush(); let n = run.frame; run.say(format!("pause\t{n}")) }
    }
}
