//! Project-local, immutable GBA import. FinishRom always starts from the same
//! pre-recovery state so deleted functions do not survive a rule change.
use super::*;
use crate::batch;
use std::fs;
use std::time::{Duration, Instant};

/// GB that Ghidra needs besides its heap: the rest of Java, and the decompiler that runs next to it.
const BESIDE: f64 = 1.0;
// What Java says when Windows gives it no memory. A full heap (OutOfMemoryError) is something else: waiting does not help there.
re!(STARVED, r"insufficient memory for the Java Runtime|Could not reserve enough space|[Nn]ative memory allocation \(|errno=1455");

/// GB that Ghidra can take at most, by the limits that its start script reads.
fn need(limits: [Option<String>; 2]) -> f64 {
    let gb = |x: String| {
        let x = x.trim().to_ascii_uppercase();
        let (n, unit) = x.split_at(x.find(|c: char| !c.is_ascii_digit()).unwrap_or(x.len()));
        let part = match unit { "T" => 1024.0, "G" => 1.0, "M" => 1.0 / 1024.0, "K" => 1.0 / 1048576.0, "" => 1.0 / 1073741824.0, _ => return None };
        n.parse::<f64>().ok().map(|n| n * part)
    };
    limits.into_iter().flatten().find_map(gb).unwrap_or(2.0) + BESIDE
}

/// Starts Ghidra when there is memory for it. Other programs can still take it all while Ghidra runs: then it starts once more, after `clean`.
pub(super) fn start(cmd: &[OsString], minutes: u64, clean: &dyn Fn() -> Res<()>) -> Res<leash::Said> {
    let folder = std::env::current_dir().map_err(err)?;
    let limit = |name: &str| std::env::var(name).ok();
    let need = need([limit("GHIDRA_HEADLESS_MAXMEM"), limit("GHIDRA_MAXMEM")]) + batch::ROOM;
    patient(need, Duration::from_secs(1800), Duration::from_secs(5), &|| [batch::free_memory(), batch::free_promise()], &|| leash::output(cmd, &folder, minutes * 90), clean)
}

fn patient(need: f64, most: Duration, pause: Duration, free: &dyn Fn() -> [f64; 2], run: &dyn Fn() -> Res<leash::Said>, clean: &dyn Fn() -> Res<()>) -> Res<leash::Said> {
    let mut again = true;
    loop {
        let (began, mut told) = (Instant::now(), false);
        loop {
            let [now, promise] = free();
            if now >= need && promise >= need {
                break;
            }
            if began.elapsed() >= most {
                return Err(format!("Too little memory is free for Ghidra: it needs {need:.1} GB, {now:.1} GB are free, and Windows can still give out {promise:.1} GB. Close other programs and start the same command again."));
            }
            if !std::mem::replace(&mut told, true) {
                println!("  Only {:.1} GB of memory is free. Ghidra waits for {need:.1} GB.", now.min(promise));
            }
            std::thread::sleep(pause);
        }
        let done = run()?;
        if !STARVED.is_match(&done.text) {
            return Ok(done);
        }
        if !std::mem::replace(&mut again, false) {
            return Err("Ghidra ended twice because other programs took the memory. Close some of them and start the same command again.".into());
        }
        println!("  Ghidra ended because other programs took the memory. It starts once more.");
        clean()?;
    }
}

/// Takes away what an import that broke off left of its project.
pub(super) fn unmade(folder: &Path, name: &str) -> Res<()> {
    for ending in ["gpr", "rep", "lock", "lock~"] {
        let path = folder.join(format!("{name}.{ending}"));
        let done = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        if let Err(e) = done && e.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("{}: {e}", path.display()));
        }
    }
    Ok(())
}

pub(crate) fn installation(root: &Path) -> Res<String> {
    let file = common::tools(root).join("ghidra/Ghidra/application.properties");
    Ok(hex(&Sha256::digest(
        fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?,
    )))
}

