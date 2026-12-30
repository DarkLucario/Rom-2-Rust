//! The GBA's picture chip: draws one line at a time from the game's video memory, as the real one does.
//!
//! It can also draw a second picture, `BETWEEN`: twice as fine, with everything halfway from its place in the last picture to its place
//! in this one. Shown before the picture itself, it makes movement smooth at 120 Hz while the game keeps its speed. Things that jump stay where they are now.
#![allow(static_mut_refs, unsafe_op_in_unsafe_fn, clippy::all)]
use super::{colours, io, sprites_at, video};

/// The widest picture, in pixels of the game.
pub const MOST: usize = 480;
/// Lines of `width()` pixels, one after the other.
pub static mut FRAME: [u16; MOST * 160] = [0; MOST * 160];
/// Lines of `2 * width()` pixels, 320 of them. Only while `SMOOTH` is on.
pub static mut BETWEEN: [u16; MOST * 160 * 4] = [0; MOST * 160 * 4];
pub static mut SMOOTH: bool = false;
/// Off: the game runs without its picture, for finding crashes quickly.
pub static mut DRAW: bool = true;
/// Pixels to draw on each side of the original 240.
pub static mut SIDE: usize = 0;
/// For widescreen: what the game has beside its 240 pixels. None: the sides stay black.
#[derive(Clone, Copy)]
pub struct Beside {
    /// From a background's scroll to the game's own map: this is added to a place in the background.
    pub from_scroll: unsafe fn([i32; 2]) -> [i32; 2],
    /// Which backgrounds are that map, one bit for each. The others follow `AROUND`.
    pub which: u8,
    /// What background 1 to 3 has at a place in that map, as an entry of a GBA background map.
    pub piece: unsafe fn(usize, i32, i32) -> u16,
    /// Sprites that repeat, such as rain: first and last picture number, after how many pixels, and whether the pieces join without a gap.
    pub repeats: [Option<(i32, i32, i32, bool)>; 6],
    /// Another number whenever `piece` or `from_scroll` would answer differently than before. While it stays the same, lines that did not change are not drawn again.
    pub version: u32,
}
pub static mut BESIDE: Option<Beside> = None;
/// For widescreen on screens that are not a map: what a background shows beside its 240 pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// Nothing: the layers behind it are seen.
    Empty,
    /// What the console's map holds there. Right for scenery that repeats or is wider than the screen.
    Map,
    /// The same, but a line that is white from edge to edge goes on white: at the end of a scene that fades to white the next one may already lie in the map.
    MapOrWhite,
    /// What is left of this column moves so many pixels to the left. The rest stays where it is, with nothing in between and nothing beside it.
    /// True: a box that reaches over the column stays in one piece, and its left end moves to the edge.
    Left(u16, u16, bool),
    /// What is left of this column moves to the left edge and the rest to the right one, line by line. Between them is what the column has: a box that reaches over it
    /// gets longer, and where nothing is the layers behind are seen. True: a box over the column stays where it is, for texts.
    Apart(u16, bool),
    /// Nothing left of this column or beside the 240 pixels.
    From(u16),
    /// The picture again, mirrored at the edge. Right for scenery without a direction.
    Mirror,
    /// The outermost so many pixels again and again. Right for patterns.
    Again(u16),
    /// A frame from edge to edge, such as a text box: its left and right end, so many pixels wide, move out to the new edges, and the straight part behind them gets longer.
    /// Lines without anything at the edge stay as they are.
    Frame(u16, u16),
    /// Boxes from edge to edge, with their texts: what is left of this column moves to the new left edge and the rest to the right one.
    /// The column itself gets as wide as the room between them, so no text may ever reach it.
    Split(u16),
    /// The same with more room in some places: each column gets that many pixels more, and the one with 0 gets all that is left.
    /// A number below 0 takes that many pixels away from there on: only where there is never anything to see.
    /// Behind the first one the rest of a round corner is left out, so it may stand right after a frame's end. A narrow screen gets only the one with 0.
    Room([(u16, i16); 4]),
    /// A frame on a pattern: `Again` on lines where the outermost so many pixels repeat at both edges, else `Frame` with these ends.
    On(u16, u16, u16),
}
/// How each background goes on, and whether sprites are drawn there.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Around { pub ways: [Way; 4], pub sprites: bool, /** From this line on down it is these ways. */ pub below: Option<(u16, [Way; 4])>, /** And from this one on, further down, `ways` again. */ pub end: u16 }
/// Used where `BESIDE` is not. Neither: the sides stay black.
pub static mut AROUND: Option<Around> = None;
/// How far each of the 128 sprites is moved to the right and down, in pixels. For what belongs to an edge of the screen, such as a counter in a corner:
/// `-SIDE` keeps it at the left edge, `SIDE` at the right one.
pub static mut MOVED: [(i16, i16); 128] = [(0, 0); 128];
pub fn width() -> usize { unsafe { 240 + SIDE * 2 } }

/// Where a turned background is read: the registers as last seen, and the place that moves down with every line.
static mut TURNED: [([i32; 2], [i32; 2]); 2] = [([0; 2], [0; 2]); 2];
const NONE: u16 = 0x8000;
const SIZES: [[(i32, i32); 4]; 4] = [[(8, 8), (16, 16), (32, 32), (64, 64)], [(16, 8), (32, 8), (32, 16), (64, 32)], [(8, 16), (8, 32), (16, 32), (32, 64)], [(8, 8); 4]];
/// The most that something moves in one frame. Anything more is a jump.
const FAR: i32 = 16;

#[inline(always)] unsafe fn reg(at: usize) -> i32 { *io(at) as i32 }
#[inline(always)] unsafe fn vram(at: usize) -> u8 { *(video()).add(at) }
#[inline(always)] unsafe fn vram16(at: usize) -> u16 { (video()).add(at).cast::<u16>().read_unaligned() }
#[inline(always)] unsafe fn color(i: usize) -> u16 { *(colours()).add(i) & 0x7FFF }
unsafe fn place(bg: usize) -> [i32; 2] { [0, 4].map(|k| (io(0x28 + (bg - 2) * 16 + k) as *const i32).read_unaligned() << 4 >> 4) }

// ---- Where everything is. In a fine picture these places are in half pixels.

#[derive(Clone, Copy, PartialEq)]
struct View { mode: i32, how: [i32; 4], scroll: [[i32; 2]; 4], start: [[i32; 2]; 2], turn: [[i32; 4]; 2], across: [[i32; 2]; 2], down: [[i32; 2]; 2] }
/// A sprite: its three numbers, its place, and how it is turned.
#[derive(Clone, Copy, PartialEq)]
struct Thing { a: i32, b: i32, c: i32, left: i32, top: i32, m: [i32; 4], moved: bool }
const NO_THING: Thing = Thing { a: 0x200, b: 0, c: 0, left: 0, top: 0, m: [0; 4], moved: false };

