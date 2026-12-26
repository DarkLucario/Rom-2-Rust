//! Draws the game's picture and the on-screen buttons with OpenGL ES 2, which every Android device has.

use super::{font, screen::{Rect, Screen}, touch::{Kind, Touch}};
use std::{ffi::{c_char, c_void, CStr}, ptr::{null, null_mut}};

type P = *mut c_void;
#[link(name = "EGL")]
extern "C" {
    fn eglGetDisplay(id: P) -> P;
    fn eglInitialize(d: P, major: *mut i32, minor: *mut i32) -> u32;
    fn eglChooseConfig(d: P, want: *const i32, out: *mut P, size: i32, count: *mut i32) -> u32;
    fn eglCreateWindowSurface(d: P, config: P, window: P, attributes: *const i32) -> P;
    fn eglCreateContext(d: P, config: P, share: P, attributes: *const i32) -> P;
    fn eglMakeCurrent(d: P, draw: P, read: P, context: P) -> u32;
    fn eglSwapBuffers(d: P, surface: P) -> u32;
    fn eglSwapInterval(d: P, interval: i32) -> u32;
    fn eglQuerySurface(d: P, surface: P, what: i32, out: *mut i32) -> u32;
    fn eglDestroySurface(d: P, surface: P) -> u32;
    fn eglDestroyContext(d: P, context: P) -> u32;
}
#[link(name = "GLESv2")]
extern "C" {
    fn glCreateShader(kind: u32) -> u32;
    fn glShaderSource(shader: u32, count: i32, text: *const *const c_char, length: *const i32);
    fn glCompileShader(shader: u32);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, shader: u32);
    fn glBindAttribLocation(program: u32, index: u32, name: *const c_char);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, what: u32, out: *mut i32);
    fn glUseProgram(program: u32);
    fn glGetUniformLocation(program: u32, name: *const c_char) -> i32;
    fn glUniform1f(at: i32, a: f32);
    fn glUniform2f(at: i32, a: f32, b: f32);
    fn glUniform4f(at: i32, a: f32, b: f32, c: f32, d: f32);
    fn glGenTextures(n: i32, out: *mut u32);
    fn glDeleteTextures(n: i32, names: *const u32);
    fn glBindTexture(kind: u32, name: u32);
    fn glTexParameteri(kind: u32, what: u32, value: i32);
    fn glTexImage2D(kind: u32, level: i32, inside: i32, w: i32, h: i32, border: i32, format: u32, of: u32, pixels: *const c_void);
    fn glTexSubImage2D(kind: u32, level: i32, x: i32, y: i32, w: i32, h: i32, format: u32, of: u32, pixels: *const c_void);
    fn glEnable(what: u32);
    fn glBlendFunc(from: u32, to: u32);
    fn glViewport(x: i32, y: i32, w: i32, h: i32);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(what: u32);
    fn glEnableVertexAttribArray(index: u32);
    fn glVertexAttribPointer(index: u32, size: i32, kind: u32, normal: u8, stride: i32, data: *const c_void);
    fn glDrawArrays(mode: u32, first: i32, count: i32);
}
const TEXTURE: u32 = 0x0DE1;
const RGBA: u32 = 0x1908;
const BYTE: u32 = 0x1401;

const VERTEX: &CStr = c"attribute vec2 p; uniform vec4 r; varying highp vec2 t; void main() { t = p; gl_Position = vec4(r.xy + p * r.zw, 0.0, 1.0); }";
/// `n` is the size of the picture and `k` how much it is enlarged. Pixels stay sharp and of equal width at any size:
/// only the one display pixel where two of them meet is mixed. `m` is the filter: 0 is that, 1 soft, 2 dark lines between the rows, 3 a grid.
const PIXEL: &CStr = c"precision highp float; varying vec2 t; uniform sampler2D s; uniform vec2 n; uniform vec2 k; uniform float a; uniform float m;
void main() { vec2 q = t * n; vec2 f = floor(q) + 0.5; vec2 d = q - f; vec2 h = 0.5 - 0.5 / k;
vec4 c = texture2D(s, m == 1.0 ? t : (f + (d - clamp(d, -h, h)) * k) / n) * a;
if (m == 2.0) c.rgb *= 1.08 - 0.45 * smoothstep(0.2, 0.5, abs(d.y));
if (m == 3.0) c.rgb *= 1.06 - 0.35 * smoothstep(0.3, 0.5, max(abs(d.x), abs(d.y)));
gl_FragColor = c; }";
static CORNERS: [f32; 8] = [0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0];

pub struct Gl { display: P, surface: P, context: P, pub size: [f32; 2], uniforms: [i32; 5], /// One texture for each size of picture in use.
    game: Vec<(u32, [usize; 2])>, buttons: Vec<u32>, drawn_for: [f32; 2],
    /// What the display shows now: the picture, and everything else that `draw` was given.
    shown: (Vec<u32>, Option<Look>) }
