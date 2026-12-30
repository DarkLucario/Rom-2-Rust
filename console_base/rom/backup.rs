// Derived from JRickey/gba-recomp (crates/gba-core/src/backup.rs), MIT OR Apache-2.0, Copyright (c) 2026 JRickey.
//! Cartridge backup media detection and Flash 64K/128K state machine.
//!
//! The type is detected by scanning the ROM for the SDK library ID strings
//! (`EEPROM_V`, `SRAM_V`, `SRAM_F_V`, `FLASH_V`, `FLASH512_V`, `FLASH1M_V`).
//! Flash implements Macronix ID mode (`0xC2/0x1C` for 64K, `0xC2/0x09` for 128K),
//! byte write (clearing bits), 4 KB sector erase, chip erase, and 64 KB bank switching.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupKind {
    None,
    Sram,
    Flash64,
    Flash128,
    Eeprom,
}

/// Scan a GBA ROM image for SDK backup ID strings.
pub fn detect(rom: &[u8]) -> BackupKind {
    let find = |needle: &[u8]| rom.windows(needle.len()).any(|w| w == needle);
    // Specific before generic so FLASH1M matches before FLASH.
    if find(b"FLASH1M_V") {
        BackupKind::Flash128
    } else if find(b"FLASH512_V") || find(b"FLASH_V") {
        BackupKind::Flash64
    } else if find(b"EEPROM_V") {
        BackupKind::Eeprom
    } else if find(b"SRAM_V") || find(b"SRAM_F_V") {
        BackupKind::Sram
    } else {
        BackupKind::None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlashState {
    Ready,
    Cmd1,      // saw AA @ 5555
    Cmd2,      // saw 55 @ 2AAA
    Erase,     // 0x80 armed: expect AA, 55, then 0x10/0x30
    EraseCmd1,
    EraseCmd2,
    Write,     // next byte write goes to the array
    Bank,      // next write to 0x0E000000 selects the bank
}

pub struct Flash {
    pub data: Vec<u8>,
    state: FlashState,
    id_mode: bool,
    bank: usize,
    two_banks: bool,
}

impl Flash {
    pub fn new(two_banks: bool, initial: &[u8]) -> Flash {
        let len = if two_banks { 0x2_0000 } else { 0x1_0000 };
        let mut data = vec![0xFF; len];
        let n = initial.len().min(len);
        data[..n].copy_from_slice(&initial[..n]);
        Flash { data, state: FlashState::Ready, id_mode: false, bank: 0, two_banks }
    }

    pub fn read(&self, addr: u32) -> u8 {
        let off = (addr & 0xFFFF) as usize;
        if self.id_mode {
            return match off {
                0 => 0xC2, // Macronix
                1 => if self.two_banks { 0x09 } else { 0x1C },
                _ => 0xFF,
            };
        }
        self.data[self.bank * 0x1_0000 + off]
    }

    /// Returns true when the command changed the stored Flash array.
    pub fn write(&mut self, addr: u32, value: u8) -> bool {
        let off = addr & 0xFFFF;
        use FlashState::*;
        match self.state {
            Write => {
                // Flash writes only clear bits.
                let i = self.bank * 0x1_0000 + off as usize;
                self.data[i] &= value;
                self.state = Ready;
                return true;
            }
            Bank => {
                if off == 0 && self.two_banks {
                    self.bank = (value & 1) as usize;
                }
                self.state = Ready;
                return false;
            }
            _ => {}
        }
        match (self.state, off, value) {
            (Ready, 0x5555, 0xAA) => self.state = Cmd1,
            (Cmd1, 0x2AAA, 0x55) => self.state = Cmd2,
            (Cmd2, 0x5555, 0x90) => {
                self.id_mode = true;
                self.state = Ready;
            }
            (Cmd2, 0x5555, 0xF0) => {
                self.id_mode = false;
                self.state = Ready;
            }
            (Cmd2, 0x5555, 0x80) => self.state = Erase,
            (Cmd2, 0x5555, 0xA0) => self.state = Write,
            (Cmd2, 0x5555, 0xB0) => self.state = Bank,
            (Erase, 0x5555, 0xAA) => self.state = EraseCmd1,
            (EraseCmd1, 0x2AAA, 0x55) => self.state = EraseCmd2,
            (EraseCmd2, 0x5555, 0x10) => {
                self.data.fill(0xFF);
                self.state = Ready;
                return true;
            }
            (EraseCmd2, _, 0x30) => {
                // 4 KB sector erase at the written address.
                let base = self.bank * 0x1_0000 + (off as usize & 0xF000);
                self.data[base..base + 0x1000].fill(0xFF);
                self.state = Ready;
                return true;
            }
            _ => self.state = Ready,
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_backup_types() {
        assert_eq!(detect(b"xxFLASH1M_Vyy"), BackupKind::Flash128);
        assert_eq!(detect(b"xxFLASH512_V12"), BackupKind::Flash64);
        assert_eq!(detect(b"xxFLASH_V12"), BackupKind::Flash64);
        assert_eq!(detect(b"..EEPROM_V11.."), BackupKind::Eeprom);
        assert_eq!(detect(b"..SRAM_V100"), BackupKind::Sram);
        assert_eq!(detect(b"..SRAM_F_V100"), BackupKind::Sram);
        assert_eq!(detect(b"nothing"), BackupKind::None);
    }

    #[test]
    fn flash_id_write_bank_and_sector_erase() {
        let mut f = Flash::new(true, &[]);
        let cmd = |f: &mut Flash, b| {
            f.write(0x0E00_5555, 0xAA);
            f.write(0x0E00_2AAA, 0x55);
            f.write(0x0E00_5555, b)
        };
        cmd(&mut f, 0x90);
        assert_eq!(f.read(0x0E00_0000), 0xC2);
        assert_eq!(f.read(0x0E00_0001), 0x09);
        cmd(&mut f, 0xF0);
        assert_eq!(f.read(0x0E00_0000), 0xFF);

        cmd(&mut f, 0xA0);
        assert!(f.write(0x0E00_1234, 0x5A));
        assert_eq!(f.read(0x0E00_1234), 0x5A);

        // Switch to bank 1 and write independently.
        cmd(&mut f, 0xB0);
        assert!(!f.write(0x0E00_0000, 1));
        assert_eq!(f.read(0x0E00_1234), 0xFF);
        cmd(&mut f, 0xA0);
        assert!(f.write(0x0E00_1234, 0x3C));
        assert_eq!(f.read(0x0E00_1234), 0x3C);

        // Erase bank 1 sector, bank 0 stays intact.
        cmd(&mut f, 0x80);
        f.write(0x0E00_5555, 0xAA);
        f.write(0x0E00_2AAA, 0x55);
        assert!(f.write(0x0E00_1000, 0x30));
        assert_eq!(f.read(0x0E00_1234), 0xFF);
        cmd(&mut f, 0xB0);
        f.write(0x0E00_0000, 0);
        assert_eq!(f.read(0x0E00_1234), 0x5A);
    }
}