impl View {
    unsafe fn now() -> Self {
        let edges = |at: usize| [0, 2].map(|w| { let r = reg(at + w); [r >> 8, r & 255] });
        Self { mode: reg(0) & 7, how: [8, 10, 12, 14].map(|r| reg(r)), scroll: [0x10, 0x14, 0x18, 0x1C].map(|r| [reg(r) & 511, reg(r + 2) & 511]),
            start: [TURNED[0].1, TURNED[1].1], turn: [0x20, 0x30].map(|at| [0, 2, 4, 6].map(|k| *io(at + k) as i16 as i32)), across: edges(0x40), down: edges(0x44) }
    }
    /// Halfway from `old` to here, in half pixels.
    fn halfway(&self, old: &View) -> Self {
        let mut v = *self;
        let same = self.mode == old.mode;
        for b in 0..4 { for k in 0..2 {
            // A map repeats, so a step over its edge is a small one.
            let round = 256 << (self.how[b] >> (14 + k) & 1);
            let step = (self.scroll[b][k] - old.scroll[b][k] + round / 2 & round - 1) - round / 2;
            v.scroll[b][k] = self.scroll[b][k] * 2 - if same && self.how[b] == old.how[b] && step.abs() <= FAR { step } else { 0 };
        } }
        for i in 0..2 {
            let size = if self.how[i + 2] & 0x2000 != 0 { 32768 << (self.how[i + 2] >> 14 & 3) } else { 0 };
            let step: [i32; 2] = std::array::from_fn(|k| { let d = self.start[i][k] - old.start[i][k]; if size > 0 { (d + size / 2 & size - 1) - size / 2 } else { d } });
            let near = |x: i32| (0..2).all(|k| (step[k] + x * (self.turn[i][k * 2] - old.turn[i][k * 2])).abs() <= FAR * 256);
            if same && self.how[i + 2] == old.how[i + 2] && near(0) && near(240) {
                for k in 0..2 { v.start[i][k] = self.start[i][k] - step[k] / 2; }
                for k in 0..4 { v.turn[i][k] = (self.turn[i][k] + old.turn[i][k]) >> 1; }
            }
        }
        for (now, old) in v.across.iter_mut().zip(&old.across).chain(v.down.iter_mut().zip(&old.down)) {
            let small = (0..2).all(|k| (now[k] - old[k]).abs() <= FAR);
            for k in 0..2 { now[k] = if small { now[k] + old[k] } else { now[k] * 2 }; }
        }
        v
    }
}

/// The game writes its sprites once in a frame, mostly. So a line only reads them again when they are different.
static mut SEEN: ([u64; 128], usize, [(i16, i16); 128]) = ([0; 128], usize::MAX, [(0, 0); 128]);
static mut NOW: [Thing; 128] = [NO_THING; 128];
unsafe fn things() -> &'static [Thing; 128] {
    let raw = (sprites_at() as *const [u64; 128]).read_unaligned();
    if SEEN.1 != SIDE || SEEN.0 != raw || SEEN.2 != MOVED { SEEN = (raw, SIDE, MOVED); let new = read_things(); stamp(|i| (NOW[i] != new[i]).then_some([NOW[i], new[i]])); NOW = new; }
    &*core::ptr::addr_of!(NOW)
}
/// For each line: a number that changes together with any of the sprites on it.
static mut STAMPS: [u32; 160] = [0; 160];
static mut STAMP: u32 = 0;
unsafe fn stamp(changed: impl Fn(usize) -> Option<[Thing; 2]>) {
    STAMP = STAMP.wrapping_add(1);
    for t in (0..128).filter_map(changed).flatten() {
        if t.a & 0x300 == 0x200 { continue; }
        let high = SIZES[(t.a >> 14 & 3) as usize][(t.b >> 14 & 3) as usize].1 * if t.a & 0x300 == 0x300 { 2 } else { 1 };
        for y in t.top.max(0)..(t.top + high).min(160) { STAMPS[y as usize] = STAMP; }
    }
}
unsafe fn read_things() -> [Thing; 128] {
    let oam = sprites_at() as *const u16;
    std::array::from_fn(|i| {
        let [a, b, c] = [0, 1, 2].map(|k| *oam.add(i * 4 + k) as i32);
        if a & 0x300 == 0x200 { return NO_THING; }
        let (_, h) = SIZES[(a >> 14 & 3) as usize][(b >> 14 & 3) as usize];
        let bh = if a & 0x300 == 0x300 { h * 2 } else { h };
        let m = if a & 0x100 != 0 { let g = (b >> 9 & 31) as usize * 16; [3, 7, 11, 15].map(|k| *oam.add(g + k) as i16 as i32) } else { [0; 4] };
        // The chip counts to 511 and then from 0 again, so what is far to the right is just left of the screen.
        let left = b & 511;
        let (right, down) = (MOVED[i].0 as i32, MOVED[i].1 as i32);
        Thing { a, b, c, moved: MOVED[i] != (0, 0), left: right + if left >= 240 + (SIDE as i32).max(16) { left - 512 } else { left }, top: down + if (a & 255) + bh > 256 { (a & 255) - 256 } else { a & 255 }, m }
    })
}

/// The sprites halfway, and for each line whether one of them moves there. The game sorts its sprites anew in every frame,
/// so one is found again by its size and picture, near its last place.
fn halfway(now: &[Thing; 128], old: &[Thing; 128], moves: &mut [bool; 160]) -> [Thing; 128] {
    let mut free = [true; 128];
    std::array::from_fn(|i| {
        let mut t = now[i];
        if t.a & 0x300 == 0x200 { return t; }
        let mut best = (i32::MAX, 0);
        for (k, o) in old.iter().enumerate() {
            // The same shape, size and way of drawing, and the same colours.
            if !free[k] || (o.a ^ t.a) & 0xFF00 != 0 || (o.b ^ t.b) & 0xC000 != 0 || (o.c ^ t.c) & 0xF000 != 0 { continue; }
            let far = (o.left - t.left).abs().max((o.top - t.top).abs());
            let other = (o.c ^ t.c) & 1023 != 0;
            if far > if other { FAR / 2 } else { FAR } { continue; }
            let cost = far * 4 + if other { 64 } else { 0 } + if k != i { 1 } else { 0 };
            if cost < best.0 { best = (cost, k); }
        }
        let at = (t.left, t.top);
        (t.left, t.top) = (at.0 * 2, at.1 * 2);
        if best.0 == i32::MAX { return t; }
        let o = old[best.1];
        free[best.1] = false;
        if (o.left, o.top, o.m) == (at.0, at.1, t.m) { return t; }
        (t.left, t.top) = (at.0 + o.left, at.1 + o.top);
        if (0..4).all(|k| (o.m[k] - t.m[k]).abs() <= 64) { for k in 0..4 { t.m[k] = (t.m[k] + o.m[k]) >> 1; } }
        for y in at.1.min(o.top).max(0)..(at.1.max(o.top) + 128).min(160) { moves[y as usize] = true; }
        t
    })
}

/// Games keep sprites just beside the screen until they are needed. Beside the original 240 pixels one is only drawn when it touches those,
/// or moved sideways a moment ago. For each sprite: its place, and for how many frames more it is drawn there.
static mut WAITS: ([Thing; 128], [u8; 128]) = ([NO_THING; 128], [0; 128]);
fn wide_of(t: &Thing) -> i32 { SIZES[(t.a >> 14 & 3) as usize][(t.b >> 14 & 3) as usize].0 * if t.a & 0x300 == 0x300 { 2 } else { 1 } }
/// For games of which nothing is known. Some keep a sprite at the edge of the screen, with things in its outer part that nobody may see.
/// True: what a sprite has beside the 240 pixels is only drawn when it has moved sideways, so it belongs to the world.
pub static mut UNKNOWN: bool = false;
/// Which sprites have.
static mut WENT: [bool; 128] = [false; 128];
fn who_went(now: &[Thing; 128], old: &[Thing; 128], went: &[bool; 128]) -> [bool; 128] {
    std::array::from_fn(|i| {
        let t = &now[i];
        if t.a & 0x300 == 0x200 { return false; }
        let near = |same: bool| old.iter().enumerate().filter(|(_, o)| o.a & 0x300 != 0x200 && (!same || (o.a ^ t.a) & 0xC000 == 0 && (o.b ^ t.b) & 0xC000 == 0 && (o.c ^ t.c) & 0xF000 == 0))
            .map(|(k, o)| ((o.left - t.left).abs() + (o.top - t.top).abs(), k)).min().filter(|x| x.0 <= FAR * 2).map(|x| x.1);
        // One that looks different now is still the same thing in the same place.
        match near(true) { Some(k) => went[k] || old[k].left != t.left, None => near(false).is_some_and(|k| went[k]) }
    })
}
unsafe fn who_waits(now: &[Thing; 128]) {
    let (old, frames) = WAITS;
    if frames == [0; 128] && old == *now { return; }
    let (went, before) = (who_went(now, &old, &*core::ptr::addr_of!(WENT)), WENT);
    if UNKNOWN { stamp(|i| (went[i] != before[i]).then_some([now[i]; 2])); }
    WENT = went;
    let mut new = [0; 128];
    for (i, t) in now.iter().enumerate() {
        if t.a & 0x300 == 0x200 { continue; }
        // The nearest of the same shape and colours in the last picture is the same one.
        let was = old.iter().enumerate().filter(|(_, o)| o.a & 0x300 != 0x200 && (o.a ^ t.a) & 0xC000 == 0 && (o.b ^ t.b) & 0xC000 == 0 && (o.c ^ t.c) & 0xF000 == 0)
            .map(|(k, o)| ((o.left - t.left).abs() + (o.top - t.top).abs(), k)).min();
        new[i] = match was { Some((far, k)) if far <= FAR * 2 => if old[k].left != t.left { 12 } else { frames[k].saturating_sub(1) }, _ => 0 };
    }
    stamp(|i| ((frames[i] > 0) != (new[i] > 0)).then_some([now[i]; 2]));
    WAITS = (*now, new);
}

