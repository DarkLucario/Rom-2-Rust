//! The picture of a DS without its 3D part: nine banks of video memory, and two engines that draw backgrounds and sprites line by line.
//! Colours have 6 bits for each of red, green and blue, as on the screens.

pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 192;
/// Where each bank A to I begins in `memory`, and how many pages of 16 KB it has.
const BANKS: [(usize, usize); 9] = [(0, 8), (0x20000, 8), (0x40000, 8), (0x60000, 8), (0x80000, 4), (0x90000, 1), (0x94000, 1), (0x98000, 2), (0xA0000, 1)];
const PAGE: usize = 0x4000;
const WHITE: u32 = 0x3_FFFF;
const SOLID: u32 = 1 << 31;

/// What the banks can be used for. The number is where its pages begin in `pages`.
#[derive(Clone, Copy, PartialEq)]
enum Use { BackA = 0, SpriteA = 32, BackB = 48, SpriteB = 56, ColoursA = 64, ColoursB = 68, SpriteColoursA = 72, SpriteColoursB = 73, Second = 74, Texture = 90, TextureColours = 122 }
const PAGES: usize = 130;

pub struct Video {
    pub colours: Vec<u8>,
    pub sprites: Vec<u8>,
    pub memory: Vec<u8>,
    pub banks: [u8; 9],
    /// For each page: the banks that answer there, and where in `memory`.
    pages: Vec<Vec<usize>>,
    /// The two finished pictures, the upper screen first: red, green, blue with 6 bits each, red lowest.
    pub screens: [Vec<u32>; 2],
    points: [[[i32; 2]; 2]; 2], // engine, background 2 or 3, x or y
    capture: Option<u32>,
    /// Whether this line is inside each engine's two windows.
    windows: [[bool; 2]; 2],
}

fn half(from: &[u8], at: usize) -> u16 { u16::from_le_bytes([from[at], from[at + 1]]) }
fn wide(from: &[u8], at: usize) -> u32 { half(from, at) as u32 | (half(from, at + 2) as u32) << 16 }
fn six(c: u16) -> u32 { let c = c as u32; (c & 31) << 1 | (c >> 5 & 31) << 7 | (c >> 10 & 31) << 13 }
fn each(a: u32, f: impl Fn(u32) -> u32) -> u32 { f(a & 63) | f(a >> 6 & 63) << 6 | f(a >> 12 & 63) << 12 }
fn mix(a: u32, b: u32, x: u32, y: u32) -> u32 { (0..3).fold(0, |o, i| { let s = i * 6; o | ((((a >> s & 63) * x + (b >> s & 63) * y + 8) >> 4).min(63)) << s }) }
fn lighter(a: u32, f: u32) -> u32 { each(a, |c| c + ((63 - c) * f + 8 >> 4)) }
fn darker(a: u32, f: u32) -> u32 { each(a, |c| c - (c * f + 7 >> 4)) }

/// One pixel of the sprites: its colour, its place in the order, and how it mixes. 0..=15: a picture sprite with its own strength.
#[derive(Clone, Copy)]
struct Dot { colour: u32, order: u8, mixes: Option<u8> }
const ALWAYS: u8 = 255; // half transparent, with the strength in the register

impl Video {
    pub fn new() -> Video {
        Video { colours: vec![0; 0x800], sprites: vec![0; 0x800], memory: vec![0; 0xA_4000], banks: [0; 9], pages: vec![vec![]; PAGES], screens: [vec![0; WIDTH * HEIGHT], vec![0; WIDTH * HEIGHT]], points: Default::default(), capture: None, windows: Default::default() }
    }

