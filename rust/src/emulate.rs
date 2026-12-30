//! Plays the original GBA, DS, 3DS, PSP or PlayStation 2 game without a window: the same buttons give the same pictures, sound and save every time.
//! Original Xbox games too, but there two runs are not equal (headless/xbox/README.md).
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::common::{Res, emulator};
use crate::flame;
use crate::leash::{Problem, Program};
use crate::record;

const ENDINGS: &str = ".gba .nds .iso .cso .pbp .3ds .cci .cxi .3dsx .chd .zso .xiso";

/// The console that a disc says it is for: "PSP GAME" or "PLAYSTATION". An .iso has that at 0x8008, a .cso in its compressed block 16.
pub fn disc_system(path: &Path) -> Vec<u8> {
    let data = header(path).unwrap_or_default();
    if data.get(1..6) != Some(b"CD001") {
        return vec![];
    }
    data[8.min(data.len())..40.min(data.len())].trim_ascii().to_vec()
}

/// An .iso of an original Xbox game: the whole disc, or only the game's part of it.
pub fn is_xbox_disc(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else { return false };
    [0x10000, 0x18310000, 0x2090000, 0xFDA0000].into_iter().any(|place| {
        let mut magic = [0; 20];
        f.seek(SeekFrom::Start(place)).is_ok() && f.read_exact(&mut magic).is_ok() && &magic == b"MICROSOFT*XBOX*MEDIA"
    })
}

fn header(path: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let mut read = |at: u64, size: u64| {
        let mut out = vec![];
        f.seek(SeekFrom::Start(at)).and_then(|_| (&mut f).take(size).read_to_end(&mut out)).ok().map(|_| out)
    };
    let number = |b: &[u8], at: usize| b.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let head = read(0, 24)?;
    if !head.starts_with(b"CISO") {
        return read(0x8000, 40);
    }
    let (block, shift) = (number(&head, 16)? as u64, *head.get(21)? as u32);
    if !(0x800..=0x100000).contains(&block) {
        return None;
    }
    let places = read(24 + 0x8000 / block * 4, 8)?;
    let (start, end) = (number(&places, 0)?, number(&places, 4)?);
    let place = |x: u32| ((x & 0x7FFF_FFFF) as u64).checked_shl(shift);
    let mut data = read(place(start)?, place(end)?.checked_sub(place(start)?)?.min(1 << 24))?;
    if start >> 31 == 0 {
        let mut plain = vec![];
        let _ = flate2::read::DeflateDecoder::new(data.as_slice()).take(block).read_to_end(&mut plain);
        data = plain;
    }
    data.get((0x8000 % block) as usize..).map(<[u8]>::to_vec)
}

pub fn emulator_for(root: &Path, game: &Path) -> Option<PathBuf> {
    let ending = game.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
    let ending = match ending.as_str() {
        ".iso" if is_xbox_disc(game) => ".xiso",
        ".iso" | ".cso" if disc_system(game) == b"PLAYSTATION" => ".chd",
        other => other,
    };
    emulator(root, ending)
}

/// The ROM or disc first, then the options of the emulator for that console. Its README explains them and the files it writes.
pub fn emulate(root: &Path, args: &[OsString]) -> Res<u32> {
    let _step = record::step("emulate: emulate");
    let game = PathBuf::from(&args[0]);
    let program = emulator_for(root, &game).ok_or_else(|| format!("Give the ROM first. It can be a file with one of these endings: {ENDINGS}"))?;
    if !program.is_file() {
        return Err(format!("{} is missing. Make it with: python {}", program.display(), program.with_file_name("build.py").display()));
    }
    let mut args = args.to_vec();
    if !args.iter().any(|a| a == "--out") {
        let folder = flame::output(root).join("emulate");
        let out = folder.join(game.file_stem().unwrap_or_default());
        fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        println!("Results: {}", out.display());
        args.extend(["--out".into(), out.into()]);
    }
    match Program::new(&program).args(&args).run() {
        Ok(done) => Ok(done.code),
        Err(Problem::Other(e)) => Err(format!("{}: {e}", program.display())),
        Err(e) => Err(format!("{}: {e}", program.display())),
    }
}
