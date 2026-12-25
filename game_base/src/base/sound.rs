//! Sound without crackling. The game writes at its own rate; the device reads at another, on another thread.
//!
//! The two clocks never agree exactly, so [`Sound::push`] stretches the sound by up to half a percent (too little to
//! hear) to keep the queue at its target length. An empty queue fades out and refills instead of clicking.

use std::sync::{atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*}, Arc};

/// Lock-free queue of stereo frames: one writer (the game), one reader (the device).
pub struct Queue {
    slots: Vec<AtomicU32>, read: AtomicUsize, write: AtomicUsize, target: usize,
    playing: AtomicBool, last: AtomicU32,
    /// Times the device ran out of sound. Each one can be heard.
    pub gaps: AtomicU32,
    /// Set when the device went away, for example when headphones are unplugged.
    pub lost: AtomicBool,
}
fn pack(s: [i16; 2]) -> u32 { s[0] as u16 as u32 | (s[1] as u16 as u32) << 16 }
fn unpack(v: u32) -> [i16; 2] { [v as i16, (v >> 16) as i16] }

impl Queue {
    pub fn new(target: usize) -> Arc<Self> {
        Arc::new(Self { slots: (0..(target * 4).next_power_of_two()).map(|_| AtomicU32::new(0)).collect(), read: 0.into(), write: 0.into(), target,
            playing: false.into(), last: 0.into(), gaps: 0.into(), lost: false.into() })
    }
    pub fn len(&self) -> usize { self.write.load(Acquire).wrapping_sub(self.read.load(Acquire)) }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
    fn put(&self, s: [i16; 2]) {
        let w = self.write.load(Relaxed);
        if w.wrapping_sub(self.read.load(Acquire)) == self.slots.len() { return } // full: the device has stopped reading
        self.slots[w & (self.slots.len() - 1)].store(pack(s), Relaxed);
        self.write.store(w.wrapping_add(1), Release);
    }
    /// Called by the device. `out` is left, right, left, right. Never waits and never allocates.
    pub fn fill(&self, out: &mut [i16]) {
        let mut r = self.read.load(Relaxed);
        let end = self.write.load(Acquire);
        let mut have = end.wrapping_sub(r);
        let mut playing = self.playing.load(Relaxed) || have >= self.target;
        let mut last = unpack(self.last.load(Relaxed));
        for frame in out.chunks_exact_mut(2) {
            if playing && have == 0 { playing = false; self.gaps.fetch_add(1, Relaxed); }
            if playing {
                last = unpack(self.slots[r & (self.slots.len() - 1)].load(Relaxed));
                r = r.wrapping_add(1);
                have -= 1;
            } else { last = last.map(|v| (v as i32 * 250 / 256) as i16) }
            frame.copy_from_slice(&last);
        }
        self.read.store(r, Release);
        self.playing.store(playing, Relaxed);
        self.last.store(pack(last), Relaxed);
    }
}

pub struct Sound {
    queue: Arc<Queue>, step: f64, at: f64, past: [[i16; 2]; 4],
    /// How fast the game runs compared with its own speed: [`super::clock::Clock::speed`]. A game that follows the display makes
    /// up to 1.5 percent less or more sound than the device plays, which is more than the stretching below makes up for.
    pub speed: f64,
}