fn import_key(root: &Path, scripts: &Path, image: &Path, before: &[String]) -> Res<String> {
    let mut h = Sha256::new();
    h.update(installation(root)?);
    let dir = image.parent().ok_or("Missing Ghidra input directory")?;
    // The plan records temporary paths to copied RAM blocks. Bind their
    // contents, not the random workspace name, into the database identity.
    let mut files = fs::read_dir(dir)
        .map_err(err)?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(err)?;
    files.sort_by_key(|e| e.file_name());
    for e in files {
        h.update(e.file_name().as_encoded_bytes());
        let bytes = if e.file_name() == "plan.txt" {
            any_text(&e.path())?
                .replace(&*dir.to_string_lossy(), "<tmp>")
                .into_bytes()
        } else {
            fs::read(e.path()).map_err(err)?
        };
        h.update(Sha256::digest(bytes));
    }
    h.update(fs::read(scripts.join("PrepareRom.java")).map_err(err)?);
    for arg in before {
        h.update(arg.replace(&*dir.to_string_lossy(), "<tmp>"));
        h.update([0]);
    }
    Ok(hex(&h.finalize()))
}
fn err(e: std::io::Error) -> String {
    e.to_string()
}

fn import(
    folder: &Path,
    ghidra: &Path,
    scripts: &Path,
    image: &Path,
    before: &[String],
    minutes: u64,
) -> Res<()> {
    let mut cmd = cmd![
        ghidra,
        folder,
        "base",
        "-import",
        image,
        "-scriptPath",
        scripts
    ];
    cmd.extend(before.iter().map(OsString::from));
    cmd.extend(cmd!["-analysisTimeoutPerFile", (minutes * 60).to_string()]);
    let run = start(&cmd, minutes, &|| unmade(folder, "base"))?;
    if run.code != 0
        || !run.text.contains("PREPARED ")
        || !folder.join("base.gpr").is_file()
        || run.text.contains("Analysis timed out")
    {
        if run.text.contains("OutOfMemoryError") {
            return Err("Ghidra ran out of memory during import. Set GHIDRA_HEADLESS_MAXMEM to more than its usual 2G, for example 6G, and try again.".into());
        }
        return Err(format!("Ghidra import failed. {}", tail(&run.text, 1300)));
    }
    Ok(())
}

