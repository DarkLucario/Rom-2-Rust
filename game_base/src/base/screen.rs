//! The game's picture, and where it goes on the display.

/// Pixels are `0xAABBGGRR`, which is R, G, B, A in memory.
pub struct Screen { pub width: usize, pub height: usize, pub pixels: Vec<u32> }

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 { 0xFF00_0000 | (b as u32) << 16 | (g as u32) << 8 | r as u32 }
/// GBA, DS and PSP 5551 colour: red in the lowest five bits. The top bit is ignored.
pub const fn from_555(c: u16) -> u32 {
    let (r, g, b) = (c & 31, c >> 5 & 31, c >> 10 & 31);
    rgb((r << 3 | r >> 2) as u8, (g << 3 | g >> 2) as u8, (b << 3 | b >> 2) as u8)
}
/// PSP 5650 colour: red in the lowest five bits.
pub const fn from_565(c: u16) -> u32 {
    let (r, g, b) = (c & 31, c >> 5 & 63, c >> 11);
    rgb((r << 3 | r >> 2) as u8, (g << 2 | g >> 4) as u8, (b << 3 | b >> 2) as u8)
}

impl Screen {
    pub fn new(width: usize, height: usize) -> Self { Self { width, height, pixels: vec![rgb(0, 0, 0); width * height] } }
    /// Change the width. The picture starts black again when it is a different one.
    pub fn set_width(&mut self, width: usize) {
        if width == self.width { return }
        self.width = width;
        self.pixels.clear();
        self.pixels.resize(width * self.height, rgb(0, 0, 0));
    }
    pub fn clear(&mut self, color: u32) { self.pixels.fill(color) }
    /// Anything outside the picture is ignored.
    pub fn set(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height { self.pixels[y as usize * self.width + x as usize] = color }
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        for py in y..y + h { for px in x..x + w { self.set(px, py, color) } }
    }
    pub fn text(&mut self, x: i32, y: i32, text: &str, color: u32) {
        super::font::draw(text, |px, py| self.set(x + px, y + py, color));
    }
    /// Copy a whole frame in the original console's own colour format. `width` is how wide that frame is.
    /// White on black in the upper right corner. `size` 2 for a picture that is twice as fine.
    pub fn tag(&mut self, text: &str, size: usize) { let left = self.width.saturating_sub((super::font::width(text) as usize + 6) * size); self.label(text, size, left, 2 * size) }
    /// The same at any place.
    pub fn label(&mut self, text: &str, size: usize, left: usize, top: usize) {
        let (w, h) = (super::font::width(text) as usize + 4, 11);
        let mut small = Screen::new(w, h);
        small.text(2, 2, text, rgb(255, 255, 255));
        for y in 0..h * size { for x in 0..w * size { self.set((left + x) as i32, (top + y) as i32, small.pixels[y / size * w + x / size]); } }
    }
    pub fn copy_555(&mut self, frame: &[u16], width: usize) { self.set_width(width); for (to, from) in self.pixels.iter_mut().zip(frame) { *to = from_555(*from) } }
    /// As `copy_555`, for a picture that is `height` lines high: one that is finer than the game's own.
    pub fn copy_fine_555(&mut self, frame: &[u16], width: usize, height: usize) {
        self.height = height;
        self.width = width;
        self.pixels.resize(width * height, 0);
        for (to, from) in self.pixels.iter_mut().zip(frame) { *to = from_555(*from) }
    }
    pub fn copy_565(&mut self, frame: &[u16], width: usize) { self.set_width(width); for (to, from) in self.pixels.iter_mut().zip(frame) { *to = from_565(*from) } }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scale {
    /// As large as fits, with the right shape. A picture within 2 percent of the display's shape fills it.
    #[default] Fit,
    /// Whole multiples only: every pixel the same size, with a wider border.
    Integer,
    /// Fill the display and ignore the shape.
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

pub fn place(display: [f32; 2], game: [f32; 2], scale: Scale) -> Rect {
    let fit = (display[0] / game[0]).min(display[1] / game[1]);
    let [w, h] = match scale {
        Scale::Stretch => display,
        Scale::Fit if (display[0] / display[1] / (game[0] / game[1]) - 1.0).abs() < 0.02 => display,
        Scale::Integer if fit >= 1.0 => game.map(|v| v * fit.floor()),
        _ => game.map(|v| (v * fit).round()),
    };
    Rect { x: ((display[0] - w) / 2.0).floor(), y: ((display[1] - h) / 2.0).floor(), w, h }
}

/// A point on the display as a pixel of the game, for games with a touch screen.
pub fn to_game(at: [f32; 2], place: Rect, game: [f32; 2]) -> Option<[u16; 2]> {
    let (x, y) = ((at[0] - place.x) / place.w, (at[1] - place.y) / place.h);
    ((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)).then(|| [(x * game[0]) as u16, (y * game[1]) as u16])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn colours_reach_full_black_and_white() {
        assert_eq!((from_555(0), from_555(0x7FFF), from_555(0xFFFF)), (rgb(0, 0, 0), rgb(255, 255, 255), rgb(255, 255, 255)));
        assert_eq!((from_555(31), from_555(31 << 5), from_555(31 << 10)), (rgb(255, 0, 0), rgb(0, 255, 0), rgb(0, 0, 255)));
        assert_eq!((from_565(31), from_565(63 << 5), from_565(31 << 11)), (rgb(255, 0, 0), rgb(0, 255, 0), rgb(0, 0, 255)));
        assert_eq!(rgb(1, 2, 3).to_le_bytes(), [1, 2, 3, 255]);
    }
    #[test] fn picture_is_centred_with_the_right_shape() {
        let (display, gba) = ([1920.0, 1080.0], [240.0, 160.0]);
        assert_eq!(place(display, gba, Scale::Fit), Rect { x: 150.0, y: 0.0, w: 1620.0, h: 1080.0 });
        assert_eq!(place(display, gba, Scale::Integer), Rect { x: 240.0, y: 60.0, w: 1440.0, h: 960.0 });
        assert_eq!(place(display, gba, Scale::Stretch), Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 });
        let small = place([120.0, 80.0], gba, Scale::Integer);
        assert_eq!((small.w, small.h), (120.0, 80.0));
    }
    #[test] fn a_widened_picture_fills_the_display() {
        for (display, w) in [([1920.0, 1080.0], 284.0), ([2400.0, 1080.0], 356.0)] {
            assert_eq!(place(display, [w, 160.0], Scale::Fit), Rect { x: 0.0, y: 0.0, w: display[0], h: display[1] });
        }
    }
    #[test] fn a_frame_sets_its_own_width() {
        let mut s = Screen::new(6, 2);
        s.copy_555(&[31; 8], 4);
        assert_eq!((s.width, s.pixels.len(), s.pixels[7]), (4, 8, rgb(255, 0, 0)));
        s.set_width(6);
        assert_eq!((s.pixels.len(), s.pixels[0]), (12, rgb(0, 0, 0)));
    }
    #[test] fn touch_lands_on_the_right_pixel() {
        let r = place([1920.0, 1080.0], [240.0, 160.0], Scale::Fit);
        assert_eq!(to_game([150.0, 0.0], r, [240.0, 160.0]), Some([0, 0]));
        assert_eq!(to_game([1769.0, 1079.0], r, [240.0, 160.0]), Some([239, 159]));
        assert_eq!(to_game([149.0, 5.0], r, [240.0, 160.0]), None);
        assert_eq!(to_game([1770.0, 5.0], r, [240.0, 160.0]), None);
    }
    #[test] fn drawing_outside_is_ignored() {
        let mut s = Screen::new(4, 4);
        s.rect(-2, -2, 4, 4, 7);
        s.set(4, 0, 9); s.set(0, 4, 9);
        assert_eq!(s.pixels.iter().filter(|p| **p == 7).count(), 4);
        assert!(!s.pixels.contains(&9));
    }
}
