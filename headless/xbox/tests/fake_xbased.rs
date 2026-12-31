//! A stand-in for our xbased.exe: it reads the orders and writes the files that xbox-headless waits for. FAKE says what goes wrong.
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let here = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let fake = std::env::var("FAKE").unwrap_or_default();
    let orders = fs::read_to_string(std::env::var("XBASED_SIM").unwrap()).unwrap();
    let folder = |name: &str| PathBuf::from(orders.lines().find_map(|l| l.strip_prefix(name)).unwrap().trim());
    let (home, out) = (folder("home "), folder("out "));
    assert_eq!(std::env::var("SDL_AUDIO_DRIVER").unwrap(), "dummy");
    assert!(std::env::var("XBASED_HLE_VISALL").is_err(), "a setting from outside");
    fs::write(here.join("args.txt"), args.join("\n")).unwrap();
    fs::write(here.join("orders.txt"), orders.lines().skip(2).collect::<Vec<_>>().join("\n")).unwrap();
    fs::write(home.join("xbased.log"), "said by the game\n").unwrap();
    let drive = PathBuf::from(args.iter().find_map(|a| a.strip_prefix("hdd=")).unwrap()).join("Partition1");
    fs::write(drive.join("new.txt"), "new").unwrap();
    fs::write(out.join("sound.raw"), b"abcdefghi").unwrap();
    fs::write(out.join("now"), "30 1 0 \n").unwrap();
    for line in orders.lines() {
        if let Some(n) = line.strip_prefix("shot ") {
            let n: u32 = n.parse().unwrap();
            // nothing on the screen yet, then two pixels
            let picture: &[u8] = if n < 20 { &[0; 8] } else { &[2, 0, 0, 0, 1, 0, 0, 0, 3, 2, 1, 6, 5, 4] };
            fs::write(out.join(format!("{n:06}.rgb")), picture).unwrap();
        } else if let Some(n) = line.strip_prefix("ram ") {
            let file = fs::File::create(out.join(format!("{:06}.ram", n.parse::<u32>().unwrap()))).unwrap();
            // half of it when the run is stopped there
            file.set_len(if fake == "hang" { 32 << 20 } else { 64 << 20 }).unwrap();
        }
    }
    match fake.as_str() {
        "hang" => std::thread::sleep(Duration::from_secs(60)),
        "slow" => {
            for n in 0.. {
                fs::write(out.join("now"), format!("{n} 1 0 \n")).unwrap();
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "crash" => std::process::exit(0xC0000005u32 as i32),
        "wait" => std::thread::sleep(Duration::from_secs(2)),
        _ => {}
    }
    let (frame, code) = match fake.as_str() {
        "over" => ("40".into(), 4),
        "stopped" => ("40".into(), 3),
        _ => (orders.lines().find_map(|l| l.strip_prefix("end ")).unwrap().to_string(), 0),
    };
    fs::write(out.join("done"), format!("{frame} 1 {}\n", if fake == "doubt" { "3 count" } else { "0 " })).unwrap();
    std::process::exit(code);
}
