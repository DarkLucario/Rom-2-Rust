// Derived from JRickey/gba-recomp (crates/gba-core/src/{mp2k,gax,rdrv}.rs), MIT OR Apache-2.0, Copyright (c) 2026 JRickey.
//! Signature-based detection of common GBA audio drivers (MP2K/M4A, GAX v1, RDRV).
//!
//! Pure Rust, read-only, zero external dependencies. Reports driver locations
//! without executing guest code or linking duplicate mixer implementations.

/// CRC32 of stock MP2K `SoundMain`'s first 48 bytes.
const SOUND_MAIN_CRC: u32 = 0x27EA_7FCF;
const SIG_LEN: usize = 48;
const SOUND_MAIN_RAM_PTR_OFF: usize = 0x74;

/// GAX v1 pitch-computation Thumb prefix.
const GAX_CALC_NOTE_SIG: [u8; 32] = [
    0x30, 0xB5, 0x04, 0x1C, 0x09, 0x06, 0x0B, 0x0E, 0x19, 0x1C, 0x12, 0x06, 0x15, 0x0E, 0xA0, 0x7A,
    0x00, 0x2D, 0x16, 0xD1, 0x83, 0x42, 0x11, 0xD0, 0x22, 0x89, 0x98, 0x42, 0x04, 0xD2, 0x01, 0x49,
];

/// RDRV `note_on` ARM prologue.
const RDRV_NOTE_ON_SIG: [u8; 16] = [
    0x00, 0x40, 0x2D, 0xE9, 0x03, 0x30, 0xC5, 0xE5, 0x24, 0x10, 0x85, 0xE5, 0x01, 0x70, 0xC5, 0xE5,
];

/// A detected stock MP2K / m4a driver in a GBA ROM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp2kSig {
    pub sound_main_off: usize,
    pub sound_main_ram: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GaxV1Sig {
    pub calc_note_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdrvSig {
    pub blob_rom_off: usize,
}

/// Summary of all audio drivers detected in a GBA ROM image.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioDriverReport {
    pub mp2k: Vec<Mp2kSig>,
    pub gax_v1: Option<GaxV1Sig>,
    pub rdrv: Option<RdrvSig>,
}

impl AudioDriverReport {
    pub fn summary(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if !self.mp2k.is_empty() {
            names.push("MP2K/m4a");
        }
        if self.gax_v1.is_some() {
            names.push("GAX-v1");
        }
        if self.rdrv.is_some() {
            names.push("RDRV");
        }
        names
    }
}

/// Scan a ROM for all recognized GBA audio driver signatures.
pub fn scan(rom: &[u8]) -> AudioDriverReport {
    AudioDriverReport {
        mp2k: detect_mp2k(rom),
        gax_v1: detect_gax_v1(rom),
        rdrv: detect_rdrv(rom),
    }
}

/// Scan for MP2K/m4a via `SoundMain` literal-pool shape, falling back to the 48-byte CRC.
pub fn detect_mp2k(rom: &[u8]) -> Vec<Mp2kSig> {
    let needle_lo = 0x0300_7FF0u32; // SOUND_INFO_PTR
    let needle_hi = 0x6873_6D53u32; // 'Smsh'
    let mut found = Vec::new();
    let mut off = 0usize;
    while off + 20 <= rom.len() {
        let w = |i: usize| u32::from_le_bytes(rom[off + i..off + i + 4].try_into().unwrap());
        if w(0) == needle_lo && w(4) == needle_hi {
            let ptr = w(8);
            let plausible_ram = matches!(ptr >> 24, 2 | 3) && (ptr & 1 != 0 || ptr & 3 == 0);
            if plausible_ram
                && w(12) == 0x0400_0006
                && w(16) == 0x350
                && !found.iter().any(|f: &Mp2kSig| f.sound_main_ram == ptr)
                && found.len() < 4
            {
                found.push(Mp2kSig { sound_main_off: off, sound_main_ram: ptr });
            }
        }
        off += 4;
    }
    if found.is_empty() {
        found.extend(detect_mp2k_by_crc(rom));
    }
    found
}

fn detect_mp2k_by_crc(rom: &[u8]) -> Option<Mp2kSig> {
    let mut table = [0u32; 256];
    for (i, e) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg());
        }
        *e = c;
    }
    let end = rom.len().checked_sub(SIG_LEN + 4)?;
    for off in (0..=end).step_by(2) {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in &rom[off..off + SIG_LEN] {
            crc = (crc >> 8) ^ table[((crc ^ b as u32) & 0xFF) as usize];
        }
        if !crc != SOUND_MAIN_CRC {
            continue;
        }
        let p = off + SOUND_MAIN_RAM_PTR_OFF;
        let ptr = u32::from_le_bytes(rom[p..p + 4].try_into().unwrap());
        if matches!(ptr >> 24, 2 | 3) {
            return Some(Mp2kSig { sound_main_off: off, sound_main_ram: ptr });
        }
        return None;
    }
    None
}

pub fn detect_gax_v1(rom: &[u8]) -> Option<GaxV1Sig> {
    memchr::memmem::find(rom, &GAX_CALC_NOTE_SIG).map(|pos| GaxV1Sig { calc_note_off: pos })
}

pub fn detect_rdrv(rom: &[u8]) -> Option<RdrvSig> {
    memchr::memmem::find(rom, &RDRV_NOTE_ON_SIG).map(|pos| RdrvSig { blob_rom_off: pos })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_mp2k_pool_gax_and_rdrv_signatures() {
        let mut rom = vec![0u8; 0x200];
        // MP2K literal pool at 0x40
        for (i, word) in [0x0300_7FF0u32, 0x6873_6D53, 0x0300_2001, 0x0400_0006, 0x350].iter().enumerate() {
            let at = 0x40 + i * 4;
            rom[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        // GAX v1 at 0x80
        rom[0x80..0x80 + GAX_CALC_NOTE_SIG.len()].copy_from_slice(&GAX_CALC_NOTE_SIG);
        // RDRV at 0x100
        rom[0x100..0x100 + RDRV_NOTE_ON_SIG.len()].copy_from_slice(&RDRV_NOTE_ON_SIG);

        let report = scan(&rom);
        assert_eq!(report.mp2k, vec![Mp2kSig { sound_main_off: 0x40, sound_main_ram: 0x0300_2001 }]);
        assert_eq!(report.gax_v1, Some(GaxV1Sig { calc_note_off: 0x80 }));
        assert_eq!(report.rdrv, Some(RdrvSig { blob_rom_off: 0x100 }));
        assert_eq!(report.summary(), vec!["MP2K/m4a", "GAX-v1", "RDRV"]);
    }

    #[test]
    fn returns_empty_for_unknown_rom() {
        assert!(scan(&[0u8; 0x100]).summary().is_empty());
    }
}
