//! What the original's player made, kept for the next run. The same game, buttons, save, options and player give the same files, byte for byte
//! (headless/README.md), so playing them again tells nothing new. Every kept file has its fingerprint, and one that was changed is not used.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::bytes::hex;
use crate::common::Res;

/// So many are kept in one place, the ones used last.
const MOST: usize = 8;
const LIST: &str = "files.json";

pub struct Kept { folder: PathBuf, key: String }

fn print_of(path: &Path) -> Res<String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut h = Sha256::new();
    let (mut file, mut part) = (fs::File::open(path).map_err(fail)?, vec![0; 1 << 20]);
    loop {
        let n = file.read(&mut part).map_err(fail)?;
        if n == 0 { break }
        h.update(&part[..n]);
    }
    Ok(hex(&h.finalize()))
}

impl Kept {
    /// `files`: what the player reads, itself and the game first. `options`: all the rest, without places, because these change with every run.
    pub fn new(folder: &Path, files: &[&Path], options: &[OsString]) -> Res<Kept> {
        let mut h = Sha256::new();
        for f in files { h.update(print_of(f)?); h.update([0]) }
        for o in options { h.update(o.to_string_lossy().as_bytes()); h.update([0]) }
        Ok(Kept { folder: folder.into(), key: hex(&h.finalize())[..32].to_owned() })
    }

    fn at(&self) -> PathBuf { self.folder.join(&self.key) }

    /// Puts the kept files into `to`. False: there are none, or not all of them are as they were.
    pub fn take(&self, to: &Path) -> bool {
        let at = self.at();
        let Some(list) = fs::read(at.join(LIST)).ok().and_then(|b| serde_json::from_slice::<BTreeMap<String, String>>(&b).ok()).filter(|l| !l.is_empty()) else { return false };
        // The copy is what counts, so the copy is what is looked at.
        let good = fs::create_dir_all(to).is_ok() && list.iter().all(|(name, print)| fs::copy(at.join(name), to.join(name)).is_ok() && print_of(&to.join(name)).is_ok_and(|p| p == *print));
        if good {
            let _ = fs::write(at.join("used"), crate::clock::now().iso());
        } else {
            for name in list.keys() { let _ = fs::remove_file(to.join(name)); }
        }
        good
    }

    /// Keeps the files that the player has just made in `from`.
    pub fn put(&self, from: &Path) -> Res<()> {
        let fail = |e: std::io::Error| format!("{}: {e}", self.folder.display());
        fs::create_dir_all(&self.folder).map_err(fail)?;
        // It gets its name when it is complete.
        let new = tempfile::Builder::new().prefix("new-").tempdir_in(&self.folder).map_err(fail)?;
        let mut list = BTreeMap::new();
        for e in fs::read_dir(from).map_err(fail)?.flatten().filter(|e| e.path().is_file()) {
            let name = e.file_name().to_string_lossy().into_owned();
            fs::copy(e.path(), new.path().join(&name)).map_err(fail)?;
            list.insert(name, print_of(&e.path())?);
        }
        fs::write(new.path().join(LIST), serde_json::to_string(&list).map_err(|e| e.to_string())?).map_err(fail)?;
        fs::write(new.path().join("used"), crate::clock::now().iso()).map_err(fail)?;
        if self.at().is_dir() { fs::remove_dir_all(self.at()).map_err(fail)? }
        fs::rename(new.path(), self.at()).map_err(fail)?;
        self.tidy();
        Ok(())
    }

    /// Only folders that were made here have both files and such a name.
    fn tidy(&self) {
        let mut all: Vec<(std::time::SystemTime, PathBuf)> = fs::read_dir(&self.folder).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.join(LIST).is_file() && p.file_name().is_some_and(|n| n.len() == 32 && n.to_string_lossy().bytes().all(|b| b.is_ascii_hexdigit())))
            .filter_map(|p| Some((fs::metadata(p.join("used")).ok()?.modified().ok()?, p))).collect();
        all.sort();
        for (_, old) in all.iter().rev().skip(MOST) { let _ = fs::remove_dir_all(old); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd;

    #[test]
    fn only_the_same_run_with_unchanged_files_is_used_again() {
        let temp = tempfile::tempdir().unwrap();
        let place = |n: &str| temp.path().join(n);
        for (name, text) in [("player", "one"), ("game", "rom"), ("other", "ROM")] { fs::write(place(name), text).unwrap(); }
        let (store, made) = (place("store"), place("made"));
        fs::create_dir(&made).unwrap();
        fs::write(made.join("frames.tsv"), "1 2 3").unwrap();
        fs::write(made.join("sound.wav"), [7; 5000]).unwrap();
        let kept = |game: &str, options: &[OsString]| Kept::new(&store, &[&place("player"), &place(game)], options).unwrap();
        let same = cmd!["--frames", "10", "3 A\n"];

        assert!(!kept("game", &same).take(&place("a")));
        kept("game", &same).put(&made).unwrap();
        assert!(kept("game", &same).take(&place("b")));
        for name in ["frames.tsv", "sound.wav"] { assert_eq!(fs::read(made.join(name)).unwrap(), fs::read(place("b").join(name)).unwrap()); }
        assert_eq!(fs::read_dir(place("b")).unwrap().count(), 2, "nothing of the store itself");

        // Other buttons, another game, the same words cut in another way, another player.
        for other in [cmd!["--frames", "10", "4 A\n"], cmd!["--frames", "103 A\n", ""], cmd!["--frames10", "3 A\n"]] { assert!(!kept("game", &other).take(&place("c"))); }
        assert!(!kept("other", &same).take(&place("c")));
        let before = kept("game", &same);
        fs::write(place("player"), "two").unwrap();
        assert!(!kept("game", &same).take(&place("c")));

        // A kept file that somebody has changed, and one that is gone.
        let file = before.at().join("sound.wav");
        fs::write(&file, [8; 5000]).unwrap();
        assert!(!before.take(&place("d")) && !place("d").join("sound.wav").exists() && !place("d").join("frames.tsv").exists());
        fs::remove_file(&file).unwrap();
        assert!(!before.take(&place("d")));
        before.put(&made).unwrap();
        assert!(before.take(&place("d")));
    }

    #[test]
    fn the_store_does_not_grow_for_ever() {
        let temp = tempfile::tempdir().unwrap();
        let (store, made) = (temp.path().join("store"), temp.path().join("made"));
        fs::create_dir_all(store.join("mine")).unwrap();
        fs::create_dir(&made).unwrap();
        fs::write(made.join("frames.tsv"), "1").unwrap();
        let kept = |n: usize| Kept::new(&store, &[], &cmd![n.to_string()]).unwrap();
        for n in 0..MOST + 3 {
            kept(n).put(&made).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(fs::read_dir(&store).unwrap().count(), MOST + 1);
        assert!(store.join("mine").is_dir() && kept(MOST + 2).take(&temp.path().join("a")) && !kept(0).take(&temp.path().join("b")));
    }
}
