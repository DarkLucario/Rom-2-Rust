//! A PSP game is a main program and modules that it loads while it runs. This takes them off the disc and recovers each one.
//! Modules carry copies of the same library: a function that an earlier program has too gets no second card. shared.tsv names those.
use super::*;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Where the console puts the main program: the addresses are those of a memory dump of `emulate --ram`.
pub(crate) const MAIN: &str = "08804000";
/// The console puts a module where there is room. One address for all, away from the main program and from small numbers.
pub(crate) const MODULE: &str = "09000000";
const SECTOR: u64 = 2048;

pub(crate) struct Program {
    pub name: String,
    /// All places on the disc where this same program is.
    pub places: Vec<String>,
    pub data: Vec<u8>,
    pub main: bool,
    /// It is made for the main program and uses its functions and variables.
    pub joined: bool,
}

pub(crate) struct Found {
    /// The main program first.
    pub programs: Vec<Program>,
    pub encrypted: usize,
}

/// A disc or a homebrew's EBOOT.PBP. A program by itself is not one: Ghidra opens that as it is.
pub(crate) fn is_container(path: &Path) -> Res<bool> {
    let head = intake::read_at(path, 0, 4)?;
    Ok(head == b"\0PBP" || head == b"CISO" || head != b"\x7fELF" && crate::emulate::disc_system(path) == b"PSP GAME")
}

pub(crate) fn programs(path: &Path, tmp: &Path) -> Res<Found> {
    let head = intake::read_at(path, 0, 0x28)?;
    let mut found = Found { programs: vec![], encrypted: 0 };
    if head.starts_with(b"\0PBP") {
        let at = |i: usize| crate::bytes::u32_at(&head, i).map(u64::from).ok_or("This .pbp is cut off.");
        let (from, to) = (at(0x20)?, at(0x24)?);
        let data = intake::read_at(path, from, to.checked_sub(from).ok_or("This .pbp is damaged.")?)?;
        add(&mut found, "EBOOT.PBP", data, true, false);
        return Ok(found);
    }
    let plain = if head.starts_with(b"CISO") { unpack_cso(path, &tmp.join("disc.iso"))? } else { path.to_path_buf() };
    let (mut files, others): (Vec<_>, Vec<_>) = intake::iso_files(&plain, 6)?.into_iter().partition(|x| intake::is_psp_program(&x.0));
    files.sort();
    let place = |name: &str| files.iter().find(|x| x.0.to_uppercase().ends_with(name));
    let mut main = None;
    for name in ["/SYSDIR/BOOT.BIN", "/SYSDIR/EBOOT.BIN"] { // the same program twice: BOOT.BIN is the plain one, when it was not made blank
        if let Some(f) = place(name) && intake::read_at(&plain, f.1 * SECTOR, 4)? == b"\x7fELF" {
            main = Some(f.clone());
            break;
        }
    }
    for f in main.iter().chain(files.iter().filter(|x| !x.0.to_uppercase().ends_with("BOOT.BIN"))) {
        let mut data = intake::read_at(&plain, f.1 * SECTOR, f.2)?;
        let is_main = main.as_ref() == Some(f);
        let first = found.programs.first().filter(|p| p.main && !is_main);
        let folder = |x: &str| x.rsplit_once('/').map_or(String::new(), |x| x.0.to_owned());
        let mut beside = others.iter().filter(|x| x.2 < 64 << 20 && folder(&x.0) == folder(&f.0)).filter_map(|x| intake::read_at(&plain, x.1 * SECTOR, x.2).ok());
        let joined = first.is_some_and(|p| crate::psp_calls::join(&mut data, &p.data, &mut beside));
        add(&mut found, &f.0, data, is_main, joined);
    }
    Ok(found)
}

