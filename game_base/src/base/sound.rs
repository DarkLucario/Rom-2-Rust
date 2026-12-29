//! Sound without crackling. The game writes at its own rate; the device reads at another, on another thread.
//!
//! Best is a [`Player`]: a thread of its own makes the sound, and only as much as the device has played. Then the pictures have no influence on it at all,
//! and nothing is ever stretched.
//!
//! A game that makes its sound together with its pictures has two clocks that never agree exactly. So [`Sound::push`] stretches the sound by up to one percent (too little to
//! hear) to keep the queue at its target length. An empty queue fades out and refills instead of clicking.

use std::{sync::{atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*}, Arc}, thread::JoinHandle, time::Duration};

/// Lock-free queue of stereo frames: one writer (the game), one reader (the device).
pub struct Queue {
    slots: Vec<AtomicU32>, read: AtomicUsize, write: AtomicUsize, target: usize,
    fade: AtomicUsize, playing: AtomicBool, last: AtomicU32,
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
            fade: 0.into(), playing: false.into(), last: 0.into(), gaps: 0.into(), lost: false.into() })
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
        let mut fade = self.fade.load(Relaxed);
        let mut last = unpack(self.last.load(Relaxed));
        for frame in out.chunks_exact_mut(2) {
            if playing && have == 0 { playing = false; fade = 128; self.gaps.fetch_add(1, Relaxed); }
            if playing {
                last = unpack(self.slots[r & (self.slots.len() - 1)].load(Relaxed));
                r = r.wrapping_add(1);
                if fade > 0 {
                    last = last.map(|v| (v as i32 * (128 - fade as i32) / 128) as i16);
                    fade -= 1;
                }
                have -= 1;
            } else { last = last.map(|v| (v as i32 * 250 / 256) as i16) }
            frame.copy_from_slice(&last);
        }
        self.read.store(r, Release);
        self.fade.store(fade, Relaxed);
        self.playing.store(playing, Relaxed);
        self.last.store(pack(last), Relaxed);
    }
}

pub struct Sound {
    queue: Arc<Queue>, step: f64, at: f64, past: [[i16; 2]; 4],
    /// How fast the game runs compared with its own speed: [`super::clock::Clock::speed`]. A game that follows the display makes
    /// up to 1.5 percent less or more sound than the device plays, which is more than the stretching below makes up for.
    pub speed: f64,
    /// What is still wrong with the speed, found out from the queue getting longer or shorter: up to 3 percent.
    learned: f64,
}

