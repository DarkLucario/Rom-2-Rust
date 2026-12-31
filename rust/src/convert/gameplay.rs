//! Ordered replay against the original. A named scene requires a reference frame,
//! never a guessed delay or a percentage of completed cards.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{BufReader, Read};

const STAGES: [&str; 7] = [
    "boot", "title", "menu", "new_game", "gameplay", "save", "ending",
];
const BUTTONS: [&str; 10] = [
    "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L",
];
const BANKS: [&str; 6] = ["ewram", "iwram", "io", "palette", "vram", "oam"];

#[derive(Clone, Debug)]
struct Point {
    frame: usize,
    hash: Option<u64>,
}
struct Route {
    frames: usize,
    points: [Option<Point>; 7],
    reload: Option<Point>,
    keys: String,
    resume: String,
    identity: String,
}

fn script(text: &str, frames: usize) -> Res<String> {
    let mut last = 0;
    let mut out = String::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let row: Vec<_> = line.split_whitespace().collect();
        let n = row[0].parse::<usize>().unwrap_or(0);
        if row.len() != 2
            || n <= last
            || n > frames
            || (row[1] != "-" && !row[1].split('+').all(|b| BUTTONS.contains(&b)))
        {
            return Err(format!("Invalid or unordered controller input: {line}"));
        }
        last = n;
        out += &format!("{n} {}\n", row[1]);
    }
    Ok(out)
}

pub(super) fn analysis_route(p: &Places) -> Res<Value> {
    let route = Route::load(p)?;
    Ok(json!({"frames":route.frames,"keys":route.keys,"identity":route.identity}))
}

impl Route {
    fn load(p: &Places) -> Res<Self> {
        let file = p.folder.join("gameplay.json");
        let route = if file.exists() {
            cards::read_json(&file)?
        } else {
            json!({})
        };
        let fields = route.as_object().ok_or("gameplay.json must be an object")?;
        for key in fields.keys() {
            if !STAGES.contains(&key.as_str())
                && !["frames", "reload", "input", "resume"].contains(&key.as_str())
            {
                return Err(format!("Unknown gameplay field {key}"));
            }
        }
        let frames = if fields.contains_key("frames") {
            route["frames"].as_u64().unwrap_or(0) as usize
        } else {
            3000
        };
        if !(1..=1_900_000).contains(&frames) {
            return Err("Invalid replay length".into());
        }
        let point = |name: &str| -> Res<Option<Point>> {
            let Some(value) = fields.get(name) else {
                return Ok(None);
            };
            let invalid = || format!("{name} needs [frame, \"16-digit reference picture hash\"]");
            let a = value
                .as_array()
                .filter(|v| v.len() == 2)
                .ok_or_else(invalid)?;
            let frame = a[0]
                .as_u64()
                .filter(|n| (1..=1_900_000).contains(n))
                .ok_or_else(invalid)? as usize;
            let hash = a[1]
                .as_str()
                .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(invalid)?;
            Ok(Some(Point {
                frame,
                hash: Some(u64::from_str_radix(hash, 16).map_err(|_| invalid())?),
            }))
        };
        let mut points = std::array::from_fn(|_| None);
        let mut last = 0;
        for (i, name) in STAGES.iter().enumerate() {
            points[i] = point(name)?;
            if i == 0 && points[i].is_none() {
                points[i] = Some(Point {
                    frame: 1,
                    hash: None,
                })
            }
            if let Some(x) = &points[i] {
                if x.frame <= last || x.frame > frames {
                    return Err(format!("Out of order or out of range: {name}"));
                }
                last = x.frame;
            }
        }
        let reload = point("reload")?;
        if reload.is_some() != points[5].is_some() {
            return Err("Save and reload need both reference checkpoints".into());
        }
        let input = |k: &str, n| {
            script(
                match fields.get(k) {
                    Some(v) => v.as_str().ok_or("Controller script must be a string")?,
                    None => "",
                },
                n,
            )
        };
        let keys = input("input", frames)?;
        let resume = input("resume", reload.as_ref().map_or(0, |r| r.frame))?;
        let mut h = Sha256::new();
        h.update(fs::read(&p.rom).map_err(|e| e.to_string())?);
        h.update(route.to_string());
        Ok(Self {
            frames,
            points,
            reload,
            keys,
            resume,
            identity: crate::bytes::hex(&h.finalize()),
        })
    }
}

#[derive(Default)]
struct Check {
    matched: usize,
    produced: usize,
    visual_matched: usize,
    visual_first: Option<usize>,
    pictures: Vec<u64>,
    inputs: Vec<usize>,
    first: Option<usize>,
    issues: Vec<String>,
    missing: Option<u32>,
    diagnostic: Option<Diagnostic>,
}
impl Check {
    fn fail(&mut self, frame: usize, message: String) {
        self.first = Some(self.first.map_or(frame, |n| n.min(frame)));
        self.issues.push(format!("Frame {frame}: {message}"));
    }
    fn passed(&self, n: usize) -> bool {
        self.matched >= n && self.first.is_none_or(|f| f > n)
    }
    fn matches(&self, p: &Point) -> bool {
        self.passed(p.frame)
            && p.hash
                .is_none_or(|h| self.pictures.get(p.frame - 1) == Some(&h))
    }
}

