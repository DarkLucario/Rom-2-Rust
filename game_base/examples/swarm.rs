//! Looks for crashes: plays with random buttons and touches, on a random display, and is sent away and started again now and then.
//! `rom2rust.py swarm THIS_FOLDER` runs many of these at once and sums up what they found. One again: swarm SEED FRAMES. The same seed does the same again.
//!
//! Random buttons alone rarely get far. Once the game runs, add under YOUR GAME what takes it to other places: a random level, a random enemy, all items.
use game_base::{base::{saves::Saves, Machine}, game::MyGame};

/// When the game touches memory that is not its own: say where, instead of only ending.
#[cfg(windows)]
mod crash {
    extern "system" { fn GetModuleHandleW(n: usize) -> usize; fn SuspendThread(t: usize) -> u32; fn GetThreadContext(t: usize, c: *mut u8) -> i32; fn AddVectoredExceptionHandler(first: u32, f: unsafe extern "system" fn(*const Both) -> i32) -> usize; }
    #[repr(C)] pub struct Both { record: *const Record, context: *const u8 }
    #[repr(C)] pub struct Record { code: u32, flags: u32, next: usize, at: usize, n: u32, info: [usize; 15] }
    unsafe extern "system" fn tell(e: *const Both) -> i32 {
        let r = &*(*e).record;
        if !matches!(r.code, 0xC0000005 | 0xC00000FD | 0xC000001D | 0xC0000094) { return 0; }
        println!("crash {:x}: {} address {:x}", r.code, if r.info[0] == 1 { "writing" } else { "reading" }, r.info[1]);
        place(r.at, *((*e).context.add(0x98) as *const *const usize));
        std::process::exit(9)
    }
    unsafe fn place(at: usize, sp: *const usize) {
        // Offsets in the program, for: llvm-symbolizer --obj=play.exe. The first is the crash, the others may be the calls that led there.
        let base = GetModuleHandleW(0);
        print!("at {:x}", at.wrapping_sub(base));
        for i in 0..400 { let x = (*sp.add(i)).wrapping_sub(base); if x < 0x800_0000 { print!(" {x:x}"); } }
        println!();
    }
    pub static FRAMES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    /// When a frame takes eight seconds: say where the game is.
    /// The same when all of it takes more than `most` seconds.
    pub fn waits(thread: usize, most: u64) {
        let begin = std::time::Instant::now();
        std::thread::spawn(move || loop {
            let before = FRAMES.load(std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_secs(6));
            if begin.elapsed().as_secs() < most && FRAMES.load(std::sync::atomic::Ordering::Relaxed) != before { continue; }
            unsafe {
                #[repr(align(16))] struct Context([u8; 1232]);
                let mut c = Context([0; 1232]);
                c.0[0x30..0x34].copy_from_slice(&0x10000Bu32.to_le_bytes());
                SuspendThread(thread);
                GetThreadContext(thread, c.0.as_mut_ptr());
                println!("the game hangs or is slow after frame {before}");
                place(*(c.0.as_ptr().add(0xF8) as *const usize), *(c.0.as_ptr().add(0x98) as *const *const usize));
                std::process::exit(8)
            }
        });
    }
    pub fn watch() { unsafe { AddVectoredExceptionHandler(1, tell); } }
}

fn main() {
    #[cfg(windows)] crash::watch();
    let a: Vec<u64> = std::env::args().skip(1).map(|x| x.parse().expect("swarm SEED FRAMES")).collect();
    let (seed, frames) = (a[0] as u32, a[1] as u32);
    let game = std::thread::Builder::new().stack_size(64 << 20).spawn(move || play(seed, frames)).unwrap();
    #[cfg(windows)] crash::waits(std::os::windows::io::AsRawHandle::as_raw_handle(&game) as usize, 30);
    if game.join().is_err() { std::process::exit(7) }  // the panic has already been written
}

fn play(seed: u32, frames: u32) {
    let mut x = seed.wrapping_mul(2654435761) | 1;
    let mut dice = move |n: u32| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x % n };
    let folder = std::env::temp_dir().join(format!("rom2rust-swarm-{}-{seed}", std::process::id()));
    let new = |display| { let mut m = Machine::<MyGame>::new(Saves::new(folder.clone())); m.resize(display); m };
    let displays = [[1920.0, 1080.0], [1440.0, 1080.0], [2400.0, 1080.0], [1080.0, 1920.0]];
    let mut display = displays[dice(4) as usize];
    let mut m = new(display);
    // Android's numbers: the cross, A B X Y, L R, START SELECT
    let keys = [19, 20, 21, 22, 96, 97, 99, 100, 102, 103, 108, 109];
    let (mut key, mut until) = (None, 0);
    for f in 1..=frames {
        #[cfg(windows)] crash::FRAMES.store(f, std::sync::atomic::Ordering::Relaxed);
        if f >= until {
            // Letting go in between, because games look for new presses.
            if let Some(k) = key.take() { m.pads.key(1, k, false); until = f + 1 + dice(6); }
            else { let k = keys[if dice(2) == 0 { dice(4) } else { 4 + dice(8) } as usize]; m.pads.key(1, k, true); key = Some(k); until = f + 2 + dice(if k < 23 { 60 } else { 6 }); }
        }
        match dice(5000) {
            0 => { display = displays[dice(4) as usize]; println!("{f} to a display of {display:?}"); m.resize(display); }
            1 => { println!("{f} to the background and back"); m.pause(); key = None; }
            2 => { println!("{f} to a new start with its saves"); m.pause(); drop(m); m = new(display); key = None; }
            _ => {}
        }
        // YOUR GAME: now and then, go somewhere else. Print it as "FRAME to PLACE", so that the summary can say what came before a crash.
        m.frame();
        assert_eq!(m.screen.pixels.len(), m.screen.width * m.screen.height, "the picture has another size than it says");
    }
    drop(m);
    let _ = std::fs::remove_dir_all(&folder);
    println!("{frames} frames");
}