impl Sound {
    /// `latency` in seconds is how much sound to keep ready. 0.05 is a good start.
    pub fn new(game_rate: u32, device_rate: u32, latency: f64) -> Self {
        Self { queue: Queue::new((device_rate as f64 * latency) as usize), step: game_rate as f64 / device_rate as f64, at: 0.0, past: [[0; 2]; 4], speed: 1.0, learned: 0.0 }
    }
    pub fn queue(&self) -> Arc<Queue> { self.queue.clone() }
    /// Add what the game made this frame: left, right, left, right.
    pub fn push(&mut self, samples: &[i16]) {
        let target = self.queue.target as f64;
        let off = ((self.queue.len() as f64 - target) / target).clamp(-1.0, 1.0);
        // Around 60 times a second. A wrong speed is made up for within a few seconds, and too slowly to be heard as a change of pitch.
        self.learned = (self.learned + off * 1e-5).clamp(-0.03, 0.03);
        self.add(samples, self.step * self.speed * (1.0 + off * 0.01 + self.learned));
    }
    /// A slow frame producer can fall further behind than clock drift correction covers.
    /// Extend a low queue with a phase-matched overlap inside this frame. Both
    /// channels use the same splice and the original sample rate is preserved.
    pub fn push_frame(&mut self, samples: &[i16]) {
        let frames = samples.len() / 2;
        if frames < 256 || !self.queue.playing.load(Relaxed)
            || self.queue.len() * 4 >= self.queue.target * 3 {
            return self.push(samples);
        }
        let mid = frames / 2;
        let overlap = frames / 6;
        let lag = (frames / 3..=frames / 2).min_by_key(|&lag| {
            (0..overlap * 2).step_by(3).map(|j| {
                let i = mid * 2 + j;
                (samples[i] as i64 - samples[i - lag * 2] as i64).pow(2)
            }).sum::<i64>()
        }).unwrap();
        let mut extended = Vec::with_capacity(samples.len() + lag * 2);
        extended.extend_from_slice(&samples[..mid * 2]);
        for j in 0..overlap * 2 {
            let i = mid * 2 + j;
            let weight = (j / 2) as i64;
            extended.push(((samples[i] as i64 * (overlap as i64 - weight)
                + samples[i - 2 * lag] as i64 * weight) / overlap as i64) as i16);
        }
        extended.extend_from_slice(&samples[(mid + overlap - lag) * 2..]);
        self.push(&extended);
    }
    /// The same without stretching anything: the pitch is always exactly right.
    pub fn exact(&mut self, samples: &[i16]) { self.add(samples, self.step) }
    fn add(&mut self, samples: &[i16], step: f64) {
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
/// What a [`Player`] has to know while it runs.
pub struct Say { /** In tenths. */ pub volume: AtomicU32, /** Silence, and the music waits. */ pub hush: AtomicBool }
impl Default for Say { fn default() -> Self { Self { volume: 10.into(), hush: false.into() } } }

/// Makes the sound on a thread of its own. Ends when it is dropped.
pub struct Player { stop: Arc<AtomicBool>, thread: Option<JoinHandle<()>> }
impl Player {
    /// `make` adds the game's next piece of sound: left, right, left, right.
    pub fn start(mut sound: Sound, device_rate: u32, say: Arc<Say>, make: fn(&mut Vec<i16>)) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ends = stop.clone();
        let thread = std::thread::Builder::new().name("sound".into()).spawn(move || {
            #[cfg(target_os = "android")]
            {
                extern "C" { fn setpriority(which: i32, who: u32, nice: i32) -> i32; }
                // SAFETY: a plain call for this thread. -16 is what Android gives its own sound threads; without it everything works too.
                unsafe { setpriority(0, 0, -16); }
            }
            let mut piece = vec![];
            while !ends.load(Relaxed) {
                sound.refill(&say, make, &mut piece);
                let more = sound.queue.len().saturating_sub(sound.queue.target);
                std::thread::park_timeout(Duration::from_secs_f64(more as f64 / device_rate as f64 + 0.0005));
            }
        }).ok();
        Self { stop, thread }
    }
}
impl Drop for Player {
    fn drop(&mut self) { self.stop.store(true, Relaxed); if let Some(t) = self.thread.take() { t.thread().unpark(); let _ = t.join(); } }
}
impl Sound {
    /// Until enough is ready again.
    fn refill(&mut self, say: &Say, make: fn(&mut Vec<i16>), piece: &mut Vec<i16>) {
        while self.queue.len() < self.queue.target {
            piece.clear();
            let volume = say.volume.load(Relaxed) as i32;
            if !say.hush.load(Relaxed) { make(piece); }
            if piece.is_empty() { piece.resize(1024, 0); }
            if volume < 10 { for s in piece.iter_mut() { *s = (*s as i32 * volume / 10) as i16; } }
            self.exact(piece);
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
    fn minute_at(speed: f64, drift: f64, stall_at: Option<usize>) -> (u32, Vec<i16>) { minute_told(speed, speed, drift, stall_at) }
    fn minute_told(speed: f64, told: f64, drift: f64, stall_at: Option<usize>) -> (u32, Vec<i16>) {
        let (fps, rate) = (59.7275 * speed, 32768.0 * speed);
        let mut s = Sound::new(32768, 48000, 0.05);
        s.speed = told;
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
    /// The display was measured almost 1 percent too fast or too slow, and that value was kept.
    #[test] fn a_wrong_speed_is_learned() {
        for wrong in [0.991, 1.009] {
            let (gaps, heard) = minute_told(0.988, 0.988 * wrong, 1.0, None);
            assert_eq!(gaps, 0, "{wrong}");
            assert!(biggest_jump(&heard) < 600, "click at {wrong}");
        }
    }
    #[test] fn slow_frames_with_large_android_bursts() {
        let mut s = Sound::new(32768, 48000, 0.126);
        let q = s.queue();
        let mut block = [0; 3848];
        let mut due = 0;
        for _ in 0..1000 {
            s.push_frame(&[4000; 1098]);
            due += 960; // 50 frames per second, with 59.7 fps worth of samples required
            if due >= 1924 { q.fill(&mut block); due -= 1924; }
        }
        assert_eq!(q.gaps.load(Relaxed), 0);
        assert_eq!(block[0], 4000);
    }
    #[test] fn a_stall_fades_out_and_comes_back() {
        let (gaps, heard) = minute(1.0, Some(600));
        assert_eq!(gaps, 1);
        assert!(heard[heard.len() - 9600..].iter().any(|v| *v > 7000));
    }
    /// Whatever the pictures do: a tone keeps its pitch exactly, nothing is missing, and no more is made than was played.
    #[test] fn a_player_has_an_exact_pitch() {
        static AT: AtomicU32 = AtomicU32::new(0);
        fn make(out: &mut Vec<i16>) { for _ in 0..549 { let i = AT.fetch_add(1, Relaxed); let v = ((i as f64 * 440.0 / 32768.0 * std::f64::consts::TAU).sin() * 8000.0) as i16; out.extend([v, -v]); } }
        let (mut s, say, mut piece) = (Sound::new(32768, 48000, 0.045), Say::default(), vec![]);
        let q = s.queue();
        let mut heard = vec![];
        s.refill(&say, make, &mut piece);
        // The device takes large pieces, and the thread comes up to 20 milliseconds late.
        for i in 0..3000 { let mut out = [0; 960 * 2]; q.fill(&mut out); heard.extend(out); if i % 7 != 3 { s.refill(&say, make, &mut piece); } }
        assert_eq!(q.gaps.load(Relaxed), 0);
        let left: Vec<f64> = heard.chunks_exact(2).map(|f| f[0] as f64).collect();
        let wrong = left.iter().enumerate().skip(100).map(|(i, v)| (v - (((i as f64) * 440.0 / 48000.0 - 440.0 / 32768.0 * 2.0) * std::f64::consts::TAU).sin() * 8000.0).abs()).fold(0.0, f64::max);
        assert!(wrong < 60.0, "off by {wrong} after a minute");
        assert!((AT.load(Relaxed) as f64 / 32768.0 - 60.0).abs() < 0.1);
        say.hush.store(true, Relaxed);
        let before = AT.load(Relaxed);
        for _ in 0..50 { q.fill(&mut [0; 960]); s.refill(&say, make, &mut piece); }
        assert_eq!(AT.load(Relaxed), before, "the music waits while the menu is open");
    }
    #[test] fn a_full_queue_does_not_grow_or_block() {
        let mut s = Sound::new(48000, 48000, 0.01);
        s.push(&vec![1; 200_000]);
        assert_eq!(s.queue().len(), s.queue().slots.len());
    }
    #[test] fn loud_sound_is_limited_not_wrapped() { assert_eq!((curve([-32768.0, 32767.0, 32767.0, -32768.0], 0.5), curve([32767.0, -32768.0, -32768.0, 32767.0], 0.5)), (32767, -32768)) }
}