/// Size of the picture and of the display, place, filter, and the buttons on the screen with those that are held.
type Look = ([usize; 2], [f32; 2], Rect, usize, bool, u64);
#[derive(PartialEq)]
pub enum Drawn { New, /** The display shows exactly this already: nothing was done. */ Same, /** The window is gone and must be opened again. */ Lost }

impl Gl {
    /// SAFETY: `window` is a valid ANativeWindow that outlives this value.
    pub unsafe fn new(window: P, screen: &Screen) -> Result<Self, String> {
        let display = eglGetDisplay(null_mut());
        if eglInitialize(display, null_mut(), null_mut()) == 0 { return Err("eglInitialize".into()) }
        let (mut config, mut count) = (null_mut(), 0);
        // Red, green and blue of 8 bits, OpenGL ES 2, for a window.
        eglChooseConfig(display, [0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3040, 4, 0x3033, 4, 0x3038].as_ptr(), &mut config, 1, &mut count);
        if count == 0 { return Err("no display format".into()) }
        let surface = eglCreateWindowSurface(display, config, window, null());
        if surface.is_null() { return Err("eglCreateWindowSurface".into()) }
        let context = eglCreateContext(display, config, null_mut(), [0x3098, 2, 0x3038].as_ptr());
        // From here on Drop cleans up.
        let mut gl = Self { display, surface, context, size: [1.0, 1.0], uniforms: [0; 5], game: vec![], buttons: vec![], drawn_for: [0.0; 2], shown: (vec![], None) };
        if context.is_null() || eglMakeCurrent(display, surface, surface, context) == 0 { return Err("eglMakeCurrent".into()) }
        eglSwapInterval(display, 1);
        let program = glCreateProgram();
        for (kind, text) in [(0x8B31, VERTEX), (0x8B30, PIXEL)] {
            let shader = glCreateShader(kind);
            glShaderSource(shader, 1, &text.as_ptr(), null());
            glCompileShader(shader);
            glAttachShader(program, shader);
        }
        glBindAttribLocation(program, 0, c"p".as_ptr());
        glLinkProgram(program);
        let mut good = 0;
        glGetProgramiv(program, 0x8B82, &mut good);
        if good == 0 { return Err("the shader does not build".into()) }
        glUseProgram(program);
        gl.uniforms = [c"r", c"n", c"k", c"a", c"m"].map(|name| glGetUniformLocation(program, name.as_ptr()));
        glEnableVertexAttribArray(0);
        glVertexAttribPointer(0, 2, 0x1406, 0, 0, CORNERS.as_ptr().cast());
        glEnable(0x0BE2);
        glBlendFunc(1, 0x0303); // colours already multiplied by alpha
        glClearColor(0.0, 0.0, 0.0, 1.0);
        gl.game.push((texture(screen.width, screen.height, &screen.pixels), [screen.width, screen.height]));
        gl.measure();
        Ok(gl)
    }
    /// The display can turn or change size at any time.
    pub fn measure(&mut self) -> [f32; 2] {
        let (mut w, mut h) = (0, 0);
        // SAFETY: the surface is valid until Drop.
        unsafe { eglQuerySurface(self.display, self.surface, 0x3057, &mut w); eglQuerySurface(self.display, self.surface, 0x3056, &mut h); }
        self.size = [w.max(1) as f32, h.max(1) as f32];
        self.size
    }
    fn quad(&self, name: u32, at: Rect, texels: [f32; 2], alpha: f32, filter: usize) {
        let [w, h] = self.size;
        let [r, n, k, a, m] = self.uniforms;
        // SAFETY: our context is current on this thread, and CORNERS is static.
        unsafe {
            glBindTexture(TEXTURE, name);
            glUniform4f(r, at.x / w * 2.0 - 1.0, 1.0 - at.y / h * 2.0, at.w / w * 2.0, -at.h / h * 2.0);
            glUniform2f(n, texels[0], texels[1]);
            glUniform2f(k, (at.w / texels[0]).max(1.0), (at.h / texels[1]).max(1.0));
            glUniform1f(a, alpha);
            glUniform1f(m, filter as f32);
            glDrawArrays(5, 0, 4);
        }
    }
    /// Draws everything for the next refresh of the display. A picture that is there already costs nothing: neither this app nor Android has anything to do then.
    pub fn draw(&mut self, screen: &Screen, place: Rect, touch: &Touch, filter: usize) -> Drawn {
        let (w, h) = (screen.width, screen.height);
        let held = if touch.visible { (0..touch.controls.len().min(64)).fold(0, |b, i| b | (touch.is_held(i) as u64) << i) } else { 0 };
        let look = Some(([w, h], self.size, place, filter, touch.visible, held));
        if self.shown.1 == look && self.shown.0 == screen.pixels { return Drawn::Same }
        self.shown.0.clone_from(&screen.pixels);
        self.shown.1 = look;
        let game;
        // SAFETY: as above. The picture has w * h pixels.
        unsafe {
            glViewport(0, 0, self.size[0] as i32, self.size[1] as i32);
            glClear(0x4000);
            game = match self.game.iter().find(|g| g.1 == [w, h]) {
                Some(g) => g.0,
                None => {
                    if self.game.len() == 4 { glDeleteTextures(1, &self.game.remove(0).0); } // the game changed its width
                    self.game.push((texture(w, h, &screen.pixels), [w, h]));
                    self.game.last().unwrap().0
                }
            };
            glBindTexture(TEXTURE, game);
            glTexSubImage2D(TEXTURE, 0, 0, 0, w as i32, h as i32, RGBA, BYTE, screen.pixels.as_ptr().cast());
        }
        self.quad(game, place, [w as f32, h as f32], 1.0, filter);
        if touch.visible {
            if self.drawn_for != self.size { self.make_buttons(touch) }
            for (i, (control, name)) in touch.controls.iter().zip(&self.buttons).enumerate() {
                let (m, r) = touch.circle(control);
                let side = r.ceil() * 2.0;
                self.quad(*name, Rect { x: (m[0] - r).floor(), y: (m[1] - r).floor(), w: side, h: side }, [side, side], if touch.is_held(i) { 0.85 } else { 0.4 }, 0);
            }
        }
        if unsafe { eglSwapBuffers(self.display, self.surface) } != 0 { Drawn::New } else { Drawn::Lost }
    }
    fn make_buttons(&mut self, touch: &Touch) {
        // SAFETY: these names came from glGenTextures.
        unsafe { glDeleteTextures(self.buttons.len() as i32, self.buttons.as_ptr()) }
        self.buttons = touch.controls.iter().map(|c| { let side = touch.circle(c).1.ceil() as usize * 2; texture(side, side, &picture(c.kind, side)) }).collect();
        self.drawn_for = self.size;
    }
}
impl Drop for Gl {
    // SAFETY: made in `new`. Losing the context frees its textures.
    fn drop(&mut self) {
        unsafe {
            eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
            if !self.context.is_null() { eglDestroyContext(self.display, self.context); }
            eglDestroySurface(self.display, self.surface);
        }
    }
}

