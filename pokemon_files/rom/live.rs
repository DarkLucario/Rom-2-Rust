//! The companion beside a game that runs from its ROM: on the console's thread, between two frames.
use super::{facts::Reader, layer::{Layer, Want}, memory::{Gen3, Memory}};
use converted::gba::Gba;
use std::sync::{Arc, Mutex, MutexGuard};

/// Work memory only, and without the clock of the game hearing of it: it runs exactly as without the companion.
struct Live(*mut Gba);
// SAFETY: it is only used inside `after`, on the thread that has the game.
unsafe impl Send for Live {}
fn ram(at: u32) -> bool { matches!(at >> 24, 2 | 3) }
impl Memory for Live {
    fn read(&self, at: u32, out: &mut [u8]) {
        // SAFETY: `after` has just put the game here and holds it alone.
        let gba = unsafe { &*self.0 };
        for (a, o) in (at..).zip(out) { *o = if ram(a) { (gba.raw(a & !1) >> ((a & 1) * 8)) as u8 } else { 0 } }
    }
    fn write(&mut self, at: u32, data: &[u8]) {
        // SAFETY: as above.
        let gba = unsafe { &mut *self.0 };
        for (a, b) in (at..).zip(data).filter(|x| ram(x.0)) { let (by, old) = ((a & 1) * 8, gba.raw(a & !1)); gba.set_raw(a & !1, old & !(0xFF << by) | (*b as u32) << by) }
    }
}

pub type Shared = Arc<Mutex<Layer>>;
pub fn shared() -> Shared { Arc::new(Mutex::new(Layer::new(false))) }
pub fn lock(l: &Shared) -> MutexGuard<'_, Layer> { l.lock().unwrap_or_else(|e| e.into_inner()) }

pub struct Companion { reader: Option<Gen3<Live>>, layer: Shared }
impl Companion {
    pub fn new(rom: &'static [u8], layer: Shared) -> Self { Self { reader: Gen3::new(Live(std::ptr::null_mut()), rom), layer } }
    /// True: play at the usual speed now.
    pub fn after(&mut self, gba: &mut Gba, news: &mut Vec<String>) -> bool {
        let Some(reader) = &mut self.reader else { return false };
        reader.memory = Live(gba);
        lock(&self.layer).after(reader as &mut dyn Reader, news).contains(&Want::Calm)
    }
}
