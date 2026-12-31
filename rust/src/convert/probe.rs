//! Gameplay evidence used by automatic recovery. Inputs are never substituted
//! for the user's parity route. An observed target is not a passing comparison.
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
const BASE: u32 = 0x08000000;
fn word(b: &[u8], a: u32) -> Option<u32> {
    let i = a.checked_sub(BASE)? as usize;
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}
fn call(rom: &[u8], lr: u32, target: u32, regs: &[u32]) -> bool {
    let bx = |op: u32, thumb: bool| {
        let r = if thumb {
            if op & 0xff87 != 0x4700 {
                return false;
            }
            (op >> 3) & 15
        } else {
            if op & 0x0ffffff0 != 0x012fff10 {
                return false;
            }
            op & 15
        };
        regs.get(r as usize) == Some(&target)
    };
    let ret = lr & !1;
    let Some(op) = ret.checked_sub(4).and_then(|a| word(rom, a)) else {
        return false;
    };
    if lr & 1 != 0 {
        let (hi, lo) = (op & 65535, op >> 16);
        if hi & 0xf800 == 0xf000 && lo & 0xf800 == 0xf800 {
            let rel = (((hi & 2047) << 12) | ((lo & 2047) << 1)) as i32;
            let dest = ret.wrapping_add_signed((rel << 9) >> 9);
            return (dest | 1) == target || word(rom, dest).is_some_and(|op| bx(op & 65535, true));
        }
        // Only a linked indirect transfer can justify a new indirect entry.
        hi == 0x46fe && bx(lo, true)
    } else {
        if op & 0x0f000000 == 0x0b000000 {
            let delta = ((op << 8) as i32) >> 6;
            let dest = ret.wrapping_add(4).wrapping_add_signed(delta);
            return dest == target || word(rom, dest).is_some_and(|op| bx(op, false));
        }
        bx(op, false) && ret.checked_sub(8).and_then(|a| word(rom, a)) == Some(0xe1a0e00f)
    }
}
fn unique_copy(rom: &[u8], bytes: &str) -> Option<u32> {
    if bytes.len() != 128 || !bytes.is_ascii() {
        return None;
    }
    let probe: Vec<u8> = (0..64)
        .map(|n| u8::from_str_radix(&bytes[n * 2..n * 2 + 2], 16).ok())
        .collect::<Option<_>>()?;
    if probe.iter().all(|b| *b == probe[0]) {
        return None;
    }
    let pos = memchr::memmem::find(rom, &probe)?;
    if pos % 2 != 0 || memchr::memmem::find(&rom[pos + 1..], &probe).is_some() {
        return None;
    }
    BASE.checked_add(pos as u32)
}
/// Functions that ran in RAM as a copy of code in the ROM: where they ran, and where they come from.
type Copies = BTreeSet<(u32, u32)>;

pub(super) fn copies(p: &Places) -> Copies {
    cards::read_json(&p.cards.join(DATA).join("probe.json"))
        .ok()
        .and_then(|x| serde_json::from_value(x["copies"].clone()).ok())
        .unwrap_or_default()
}

/// The address in the ROM of a function that ran in RAM. A function that was recovered at its place in RAM stays there.
pub(super) fn home(p: &Places, address: u32) -> Res<u32> {
    let (data, _) = cards::load(&p.cards)?;
    let known = crate::rom_calls::functions(Path::new(cards::text(&data, "root")))?;
    let source = copies(p).into_iter().find(|x| x.0 == address).map(|x| x.1);
    Ok(source.filter(|a| !known.contains_key(&(address as u64)) && known.contains_key(&(*a as u64))).unwrap_or(address))
}

/// Where the wanted functions can run too.
fn in_ram(wanted: &BTreeSet<u32>, copies: &Copies) -> BTreeSet<u32> {
    copies
        .iter()
        .flat_map(|(at, from)| [0, 1].map(|t| (at | t, from | t)))
        .filter(|x| wanted.contains(&x.1))
        .map(|x| x.0)
        .collect()
}

/// The states of wanted functions that ran in RAM get the name of the function in the ROM, where the recorder looks for them.
fn at_home(states: &mut [u8], wanted: &BTreeSet<u32>, copies: &Copies) {
    let mut from = 0;
    while from + 88 <= states.len() {
        let number = |i: usize| u32::from_le_bytes(states[from + i..from + i + 4].try_into().unwrap());
        let (key, size) = (number(4), number(12) as usize);
        let source = copies.iter().find(|x| x.0 == key & !1).map(|x| x.1 | key & 1);
        if let Some(a) = source.filter(|a| !wanted.contains(&key) && wanted.contains(a)) {
            states[from + 4..from + 8].copy_from_slice(&a.to_le_bytes());
        }
        from += 88 + 0x60c00 + size;
    }
}

