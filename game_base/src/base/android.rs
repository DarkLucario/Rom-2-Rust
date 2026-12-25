//! The Android app around a [`Machine`]: window, sound output, input events, pause and resume.

use super::{aaudio::Output, clock::Clock, gl::Gl, saves::Saves, sound::Sound, Game, Machine};
use crate::{gamepad::is_controller, gamepad_android};
use android_activity::{input::{InputEvent, MotionAction}, AndroidApp, InputStatus, MainEvent, PollEvent};
use std::{ffi::{c_char, c_int, CString}, sync::atomic::Ordering::Relaxed, time::{Duration, Instant}};

#[link(name = "log")]
extern "C" { fn __android_log_write(level: c_int, tag: *const c_char, text: *const c_char) -> c_int; }
/// Read these on the PC with: adb logcat -s game
pub fn log(text: &str) {
    let text = CString::new(text.replace('\0', "")).unwrap_or_default();
    // SAFETY: both strings end in a zero.
    unsafe { __android_log_write(4, c"game".as_ptr(), text.as_ptr()); }
}

struct Speaker { output: Output, sound: Sound }
impl Speaker {
    fn open(game_rate: u32) -> Option<Self> {
        let output = Output::open().map_err(|e| log(&format!("no sound output: {e}"))).ok()?;
        let sound = Sound::new(game_rate, output.rate, 0.05);
        output.start(sound.queue()).then_some(Self { output, sound })
    }
}

/// How the last seconds went, for the log.
#[derive(Default)]
struct Report { since: Option<Instant>, frames: u32, drawn: u32, between: u32, longest: Duration }

pub fn run<G: Game>(app: AndroidApp) {
    std::panic::set_hook(Box::new(|p| log(&format!("stopped: {p}"))));
    let folder = app.internal_data_path().unwrap_or_default().join("saves");
    let mut m = Machine::<G>::new(Saves::new(folder));
    let (mut gl, mut speaker, mut retry) = (None::<Gl>, None::<Speaker>, Instant::now());
    let (mut resumed, mut quit) = (false, false);
    let (mut clock, begin) = (Clock::new(m.setup.fps), Instant::now());
    let mut report = Report::default();

    while !quit {
        let running = resumed && gl.is_some();
        // In the background: sleep until something happens. In front without a window: look again soon.
        let wait = if running { Some(Duration::ZERO) } else if resumed { Some(Duration::from_millis(100)) } else { None };
        app.poll_events(wait, |event| if let PollEvent::Main(event) = event {
            match event {
                MainEvent::InitWindow { .. } => gl = open_window(&app, &mut m),
                MainEvent::TerminateWindow { .. } => gl = None,
                MainEvent::Resume { .. } => { resumed = true; clock.restart(); report = Report::default(); }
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

        if speaker.as_ref().is_some_and(|s| s.sound.queue().lost.load(Relaxed)) { log("sound output changed"); speaker = None; }
        if speaker.is_none() && Instant::now() >= retry {
            speaker = Speaker::open(m.setup.sample_rate);
            retry = Instant::now() + Duration::from_secs(1);
        }
        if let Some(window) = &mut gl {
            let size = window.measure();
            m.resize(size);
        }
        for _ in 0..clock.frames(begin.elapsed().as_secs_f64()) {
            let start = Instant::now();
            m.smooth = clock.smooth();
            m.frame();
            report.between += m.halfway as u32;
            report.longest = report.longest.max(start.elapsed());
            report.frames += 1;
            if let Some(s) = &mut speaker { s.sound.speed = clock.speed(); s.sound.push(&m.sound) }
        }
        if !gl.as_mut().is_some_and(|w| w.draw(m.picture(clock.part()), m.place, &m.touch)) { gl = open_window(&app, &mut m) }
        report.drawn += 1;

        let since = *report.since.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(5) {
            let s = since.elapsed().as_secs_f64();
            let sound = speaker.as_ref().map_or("off".into(), |s| { let q = s.sound.queue(); format!("{} Hz, {} ready, {} gaps, {} late", s.output.rate, q.len(), q.gaps.load(Relaxed), s.output.late()) });
            log(&format!("{:.2} game frames/s, {:.1} drawn/s on a {:.1} Hz display, {:.1} in between, slowest frame {:.1} ms, sound {sound}", report.frames as f64 / s, report.drawn as f64 / s, clock.display(), report.between as f64 / s, report.longest.as_secs_f64() * 1000.0));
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