pub(super) struct Replay<'a> {
    pub root: &'a Path,
    pub ghidra: &'a Path,
    pub image: &'a Path,
    pub before: &'a [String],
    pub target: &'a Path,
    pub previous: Option<&'a Path>,
    pub minutes: u64,
}
impl Replay<'_> {
    pub(super) fn run(&self) -> Res<String> {
        let Self {
            root,
            ghidra,
            image,
            before,
            target,
            previous,
            minutes,
        } = *self;
        let out = target.parent().ok_or("Missing export directory")?;
        let home = out
            .parent()
            .ok_or("Missing cards directory")?
            .join("ghidra-cache");
        fs::create_dir_all(&home).map_err(err)?;
        let scripts = packed::folder(root)?.join("ghidra_scripts");
        let key = import_key(root, &scripts, image, before)?;
        let index = home.join(format!("{key}.txt"));
        let existing = fs::read_to_string(&index)
            .ok()
            .filter(|s| {
                s.starts_with("base-") && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            .map(|s| home.join(s))
            .filter(|x| x.join("base.gpr").is_file() && x.join("base.rep").is_dir());
        let exporter = hex(&Sha256::digest(
            fs::read(scripts.join("ExportPseudoC.java")).map_err(err)?,
        ));
        let identity = format!("{key}:{exporter}");
        let cache = previous.and_then(|prev| {
            let source = prev.join(".functions.tsv");
            let mark = fs::read_to_string(prev.join(".functions.sha")).ok()?;
            let digest = hex(&Sha256::digest(fs::read(&source).ok()?));
            (mark == format!("{identity}:{digest}")).then_some(source)
        });
        // Ghidra rejects dot-prefixed path components (including .tmp).
        // Stage only its database in that case, leaving the project in place.
        let stage = || -> Res<Option<tempfile::TempDir>> {
            if home
                .components()
                .any(|x| x.as_os_str().to_string_lossy().starts_with('.'))
            {
                return tempfile::Builder::new()
                    .prefix("rom2rust-db-")
                    .tempdir()
                    .map(Some)
                    .map_err(err);
            }
            Ok(None)
        };
        let fresh = || -> Res<PathBuf> {
            let dir = tempfile::Builder::new()
                .prefix("base-")
                .tempdir_in(&home)
                .map_err(err)?;
            let tmp = stage()?;
            let db = tmp.as_ref().map_or(dir.path(), |d| d.path());
            import(db, ghidra, &scripts, image, before, minutes)?;
            if tmp.is_some() {
                common::copy_tree(db, dir.path()).map_err(err)?;
            }
            Ok(dir.keep())
        };
        let process = |folder: &Path, cache: Option<&Path>| -> Res<String> {
            let tmp = stage()?;
            if let Some(d) = &tmp {
                common::copy_tree(folder, d.path()).map_err(err)?;
            }
            let folder = tmp.as_ref().map_or(folder, |d| d.path());
            let verified = out.join("verified-entries.tsv");
            let linked = out.parent().unwrap().join(DATA).join("executed.txt");
            let cmd = cmd![
                ghidra,
                folder,
                "base",
                "-process",
                "-readOnly",
                "-noanalysis",
                "-scriptPath",
                &scripts,
                "-postScript",
                "FinishRom.java",
                if linked.exists() {
                    linked.as_path()
                } else {
                    Path::new("NONE")
                },
                if verified.exists() { verified.as_path() } else { Path::new("NONE") },
                "-postScript",
                "ExportPseudoC.java",
                target,
                "rom",
                cache.unwrap_or(Path::new("NONE"))
            ];
            let run = start(&cmd, minutes, &|| Ok(()))?;
            if run.code != 0
                || !run.text.contains("RENAMED ")
                || !run.text.contains("EXPORTED ")
                || !run.text.contains("INCREMENTAL ")
            {
                let reason = run
                    .text
                    .lines()
                    .filter(|l| {
                        l.contains("ERROR") || l.contains("Exception") || l.contains("error:")
                    })
                    .take(8)
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!(
                    "Ghidra recovery failed. {reason}\n{}",
                    tail(&run.text, 650)
                ));
            }
            Ok(run.text)
        };
        let import_started = std::time::Instant::now();
        let mut reused = existing.is_some();
        let mut folder = match existing {
            Some(x) => x,
            None => fresh()?,
        };
        let import_seconds = import_started.elapsed().as_secs_f64();
        let recovery_started = std::time::Instant::now();
        let done = match process(&folder, cache.as_deref()) {
            Ok(x) => x,
            Err(e) if reused || cache.is_some() => {
                println!("Cached recovery failed. Retrying with a clean import. {e}");
                folder = fresh()?;
                reused = false;
                process(&folder, None)?
            }
            Err(e) => return Err(e),
        };
        let digest = hex(&Sha256::digest(
            fs::read(out.join(".functions.tsv")).map_err(err)?,
        ));
        write_whole(&out.join(".functions.sha"), &format!("{identity}:{digest}"))?;
        write_whole(&index, &folder.file_name().unwrap().to_string_lossy())?;
        let stats = any_text(&out.join("recovery.json"))?;
        let mut stats: Value = serde_json::from_str(&stats).map_err(|e| e.to_string())?;
        stats["import_seconds"] = json!(import_seconds);
        stats["recovery_seconds"] = json!(recovery_started.elapsed().as_secs_f64());
        stats["reused_import"] = json!(reused);
        write_whole(&out.join("recovery.json"), &stats.to_string())?;
        println!("Ghidra recovery {stats}");
        Ok(done)
    }
}

// The data analyser follows references across the image. Reuse a complete
// classification only when every input to that pass still matches.
pub(super) fn reuse_regions(previous: &Path, out: &Path) -> Res<bool> {
    let outputs = ["pieces.tsv", "unpackers.json", "watch.tsv"];
    if !outputs.iter().all(|name| previous.join(name).is_file()) {
        return Ok(false);
    }
    for name in ["recovered.c", "functions.tsv", "memory.tsv", "pcode.tsv"] {
        let digest = |path: PathBuf| -> Res<_> {
            let mut h = Sha256::new();
            let mut input = fs::File::open(path).map_err(err)?;
            let mut buffer = [0u8; 65536];
            loop {
                let n = std::io::Read::read(&mut input, &mut buffer).map_err(err)?;
                if n == 0 {
                    break;
                }
                h.update(&buffer[..n]);
            }
            Ok(h.finalize())
        };
        if digest(previous.join(name))? != digest(out.join(name))? {
            return Ok(false);
        }
    }
    for name in outputs.into_iter().chain(["data"]) {
        let src = previous.join(name);
        if src.exists() {
            common::copy_tree(&src, &out.join(name)).map_err(err)?;
        }
    }
    println!("Unchanged recovery and route. Reused the previous region analysis.");
    Ok(true)
}

