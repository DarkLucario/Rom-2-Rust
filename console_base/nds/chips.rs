//! The small chips of a DS: the save chip in the cartridge, the clock, and what hangs on the second processor's serial bus (power, settings, touch screen).

/// The save chip. How many address bytes it wants follows from its size.
pub struct Save { pub bytes: Vec<u8>, pub out: u8, pub changed: bool, sent: Vec<u8>, at: usize, open: bool, active: bool }
impl Save {
    pub fn new(old: Option<Vec<u8>>, size: usize) -> Save {
        let mut bytes = old.unwrap_or_default();
        bytes.resize(size, 0xFF);
        Save { bytes, out: 0xFF, changed: false, sent: vec![], at: 0, open: false, active: false }
    }

    /// One byte goes in, `out` comes back. `hold`: more of the same command follows.
    pub fn byte(&mut self, v: u8, hold: bool) {
        if !self.active { self.sent.clear(); self.active = true }
        self.out = if self.bytes.is_empty() { 0xFF } else { self.answer(v) };
        if !hold { self.end() }
    }

    /// The chip is let go.
    pub fn end(&mut self) {
        if std::mem::take(&mut self.active) && matches!(self.sent.first(), Some(0x02 | 0x0A | 0xDB | 0xD8)) { self.open = false }
    }

    fn answer(&mut self, v: u8) -> u8 {
        let size = self.bytes.len();
        let wide = match size { ..=0x200 => 1, ..=0x1_0000 => 2, _ => 3 };
        let n = self.sent.len();
        if n <= wide { self.sent.push(v) }
        let command = self.sent[0];
        if n == 0 {
            match command { 6 => self.open = true, 4 => self.open = false, _ => {} }
            return 0xFF;
        }
        match command {
            5 => return (self.open as u8) << 1,
            0x9F => return if wide == 3 { [0x20, 0x40, if size > 0x4_0000 { 0x13 } else { 0x12 }].get(n - 1).copied().unwrap_or(0) } else { 0xFF },
            _ => {}
        }
        if n <= wide {
            self.at = if n == 1 { 0 } else { self.at } << 8 | v as usize;
            if n < wide { return 0xFF }
            if wide == 1 && command & 8 != 0 { self.at |= 0x100 } // the half of a very small chip is in the command
            self.at %= size;
            let block = match command { 0xDB => 0x100, 0xD8 => 0x1_0000, _ => 0 };
            if block > 0 && self.open && wide == 3 {
                let from = self.at & !(block - 1);
                self.bytes[from..(from + block).min(size)].fill(0xFF);
                self.changed = true;
            }
            return 0xFF;
        }
        let page = match size { ..=0x200 => 16, ..=0x2000 => 32, ..=0x1_0000 => 128, _ => 256 };
        let read = command == 3 || wide == 1 && command == 0x0B || wide == 3 && command == 0x0B;
        let write = command == 2 || command == 0x0A;
        if read {
            let v = self.bytes[self.at];
            self.at = (self.at + 1) % size;
            return v;
        }
        if write && self.open {
            // Programming a flash chip only clears bits. 0x0A erases first.
            let old = self.bytes[self.at];
            self.bytes[self.at] = if wide == 3 && command == 2 { old & v } else { v };
            self.changed = true;
            self.at = self.at & !(page - 1) | (self.at + 1) & (page - 1);
        }
        0xFF
    }
}

/// The clock: one wire for the bits, one for the pace, one to choose the chip.
pub struct Clock { seconds: u64, part: u64, pins: u8, sent: u32, bits: u32, out: Vec<u8>, given: usize, level: u8, status: [u8; 2], free: [u8; 8], into: Vec<u8> }
impl Clock {
    pub fn new(seconds: u64) -> Clock { Clock { seconds, part: 0, pins: 0, sent: 0, bits: 0, out: vec![], given: 0, level: 0, status: [2, 0], free: [0; 8], into: vec![] } }

    pub fn pass(&mut self, cycles: u64) {
        self.part += cycles;
        self.seconds += self.part / 33_513_982;
        self.part %= 33_513_982;
    }

    pub fn read(&self) -> u8 { if self.pins & 0x10 == 0 { self.pins & !1 | self.level } else { self.pins } }

    pub fn write(&mut self, v: u8) {
        let old = std::mem::replace(&mut self.pins, v);
        if v & 4 == 0 { (self.sent, self.bits, self.given) = (0, 0, 0); self.out.clear(); self.into.clear(); return }
        if old & 4 == 0 { return }
        let (rise, fall) = (v & 2 != 0 && old & 2 == 0, v & 2 == 0 && old & 2 != 0);
        if self.bits >= 8 && self.sent & 1 != 0 { // the chip speaks, lowest bit first
            if fall {
                self.level = self.out.get(self.given / 8).copied().unwrap_or(0) >> (self.given % 8) & 1;
                self.given += 1;
            }
        } else if rise {
            if self.bits < 8 {
                self.sent = self.sent << 1 | (v & 1) as u32;
                self.bits += 1;
                if self.bits == 8 { self.command() }
            } else {
                if self.given % 8 == 0 { self.into.push(0) }
                *self.into.last_mut().unwrap() |= (v & 1) << (self.given % 8);
                self.given += 1;
                if self.given % 8 == 0 { self.take() }
            }
        }
    }

