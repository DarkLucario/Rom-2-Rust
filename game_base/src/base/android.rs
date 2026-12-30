//! The Android app around a [`Machine`]: window, sound output, input events, pause and resume.

use super::{aaudio::Output, clock::Clock, gl::{Drawn, Gl}, saves::Saves, sound::{Player, Queue, Sound}, Game, Machine};
use crate::{gamepad::is_controller, gamepad_android};
use android_activity::{input::{InputEvent, MotionAction}, AndroidApp, InputStatus, MainEvent, PollEvent};
use std::{ffi::{c_char, c_int, c_long, c_void, CString}, sync::{atomic::{AtomicI64, Ordering::Relaxed}, Arc}, time::{Duration, Instant}};

#[link(name = "log")]
extern "C" { fn __android_log_write(level: c_int, tag: *const c_char, text: *const c_char) -> c_int; }
/// Read these on the PC with: adb logcat -s game
pub fn log(text: &str) {
    let text = CString::new(text.replace('\0', "")).unwrap_or_default();
    // SAFETY: both strings end in a zero.
    unsafe { __android_log_write(4, c"game".as_ptr(), text.as_ptr()); }
}

#[link(name = "android")]
extern "C" {
    fn AChoreographer_getInstance() -> *mut c_void;
    fn AChoreographer_postFrameCallback(c: *mut c_void, f: extern "C" fn(c_long, *mut c_void), user: *mut c_void);
}
/// When the display's refresh began that we were woken for, in nanoseconds. 0: not yet.
static REFRESH: AtomicI64 = AtomicI64::new(0);
extern "C" fn refresh(at: c_long, _: *mut c_void) { REFRESH.store(at as i64, Relaxed) }
/// Android calls `refresh` at the display's next one, while this thread waits for events.
/// SAFETY: only on the thread that called `AChoreographer_getInstance`.
unsafe fn wake_me(display: *mut c_void) { AChoreographer_postFrameCallback(display, refresh, std::ptr::null_mut()) }