/// States from an earlier run of functions that have none now. A finished card that is opened again by a better split needs its state again.
fn keep_states(states: &mut Vec<u8>, earlier: &[u8]) {
    let Ok(mut count) = valid_states(states) else { return };
    if valid_states(earlier).is_err() { return }
    let number = |x: &[u8], i: usize| u32::from_le_bytes(x[i..i + 4].try_into().unwrap());
    let each = |all: &[u8]| -> Vec<(u32, std::ops::Range<usize>)> {
        let (mut from, mut out) = (0, vec![]);
        while from < all.len() {
            let end = from + 88 + 0x60c00 + number(all, from + 12) as usize;
            out.push((number(all, from + 4), from..end));
            from = end;
        }
        out
    };
    let mut have: HashSet<u32> = each(states).into_iter().map(|x| x.0).collect();
    for (key, part) in each(earlier) {
        if count < 32 && have.insert(key) {
            states.extend_from_slice(&earlier[part]);
            count += 1;
        }
    }
}

/// The registers seen in RAM, once more for the function in the ROM.
fn samples_at_home(samples: &str, copies: &Copies) -> String {
    samples
        .lines()
        .filter_map(|row| {
            let (key, rest) = row.split_once('\t')?;
            let key = u32::from_str_radix(key, 16).ok()?;
            let source = copies.iter().find(|x| x.0 == key & !1)?.1 | key & 1;
            Some(format!("{source:08x}\t{rest}\n"))
        })
        .collect()
}