    fn command(&mut self) {
        if self.sent & 0xF0 != 0x60 { self.sent = (self.sent as u8).reverse_bits() as u32 } // some programs send it the other way round
        let time = self.time();
        self.out = match self.sent >> 1 & 7 { 0 => vec![self.status[0]], 1 => vec![self.status[1]], 2 => time.to_vec(), 3 => time[4..].to_vec(), 4 => self.free[..3].to_vec(), 5 => self.free[3..6].to_vec(), 6 => vec![self.free[6]], _ => vec![self.free[7]] };
    }

    fn take(&mut self) {
        let (n, v) = (self.into.len() - 1, *self.into.last().unwrap());
        match self.sent >> 1 & 7 { 0 if n == 0 => self.status[0] = v & 0x0E, 1 if n == 0 => self.status[1] = v, 4 if n < 3 => self.free[n] = v, 5 if n < 3 => self.free[3 + n] = v, 6 if n == 0 => self.free[6] = v, 7 if n == 0 => self.free[7] = v, _ => {} }
    }

    /// Year, month, day, day of the week, hour, minute, second, each as two decimal digits.
    fn time(&self) -> [u8; 7] {
        let (days, s) = (self.seconds / 86400, self.seconds % 86400);
        let z = days as i64 + 719_468; // days since 1 March of the year 0
        let era = z / 146_097;
        let doe = z % 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
        let year = yoe + era * 400 + (month <= 2) as i64;
        let two = |v: u64| (v / 10 << 4 | v % 10) as u8;
        let hour = s / 3600;
        let shown = if self.status[0] & 2 != 0 { hour } else { hour % 12 };
        [two(year as u64 % 100), two(month as u64), two(day as u64), ((days + 4) % 7) as u8, two(shown) | ((hour >= 12) as u8) << 6, two(s / 60 % 60), two(s % 60)]
    }
}

/// Power, settings memory and touch screen.
pub struct Spi { pub control: u16, pub out: u8, pub busy: u64, sent: Vec<u8>, device: u16, touch: u16, power: [u8; 8], flash: Save }
impl Spi {
    pub fn new() -> Spi {
        let mut flash = vec![0xFF; 0x4_0000];
        flash[0x20..0x22].copy_from_slice(&((0x3_FE00u32 >> 3) as u16).to_le_bytes()); // where the settings are, in steps of 8
        let settings = Self::made();
        for at in [0x3_FE00, 0x3_FF00] { flash[at..at + settings.len()].copy_from_slice(&settings); }
        Spi { control: 0, out: 0, busy: 0, sent: vec![], device: 0, touch: 0, power: [0x0D, 0, 0, 1, 0, 0, 0, 0], flash: Save::new(Some(flash), 0x4_0000) }
    }

    /// The owner's settings: name, English, and a touch screen that gives 16 steps for each pixel.
    fn made() -> Vec<u8> {
        let mut s = vec![0u8; 0x100];
        s[0] = 5;
        s[2] = 2; // colour
        (s[3], s[4]) = (1, 1); // birthday
        for (i, c) in "Player".encode_utf16().enumerate() { s[6 + i * 2..8 + i * 2].copy_from_slice(&c.to_le_bytes()); }
        s[0x1A] = 6;
        for (i, v) in [0u16, 0].into_iter().enumerate() { s[0x58 + i * 2..0x5A + i * 2].copy_from_slice(&v.to_le_bytes()); }
        let (x, y) = (255u16 * 16, 191u16 * 16);
        s[0x5E..0x60].copy_from_slice(&x.to_le_bytes());
        s[0x60..0x62].copy_from_slice(&y.to_le_bytes());
        (s[0x62], s[0x63]) = (255, 191);
        s[0x64] = 1; // English
        let mut crc = 0xFFFFu16;
        for b in &s[..0x70] { crc ^= *b as u16; for _ in 0..8 { crc = crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 } } }
        s[0x72..0x74].copy_from_slice(&crc.to_le_bytes());
        s
    }
    pub fn settings(&self) -> Vec<u8> { self.flash.bytes[0x3_FE00..0x3_FE70].to_vec() }
    pub fn end(&mut self) { self.sent.clear(); self.flash.end() }

    /// True: the program has switched the console off.
    pub fn byte(&mut self, v: u8, touch: Option<(u8, u8)>) -> bool {
        let device = self.control >> 8 & 3;
        if device != self.device { self.sent.clear(); self.device = device }
        let n = self.sent.len();
        if n < 8 { self.sent.push(v) }
        let mut off = false;
        self.out = match device {
            0 if n == 1 => {
                let which = self.sent[0] & 7;
                if self.sent[0] & 0x80 != 0 { self.power[which as usize] } else { self.power[which as usize] = v; off = which == 0 && v & 0x40 != 0; 0 }
            }
            1 => { self.flash.byte(v, self.control & 0x800 != 0); self.flash.out }
            2 => {
                let out = if n % 3 == 1 || n == 1 { (self.touch >> 5) as u8 } else { (self.touch << 3) as u8 };
                if v & 0x80 != 0 {
                    self.sent = vec![v];
                    self.touch = match (v >> 4 & 7, touch) { (5, Some(p)) => p.0 as u16 * 16, (1, Some(p)) => p.1 as u16 * 16, (5, None) => 0, _ => 0xFFF };
                }
                out
            }
            _ => 0,
        };
        if self.control & 0x800 == 0 { self.sent.clear() }
        off
    }
}
