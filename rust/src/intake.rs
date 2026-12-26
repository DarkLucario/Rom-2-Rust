//! rom2rust intake: identify any program from its header and write its plan. Read-only.
//!
//! Never decrypts, cracks, or bypasses DRM/keys. Emits normalized reference.json,
//! port.toml, parity.md, and oracle-schema.md for any supported game or app container.
use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::bytes::{cut, hex, short, u16_at, u32_at, u32_be};
use crate::common::{self, Res, ending, file_name, stem, tail, write_text};
use crate::emulate::disc_system;
use crate::{flame, json as text, record};

pub type Facts = Map<String, Value>;

/// What platforms.json says about it.
pub fn platform(root: &Path, id: &str) -> Res<Value> {
    let all: Value = serde_json::from_str(&common::read_text(&root.join("platforms.json"))?).map_err(|e| format!("platforms.json: {e}"))?;
    all["platforms"].as_array().into_iter().flatten().find(|p| p["id"] == id).cloned().ok_or_else(|| format!("platforms.json has no {id}."))
}

/// Whether a tool named in platforms.json can be used on this PC.
fn installed(root: &Path, tool: &str) -> bool {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^)]*\)").unwrap());
    let (tools, sdk) = (common::tools(root), common::android_sdk().unwrap_or_default());
    // "rea (ghidra ARM)" -> rea; "splat / N64Recomp" -> either one will do
    NOTE.replace_all(tool, "").split('/').map(|x| x.trim().to_lowercase()).any(|name| {
        let known = match name.as_str() {
            "rea" | "ghidra" => tools.join("ghidra"),
            "jadx" => tools.join("jadx/bin/jadx.bat"),
            "apktool" => tools.join("apktool/apktool.jar"),
            "ffdec" => tools.join("ffdec"),
            "aapt" => sdk.join("build-tools/36.0.0/aapt.exe"),
            "adb" => sdk.join("platform-tools/adb.exe"),
            _ => PathBuf::new(),
        };
        known.exists() || !name.is_empty() && common::which(&name).is_some()
    })
}

pub fn sha256_file(path: &Path) -> Res<String> {
    let mut hash = Sha256::new();
    File::open(path).and_then(|mut f| {
        let mut room = vec![0; 1 << 20];
        loop {
            match f.read(&mut room)? {
                0 => return Ok(()),
                n => hash.update(&room[..n]),
            }
        }
    })
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(hex(&hash.finalize()))
}

pub fn ascii(data: &[u8]) -> String {
    data.iter().map(|b| if (32..127).contains(b) { *b as char } else { ' ' }).collect::<String>().trim().to_owned()
}

fn read_at(path: &Path, offset: u64, length: u64) -> Res<Vec<u8>> {
    let mut out = vec![];
    File::open(path).and_then(|mut f| {
        f.seek(SeekFrom::Start(offset))?;
        f.take(length).read_to_end(&mut out)
    })
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(out)
}

/// Name, first sector and bytes of the files on an ISO 9660 image. Damaged folders are skipped.
fn iso_files(path: &Path, max_depth: usize) -> Res<Vec<(String, u64, u64)>> {
    let place = |record: &[u8]| Some((u32_at(record, 2)? as u64, u32_at(record, 10)? as u64));
    let (lba, length) = place(&read_at(path, 16 * 2048 + 156, 34)?).ok_or_else(|| short(12))?;
    let (mut todo, mut seen, mut found) = (vec![(String::new(), lba, length, 1)], HashSet::new(), vec![]);
    while let Some((folder, lba, length, depth)) = todo.pop() {
        if seen.contains(&lba) || length > 16 << 20 {
            continue;
        }
        seen.insert(lba);
        let (data, mut at) = (read_at(path, lba * 2048, length)?, 0);
        while at < data.len() {
            let n = data[at] as usize;
            if n < 34 { // records never cross a sector
                at = (at / 2048 + 1) * 2048;
                continue;
            }
            let rec = cut(&data, at, at + n);
            at += n;
            if rec.len() < 34 {
                continue;
            }
            let raw = cut(rec, 33, 33 + rec[32] as usize);
            if matches!(raw, b"\0" | b"\x01" | b"") {
                continue;
            }
            let name: String = raw.iter().take_while(|b| **b != b';').map(|b| if b.is_ascii() { *b as char } else { '\u{fffd}' }).collect();
            let name = format!("{folder}/{name}");
            let (start, count) = place(rec).ok_or_else(|| short(12))?;
            if rec[25] & 2 == 0 {
                found.push((name, start, count));
            } else if depth < max_depth {
                todo.push((name, start, count, depth + 1));
            }
        }
    }
    Ok(found)
}