impl Sound {
    /// `latency` in seconds is how much sound to keep ready. 0.05 is a good start.
    pub fn new(game_rate: u32, device_rate: u32, latency: f64) -> Self {
        Self { queue: Queue::new((device_rate as f64 * latency) as usize), step: game_rate as f64 / device_rate as f64, at: 0.0, past: [[0; 2]; 4], speed: 1.0 }
    }
    pub fn queue(&self) -> Arc<Queue> { self.queue.clone() }
    /// Add what the game made this frame: left, right, left, right.
    pub fn push(&mut self, samples: &[i16]) {
        let target = self.queue.target as f64;
        let off = ((self.queue.len() as f64 - target) / target).clamp(-1.0, 1.0);
        let step = self.step * self.speed * (1.0 + off * 0.005);
        for s in samples.chunks_exact(2) {
            self.past = [self.past[1], self.past[2], self.past[3], [s[0], s[1]]];
            while self.at < 1.0 {
                let p = &self.past;
                self.queue.put([0, 1].map(|c| curve([p[0][c], p[1][c], p[2][c], p[3][c]].map(f64::from), self.at)));
                self.at += step;
            }
            self.at -= 1.0;
        }
    }
}
/// A smooth curve through four samples, between the middle two.
fn curve(p: [f64; 4], t: f64) -> i16 {
    let a = (p[3] - p[0]) / 2.0 + (p[1] - p[2]) * 1.5;
    let b = p[0] - p[1] * 2.5 + p[2] * 2.0 - p[3] / 2.0;
    let c = (p[2] - p[0]) / 2.0;
    (((a * t + b) * t + c) * t + p[1]).round().clamp(-32768.0, 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    /// One minute of a device that runs `drift` faster than it says, reading 192 frames at a time.
    fn minute(drift: f64, stall_at: Option<usize>) -> (u32, Vec<i16>) { minute_at(1.0, drift, stall_at) }
    /// The same with a game that runs at `speed` to follow the display.
    fn minute_at(speed: f64, drift: f64, stall_at: Option<usize>) -> (u32, Vec<i16>) {
        let (fps, rate) = (59.7275 * speed, 32768.0 * speed);
        let mut s = Sound::new(32768, 48000, 0.05);
        s.speed = speed;
        let q = s.queue();
        let (mut made, mut read, mut heard) = (0.0f64, 0.0f64, vec![]);
        let mut phase = 0u64;
        for f in 0..(60.0 * fps) as usize {
            let stalled = stall_at.is_some_and(|at| (at..at + 12).contains(&f));
            if !stalled {
                made += rate / fps;
                let n = made as usize; made -= n as f64;
                let samples: Vec<i16> = (0..n).flat_map(|_| { phase += 1; let v = ((phase as f64 * 440.0 / rate * std::f64::consts::TAU).sin() * 8000.0) as i16; [v, -v] }).collect();
                s.push(&samples);
            }
            read += 48000.0 * drift / fps;
            while read >= 192.0 { read -= 192.0; let mut out = [0; 384]; q.fill(&mut out); heard.extend(out); }
        }
        (q.gaps.load(Relaxed), heard)
    }
    fn biggest_jump(heard: &[i16]) -> i32 { heard.chunks_exact(2).zip(heard[2..].chunks_exact(2)).map(|(a, b)| (a[0] as i32 - b[0] as i32).abs()).max().unwrap() }

    #[test] fn a_minute_has_no_gaps_even_when_the_clocks_differ() {
        for drift in [0.997, 0.999, 1.0, 1.001, 1.003] {
            let (gaps, heard) = minute(drift, None);
            assert_eq!(gaps, 0, "{drift}");
            assert!(biggest_jump(&heard) < 600, "click at {drift}"); // a 440 Hz tone at this volume moves 461 at most
            assert!(heard.chunks_exact(2).all(|f| (f[0] as i32 + f[1] as i32).abs() <= 2), "left and right mixed up");
        }
    }
    /// A game of 59.73 frames runs at 59.0 on a display of 118 Hz: 1.2 percent less sound than the device plays.
    #[test] fn a_game_that_follows_the_display_has_no_gaps() {
        for speed in [59.0 / 59.7275, 60.0 / 59.7275, 0.985, 1.015] {
            for drift in [0.997, 1.0, 1.003] {
                let (gaps, heard) = minute_at(speed, drift, None);
                assert_eq!(gaps, 0, "speed {speed}, drift {drift}");
                assert!(biggest_jump(&heard) < 600, "click at speed {speed}, drift {drift}");
            }
        }
    }
    #[test] fn a_stall_fades_out_and_comes_back() {
        let (gaps, heard) = minute(1.0, Some(600));
        assert_eq!(gaps, 1);
        assert!(heard[heard.len() - 9600..].iter().any(|v| *v > 7000));
    }
    #[test] fn a_full_queue_does_not_grow_or_block() {
        let mut s = Sound::new(48000, 48000, 0.01);
        s.push(&vec![1; 200_000]);
        assert_eq!(s.queue().len(), s.queue().slots.len());
    }
    #[test] fn loud_sound_is_limited_not_wrapped() { assert_eq!((curve([-32768.0, 32767.0, 32767.0, -32768.0], 0.5), curve([32767.0, -32768.0, -32768.0, 32767.0], 0.5)), (32767, -32768)) }
}