#[test]
#[ignore = "PC integration with the installed Ghidra and NDK"]
fn cold_and_incremental_exports_match() {
    use crate::made::{CRT, GBA, fill, link};
    let t = tempfile::Builder::new()
        .prefix("ghidra-check-")
        .tempdir_in(common::root().unwrap().join("output"))
        .unwrap();
    let dir = t.path();
    let (cart, _) = link(
        &dir.join("src"),
        0x08000000,
        &[
            ("crt.s", CRT),
            ("game.c", include_str!("../../tests/recovered/game.c")),
        ],
        GBA,
    );
    let rom = dir.join("Probe.gba");
    fs::write(&rom, fill(cart, 32768, 0)).unwrap();
    fs::create_dir(dir.join(DATA)).unwrap();
    fs::write(
        dir.join(DATA).join("analysis-route.json"),
        r#"{"frames":10,"keys":""}"#,
    )
    .unwrap();
    let cold = super::recover(&rom, &dir.join("recovered"), 10, None, false).unwrap();
    assert!(cold.join(".functions.sha").exists());
    let warm = super::recover(&rom, &dir.join("analysis-2"), 10, Some(&cold), true).unwrap();
    let stats = crate::cards::read_json(&warm.join("recovery.json")).unwrap();
    assert_eq!(stats["reused_import"], true);
    assert!(stats["reused"].as_u64().unwrap() > 0, "{stats}");
    assert_eq!(stats["reused_regions"], true);
    assert_eq!(stats["decompiled"], 0);
    assert_eq!(stats["inferred"], 0);
    // Simulate a rule that changes one leaf's fingerprint. Its old callers
    // must be reconsidered, but unrelated symbols should hit the cache.
    let cache = warm.join(".functions.tsv");
    let manifest = warm.join(".functions.sha");
    let rows = any_text(&cache).unwrap();
    let targets: HashSet<_> = rows
        .lines()
        .flat_map(|row| row.split('\t').nth(2).unwrap().split(','))
        .collect();
    let leaf = rows
        .lines()
        .find(|row| {
            let x: Vec<_> = row.split('\t').collect();
            targets.contains(x[0]) && x[2].is_empty()
        })
        .unwrap();
    let prior = any_text(&manifest).unwrap();
    let key = prior.rsplit_once(':').unwrap().0;
    let edited = rows.replacen(leaf.split('\t').nth(1).unwrap(), "stale", 1);
    fs::write(cache, &edited).unwrap();
    fs::write(
        manifest,
        format!("{key}:{}", hex(&Sha256::digest(edited.as_bytes()))),
    )
    .unwrap();
    let changed = super::recover(&rom, &dir.join("analysis-3"), 10, Some(&warm), true).unwrap();
    let subset = crate::cards::read_json(&changed.join("recovery.json")).unwrap();
    assert_eq!(subset["reused_import"], true);
    assert_eq!(subset["inferred"], subset["decompiled"]);
    assert!(subset["decompiled"].as_u64().unwrap() > 1, "{subset}");
    assert!(subset["reused"].as_u64().unwrap() > 0, "{subset}");
    for candidate in [&warm, &changed] {
        for file in [
            "recovered.c",
            "functions.tsv",
            "memory.tsv",
            "pcode.tsv",
            "pieces.tsv",
        ] {
            assert_eq!(
                any_text(&cold.join(file)).unwrap(),
                any_text(&candidate.join(file)).unwrap(),
                "{file}"
            );
        }
    }
}