    /// A bank gets a new use.
    pub fn bank(&mut self, n: usize, control: u8) {
        self.banks[n] = control;
        self.pages.iter_mut().for_each(|p| p.clear());
        for (n, c) in self.banks.into_iter().enumerate() {
            if c & 0x80 == 0 { continue }
            let (at, count) = BANKS[n];
            let (kind, o) = (c & if n < 2 { 3 } else { 7 }, (c >> 3 & 3) as usize);
            let small = (o & 1) + (o >> 1) * 4;
            let places: Vec<(Use, usize)> = match (n, kind) {
                (0..=3, 1) => vec![(Use::BackA, o * 8)],
                (0 | 1, 2) => vec![(Use::SpriteA, (o & 1) * 8)],
                (2 | 3, 2) => vec![(Use::Second, (o & 1) * 8)],
                (0..=3, 3) => vec![(Use::Texture, o * 8)],
                (2, 4) => vec![(Use::BackB, 0)],
                (3, 4) => vec![(Use::SpriteB, 0)],
                (4, 1) => vec![(Use::BackA, 0)],
                (4, 2) => vec![(Use::SpriteA, 0)],
                (4, 3) => vec![(Use::TextureColours, 0)],
                (4, 4) => vec![(Use::ColoursA, 0)],
                (5 | 6, 1) => vec![(Use::BackA, small), (Use::BackA, small + 2)],
                (5 | 6, 2) => vec![(Use::SpriteA, small), (Use::SpriteA, small + 2)],
                (5 | 6, 3) => vec![(Use::TextureColours, small)],
                (5 | 6, 4) => vec![(Use::ColoursA, (o & 1) * 2)],
                (5 | 6, 5) => vec![(Use::SpriteColoursA, 0)],
                (7, 1) => vec![(Use::BackB, 0), (Use::BackB, 4)],
                (7, 2) => vec![(Use::ColoursB, 0)],
                (8, 1) => vec![(Use::BackB, 2), (Use::BackB, 3), (Use::BackB, 6), (Use::BackB, 7)],
                (8, 2) => (0..8).map(|i| (Use::SpriteB, i)).collect(),
                (8, 3) => vec![(Use::SpriteColoursB, 0)],
                _ => vec![],
            };
            let pages = if matches!((n, kind), (4, 4)) { 2 } else { count }; // four times 8 KB
            for (what, first) in places {
                for i in 0..pages { self.pages[what as usize + first + i].push(at + i * PAGE); }
            }
        }
    }

    /// Which banks the second processor has.
    pub fn banks_of_second(&self) -> u32 { (self.banks[2] & 0x87 == 0x82) as u32 | ((self.banks[3] & 0x87 == 0x82) as u32) << 1 }

    /// The pages behind an address, as a processor sees it.
    fn place(&self, second: bool, a: u32) -> Result<(usize, usize), usize> {
        let a = a as usize & 0xFF_FFFF;
        if second { return Ok((Use::Second as usize + (a & 0x3_FFFF) / PAGE, a % PAGE)) }
        Ok(match a >> 21 {
            0 => (Use::BackA as usize + (a & 0x7_FFFF) / PAGE, a % PAGE),
            1 => (Use::BackB as usize + (a & 0x1_FFFF) / PAGE, a % PAGE),
            2 => (Use::SpriteA as usize + (a & 0x3_FFFF) / PAGE, a % PAGE),
            3 => (Use::SpriteB as usize + (a & 0x1_FFFF) / PAGE, a % PAGE),
            _ => return Err(a & 0xF_FFFF),
        })
    }

    /// Bank and place of an address in the direct view, if that bank is there.
    fn direct(&self, a: usize) -> Option<usize> {
        let n = BANKS.iter().position(|b| a >= b.0 && a < b.0 + b.1 * PAGE)?;
        (self.banks[n] & 0x87 == 0x80).then_some(a)
    }

    pub fn read(&self, second: bool, a: u32, size: u32) -> u32 {
        let take = |at: usize| match size { 1 => self.memory[at] as u32, 2 => half(&self.memory, at) as u32, _ => wide(&self.memory, at) };
        match self.place(second, a) {
            Ok((page, at)) => self.pages[page].iter().fold(0, |v, from| v | take(from + at)),
            Err(a) => self.direct(a).map_or(0, take),
        }
    }

    pub fn write(&mut self, second: bool, a: u32, size: u32, v: u32) {
        let bytes = &v.to_le_bytes()[..size as usize];
        match self.place(second, a) {
            Ok((page, at)) => for from in &self.pages[page] { self.memory[from + at..from + at + bytes.len()].copy_from_slice(bytes) },
            Err(a) => if let Some(at) = self.direct(a) { self.memory[at..at + bytes.len()].copy_from_slice(bytes) },
        }
    }

    #[inline]
    fn byte(&self, base: usize, a: usize) -> u8 {
        match &self.pages[base + a / PAGE][..] { [] => 0, [one] => self.memory[one + a % PAGE], more => more.iter().fold(0, |v, p| v | self.memory[p + a % PAGE]) }
    }
    #[inline]
    fn pair(&self, base: usize, a: usize) -> u16 { self.byte(base, a) as u16 | (self.byte(base, a + 1) as u16) << 8 }