/// What code on a PSP disc can be read as it is. Encrypted programs are counted, never opened.
fn psp_disc_facts(path: &Path) -> Res<Facts> {
    let (mut main, mut readable, mut encrypted, mut code) = (Map::new(), 0, 0, 0);
    for (name, lba, length) in iso_files(path, 6)? {
        let up = name.to_uppercase();
        if up.contains("/UPDATE/") || !(up.ends_with(".PRX") || up.ends_with("BOOT.BIN")) {
            continue;
        }
        let state = match read_at(path, lba * 2048, 4)?.as_slice() { b"\x7fELF" => "readable", b"~PSP" | b"~SCE" => "encrypted", b"\0\0\0\0" => "blank", _ => "unknown" };
        if up.ends_with("BOOT.BIN") {
            main.insert(name.rsplit('/').next().unwrap_or(&name).to_owned(), json!(state));
        } else if state == "readable" {
            (readable, code) = (readable + 1, code + length);
        } else if state == "encrypted" {
            encrypted += 1;
        }
    }
    let ok = main.values().any(|x| x == "readable");
    let note = if ok { "The main program can be read." } else { "BLOCKED: the main program is encrypted. This pipeline does not decrypt it. Only the readable modules can be studied." };
    Ok(facts(json!({"container_format": "ISO 9660 (PSP)", "main_program": main, "readable_modules": readable, "readable_module_bytes": code, "encrypted_modules": encrypted, "note": note})))
}

fn facts(v: Value) -> Facts {
    if let Value::Object(o) = v { o } else { Map::new() }
}

/// Why this program cannot be read as it is, or None. Nothing here is ever decrypted.
pub fn encrypted_program(path: &Path) -> Res<Option<&'static str>> {
    let head = read_at(path, 0, 0x18)?;
    if [&b"~PSP"[..], b"~SCE", b"SCE\0", b"\x7fPKG"].contains(&cut(&head, 0, 4)) {
        return Ok(Some("this PlayStation program is encrypted. The pipeline does not decrypt it."));
    }
    if head.starts_with(b"XEX2") && head.len() == 0x18 {
        let count = u32_be(&head, 0x14).unwrap_or(0).min(512) as u64;
        for row in read_at(path, 0x18, count * 8)?.as_chunks::<8>().0 {
            let (key, place) = (u32_be(row, 0), u32_be(row, 4).unwrap_or(0) as u64);
            if key == Some(0x3FF) && read_at(path, place + 4, 2)? == b"\0\x01" {
                return Ok(Some("this Xbox 360 program is encrypted. The pipeline does not decrypt it."));
            }
        }
    }
    Ok(None)
}