/// The game makes its sound by itself, on a thread of its own, or together with its pictures.
enum Source { Apart(#[allow(dead_code)] Player), Frames(Sound) }
struct Speaker { output: Output, queue: Arc<Queue>, source: Source }
impl Speaker {
    fn open<G: Game>(m: &Machine<G>) -> Option<Self> {
        let output = Output::open().map_err(|e| log(&format!("no sound output: {e}"))).ok()?;
        let music = G::music();
        // The device takes `burst` at once, and after that there must be enough until the thread has made more.
        let ready = if music.is_some() { (output.burst as f64 / output.rate as f64 + 0.025).max(0.04) } else { (output.burst as f64 * 2.0 / output.rate as f64 + 0.045).max(0.125) };
        let sound = Sound::new(m.setup.sample_rate, output.rate, ready);
        let queue = sound.queue();
        if !output.start(queue.clone()) { return None }
        let rate = output.rate;
        log(&format!("sound: {rate} Hz, {} at once, {:.0} ms ready", output.burst, ready * 1000.0));
        Some(Self { output, queue, source: match music { Some(make) => Source::Apart(Player::start(sound, rate, m.say.clone(), make)), None => Source::Frames(sound) } })
    }
}

/// How the last seconds went, for the log.
#[derive(Default)]
struct Report { since: Option<Instant>, frames: u32, drawn: u32, same: u32, missed: u32, again: u32, between: u32, longest: Duration }

pub fn run<G: Game>(app: AndroidApp) {
    std::panic::set_hook(Box::new(|p| log(&format!("stopped: {p}"))));
    let folder = app.internal_data_path().unwrap_or_default().join("saves");
    let mut m = Machine::<G>::new(Saves::new(folder));
    let (mut gl, mut speaker, mut retry) = (None::<Gl>, None::<Speaker>, Instant::now());
    let (mut resumed, mut quit) = (false, false);
    let (mut clock, mut last) = (Clock::new(m.setup.fps), 0i64);
    // SAFETY: this thread has a looper: `AndroidApp` waits for its events with it.
    let (display, mut booked) = (unsafe { AChoreographer_getInstance() }, false);
    let mut report = Report::default();

    while !quit {
        let running = resumed && gl.is_some();
        // In front: sleep until the display's next refresh. In the background: until something happens. The 100 ms are for a window that does not come.
        if running && !booked { unsafe { wake_me(display) } booked = true; }
        let wait = if resumed { Some(Duration::from_millis(100)) } else { None };
        app.poll_events(wait, |event| if let PollEvent::Main(event) = event {
            match event {
                MainEvent::InitWindow { .. } => gl = open_window(&app, &mut m),
                MainEvent::TerminateWindow { .. } => gl = None,
                MainEvent::Resume { .. } => { resumed = true; clock.restart(); last = 0; report = Report::default(); }
                MainEvent::Pause => { resumed = false; speaker = None; m.pause(); }
                // Android does not send the missing key-up events, nor say that a pad was unplugged.
                MainEvent::LostFocus | MainEvent::ConfigChanged { .. } => m.release_all(),
                MainEvent::Destroy => quit = true,
                _ => {}
            }
        });
        read_input(&app, &mut m);
        if resumed && gl.is_none() { gl = open_window(&app, &mut m) }
        if !(resumed && gl.is_some()) { continue }

        if speaker.as_ref().is_some_and(|s| s.queue.lost.load(Relaxed)) { log("sound output changed"); speaker = None; }
        if speaker.is_none() && Instant::now() >= retry {
            speaker = Speaker::open(&m);
            retry = Instant::now() + Duration::from_secs(1);
        }
        m.apart = matches!(&speaker, Some(Speaker { source: Source::Apart(_), .. }));
        let now = REFRESH.swap(0, Relaxed);
        if now == 0 { continue }
        // Ask for the next one first, so that a long frame does not miss it.
        unsafe { wake_me(display) }
        if clock.again(now as f64 * 1e-9) { report.again += 1; continue }
        if last > 0 && clock.display() > 0.0 { report.missed += (((now - last) as f64 * 1e-9 * clock.display()).round() as u32).saturating_sub(1); }
        last = now;
        if let Some(window) = &mut gl {
            let size = window.measure();
            m.resize(size);
        }
        for _ in 0..clock.frames(now as f64 * 1e-9) {
            let start = Instant::now();
            m.smooth = clock.smooth();
            m.frame();
            report.between += m.halfway as u32;
            report.longest = report.longest.max(start.elapsed());
            report.frames += 1;
            if let Some(Speaker { source: Source::Frames(s), .. }) = &mut speaker { s.speed = clock.speed(); s.push_frame(&m.sound) }
        }
        match gl.as_mut().map(|w| w.draw(m.picture(clock.part()), m.place, &m.touch, m.filter)) {
            Some(Drawn::New) => report.drawn += 1,
            Some(Drawn::Same) => report.same += 1,
            _ => gl = open_window(&app, &mut m),
        }

        let since = *report.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(5) {
            let s = since.elapsed().as_secs_f64();
            let sound = speaker.as_ref().map_or("off".into(), |s| { let q = &s.queue; format!("{} Hz, {} ready, {} gaps, {} late", s.output.rate, q.len(), q.gaps.load(Relaxed), s.output.late()) });
            log(&format!("{:.2} steps/s, {:.1} drawn/s and {:.1} the same on a {:.1} Hz display, {} missed, {} told twice, {:.1} in between, slowest frame {:.1} ms, sound {sound}", report.frames as f64 / s, report.drawn as f64 / s, report.same as f64 / s, clock.display(), report.missed, report.again, report.between as f64 / s, report.longest.as_secs_f64() * 1000.0));
            report = Report { since: Some(Instant::now()), ..Report::default() };
        }
    }
}

fn open_window<G: Game>(app: &AndroidApp, m: &mut Machine<G>) -> Option<Gl> {
    let window = app.native_window()?;
    // SAFETY: Android keeps the window until TerminateWindow has been handled, and `gl` is dropped there.
    match unsafe { Gl::new(window.ptr().as_ptr().cast(), &m.screen) } {
        Ok(gl) => { m.resize(gl.size); log(&format!("display {} x {}", gl.size[0], gl.size[1])); Some(gl) }
        Err(problem) => { log(&format!("no picture: {problem}")); None }
    }
}

fn read_input<G: Game>(app: &AndroidApp, m: &mut Machine<G>) {
    let Ok(mut events) = app.input_events_iter() else { return };
    while events.next(|event| {
        if let InputEvent::MotionEvent(e) = event {
            if !is_controller(u32::from(e.source()) as i32) && e.pointer_count() > 0 {
                let p = e.pointer_at_index(e.pointer_index().min(e.pointer_count() - 1));
                match e.action() {
                    MotionAction::Down | MotionAction::PointerDown => m.touch.down(p.pointer_id(), [p.x(), p.y()]),
                    MotionAction::Up | MotionAction::PointerUp => m.touch.up(p.pointer_id()),
                    MotionAction::Move => for p in e.pointers() { m.touch.moved(p.pointer_id(), [p.x(), p.y()]) },
                    MotionAction::Cancel => m.touch.release_all(),
                    _ => return InputStatus::Unhandled,
                }
                return InputStatus::Handled;
            }
        }
        gamepad_android::feed(&mut m.pads, event)
    }) {}
}