fn row(line: &str, n: usize) -> Option<(u16, u64, bool)> {
    let mut fields = line.split('\t');
    if fields.next()?.parse::<usize>().ok()? != n {
        return None;
    }
    let keys = fields.next()?.parse::<u16>().ok()?;
    let hash = fields.next()?;
    if hash.len() != 16 || keys > 1023 {
        return None;
    }
    let asked = match fields.next()? {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    if fields.next().is_some() {
        return None;
    }
    Some((keys, u64::from_str_radix(hash, 16).ok()?, asked))
}

/// A still menu is normal. Look for a persistent loss of both picture
/// changes and keypad reads while the same reference interval stays active.
fn stalled(original: &str, port: &str) -> Option<usize> {
    let mut previous = None;
    let (mut start, mut polls, mut changes) = (1, 0, 0);
    let mut last_ref = None;
    for (i, (left, right)) in original.lines().skip(1).zip(port.lines().skip(1)).enumerate() {
        let n = i + 1;
        let (a, reference, asked) = row(left, n)?;
        let (b, picture, read) = row(right, n)?;
        if a != b || read || previous != Some(picture) {
            start = n + usize::from(read || a != b);
            polls = 0;
            changes = 0;
        } else {
            polls += usize::from(asked);
            changes += usize::from(last_ref != Some(reference));
            if n >= start + 299 && polls >= 60 && changes >= 12 {
                return Some(start);
            }
        }
        previous = Some(picture);
        last_ref = Some(reference);
    }
    None
}

fn stall_message(original: &str, port: &str, played: &Path) -> Option<(usize, String)> {
    use std::io::BufRead;
    let frame = stalled(original, port)?;
    let calls = fs::File::open(played.join("calls.tsv")).ok()
        .and_then(|file| BufReader::new(file).lines().nth(frame - 1)?.ok())
        .unwrap_or_default();
    Some((frame, format!("Possible stall at frame {frame}. Picture and input polling stopped for 300 frames while the original stayed active. Recent calls (frame first) {}", calls.replace('\t', " → "))))
}

fn ordered(original: &str, port: &str, frames: usize) -> Check {
    let mut check = Check::default();
    let (mut a, mut b) = (original.lines(), port.lines());
    let header = Some("frame\tkeys\tpicture\tasked");
    if a.next() != header || b.next() != header {
        check.fail(1, "missing frame log or bad header".into());
        return check;
    }
    for n in 1..=frames {
        let expected = a.next().and_then(|s| row(s, n));
        let got = b.next().and_then(|s| row(s, n));
        if expected.is_none() || expected != got {
            check.fail(
                n,
                format!("expected (keys, picture, asked) {expected:016x?}, got {got:016x?}"),
            );
            return check;
        }
        let (keys, picture, asked) = expected.unwrap();
        if keys != 0 && asked {
            check.inputs.push(n)
        }
        check.pictures.push(picture);
        check.matched = n;
    }
    if a.next().is_some() || b.next().is_some() {
        check.fail(frames, "unexpected extra frames".into())
    }
    check
}

// Compare in bounded chunks even on a long route. A missing or truncated file is not a match.
fn difference(a: &Path, b: &Path, wav: bool) -> Res<Option<usize>> {
    let open = |path: &Path| {
        fs::File::open(path)
            .map(BufReader::new)
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let (mut left, mut right) = (open(a)?, open(b)?);
    if wav {
        for file in [&mut left, &mut right] {
            let mut header = [0; 44];
            file.read_exact(&mut header).map_err(|e| e.to_string())?;
            let len = u32::from_le_bytes(header[40..44].try_into().unwrap()) as u64;
            if &header[..4] != b"RIFF"
                || &header[8..16] != b"WAVEfmt "
                || &header[20..24] != [1, 0, 2, 0]
                || header[24..28] != 32768u32.to_le_bytes()
                || header[34..36] != 16u16.to_le_bytes()
                || &header[36..40] != b"data"
                || len == 0
                || len % 4 != 0
                || file.get_ref().metadata().map_err(|e| e.to_string())?.len() != len + 44
            {
                return Err("Invalid or incomplete stereo WAV".into());
            }
        }
    }
    use std::io::BufRead;
    let mut offset = 0;
    loop {
        let x = left.fill_buf().map_err(|e| e.to_string())?;
        let y = right.fill_buf().map_err(|e| e.to_string())?;
        let n = x.len().min(y.len());
        if n == 0 {
            return if x.len() != y.len() {
                Ok(Some(offset))
            } else if offset == 0 {
                Err("Empty comparison file".into())
            } else {
                Ok(None)
            };
        }
        if x[..n] != y[..n] {
            return Ok(Some(
                offset + x.iter().zip(y).position(|(a, b)| a != b).unwrap(),
            ));
        }
        left.consume(n);
        right.consume(n);
        offset += n;
    }
}

/// How many bytes of the fast memory differ only where the original's stack was (1), or where a function there has put registers aside (2). A port keeps
/// those in its own variables. Or the first byte that differs anywhere else. None: it is not known what the stack was. `headless/gba/watch.h` decides it, from
/// the original alone.
fn stack_only(a: &Path, b: &Path, n: usize) -> Option<Result<[usize; 2], usize>> {
    let (left, right) = (fs::read(a.join(format!("{n:06}.iwram.bin"))).ok()?, fs::read(b.join(format!("{n:06}.iwram.bin"))).ok()?);
    let kind = fs::read(a.join(format!("{n:06}.leftover.bin"))).ok()?;
    if left.len() != right.len() || left.len() != kind.len() { return None; }
    let mut count = [0; 2];
    for (at, kind) in kind.into_iter().enumerate().filter(|x| left[x.0] != right[x.0]) {
        match kind { 1 | 2 => count[kind as usize - 1] += 1, _ => return Some(Err(at)) }
    }
    Some(Ok(count))
}

fn checkpoint(check: &mut Check, a: &Path, b: &Path, n: usize, save: bool) {
    for bank in BANKS {
        let name = format!("{n:06}.{bank}.bin");
        match difference(&a.join(&name), &b.join(&name), false) {
            Ok(None) => (),
            Ok(Some(mut at)) => {
                let stack = (bank == "iwram").then(|| stack_only(a, b, n)).flatten();
                if let Some(Err(real)) = stack { at = real; }
                if let Some(Ok([left, aside])) = stack {
                    let bytes = |n: usize| if n == 1 { "1 byte".into() } else { format!("{n} bytes") };
                    check.issues.push(format!("Frame {n}: iwram differs only in the original's stack, which does not count as a failure: {} left below the stack pointer, {} of registers put aside", bytes(left), bytes(aside)));
                    continue;
                }
                use std::io::{Seek, SeekFrom};
                let byte = |dir: &Path| {
                    let mut value = [0u8];
                    let mut f = fs::File::open(dir.join(&name)).ok()?;
                    f.seek(SeekFrom::Start(at as u64)).ok()?;
                    f.read_exact(&mut value).ok()?;
                    Some(value[0])
                };
                let values = match (byte(a), byte(b)) {
                    (Some(x), Some(y)) => format!(" (original 0x{x:02x}, Rust 0x{y:02x})"),
                    _ => " (length mismatch)".into(),
                };
                check.fail(n, format!("{bank} first differs at byte 0x{at:x}{values}"));
            }
            Err(e) => check.fail(n, e),
        }
    }
    let file = format!("{n:06}.sav");
    let (left, right) = (a.join(&file), b.join(&file));
    if save || left.exists() {
        match difference(&left, &right, false) {
            Ok(None) if save && fs::read(&left).is_ok_and(|v| v.iter().all(|&x| x == 255)) => {
                check.fail(n, "save is still erased".into())
            }
            Ok(None) => (),
            Ok(Some(at)) => check.fail(n, format!("save first differs at byte 0x{at:x}")),
            Err(e) => check.fail(n, e),
        }
    } else if fs::read(&right).is_ok_and(|v| v.iter().any(|&x| x != 255)) {
        check.fail(n, "unexpected save data".into())
    }
}

fn missing_address(message: &str) -> Option<u32> {
    if let Some((_, tail)) = message.split_once("Unported interrupt callback at 0x") {
        return Some(u32::from_str_radix(tail.get(..8)?, 16).ok()? & !1);
    }
    let (_, tail) = message.split_once("The function at 0x")?;
    let (hex, _) = tail.split_once(" is not ported yet")?;
    Some(u32::from_str_radix(hex, 16).ok()? & !1)
}

// The PC and Rust caller are provenance, not part of the write itself.
// A trace never changes the verdict of the authoritative replay.
fn write_difference(a: &str, b: &str) -> Res<Value> {
    fn parse(line: &str) -> Res<Value> {
        let fields: Vec<_> = line.split_whitespace().collect();
        let mode = match fields.get(5) {
            Some(&mode) if matches!(mode, "arm" | "thumb" | "rust") && (6..=7).contains(&fields.len()) => Some(mode),
            None => None,
            _ => return Err("Invalid instruction mode".into()),
        };
        let cycle = fields.get(6).map(|s|s.parse::<u64>()).transpose().map_err(|e|e.to_string())?;
        let [f, pc, addr, w, v, ..] = fields[..] else {
            return Err("Malformed write trace".into());
        };
        let number = |s: &str| s.parse::<u32>().map_err(|e| e.to_string());
        let hex = |s: &str| u32::from_str_radix(s, 16).map_err(|e| e.to_string());
        Ok(
            json!({"cycle":cycle,"mode":mode,"frame":number(f)?,"site":hex(pc)?,"address":hex(addr)?,"width":number(w)?,"value":hex(v)?}),
        )
    }
    let (mut left, mut right) = (a.lines(), b.lines());
    for n in 1..=65536 {
        let x = left.next().map(parse).transpose()?;
        let y = right.next().map(parse).transpose()?;
        if x.is_none() && y.is_none() {
            return Ok(json!({"matched":n-1}));
        }
        let same = matches!((&x,&y),(Some(a),Some(b)) if ["address","width","value","frame"].iter().all(|k|a[*k]==b[*k]));
        if !same {
            return Ok(json!({"index":n,"original":x,"rust":y}));
        }
    }
    Ok(json!({"matched":65536,"truncated":true}))
}
fn describe_write(v: &Value) -> String {
    if v.is_null() {
        return "no corresponding write".into();
    }
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    format!(
        "frame {} at 0x{:08x} wrote 0x{:x} to 0x{:08x} ({} bytes)",
        n("frame"),
        n("site"),
        n("value"),
        n("address"),
        n("width")
    )
}
// Pure-Rust ARMv4T/Thumb decoder fallback when external objdump is unavailable.
fn decode_bytes(rom: &[u8], pc: u32, mode: &str) -> Option<String> {
    let base = pc & !0x01ff_ffff;
    let off = (pc - base) as usize;
    match mode {
        "arm" => {
            let word = u32::from_le_bytes(rom.get(off..off + 4)?.try_into().ok()?);
            Some(crate::armv4t::decode_arm(word, pc).disasm())
        }
        "thumb" => {
            let half = u16::from_le_bytes(rom.get(off..off + 2)?.try_into().ok()?);
            Some(crate::armv4t::decode_thumb(half, pc).disasm())
        }
        _ => None,
    }
}

// Decode only the actual instruction captured by mGBA. Never guess the
// instruction set from the alignment or execute the supplied cartridge.
pub(super) fn instruction(root: &Path, rom: &Path, pc: u32, mode: &str) -> Option<String> {
    let width = match mode {
        "arm" => 4,
        "thumb" => 2,
        _ => return None,
    };
    if !(0x08000000..0x0e000000).contains(&pc) || pc % width != 0 {
        return None;
    }
    let base = pc & !0x01ff_ffff;
    if u64::from(pc - base + width) > fs::metadata(rom).ok()?.len() {
        return None;
    }
    if let Some(tool) = crate::memory::arm_tool(root, "objdump") {
        let mut args = cmd![
            tool,
            "-D",
            "-b",
            "binary",
            "-m",
            "arm",
            "-EL",
            "--disassemble-zeroes",
            format!("--adjust-vma={base}"),
            format!("--start-address={pc}"),
            format!("--stop-address={}", pc + width)
        ];
        if mode == "thumb" {
            args.extend(cmd!["-M", "force-thumb"]);
        }
        args.push(rom.as_os_str().into());
        if let Ok(got) = crate::leash::output(&args, root, 5)
            && got.code == 0
            && let Some(line) = got.text.lines().find_map(|line| {
                let (addr, body) = line.trim().split_once(':')?;
                (u32::from_str_radix(addr, 16).ok()? == pc)
                    .then(|| body.split_whitespace().collect::<Vec<_>>().join(" "))
            })
        {
            return Some(line);
        }
    }
    decode_bytes(&fs::read(rom).ok()?, pc, mode)
}

fn store_prefix(left: &str, right: &str) -> usize {
    fn store(line: &str) -> Option<(&str, &str, &str)> {
        let mut fields = line.split_whitespace().skip(2);
        Some((fields.next()?, fields.next()?, fields.next()?))
    }
    left.lines()
        .zip(right.lines())
        .take(65536)
        .take_while(|(a, b)| matches!((store(a),store(b)),(Some(x),Some(y)) if x == y))
        .count()
}

fn picture_stats(left: &str, right: &str, frames: usize) -> Value {
    let (mut l, mut r) = (left.lines().skip(1), right.lines().skip(1));
    let (mut same, mut different, mut first, mut last) = (0, 0, None, None);
    for n in 1..=frames {
        let (Some(a), Some(b)) = (l.next(), r.next()) else {
            break;
        };
        if let (Some(x), Some(y)) = (row(a, n), row(b, n)) {
            if x.1 == y.1 {
                same += 1;
            } else {
                different += 1;
                first.get_or_insert(n);
                last = Some(n);
            }
        }
    }
    json!({"same":same,"different":different,"first":first,"last":last,"unavailable":frames-same-different})
}

/// Where the original's playback is kept between runs. None: its player is not there, and then the step says so.
/// `args` are those for the player. The files among them count with what is in them, and the folder for the results does not.
fn kept_original(root: &Path, p: &Places, folder: &Path, args: &[OsString]) -> Option<crate::emulate::kept::Kept> {
    let player = crate::emulate::emulator_for(root, &p.rom)?;
    let (mut files, mut options, mut rest) = (vec![player, p.rom.clone()], vec![], args.iter().skip(1));
    while let Some(x) = rest.next() {
        match x.to_str() {
            Some("--out") => drop(rest.next()),
            Some("--input" | "--save") => {
                options.push(x.clone());
                files.push(rest.next()?.into());
            }
            _ => options.push(x.clone()),
        }
    }
    let place = p.folder.join("replays").join("originals");
    debug_assert!(folder.starts_with(p.folder.join("replays")));
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    crate::emulate::kept::Kept::new(&place, &files, &options).ok()
}

fn replay(
    root: &Path,
    exe: &Path,
    p: &Places,
    folder: &Path,
    route: &Route,
    reload: bool,
    reference: Option<&Path>,
) -> Res<Check> {
    let (frames, keys, points) = if reload {
        let r = route.reload.as_ref().unwrap();
        (r.frame, &route.resume, vec![r])
    } else {
        (
            route.frames,
            &route.keys,
            route.points.iter().flatten().collect(),
        )
    };
    let (a, b) = (
        reference.unwrap_or(folder).join("original"),
        folder.join("played"),
    );
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let input = folder.join("keys.txt");
    write_text(&input, keys)?;
    let at = points
        .iter()
        .map(|x| x.frame)
        .chain([frames])
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let args = |dir: &Path, side: &str, count: usize, targets: &str| {
        let mut out = cmd![
            &p.rom,
            "--out",
            dir,
            "--frames",
            count.to_string(),
            "--at",
            targets,
            "--ram",
            "--input",
            &input
        ];
        if reload {
            let save = route.points[5].as_ref().unwrap().frame;
            out.extend(cmd![
                "--save",
                folder
                    .parent()
                    .unwrap()
                    .join(side)
                    .join(format!("{save:06}.sav"))
            ]);
        }
        out
    };
    let mut original = cmd!["emulate"];
    original.extend(args(&a, "original", frames, &at));
    original.extend(cmd!["--writes", "1", "--raw-sound"]);
    let mut kept_before = false;
    if reference.is_none() {
        let kept = kept_original(root, p, folder, &original[1..]);
        kept_before = kept.as_ref().is_some_and(|k| k.take(&a));
        if kept_before {
            println!("\n== Play the original\nPlayed before with the same ROM, buttons and player. Its files are used again.");
        } else {
            step(root, exe, "Play the original", original, &p.folder)?;
            if let Some(k) = kept
                && let Err(e) = k.put(&a)
            {
                eprintln!("The original's playback was not kept for the next time. {e}");
            }
        }
    }
    let mut port = cmd!["run", "--release", "--bin", "headless", "--"];
    port.extend(args(&b, "played", frames, &at));
    port.extend(cmd!["--writes", "1"]);
    let ran = step(root, Path::new("cargo"), "Play the port", port, &p.port);
    let (before, after) = (a.join("frames.tsv"), b.join("frames.tsv"));
    let left = any_text(&before)?;
    let right = any_text(&after).unwrap_or_default();
    let mut check = ordered(&left, &right, frames);
    if let Some((frame, message)) = stall_message(&left, &right, &b) {
        check.fail(frame, message);
    }
    let stats = picture_stats(&left, &right, frames);
    cards::write_whole(&folder.join("picture-comparison.json"), &stats.to_string())?;
    let mut description = format!(
        "Pictures at the same frame: {} matched, {} differed, {} unavailable.",
        stats["same"], stats["different"], stats["unavailable"]
    );
    if let (Some(first), Some(last)) = (stats["first"].as_u64(), stats["last"].as_u64()) {
        description.push_str(&format!(" First mismatch at {first}, last at {last}."));
    }
    check.issues.push(description);
    if kept_before {
        check.issues.push("The original was played in an earlier run with the same ROM, buttons, save and player. Its files are unchanged.".into());
    }
    let shown = pictures(&right);
    let expected = pictures(&left);
    let visual = expected
        .iter()
        .zip(&shown)
        .position(|(a, b)| a != b)
        .map(|i| i + 1);
    check.produced = shown.len();
    check.visual_matched = stats["same"].as_u64().unwrap_or(0) as usize;
    check.visual_first = stats["first"].as_u64().map(|n| n as usize);
    if let Some(n) = visual {
        check.issues.push(format!(
            "First different picture at frame {n}: original {}, port {}",
            expected[n - 1],
            shown[n - 1]
        ));
        if !a.join(format!("{n:06}.png")).is_file() || !b.join(format!("{n:06}.png")).is_file() {
            // Replay only up to the divergent frame, without retaining a PNG for every frame.
            let capture = |dir: &Path, side: &str| args(dir, side, n, &n.to_string());
            let mut source = cmd!["emulate"];
            source.extend(capture(&folder.join("difference-original"), "original"));
            let mut generated = cmd!["run", "--release", "--bin", "headless", "--"];
            generated.extend(capture(&folder.join("difference-played"), "played"));
            if let Err(e) = step(root, exe, "Play the original", source, &p.folder).and_then(|()| {
                step(
                    root,
                    Path::new("cargo"),
                    "Play the port",
                    generated,
                    &p.port,
                )
            }) {
                check
                    .issues
                    .push(format!("Could not capture both pictures: {e}"));
            }
        }
    }
    if let Err(e) = ran {
        check.missing = missing_address(&e);
        if check.missing.is_some() {
            let dir = folder.join("fallback");
            let mut command = cmd!["run", "--release", "--bin", "headless", "--"];
            command.extend(args(&dir, "played", frames, &at));
            command.extend(cmd!["--interp-fallback", "--writes", "1"]);
            check.diagnostic = Some(Diagnostic { command, dir, before, frames });
        }
        check.fail((shown.len() + 1).min(frames), e);
    }
    let (same, all) = alike(&shown, &expected);
    check.issues.push(format!("{} of {frames} frames produced. {same} of {all} distinct pictures also appear in the original.",shown.len()));
    for point in points {
        let n = point.frame;
        if n > shown.len() {
            continue;
        }
        if n <= check.matched && point.hash.is_some_and(|h| check.pictures[n - 1] != h) {
            check.fail(n, "reference scene hash changed".into())
        }
        checkpoint(
            &mut check,
            &a,
            &b,
            n,
            !reload && route.points[5].as_ref().is_some_and(|s| s.frame == n),
        );
    }
    if shown.len() == frames {
        if !points_to_check_end(route, reload, frames) {
            checkpoint(&mut check, &a, &b, frames, false);
        }
        match difference(&a.join("sound.wav"), &b.join("sound.wav"), true) {
            Ok(None) => (),
            Ok(Some(byte)) => {
                // The first picture starts partway into scanline 126.
                let elapsed = (byte / 4) as u64 / 2 * 1024;
                let frame = 1 + elapsed.saturating_sub(40999).div_ceil(280896) as usize;
                check.fail(
                    frame.min(frames),
                    format!("PCM difference at stereo sample {}, byte {byte}", byte / 4),
                )
            }
            Err(e) => check.fail(1, e),
        }
    }
    if let Some(n) = check.first {
        let trace = (|| -> Res<Value> {
            let original = any_text(&a.join("writes.tsv"))?;
            let port = any_text(&b.join("writes.tsv"))?;
            let mut diff = write_difference(&original, &port)?;
            // Compare peripheral writes independently. The two runtimes can
            // use different stack frames before they ever touch the display.
            let devices = |rows: &str| {
                rows.lines()
                    .filter(|line| {
                        line.split_whitespace()
                            .nth(2)
                            .and_then(|s| u32::from_str_radix(s, 16).ok())
                            .is_some_and(|a| matches!(a >> 24, 4..=7))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            diff["devices"] = write_difference(&devices(&original), &devices(&port))?;
            // Keep EWRAM separate from ABI-specific stack traffic. Count only
            // captured stores. A hit at the trace limit can truncate a frame.
            let ewram = |text: &str| {
                text.lines()
                    .filter(|line| {
                        line.split_whitespace()
                            .nth(2)
                            .is_some_and(|addr| addr.starts_with("02"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let (l, r) = (ewram(&original), ewram(&port));
            diff["ewram"] = write_difference(&l, &r)?;
            // Separate value/order divergence from crossing VBlank at
            // different points in the same stream. Never used to pass a replay.
            let prefix = store_prefix(&l,&r);
            diff["ewram_store_prefix"] = json!(prefix);
            let timed = l.lines().zip(r.lines()).take(prefix).enumerate().filter_map(|(i,(a,b))|{
                let cycles = |s:&str| s.split_whitespace().nth(6)?.parse::<u64>().ok();
                Some((i+1,cycles(a)?,cycles(b)?))
            });
            let mut samples = vec![];
            let mut first = None;
            for (i,a,b) in timed {
                if a != b && first.is_none() { first = Some(i); }
                if i <= 16 || i == prefix || i.is_power_of_two() || first == Some(i) {
                    samples.push(json!({"store":i,"original":a,"rust":b}));
                }
            }
            diff["cycles"] = json!({"first_difference":first,"samples":samples});
            diff["trace_limit_reached"] =
                json!(original.lines().count() >= 65536 || port.lines().count() >= 65536);
            for (name, rows) in [("original", &l), ("rust", &r)] {
                diff["frame_one_ewram_writes"][name] =
                    json!(rows.lines().take_while(|x| x.starts_with("1\t")).count());
            }
            for key in ["cpu", "devices", "ewram"] {
                let record = if key == "cpu" {
                    &mut diff
                } else {
                    &mut diff[key]
                };
                let site = &record["original"];
                if let (Some(pc), Some(mode)) = (site["site"].as_u64(), site["mode"].as_str()) {
                    if let Some(op) = instruction(root, &p.rom, pc as u32, mode) {
                        record["instruction"] = json!(op);
                    }
                }
            }
            cards::write_whole(&folder.join("write-difference.json"), &diff.to_string())?;
            Ok(diff)
        })();
        match trace {
            Ok(d) => {
                check.issues.push(format!(
                    "Captured EWRAM stores in frame 1: original {}, Rust {}.",
                    d["frame_one_ewram_writes"]["original"], d["frame_one_ewram_writes"]["rust"]
                ));
                check.issues.push(format!("First {} observed EWRAM stores agree in address, width and value irrespective of frame. Trace limit reached: {}.",
                    d["ewram_store_prefix"],d["trace_limit_reached"]));
                if let Some(summary) = format_cycle_summary(&d) {
                    check.issues.push(summary);
                }
                for (label, record) in [
                    ("CPU", &d),
                    ("EWRAM", &d["ewram"]),
                    ("IO or video", &d["devices"]),
                ] {
                    if let Some(op) = record["instruction"].as_str() {
                        check.issues.push(format!(
                            "{label} original instruction ({}): {op}",
                            record["original"]["mode"]
                        ));
                    }
                    if record["index"].is_number() {
                        check.issues.push(format!("First observed {label} write difference #{}. Original PC {}. Rust function {}.",
                            record["index"], describe_write(&record["original"]),describe_write(&record["rust"])));
                    } else {
                        check.issues.push(format!(
                            "No difference in {} observed {label} writes within the trace limit.",
                            record["matched"]
                        ));
                    }
                }
            }
            Err(e) => check.issues.push(format!("Write trace unavailable. {e}")),
        }
        if let Ok(file) = fs::File::open(b.join("calls.tsv")) {
            use std::io::BufRead;
            if let Some(Ok(line)) = BufReader::new(file).lines().nth(n - 1) {
                check.issues.push(format!(
                    "Recent calls at divergence (frame first): {}",
                    line.replace('\t', " → ")
                ));
            }
        }
    }
    Ok(check)
}

fn format_cycle_summary(d: &Value) -> Option<String> {
    let last = d["cycles"]["samples"].as_array()?.last()?;
    let first = match d["cycles"]["first_difference"].as_u64() {
        Some(n) => format!("First cycle mismatch at store {n}."),
        None => "All sampled stores match in cycle.".into(),
    };
    Some(format!(
        "EWRAM store {} started at cycle {} in the original and {} in Rust. {first}",
        last["store"], last["original"], last["rust"]
    ))
}

fn format_summary(prefix: usize, total: usize, run: &Check, stages: &[Value]) -> String {
    let verified = stages.iter().filter(|s| s["status"] == "verified").count();
    if run.first.is_none() {
        return format!("{prefix}/{total} matching frames. {verified} of 7 gameplay milestones verified.");
    }
    let pictures = run.visual_first.map_or_else(
        || format!("{} matching pictures", run.visual_matched),
        |f| format!("{} matching pictures, first visual diff at frame {f}", run.visual_matched),
    );
    format!(
        "{prefix}/{total} strict frames before first diff ({}/{total} frames produced; {pictures}). {verified} of 7 gameplay milestones verified.",
        run.produced
    )
}

fn points_to_check_end(route: &Route, reload: bool, frames: usize) -> bool {
    reload || route.points.iter().flatten().any(|p| p.frame == frames)
}

fn verdicts(route: &Route, run: &Check, resumed: Option<&Check>) -> Vec<Value> {
    let mut list = vec![];
    let mut previous = 0;
    for (i, name) in STAGES.iter().enumerate() {
        let point = route.points[i].as_ref();
        let status = if let Some(point) = point {
            let response = run.inputs.iter().any(|&n| {
                n > previous
                    && n <= point.frame
                    && run
                        .pictures
                        .get(n.saturating_sub(2)..point.frame)
                        .is_some_and(|frames| frames.windows(2).any(|w| w[0] != w[1]))
            });
            previous = point.frame;
            if !run.matches(point) {
                "failed"
            } else if (2..=4).contains(&i) && !response {
                "input not demonstrated"
            } else if i == 5
                && !resumed
                    .zip(route.reload.as_ref())
                    .is_some_and(|(r, x)| r.matches(x) && !r.inputs.is_empty())
            {
                "reload not verified"
            } else if i == 6
                && (list.iter().any(|v: &Value| v["status"] != "verified")
                    || !run.passed(route.frames))
            {
                "incomplete route"
            } else {
                "verified"
            }
        } else {
            "unconfigured"
        };
        list.push(json!({"name":name,"frame":point.map(|p|p.frame),"status":status}));
    }
    list
}

fn history(baseline: &Path, prefix: usize, stages: &[Value]) -> Res<Vec<String>> {
    let best = if baseline.exists() {
        cards::read_json(baseline)?
    } else {
        json!({})
    };
    let high = best["prefix"].as_u64().unwrap_or(0) as usize;
    let mut verified = cards::strs(&best, "verified");
    let mut regressions = vec![];
    if prefix < high {
        regressions.push(format!("matched prefix fell from {high} to {prefix}"))
    }
    for stage in stages {
        let name = cards::text(stage, "name").to_owned();
        if stage["status"] == "verified" {
            if !verified.contains(&name) {
                verified.push(name)
            }
        } else if verified.contains(&name) {
            regressions.push(format!("{name} no longer verified"))
        }
    }
    cards::write_whole(
        baseline,
        &json!({"prefix":high.max(prefix),"verified":verified}).to_string(),
    )?;
    Ok(regressions)
}

struct Diagnostic {
    command: Vec<OsString>,
    dir: PathBuf,
    before: PathBuf,
    frames: usize,
}

impl Outcome {
    /// Only the last strict attempt can request this extra replay. Never feed
    /// its pictures into history, retry selection, the verdict or APK gating.
    pub(super) fn diagnose(&mut self, root: &Path, p: &Places) {
        let Some(d) = self.diagnostic.take() else { return };
        self.text += "\n\n## Interpreter fallback (diagnostic only)\n\n";
        let result = step(root, Path::new("cargo"), "Play the port", d.command, &p.port);
        if let Err(e) = result {
            self.text += &format!("Stopped early. {e}\n\n");
        }
        let shown = any_text(&d.dir.join("frames.tsv")).unwrap_or_default();
        let original = any_text(&d.before).unwrap_or_default();
        let stats = picture_stats(&original, &shown, d.frames);
        self.text += &format!("{}/{} frames produced, {} matching pictures.",
            pictures(&shown).len(), d.frames, stats["same"]);
        if let Some(n) = stats["first"].as_u64() {
            self.text += &format!(" First different picture at frame {n}.");
        }
        let Ok(log) = any_text(&d.dir.join("fallback.tsv")) else {
            self.text += " Interpreter counts unavailable.";
            return;
        };
        let mut counts = Vec::new();
        for line in log.lines() {
            let Some((addr, n)) = line.split_once('\t') else { continue };
            if let (Ok(entry), Ok(n)) = (u32::from_str_radix(addr, 16), n.parse::<u64>()) {
                counts.push((entry, n));
            }
        }
        counts.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let priorities = save_priority(p, &counts);
        self.text += "\n";
        for &(entry, n) in &counts {
            let mode = if entry & 1 == 0 { "ARM" } else { "Thumb" };
            self.text += &format!("\n- 0x{:08x} ({mode}) — {n} calls", entry & !1);
            if priorities.as_ref().is_ok_and(|unknown| unknown.contains(&(entry & !1))) {
                self.text += " (no recovered function at this entry)";
            }
        }
        if let Err(e) = priorities {
            self.text += &format!("\n\nCould not save replay priorities. {e}");
        }
    }
}

fn save_priority(p: &Places, counts: &[(u32, u64)]) -> Res<HashSet<u32>> {
    let (data, _) = cards::load(&p.cards)?;
    let known = crate::rom_calls::functions(Path::new(cards::text(&data, "root")))?;
    let copies = probe::copies(p);
    let mut hits = std::collections::BTreeMap::new();
    let mut unknown = HashSet::new();
    for &(entry, count) in counts {
        let a = entry & !1;
        let Some(f) = known.get(&(a as u64)).or_else(|| {
            copies.iter().find(|x| x.0 == a).and_then(|x| known.get(&(x.1 as u64)))
        }) else {
            unknown.insert(a);
            continue;
        };
        *hits.entry(&f.name).or_insert(0u64) += count;
    }
    cards::write_whole(&p.cards.join(DATA).join("fallback-hits.json"), &json!(hits).to_string())?;
    Ok(unknown)
}

pub(super) struct Outcome {
    diagnostic: Option<Diagnostic>,
    pub text: String,
    pub ok: bool,
    pub missing: Option<u32>,
    folder: PathBuf,
    identity: String,
}

pub(super) fn play(
    root: &Path,
    exe: &Path,
    p: &Places,
    previous: Option<&Outcome>,
) -> Res<Outcome> {
    let route = Route::load(p)?;
    let out = p.folder.join("replays");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let folder = tempfile::Builder::new()
        .prefix("run-")
        .tempdir_in(out)
        .map_err(|e| e.to_string())?
        .keep();
    // Within one sequence of retries the original and route are immutable. From earlier runs only
    // the original's own files are used again, see `kept_original`. The port is always played.
    let reference = previous
        .filter(|x| x.identity == route.identity)
        .map(|x| x.folder.as_path());
    let mut run = replay(root, exe, p, &folder, &route, false, reference)?;
    if let Some(old) = reference {
        run.issues
            .push(format!("Original replay reused from {}", old.display()));
    }
    let mut resumed = if route.points[5].as_ref().is_some_and(|s| run.matches(s)) {
        {
            let again = folder.join("reload");
            if let Some(old) = reference {
                let name = format!("{:06}.sav", route.points[5].as_ref().unwrap().frame);
                fs::create_dir_all(folder.join("original"))
                    .and_then(|_| {
                        fs::copy(
                            old.join("original").join(&name),
                            folder.join("original").join(&name),
                        )
                    })
                    .map_err(|e| e.to_string())?;
            }
            Some(replay(root, exe, p, &again, &route, true, None)?)
        }
    } else {
        None
    };
    let stages = verdicts(&route, &run, resumed.as_ref());
    let prefix = run.first.map_or(run.matched, |n| n - 1);
    let baseline = p
        .cards
        .join(DATA)
        .join(format!("best-{}.json", route.identity));
    let regressions = history(&baseline, prefix, &stages)?;
    if let Some(r) = &resumed {
        run.issues
            .extend(r.issues.iter().map(|i| format!("Reload: {i}")));
    }
    let missing = run
        .missing
        .or_else(|| resumed.as_ref().and_then(|r| r.missing));
    let ok = run.first.is_none()
        && regressions.is_empty()
        && stages
            .iter()
            .all(|v| v["status"] == "verified" || v["status"] == "unconfigured");
    let summary = format_summary(prefix, route.frames, &run, &stages);
    let result = json!({"summary":summary,"stages":stages,"regressions":regressions,"issues":run.issues,"first":run.first,"missing":missing,"passed":ok,"produced":run.produced,"visual_matched":run.visual_matched,"visual_first":run.visual_first});
    cards::write_whole(&folder.join("result.json"), &result.to_string())?;
    cards::write_whole(
        &p.cards.join(DATA).join("gameplay.json"),
        &result.to_string(),
    )?;
    cards::draw_map(&p.cards)?;
    let mut text = format!("{summary}\n\nReplay evidence in {}\n", folder.display());
    for stage in stages {
        text += &format!(
            "\n- {} — {}",
            cards::text(&stage, "name"),
            cards::text(&stage, "status")
        );
    }
    for line in regressions {
        text += &format!("\n- REGRESSION — {line}")
    }
    for line in run.issues {
        text += &format!("\n- {line}")
    }
    Ok(Outcome {
        diagnostic: run.diagnostic.or_else(|| resumed.as_mut()?.diagnostic.take()),
        text,
        ok,
        missing,
        folder: reference.unwrap_or(&folder).to_path_buf(),
        identity: route.identity,
    })
}

// A missing destination is actionable only when one recovered function owns it.
// Never use a picture mismatch to guess which completed cards should be invalidated.
pub(super) fn affected(p: &Places, address: u32) -> Res<Option<String>> {
    let (data, status) = cards::load(&p.cards)?;
    let known = crate::rom_calls::functions(Path::new(cards::text(&data, "root")))?;
    let Some(f) = known.get(&(address as u64)) else {
        return Ok(None);
    };
    let owners: Vec<_> = cards::cards(&data)
        .iter()
        .filter(|c| {
            crate::rom_calls::from_rom(&data, c) && cards::strs(c, "defines").contains(&f.name)
        })
        .collect();
    let [card] = owners.as_slice() else {
        return Ok(None);
    };
    let id = cards::id(card);
    Ok((cards::state(&status, id) == "blocked").then(|| id.to_owned()))
}

pub(super) fn retried(p: &Places, address: u32) -> bool {
    p.cards
        .join(DATA)
        .join(format!(
            "retry-{}-{address:08x}.json",
            crate::rom_calls::RECORDER
        ))
        .is_file()
}
pub(super) fn retry(p: &Places, cid: &str, address: u32) -> Res<bool> {
    let file = p.cards.join(DATA).join(format!(
        "retry-{}-{address:08x}.json",
        crate::rom_calls::RECORDER
    ));
    if file.exists() {
        return Ok(false);
    }
    let (mut data, mut status) = cards::load(&p.cards)?;
    if cards::state(&status, cid) != "blocked" {
        return Ok(false);
    }
    if data["generated"][cid].is_object() {
        data["generated"][cid]["refresh_for_playback"] = true.into();
        cards::save_cards(&p.cards, &data)?;
    }
    cards::write_whole(&file, &json!({"card":cid,"before":status[cid]}).to_string())?;
    cards::remove(&mut status, cid);
    cards::save(&p.cards, &status)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_requires_an_active_reference_and_no_port_input() {
        let log = |moving: bool, read: bool| {
            let mut s = String::from("frame\tkeys\tpicture\tasked\n");
            for i in 1..=450 {
                let picture = if moving { i } else { i.min(40) };
                s += &format!("{i}\t0\t{picture:016x}\t{}\n", usize::from(read || i < 40));
            }
            s
        };
        assert_eq!(stalled(&log(true,true), &log(false,false)), Some(40));
        assert_eq!(stalled(&log(false,false), &log(false,false)), None);
        assert_eq!(stalled(&log(true,true), &log(false,true)), None);
    }

    #[test]
    fn different_sites_match_until_the_first_different_write() {
        let a = "1 8000000 2000000 4 ff\n1 8000004 2000004 4 42";
        let b = "1 8000008 2000000 4 ff\n1 8000008 2000004 4 41";
        let d = write_difference(a, b).unwrap();
        assert_eq!(d["index"], 2);
        assert_eq!(store_prefix(a, &b.replacen("1 ", "2 ", 1)), 1);
        assert_eq!(store_prefix("bad", "bad"), 0);
        assert_eq!(d["original"]["site"], 0x8000004);
        assert_eq!(write_difference(a, "").unwrap()["index"], 1);
        assert!(write_difference(a, "bad").is_err());
    }
    const HEADER: &str = "frame\tkeys\tpicture\tasked\n";
    fn fixture(dir: &Path) -> Places {
        let rom = dir.join("demo.gba");
        fs::write(&rom, [0; 256]).unwrap();
        let cards = dir.join("cards");
        fs::create_dir_all(cards.join(DATA)).unwrap();
        fs::write(cards.join(DATA).join("cards.json"), r#"{"cards":[]}"#).unwrap();
        Places {
            rom,
            cards,
            port: dir.join("port"),
            folder: dir.into(),
        }
    }
    #[test]
    fn the_original_is_known_by_what_it_reads_and_not_by_places() {
        let temp = tempfile::tempdir().unwrap();
        let (root, p) = (temp.path().join("root"), fixture(temp.path()));
        fs::create_dir_all(root.join("headless/gba")).unwrap();
        let run = |name: &str, keys: &str, save: &[u8], frames: &str| {
            let folder = p.folder.join("replays").join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("keys.txt"), keys).unwrap();
            fs::write(folder.join("a.sav"), save).unwrap();
            let args = cmd![&p.rom, "--out", folder.join("original"), "--frames", frames, "--input", folder.join("keys.txt"), "--save", folder.join("a.sav"), "--raw-sound"];
            kept_original(&root, &p, &folder, &args)
        };
        assert!(run("run-1", "3 A\n", b"1", "9").is_none(), "no player");
        fs::write(crate::emulate::emulator_for(&root, &p.rom).unwrap(), "player").unwrap();
        let made = temp.path().join("made");
        fs::create_dir(&made).unwrap();
        fs::write(made.join("frames.tsv"), HEADER).unwrap();
        run("run-1", "3 A\n", b"1", "9").unwrap().put(&made).unwrap();
        let known = |k: Option<crate::emulate::kept::Kept>| k.unwrap().take(&temp.path().join("again"));
        assert!(known(run("run-2", "3 A\n", b"1", "9")));
        assert!(!known(run("run-2", "3 B\n", b"1", "9")));
        assert!(!known(run("run-2", "3 A\n", b"2", "9")));
        assert!(!known(run("run-2", "3 A\n", b"1", "8")));
    }
    #[test]
    fn pictures_can_converge_after_an_initial_mismatch() {
        let a = "1\t0\t0000000000000001\t0\n";
        let b = "2\t1\t0000000000000002\t1\n";
        let log = format!("{HEADER}{a}{b}");
        let wrong = log.replace("0001", "0003");
        assert_eq!(
            picture_stats(&log, &wrong, 3),
            json!({"same":1,"different":1,"first":1,"last":1,"unavailable":1})
        );
        assert!(!ordered(&log, &wrong, 2).passed(2));
        let d =
            write_difference("1 08000002 02000000 2 1 thumb", "1 08000002 02000000 2 2").unwrap();
        assert_eq!(d["original"]["mode"], "thumb");
        assert!(write_difference("1 08000002 02000000 2 1 unknown", "").is_err());
    }
    #[test]
    fn strict_replay_rejects_reordering_missing_frames_input_and_wrong_poll() {
        let a = "1\t0\t0000000000000001\t0\n";
        let b = "2\t1\t0000000000000002\t1\n";
        let log = format!("{HEADER}{a}{b}");
        assert!(ordered(&log, &log, 2).passed(2));
        for bad in [
            log.replace("0002", "0001"),
            format!("{HEADER}{a}"),
            log.replace("2\t1\t", "2\t2\t"),
            log.replace("2\t1\n", "2\t0\n"),
        ] {
            assert_eq!(ordered(&log, &bad, 2).first, Some(2));
        }
        assert_eq!(ordered(&log, &format!("{HEADER}{b}{a}"), 2).first, Some(1));
        assert_eq!(ordered("", "", 2).first, Some(1));
    }

    #[test]
    fn complete_route_requires_all_scene_anchors_and_reload() {
        let t = tempfile::tempdir().unwrap();
        let p = fixture(t.path());
        let mut c = Check {
            matched: 7,
            pictures: (1..=7).collect(),
            inputs: vec![3, 4, 5],
            ..Default::default()
        };
        assert_eq!(
            verdicts(&Route::load(&p).unwrap(), &c, None)[6]["status"],
            "unconfigured"
        );
        let mut json = json!({"frames":7,"input":"3 START\n4 -","reload":[7,"0000000000000007"],"resume":"3 A"});
        for (i, name) in STAGES.iter().enumerate() {
            json[name] = json!([i + 1, format!("{:016x}", i + 1)])
        }
        fs::write(t.path().join("gameplay.json"), json.to_string()).unwrap();
        let route = Route::load(&p).unwrap();
        assert!(
            verdicts(&route, &c, Some(&c))
                .iter()
                .all(|v| v["status"] == "verified")
        );
        assert_eq!(verdicts(&route, &c, None)[6]["status"], "incomplete route");
        c.inputs.clear();
        assert_eq!(
            verdicts(&route, &c, None)[2]["status"],
            "input not demonstrated"
        );
        c.pictures[1] = 77;
        assert_eq!(verdicts(&route, &c, None)[1]["status"], "failed");
        assert!(script("2 START\n1 A", 4).is_err());
        assert!(script("2 UNKNOWN", 4).is_err());
    }

    #[test]
    fn retry_has_one_owner_and_never_reopens_finished_cards() {
        let t = tempfile::tempdir().unwrap();
        let p = fixture(t.path());
        fs::write(t.path().join("recovered.c"), "").unwrap();
        fs::write(t.path().join("memory.tsv"), "").unwrap();
        fs::write(
            t.path().join("functions.tsv"),
            "probe\t08000008\tT\t08000008-0800000a\t-\t0\n",
        )
        .unwrap();
        let card = json!({"id":"a","kind":"logic","file":"recovered.c","recovered":true,"defines":["probe"]});
        let mut data = json!({"cards":[card],"root":t.path(),"source":p.rom,"generated":{"a":{"rom":true},"b":{"rom":true}}});
        cards::save_cards(&p.cards, &data).unwrap();
        let state = json!({"a":{"state":"blocked"},"b":{"state":"done","proven":true},"c":{"state":"blocked"}});
        cards::save(&p.cards, &state).unwrap();
        let unknown = save_priority(&p, &[(0x08000009, 5), (0x08000008, 2), (0x08000004, 12)]).unwrap();
        assert_eq!(unknown, HashSet::from([0x08000004]));
        assert_eq!(cards::read_json(&p.cards.join(DATA).join("fallback-hits.json")).unwrap(), json!({"probe": 7}));
        assert_eq!(cards::load(&p.cards).unwrap().1, state);
        assert_eq!(affected(&p, 0x08000008).unwrap().as_deref(), Some("a"));
        assert!(affected(&p, 0x08000004).unwrap().is_none());
        data["cards"].as_array_mut().unwrap().push(card);
        data["cards"][1]["id"] = "c".into();
        cards::save_cards(&p.cards, &data).unwrap();
        assert!(affected(&p, 0x08000008).unwrap().is_none());
        assert!(!retry(&p, "b", 8).unwrap());
        assert!(retry(&p, "a", 8).unwrap());
        let (changed, after) = cards::load(&p.cards).unwrap();
        assert_eq!(changed["generated"]["a"]["refresh_for_playback"], true);
        assert_eq!(changed["generated"]["b"], data["generated"]["b"]);
        assert_eq!(after["b"], state["b"]);
        assert_eq!(after["c"], state["c"]);
        assert!(after.get("a").is_none());
        cards::save(&p.cards, &state).unwrap();
        assert!(!retry(&p, "a", 8).unwrap());
        assert_eq!(
            missing_address("The function at 0x08000009 is not ported yet."),
            Some(0x08000008)
        );
    }

    #[test]
    fn regressions_survive_repeated_failures_and_clear_on_recovery() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("best.json");
        let win = [json!({"name":"title","status":"verified"})];
        let loss = [json!({"name":"title","status":"failed"})];
        assert!(history(&file, 50, &win).unwrap().is_empty());
        for _ in 0..2 {
            assert_eq!(history(&file, 2, &loss).unwrap().len(), 2);
        }
        assert!(history(&file, 55, &win).unwrap().is_empty());
    }

    #[test]
    fn checkpoint_reports_bank_offset_and_missing_save() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        for d in [&a, &b] {
            fs::create_dir(d).unwrap();
            for bank in BANKS {
                fs::write(d.join(format!("000010.{bank}.bin")), [1, 2]).unwrap()
            }
        }
        let mut check = Check::default();
        checkpoint(&mut check, &a, &b, 10, false);
        assert!(check.first.is_none());
        fs::write(b.join("000010.iwram.bin"), [1, 3]).unwrap();
        checkpoint(&mut check, &a, &b, 10, true);
        assert_eq!(check.first, Some(10));
        assert!(check.issues[0].contains("iwram first differs at byte 0x1"));
        assert!(check.issues[1].contains("sav"));
    }

    #[test]
    fn what_a_stack_leaves_behind_is_listed_and_does_not_fail() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        for (d, iwram) in [(&a, [1, 2, 3, 4, 5]), (&b, [1, 9, 9, 4, 5])] {
            fs::create_dir(d).unwrap();
            for bank in BANKS {
                fs::write(d.join(format!("000010.{bank}.bin")), if bank == "iwram" { iwram } else { [0; 5] }).unwrap()
            }
        }
        let run = |left: Option<&[u8]>| {
            let file = a.join("000010.leftover.bin");
            let _ = fs::remove_file(&file);
            if let Some(x) = left { fs::write(&file, x).unwrap(); }
            let mut check = Check::default();
            checkpoint(&mut check, &a, &b, 10, false);
            check
        };
        let good = run(Some(&[0, 1, 2, 0, 0]));
        assert!(good.first.is_none(), "{:?}", good.issues);
        assert!(good.issues[0].contains("1 byte left") && good.issues[0].contains("1 byte of registers"), "{:?}", good.issues);
        // Anything else fails: another byte, another bank, no list, or a list of another length.
        assert!(run(Some(&[0, 1, 0, 0, 0])).issues.iter().any(|x| x.contains("iwram first differs at byte 0x2")));
        for left in [None, Some(&[0, 1, 2][..])] { assert_eq!(run(left).first, Some(10)); }
        fs::write(b.join("000010.ewram.bin"), [0, 7, 0, 0, 0]).unwrap();
        assert_eq!(run(Some(&[0, 1, 2, 0, 0])).first, Some(10));
    }

    #[test]
    fn decodes_arm_and_thumb_without_objdump() {
        let mut rom = Vec::new();
        rom.extend_from_slice(&0xE580_1000u32.to_le_bytes()); // str r1, [r0]
        rom.extend_from_slice(&0x6001u16.to_le_bytes()); // str r1, [r0]
        assert_eq!(decode_bytes(&rom, 0x0800_0000, "arm").as_deref(), Some("str r1, [r0]"));
        assert_eq!(decode_bytes(&rom, 0x0800_0004, "thumb").as_deref(), Some("str r1, [r0]"));
        assert_eq!(decode_bytes(&rom, 0x0800_0000, "unknown"), None);
    }

    #[test]
    fn summary_reports_produced_and_matching_pictures_alongside_strict_prefix() {
        let run = Check {
            produced: 3000,
            visual_matched: 211,
            visual_first: Some(19),
            first: Some(1),
            ..Default::default()
        };
        let text = format_summary(0, 3000, &run, &[]);
        assert_eq!(
            text,
            "0/3000 strict frames before first diff (3000/3000 frames produced; 211 matching pictures, first visual diff at frame 19). 0 of 7 gameplay milestones verified."
        );
    }

    #[test]
    fn cycle_summary_formats_match_and_mismatch_without_null() {
        let matched = json!({"cycles":{"first_difference":null,"samples":[{"store":16,"original":420,"rust":420}]}});
        assert_eq!(
            format_cycle_summary(&matched).as_deref(),
            Some("EWRAM store 16 started at cycle 420 in the original and 420 in Rust. All sampled stores match in cycle.")
        );
        let differed = json!({"cycles":{"first_difference":7,"samples":[{"store":16,"original":420,"rust":426}]}});
        assert_eq!(
            format_cycle_summary(&differed).as_deref(),
            Some("EWRAM store 16 started at cycle 420 in the original and 426 in Rust. First cycle mismatch at store 7.")
        );
        assert_eq!(format_cycle_summary(&json!({"cycles":{"first_difference":null,"samples":[]}})), None);
    }
}
