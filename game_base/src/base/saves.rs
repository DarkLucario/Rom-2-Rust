//! Save files that survive a crash, a full disk or a flat battery. They stay when the app is updated, and go when it is uninstalled.
//!
//! A save is written to a new file first, then swapped in, and the one before it is kept. Each file carries a checksum:
//! a damaged save is skipped and the one before it is used.

use std::{fs, io::{self, Write}, path::PathBuf};

const MARK: &[u8; 8] = b"ANYSAVE1";
pub struct Saves { folder: PathBuf }

fn checksum(data: &[u8]) -> u64 { data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)) }

impl Saves {
    pub fn new(folder: impl Into<PathBuf>) -> Self { Self { folder: folder.into() } }
    fn path(&self, name: &str, end: &str) -> io::Result<PathBuf> {
        let good = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if good { Ok(self.folder.join(format!("{name}.{end}"))) } else { Err(io::Error::new(io::ErrorKind::InvalidInput, "Save names use letters, digits, - and _")) }
    }
    pub fn write(&self, name: &str, data: &[u8]) -> io::Result<()> {
        let (new, now, old) = (self.path(name, "new")?, self.path(name, "sav")?, self.path(name, "old")?);
        fs::create_dir_all(&self.folder)?;
        let mut f = fs::File::create(&new)?;
        f.write_all(MARK)?;
        f.write_all(&checksum(data).to_le_bytes())?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        // Only a good save may become the spare one.
        if Self::load(&now).is_some() { fs::rename(&now, &old)? }
        fs::rename(&new, &now)
    }
    fn load(path: &PathBuf) -> Option<Vec<u8>> {
        let all = fs::read(path).ok()?;
        let data = all.strip_prefix(MARK)?;
        let (sum, data) = data.split_at_checked(8)?;
        (sum == checksum(data).to_le_bytes()).then(|| data.to_vec())
    }
    /// The newest undamaged save, or None when there is none.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        ["sav", "old"].iter().find_map(|end| Self::load(&self.path(name, end).ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Lab(Saves);
    impl Lab { fn new(name: &str) -> Self { let p = std::env::temp_dir().join(format!("rom2rust-saves-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&p); Self(Saves::new(p)) } }
    impl Drop for Lab { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0.folder); } }

    #[test] fn what_is_written_is_read_back() {
        let l = Lab::new("basic");
        assert_eq!(l.0.read("slot1"), None);
        l.0.write("slot1", b"one").unwrap(); l.0.write("slot1", b"").unwrap(); l.0.write("slot2", b"two").unwrap();
        assert_eq!((l.0.read("slot1"), l.0.read("slot2")), (Some(vec![]), Some(b"two".to_vec())));
    }
    #[test] fn a_damaged_save_falls_back_to_the_one_before() {
        let l = Lab::new("damage");
        l.0.write("a", b"first").unwrap(); l.0.write("a", b"second").unwrap();
        let now = l.0.path("a", "sav").unwrap();
        let good = fs::read(&now).unwrap();
        for cut in 0..good.len() { fs::write(&now, &good[..cut]).unwrap(); assert_eq!(l.0.read("a").unwrap(), b"first", "cut at {cut}"); }
        let mut bad = good.clone(); *bad.last_mut().unwrap() ^= 1; fs::write(&now, bad).unwrap();
        assert_eq!(l.0.read("a").unwrap(), b"first");
        l.0.write("a", b"third").unwrap();
        assert_eq!(l.0.read("a").unwrap(), b"third");
        fs::remove_file(&now).unwrap();
        assert_eq!(l.0.read("a").unwrap(), b"first", "the damaged save must not replace the good spare");
    }
    #[test] fn a_crash_while_writing_loses_nothing() {
        let l = Lab::new("crash");
        l.0.write("a", b"good").unwrap();
        fs::write(l.0.path("a", "new").unwrap(), b"half").unwrap();
        assert_eq!(l.0.read("a").unwrap(), b"good");
    }
    #[test] fn names_cannot_leave_the_folder() { let l = Lab::new("names"); for n in ["", "..", "a/b", "a\\b", "c:x"] { assert!(l.0.write(n, b"x").is_err()); assert!(l.0.read(n).is_none()); } }
}
