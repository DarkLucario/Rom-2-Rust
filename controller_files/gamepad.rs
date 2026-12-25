//! Standard Android controller input. No dependencies, so it is tested on the PC.
//!
//! Feed it raw Android key codes and axis values, call [`Gamepads::poll`] once per frame.
//! Nothing here depends on a controller model: a built-in pad, a clip-on pad and a
//! Bluetooth pad all report the same Android codes. All connected pads drive player one.

use std::collections::BTreeMap;

/// Buttons by position, so a layout with swapped letters still feels right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Button { South, East, West, North, L1, R1, L2, R2, L3, R3, Start, Select, Mode, Up, Down, Left, Right }
pub const BUTTONS: [Button; 17] = {
    use Button::*;
    [South, East, West, North, L1, R1, L2, R2, L3, R3, Start, Select, Mode, Up, Down, Left, Right]
};
impl Button { pub const fn bit(self) -> u32 { 1 << self as u8 } }

/// Android `MotionEvent` axis numbers to read, in the order `Gamepads::axes` expects.
pub const AXES: [i32; 10] = [0, 1, 11, 14, 15, 16, 17, 18, 23, 22]; // X Y Z RZ HAT_X HAT_Y LTRIGGER RTRIGGER BRAKE GAS

/// True for events that come from a controller (gamepad, joystick or its D-pad), not a keyboard or touch.
pub fn is_controller(source: i32) -> bool {
    source & 0x401 == 0x401 || source & 0x0100_0010 == 0x0100_0010 || source & 0x201 == 0x201
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Stick travel ignored around the centre, 0 to 1.
    pub deadzone: f32,
    /// Swap A with B and X with Y, for pads whose letters are the other way round.
    pub swap_ab_xy: bool,
    /// Some pads send the Android Back key for Select. Off by default: elsewhere Back means Back.
    pub back_is_select: bool,
}
impl Default for Settings { fn default() -> Self { Self { deadzone: 0.12, swap_ab_xy: false, back_is_select: false } } }

#[derive(Clone, Copy, Default)]
struct Pad { keys: u32, hat: u32, trigger: u32, left: [f32; 2], right: [f32; 2], l2: f32, r2: f32 }
impl Pad { fn held(&self) -> u32 { self.keys | self.hat | self.trigger } }

/// One frame of input. Stick y is positive downwards, as Android reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame { pub held: u32, pub pressed: u32, pub released: u32, pub left: [f32; 2], pub right: [f32; 2], pub l2: f32, pub r2: f32 }
impl Frame {
    pub fn is_held(&self, b: Button) -> bool { self.held & b.bit() != 0 }
    pub fn is_pressed(&self, b: Button) -> bool { self.pressed & b.bit() != 0 }
}

#[derive(Default)]
pub struct Gamepads { pub settings: Settings, pads: BTreeMap<i32, Pad>, last: u32, tapped: u32 }

impl Gamepads {
    pub fn new(settings: Settings) -> Self { Self { settings, ..Self::default() } }

    /// A key event from a controller. Returns false when the key is not ours, so Android can handle it.
    pub fn key(&mut self, device: i32, key_code: i32, down: bool) -> bool {
        use Button::*;
        let swap = self.settings.swap_ab_xy;
        let button = match key_code {
            96 => if swap { East } else { South },
            97 => if swap { South } else { East },
            99 => if swap { North } else { West },
            100 => if swap { West } else { North },
            102 => L1, 103 => R1, 104 => L2, 105 => R2, 106 => L3, 107 => R3,
            108 => Start, 109 => Select, 110 => Mode,
            19 => Up, 20 => Down, 21 => Left, 22 => Right,
            4 if self.settings.back_is_select => Select,
            _ => return false,
        };
        let pad = self.pads.entry(device).or_default();
        if down { pad.keys |= button.bit(); self.tapped |= button.bit(); } else { pad.keys &= !button.bit(); }
        true
    }