fn add(found: &mut Found, place: &str, data: Vec<u8>, main: bool, joined: bool) {
    if data.starts_with(b"~PSP") || data.starts_with(b"~SCE") {
        found.encrypted += 1;
    }
    if !data.starts_with(b"\x7fELF") || data.len() < 52 {
        return;
    }
    if let Some(same) = found.programs.iter_mut().find(|p| p.data == data) {
        return same.places.push(place.into());
    }
    re!(ODD, r"[^\w-]+");
    let tidy = |x: &str| ODD.replace_all(x.trim_matches('/'), "-").into_owned();
    let last = place.rsplit('/').next().unwrap_or(place);
    let taken = |n: &str| found.programs.iter().any(|p| p.name.eq_ignore_ascii_case(n));
    let mut name = tidy(last.rsplit_once('.').map_or(last, |x| x.0));
    if taken(&name) {
        name = tidy(place);
    }
    while taken(&name) {
        name.push('_');
    }
    found.programs.push(Program { name, places: vec![place.into()], data, main, joined });
}

/// A .cso is an .iso in blocks that are packed one by one.
fn unpack_cso(path: &Path, to: &Path) -> Res<PathBuf> {
    let said = |e: std::io::Error| format!("{}: {e}", path.display());
    let bad = || format!("{}: this .cso is damaged.", path.display());
    let head = intake::read_at(path, 0, 24)?;
    let total = head.get(8..16).map(|x| u64::from_le_bytes(x.try_into().unwrap())).ok_or_else(bad)?;
    let (block, shift) = (crate::bytes::u32_at(&head, 16).ok_or_else(bad)? as u64, *head.get(21).ok_or_else(bad)? as u32);
    if !(SECTOR..=1 << 20).contains(&block) || shift > 16 || total > 1 << 33 {
        return Err(bad());
    }
    let count = total.div_ceil(block);
    let index: Vec<u32> = intake::read_at(path, 24, (count + 1) * 4)?.as_chunks::<4>().0.iter().map(|x| u32::from_le_bytes(*x)).collect();
    if index.len() as u64 != count + 1 {
        return Err(bad());
    }
    let mut from = fs::File::open(path).map_err(said)?;
    let mut out = std::io::BufWriter::new(fs::File::create(to).map_err(said)?);
    for (i, x) in index.windows(2).enumerate() {
        let place = |v: u32| ((v & 0x7FFF_FFFF) as u64) << shift;
        let (a, room) = (place(x[0]), block.min(total - i as u64 * block));
        let packed = place(x[1]).checked_sub(a).filter(|n| *n <= 2 * block + (1 << shift)).ok_or_else(bad)?;
        let mut data = vec![];
        from.seek(SeekFrom::Start(a)).and_then(|_| (&mut from).take(packed).read_to_end(&mut data)).map_err(said)?;
        if x[0] >> 31 == 0 {
            let mut plain = vec![];
            flate2::read::DeflateDecoder::new(data.as_slice()).take(room).read_to_end(&mut plain).map_err(said)?;
            data = plain;
        }
        data.truncate(room as usize);
        if data.len() as u64 != room {
            return Err(bad());
        }
        out.write_all(&data).map_err(said)?;
    }
    out.flush().map_err(said)?;
    Ok(to.into())
}

/// One function of a recovered program: its address, its lines, and what these say apart from addresses.
struct Code<'a> {
    at: &'a str,
    text: &'a str,
    plain: [u8; 32],
    calls: Vec<&'a str>,
}

fn functions(text: &str) -> Vec<Code<'_>> {
    re!(PLACE, r"\b([A-Za-z]\w*?_)([0-9a-f]{8})\b");
    const MARK: &str = "// address ";
    let starts: Vec<usize> = text.match_indices(MARK).map(|x| x.0).filter(|&i| i == 0 || text.as_bytes()[i - 1] == b'\n').collect();
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    starts.iter().zip(ends).map(|(&a, b)| {
        let whole = &text[a..b];
        let (first, body) = whole.split_once('\n').unwrap_or((whole, ""));
        let at = first[MARK.len()..].split(',').next().unwrap_or("");
        let calls = PLACE.captures_iter(body).map(|m| m.get(2).unwrap().as_str()).filter(|x| *x != at).collect();
        Code { at, text: whole, plain: Sha256::digest(PLACE.replace_all(body.trim(), "$1").as_bytes()).into(), calls }
    }).collect()
}