fn texture(w: usize, h: usize, pixels: &[u32]) -> u32 {
    assert_eq!(pixels.len(), w * h);
    let mut name = 0;
    // SAFETY: the length was checked above.
    unsafe {
        glGenTextures(1, &mut name);
        glBindTexture(TEXTURE, name);
        for (what, value) in [(0x2801, 0x2601), (0x2800, 0x2601), (0x2802, 0x812F), (0x2803, 0x812F)] { glTexParameteri(TEXTURE, what, value) } // smooth, no repeat
        glTexImage2D(TEXTURE, 0, RGBA as i32, w as i32, h as i32, 0, RGBA, BYTE, pixels.as_ptr().cast());
    }
    name
}

/// A see-through white button with its label.
fn picture(kind: Kind, side: usize) -> Vec<u32> {
    let r = side as f32 / 2.0;
    let white = |a: f32| (a.clamp(0.0, 1.0) * 255.0) as u32 * 0x0101_0101;
    let mut out: Vec<u32> = (0..side * side).map(|i| {
        let (x, y) = ((i % side) as f32 + 0.5 - r, (i / side) as f32 + 0.5 - r);
        let far = x.hypot(y);
        let edge = (r - far).clamp(0.0, 1.0);
        let ring = if r - far < r * 0.06 { 1.0 } else { 0.35 };
        let mark = match kind {
            Kind::Dpad { .. } => { let (a, b) = (x.abs().max(y.abs()), x.abs().min(y.abs())); a > r * 0.45 && a < r * 0.8 && b < (r * 0.8 - a) * 0.7 } // four arrows
            Kind::Stick => far < r * 0.45,
            Kind::Button { .. } => false,
        };
        white(edge * if mark { 1.0 } else { ring })
    }).collect();
    if let Kind::Button { label, .. } = kind {
        let size = ((side as f32 * 0.62) as i32 / font::width(label).max(9)).max(1);
        let (left, top) = ((side as i32 - font::width(label) * size) / 2, (side as i32 - 7 * size) / 2);
        font::draw(label, |x, y| for dy in 0..size { for dx in 0..size {
            let at = (top + y * size + dy) as usize * side + (left + x * size + dx) as usize;
            if let Some(p) = out.get_mut(at) { *p = u32::MAX }
        } });
    }
    out
}