// ---- What did not change since the last picture is not drawn again. In menus, talks and battles that is nearly everything.

/// All that a line is made of, besides the video memory and the colours.
#[derive(Clone, Copy, PartialEq)]
struct Made { view: View, registers: [u16; 8], sprites: u32 }
/// How the lines in `FRAME` were made. None: a line that has to be drawn again in any case.
static mut MADE: [Option<Made>; 160] = [None; 160];
/// The lines in `BETWEEN` that are only their line of `FRAME` with every pixel doubled.
static mut STILL: [bool; 160] = [false; 160];
/// The video memory and colours of the last picture, and what lies beside it.
static mut VIDEO: [u8; 0x1_8000] = [0; 0x1_8000];
static mut COLOURS: [u16; 512] = [0; 512];
static mut SIDES: (usize, Option<Around>, Option<(usize, u8, u32, [Option<(i32, i32, i32, bool)>; 6])>) = (usize::MAX, None, None);
/// The memory is as it was for the last picture; and it stays so while this one is drawn.
static mut SAME: bool = false;
static mut STEADY: bool = false;
unsafe fn same_video() -> bool { *(video() as *const [u8; 0x1_8000]) == VIDEO }
/// A picture begins.
unsafe fn compare() {
    let sides = (SIDE, AROUND, (&*core::ptr::addr_of!(BESIDE)).as_ref().map(|b| (b.piece as usize, b.which, b.version, b.repeats)));
    let video_same = same_video();
    if !video_same { VIDEO = *(video() as *const [u8; 0x1_8000]); }
    let colours_same = *(colours() as *const [u16; 512]) == COLOURS;
    if !colours_same { COLOURS = *(colours() as *const [u16; 512]); }
    (SAME, STEADY) = (video_same && colours_same && sides == SIDES, true);
    SIDES = sides;
}
/// The game's own code ran between two lines: has it written to the video memory?
/// The game may write to it after every line: then all of them are drawn.
pub(super) unsafe fn loose() { (SAME, STEADY) = (false, false); }
pub(super) unsafe fn interrupted() { if DRAW && STEADY && !same_video() { (SAME, STEADY) = (false, false); } }


static mut THINGS: [Thing; 128] = [NO_THING; 128];
static mut HALFWAY: [Thing; 128] = [NO_THING; 128];
static mut MOVES: [bool; 160] = [false; 160];
/// How each line of the last picture was drawn.
static mut PAST: [Option<View>; 160] = [None; 160];

// ---- The layers. FINE is 1 when places are in half pixels, otherwise 0. `out` starts `side` places left of the original screen.

unsafe fn plain<const FINE: i32>(v: &View, bg: usize, y: i32, side: i32, out: &mut [u16]) {
    let how = v.how[bg];
    let (chars, map) = ((how as usize >> 2 & 3) * 0x4000, (how as usize >> 8 & 31) * 0x800);
    let (wide, high) = (256 << (how >> 14 & 1), 256 << (how >> 15 & 1));
    let (mx, my) = if how & 0x40 != 0 { ((reg(0x4C) & 15) + 1, (reg(0x4C) >> 4 & 15) + 1) } else { (1, 1) };
    let block = |p: i32, m: i32| if m > 1 { let q = p >> FINE; q - q.rem_euclid(m) << FINE } else { p };
    let ty = (block(y, my) + v.scroll[bg][1] >> FINE) & high - 1;
    let row = map + (ty >> 8) as usize * (wide as usize >> 8) * 0x800 + ((ty & 255) >> 3) as usize * 64;
    let (mut tile, mut e, mut line) = (i32::MIN, 0usize, 0usize);  // not -1: beside the screen that is a real place
    let beside = BESIDE.filter(|b| b.which >> bg & 1 != 0);
    let to_map = beside.map_or([0; 2], |b| (b.from_scroll)(v.scroll[bg].map(|s| s >> FINE)));
    let map_y = (block(y, my) + v.scroll[bg][1] >> FINE) + to_map[1];
    if mx == 1 {
        // One piece of 8 pixels after the other. Many are empty.
        let (n, edges) = (out.len() as i32, [0, 240 << FINE]);
        let mut i = 0;
        while i < n {
            let x = i - side;
            let p = x + v.scroll[bg][0];
            let at = p >> FINE;
            let tx = at & wide - 1;
            let out_there = beside.filter(|_| x < edges[0] || x >= edges[1]);
            let mut end = i + ((at >> 3) + 1 << 3 + FINE) - p;
            if beside.is_some() { for e in edges { if x < e { end = end.min(e + side); } } }
            let end = end.min(n);
            let e = if let Some(b) = out_there { (b.piece)(bg, at + to_map[0], map_y) } else { vram16((row + (tx >> 8) as usize * 0x800 + ((tx & 255) >> 3) as usize * 2) & 0xFFFF) } as usize;
            let py = (if e & 0x800 != 0 { 7 - (ty & 7) } else { ty & 7 }) as usize;
            let turn = if e & 0x400 != 0 { 7 } else { 0 };
            let to = out.get_unchecked_mut(i as usize..end as usize);
            i = end;
            if how & 0x80 != 0 {
                let line = chars + (e & 0x3FF) * 64 + py * 8;
                if line >= 0x10000 { continue; }
                let eight = video().add(line).cast::<u64>().read_unaligned();
                if eight == 0 { continue; }
                for (k, out) in to.iter_mut().enumerate() { let c = (eight >> ((p + k as i32 >> FINE & 7) ^ turn) * 8 & 255) as usize; if c != 0 { *out = color(c); } }
            } else {
                let line = chars + (e & 0x3FF) * 32 + py * 4;
                if line >= 0x10000 { continue; }
                let eight = video().add(line).cast::<u32>().read_unaligned();
                if eight == 0 { continue; }
                let colors = (e >> 12) * 16;
                for (k, out) in to.iter_mut().enumerate() { let c = (eight >> ((p + k as i32 >> FINE & 7) ^ turn) * 4 & 15) as usize; if c != 0 { *out = color(colors + c); } }
            }
        }
        return;
    }
    for (i, out) in out.iter_mut().enumerate() {
        let x = i as i32 - side;
        let at = block(x, mx) + v.scroll[bg][0] >> FINE;
        let tx = at & wide - 1;
        let out_there = beside.filter(|_| x < 0 || x >= 240 << FINE);
        let this = if out_there.is_some() { 1 << 20 | at + to_map[0] >> 3 } else { tx >> 3 };
        if this != tile {
            tile = this;
            e = if let Some(b) = out_there { (b.piece)(bg, at + to_map[0], map_y) } else { vram16((row + (tx >> 8) as usize * 0x800 + ((tx & 255) >> 3) as usize * 2) & 0xFFFF) } as usize;
            let py = (if e & 0x800 != 0 { 7 - (ty & 7) } else { ty & 7 }) as usize;
            line = chars + if how & 0x80 != 0 { (e & 0x3FF) * 64 + py * 8 } else { (e & 0x3FF) * 32 + py * 4 };
        }
        let px = (if e & 0x400 != 0 { 7 - (tx & 7) } else { tx & 7 }) as usize;
        let c = if how & 0x80 != 0 {
            if line + px < 0x10000 { vram(line + px) as usize } else { 0 }
        } else {
            let at = line + px / 2;
            let c = if at < 0x10000 { vram(at) as usize >> (px & 1) * 4 & 15 } else { 0 };
            if c != 0 { c + (e >> 12) * 16 } else { 0 }
        };
        if c != 0 { *out = color(c); }
    }
}