    /// The program has written where a turned background begins.
    pub fn reference(&mut self, r: usize, io: &[u8]) {
        let (engine, n, axis) = (r >> 12, (r >> 4 & 1) ^ 0, (r >> 2) & 1);
        self.points[engine][n][axis] = (wide(io, r & !3) << 4) as i32 >> 4;
    }

    /// The last line has been drawn.
    pub fn vblank(&mut self, io: &mut [u8]) {
        for r in [0x28, 0x2C, 0x38, 0x3C, 0x1028, 0x102C, 0x1038, 0x103C] { self.reference(r, io); }
        if self.capture.take().is_some() { io[0x67] &= 0x7F }
    }

    /// A line begins, also one that is not shown. The windows compare only 8 bits of its number.
    pub fn begin(&mut self, line: u32, io: &[u8]) {
        for engine in 0..2 { for n in 0..2 {
            let v = half(io, (engine << 12) + 0x44 + n * 2) as u32;
            if line & 255 == v & 255 { self.windows[engine][n] = false } else if line & 255 == v >> 8 { self.windows[engine][n] = true }
        } }
    }

    /// Draws one line of both screens.
    pub fn line(&mut self, y: usize, io: &mut [u8]) {
        if y == 0 { self.capture = Some(wide(io, 0x64)).filter(|c| c >> 31 != 0) }
        let power = half(io, 0x304);
        for engine in 0..2 {
            let regs = &io[engine << 12..(engine << 12) + 0x70];
            let control = wide(regs, 0);
            let on = power & 1 != 0 && power & [2, 0x200][engine] != 0;
            let mode = control >> 16 & if engine == 0 { 3 } else { 1 };
            let capture = self.capture.filter(|_| engine == 0);
            let drawn = if on && (mode == 1 || capture.is_some()) { self.compose(engine, y, regs) } else { [WHITE; WIDTH] };
            let mut out = match mode {
                1 => drawn,
                2 => { let bank = (control >> 18 & 3) as usize; std::array::from_fn(|x| if self.banks[bank] & 0x87 == 0x80 { six(half(&self.memory, bank * 0x20000 + (y * WIDTH + x) * 2)) } else { 0 }) }
                3 => [0; WIDTH], // from the main memory: not there yet
                _ => [WHITE; WIDTH],
            };
            if let Some(c) = capture { self.keep(c, control, y, &drawn) }
            let bright = half(regs, 0x6C);
            let f = (bright as u32 & 31).min(16);
            match bright >> 14 { 1 => out.iter_mut().for_each(|c| *c = each(*c, |c| c + ((63 - c) * f >> 4))), 2 => out.iter_mut().for_each(|c| *c = each(*c, |c| c - (c * f + 15 >> 4))), _ => {} }
            if !on { out = [0; WIDTH] }
            let screen = (engine == 1) ^ (power & 0x8000 == 0);
            self.screens[screen as usize][y * WIDTH..][..WIDTH].copy_from_slice(&out);
            for n in 0..2 {
                self.points[engine][n][0] = self.points[engine][n][0].wrapping_add(half(regs, 0x22 + n * 16) as i16 as i32);
                self.points[engine][n][1] = self.points[engine][n][1].wrapping_add(half(regs, 0x26 + n * 16) as i16 as i32);
            }
        }
    }