/// What tells a function from others, wherever it stands: its own lines, and those of the functions that it names, a few steps deep.
fn marks(all: &[Code]) -> Vec<[u8; 32]> {
    let place: HashMap<&str, usize> = all.iter().enumerate().map(|(i, f)| (f.at, i)).collect();
    let mut now: Vec<[u8; 32]> = all.iter().map(|f| f.plain).collect();
    for _ in 0..4 {
        now = all.iter().map(|f| {
            let mut h = Sha256::new();
            h.update(f.plain);
            for x in &f.calls {
                h.update(place.get(x).map_or([0; 32], |i| now[*i]));
            }
            h.finalize().into()
        }).collect();
    }
    now
}

/// For each program the functions that no earlier one has, and one line in `shared` for each of the others.
pub(crate) fn once(all: &[(&str, &str)]) -> (Vec<(String, usize, usize)>, String) {
    let mut first: HashMap<[u8; 32], (&str, &str)> = HashMap::new();
    let mut shared = String::from("program\taddress\tsame as in\taddress\n");
    let own = all.iter().map(|(name, text)| {
        let code = functions(text);
        let (mut kept, mut n) = (String::new(), 0);
        for (f, mark) in code.iter().zip(marks(&code)) {
            match first.get(&mark) {
                Some((other, at)) if other != name => shared += &format!("{name}\t{}\t{other}\t{at}\n", f.at),
                _ => {
                    first.entry(mark).or_insert((name, f.at));
                    kept += f.text;
                    n += 1;
                }
            }
        }
        (kept, n, code.len())
    }).collect();
    (own, shared)
}

/// GB that one Ghidra needs.
const ROOM: f64 = 4.0;

/// How many run now, and when the last one began.
type Running = Mutex<(usize, Option<Instant>)>;

/// The place of one Ghidra among the running ones. It is free again when this is dropped, also after an error.
struct Turn<'a>(&'a Running);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0 -= 1;
    }
}

/// Waits until there is memory for one more Ghidra. One may always run. Other programs on this PC come and go, so this is asked every time.
/// The one before must have run for `apart`: only then has it taken its memory.
fn turn(running: &Running, free: impl Fn() -> f64, apart: Duration, wait: Duration) -> Turn<'_> {
    loop {
        {
            let mut now = running.lock().unwrap_or_else(|e| e.into_inner());
            if now.0 == 0 || now.1.is_none_or(|t| t.elapsed() >= apart) && free() >= ROOM {
                *now = (now.0 + 1, Some(Instant::now()));
                return Turn(running);
            }
        }
        std::thread::sleep(wait);
    }
}