    /// A joystick move. `v` holds the values of [`AXES`], in that order.
    pub fn axes(&mut self, device: i32, v: [f32; 10]) {
        let v = v.map(|x| if x.is_finite() { x.clamp(-1.0, 1.0) } else { 0.0 });
        let dead = self.settings.deadzone;
        let pad = self.pads.entry(device).or_default();
        let before = pad.held();
        pad.left = stick(v[0], v[1], dead);
        pad.right = stick(v[2], v[3], dead);
        pad.hat = direction([v[4], v[5]], 0.5);
        // Pads report triggers on LTRIGGER/RTRIGGER, on BRAKE/GAS, or on both.
        pad.l2 = v[6].max(v[8]).max(0.0);
        pad.r2 = v[7].max(v[9]).max(0.0);
        for (value, b) in [(pad.l2, Button::L2), (pad.r2, Button::R2)] {
            let was = pad.trigger & b.bit() != 0;
            if value >= if was { 0.4 } else { 0.5 } { pad.trigger |= b.bit() } else { pad.trigger &= !b.bit() }
        }
        self.tapped |= pad.held() & !before;
    }

    /// The pad was unplugged or switched off: let go of everything it held.
    pub fn disconnect(&mut self, device: i32) { self.pads.remove(&device); }
    /// The app lost focus. Android will not send the missing key-up events.
    pub fn release_all(&mut self) { self.pads.clear(); self.tapped = 0; }

    /// Call once per frame. A tap shorter than a frame is still reported once.
    pub fn poll(&mut self) -> Frame {
        let mut f = Frame::default();
        for p in self.pads.values() {
            f.held |= p.held();
            if length(p.left) > length(f.left) { f.left = p.left }
            if length(p.right) > length(f.right) { f.right = p.right }
            f.l2 = f.l2.max(p.l2);
            f.r2 = f.r2.max(p.r2);
        }
        f.held |= std::mem::take(&mut self.tapped);
        f.pressed = f.held & !self.last;
        f.released = self.last & !f.held;
        self.last = f.held;
        f
    }
}

fn length(s: [f32; 2]) -> f32 { s[0].hypot(s[1]) }
/// Round deadzone, stretched so movement starts at zero, limited to a full circle.
fn stick(x: f32, y: f32, dead: f32) -> [f32; 2] {
    let len = x.hypot(y);
    let dead = dead.clamp(0.0, 0.9);
    if len <= dead { return [0.0, 0.0] }
    let scale = ((len - dead) / (1.0 - dead)).min(1.0) / len;
    [x * scale, y * scale]
}
fn direction(s: [f32; 2], at: f32) -> u32 {
    let mut d = 0;
    if s[0] <= -at { d |= Button::Left.bit() }
    if s[0] >= at { d |= Button::Right.bit() }
    if s[1] <= -at { d |= Button::Up.bit() }
    if s[1] >= at { d |= Button::Down.bit() }
    d
}

/// What the right stick does in a game that never had one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RightStick { #[default] Off, FaceButtons, DPad }

/// Turns controller buttons into the original game's own button bits. Every entry can be changed.
#[derive(Clone, Debug)]
pub struct Profile { map: [u32; 17], pub left_stick_is_dpad: bool, pub right_stick: RightStick }
impl Profile {
    pub fn empty() -> Self { Self { map: [0; 17], left_stick_is_dpad: false, right_stick: RightStick::Off } }
    /// For a remap screen: `button` now sends `bits` (0 turns it off).
    pub fn bind(&mut self, button: Button, bits: u32) -> &mut Self { self.map[button as usize] = bits; self }
    pub fn bound(&self, button: Button) -> u32 { self.map[button as usize] }