/// (platform id, facts from the header), using magic bytes first, then the ending of the name.
pub fn detect_platform(path: &Path) -> Res<(&'static str, Facts)> {
    let _step = record::step("intake: detect_platform");
    let ext = ending(path);
    let ext = ext.as_str();
    let size = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    let head = read_at(path, 0, size.min(0x1000))?;
    let magic = cut(&head, 0, 4);
    let at = |from: usize, to: usize| cut(&head, from, to);
    let title = |from: usize, to: usize| ascii(at(from, to));
    let mut known = facts(json!({"container_bytes": size}));
    let mut say = |more: Value| known.extend(facts(more));

    // --- Archive / App containers ---
    if matches!(ext, ".apk" | ".aab") {
        return Ok(("apk", known));
    }
    if ext == ".ipa" {
        return Ok(("macho", known));
    }

    // --- Flash SWF ---
    if let Some(packed) = match at(0, 3) { b"FWS" => Some("none"), b"CWS" => Some("zlib"), b"ZWS" => Some("lzma"), _ => None } {
        say(json!({"swf_compression": packed, "swf_version": head.get(3)}));
        return Ok(("swf", known));
    }

    // --- WebAssembly ---
    if magic == b"\0asm" {
        say(json!({"wasm_version": u32_at(&head, 4)}));
        return Ok(("wasm", known));
    }

    // --- Windows PE (EXE / DLL) ---
    if head.starts_with(b"MZ") && head.len() >= 0x40 {
        let pe = read_at(path, u32_at(&head, 0x3C).unwrap_or(0) as u64, 24)?;
        if let (true, Some(machine)) = (pe.starts_with(b"PE\0\0"), u16_at(&pe, 4)) {
            say(json!({"arch": match machine { 0x014C => "x86".into(), 0x8664 => "x86_64".into(), 0xAA64 => "ARM64".into(), 0x01C4 => "ARM32".into(), x => format!("{x:#x}") }}));
        }
        return Ok(("exe", known));
    }

    // --- ELF ---
    if magic == b"\x7fELF" && head.len() >= 20 {
        let little = head[5] == 1;
        let machine = u16_at(&head, 18).map_or(0, |x| if little { x } else { x.swap_bytes() });
        let arch = match machine { 0x03 => "x86".into(), 0x3E => "x86_64".into(), 0x28 => "ARM32".into(), 0xB7 => "ARM64".into(), 0x08 => "MIPS".into(), 0x14 => "PowerPC".into(), 0x2A => "SH".into(), x => format!("{x:#x}") };
        say(json!({"arch": arch, "elf_class": if head[4] == 2 { "64-bit" } else { "32-bit" }, "endian": if little { "little" } else { "big" }}));
        let flags = u32_at(&head, 0x24).filter(|_| head[4] == 1).map_or(0, |x| if little { x } else { x.swap_bytes() }) & 0x00FF0000;
        let id = match machine {
            8 if flags == 0x00A20000 => "psp",
            8 if flags == 0x00920000 => "ps2",
            0x15 | 0x17 if head[7] == 0x66 => "ps3", // Cell OS: main processor or SPU program
            _ => "elf",
        };
        return Ok((id, known));
    }

    // --- Bare console programs ---
    if head.starts_with(b"PS-X EXE") {
        return Ok(("ps1", known));
    }
    if matches!(ext, ".dol" | ".rel" | ".rso") {
        return Ok(("gamecube", known));
    }
    if let Some(reason) = encrypted_program(path)? {
        say(json!({"note": format!("BLOCKED: {reason}")}));
        return Ok((match magic { b"SCE\0" | b"\x7fPKG" => "ps3", b"XEX2" => "xbox", _ => "psp" }, known));
    }

    // --- Mach-O ---
    if matches!(magic, b"\xfe\xed\xfa\xce" | b"\xfe\xed\xfa\xcf" | b"\xce\xfa\xed\xfe" | b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe") {
        return Ok(("macho", known));
    }

    // --- Nintendo GameCube (GCM / ISO): magic 0xC2339F3D at 0x1C ---
    if head.len() >= 0x60 && at(0x1C, 0x20) == b"\xc2\x33\x9f\x3d" {
        say(json!({"game_id": title(0, 6), "maker_code": title(4, 6), "disc_id": head[6], "version": head[7], "title": title(0x20, 0x60), "region_code": title(3, 4)}));
        return Ok(("gamecube", known));
    }

    // --- Nintendo Wii (ISO): magic 0x5D1C9EA3 at 0x18 ---
    if head.len() >= 0x60 && at(0x18, 0x1C) == b"\x5d\x1c\x9e\xa3" {
        say(json!({"game_id": title(0, 6), "disc_id": head[6], "version": head[7], "title": title(0x20, 0x60)}));
        return Ok(("wii", known));
    }

    // --- Wii WBFS / RVZ, Nintendo Switch (NRO / NSP / XCI / NSO) ---
    let container = if magic == b"WBFS" || ext == ".wbfs" {
        Some(("wii", "WBFS"))
    } else if magic == b"RVZ\x01" || ext == ".rvz" {
        Some(("wii", "RVZ"))
    } else if ext == ".nro" || at(0x10, 0x14) == b"NRO0" {
        Some(("switch", "NRO (homebrew executable)"))
    } else if ext == ".nso" || magic == b"NSO0" {
        Some(("switch", "NSO0"))
    } else if magic == b"PFS0" || ext == ".nsp" {
        Some(("switch", "NSP/PFS0 (encrypted titles require user-supplied keys)"))
    } else if at(0x100, 0x104) == b"HEAD" || ext == ".xci" {
        Some(("switch", "XCI (encrypted titles require user-supplied keys)"))
    } else {
        None
    };
    if let Some((id, format)) = container {
        say(json!({"container_format": format}));
        return Ok((id, known));
    }

    // --- PS3 and Xbox disc images ---
    let iso = size > 0x8800 && read_at(path, 0x8001, 5)? == b"CD001";
    if iso && iso_files(path, 2)?.iter().any(|x| x.0.to_uppercase().starts_with("/PS3_GAME/")) {
        say(json!({"container_format": "ISO 9660 (PS3)", "note": "BLOCKED: retail PS3 programs (EBOOT.BIN) are encrypted. This pipeline does not decrypt them."}));
        return Ok(("ps3", known));
    }
    if matches!(ext, ".iso" | ".xiso") {
        for place in [0x10000, 0x18310000, 0x2090000, 0xFDA0000] {
            if read_at(path, place, 20)? == b"MICROSOFT*XBOX*MEDIA" {
                say(json!({"container_format": "Xbox disc image"}));
                return Ok(("xbox", known));
            }
        }
    }

    // --- PSP disc image: the ISO 9660 system id says "PSP GAME" ---
    if iso && read_at(path, 0x8008, 8)? == b"PSP GAME" {
        known.extend(psp_disc_facts(path)?);
        return Ok(("psp", known));
    }

    // --- PSP CSO / PBP, Xbox 360 XEX / OG Xbox XISO, Nintendo 3DS ---
    let container = if magic == b"CISO" || ext == ".cso" {
        Some((if disc_system(path) == b"PLAYSTATION" { "ps2" } else { "psp" }, "CSO".into()))
    } else if magic == b"\0PBP" || ext == ".pbp" {
        Some(("psp", "PBP (PS1/PSP container)".into()))
    } else if magic == b"XEX2" || ext == ".xex" {
        Some(("xbox", "XEX2".into()))
    } else if ext == ".xiso" {
        Some(("xbox", "XISO".into()))
    } else if matches!(at(0x100, 0x104), b"NCSD" | b"NCCH") || matches!(ext, ".3ds" | ".cci" | ".cxi" | ".cia") {
        Some(("3ds", ext.trim_start_matches('.').to_uppercase()))
    } else {
        None
    };
    if let Some((id, format)) = container {
        say(json!({"container_format": format}));
        return Ok((id, known));
    }

    // --- Nintendo DS ---
    if matches!(ext, ".nds" | ".dsi") && head.len() >= 0x100 {
        say(json!({"title": title(0, 12), "game_code": title(12, 16), "maker_code": title(16, 18)}));
        return Ok(("nds", known));
    }

    // --- Game Boy Advance ---
    if ext == ".gba" && head.len() >= 0xC0 {
        say(json!({"title": title(0xA0, 0xAC), "game_code": title(0xAC, 0xB0), "maker_code": title(0xB0, 0xB2)}));
        return Ok(("gba", known));
    }

    // --- Game Boy / Game Boy Color ---
    if matches!(ext, ".gb" | ".gbc") && head.len() >= 0x150 {
        say(json!({"title": title(0x134, 0x143), "cgb_flag": format!("{:#x}", head[0x143])}));
        return Ok(("gbc", known));
    }

    // --- Nintendo 64 ---
    let order = match magic { b"\x80\x37\x12\x40" => "big (z64)", b"\x37\x80\x40\x12" => "byteswapped (v64)", b"\x40\x12\x37\x80" => "little (n64)", _ => "unknown" };
    if order != "unknown" || matches!(ext, ".z64" | ".n64" | ".v64") {
        say(json!({"byte_order": order, "title": if head.len() >= 0x34 { title(0x20, 0x34) } else { String::new() }}));
        return Ok(("n64", known));
    }

    // --- NES (iNES) ---
    if magic == b"NES\x1a" || ext == ".nes" {
        if magic == b"NES\x1a" && head.len() >= 16 {
            say(json!({"prg_banks_16k": head[4], "chr_banks_8k": head[5], "mapper": head[6] >> 4 | head[7] & 0xF0}));
        }
        return Ok(("nes", known));
    }

    // --- SNES ---
    if matches!(ext, ".sfc" | ".smc") {
        say(json!({"copier_header": size % 1024 == 512}));
        return Ok(("snes", known));
    }

    // --- Sega Genesis / Mega Drive ---
    if head.len() >= 0x110 && at(0x100, 0x104) == b"SEGA" || matches!(ext, ".md" | ".gen" | ".smd") {
        if head.len() >= 0x190 {
            say(json!({"title": title(0x120, 0x150), "product_code": title(0x180, 0x18E)}));
        }
        return Ok(("genesis", known));
    }

    // --- Dreamcast / Saturn ---
    if matches!(ext, ".cdi" | ".gdi") {
        return Ok(("dreamcast", known));
    }
    if ext == ".saturn" {
        return Ok(("saturn", known));
    }

    // --- PlayStation ISO hints (CD001 / SYSTEM.CNF) ---
    if matches!(ext, ".cue" | ".bin" | ".chd" | ".iso") {
        if size > 0x8008 && read_at(path, 0x8001, 5)? == b"CD001" {
            say(json!({"iso9660": true}));
            let volume = ascii(cut(&read_at(path, 0x8000, 0x80)?, 40, 72));
            if !volume.is_empty() {
                say(json!({"volume_id": volume}));
            }
            let start = match iso_files(path, 1)?.iter().find(|x| x.0.to_uppercase() == "/SYSTEM.CNF") {
                Some((_, lba, n)) => read_at(path, lba * 2048, *n)?,
                None => vec![],
            };
            let has = |what: &[u8]| memchr::memmem::find(&start, what).is_some();
            if has(b"BOOT2") {
                return Ok(("ps2", known));
            }
            if has(b"BOOT") {
                return Ok(("ps1", known));
            }
        }
        if ext == ".iso" {
            say(json!({"note": "Disc image with no known console marker. Name the system before choosing a route."}));
            return Ok(("generic", known));
        }
        return Ok(("ps1", known));
    }
    Ok(("generic", known))
}