/// Recovers all programs into `out`, one .c file for each. What is finished stays in .programs, so a stopped run goes on where it was.
pub(crate) fn recover(source: &Path, out: &Path, minutes: u64) -> Res<PathBuf> {
    re!(TROUBLE, r"ERROR|Exception|No load spec|Unsupported");
    re!(OTHERS, r"Unable to load (?:REL|RSO) file"); // other loaders that only looked at it
    let said = |e: std::io::Error| format!("{}: {e}", out.display());
    let root = common::root()?;
    let ghidra = common::plain(&common::tools(&root).join("ghidra/support/analyzeHeadless.bat"));
    if !ghidra.is_file() {
        return Err(format!("Ghidra was not found in {}.", common::tools(&root).display()));
    }
    if !ghidra.ancestors().nth(2).unwrap().join("Ghidra/Extensions/ghidra-allegrex").is_dir() {
        return Err("Ghidra cannot read PSP programs yet. Install its extension ghidra-allegrex.".into());
    }
    let done = out.join(".programs");
    fs::create_dir_all(&done).map_err(said)?;
    let folder = tempfile::Builder::new().prefix("rom2rust-psp-").tempdir_in(out).map_err(said)?;
    let Found { programs, encrypted } = programs(source, folder.path())?;
    if programs.is_empty() {
        return Err(format!("There is nothing to split: no program in it can be read, and {encrypted} are encrypted. The pipeline does not decrypt them."));
    }
    let mut notes = vec![format!("{} different programs can be read. {encrypted} encrypted ones are left out.", programs.len())];
    if !programs.iter().any(|p| p.main) {
        notes.push("The main program is encrypted, so these are only modules. They are not a whole game.".into());
    }
    notes.iter().for_each(|n| println!("{n}"));

    let scripts = packed::folder(&root)?.join("ghidra_scripts");
    let (version, script) = (ghidra::installation(&root)?, fs::read(scripts.join("ExportPseudoC.java")).map_err(said)?);
    let base = |p: &Program| (p.data[16..18] == [0xA0, 0xFF]).then_some(if p.main { MAIN } else { MODULE }); // others have their address in them
    let keys: Vec<String> = programs.iter().map(|p| {
        let mut h = Sha256::new();
        [version.as_bytes(), &script, base(p).unwrap_or("-").as_bytes(), &p.data].iter().for_each(|x| h.update(x));
        hex(&h.finalize())[..32].to_owned()
    }).collect();
    let result = |i: usize| done.join(format!("{}.c", keys[i]));
    let todo: Vec<usize> = (0..programs.len()).filter(|&i| !result(i).is_file()).collect();
    let (alone, modules): (Vec<usize>, Vec<usize>) = todo.iter().partition(|&&i| programs[i].main || base(&programs[i]).is_none());
    let batches: Vec<Vec<usize>> = alone.iter().map(|&i| vec![i]).chain(modules.chunks(4).map(<[usize]>::to_vec)).collect(); // starting Ghidra takes a while
    let (running, ready) = (Mutex::new((0, None)), AtomicUsize::new(programs.len() - todo.len()));
    if !todo.is_empty() {
        println!("Ghidra reads {} programs, about a minute for each. Up to 4 at the same time, as memory allows.", todo.len());
    }
    let trouble: Vec<Res<Option<String>>> = crate::compare::each(4, batches.len(), |n| {
        let place = turn(&running, crate::batch::free_memory, Duration::from_secs(20), Duration::from_secs(3));
        let batch = &batches[n];
        let own = folder.path().join(n.to_string());
        fs::create_dir_all(&own).map_err(said)?;
        let mut cmd: Vec<OsString> = cmd![&ghidra, &own, "split", "-import"];
        for &i in batch {
            let file = own.join(&keys[i]);
            fs::write(&file, &programs[i].data).map_err(said)?;
            cmd.push(file.into());
        }
        cmd.extend(cmd!["-loader", "PspElfLoader"]);
        if let Some(at) = base(&programs[batch[0]]) {
            cmd.extend(cmd!["-loader-imagebase", at]);
        }
        cmd.extend(cmd!["-scriptPath", &scripts, "-postScript", "ExportPseudoC.java", done.join("*"), "-deleteProject", "-analysisTimeoutPerFile", (minutes * 60).to_string()]);
        let text = leash::output(&cmd, &own, minutes * 90 * batch.len() as u64)?.text;
        drop(place);
        let _ = fs::remove_dir_all(&own);
        let missing: Vec<&str> = batch.iter().filter(|&&i| !result(i).is_file()).map(|&i| programs[i].name.as_str()).collect();
        println!("{} of {} programs done", ready.fetch_add(batch.len() - missing.len(), Relaxed) + batch.len() - missing.len(), programs.len());
        if missing.is_empty() {
            return Ok(None);
        }
        let lines: Vec<&str> = text.lines().filter(|x| TROUBLE.is_match(x) && !OTHERS.is_match(x)).take(3).map(|x| head(x, 300)).collect();
        Ok(Some(format!("Ghidra could not recover {}: {}", missing.join(", "), if lines.is_empty() { tail(&text, 600).to_owned() } else { lines.join("\n") })))
    });
    for x in trouble {
        if let Some(x) = x? {
            println!("{x}");
            notes.push(x);
        }
    }

    let have: Vec<usize> = (0..programs.len()).filter(|&i| result(i).is_file()).collect();
    if let Some(p) = programs.iter().enumerate().find(|(i, p)| p.main && !have.contains(i)).map(|x| x.1).or(if have.is_empty() { programs.first() } else { None }) {
        return Err(format!("{} could not be recovered.\n{}", p.name, notes[1..].join("\n")));
    }
    let texts = have.iter().map(|&i| any_text(&result(i))).collect::<Res<Vec<_>>>()?;
    let (own, shared) = once(&have.iter().zip(&texts).map(|(&i, t)| (programs[i].name.as_str(), t.as_str())).collect::<Vec<_>>());
    for old in fs::read_dir(out).map_err(said)?.flatten().filter(|e| ending(&e.path()) == ".c") { // of a run before this one
        fs::remove_file(old.path()).map_err(said)?;
    }
    let mut table = String::from("program\taddress\tbytes\tfunctions\tof its own\tplaces on the disc\n");
    for (&i, (text, kept, all)) in have.iter().zip(&own) {
        let p = &programs[i];
        table += &format!("{}\t{}\t{}\t{all}\t{kept}\t{}\n", p.name, base(p).unwrap_or("-"), p.data.len(), p.places.join(" "));
        if *kept > 0 {
            write_text(&out.join(format!("{}.c", p.name)), text)?;
        }
    }
    write_text(&out.join("programs.tsv"), &table)?;
    write_text(&out.join("shared.tsv"), &shared)?;
    let (kept, all) = own.iter().fold((0, 0), |n, x| (n.0 + x.1, n.1 + x.2));
    notes.push(format!("{all} functions, {kept} different ones. The rest are copies, named in shared.tsv."));
    println!("{}", notes.last().unwrap());
    write_text(&out.join("NOTES.txt"), &(notes.join("\n") + "\n"))?;
    Ok(out.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf(mark: u8) -> Vec<u8> {
        let mut x = vec![mark; 100];
        x[..4].copy_from_slice(b"\x7fELF");
        x
    }

    fn found(list: &[(&str, Vec<u8>)]) -> Found {
        let mut f = Found { programs: vec![], encrypted: 0 };
        list.iter().for_each(|(name, data)| add(&mut f, name, data.clone(), false, false));
        f
    }

    #[test]
    fn a_program_that_is_there_twice_is_read_once() {
        let f = found(&[("/A/x.prx", elf(1)), ("/B/x.prx", elf(1)), ("/C/x.prx", elf(2)), ("/D/y.prx", b"~PSP....".to_vec()), ("/D/z.prx", vec![0; 99])]);
        assert_eq!(f.programs.iter().map(|p| (p.name.as_str(), p.places.len())).collect::<Vec<_>>(), [("x", 2), ("C-x-prx", 1)]);
        assert_eq!(f.encrypted, 1);
    }

    #[test]
    fn a_copy_at_another_address_is_shared() {
        let a = "// address 09000000, 8 bytes\nvoid FUN_09000000(void)\n\n{\n  DAT_09001000 = 1;\n}\n\n// address 09000010, 8 bytes\nvoid FUN_09000010(void)\n\n{\n  FUN_09000000();\n}\n\n";
        let b = "// address 09000040, 8 bytes\nvoid FUN_09000040(void)\n\n{\n  DAT_09002000 = 1;\n}\n\n// address 09000050, 8 bytes\nvoid FUN_09000050(void)\n\n{\n  FUN_09000040();\n}\n\n";
        let (own, shared) = once(&[("a", a), ("b", b)]);
        assert_eq!((own[0].1, own[1].1, own[1].0.as_str()), (2, 0, ""));
        assert!(shared.contains("b\t09000050\ta\t09000010\n"), "{shared}");
    }

    #[test]
    fn the_same_lines_that_call_something_else_are_not_shared() {
        let code = |n: u32| format!("// address 09000000, 8 bytes\nvoid FUN_09000000(void)\n\n{{\n  DAT_09001000 = {n};\n}}\n\n// address 09000010, 8 bytes\nvoid FUN_09000010(void)\n\n{{\n  FUN_09000000();\n}}\n\n");
        let (a, b) = (code(1), code(2));
        let (own, shared) = once(&[("a", &a), ("b", &b)]);
        assert_eq!((own[1].1, own[1].0.as_str(), shared.lines().count()), (2, b.as_str(), 1));
    }

    #[test]
    fn copies_inside_one_program_all_stay() {
        let a = "// address 09000000, 8 bytes\nvoid FUN_09000000(void)\n\n{\n}\n\n// address 09000010, 8 bytes\nvoid FUN_09000010(void)\n\n{\n}\n\n";
        assert_eq!(once(&[("a", a)]).0[0].1, 2);
    }

    #[test]
    fn a_packed_disc_gives_the_same_bytes() {
        let plain: Vec<u8> = (0..5000u32).map(|i| if i < 2048 { 7 } else { (i * i >> 3) as u8 }).collect();
        let (mut index, mut body, start) = (vec![], vec![], 24 + 4 * 4);
        for (i, block) in plain.chunks(2048).enumerate() {
            index.push((start + body.len()) as u32 | if i == 1 { 1 << 31 } else { 0 });
            if i == 1 {
                body.extend(block);
            } else {
                let mut z = flate2::write::DeflateEncoder::new(vec![], Default::default());
                z.write_all(block).unwrap();
                body.extend(z.finish().unwrap());
            }
        }
        index.push((start + body.len()) as u32);
        let mut file = [&b"CISO"[..], &24u32.to_le_bytes(), &5000u64.to_le_bytes(), &2048u32.to_le_bytes(), &[1, 0, 0, 0]].concat();
        index.iter().for_each(|x| file.extend(x.to_le_bytes()));
        file.extend(body);
        let t = tempfile::tempdir().unwrap();
        let (cso, iso) = (t.path().join("a.cso"), t.path().join("a.iso"));
        fs::write(&cso, &file).unwrap();
        assert_eq!(fs::read(unpack_cso(&cso, &iso).unwrap()).unwrap(), plain);
        fs::write(&cso, &file[..file.len() - 900]).unwrap();
        assert!(unpack_cso(&cso, &iso).is_err());
    }

    #[test]
    fn one_ghidra_always_runs_and_the_next_waits_for_memory() {
        let (running, asked) = (Mutex::new((0, None)), std::cell::Cell::new(0));
        let one = turn(&running, || 0.0, Duration::ZERO, Duration::ZERO);
        let two = turn(&running, || { asked.set(asked.get() + 1); if asked.get() < 3 { 1.0 } else { 9.0 } }, Duration::ZERO, Duration::ZERO);
        assert_eq!((running.lock().unwrap().0, asked.get()), (2, 3));
        drop((one, two));
        assert_eq!(running.lock().unwrap().0, 0);
    }

    #[test]
    fn a_homebrew_has_its_program_inside() {
        let t = tempfile::tempdir().unwrap();
        let (file, mut pbp) = (t.path().join("EBOOT.PBP"), vec![0; 0x28]);
        pbp[..4].copy_from_slice(b"\0PBP");
        pbp[0x20..0x24].copy_from_slice(&0x28u32.to_le_bytes());
        pbp[0x24..0x28].copy_from_slice(&(0x28u32 + 100).to_le_bytes());
        pbp.extend(elf(3));
        pbp.extend([9; 50]);
        fs::write(&file, pbp).unwrap();
        assert!(is_container(&file).unwrap());
        let f = programs(&file, t.path()).unwrap();
        assert!(f.programs.len() == 1 && f.programs[0].main && f.programs[0].data == elf(3));
    }
}