unsafe fn turned<const FINE: i32>(v: &View, bg: usize, y: i32, side: i32, out: &mut [u16]) {
    let (how, mode) = (v.how[bg], v.mode);
    let [pa, pb, pc, pd] = v.turn[bg - 2];
    let [mut sx, mut sy] = v.start[bg - 2];
    let mut mx = 1;
    if how & 0x40 != 0 {
        mx = (reg(0x4C) & 15) + 1;
        let up = (y >> FINE) % ((reg(0x4C) >> 4 & 15) + 1);
        (sx, sy) = (sx - up * pb, sy - up * pd);
    } else if y & FINE != 0 { (sx, sy) = (sx + pb / 2, sy + pd / 2); }
    let (chars, map, size) = ((how as usize >> 2 & 3) * 0x4000, (how as usize >> 8 & 31) * 0x800, 128 << (how >> 14 & 3));
    let page = if reg(0) & 0x10 != 0 && mode != 3 { 0xA000 } else { 0 };
    for (i, out) in out.iter_mut().enumerate() {
        let x = i as i32 - side;
        let k = if mx > 1 { let q = x >> FINE; q - q.rem_euclid(mx) << FINE } else { x };
        let (mut u, mut v) = (sx + (k * pa >> FINE) >> 8, sy + (k * pc >> FINE) >> 8);
        if mode < 3 {
            if how & 0x2000 != 0 { (u, v) = (u & size - 1, v & size - 1); } else if u < 0 || v < 0 || u >= size || v >= size { continue; }
            let tile = vram(map + (v >> 3) as usize * (size >> 3) as usize + (u >> 3) as usize) as usize;
            let p = chars + tile * 64 + (v & 7) as usize * 8 + (u & 7) as usize;
            let c = if p < 0x10000 { vram(p) as usize } else { 0 };
            if c != 0 { *out = color(c); }
        } else {
            let (w, h) = if mode == 5 { (160, 128) } else { (240, 160) };
            if u < 0 || v < 0 || u >= w || v >= h { continue; }
            let p = (v * w + u) as usize;
            if mode == 4 { let c = vram(page + p) as usize; if c != 0 { *out = color(c); } } else { *out = vram16(page + p * 2) & 0x7FFF; }
        }
    }
}

/// What the sprites have on one line: colours, levels, and which of them are mixed with what is behind. Lists of their own, so that the processor can do many pixels at once.
struct Dots<'a> { color: &'a mut [u16], level: &'a mut [u16], mixed: &'a mut [u16] }

/// Where a sprite is drawn, from its own place. Weather is made for 240 pixels, so beside them it is drawn again.
unsafe fn copies<const FINE: i32>(t: &Thing) -> [Option<i32>; 3] {
    let mut all = [Some(0), None, None];
    let Some(beside) = (&*core::ptr::addr_of!(BESIDE)).as_ref().filter(|_| t.a & 0x300 == 0) else { return all };
    let tile = t.c & 1023;
    if let Some((_, _, every, joined)) = beside.repeats.iter().flatten().find(|w| tile >= w.0 && tile <= w.1) {
        let w = SIZES[(t.a >> 14 & 3) as usize][(t.b >> 14 & 3) as usize].0;
        if *joined && w != 64 { return all; }
        let (left, wide) = (t.left >> FINE, w);
        if *joined || left - every + wide <= 0 { all[1] = Some(-every << FINE); }
        if *joined || left + every >= 240 { all[2] = Some(*every << FINE); }
    }
    all
}

unsafe fn sprites<const FINE: i32>(things: &[Thing; 128], mode: i32, y: i32, side: i32, dots: &mut Dots, window: &mut [u16]) {
    let row = reg(0) & 0x40 != 0;
    let mut time = if reg(0) & 0x20 != 0 { 954 } else { 1210 };
    let (from, end) = if BESIDE.is_none() && AROUND.is_some_and(|a| !a.sprites) { (0, 240 << FINE) } else { (-side, dots.color.len() as i32 - side) };
    // Most sprites are not on this line at all.
    let beside_too = BESIDE.is_some() || side == 0;
    let here = |i: usize, t: &Thing| (beside_too || t.moved || WAITS.1[i] > 0 || t.left < 240 << FINE && t.left + (wide_of(t) << FINE) > 0) && t.a & 0x300 != 0x200 && y >= t.top && y < t.top + (SIZES[(t.a >> 14 & 3) as usize][(t.b >> 14 & 3) as usize].1 * if t.a & 0x300 == 0x300 { 2 } else { 1 } << FINE);
    for ((i, &Thing { a, b, c, left, top, m, .. }), again) in things.iter().enumerate().filter(|(i, t)| here(*i, t)).flat_map(|(i, t)| copies::<FINE>(t).into_iter().flatten().map(move |k| ((i, t), k))) {
        let left = left + again;
        let (from, end) = if side > 0 && UNKNOWN && !WENT[i] { (from.max(0), end.min(240 << FINE)) } else { (from, end) };
        let (turn, double) = (a & 0x100 != 0, a & 0x200 != 0);
        if !turn && double { continue; }
        let (w, h) = SIZES[(a >> 14 & 3) as usize][(b >> 14 & 3) as usize];
        let (bw, bh) = if turn && double { (w * 2, h * 2) } else { (w, h) };
        if y < top || y >= top + (bh << FINE) { continue; }
        if left >= end || left + (bw << FINE) <= from { continue; }
        if again == 0 && left < 240 << FINE && left + (bw << FINE) > 0 {
            if time <= 0 { break; }  // the chip has no time left for this line; the sprite that crosses the limit is still drawn, as mGBA does
            time -= if turn { 10 + bw * 2 } else { bw };
        }
        let kind = a >> 10 & 3;
        let (big, tile, level) = (a & 0x2000 != 0, (c & 1023) as usize, (c >> 10 & 3) as u16);
        if mode >= 3 && tile < 512 { continue; }
        let (mx, my) = if a & 0x1000 != 0 { ((reg(0x4C) >> 8 & 15) + 1, (reg(0x4C) >> 12 & 15) + 1) } else { (1, 1) };
        let inside = |p: i32, from: i32, m: i32| if m > 1 { let q = p >> FINE; ((q - q.rem_euclid(m) << FINE) - from).max(0) >> FINE } else { p - from >> FINE };
        let dy = inside(y, top, my);
        let colors = 256 + if big { 0 } else { (c as usize >> 12) * 16 };
        let mixes = (kind == 1) as u16;
        if !turn && mx == 1 {
            let v = (if b & 0x2000 != 0 { h - 1 - dy } else { dy }) as usize;
            let mut dots_of = [0u8; 64];
            for part in 0..w as usize / 8 {
                if big {
                    let t = if row { tile + (v / 8) * (w as usize / 8) * 2 } else { (tile & !1) + v / 8 * 32 } + part * 2;
                    for u in 0..8 { dots_of[part * 8 + u] = vram(0x10000 + ((t & 1023) * 32 + v % 8 * 8 + u & 0x7FFF)); }
                } else {
                    let t = if row { tile + (v / 8) * (w as usize / 8) } else { tile + v / 8 * 32 } + part;
                    let eight = video().add(0x10000 + (t & 1023) * 32 + v % 8 * 4).cast::<u32>().read_unaligned();
                    for u in 0..8 { dots_of[part * 8 + u] = (eight >> u * 4 & 15) as u8; }
                }
            }
            let turn = if b & 0x1000 != 0 { w as usize - 1 } else { 0 };
            for x in left.max(from)..(left + (w << FINE)).min(end) {
                let k = dots_of[((x - left >> FINE) as usize ^ turn) & 63] as usize;
                let at = (x + side) as usize;
                if kind == 2 { window[at] |= (k != 0) as u16; continue; }
                if level >= dots.level[at] { continue; }
                if k != 0 { (dots.color[at], dots.level[at], dots.mixed[at]) = (color(colors + k), level, mixes); }
                else if dots.color[at] != NONE { (dots.level[at], dots.mixed[at]) = (level, mixes); }  // the chip does this too: an empty place moves what is behind it
            }
            continue;
        }
        // With mosaic the last block is drawn whole, also where it sticks out over the edge of the sprite.
        let right = if mx > 1 { let r = (left >> FINE) + bw; r + (-r).rem_euclid(mx) << FINE } else { left + (bw << FINE) };
        for x in left.max(from)..right.min(end) {
            let dx = inside(x, left, mx);
            let (u, v) = if turn {
                let (p, q) = (dx - bw / 2, dy - bh / 2);
                ((m[0] * p + m[1] * q + (w << 7)) >> 8, (m[2] * p + m[3] * q + (h << 7)) >> 8)
            } else { (if b & 0x1000 != 0 { w - 1 - dx } else { dx }, if b & 0x2000 != 0 { h - 1 - dy } else { dy }) };
            if u < 0 || v < 0 || u >= w || v >= h { continue; }
            let (u, v) = (u as usize, v as usize);
            let k = if big {
                let t = if row { tile + (v / 8) * (w as usize / 8) * 2 } else { (tile & !1) + v / 8 * 32 } + u / 8 * 2;
                vram(0x10000 + ((t & 1023) * 32 + v % 8 * 8 + u % 8 & 0x7FFF)) as usize
            } else {
                let t = if row { tile + (v / 8) * (w as usize / 8) } else { tile + v / 8 * 32 } + u / 8;
                vram(0x10000 + ((t & 1023) * 32 + v % 8 * 4 + u % 8 / 2)) as usize >> (u & 1) * 4 & 15
            };
            let at = (x + side) as usize;
            if kind == 2 { window[at] |= (k != 0) as u16; continue; }
            if level >= dots.level[at] { continue; }
            if k != 0 { (dots.color[at], dots.level[at], dots.mixed[at]) = (color(colors + k), level, mixes); }
            else if dots.color[at] != NONE { (dots.level[at], dots.mixed[at]) = (level, mixes); }
        }
    }
}

