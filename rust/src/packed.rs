//! The files that this program carries with it: what it compiles, or copies into projects. So a copy of the program is all that is needed, and a run of hours never sees them change.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::common::Res;

/// Their paths with "/", and what is in them.
const FILES: &[(&str, &[u8])] = &include!(concat!(env!("OUT_DIR"), "/packed.rs"));

/// Of all of them: another version of the program unpacks into another folder.
static MARK: LazyLock<String> = LazyLock::new(|| {
    let mut all = Sha256::new();
    for (name, data) in FILES {
        all.update(format!("{name}\0{}\0", data.len()));
        all.update(data);
    }
    hex(&all.finalize())[..12].to_owned()
});

/// The folder with these files. They are unpacked once, into output/files.
pub fn folder(root: &Path) -> Res<PathBuf> {
    let all = root.join("output").join("files");
    let here = all.join(MARK.as_str());
    let failed = |e: std::io::Error| format!("{}: {e}", here.display());
    if here.is_dir() {
        return Ok(here);
    }
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if here.is_dir() { // another thread did it meanwhile
        return Ok(here);
    }
    tidy(&all);
    let half = all.join(format!("{}.{}.tmp", *MARK, std::process::id()));
    for (name, data) in FILES {
        let file = half.join(name);
        fs::create_dir_all(file.parent().unwrap()).and_then(|()| fs::write(&file, data)).map_err(failed)?;
    }
    if let Err(e) = fs::rename(&half, &here) {
        let _ = fs::remove_dir_all(&half);
        if !here.is_dir() { // another process was quicker
            return Err(failed(e));
        }
    }
    Ok(here)
}

/// Those of older versions go after a month. No run is that long.
fn tidy(all: &Path) {
    for old in fs::read_dir(all).into_iter().flatten().flatten() {
        if old.metadata().and_then(|x| x.modified()).is_ok_and(|x| x.elapsed().is_ok_and(|x| x > Duration::from_secs(30 * 24 * 3600))) {
            let _ = fs::remove_dir_all(old.path());
        }
    }
}

/// A text from one of them.
pub fn text(name: &str) -> Res<&'static str> {
    let data = FILES.iter().find(|x| x.0 == name).ok_or_else(|| format!("The program does not have {name}."))?.1;
    std::str::from_utf8(data).map_err(|e| format!("{name}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_files_come_out_as_they_are() {
        let (t, repo) = (tempfile::tempdir().unwrap(), Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap());
        let folders: Vec<PathBuf> = std::thread::scope(|s| (0..4).map(|_| s.spawn(|| folder(t.path()).unwrap())).collect::<Vec<_>>().into_iter().map(|x| x.join().unwrap()).collect());
        assert!(folders.iter().all(|x| *x == folders[0]));
        assert_eq!(fs::read_dir(t.path().join("output/files")).unwrap().count(), 1);
        for (name, data) in FILES {
            assert!(fs::read(folders[0].join(name)).unwrap() == *data && fs::read(repo.join(name)).unwrap() == *data, "{name}");
        }
        for name in ["compare_engine/engine.c", "compare_engine/compat/alloca.h", "rom_engine/record.c", "ghidra_scripts/ExportPseudoC.java", "console_base/rom/mod.rs", "game_base/.cargo/config.toml", "controller_files/gamepad.rs", "widescreen_files/wide.rs", "rom_files/gba.rs"] {
            assert!(FILES.iter().any(|x| x.0 == name), "{name}");
        }
        assert!(text("platforms.json").unwrap().contains("\"gba\"") && text("nothing").is_err());
    }
}