    /// `sceCtrl` button bits.
    pub fn psp() -> Self {
        use Button::*;
        let mut p = Self::empty();
        for (b, bits) in [(Select, 0x1), (Start, 0x8), (Up, 0x10), (Right, 0x20), (Down, 0x40), (Left, 0x80), (L1, 0x100), (R1, 0x200),
            (North, 0x1000), (East, 0x2000), (South, 0x4000), (West, 0x8000)] { p.bind(b, bits); }
        p
    }
    /// `REG_KEYINPUT` bits, with 1 for pressed (the hardware register is inverted).
    pub fn gba() -> Self {
        use Button::*;
        let mut p = Self::empty();
        for (b, bits) in [(South, 0x1), (East, 0x2), (Select, 0x4), (Start, 0x8), (Right, 0x10), (Left, 0x20), (Up, 0x40), (Down, 0x80),
            (R1, 0x100), (L1, 0x200)] { p.bind(b, bits); }
        p.left_stick_is_dpad = true;
        p
    }

    pub fn buttons(&self, f: &Frame) -> u32 {
        let mut held = f.held;
        if self.left_stick_is_dpad { held |= direction(f.left, 0.5) }
        let r = direction(f.right, 0.5);
        match self.right_stick {
            RightStick::Off => {}
            RightStick::DPad => held |= r,
            RightStick::FaceButtons => for (from, to) in [(Button::Up, Button::North), (Button::Right, Button::East), (Button::Down, Button::South), (Button::Left, Button::West)] {
                if r & from.bit() != 0 { held |= to.bit() }
            },
        }
        BUTTONS.iter().filter(|b| held & b.bit() != 0).fold(0, |all, b| all | self.map[*b as usize])
    }
    /// PSP analog bytes: 0 is left or up, 128 is the centre, 255 is right or down.
    pub fn psp_analog(f: &Frame) -> [u8; 2] { f.left.map(|v| (128.0 + v * 128.0).round().clamp(0.0, 255.0) as u8) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const REST: [f32; 10] = [0.0; 10];
    fn with(set: &[(usize, f32)]) -> [f32; 10] { let mut v = REST; for (i, x) in set { v[*i] = *x } v }
    fn pads() -> Gamepads { Gamepads::default() }

    #[test] fn every_standard_key_maps_to_one_button() {
        for (code, b) in [96, 97, 99, 100, 102, 103, 104, 105, 106, 107, 108, 109, 110, 19, 20, 21, 22].into_iter().zip(BUTTONS) {
            let mut g = pads();
            assert!(g.key(1, code, true));
            assert_eq!(g.poll().held, b.bit(), "key {code}");
            assert!(g.key(1, code, false));
            assert_eq!(g.poll().released, b.bit());
        }
    }
    #[test] fn volume_and_back_stay_with_android() {
        let mut g = pads();
        assert!(!g.key(1, 24, true) && !g.key(1, 4, true));
        assert_eq!(g.poll().held, 0);
        g.settings.back_is_select = true;
        assert!(g.key(1, 4, true) && g.poll().is_held(Button::Select));
    }
    #[test] fn key_repeat_is_one_press() {
        let mut g = pads();
        g.key(1, 96, true);
        assert!(g.poll().is_pressed(Button::South));
        g.key(1, 96, true);
        let f = g.poll();
        assert!(f.is_held(Button::South) && !f.is_pressed(Button::South));
    }
    #[test] fn a_tap_between_frames_is_not_lost() {
        let mut g = pads();
        g.key(1, 96, true); g.key(1, 96, false);
        assert!(g.poll().is_pressed(Button::South));
        assert_eq!(g.poll().released, Button::South.bit());
        g.axes(1, with(&[(4, 1.0)])); g.axes(1, REST);
        assert!(g.poll().is_pressed(Button::Right));
    }
    #[test] fn dpad_works_as_hat_or_keys() {
        let mut g = pads();
        g.axes(1, with(&[(4, -1.0), (5, 1.0)]));
        assert_eq!(g.poll().held, Button::Left.bit() | Button::Down.bit());
        g.key(1, 21, true); g.axes(1, REST);
        assert_eq!(g.poll().held, Button::Left.bit());
    }
    #[test] fn triggers_work_on_either_axis_pair_or_as_keys() {
        for i in [6, 8] { let mut g = pads(); g.axes(1, with(&[(i, 0.8)])); let f = g.poll(); assert!(f.is_held(Button::L2) && f.l2 == 0.8 && f.r2 == 0.0); }
        for i in [7, 9] { let mut g = pads(); g.axes(1, with(&[(i, 0.8)])); assert!(g.poll().is_held(Button::R2)); }
        let mut g = pads(); g.key(1, 105, true); g.axes(1, REST);
        assert!(g.poll().is_held(Button::R2));
    }
    #[test] fn trigger_does_not_flicker_at_the_threshold() {
        let mut g = pads();
        for (v, want) in [(0.45, false), (0.5, true), (0.45, true), (0.39, false), (0.45, false)] {
            g.axes(1, with(&[(6, v)]));
            assert_eq!(g.poll().is_held(Button::L2), want, "{v}");
        }
    }
    #[test] fn sticks_ignore_drift_and_reach_the_edge() {
        let mut g = pads();
        g.axes(1, with(&[(0, 0.08), (1, -0.08)]));
        assert_eq!(g.poll().left, [0.0, 0.0]);
        g.axes(1, with(&[(0, 1.0), (3, -1.0)]));
        let f = g.poll();
        assert_eq!((f.left, f.right), ([1.0, 0.0], [0.0, -1.0]));
        g.axes(1, with(&[(0, 1.0), (1, 1.0)]));
        assert!((length(g.poll().left) - 1.0).abs() < 1e-5);
        g.axes(1, with(&[(0, f32::NAN)]));
        assert_eq!(g.poll().left, [0.0, 0.0]);
    }
    #[test] fn built_in_and_clip_on_pads_work_together() {
        let mut g = pads();
        g.key(1, 96, true); g.key(2, 97, true); g.axes(2, with(&[(0, 1.0)])); g.axes(1, REST);
        let f = g.poll();
        assert!(f.is_held(Button::South) && f.is_held(Button::East) && f.left[0] == 1.0);
        g.disconnect(2);
        let f = g.poll();
        assert_eq!((f.held, f.released, f.left), (Button::South.bit(), Button::East.bit(), [0.0, 0.0]));
        g.release_all();
        assert_eq!(g.poll().held, 0);
    }
    #[test] fn swapped_letters() {
        let mut g = Gamepads::new(Settings { swap_ab_xy: true, ..Settings::default() });
        g.key(1, 96, true); g.key(1, 100, true);
        assert_eq!(g.poll().held, Button::East.bit() | Button::West.bit());
    }
    #[test] fn only_controllers_count() {
        for s in [0x401, 0x0100_0010, 0x0100_0511, 0x201] { assert!(is_controller(s)) }
        for s in [0x101, 0x1002, 0x2002, 0] { assert!(!is_controller(s)) }
    }
    #[test] fn psp_and_gba_bits() {
        let mut g = pads();
        for k in [96, 108, 102] { g.key(1, k, true); }
        g.axes(1, with(&[(0, -1.0), (1, 1.0), (2, 1.0)]));
        let f = g.poll();
        assert_eq!(Profile::psp().buttons(&f), 0x4000 | 0x8 | 0x100);
        assert_eq!(Profile::gba().buttons(&f), 0x1 | 0x8 | 0x200 | 0x20 | 0x80);
        assert_eq!(Profile::psp_analog(&Frame { left: [-1.0, 1.0], ..f }), [0, 255]);
        assert_eq!(Profile::psp_analog(&Frame::default()), [128, 128]);
        let mut p = Profile::psp();
        p.right_stick = RightStick::FaceButtons;
        assert_eq!(p.buttons(&f) & 0x2000, 0x2000);
        p.bind(Button::South, 0x2000).bind(Button::Start, 0);
        assert_eq!(p.buttons(&f), 0x2000 | 0x100);
    }
}