/// mGBA rounds green and blue the other way than red when it makes a picture darker. Only for comparing with its pictures.
pub static mut LIKE_MGBA: bool = false;

fn each(a: u16, b: u16, f: impl Fn(i32, i32) -> i32) -> u16 { [0, 5, 10].iter().fold(0, |o, s| o | (f((a >> s & 31) as i32, (b >> s & 31) as i32).min(31) as u16) << s) }

/// Where a frame's end really stops on this line. A round corner goes a little further: other colours at first, and then one for longer than a stroke of a letter.
/// Where a letter stands there, the colour around it has already begun.
fn corner(at: impl Fn(usize) -> u16, end: usize, fine: usize) -> usize {
    let last = (1..=6 << fine).rev().find(|i| at(end + i) != at(end + i - 1));
    last.filter(|c| at(end + c) != at(end) && (1..10 << fine).all(|i| at(end + c + i) == at(end + c))).map_or(end, |c| end + c)
}

fn go_on(way: Way, layer: &mut [u16], side: usize, fine: usize) {
    let to = layer.len() - side;
    match way {
        Way::Map => {}
        Way::MapOrWhite => if layer[side..to].iter().all(|p| *p == 0x7FFF) { layer.fill(0x7FFF); },
        Way::Left(column, by, whole) => {
            let (end, by) = (side + ((column as usize) << fine), ((by as usize) << fine).min(side));
            if whole && layer[end - 1] != NONE && layer[end] != NONE { return go_on(Way::Frame(1, 1), layer, side, fine); }
            layer.copy_within(side..end, side - by);
            layer[..side - by].fill(NONE);
            layer[end - by..end].fill(NONE);
            layer[to..].fill(NONE);
        }
        Way::Apart(column, whole) => {
            let at = side + ((column as usize) << fine);
            if whole && layer[at - 1] != NONE && layer[at] != NONE { return go_on(Way::Empty, layer, side, fine); }
            let more = if whole { NONE } else { layer[at] };
            layer.copy_within(side..at, 0);
            layer.copy_within(at..to, at + side);
            layer[at - side..at + side].fill(more);
        }
        Way::From(column) => { layer[..side + ((column as usize) << fine)].fill(NONE); layer[to..].fill(NONE); }
        Way::Empty => { layer[..side].fill(NONE); layer[to..].fill(NONE); }
        Way::Mirror => for i in 0..side { layer[side - 1 - i] = layer[side + i]; layer[to + i] = layer[to - 1 - i]; },
        Way::Frame(left, right) => {
            let n = layer.len();
            if layer[side] == NONE { layer[..side].fill(NONE); } else {
                let end = (left as usize) << fine;
                let more = layer[side + end];
                layer.copy_within(side..side + end, 0);
                layer[end..side + end].fill(more);
            }
            if layer[to - 1] == NONE { layer[to..].fill(NONE); } else {
                let end = (right as usize) << fine;
                let more = layer[to - 1 - end];
                layer.copy_within(to - end..to, n - end);
                layer[to - end..n - end].fill(more);
            }
        }
        Way::Split(at) => {
            let at = side + ((at as usize) << fine);
            if layer[side] == NONE || layer[to - 1] == NONE { return go_on(Way::Empty, layer, side, fine); }
            let more = layer[at];
            layer.copy_within(side..at, 0);
            layer.copy_within(at..to, at + side);
            layer[at - side..at + side].fill(more);
        }
        Way::Room(places) => {
            if layer[side] == NONE || layer[to - 1] == NONE { return go_on(Way::Empty, layer, side, fine); }
            let old = &mut [0; MOST * 2][..to - side];
            old.copy_from_slice(&layer[side..to]);
            let wanted: i32 = places.iter().map(|p| (p.1 as i32) << fine).sum();
            let few = wanted > side as i32 * 2;
            let (mut from, mut at) = (0, 0);
            for (i, (column, more)) in places.into_iter().enumerate() {
                let mut end = (column as usize) << fine;
                if i == 0 { end = corner(|k| old[k], end, fine); }
                let more = if more == 0 { side as i32 * 2 - if few { 0 } else { wanted } } else if few { 0 } else { (more as i32) << fine };
                let (more, less) = (more.max(0) as usize, (-more).max(0) as usize);
                layer[at..at + end - from].copy_from_slice(&old[from..end]);
                at += end - from;
                layer[at..at + more].fill(old[end]);
                (from, at) = (end + less, at + more);
            }
            layer[at..].copy_from_slice(&old[from..]);
        }
        Way::On(every, left, right) => {
            let n = (every as usize) << fine;
            let pattern = layer[side..side + n] == layer[side + n..side + n * 2] && layer[to - n..to] == layer[to - n * 2..to - n];
            go_on(if pattern { Way::Again(every) } else { Way::Frame(left, right) }, layer, side, fine);
        }
        Way::Again(n) => { let n = (n as usize).max(1) << fine; for i in 0..side { layer[side - 1 - i] = layer[side - 1 - i + n]; layer[to + i] = layer[to + i - n]; } }
    }
}

