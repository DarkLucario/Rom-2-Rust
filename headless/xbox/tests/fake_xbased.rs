//! A stand-in for xbased.exe: the console's memory at its place, a clock that runs, and the commands that xbox-headless gives. FAKE says what goes wrong.
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn VirtualAlloc(at: *const c_void, size: usize, kind: u32, protect: u32) -> *mut u8;
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let fake = std::env::var("FAKE").unwrap_or_default();
    let count = home.join("starts.txt");
    let starts = fs::read_to_string(&count).map_or(0, |t| t.len()) + 1;
    fs::write(&count, "x".repeat(starts)).unwrap();
    fs::write(home.join("args.txt"), args.join("\n")).unwrap();
    let mut log = fs::File::create(home.join("xbased.log")).unwrap();
    writeln!(log, "said by the game").unwrap();
    if fake == "never" || fake == "second" && starts == 1 {
        std::thread::sleep(Duration::from_secs(60));
    }
    // SAFETY: nothing else in this small program is at that address, or the assertion stops it.
    let ram = unsafe { VirtualAlloc(0x8000_0000usize as *const c_void, 64 << 20, 0x3000, 4) };
    assert_eq!(ram as usize, 0x8000_0000);
    if std::env::var("SDL_AUDIO_DRIVER").unwrap() == "disk" {
        fs::write(std::env::var("SDL_AUDIO_DISK_OUTPUT_FILE").unwrap(), b"abcdefghi").unwrap();
    }
    writeln!(log, "title 1 in push-buffer mode").unwrap();
    let drive = PathBuf::from(args.iter().find_map(|a| a.strip_prefix("hdd=")).unwrap()).join("Partition1");
    fs::write(drive.join("new.txt"), "new").unwrap();
    let (orders, dir) = (std::env::var("XBASED_AUTO_CMD").unwrap(), PathBuf::from(std::env::var("XBASED_AUTO_DIR").unwrap()));
    let (begin, mut seen) = (Instant::now(), 0);
    loop {
        let mut ms = begin.elapsed().as_millis() as u32 + 1;
        match fake.as_str() {
            "hang" => ms = ms.min(300),
            "crash" if ms > 300 => std::process::exit(0xC0000005u32 as i32),
            "over" if ms > 300 => std::process::exit(0),
            "stopped" if ms > 300 && seen < 1 << 30 => {
                writeln!(log, "core: stopped").unwrap();
                seen = 1 << 30;
            }
            "again" if ms > 500 => ms -= 500, // another program of the game: the clock starts again
            _ => {}
        }
        // SAFETY: inside the memory made above.
        unsafe { (ram.add(0x14700) as *mut u32).write_volatile(ms) };
        let text = fs::read_to_string(&orders).unwrap();
        for line in text.get(seen..).unwrap_or_default().lines() {
            writeln!(log, "order {line}").unwrap();
            if let Some(name) = line.strip_prefix("shot ") {
                let mut bmp = vec![0; 54];
                bmp[..2].copy_from_slice(b"BM");
                (bmp[10], bmp[18], bmp[28]) = (54, 2, 32);
                bmp[22..26].copy_from_slice(&(-1i32).to_le_bytes());
                bmp.extend([1, 2, 3, 0, 4, 5, 6, 0]);
                fs::write(dir.join(format!("shot_{name}.bmp")), bmp).unwrap();
            } else if line == "quit" {
                return;
            }
        }
        if seen < 1 << 30 {
            seen = text.len();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