fn targets(p: &Places) -> Res<BTreeSet<u32>> {
    let mut wanted = BTreeSet::new();
    if !p.cards.join(DATA).join("cards.json").exists() {
        return Ok(wanted);
    }
    let (data, status) = cards::load(&p.cards)?;
    let names: HashSet<_> = cards::cards(&data)
        .iter()
        .filter(|c| cards::state(&status, cards::id(c)) == "blocked")
        .flat_map(|c| cards::strs(c, "defines"))
        .collect();
    if !names.is_empty() {
        for f in crate::rom_calls::functions(Path::new(cards::text(&data, "root")))?.values() {
            if names.contains(&f.name) {
                wanted.insert(f.address as u32 | u32::from(f.thumb));
            }
        }
    }
    Ok(wanted)
}
fn variant(frames: usize, phase: usize) -> String {
    let keys = [
        "START", "A", "RIGHT", "A", "DOWN", "B", "LEFT", "UP", "R", "L", "SELECT",
    ];
    let stride = [12, 8, 18, 24, 10][phase % 5];
    let offset = (phase * 3) % keys.len();
    (1..=frames)
        .step_by(stride)
        .enumerate()
        .map(|(i, n)| {
            let key = if i % 2 == 1 {
                "-"
            } else {
                keys[(i / 2 + offset) % keys.len()]
            };
            format!("{n} {key}\n")
        })
        .collect()
}
fn valid_states(bytes: &[u8]) -> Res<usize> {
    let mut rest = bytes;
    let mut count = 0;
    while !rest.is_empty() {
        if !rest.starts_with(b"R2E1") || rest.len() < 88 || count >= 32 {
            return Err("Invalid entry state header".into());
        }
        let size = u32::from_le_bytes(rest[12..16].try_into().unwrap()) as usize;
        if size == 0 || size > 0x1000000 {
            return Err("Bad mGBA state length".into());
        }
        rest = rest
            .get(88 + 0x60c00 + size..)
            .ok_or("Short entry snapshot")?;
        count += 1;
    }
    Ok(count)
}
pub(super) fn gather(root: &Path, exe: &Path, p: &Places, route: &Value) -> Res<()> {
    let _step = crate::record::step("Recovery / gameplay probes");
    let dir = p.cards.join(DATA);
    let tmp = tempfile::Builder::new()
        .prefix("rom2rust-probe-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let wanted = targets(p)?;
    let request = tmp.path().join("requested.txt");
    let rom = fs::read(&p.rom).map_err(|e| e.to_string())?;
    let frames = route["frames"].as_u64().ok_or("Missing route length")? as usize;
    let mut seen = BTreeSet::new();
    let mut discovered = BTreeSet::new();
    let mut ram = copies(p);
    let mut trials = vec![];
    let mut samples = String::new();
    let mut states = Vec::new();
    let mut saved = HashSet::new();
    let mut phase = 0;
    let mut best = 0;
    let mut retained = String::new();
    for i in 0..6 {
        write_text(
            &request,
            &format!(
                "0\n{}",
                wanted
                    .union(&in_ram(&wanted, &ram)) // the turn before can have found more of them
                    .map(|a| format!("{a:08x}\n"))
                    .collect::<String>()
            ),
        )?;
        let count = if i == 0 { frames } else { frames.min(1800) };
        let keys = if i == 0 {
            cards::text(route, "keys").to_owned()
        } else {
            variant(count, phase)
        };
        let input = tmp.path().join("buttons.txt");
        write_text(&input, &keys)?;
        let out = tmp.path().join(format!("trial-{i}"));
        step(
            root,
            exe,
            "Play the original",
            cmd![
                "emulate",
                &p.rom,
                "--out",
                &out,
                "--frames",
                count.to_string(),
                "--no-sound",
                "--input",
                &input,
                "--probe",
                &request
            ],
            &p.folder,
        )?;
        let before = seen.len();
        let observed = any_text(&out.join("entries.tsv"))?;
        let registers: std::collections::HashMap<_, _> = observed
            .lines()
            .filter_map(|row| {
                let mut fields = row.split('\t').map(|s| u32::from_str_radix(s, 16).ok());
                Some((fields.next()??, fields.collect::<Option<Vec<_>>>()?))
            })
            .collect();
        for row in any_text(&out.join("branches.tsv"))?.lines() {
            let mut f = row.split('\t');
            let mut number = || {
                f.next()
                    .and_then(|s| u32::from_str_radix(s, 16).ok())
                    .ok_or("Bad branch trace")
            };
            let key = number()?;
            let lr = number()?;
            seen.insert(key);
            if !call(
                &rom,
                lr,
                key,
                registers.get(&key).map_or(&[], Vec::as_slice),
            ) {
                continue;
            }
            let pc = key & !1;
            if (2..=3).contains(&(pc >> 24)) {
                if ram.len() < 128
                    && let Some(src) = f.nth(1).and_then(|b| unique_copy(&rom, b))
                {
                    ram.insert((pc, src));
                    discovered.insert(src | (key & 1));
                }
            } else if pc >= BASE && word(&rom, pc).is_some() {
                discovered.insert(key);
            }
        }
        let gained = seen.len() - before;
        let mut bytes = fs::read(out.join("entry.bin")).map_err(|e| e.to_string())?;
        let entries = valid_states(&bytes)?;
        at_home(&mut bytes, &wanted, &ram);
        let mut rest = bytes.as_slice();
        while !rest.is_empty() && saved.len() < 32 {
            let len = 88 + 0x60c00 + u32::from_le_bytes(rest[12..16].try_into().unwrap()) as usize;
            let key = u32::from_le_bytes(rest[4..8].try_into().unwrap());
            if saved.insert(key) {
                states.extend_from_slice(&rest[..len]);
            }
            rest = &rest[len..];
        }
        if i == 0 || gained > 0 {
            samples += &observed;
            samples += &samples_at_home(&observed, &ram);
        }
        if i > 0 {
            if gained > best {
                retained = keys;
                best = gained;
            }
            phase += if gained > 0 { 1 } else { 4 };
        }
        trials.push(json!({"new_targets":gained,"frames":count,"entry_states":entries}));
    }
    let prefix = crate::rom_calls::snapshot_of(&p.cards);
    if !prefix.is_empty() {
        keep_states(&mut states, &fs::read(format!("{prefix}.entry.bin")).unwrap_or_default());
    }
    keep_states(&mut states, &fs::read(dir.join("entry.bin")).unwrap_or_default());
    fs::write(dir.join("entry.bin"), states).map_err(|e| e.to_string())?;
    cards::write_whole(&dir.join("probe.tsv"), &samples)?;
    cards::write_whole(&dir.join("explore.txt"), &retained)?;
    cards::write_whole(
        &dir.join("executed.txt"),
        &discovered
            .iter()
            .map(|k| format!("{k:08x}\n"))
            .collect::<String>(),
    )?;
    if !prefix.is_empty() {
        fs::copy(dir.join("entry.bin"), format!("{prefix}.entry.bin"))
            .map_err(|e| e.to_string())?;
    }
    let report = json!({"seconds":started.elapsed().as_secs_f64(),"trials":trials,"entries":saved.len(),"targets":seen.len(),"linked":discovered.len(),"copies":ram,"requested":wanted.len(),"best_gain":best});
    cards::write_whole(&dir.join("probe.json"), &report.to_string())?;
    println!(
        "Gameplay observed {} targets and captured {} entry states.",
        seen.len(),
        saved.len()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_ordinary_branches_mismatched_calls_and_ambiguous_ram() {
        let bl = 0xf802f000u32.to_le_bytes();
        assert!(call(&bl, BASE + 5, BASE + 9, &[]));
        assert!(!call(&bl, BASE + 5, BASE + 7, &[]));
        assert!(!call(&[0; 4], BASE + 5, BASE + 9, &[]));
        let indirect = 0x471846feu32.to_le_bytes();
        assert!(call(&indirect, BASE + 5, BASE + 41, &[0, 0, 0, BASE + 41]));
        assert!(!call(&indirect, BASE + 5, BASE + 41, &[0, 0, 0, BASE + 43]));
        let bytes: Vec<u8> = (0..64).collect();
        let hex = crate::bytes::hex(&bytes);
        assert_eq!(unique_copy(&bytes, &hex), Some(BASE));
        assert_eq!(unique_copy(&bytes.repeat(2), &hex), None);
        assert!(valid_states(b"R2E1").is_err());
        assert_ne!(variant(240, 0), variant(240, 1));
        assert_ne!(variant(240, 1), variant(240, 4));
    }

    #[test]
    fn a_function_that_runs_in_ram_is_found_at_its_place_in_the_rom() {
        let copies = Copies::from([(0x0300404C, 0x080AE904), (0x03005F40, 0x080B172C)]);
        let wanted = BTreeSet::from([0x080AE905, 0x08000119]);
        assert_eq!(in_ram(&wanted, &copies), BTreeSet::from([0x0300404D]));

        let state = |key: u32, last: u8| {
            let mut x = vec![last; 88 + 0x60c00 + 4];
            x[..4].copy_from_slice(b"R2E1");
            x[4..8].copy_from_slice(&key.to_le_bytes());
            x[12..16].copy_from_slice(&4u32.to_le_bytes());
            x
        };
        // the second is wanted under its own name, and nobody wants the third
        let mut all = [state(0x0300404D, 1), state(0x08000119, 2), state(0x03005F40, 3)].concat();
        at_home(&mut all, &wanted, &copies);
        assert_eq!(all, [state(0x080AE905, 1), state(0x08000119, 2), state(0x03005F40, 3)].concat());
        assert_eq!(valid_states(&all).unwrap(), 3);

        // what an earlier run saw stays, unless this one saw it again
        let mut now = state(0x08000119, 9);
        keep_states(&mut now, &all);
        assert_eq!(now, [state(0x08000119, 9), state(0x080AE905, 1), state(0x03005F40, 3)].concat());
        keep_states(&mut now, b"no states");
        assert_eq!(valid_states(&now).unwrap(), 3);

        assert_eq!(samples_at_home("0300404d\t1\t2\n08000119\t3\n", &copies), "080ae905\t1\t2\n");
    }
}

pub(super) fn focus(root: &Path, exe: &Path, p: &Places, a: u32) -> Res<bool> {
    let prefix = crate::rom_calls::snapshot_of(&p.cards);
    if prefix.is_empty() {
        return Ok(false);
    }
    let route = gameplay::analysis_route(p)?;
    let tmp = tempfile::Builder::new()
        .prefix("rom2rust-entry-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let out = tmp.path().join("target");
    let input = tmp.path().join("keys.txt");
    let targets = tmp.path().join("entries.txt");
    let (wanted, copies) = (BTreeSet::from([a, a | 1]), copies(p));
    write_text(&targets, &wanted.union(&in_ram(&wanted, &copies)).map(|a| format!("{a:08x}\n")).collect::<String>())?;
    write_text(&input, cards::text(&route, "keys"))?;
    step(
        root,
        exe,
        "Play the original",
        cmd![
            "emulate",
            &p.rom,
            "--out",
            &out,
            "--frames",
            route["frames"].to_string(),
            "--no-sound",
            "--input",
            &input,
            "--probe",
            &targets
        ],
        &p.folder,
    )?;
    let mut bytes = fs::read(out.join("entry.bin")).map_err(|e| e.to_string())?;
    if valid_states(&bytes)? == 0 {
        return Ok(false);
    }
    at_home(&mut bytes, &wanted, &copies);
    keep_states(&mut bytes, &fs::read(format!("{prefix}.entry.bin")).unwrap_or_default());
    fs::write(format!("{prefix}.entry.bin"), bytes).map_err(|e| e.to_string())?;
    Ok(true)
}