/// Room for one line: four backgrounds; then the sprites' colours, levels and mixing, and their window; then what is allowed, the front colour and layer, and those behind it.
static mut ROOM: [[u16; MOST * 2]; 14] = [[0; MOST * 2]; 14];

// These are so simple that the compiler does many pixels at once. That needs lists of one length, and choices without `if` around a write.
/// All ones where a layer is seen: something is there, on this level, and the windows allow it.
fn cover<const WINDOWS: bool>(layer: &[u16], level: Option<(&[u16], u16)>, allowed: &[u16], bit: u16, yes: &mut [u16]) {
    let n = yes.len();
    let (layer, allowed) = (&layer[..n], &allowed[..n]);
    if let Some((levels, this)) = level {
        let levels = &levels[..n];
        for i in 0..n { yes[i] = (((layer[i] != NONE) & (levels[i] == this) & (!WINDOWS | (allowed[i] & bit != 0))) as u16).wrapping_neg(); }
    } else { for i in 0..n { yes[i] = (((layer[i] != NONE) & (!WINDOWS | (allowed[i] & bit != 0))) as u16).wrapping_neg(); } }
}
fn one_over(yes: &[u16], layer: &[u16], out: &mut [u16]) {
    let n = out.len();
    let (yes, layer) = (&yes[..n], &layer[..n]);
    for i in 0..n { out[i] = layer[i] & yes[i] | out[i] & !yes[i]; }
}
/// The same, and what was in front goes behind.
fn four(yes: &[u16], layer: &[u16], name: u16, front: &mut [u16], front_is: &mut [u16], behind: &mut [u16], behind_is: &mut [u16]) {
    one_over(yes, front, behind);
    one_over(yes, front_is, behind_is);
    one_over(yes, layer, front);
    let n = front_is.len();
    let yes = &yes[..n];
    for i in 0..n { front_is[i] = name & yes[i] | front_is[i] & !yes[i]; }
}

/// One finished line. `y` is in half pixels when FINE is 1.
unsafe fn draw<const FINE: i32>(v: &View, things: &[Thing; 128], y: i32, out: &mut [u16]) {
    let (screen, mode, wide, side) = (reg(0), v.mode, out.len(), (SIDE as i32) << FINE);
    let [l0, l1, l2, l3, dot_color, dot_level, dot_mixed, hole, allowed, front, front_is, behind, behind_is, yes] = (&mut *core::ptr::addr_of_mut!(ROOM)).each_mut().map(|r| &mut r[..wide]);
    let layers = [l0, l1, l2, l3];
    let shown = shown(screen);
    for b in 0..4 {
        if !shown[b] { continue; }
        let layer = &mut *layers[b];
        layer.fill(NONE);
        if mode == 0 || mode == 1 && b < 2 {
            if FINE == 1 && v.how[b] & 0x40 == 0 {
                // Half a pixel to the side only says where the pairs begin. So it is enough to look every pixel up once.
                let odd = (v.scroll[b][0] & 1) as usize;
                let mut whole = *v;
                whole.scroll[b] = v.scroll[b].map(|s| s >> 1);
                let mut one = [NONE; MOST + 1];
                let one = &mut one[..wide / 2 + odd];
                plain::<0>(&whole, b, (y + v.scroll[b][1] >> 1) - whole.scroll[b][1], side >> 1, one);
                if odd == 0 { for (two, p) in layer.chunks_exact_mut(2).zip(one.iter()) { two.fill(*p); } }
                else { layer[0] = one[0]; for (two, p) in layer[1..].chunks_mut(2).zip(one[1..].iter()) { two.fill(*p); } }
            } else { plain::<FINE>(v, b, y, side, layer) }
        } else { turned::<FINE>(v, b, y, side, layer) }
        // Texts are made for 240 pixels. What fills those from edge to edge goes on beside them.
        if b == 0 && BESIDE.is_some() && AROUND.is_none() && side > 0 {
            let (from, to) = (side as usize, wide - side as usize);
            if layer[from] == NONE || layer[to - 1] == NONE {
                // One side only: a black curtain on its way. On the left it must be wider than a sign with the name of a place.
                let black = |pixels: &[u16]| if pixels.iter().all(|p| *p == 0) { 0 } else { NONE };
                let (left, right) = (black(&layer[from..from + (104 << FINE)]), black(&layer[to - (16 << FINE)..to]));
                layer[..from].fill(left);
                layer[to..].fill(right);
            } else { go_on(Way::Mirror, layer, from, FINE as usize); }
        }
        if let (true, false, Some(around)) = (side > 0, BESIDE.is_some_and(|m| m.which >> b & 1 != 0), AROUND) { go_on(around.below.filter(|l| (l.0 as i32..around.end as i32).contains(&(y >> FINE))).map_or(around.ways, |l| l.1)[b], layer, side as usize, FINE as usize); }
    }
    let has_sprites = screen & 0x1000 != 0;
    if has_sprites || screen & 0x8000 != 0 { hole.fill(0); }
    if has_sprites {
        dot_color.fill(NONE); dot_level.fill(4); dot_mixed.fill(0);
        sprites::<FINE>(things, mode, y, side, &mut Dots { color: &mut *dot_color, level: &mut *dot_level, mixed: &mut *dot_mixed }, hole);
    }

    let windows = screen & 0xE000 != 0;
    if windows {
        let within = |v: i32, [from, to]: [i32; 2]| if from <= to { v >= from && v < to } else { v >= from || v < to };
        let (inner, outer) = ([reg(0x48), reg(0x48) >> 8].map(|x| x as u16), [reg(0x4A), reg(0x4A) >> 8].map(|x| x as u16));
        if screen & 0x8000 != 0 { for (to, hole) in allowed.iter_mut().zip(hole.iter()) { *to = if *hole != 0 { outer[1] } else { outer[0] }; } } else { allowed.fill(outer[0]); }
        // The first window goes before the second.
        for w in [1, 0] {
            if screen >> (13 + w) & 1 == 0 || !within(y, v.down[w]) { continue; }
            // Beside the original screen a window goes on as at its edge.
            let last = (240 << FINE) - 1;
            for x in 0..=last { if within(x, v.across[w]) { allowed[(x + side) as usize] = inner[w]; } }
            if within(0, v.across[w]) { allowed[..side as usize].fill(inner[w]); }
            if within(last, v.across[w]) { allowed[wide - side as usize..].fill(inner[w]); }
        }
    }
    let (blend, back) = (reg(0x50), color(0));
    let (eva, evb, evy) = ((reg(0x52) & 31).min(16), (reg(0x52) >> 8 & 31).min(16), (reg(0x54) & 31).min(16));
    let way = blend >> 6 & 3;
    let any_mixed = has_sprites && dot_mixed.iter().fold(0, |a, b| a | b) != 0;
    // Without effects only the colour in front counts.
    let effects = any_mixed || way == 1 && blend & 63 != 0 || way > 1 && evy > 0 && blend & 63 != 0;
    if effects { front.fill(back); front_is.fill(5); behind.fill(back); behind_is.fill(5); } else { out.fill(back); }

    // From the back to the front: what is there covers what was there.
    let mut levels = 0u32;  // which ones the sprites use
    if has_sprites { for (color, level) in dot_color.iter().zip(dot_level.iter()) { levels |= if *color != NONE { 1 << *level } else { 0 }; } }
    for level in (0..4).rev() {
        for b in (0..4).rev() {
            if !shown[b] || reg(8 + b * 2) & 3 != level { continue; }
            // What may be seen, as one mask for each pixel; then the pixels themselves.
            let layer = &*layers[b];
            if windows { cover::<true>(layer, None, allowed, 1 << b, yes); } else { cover::<false>(layer, None, allowed, 0, yes); }
            if effects { four(yes, layer, b as u16, front, front_is, behind, behind_is); } else { one_over(yes, layer, out); }
        }
        if levels >> level & 1 == 0 { continue; }
        let at = Some((&*dot_level, level as u16));
        if windows { cover::<true>(dot_color, at, allowed, 16, yes); } else { cover::<false>(dot_color, at, allowed, 0, yes); }
        if effects { four(yes, dot_color, 4, front, front_is, behind, behind_is); } else { one_over(yes, dot_color, out); }
    }
    if !effects { return; }
    let one: [u16; 32] = std::array::from_fn(|a| { let a = a as i32; (if way == 2 { a + ((31 - a) * evy >> 4) } else { a - (a * evy >> 4) }).min(31) as u16 });
    for i in 0..wide {
        let (a, top) = (front[i], front_is[i]);
        let mixes = blend >> (8 + behind_is[i]) & 1 != 0 && top != 5;
        out[i] = if top == 4 && any_mixed && dot_mixed[i] != 0 && mixes || way == 1 && blend >> top & 1 != 0 && mixes && (!windows || allowed[i] & 32 != 0) { each(a, behind[i], |a, b| (a * eva + b * evb) >> 4) }
            else if way < 2 || blend >> top & 1 == 0 || windows && allowed[i] & 32 == 0 { a }
            else if way == 3 && LIKE_MGBA { let less = |m: i32| { let c = a as i32 & m; (c - c * evy / 16) & m }; (less(0x1F) | less(0x3E0) | less(0x7C00)) as u16 }
            else { one[(a & 31) as usize] | one[(a >> 5 & 31) as usize] << 5 | one[(a >> 10 & 31) as usize] << 10 };
    }
}

