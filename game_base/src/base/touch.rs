//! On-screen buttons. They show when the screen is touched and hide when a controller is used.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Corner { TopLeft, TopRight, BottomLeft, BottomRight, Bottom }
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind { Button { bits: u32, label: &'static str }, Dpad { up: u32, down: u32, left: u32, right: u32 }, Stick }
/// `x` and `y` are the distance from the corner to the middle, and `r` is the radius. All are parts of the display's short side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Control { pub kind: Kind, pub corner: Corner, pub x: f32, pub y: f32, pub r: f32 }

const fn button(bits: u32, label: &'static str, corner: Corner, x: f32, y: f32, r: f32) -> Control { Control { kind: Kind::Button { bits, label }, corner, x, y, r } }

pub fn gba() -> Vec<Control> {
    use Corner::*;
    vec![Control { kind: Kind::Dpad { up: 0x40, down: 0x80, left: 0x20, right: 0x10 }, corner: BottomLeft, x: 0.27, y: 0.32, r: 0.2 },
        button(0x1, "A", BottomRight, 0.16, 0.40, 0.1), button(0x2, "B", BottomRight, 0.38, 0.26, 0.1),
        button(0x200, "L", TopLeft, 0.16, 0.13, 0.08), button(0x100, "R", TopRight, 0.16, 0.13, 0.08),
        button(0x4, "SEL", Bottom, -0.13, 0.08, 0.055), button(MENU, "MENU", Bottom, 0.0, 0.08, 0.055), button(0x8, "STA", Bottom, 0.13, 0.08, 0.055)]
}
pub fn psp() -> Vec<Control> {
    use Corner::*;
    vec![Control { kind: Kind::Dpad { up: 0x10, down: 0x40, left: 0x80, right: 0x20 }, corner: BottomLeft, x: 0.24, y: 0.62, r: 0.16 },
        Control { kind: Kind::Stick, corner: BottomLeft, x: 0.22, y: 0.27, r: 0.15 },
        button(0x1000, "T", BottomRight, 0.28, 0.66, 0.08), button(0x2000, "O", BottomRight, 0.12, 0.50, 0.08),
        button(0x4000, "X", BottomRight, 0.28, 0.34, 0.08), button(0x8000, "S", BottomRight, 0.44, 0.50, 0.08),
        button(0x100, "L", TopLeft, 0.16, 0.11, 0.07), button(0x200, "R", TopRight, 0.16, 0.11, 0.07),
        button(0x1, "SEL", Bottom, -0.13, 0.08, 0.055), button(MENU, "MENU", Bottom, 0.0, 0.08, 0.055), button(0x8, "STA", Bottom, 0.13, 0.08, 0.055)]
}

/// The bit of the on-screen button that opens the quick menu. No console has it.
pub const MENU: u32 = 1 << 31;
struct Finger { at: [f32; 2], held: Option<usize>, game: bool }
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State { pub bits: u32, pub stick: [f32; 2], pub game: Option<[f32; 2]> }

pub struct Touch { pub controls: Vec<Control>, pub visible: bool, display: [f32; 2], fingers: BTreeMap<i32, Finger>, tapped: u32 }

impl Touch {
    pub fn new(controls: Vec<Control>) -> Self { Self { controls, visible: true, display: [1.0, 1.0], fingers: BTreeMap::new(), tapped: 0 } }
    pub fn resize(&mut self, display: [f32; 2]) { if display != self.display { self.display = display; self.release_all() } }
    /// Middle and radius in display pixels.
    pub fn circle(&self, c: &Control) -> ([f32; 2], f32) {
        let ([w, h], short) = (self.display, self.display[0].min(self.display[1]));
        let (x, y) = (c.x * short, c.y * short);
        (match c.corner { Corner::TopLeft => [x, y], Corner::TopRight => [w - x, y], Corner::BottomLeft => [x, h - y], Corner::BottomRight => [w - x, h - y], Corner::Bottom => [w / 2.0 + x, h - y] }, c.r * short)
    }
    /// A finger a little outside a control still counts. The closest control wins.
    fn hit(&self, at: [f32; 2]) -> Option<usize> {
        let far = |i: &usize| { let (m, r) = self.circle(&self.controls[*i]); (at[0] - m[0]).hypot(at[1] - m[1]) / r };
        (0..self.controls.len()).filter(|i| far(i) <= 1.3).min_by(|a, b| far(a).total_cmp(&far(b)))
    }
    pub fn down(&mut self, id: i32, at: [f32; 2]) {
        self.visible = true;
        let held = self.hit(at);
        self.fingers.insert(id, Finger { at, held, game: held.is_none() });
        self.tapped |= self.buttons();
    }
    pub fn moved(&mut self, id: i32, at: [f32; 2]) {
        let over = self.hit(at);
        let is_button = |i: Option<usize>| i.is_none_or(|i| matches!(self.controls[i].kind, Kind::Button { .. }));
        let Some(f) = self.fingers.get_mut(&id) else { return };
        f.at = at;
        // A thumb may slide from one button to the next. The d-pad and the stick keep theirs.
        if !f.game && is_button(f.held) && is_button(over) { f.held = over }
        self.tapped |= self.buttons();
    }
    pub fn up(&mut self, id: i32) { self.fingers.remove(&id); }
    pub fn release_all(&mut self) { self.fingers.clear(); self.tapped = 0 }

    fn offset(&self, i: usize, at: [f32; 2]) -> [f32; 2] { let (m, r) = self.circle(&self.controls[i]); [(at[0] - m[0]) / r, (at[1] - m[1]) / r] }
    fn buttons(&self) -> u32 {
        self.fingers.values().filter_map(|f| f.held.map(|i| (i, f.at))).fold(0, |all, (i, at)| all | match self.controls[i].kind {
            Kind::Button { bits, .. } => bits,
            Kind::Stick => 0,
            Kind::Dpad { up, down, left, right } => {
                let [x, y] = self.offset(i, at);
                let len = x.hypot(y);
                if len < 0.2 { 0 } else { // eight directions of equal size
                    let on = len * 0.3827;
                    (if x < -on { left } else if x > on { right } else { 0 }) | (if y < -on { up } else if y > on { down } else { 0 })
                }
            }
        })
    }
    pub fn is_held(&self, control: usize) -> bool { self.fingers.values().any(|f| f.held == Some(control)) }
    /// Call once per game frame. A tap shorter than a frame is still reported once.
    pub fn poll(&mut self) -> State {
        let bits = self.buttons() | std::mem::take(&mut self.tapped);
        let stick = self.fingers.values().filter_map(|f| f.held.map(|i| (i, f.at))).find(|(i, _)| self.controls[*i].kind == Kind::Stick)
            .map_or([0.0; 2], |(i, at)| { let [x, y] = self.offset(i, at); let k = 1.0 / x.hypot(y).max(1.0); [x * k, y * k] });
        State { bits, stick, game: self.fingers.values().find(|f| f.game).map(|f| f.at) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pad(c: Vec<Control>) -> Touch { let mut t = Touch::new(c); t.resize([1920.0, 1080.0]); t }
    fn middle(t: &Touch, label: &str) -> [f32; 2] { t.circle(t.controls.iter().find(|c| matches!(c.kind, Kind::Button { label: l, .. } if l == label)).unwrap()).0 }

    #[test] fn controls_fit_on_every_display_and_do_not_overlap() {
        for display in [[1920.0, 1080.0], [1080.0, 1920.0], [2400.0, 1080.0], [1280.0, 960.0], [1240.0, 1080.0]] {
            for c in [gba(), psp()] {
                let mut t = Touch::new(c); t.resize(display);
                let all: Vec<_> = t.controls.iter().map(|c| t.circle(c)).collect();
                for (i, (m, r)) in all.iter().enumerate() {
                    assert!(m[0] - r >= 0.0 && m[1] - r >= 0.0 && m[0] + r <= display[0] && m[1] + r <= display[1], "{:?} is off {display:?}", t.controls[i]);
                    for (n, s) in &all[i + 1..] { assert!((m[0] - n[0]).hypot(m[1] - n[1]) >= r + s, "overlap on {display:?} at {:?}", t.controls[i]) }
                }
            }
        }
    }
    #[test] fn each_button_sends_its_own_bits() {
        for c in [gba(), psp()] {
            let mut t = pad(c.clone());
            for c in c { if let Kind::Button { bits, .. } = c.kind { t.down(1, t.circle(&c).0); assert_eq!(t.poll().bits, bits); t.up(1); assert_eq!(t.poll().bits, 0); } }
        }
    }
    #[test] fn dpad_has_eight_directions() {
        let mut t = pad(gba());
        let (m, r) = t.circle(&t.controls[0]);
        for (x, y, want) in [(0.0, -1.0, 0x40), (1.0, -1.0, 0x50), (1.0, 0.0, 0x10), (1.0, 1.0, 0x90), (0.0, 1.0, 0x80), (-1.0, 1.0, 0xA0), (-1.0, 0.0, 0x20), (-1.0, -1.0, 0x60), (0.0, 0.0, 0)] {
            t.down(1, [m[0] + x * r * 0.7, m[1] + y * r * 0.7]);
            assert_eq!(t.poll().bits, want);
            t.up(1);
        }
    }
    #[test] fn two_thumbs_and_a_slide() {
        let mut t = pad(gba());
        let (m, r) = t.circle(&t.controls[0]);
        t.down(1, [m[0] + r, m[1]]); t.down(2, middle(&t, "A"));
        assert_eq!(t.poll().bits, 0x11);
        t.moved(2, middle(&t, "B")); t.poll();
        assert_eq!(t.poll().bits, 0x12);
        t.moved(1, [m[0] + r * 3.0, m[1]]); // the d-pad keeps its thumb
        assert_eq!(t.poll().bits, 0x12);
        t.up(1); t.poll();
        assert_eq!(t.poll().bits, 0x2);
    }
    #[test] fn a_quick_tap_is_not_lost() { let mut t = pad(gba()); let a = middle(&t, "A"); t.down(1, a); t.up(1); assert_eq!((t.poll().bits, t.poll().bits), (1, 0)) }
    #[test] fn stick_stays_in_its_circle() {
        let mut t = pad(psp());
        let (m, r) = t.circle(&t.controls[1]);
        t.down(1, m); t.moved(1, [m[0] + r * 5.0, m[1]]);
        assert_eq!(t.poll().stick, [1.0, 0.0]);
        t.up(1);
        assert_eq!(t.poll().stick, [0.0, 0.0]);
    }
    #[test] fn the_rest_of_the_screen_belongs_to_the_game() {
        let mut t = pad(gba());
        t.down(1, [960.0, 400.0]);
        assert_eq!(t.poll(), State { game: Some([960.0, 400.0]), ..State::default() });
        let a = middle(&t, "A"); t.moved(1, a);
        assert_eq!(t.poll().bits, 0, "a finger that began on the game must not press buttons");
        t.release_all();
        assert_eq!(t.poll(), State::default());
    }
}
