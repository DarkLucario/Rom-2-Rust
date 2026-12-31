//! Exercise the real convert command with a generated GBA program and no game assets.
mod both;
use both::roms::*;
use std::fs;

#[test]
#[ignore = "runs Ghidra and the Android toolchain"]
fn convert_records_playback_and_packages_an_app() {
    run_fixture(false);
}

#[test]
#[ignore = "diagnostic replay with Ghidra, without APK packaging"]
fn inspect_arm7_replay() {
    run_fixture(true);
}

fn run_fixture(inspect: bool) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("Synthetic replay");
    fs::create_dir(&project).unwrap();
    let (cart, _) = link(
        &root.join("src"),
        0x08000000,
        &[("crt.s", CRT), ("game.c", include_str!("recovered/game.c"))],
        GBA,
    );
    let rom = root.join("Probe.gba");
    fs::write(&rom, fill(cart, 32768, 0)).unwrap();
    fs::write(
        project.join("gameplay.json"),
        r#"{"frames":10,"input":"2 A\n4 -"}"#,
    )
    .unwrap();
    let player = "headless/gba/gba-headless.exe";
    fs::create_dir_all(root.join("headless/gba")).unwrap();
    fs::copy(both::repo().join(player), root.join(player)).unwrap();
    for (n, samples) in [(1, 80), (5, 2276), (10, 5016)] {
        let reference = root.join(format!("reference-{n}"));
        let measured = std::process::Command::new(root.join(player))
            .arg(&rom)
            .arg("--out")
            .arg(&reference)
            .arg("--frames")
            .arg(n.to_string())
            .status()
            .unwrap();
        assert!(measured.success());
        assert_eq!(
            fs::metadata(reference.join("sound.wav")).unwrap().len(),
            44 + 4 * samples
        );
    }
    fn sources(from: &std::path::Path, to: &std::path::Path) {
        fs::create_dir_all(to).unwrap();
        for item in fs::read_dir(from).unwrap().flatten() {
            let dest = to.join(item.file_name());
            if item.file_type().unwrap().is_dir() {
                sources(&item.path(), &dest);
            } else {
                fs::copy(item.path(), dest).unwrap();
            }
        }
    }
    for part in ["headless/gba/mgba/src/arm", "headless/gba/mgba/include"] {
        sources(&both::repo().join(part), &root.join(part));
    }
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_rom2rust"))
        .env("ROM2RUST_ROOT", root)
        .env("ROM2RUST_TOOLS", rom2rust::common::tools(&both::repo()))
        .arg("convert")
        .arg(&rom)
        .arg(&project)
        .args(inspect.then_some("--no-apk"))
        .current_dir(root)
        .status()
        .unwrap();
    let report = fs::read_to_string(project.join("REPORT.md")).unwrap();
    let result =
        rom2rust::cards::read_json(&project.join("cards/.rom2rust/gameplay.json")).unwrap();
    assert_eq!(result["stages"].as_array().unwrap().len(), 7);
    assert_eq!(result["stages"][1]["status"], "unconfigured");
    assert!(
        inspect || report.contains("Private ARM64 debug-signed APK"),
        "{report}"
    );
    assert!(report.contains("frames produced"), "{report}");
    assert!(report.contains("10 of 10 frames produced"), "{report}");
    assert!(!report.contains("Interpreter fallback"), "{report}");
    assert!(!project.join("cards/.rom2rust/fallback-hits.json").exists());
    assert!(report.contains("Pictures at the same frame: 10 matched"), "{report}");
    assert!(!report.contains("io first differs at byte 0x4 ("), "{report}");
    assert!(!report.contains("ewram first differs"), "{report}");
    assert!(!report.contains("PCM difference"), "{report}");
    // Pictures, memory, saves and sound are all the original's. So there is no list of writes that explains a difference.
    assert_eq!(result["passed"], true, "{report}");
    assert!(!report.contains("write difference"), "{report}");
    assert!(status.success(), "{report}");
    assert!(!report.contains("played in an earlier run"), "{report}");
    let cards = project.join("cards");
    let suite = rom2rust::cards::read_json(&project.join("regression.json")).unwrap();
    assert_eq!(suite["checks"].as_array().unwrap().len(), 2);
    assert!(
        suite["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["passed"] == true)
    );
    let probe = rom2rust::cards::read_json(&cards.join(".rom2rust/probe.json")).unwrap();
    assert_eq!(probe["trials"].as_array().unwrap().len(), 6); // the configured route and five explorations
    assert!(probe["entries"].as_u64().unwrap() > 0);
    assert!(probe["linked"].as_u64().unwrap() > 0, "{probe}");
    let entry = format!("{}.entry.bin", rom2rust::rom_calls::snapshot_of(&cards));
    assert!(fs::read(entry).unwrap().starts_with(b"R2E1"));
    let path = cards.join(".rom2rust/cards.json");
    if inspect {
        // Print only generated diagnostics from this synthetic fixture.
        let replay = fs::read_dir(project.join("replays")).unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("result.json").is_file())
            .expect("strict replay directory");
        for side in ["original","played"] {
            let trace = fs::read_to_string(replay.join(side).join("writes.tsv")).unwrap();
            for row in trace.lines().take(48) { println!("TRACE {side} {row}"); }
        }
        for file in fs::read_dir(project.join("port/src")).unwrap().flatten() {
            if file.path().extension().is_some_and(|s|s=="rs") && fs::read_to_string(file.path()).unwrap().contains("m.arm7_step(") {
                println!("TIMED CODE\n{}\nEND TIMED CODE",fs::read_to_string(file.path()).unwrap());
            }
        }
        return;
    }
    let mut legacy = rom2rust::cards::read_json(&path).unwrap();
    let expected = legacy["analysis"].take();
    assert_eq!(expected["ghidra"].as_str().unwrap().len(), 64);
    let samples = format!("{}.entries.tsv", rom2rust::rom_calls::snapshot_of(&cards));
    assert!(
        fs::read_to_string(samples)
            .unwrap()
            .lines()
            .any(|r| r.split_whitespace().count() == 14)
    );
    fs::write(&path, legacy.to_string()).unwrap();
    let resume = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_rom2rust"))
            .env("ROM2RUST_ROOT", root)
            .env("ROM2RUST_TOOLS", rom2rust::common::tools(&both::repo()))
            .arg("convert")
            .arg(&rom)
            .arg(&project)
            .arg("--no-apk")
            .current_dir(root)
            .status()
            .unwrap()
    };
    let resumed = resume();
    // The original's files of the first run are used again, and the port is still held against them.
    let again = fs::read_to_string(project.join("REPORT.md")).unwrap();
    assert!(again.contains("The original was played in an earlier run") && again.contains("Pictures at the same frame: 10 matched"), "{again}");
    let current = rom2rust::cards::read_json(&path).unwrap();
    assert_eq!(current["analysis"], expected);
    let cache = &current["last_upgrade"]["ghidra"];
    assert_eq!(cache["reused_import"], true, "{cache}");
    assert!(cache["reused"].as_u64().unwrap() > 0, "{cache}");
    assert_eq!(cache["decompiled"], 0, "{cache}");
    let js = fs::read_to_string(root.join("output/recovery/latest.js")).unwrap();
    assert!(!js.contains("Probe") && !js.contains("Synthetic replay"));
    let profile: serde_json::Value = serde_json::from_str(
        js.strip_prefix("window.flame(")
            .unwrap()
            .strip_suffix(");")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(profile["recovery"]["hits"], cache["reused"]);
    assert!(profile["time"][2].as_f64().unwrap() > 0.0);
    assert!(profile["disk"][2].as_f64().unwrap() > 0.0);
    assert_ne!(legacy["root"], current["root"]);
    assert!(current["last_upgrade"]["preserved"].as_u64().unwrap() > 0);
    assert_eq!(resumed.success(), result["passed"] == true);
    assert!(project.join(".rom2rust-upgrade/accepted").exists());
    assert_eq!(resume().success(), resumed.success());
    assert_eq!(
        rom2rust::cards::read_json(&path).unwrap()["root"],
        current["root"]
    );
    // Old generated ROM modules need the instruction clock, but their
    // recovery export and already current modules must not be redone.
    let mut untimed = rom2rust::cards::read_json(&path).unwrap();
    untimed["analysis"]["recorder"] = 31.into();
    untimed["analysis"].as_object_mut().unwrap().remove("timing");
    let mut ids = vec![];
    for (id, meta) in untimed["generated"].as_object_mut().unwrap() {
        if meta["rom"] == true {
            assert_eq!(meta["timing"],rom2rust::rom_calls::TIMING);
            meta.as_object_mut().unwrap().remove("timing");
            ids.push(id.clone());
        }
    }
    assert!(!ids.is_empty());
    fs::write(&path,untimed.to_string()).unwrap();
    assert_eq!(resume().success(),resumed.success());
    let migrated = rom2rust::cards::read_json(&path).unwrap();
    assert_eq!(migrated["analysis"],expected);
    assert_eq!(migrated["last_upgrade"]["ghidra"]["skipped"],true);
    for id in ids {
        assert_eq!(migrated["generated"][&id]["timing"],rom2rust::rom_calls::TIMING);
        assert!(migrated["last_upgrade"]["affected"].as_array().unwrap().contains(&serde_json::Value::String(id)));
    }
    // The pipeline writes a function wrong that matched before: the Rust that matched comes back, after the same comparison.
    let port = project.join("port");
    let (data, mut status) = rom2rust::cards::load(&cards).unwrap();
    let draft = |id: &str| cards.join(".rom2rust/compare").join(id).join("drafts.json");
    let id = data["generated"].as_object().unwrap().iter().find(|(id, made)| made["rom"] == true && status[id.as_str()]["state"] == "done" && draft(id).is_file()).unwrap().0.clone();
    assert!(rom2rust::earlier::keep(&cards, &data, &status, &port, |k| k == id).unwrap() > 0);
    let mut drafts = rom2rust::cards::read_json(&draft(&id)).unwrap();
    let bodies = drafts["written"].as_object_mut().unwrap();
    for body in bodies.values_mut() {
        *body = format!("    m.set32(0x0200_0100u32, 0x1234_5678u32);\n{}", body.as_str().unwrap()).into();
    }
    fs::write(draft(&id), drafts.to_string()).unwrap();
    status.as_object_mut().unwrap().remove(&id);
    rom2rust::cards::save(&cards, &status).unwrap();
    let _ = fs::remove_file(cards.join(format!(".rom2rust/run/{id}.json")));
    let source = rom2rust::cards::port_file(&port, &id);
    let right = fs::read_to_string(&source).unwrap();
    fs::remove_file(&source).unwrap(); // as an upgrade does with a card that is written anew
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_rom2rust")).env("ROM2RUST_ROOT", root).env("ROM2RUST_TOOLS", rom2rust::common::tools(&both::repo()))
        .arg("run").arg(&cards).arg(&port).args(["--models", "none"]).current_dir(root).output().unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    assert_eq!(rom2rust::cards::load(&cards).unwrap().1[&id]["state"], "done", "{said}");
    let back = fs::read_to_string(&source).unwrap();
    assert!(!back.contains("0x1234_5678"), "{said}");
    assert_eq!(back, right);
    // Without the earlier Rust the wrong one stays, and the card is not done.
    fs::remove_file(cards.join(".rom2rust/earlier.json")).unwrap();
    // Simulate a stronger earlier replay and an outdated region analyser.
    // The newest result stays, the report says what got worse, and the version before is still there.
    let mut prior = rom2rust::cards::read_json(&path).unwrap();
    let best = cards.join(".rom2rust").join(format!(
        "best-{}.json",
        prior["analysis"]["route"].as_str().unwrap()
    ));
    assert!(best.is_file());
    fs::write(&best, r#"{"prefix":11,"verified":[]}"#).unwrap();
    prior["analysis"]["regions"] = "earlier".into();
    fs::write(&path, prior.to_string()).unwrap();
    assert!(!resume().success());
    assert!(project.join(".rom2rust-upgrade/accepted").exists());
    assert_eq!(rom2rust::cards::read_json(&path).unwrap()["analysis"], expected);
    assert_eq!(rom2rust::cards::read_json(&project.join(".rom2rust-upgrade/before/cards/.rom2rust/cards.json")).unwrap(), prior);
    let report = fs::read_to_string(project.join("REPORT.md")).unwrap();
    assert!(report.contains("The newest result is kept") && report.contains("matched prefix fell from 11 to 10"), "{report}");
    assert_eq!(rom2rust::cards::read_json(&best).unwrap()["prefix"], 11);
}

#[test]
#[ignore]
fn show_timing_fixture() {
    let temp = tempfile::tempdir().unwrap();
    let (cart, _) = link(temp.path(), 0x08000000, &[("crt.s",CRT),("game.c",include_str!("recovered/game.c"))], GBA);
    println!("{}",run("llvm-objdump",&["-d","--start-address=0x080009b0","a.elf"],temp.path()));
    let file = temp.path().join("sample.gba");
    fs::write(&file,fill(cart,32768,0)).unwrap();
    let status = std::process::Command::new(both::repo().join("headless/gba/gba-headless.exe"))
        .arg(file).arg("--out").arg(temp.path()).args(["--frames","1","--writes","1"]).status().unwrap();
    assert!(status.success());
    println!("{}",fs::read_to_string(temp.path().join("writes.tsv")).unwrap().lines().take(30).collect::<Vec<_>>().join("\n"));
}