/// Are both fine lines of line `y` the same? They are, when nothing there is half a pixel up or down.
unsafe fn twice(v: &View, things: &[Thing; 128], y: i32) -> bool {
    let (screen, shown) = (reg(0), shown(reg(0)));
    (0..4).all(|b| !shown[b] || (v.mode == 0 || v.mode == 1 && b < 2) && v.scroll[b][1] & 1 == 0)
        && (0..2).all(|w| screen >> (13 + w) & 1 == 0 || (v.down[w][0] | v.down[w][1]) & 1 == 0)
        && (screen & 0x1000 == 0 || things.iter().all(|t| t.top & 1 == 0 || t.a & 0x300 == 0x200 || y * 2 + 1 < t.top || y * 2 >= t.top + 256))
}

fn shown(screen: i32) -> [bool; 4] { std::array::from_fn(|b| screen >> (8 + b) & 1 != 0 && match screen & 7 { 0 => true, 1 => b < 3, 2 => b >= 2, _ => b == 2 }) }

/// The picture is done: turned backgrounds start at the top again.
pub unsafe fn next() { for i in 0..2 { let p = place(i + 2); TURNED[i] = (p, p); } }

pub unsafe fn line(y: usize) {
    if !DRAW { return; }
    let wide = width();
    let out = &mut FRAME[y * wide..][..wide];
    for i in 0..2 { let p = place(i + 2); for k in 0..2 { if TURNED[i].0[k] != p[k] { (TURNED[i].0[k], TURNED[i].1[k]) = (p[k], p[k]); } } }
    let now = things();
    if SIDE > 0 && y == 0 { who_waits(now); }
    if SMOOTH && y == 0 { MOVES = [false; 160]; HALFWAY = halfway(now, &THINGS, &mut MOVES); THINGS = *now; }
    let fine = &mut BETWEEN[y * wide * 4..][..wide * 4];
    if y == 0 { compare(); }
    if reg(0) & 0x80 != 0 { (MADE[y], STILL[y]) = (None, false); out.fill(0x7FFF); if SMOOTH { fine.fill(0x7FFF); } PAST[y] = None; return; }
    let v = View::now();
    let steady = STEADY && *(colours() as *const [u16; 512]) == COLOURS;
    let made = Some(Made { view: v, registers: [0, 0x48, 0x4A, 0x4C, 0x50, 0x52, 0x54, 0x4E].map(|r| *io(r)), sprites: STAMPS[y] });
    let kept = SAME && steady && MADE[y] == made;
    MADE[y] = if steady { made } else { None };
    if !kept { draw::<0>(&v, now, y as i32, out); }
    if SMOOTH {
        let mid = v.halfway(&PAST[y].unwrap_or(v));
        let (up, down) = fine.split_at_mut(wide * 2);
        let still = mid == v.halfway(&v) && !MOVES[y];
        if still && kept && STILL[y] {} else if still {
            for (to, from) in up.chunks_exact_mut(2).zip(out.iter()) { to.fill(*from); }
            down.copy_from_slice(up);
        } else {
            draw::<1>(&mid, &HALFWAY, y as i32 * 2, up);
            if twice(&mid, &HALFWAY, y as i32) { down.copy_from_slice(up); } else { draw::<1>(&mid, &HALFWAY, y as i32 * 2 + 1, down); }
        }
        (PAST[y], STILL[y]) = (Some(v), still);
    } else { (PAST[y], STILL[y]) = (None, false); }
    if SIDE > 0 && BESIDE.is_none() && AROUND.is_none() {
        for row in std::iter::once(out).chain(if SMOOTH { [Some(()); 2] } else { [None; 2] }.into_iter().flatten().zip(fine.chunks_exact_mut(wide * 2)).map(|x| x.1)) {
            let (n, s) = (row.len(), SIDE * (row.len() / wide));
            row[..s].fill(0); row[n - s..].fill(0);
        }
    }
    if v.mode != 0 { for i in 0..2 { if reg(0) >> (10 + i) & 1 != 0 { for k in 0..2 { TURNED[i].1[k] += v.turn[i][k * 2 + 1]; } } } }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    /// The memory of the picture is one for all consoles, so only one test at a time has it.
    pub(crate) static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn thing(left: i32, top: i32, tile: i32) -> Thing { Thing { a: 0, b: 0x4000, c: tile, left, top, m: [0; 4], moved: false } }
    fn view() -> View { View { mode: 0, how: [0; 4], scroll: [[0; 2]; 4], start: [[0; 2]; 2], turn: [[256, 0, 0, 256]; 2], across: [[0; 2]; 2], down: [[0; 2]; 2] } }

    /// The first piece of a line was left out when it lies just before the corner of the map, number -1. Seen as a flickering left edge while walking left.
    #[test] fn the_first_piece_beside_the_screen_is_drawn() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        unsafe fn none(_: [i32; 2]) -> [i32; 2] { [0; 2] }
        unsafe fn one(_: usize, _: i32, _: i32) -> u16 { 1 }
        unsafe {
            super::super::MEMORY = [0x400, 0x400, 0x18000, 0x400].map(|n| Box::leak(vec![0u64; n / 8].into_boxed_slice()).as_ptr() as usize);
            for i in 0..32 { *video().add(32 + i) = 0x11; }
            *colours().add(1) = 0x1234;
            BESIDE = Some(Beside { from_scroll: none, which: 14, piece: one, repeats: [None; 6], version: 0 });
            for side in [5, 8, 22] {
                let mut out = vec![NONE; 240 + side * 2];
                plain::<0>(&view(), 1, 0, side as i32, &mut out);
                assert!(out[..side].iter().all(|c| *c == 0x1234), "{side}: {:x?}", &out[..side]);
            }
            BESIDE = None;
        }
    }
    #[test] fn two_boxes_move_apart_with_their_texts() {
        let mut line = vec![9, 9, 1, 5, 0, 0, 6, 7, 1, 9, 9];
        go_on(Way::Split(2), &mut line, 2, 0);
        assert_eq!(line, [1, 5, 0, 0, 0, 0, 0, 0, 6, 7, 1]);
        let mut floating = vec![9, NONE, 1, 2, 3, 9];
        go_on(Way::Split(2), &mut floating, 1, 0);
        assert_eq!(floating, [NONE, NONE, 1, 2, 3, NONE]);
    }
    #[test] fn the_left_part_moves_to_the_edge() {
        let line = [9, 9, 9, 1, 2, 5, 6, 7, 9, 9, 9];
        let run = |way, mut l: Vec<u16>| { go_on(way, &mut l, 3, 0); l };
        const N: u16 = NONE;
        assert_eq!(run(Way::Left(2, 3, false), line.to_vec()), [1, 2, N, N, N, 5, 6, 7, N, N, N]);
        assert_eq!(run(Way::Left(2, 1, false), line.to_vec()), [N, N, 1, 2, N, 5, 6, 7, N, N, N]);
        assert_eq!(run(Way::Left(2, 3, true), vec![9, 9, 9, 1, 2, 2, 2, N, 9, 9, 9]), [1, 2, 2, 2, 2, 2, 2, N, N, N, N]);
        assert_eq!(run(Way::Apart(2, false), line.to_vec()), [1, 2, 5, 5, 5, 5, 5, 5, 5, 6, 7]);
        assert_eq!(run(Way::Apart(2, true), vec![9, 9, 9, N, 1, N, 6, N, 9, 9, 9]), [N, 1, N, N, N, N, N, N, N, 6, N]);
        assert_eq!(run(Way::Apart(2, true), line.to_vec()), [N, N, N, 1, 2, 5, 6, 7, N, N, N]);
        assert_eq!(run(Way::From(2), line.to_vec()), [N, N, N, N, N, 5, 6, 7, N, N, N]);
        assert_eq!(run(Way::MapOrWhite, line.to_vec()), line);
        assert_eq!(run(Way::MapOrWhite, vec![0, 0, 0, 0x7FFF, 0x7FFF, 0, 0, 0]), [0x7FFF; 8]);
    }
    #[test] fn room_in_several_places() {
        let mut line = vec![9; 3]; line.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 6, 4, 4, 7, 1]); line.extend([9; 3]);
        go_on(Way::Room([(1, 1), (18, 0), (20, 3), (21, -1)]), &mut line, 3, 0);
        assert_eq!(line, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 6, 4, 4, 4, 4, 7, 1]);
        let mut narrow = vec![9, 1, 5, 0, 6, 4, 4, 7, 1, 9];
        narrow.splice(2..2, [0; 12]);
        go_on(Way::Room([(1, 1), (14, 0), (16, 3), (17, -1)]), &mut narrow, 1, 0);
        assert_eq!(narrow, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 6, 4, 4, 7, 1]);
    }
    #[test] fn a_round_corner_stays_in_one_piece() {
        // From its first colour to the one that goes on. A letter in that place is not a corner.
        let line = |start: &[u16]| { let mut all = start.to_vec(); all.resize(30, 3); all };
        for (start, end) in [(&[1, 2, 2][..], 3), (&[1, 2, 4, 5], 4), (&[1, 3, 3, 8, 8, 3], 1), (&[1, 3], 1)] { let all = line(start); assert_eq!(corner(|i| all[i], 1, 0), end, "{start:?}"); }
    }
    #[test] fn a_frame_gets_longer_and_keeps_its_ends() {
        let mut line = vec![9; 5]; line.extend([1, 2, 3, 3, 7, 3, 3, 4, 5]); line.extend([9; 5]);
        go_on(Way::Frame(2, 2), &mut line, 5, 0);
        assert_eq!(line, [1, 2, 3, 3, 3, 3, 3, 3, 3, 7, 3, 3, 3, 3, 3, 3, 3, 4, 5]);
        let mut empty = vec![9, NONE, 1, 1, NONE, 9];
        go_on(Way::Frame(1, 1), &mut empty, 1, 0);
        assert_eq!(empty, [NONE, NONE, 1, 1, NONE, NONE]);
    }
    /// The map in the corner of Metroid Zero Mission has a white line in its outer part. It was seen beside the old edge.
    #[test] fn a_sprite_that_never_moves_sideways_ends_at_the_old_edge() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut old = [NO_THING; 128];
        (old[0], old[1]) = (thing(214, 0, 1), thing(230, 60, 2));
        let first = who_went(&old, &[NO_THING; 128], &[false; 128]);
        assert_eq!(first[..2], [false, false]);
        // The world moves, the map does not, and the game sorts them anew.
        let mut now = [NO_THING; 128];
        (now[0], now[1]) = (thing(228, 60, 2), thing(214, 0, 1));
        let went = who_went(&now, &old, &first);
        assert_eq!(went[..2], [true, false]);
        // It stays so when the world stands still, and when the sprite changes its shape.
        let mut still = now;
        still[0].b = 0x8000;
        assert_eq!(who_went(&still, &now, &went)[..2], [true, false]);
    }
    /// With mosaic, the last block of a sprite is drawn whole: it sticks out over the edge. Seen in the explosions of Metroid Fusion.
    #[test] fn the_last_block_of_a_mosaic_sprite_is_whole() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            super::super::MEMORY = [0x400, 0x400, 0x18000, 0x400].map(|n| Box::leak(vec![0u64; n / 8].into_boxed_slice()).as_ptr() as usize);
            for i in 0..64 { *video().add(0x10000 + 32 + i) = 0x11; }
            *colours().add(257) = 0x1234;
            io(0x4C).write(0x0400); // blocks of 5 dots
            let drawn = |flags: i32, end: usize| {
                let mut all = [NO_THING; 128];
                all[0] = Thing { a: flags, ..thing(81, 0, 1) }; // 16 dots wide in this shape: 81 to 96
                let (mut color, mut level, mut mixed, mut window) = (vec![NONE; end], vec![9; end], vec![0; end], vec![0; end]);
                sprites::<0>(&all, 0, 0, 0, &mut Dots { color: &mut color, level: &mut level, mixed: &mut mixed }, &mut window);
                let seen: Vec<_> = (0..end).filter(|x| color[*x] == 0x1234).collect();
                (seen[0], *seen.last().unwrap())
            };
            assert_eq!(drawn(0, 240), (81, 96));
            assert_eq!(drawn(0x1000, 240), (81, 99));
            assert_eq!(drawn(0x1000, 98), (81, 97), "not over the edge of the screen");
        }
    }
    #[test] fn sprites_are_found_again_after_sorting() {
        let (mut old, mut now) = ([NO_THING; 128], [NO_THING; 128]);
        (old[0], old[1], old[2]) = (thing(10, 20, 1), thing(50, 20, 1), thing(100, 100, 2));
        (now[0], now[1], now[2]) = (thing(101, 100, 2), thing(11, 21, 1), thing(200, 20, 1)); // the last one jumped
        let mut moves = [false; 160];
        let h = halfway(&now, &old, &mut moves);
        assert_eq!([0, 1, 2].map(|i| (h[i].left, h[i].top)), [(201, 200), (21, 41), (400, 40)]);
        assert!(moves[20] && moves[100] && !moves[19]);
    }
    #[test] fn a_background_over_its_edge_moves_one_step() {
        let (mut old, mut now) = (view(), view());
        (old.scroll[0], now.scroll[0]) = ([255, 7], [0, 6]);
        (old.scroll[1], now.scroll[1]) = ([10, 0], [100, 0]);
        let h = now.halfway(&old);
        assert_eq!(((h.scroll[0][0] & 511), h.scroll[0][1]), (511, 13)); // 255.5 and 6.5
        assert_eq!(h.scroll[1], [200, 0], "a jump is not smoothed");
        assert!(now.halfway(&now).scroll[1] == [200, 0]);
    }
}