fn apk_facts(root: &Path, apk: &Path, aapt: &Path) -> Res<Facts> {
    let failed = |e: String| format!("{}: {e}", apk.display());
    let zip = zip::ZipArchive::new(File::open(apk).map_err(|e| failed(e.to_string()))?).map_err(|e| failed(e.to_string()))?;
    let lib = Regex::new(r"\Alib/([\w-]+)/[^/]+\.so\z").unwrap();
    let dex = Regex::new(r"\Aclasses\d*\.dex\z").unwrap();
    let names: Vec<String> = zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).collect();
    let abis: Vec<String> = names.iter().filter_map(|n| Some(lib.captures(n)?[1].to_owned())).collect();
    let said = common::run([aapt.as_os_str(), "dump".as_ref(), "badging".as_ref(), apk.as_os_str()], root)?;
    let package = Regex::new(r"package: name='([\w.]+)'").unwrap().captures(&said).map_or_else(|| stem(apk), |m| m[1].to_owned());
    Ok(facts(json!({"package": package, "dex_files": names.iter().filter(|n| dex.is_match(n)).count(), "native_libraries": abis.len(), "abis": abis.iter().collect::<BTreeSet<_>>()})))
}

/// Puts the values in the places. A value may have braces of its own.
fn fill(form: &str, values: &[(&str, String)]) -> String {
    static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([A-Z]+)\}").unwrap());
    PLACE.replace_all(form, |m: &regex::Captures| values.iter().find(|x| x.0 == &m[1]).map_or(m[0].to_owned(), |x| x.1.clone())).into_owned()
}