    /// Writes a line of the picture into the video memory (display capture).
    fn keep(&mut self, c: u32, control: u32, y: usize, drawn: &[u32; WIDTH]) {
        let (w, h) = [(128, 128), (256, 64), (256, 128), (256, 192)][c as usize >> 20 & 3];
        if y >= h { return }
        let bank = c as usize >> 16 & 3;
        if self.banks[bank] & 0x87 != 0x80 { return }
        let from_bank = control as usize >> 18 & 3;
        let from = if control >> 16 & 3 == 2 { 0 } else { (c as usize >> 26 & 3) * 0x8000 };
        let (ea, eb) = ((c & 31).min(16), (c >> 8 & 31).min(16));
        for x in 0..w {
            let a = drawn[x];
            let a = ((a >> 1 & 31) | (a >> 7 & 31) << 5 | (a >> 13 & 31) << 10) as u16 | 0x8000;
            let b = if c & 1 << 25 == 0 && self.banks[from_bank] & 0x87 == 0x80 { half(&self.memory, from_bank * 0x20000 + (from + (y * WIDTH + x) * 2) % 0x20000) } else { 0 };
            let v = match c >> 29 & 3 {
                0 => a,
                1 => b,
                _ => {
                    let (fa, fb) = (if a >> 15 != 0 { ea } else { 0 }, if b >> 15 != 0 { eb } else { 0 });
                    (0..3).fold(((fa > 0 || fb > 0) as u16) << 15, |o, i| o | ((((a >> (i * 5) & 31) as u32 * fa + (b >> (i * 5) & 31) as u32 * fb + 8) >> 4).min(31) as u16) << (i * 5))
                }
            };
            let at = bank * 0x20000 + ((c as usize >> 18 & 3) * 0x8000 + (y * w + x) * 2) % 0x20000;
            self.memory[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
    }

    fn colour(&self, engine: usize, sprite: bool, n: usize) -> u32 { six(half(&self.colours, engine * 0x400 + sprite as usize * 0x200 + n * 2)) }

    fn compose(&self, engine: usize, y: usize, regs: &[u8]) -> [u32; WIDTH] {
        let control = wide(regs, 0);
        if control & 0x80 != 0 { return [WHITE; WIDTH] }
        let mut backs: Vec<(u8, usize, [u32; WIDTH])> = vec![]; // order, number, colours
        for n in 0..4 {
            if control >> (8 + n) & 1 == 0 { continue }
            let k = half(regs, 8 + n * 2);
            let mode = control & 7;
            #[derive(PartialEq)]
            enum Kind { Text, Turned, More, Large }
            let kind = match (n, mode) {
                (0, 6) | (1, 6) | (3, 6) => continue,
                (0, _) if engine == 0 && control & 8 != 0 => continue, // the 3D picture: not there yet
                (0 | 1, _) => Kind::Text,
                (2, 0 | 1 | 3) | (3, 0) => Kind::Text,
                (2, 2 | 4) | (3, 1 | 2) => Kind::Turned,
                (2, 5) | (3, 3..=5) => Kind::More,
                (2, 6) if engine == 0 => Kind::Large,
                _ => continue,
            };
            let mut line = [0; WIDTH];
            match kind { Kind::Text => self.text(engine, n, y, k, regs, &mut line), Kind::Turned => self.turned(engine, n, y, k, regs, 0, &mut line), Kind::More => self.turned(engine, n, y, k, regs, 1, &mut line), Kind::Large => self.turned(engine, n, y, k, regs, 2, &mut line) }
            backs.push(((k & 3) as u8, n, line));
        }
        backs.sort_by_key(|b| (b.0, b.1));
        let (mut dots, mut window) = ([None; WIDTH], [false; WIDTH]);
        if control & 0x1000 != 0 { self.objects(engine, y, control, half(regs, 0x4C), &mut dots, &mut window) }

        let (inside, outside) = (half(regs, 0x48), half(regs, 0x4A));
        let any = control >> 13 & 7 != 0;
        let across = |n: usize, x: usize| { let v = half(regs, 0x40 + n * 2); let (l, r) = (v as usize >> 8, v as usize & 255); if l <= r { x >= l && x < r } else { x >= l || x < r } };
        let there = [control >> 13 & 1 != 0 && self.windows[engine][0], control >> 14 & 1 != 0 && self.windows[engine][1]];
        let (effect, strength, light) = (half(regs, 0x50), half(regs, 0x52), (half(regs, 0x54) as u32 & 31).min(16));
        let (ea, eb) = ((strength as u32 & 31).min(16), (strength as u32 >> 8 & 31).min(16));
        let ground = self.colour(engine, false, 0);
        std::array::from_fn(|x| {
            let may = if !any { 0x3F } else if there[0] && across(0, x) { inside & 0x3F } else if there[1] && across(1, x) { inside >> 8 & 0x3F } else if control >> 15 & 1 != 0 && window[x] { outside >> 8 & 0x3F } else { outside & 0x3F };
            let dot: Option<Dot> = dots[x].filter(|_| may & 0x10 != 0);
            let mut found = [(ground, 5usize), (0, 9)];
            let mut n = 0;
            let mut add = |c: u32, which: usize| { if n < 2 { if n == 0 { found[1] = found[0]; found[0] = (c, which) } else { found[1] = (c, which) } n += 1; } };
            let mut waiting = dot;
            for (order, which, line) in &backs {
                if let Some(d) = waiting && d.order <= *order { add(d.colour, 4); waiting = None }
                if may >> which & 1 != 0 && line[x] & SOLID != 0 { add(line[x] & WHITE, *which) }
            }
            if let Some(d) = waiting { add(d.colour, 4) }
            let (top, under) = (found[0], found[1]);
            let below = under.1 < 6 && effect >> (8 + under.1) & 1 != 0;
            if top.1 == 4 && let Some(m) = dot.and_then(|d| d.mixes) && below {
                return if m == ALWAYS { mix(top.0, under.0, ea, eb) } else { mix(top.0, under.0, m as u32 + 1, 15 - m as u32) };
            }
            if may & 0x20 == 0 || effect >> top.1 & 1 == 0 { return top.0 }
            match effect >> 6 & 3 { 1 if below => mix(top.0, under.0, ea, eb), 2 => lighter(top.0, light), 3 => darker(top.0, light), _ => top.0 }
        })
    }

    fn text(&self, engine: usize, n: usize, y: usize, k: u16, regs: &[u8], line: &mut [u32; WIDTH]) {
        let control = wide(regs, 0);
        let base = if engine == 0 { Use::BackA } else { Use::BackB } as usize;
        let room = if engine == 0 { 0x7_FFFF } else { 0x1_FFFF };
        let (tiles, map) = ((k as usize >> 2 & 15) * 0x4000 + if engine == 0 { (control as usize >> 24 & 7) << 16 } else { 0 }, (k as usize >> 8 & 31) * 0x800 + if engine == 0 { (control as usize >> 27 & 7) << 16 } else { 0 });
        let mosaic = half(regs, 0x4C) as usize;
        let (mx, my) = if k & 0x40 != 0 { ((mosaic & 15) + 1, (mosaic >> 4 & 15) + 1) } else { (1, 1) };
        let y = y - y % my + half(regs, 0x12 + n * 4) as usize;
        let slot = if n < 2 && k & 0x2000 != 0 { n + 2 } else { n };
        let more = if engine == 0 { Use::ColoursA } else { Use::ColoursB } as usize;
        for x in 0..WIDTH {
            if x % mx != 0 { line[x] = line[x - x % mx]; continue }
            let sx = x + half(regs, 0x10 + n * 4) as usize;
            let (tx, ty) = (sx >> 3 & 63, y >> 3 & 63);
            let block = match k >> 14 { 0 => 0, 1 => tx >> 5, 2 => ty >> 5, _ => (tx >> 5) + (ty >> 5) * 2 };
            let e = self.pair(base, (map + block * 0x800 + ((ty & 31) * 32 + (tx & 31)) * 2) & room);
            let (px, py) = (if e & 0x400 != 0 { 7 - (sx & 7) } else { sx & 7 }, if e & 0x800 != 0 { 7 - (y & 7) } else { y & 7 });
            let t = e as usize & 0x3FF;
            if k & 0x80 != 0 {
                let c = self.byte(base, (tiles + t * 64 + py * 8 + px) & room) as usize;
                if c != 0 { line[x] = SOLID | if control & 1 << 30 != 0 { six(self.pair(more, slot * 0x2000 + ((e as usize >> 12) * 256 + c) * 2)) } else { self.colour(engine, false, c) } }
            } else {
                let c = self.byte(base, (tiles + t * 32 + py * 4 + px / 2) & room) as usize >> ((px & 1) * 4) & 15;
                if c != 0 { line[x] = SOLID | self.colour(engine, false, (e as usize >> 12) * 16 + c) }
            }
        }
    }

    /// Backgrounds that can be turned. 0: tiles, 1: tiles with 16 bits each or a picture, 2: the one large picture.
    fn turned(&self, engine: usize, n: usize, y: usize, k: u16, regs: &[u8], kind: u8, line: &mut [u32; WIDTH]) {
        let control = wide(regs, 0);
        let base = if engine == 0 { Use::BackA } else { Use::BackB } as usize;
        let room = if engine == 0 { 0x7_FFFF } else { 0x1_FFFF };
        let block = |at: u32| if engine == 0 { (control as usize >> at & 7) << 16 } else { 0 };
        let r = 0x20 + (n - 2) * 16;
        let part = |i: usize| half(regs, r + i * 2) as i16 as i32;
        let mosaic = half(regs, 0x4C) as usize;
        let (mx, my) = if k & 0x40 != 0 { ((mosaic & 15) + 1, (mosaic >> 4 & 15) + 1) } else { (1, 1) };
        let back = (y % my) as i32; // the line where this block began
        let from = [self.points[engine][n - 2][0].wrapping_sub(part(1) * back), self.points[engine][n - 2][1].wrapping_sub(part(3) * back)];
        let size = k as usize >> 14;
        let picture = kind == 1 && k & 0x80 != 0;
        let (w, h) = match (kind, picture) { (2, _) => [(512, 1024), (1024, 512), (512, 256), (512, 512)][size], (_, true) => [(128, 128), (256, 256), (512, 256), (512, 512)][size], _ => (128 << size, 128 << size) };
        let (tiles, map) = ((k as usize >> 2 & 15) * 0x4000 + block(24), (k as usize >> 8 & 31) * 0x800 + block(27));
        let place = if kind == 2 { 0 } else { (k as usize >> 8 & 31) * 0x4000 };
        let more = if engine == 0 { Use::ColoursA } else { Use::ColoursB } as usize;
        for x in 0..WIDTH {
            if x % mx != 0 { line[x] = line[x - x % mx]; continue }
            let (mut px, mut py) = (from[0].wrapping_add(part(0) * x as i32) >> 8, from[1].wrapping_add(part(2) * x as i32) >> 8);
            if k & 0x2000 != 0 { (px, py) = (px & (w - 1), py & (h - 1)) } else if px < 0 || py < 0 || px >= w || py >= h { continue }
            let (px, py, w) = (px as usize, py as usize, w as usize);
            if picture && k & 4 != 0 {
                let c = self.pair(base, (place + (py * w + px) * 2) & room);
                if c >> 15 != 0 { line[x] = SOLID | six(c) }
            } else if picture || kind == 2 {
                let c = self.byte(base, (place + py * w + px) & room) as usize;
                if c != 0 { line[x] = SOLID | self.colour(engine, false, c) }
            } else if kind == 1 {
                let e = self.pair(base, (map + (py / 8 * (w / 8) + px / 8) * 2) & room) as usize;
                let (fx, fy) = (if e & 0x400 != 0 { 7 - px % 8 } else { px % 8 }, if e & 0x800 != 0 { 7 - py % 8 } else { py % 8 });
                let c = self.byte(base, (tiles + (e & 0x3FF) * 64 + fy * 8 + fx) & room) as usize;
                if c != 0 { line[x] = SOLID | if control & 1 << 30 != 0 { six(self.pair(more, n * 0x2000 + ((e >> 12) * 256 + c) * 2)) } else { self.colour(engine, false, c) } }
            } else {
                let e = self.byte(base, (map + py / 8 * (w / 8) + px / 8) & room) as usize;
                let c = self.byte(base, (tiles + e * 64 + py % 8 * 8 + px % 8) & room) as usize;
                if c != 0 { line[x] = SOLID | self.colour(engine, false, c) }
            }
        }
    }

    fn objects(&self, engine: usize, y: usize, control: u32, mosaic: u16, dots: &mut [Option<Dot>; WIDTH], window: &mut [bool; WIDTH]) {
        let base = if engine == 0 { Use::SpriteA } else { Use::SpriteB } as usize;
        let room = if engine == 0 { 0x3_FFFF } else { 0x1_FFFF };
        let more = if engine == 0 { Use::SpriteColoursA } else { Use::SpriteColoursB } as usize;
        let all = &self.sprites[engine * 0x400..][..0x400];
        let (mx, my) = ((mosaic as usize >> 8 & 15) + 1, (mosaic as usize >> 12) + 1);
        // Whether a dot is coarse. Where all sprites are clear, the one furthest back decides.
        let (mut flags, mut last) = ([false; WIDTH], [0u8; WIDTH]);
        for i in 0..128 {
            let (a, b, c) = (half(all, i * 8), half(all, i * 8 + 2), half(all, i * 8 + 4));
            let turned = a & 0x100 != 0;
            if !turned && a & 0x200 != 0 { continue }
            let mode = a >> 10 & 3;
            let (w, h) = match (a >> 14, b >> 14) {
                (0, s) => (8 << s, 8 << s),
                (1, s) => [(16, 8), (32, 8), (32, 16), (64, 32)][s as usize],
                (2, s) => [(8, 16), (8, 32), (16, 32), (32, 64)][s as usize],
                _ => continue,
            };
            let (bw, bh) = if turned && a & 0x200 != 0 { (w * 2, h * 2) } else { (w, h) };
            let row = y.wrapping_sub(a as usize & 255) & 255;
            if row >= bh { continue }
            let left = ((b as i32 & 0x1FF) << 23) >> 23;
            let coarse = a & 0x1000 != 0 && mode != 2;
            let row = if coarse { (y - y % my).wrapping_sub(a as usize & 255) & 255 } else { row };
            let row = row as i32; // above the sprite: 255 and less
            let part = |n: usize| half(all, (b as usize >> 9 & 31) * 32 + 6 + n * 8) as i16 as i32;
            let number = c as usize & 0x3FF;
            let order = (c >> 10 & 3) as u8;
            let strength = c >> 12;
            let colours = a & 0x2000 != 0;
            if mode == 3 && strength == 0 { continue }
            for bx in 0..bw as i32 {
                let x = left + bx;
                if !(0..WIDTH as i32).contains(&x) { continue }
                let (px, py) = if turned {
                    let (dx, dy) = (bx - bw as i32 / 2, row - bh as i32 / 2);
                    ((part(0) * dx + part(1) * dy + ((w as i32) << 7)) >> 8, (part(2) * dx + part(3) * dy + ((h as i32) << 7)) >> 8)
                } else { (if b & 0x1000 != 0 { w as i32 - 1 - bx } else { bx }, if b & 0x2000 != 0 { h as i32 - 1 - row } else { row }) };
                if turned && (px < 0 || py < 0 || px >= w as i32 || py >= h as i32) { continue }
                let (px, up, py) = (px as usize, py.div_euclid(8) as isize as usize, py as isize as usize);
                let x = x as usize;
                if mode != 2 && dots[x].is_none() && order >= last[x] { (flags[x], last[x]) = (coarse, order) }
                let colour = if mode == 3 {
                    let at = if control & 0x40 != 0 {
                        if control & 0x20 != 0 { continue }
                        (number << if engine == 0 && control & 1 << 22 != 0 { 8 } else { 7 }).wrapping_add(py.wrapping_mul(w).wrapping_add(px).wrapping_mul(2))
                    } else if control & 0x20 != 0 { ((number & 31) * 16 + (number & 0x3E0) * 128).wrapping_add(py.wrapping_mul(256).wrapping_add(px).wrapping_mul(2)) } else { ((number & 15) * 16 + (number & 0x3F0) * 128).wrapping_add(py.wrapping_mul(128).wrapping_add(px).wrapping_mul(2)) };
                    let v = self.pair(base, at & room);
                    if v >> 15 == 0 { continue }
                    six(v)
                } else {
                    let (tx, ty, each) = (px / 8, up, if colours { 64 } else { 32 });
                    let at = if control & 0x10 != 0 { (number << (5 + (control >> 20 & 3))).wrapping_add(ty.wrapping_mul(w / 8).wrapping_add(tx).wrapping_mul(each)) } else { (number * 32 + tx * each).wrapping_add(ty.wrapping_mul(1024)) };
                    let c = if colours { self.byte(base, at.wrapping_add(py % 8 * 8 + px % 8) & room) as usize } else { self.byte(base, at.wrapping_add(py % 8 * 4 + px % 8 / 2) & room) as usize >> (px % 2 * 4) & 15 };
                    if c == 0 { continue }
                    if colours && control >> 31 != 0 { six(self.pair(more, (strength as usize * 256 + c) * 2)) } else { self.colour(engine, true, if colours { c } else { strength as usize * 16 + c }) }
                };
                if mode == 2 { window[x] = true; continue }
                if dots[x].is_some_and(|d: Dot| d.order <= order) { continue }
                dots[x] = Some(Dot { colour, order, mixes: match mode { 1 => Some(ALWAYS), 3 => Some(strength as u8), _ => None } });
                flags[x] = coarse;
            }
        }
        // Sideways a coarse dot is held to the end of its block, and taken anew after a dot that is not coarse.
        let mut held = dots[0];
        for x in 1..WIDTH {
            if x % mx == 0 || !flags[x] || !flags[x - 1] { held = dots[x] } else { dots[x] = held }
        }
    }
}

impl Default for Video { fn default() -> Self { Video::new() } }
