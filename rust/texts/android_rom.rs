//! Android frontend for a converted GBA program. Keep the conversion in place when rebuilding.
use crate::base::{saves::Saves, Game, Io, Setup};
use converted::{console, gba::Gba, rom_calls};
use std::{
    sync::{
        mpsc::{sync_channel, Receiver, SyncSender},
        Mutex,
    },
    time::Duration,
};

static ROM: &[u8] = include_bytes!(ROM_PATH);
// Picture and sound use process-wide storage. Never run two consoles at once.
static CONSOLE: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct Frame {
    pixels: Vec<u16>,
    audio: Vec<i16>,
    save: Option<Vec<u8>>,
}

struct Request {
    frame: Frame,
    keys: u16,
    samples: usize,
    width: usize,
}

pub struct MyGame {
    input: Option<SyncSender<Request>>,
    output: Receiver<Frame>,
    frame: Frame,
    pending: Option<Vec<u8>>,
}

// Only the console thread touches renderer globals. Change the stride between frames.
fn viewport(width: usize, gba: &Gba) {
    use console::picture::{self, Around, Way};
    // A 256px text map has only 16 spare pixels. Wrapping those maps
    // duplicates text and sprites. Extend only active 512px tile layers.
    let display = gba.raw(0x0400_0000);
    let mode = display & 7;
    let mut ways = [Way::Empty; 4];
    for (bg, way) in ways.iter_mut().enumerate() {
        if (mode == 0 || mode == 1 && bg < 2) && display & (0x100 << bg) != 0
            && gba.raw(0x0400_0008 + bg as u32 * 2) & 0x4000 != 0 {
            *way = Way::MapOrWhite;
        }
    }
    let side = if ways == [Way::Empty; 4] { 0 } else { (width.clamp(240, picture::MOST) - 240) / 2 };
    unsafe {
        picture::SIDE = side;
        picture::AROUND = (side > 0).then_some(Around {
            ways,
            sprites: true, below: None, end: 160,
        });
    }
}

fn play(input: Receiver<Request>, output: SyncSender<Frame>, save: Vec<u8>) {
    let _guard = CONSOLE.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut request) = input.recv() else {
        return;
    };
    unsafe {
        console::picture::LIKE_MGBA = true;
    }
    // Strict comparisons run without this. Here a missing function is interpreted
    // from the ROM and its address logged, so the game can go on.
    #[cfg(target_os = "android")]
    console::interp::log_with(crate::base::android::log);
    console::interp::set_enabled(true);
    let mut gba = Gba::new(ROM.to_vec(), 0x0800_0000, rom_calls::ported);
    gba.thumb = rom_calls::thumb;
    viewport(request.width, &gba);
    console::run_with_keys(
        &mut gba,
        console::start(ROM),
        &save,
        request.keys,
        Box::new(move |gba, seen| {
            let mut frame = std::mem::take(&mut request.frame);
            frame.pixels.clear();
            frame.pixels.extend_from_slice(seen.picture());
            frame.audio.clear();
            seen.sound(request.samples, &mut frame.audio);
            if std::mem::take(&mut seen.saved) {
                frame.save = Some(seen.save.clone());
            }
            output.send(frame).ok()?;
            // Wait at VBlank during menus and pauses. Closing the channel ends the console.
            request = input.recv().ok()?;
            viewport(request.width, gba);
            Some(request.keys)
        }),
    );
}

impl MyGame {
    fn flush(&mut self, saves: &Saves) -> bool {
        if let Some(data) = &self.pending {
            if saves.write("cartridge", data).is_err() {
                return false;
            }
            self.pending = None;
        }
        true
    }
}

impl Game for MyGame {
    fn setup() -> Setup {
        Setup::gba()
    }

    fn new(saves: &Saves) -> Self {
        let (send, input) = sync_channel(1);
        let (output, receive) = sync_channel(1);
        let save = saves.read("cartridge").unwrap_or_default();
        std::thread::Builder::new()
            .name("gba".into())
            .stack_size(256 << 20)
            .spawn(move || play(input, output, save))
            .expect("GBA thread");
        Self {
            input: Some(send),
            output: receive,
            frame: Frame::default(),
            pending: None,
        }
    }

    fn frame(&mut self, io: &mut Io) {
        let Some(send) = &self.input else {
            io.screen.tag("PORT STOPPED", 1);
            return;
        };
        for _ in 0..io.speed {
            let request = Request {
                frame: std::mem::take(&mut self.frame),
                keys: io.input.held as u16,
                samples: io.samples,
                width: io.wide,
            };
            let next = send
                .send(request)
                .ok()
                .and_then(|_| self.output.recv_timeout(Duration::from_secs(2)).ok());
            let Some(mut frame) = next else {
                self.input = None;
                io.screen.tag("PORT STOPPED", 1);
                return;
            };
            if frame.save.is_some() {
                self.pending = frame.save.take();
            }
            self.frame = frame;
        }
        io.screen.copy_555(&self.frame.pixels, self.frame.pixels.len() / 160);
        io.sound.append(&mut self.frame.audio);
        if !self.flush(io.saves) && io.news.is_empty() {
            io.news.push("SAVE FAILED".into());
        }
    }

    fn pause(&mut self, saves: &Saves) {
        self.flush(saves);
    }
}