pub fn write_intake(root: &Path, path: &Path, folder: Option<&Path>) -> Res<PathBuf> {
    let _step = record::step("intake: write_intake");
    let src = common::resolve(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !src.is_file() {
        return Err(format!("Expected a file: {}", src.display()));
    }
    let sha = sha256_file(&src)?;
    let (id, mut facts) = detect_platform(&src)?;
    let meta = platform(root, id)?;
    let aapt = common::android_sdk()?.join("build-tools/36.0.0/aapt.exe");
    if id == "apk" && aapt.is_file() {
        facts.extend(apk_facts(root, &src, &aapt)?);
    }
    if sha256_file(&src)? != sha {
        return Err("Input file changed during intake.".into());
    }
    let label = ["package", "title", "game_id"].iter().filter_map(|k| facts.get(*k)?.as_str()).find(|x| !x.is_empty()).map_or_else(|| stem(&src), str::to_owned);
    let dest = folder.map_or_else(|| flame::output(root).join("intake"), Path::to_path_buf).join(&sha);
    fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;

    let list = |name: &str| meta[name].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<String>>();
    let (ready, missing): (Vec<String>, Vec<String>) = list("re_tools").into_iter().partition(|t| installed(root, t));
    let source = src.to_string_lossy();
    let reference = json!({"platform_id": id, "platform_name": meta["name"], "cpu": meta["cpu"], "strategy": meta["strategy"], "re_tools": meta["re_tools"], "re_tools_ready": ready, "re_tools_missing": missing,
                           "bench_targets": meta["bench_targets"], "label": label, "sha256": sha, "bytes": fs::metadata(&src).map_or(0, |m| m.len()), "source": source, "facts": facts});
    write_text(&dest.join("reference.json"), &text::indented(&reference, 2, true))?;

    let say = |name: &str| meta[name].as_str().map(str::to_owned).unwrap_or_else(|| "None".into());
    let shown = |v: &Value| if let Some(s) = v.as_str() { s.to_owned() } else { text::dumps(v) };
    let screen = if meta["screen"].as_str().is_some_and(|s| !s.is_empty()) || meta["screen"].as_array().is_some_and(|s| !s.is_empty()) {
        format!("original = {}\nshape = {}\n", shown(&meta["screen"]), shown(&meta["shape"]))
    } else {
        "# The original has no fixed picture size.\n".into()
    };
    let toml = [("LABEL", json!(label)), ("ID", json!(id)), ("CPU", meta["cpu"].clone()), ("STRATEGY", meta["strategy"].clone()), ("SOURCE", json!(source)), ("SHA", json!(sha)), ("READY", json!(ready)),
                ("MISSING", json!(missing)), ("WIDE", meta["wide"].clone()), ("TARGETS", meta["bench_targets"].clone())];
    let toml: Vec<(&str, String)> = toml.iter().map(|(k, v)| (*k, text::dumps(v))).chain([("SCREEN", screen)]).collect();
    write_text(&dest.join("port.toml"), &fill(include_str!("intake_port.toml"), &toml))?;

    let names = |x: &[String]| if x.is_empty() { "none".to_owned() } else { x.join(", ") };
    let parity = [("LABEL", label.clone()), ("NAME", say("name")), ("ID", id.into()), ("CPU", say("cpu")), ("STRATEGY", say("strategy")), ("SHA", sha.clone()), ("READY", names(&ready)), ("MISSING", names(&missing)), ("TARGETS", list("bench_targets").join(", "))];
    for (file, content) in [("parity.md", fill(include_str!("intake_parity.md"), &parity)), ("oracle-schema.md", include_str!("intake_oracle.md").into())] {
        if !dest.join(file).exists() {
            write_text(&dest.join(file), &content)?;
        }
    }
    println!("[{id}] {} | {label} | strategy={}", say("name"), say("strategy"));
    println!("SHA-256: {sha}");
    println!("Facts: {}", text::dumps(&Value::Object(facts)));
    println!("RE tools ready: {}", names(&ready));
    if !missing.is_empty() {
        println!("Not installed: {}", missing.join(", "));
    }
    println!("Wrote: {}", dest.display());
    Ok(dest)
}

/// The intake command. A source folder is analysed by rust-anything; any other file by its header.
pub fn intake(root: &Path, path: &Path, folder: Option<&Path>) -> Res<PathBuf> {
    let _step = record::step("intake: intake");
    let source = common::resolve_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !source.is_dir() {
        return write_intake(root, path, folder);
    }
    let mark = hex(&Sha256::digest(source.to_string_lossy().to_lowercase()));
    let dest = folder.map_or_else(|| flame::output(root).join("intake"), Path::to_path_buf).join(format!("source-{}-{}", file_name(&source), &mark[..10]));
    fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    let plan = dest.join("plan.md");
    let said = common::run([common::rust_anything(root).as_os_str(), "analyze".as_ref(), source.as_os_str(), "-o".as_ref(), plan.as_os_str()], &dest)?;
    println!("{}", tail(&said, 1500));
    println!("[source] {}", source.display());
    println!("Wrote: {}", plan.display());
    Ok(dest)
}