#[test]
fn ghidra_waits_for_memory_and_starts_once_more() {
    use std::cell::Cell;
    let some = |x: &str| Some(x.to_owned());
    assert_eq!(need([None, None]), 3.0);
    assert_eq!(need([some("6G"), some("4g")]), 7.0);
    assert_eq!(need([None, some("4096m")]), 5.0);
    assert_eq!(need([some("much"), None]), 3.0);

    let ms = Duration::from_millis;
    let (asked, runs, cleaned) = (Cell::new(0), Cell::new(0), Cell::new(0));
    let count = |c: &Cell<i32>| { c.set(c.get() + 1); c.get() };
    let dead = "# There is insufficient memory for the Java Runtime Environment to continue.";
    let said = |code, text: &str| Ok(leash::Said { code, text: text.into() });
    let clean = || { count(&cleaned); Ok(()) };
    let reset = || for c in [&asked, &runs, &cleaned] { c.set(0) };

    // Both kinds of memory must be there before it starts.
    let free = || match count(&asked) { 1 => [1.0, 9.0], 2 => [9.0, 1.0], _ => [9.0, 9.0] };
    assert_eq!(patient(5.0, ms(5000), ms(1), &free, &|| { count(&runs); said(0, "EXPORTED") }, &clean).unwrap().text, "EXPORTED");
    assert_eq!((asked.get(), runs.get(), cleaned.get()), (3, 1, 0));
    // It does not start at all without it.
    reset();
    let e = patient(5.0, ms(5), ms(1), &|| [1.0, 9.0], &|| { count(&runs); said(0, "") }, &clean).err().unwrap();
    assert!(e.contains("needs 5.0 GB, 1.0 GB are free"), "{e}");
    assert_eq!(runs.get(), 0);
    // The memory went away while it ran: once more, and only once.
    let plenty = || [9.0, 9.0];
    let done = patient(5.0, ms(5), ms(1), &plenty, &|| if count(&runs) == 1 { said(1, dead) } else { said(0, "EXPORTED") }, &clean).unwrap();
    assert_eq!((done.code, runs.get(), cleaned.get()), (0, 2, 1));
    reset();
    assert!(patient(5.0, ms(5), ms(1), &plenty, &|| { count(&runs); said(1, dead) }, &clean).err().unwrap().contains("ended twice"));
    assert_eq!(runs.get(), 2);
    // Other failures, a full heap among them, are for the caller.
    reset();
    assert_eq!(patient(5.0, ms(5), ms(1), &plenty, &|| { count(&runs); said(1, "java.lang.OutOfMemoryError") }, &clean).unwrap().code, 1);
    assert_eq!((runs.get(), cleaned.get()), (1, 0));
}

#[test]
fn a_broken_import_leaves_nothing_behind() {
    let t = tempfile::tempdir().unwrap();
    let file = |x: &str| t.path().join(x);
    fs::create_dir_all(file("base.rep/idata")).unwrap();
    for x in ["base.gpr", "base.lock", "base.rep/idata/a", "probe.rom"] { fs::write(file(x), "").unwrap() }
    unmade(t.path(), "base").unwrap();
    unmade(t.path(), "base").unwrap();
    let left: Vec<_> = fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["probe.rom"]);
}

#[test]
fn import_identity_tracks_blocks_and_plan_not_temporary_paths() {
    let temp = tempfile::tempdir().unwrap();
    let scripts = temp.path();
    fs::write(scripts.join("PrepareRom.java"), "rule").unwrap();
    let root = common::root().unwrap();
    if installation(&root).is_err() {
        return;
    }
    let key = |name: &str, ram: u8, mode: &str| {
        let path = scripts.join(name);
        fs::create_dir_all(&path).unwrap();
        let block = path.join("RAM");
        let plan = path.join("plan.txt");
        let image = path.join("probe.rom");
        fs::write(&image, [1, 2, 3]).unwrap();
        fs::write(&block, [ram]).unwrap();
        fs::write(&plan, format!("part\t{}\t{mode}", block.display())).unwrap();
        import_key(&root, scripts, &image, &[plan.display().to_string()]).unwrap()
    };
    let first = key("a", 1, "T");
    assert_eq!(first, key("b", 1, "T"));
    assert_ne!(first, key("b", 2, "T"));
    assert_ne!(first, key("b", 1, "A"));
    fs::write(scripts.join("PrepareRom.java"), "new").unwrap();
    assert_ne!(first, key("b", 1, "T"));
}
