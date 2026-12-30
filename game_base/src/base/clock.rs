//! Runs the game at its own speed on any display: 60, 90, 120 or 144 Hz.

///
/// The time between two refreshes is measured, because `seconds` never comes exactly on time. When the display's rate is almost a multiple
/// of the game's (120 Hz and 59.73), the game follows the display, up to 1.5 percent faster or slower. So every picture is shown equally long.
pub struct Clock { game: f64, fps: f64, last: Option<f64>, due: f64, hz: f64, real: f64, rest: f64, waits: Vec<f64> }
impl Clock {
    pub fn new(fps: f64) -> Self { Self { game: fps, fps, last: None, due: 0.0, hz: 0.0, real: 0.0, rest: 0.0, waits: vec![] } }
    /// How many game frames to run now. After a long stall the missing time is dropped, not rushed through.
    pub fn frames(&mut self, seconds: f64) -> u32 {
        if self.again(seconds) { return 0 }
        let mut passed = self.last.replace(seconds).map_or(0.0, |l| (seconds - l).max(0.0));
        if passed > 0.0 { self.measure(passed) }
        if self.hz > 0.0 {
            // Whole refreshes. What one came too early the next comes too late, so the rest is kept, and forgotten slowly.
            let all = passed * self.hz + self.rest;
            self.rest = (all - all.round()) * 0.9;
            passed = all.round().max(0.0) / self.hz;
        }
        self.due += passed * self.fps;
        // Following the display: a frame begins exactly with a refresh, so the parts are always the same.
        if self.hz > 0.0 && self.fps != self.game { let times = (self.hz / self.fps).round(); self.due = (self.due * times).round() / times }
        if self.due > 4.0 { self.due = 1.0 }
        let n = (self.due + 1e-6).floor();
        self.due = (self.due - n).max(0.0);
        n as u32
    }
    /// The same refresh a second time: nothing to do, and no time has passed. Android does that now and then.
    pub fn again(&self, seconds: f64) -> bool { self.hz > 0.0 && self.last.is_some_and(|l| seconds >= l && (seconds - l) * self.hz < 0.5) }
    fn measure(&mut self, passed: f64) {
        self.waits.push(passed);
        if self.waits.len() < 120 { return }
        // Most waits are one refresh long, some a little less or more, a few are two or more. The middle half tells which are which, all of them together give the rate.
        self.waits.sort_by(f64::total_cmp);
        let one = self.waits[30..90].iter().sum::<f64>() / 60.0;
        let refreshes: f64 = self.waits.iter().map(|w| if *w < one * 0.5 { 0.0 } else if *w < one * 1.75 { 1.0 } else { (w / one).round() }).sum();
        let hz = refreshes / self.waits.iter().sum::<f64>();
        self.waits.clear();
        self.real = if (hz / self.real - 1.0).abs() < 0.01 { self.real + (hz - self.real) * 0.2 } else { hz };
        // Keep the old value while it is right: a change would be seen. The sound gets the exact one, see `speed`.
        if (hz / self.hz - 1.0).abs() < 0.01 { return }
        self.hz = hz;
        // Under load a refresh callback measures the work we did, not the
        // panel. Do not filter subsequent real refreshes against a slow batch.
        if hz < self.game * 0.75 {
            self.hz = 0.0;
            self.fps = self.game;
            self.rest = 0.0;
            return;
        }
        let times = (hz / self.game).round().max(1.0);
        let near = hz / times;
        self.fps = if (near / self.game - 1.0).abs() < 0.015 { near } else { self.game };
    }
    /// The display's refreshes per second, or 0 in the first second.
    pub fn display(&self) -> f64 { self.hz }
    /// How fast the game runs compared with its own speed: 1, or a little more or less while it follows the display.
    pub fn speed(&self) -> f64 { if self.fps != self.game { self.fps * self.real / self.hz / self.game } else { 1.0 } }
    /// Refreshes so fast that there is one between two frames of the game.
    pub fn smooth(&self) -> bool { self.hz > self.game * 1.6 }
    /// How much of the time until the next frame has passed, 0 to 1.
    pub fn part(&self) -> f64 { self.due }
    /// Call when the game was paused, so the pause does not count as time.
    pub fn restart(&mut self) { (self.last, self.rest) = (None, 0.0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn speed_does_not_depend_on_the_display() {
        for hz in [48.0, 60.0, 90.0, 120.0, 144.0] {
            let mut c = Clock::new(59.7275);
            let n: u32 = (0..=(hz * 60.0) as u32).map(|i| c.frames(i as f64 / hz)).sum();
            // 60 seconds of 59.7275, or of the display's own rate when that is close.
            let want = if hz % 60.0 == 0.0 { 3598..=3601 } else { 3582..=3584 };
            assert!(want.contains(&n), "{hz} Hz ran {n}");
        }
    }
    #[test] fn every_picture_is_shown_equally_long() {
        for hz in [118.0, 120.0] {
            let mut c = Clock::new(59.7275);
            let mut runs = vec![];
            for i in 0..2000 {
                let late = [0.0, 0.2, -0.15, 0.3, 0.1][i % 5] / hz; // nothing comes exactly on time
                let n = c.frames(i as f64 / hz + late);
                if i > 400 { runs.push((n, c.part() < 0.45)); }
            }
            assert!(c.smooth());
            assert!((c.speed() - hz / 2.0 / 59.7275).abs() < 1e-3, "{hz} Hz: {}", c.speed());
            for two in runs.windows(2) { assert_eq!((two[0].0 + two[1].0, two[0].1 != two[1].1), (1, true), "{hz} Hz"); }
        }
    }
    #[test] fn a_refresh_that_is_told_twice_counts_once() {
        // Android wakes the app a second time for some refreshes, at once or a part of a refresh later.
        for again in [0.0, 0.05, 0.3, 0.45] {
            let mut c = Clock::new(59.7275);
            let (mut n, mut looks) = (0, 0);
            for i in 0..6000 {
                n += c.frames(i as f64 / 120.0);
                if i % 20 == 7 { n += c.frames((i as f64 + again) / 120.0); looks += 1; }
            }
            assert!(looks == 300 && (c.display() - 120.0).abs() < 1.0, "{again}: {} Hz", c.display());
            assert!((2990..=3002).contains(&n), "{again}: {n} instead of 3000");
        }
    }
    #[test] fn slow_batches_do_not_suppress_normal_refreshes() {
        let mut c = Clock::new(60.);
        for i in 0..=120 { c.frames(i as f64 / 5.); }
        assert_eq!(c.frames(24. + 1. / 60.), 1);
    }
    #[test] fn a_long_stall_is_not_rushed() {
        let mut c = Clock::new(60.0);
        c.frames(0.0);
        assert_eq!(c.frames(5.0), 1);
        c.restart();
        assert_eq!(c.frames(100.0), 0);
    }
}
