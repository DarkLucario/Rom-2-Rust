#![allow(non_snake_case, unused)]
use crate::{c_calls::*, c_globals::*, c_types::*};
fn clamp(v: i32, a: i32, b: i32) -> i32 { if v < a { a } else if v > b { b } else { v } }
pub unsafe fn Hurt(id: i32, by: i32) -> i32 {
    let a = gActors.get().cast::<Actor>().offset(id as isize);
    if (*a).flags() & 1 != 0 { return 0; }
    (*a).hp = clamp((*a).hp as i32 - by, 0, 200) as u8;
    if (*a).hp == 0 { (*a).mood = WILD; Play(12, a); *gCount.get() = (*gCount.get()).wrapping_add(1); }
    (*a).hp as i32
}
pub unsafe fn Buy(item: i32) -> i32 {
    if item > 99 { return -1; }
    let price = *gPrices.get().cast::<u16>().offset(item as isize) as u32;
    if *gMoney.get() < price { return -1; }
    *gMoney.get() -= price;
    (Roll(6) as u32).wrapping_add(*gMoney.get()) as i32
}
pub unsafe fn Mid(a: Pos, b: Pos) -> Pos { Pos { x: a.x.wrapping_add(b.x) / 2, y: a.y.wrapping_add(b.y) / 2 } }
pub unsafe fn Next() -> u32 { let s = sSeed.get(); *s = (*s).wrapping_mul(1103515245).wrapping_add(24691); *s >> 16 }
pub unsafe fn Top(b: *mut Box) -> u8 {
    let p = b as *mut u8;
    let tail = p.add(Box::tail) as *mut u16;
    *tail = (*tail).wrapping_add(1);
    *p.add(3)
}
pub unsafe fn Mix(a: f32, b: f32, t: f32) -> f32 { a + (b - a) * t }
pub unsafe fn Forever(mut n: u32) -> u32 { while n != 1 { n = if n % 2 != 0 { n } else { n / 2 }; } n }
pub unsafe fn Counter() -> i32 { let n = Counter__n.get(); *n = (*n).wrapping_add(1); *n }
pub unsafe fn Hook(a: *mut Actor) { (*a).think = Next as usize; }
pub unsafe fn Fanfare() {
    *gMoney.get() = START_HP as u32;
    Play(SONG_WIN as u16, sBoss.get());
}
const START_HP: i32 = 77;
const SONG_WIN: i32 = 9;
pub unsafe fn Keep(a: *mut Actor, f: usize) { (*a).pos.x = f as i32; }
pub unsafe fn Show(n: i32) { let mut p = Pos { x: n, y: 3 }; Send(&mut p); }
pub unsafe fn Think(a: *mut Actor) { if (*a).hp > 9 { let f: unsafe extern "C" fn() = core::mem::transmute((*a).think); f(); } }
pub unsafe fn Log(n: i32) { Print__pi4p(c"hp %d of %s".as_ptr() as _, n, c"Boss".as_ptr() as _); }
pub unsafe fn Idle() {}
pub unsafe fn StepDefault(n: u32) -> u32 { n.wrapping_mul(3).wrapping_add(*gCount.get()) }
pub unsafe fn Step(n: u32) -> u32 { StepDefault(n) }
pub unsafe fn Twice(n: u32) -> u32 { Step(Step(n)) }
pub unsafe fn EndA() { *gMoney.get() = 5; Play(7, core::ptr::null()); }
pub unsafe fn EndB() { *gMoney.get() = 5; Play(7, core::ptr::null()); }
pub unsafe fn Leave(a: *mut Actor) { (*a).think = if (*a).hp > 7 { EndA as usize } else { EndB as usize }; }
pub unsafe fn Own(m: *mut Me) -> i32 { (*m).self_() + (*m).super_ as i32 }
const TILE_BigRoom_Wall: i32 = 858;
pub unsafe fn Wall() -> i32 { TILE_BigRoom_Wall }
pub unsafe fn Whisper() { Say(Whisper__sHush.get() as *const _); }
pub unsafe fn Shout(n: u32) { Say((*sWords.get())[(n & 1) as usize]); }
pub unsafe fn Toll(n: u32) { Note((*sFees.get())[(n & 1) as usize], c"toll".as_ptr() as _); }
pub unsafe fn Pack(m: *mut Mixed) -> i32 { let m = &mut *m; m.set_wide(m.wide() + 3); m.set_big(m.low() as _); m.set_sign(m.sign() - 1); m.sign() + m.plain as i32 }
