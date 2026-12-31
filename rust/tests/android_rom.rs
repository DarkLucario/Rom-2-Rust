//! Synthetic ROM project. No game files or device required.
use rom2rust::{console, game};
use std::{fs, process::Command};

#[test]
fn android_rom_frontend() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project = root.join("Test conversion");
    let app = root.join("Pad Probe");
    let port = project.join("port");
    fs::create_dir_all(port.join("src")).unwrap();
    fs::create_dir(project.join("rom")).unwrap();
    let mut rom = [0u8; 256];
    // ARM `bx lr` at 0x0800_0008 so --interp-fallback executes a real return without panicking.
    rom[8..12].copy_from_slice(&0xE12F_FF1Eu32.to_le_bytes());
    // Thumb `bx lr` at 0x0800_000C. Read as ARM code it runs on into nothing.
    rom[12..14].copy_from_slice(&0x4770u16.to_le_bytes());
    fs::write(project.join("rom/probe.gba"), rom).unwrap();
    assert!(game::android(root, &project, &app).is_err());
    assert!(!app.exists());
    fs::write(
        port.join("Cargo.toml"),
        "[package]\nname=\"probe-port\"\nversion=\"0.1.0\"\nedition=\"2024\"\n",
    )
    .unwrap();
    fs::write(
        port.join("src/lib.rs"),
        "pub mod gba;\npub mod rom_calls;\n",
    )
    .unwrap();
    fs::write(port.join("src/rom_calls.rs"), r#"
use crate::gba::{Gba, Ported};
pub fn ported(a: u32) -> Option<Ported> { match a { 0x08000000 => Some(probe), 0x08000004 => Some(|_, _| 0), _ => None } }
pub fn thumb(a: u32) -> Option<bool> { match a { 0x08000008 => Some(false), 0x0800000c => Some(true), _ => None } }
fn probe(m: &mut Gba, _: &[u32]) -> u64 {
    m.set_raw(0x04000000, 0x100);
    m.set_raw(0x04000008, 0x4000);
    // Write one 8-byte EEPROM page with its first bit set.
    let (mut from, mut to) = (0x02000000, 0x0d000000);
    m.set_raw(from, 1);
    m.set_raw(from + 16, 1);
    if m.u16(0x08000080u32) == 0 { m.copy(&mut from, &mut to, 73, 0); }
    // An SRAM chip: read what was saved, by its mirror too, and write next to it.
    if m.u8(0x08000080u32) == b'S' { for i in 0..2u32 { let v = m.u8(0x0e000000u32 + i * 0x8001); m.set8(0x0e008010u32 + i, v.wrapping_add(1)); } }
    loop {
        #[cfg(not(target_os = "android"))]
        if m.raw(0x04000130) & 2 == 0 { m.call(0x08000008, &[]); m.call(0x0800000c, &[]); }
        let pressed = m.raw(0x04000130) & 1 == 0;
        m.set_raw(0x05000000, if pressed { 31 } else { 992 });
        m.call(0x08000004, &[]); // Advance time without halting for an interrupt.
    }
}
"#).unwrap();
    console::install(root, &port).unwrap();
    // Compare a short route to the same program after a restart, including frame 1.
    fs::write(port.join("keys.txt"), "1 A\n3 -\n").unwrap();
    for folder in ["first", "again"] {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(&port).args([
            "run",
            "--offline",
            "--bin",
            "headless",
            "--",
            "../rom/probe.gba",
            "--out",
            folder,
            "--frames",
            "5",
            "--at",
            "5",
            "--ram",
            "--input",
            "keys.txt",
        ]);
        if folder == "again" {
            cmd.args(["--save", "first/000005.sav"]);
        }
        assert!(cmd.status().unwrap().success());
    }
    // The whole save of a larger chip is there when the game starts.
    let mut flash = rom.to_vec();
    flash[0x80..0x8c].copy_from_slice(b"FLASH1M_V103");
    fs::write(port.join("flash.gba"), flash).unwrap();
    let large: Vec<u8> = (0..0x2_0000u32).map(|i| (i / 251) as u8).collect();
    fs::write(port.join("large.sav"), &large).unwrap();
    assert!(Command::new("cargo").current_dir(&port).args(["run", "--offline", "--bin", "headless", "--", "flash.gba", "--out", "flash", "--frames", "2", "--at", "2", "--save", "large.sav"]).status().unwrap().success());
    let kept = fs::read(port.join("flash/000002.sav")).unwrap();
    assert_eq!((kept.len(), kept.iter().zip(&large).position(|(a, b)| a != b)), (large.len(), None));
    // A game with SRAM sees its save after a restart. The chip has 32 KB, and repeats after that.
    let mut sram = rom.to_vec();
    sram[0x80..0x89].copy_from_slice(b"SRAM_V113");
    fs::write(port.join("sram.gba"), sram).unwrap();
    fs::write(port.join("small.sav"), [40, 50]).unwrap();
    assert!(Command::new("cargo").current_dir(&port).args(["run", "--offline", "--bin", "headless", "--", "sram.gba", "--out", "sram", "--frames", "2", "--at", "2", "--save", "small.sav"]).status().unwrap().success());
    let kept = fs::read(port.join("sram/000002.sav")).unwrap();
    assert_eq!((kept.len(), &kept[..3], &kept[16..19]), (0x8000, &[40, 50, 255][..], &[41, 51, 255][..]));
    let read = |dir: &str, file: &str| fs::read(port.join(dir).join(file)).unwrap();
    for file in [
        "frames.tsv",
        "calls.tsv",
        "sound.wav",
        "000005.sav",
        "000005.png",
        "000005.ewram.bin",
    ] {
        assert_eq!(read("first", file), read("again", file), "{file}");
    }
    let io = read("first", "000005.io.bin");
    assert_eq!(io[4] & 7, 1, "in VBlank, out of HBlank");
    assert_eq!(&io[6..8], &160u16.to_le_bytes());
    assert_eq!(io[0x300],1);
    let log = String::from_utf8(read("first", "frames.tsv")).unwrap();
    assert!(log.lines().nth(1).unwrap().starts_with("1\t1\t"));
    assert!(log.lines().nth(3).unwrap().starts_with("3\t0\t"));
    let audio = read("first", "sound.wav");
    assert_eq!(audio.len(), 44 + 4 * 2276);
    assert_eq!(
        u32::from_le_bytes(audio[40..44].try_into().unwrap()) as usize,
        audio.len() - 44
    );
    let mut fail = Command::new("cargo");
    fs::write(port.join("keys.txt"), "2 B\n").unwrap();
    let stopped = fail
        .current_dir(&port)
        .args([
            "run",
            "--offline",
            "--bin",
            "headless",
            "--",
            "../rom/probe.gba",
            "--out",
            "stopped",
            "--frames",
            "5",
            "--input",
            "keys.txt",
        ])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    let why = String::from_utf8_lossy(&stopped.stderr);
    assert!(
        why.contains("0x08000008 is not ported yet") && why.contains("Recent calls:"),
        "{why}"
    );
    // With --interp-fallback enabled, the same unported ARM target executes and logs cleanly.
    let mut fallback = Command::new("cargo");
    let kept_going = fallback
        .current_dir(&port)
        .args([
            "run",
            "--offline",
            "--bin",
            "headless",
            "--",
            "../rom/probe.gba",
            "--out",
            "fallback",
            "--frames",
            "5",
            "--input",
            "keys.txt",
            "--interp-fallback",
        ])
        .output()
        .unwrap();
    let fb_err = String::from_utf8_lossy(&kept_going.stderr);
    assert!(kept_going.status.success(), "{fb_err}");
    let counts = fs::read_to_string(port.join("fallback/fallback.tsv")).unwrap();
    let entries: Vec<_> = counts.lines().map(|line| {
        let (entry, calls) = line.split_once('\t').unwrap();
        assert!(calls.parse::<u64>().unwrap() > 0);
        entry
    }).collect();
    assert_eq!(entries, ["08000008", "0800000d"]);
    assert!(
        fb_err.contains("FALLBACK: unported target 0x08000008 (ARM)")
            && fb_err.contains("FALLBACK: unported target 0x0800000c (Thumb)")
            && fb_err.contains("Interpreter fallback ran 2 unique unported target(s):"),
        "{fb_err}"
    );
    // Run the generated port's own interpreter, CPU, exec, and backup unit tests.
    let port_tests = Command::new("cargo")
        .current_dir(&port)
        .args(["test", "--offline", "--lib"])
        .output()
        .unwrap();
    assert!(
        port_tests.status.success(),
        "{}{}",
        String::from_utf8_lossy(&port_tests.stdout),
        String::from_utf8_lossy(&port_tests.stderr)
    );
    assert_eq!(
        String::from_utf8(read("stopped", "frames.tsv"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    game::android(root, &project, &app).unwrap();
    assert!(game::android(root, &project, &app).is_err());
    assert!(game::refresh_android(&project, &app).unwrap().contains("Updated 0"));
    let frontend = app.join("src/game.rs");
    // An app from before the fallback is updated, unless the port's console is too old for it.
    let current = fs::read_to_string(&frontend).unwrap();
    let begin = current.find("    // Strict comparisons run without this.").unwrap();
    let end = current.find("    let mut gba = Gba::new(").unwrap();
    let older = format!("{}{}", &current[..begin], current[end..].replace("    gba.thumb = rom_calls::thumb;\n", ""));
    fs::write(&frontend, &older).unwrap();
    let interp = port.join("src/console/interp.rs");
    let console = fs::read_to_string(&interp).unwrap();
    fs::write(&interp, console.replace("log_with", "old")).unwrap();
    assert!(game::refresh_android(&project, &app).unwrap_err().contains("older console"));
    assert_eq!(fs::read_to_string(&frontend).unwrap(), older);
    fs::write(&interp, console).unwrap();
    assert!(game::refresh_android(&project, &app).unwrap().contains("Updated 1"));
    assert_eq!(fs::read_to_string(&frontend).unwrap(), current);
    let customized = fs::read_to_string(&frontend).unwrap() + "\n// user edit\n";
    fs::write(&frontend, &customized).unwrap();
    assert!(game::refresh_android(&project, &app).is_err());
    assert_eq!(fs::read_to_string(&frontend).unwrap(), customized);
    fs::create_dir_all(app.join("tests")).unwrap();
    fs::write(
        app.join("tests/input.rs"),
        r#"
use pad_probe::{base::{Machine, saves::Saves}, game::MyGame};
#[test]
fn button_changes_picture() {
    let mut m = Machine::<MyGame>::new(Saves::new("test-saves"));
    m.resize([1920., 1080.]);
    m.frame();
    m.frame();
    assert_eq!(m.screen.width, 284);
    assert_eq!(m.screen.pixels[0], 0xff00ff00);
    m.resize([1440., 960.]);
    m.frame();
    m.frame();
    assert_eq!(m.screen.width, 240);
    assert_eq!(m.screen.pixels[120], 0xff00ff00);
    let save = m.saves.read("cartridge").unwrap();
    assert_eq!(save.len(), 8192);
    assert_eq!(&save[..9], &[128, 0, 0, 0, 0, 0, 0, 0, 255]);
    assert!(matches!(m.sound.len(), 1096 | 1098));
    assert!(m.pads.key(1, 96, true));
    m.frame();
    assert_eq!(m.screen.pixels[120], 0xff0000ff);
    m.pause();
    m.frame();
    assert_eq!(m.screen.pixels[120], 0xff00ff00);
    // B calls a function that has no Rust. The app interprets it and plays on.
    assert!(converted::console::interp::misses().is_empty());
    assert!(m.pads.key(1, 97, true));
    m.frame();
    m.frame();
    assert!(!m.sound.is_empty());
    assert_eq!(m.screen.pixels[120], 0xff00ff00);
    let misses = converted::console::interp::misses();
    assert_eq!(misses.iter().map(|m| m.0).collect::<Vec<_>>(), [0x08000008, 0x0800000d]);
}
"#,
    )
    .unwrap();
    assert!(
        Command::new("cargo")
            .args(["test", "--offline", "--test", "input"])
            .current_dir(&app)
            .status()
            .unwrap()
            .success()
    );
    if std::env::var_os("ROM2RUST_TEST_APK").is_some() {
        assert!(
            Command::new("powershell")
                .args(["-NoProfile", "-File", "build.ps1"])
                .current_dir(&app)
                .status()
                .unwrap()
                .success()
        );
        fs::copy(
            app.join("out/pad_probe.apk"),
            std::env::temp_dir().join("rom2rust-pad-probe.apk"),
        )
        .unwrap();
    }
}
