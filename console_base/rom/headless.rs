//! Plays the ported program without a window, and writes the same files as `gba-headless` does for the original: frames.tsv, pictures, memory, save, sound.
//! cargo run --release --bin headless -- ROM --out FOLDER --frames N [--input FILE] [--every N] [--at 60,120] [--ram] [--save FILE] [--like frames.tsv]
//! --wide: the picture is so many pixels wide, as the app shows it.
//! --like: the buttons of another run, not by time but by how often the program has looked at them. So both do the same even when one is quicker.
use port::{console, gba::Gba, rom_calls};
use std::io::{Write, Seek, SeekFrom, BufWriter};

const BUTTONS: [&str; 10] = ["A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L"];

fn png(path: &str, picture: &[u16]) {
    let wide = picture.len() / 160;
    let mut raw = Vec::new();
    for line in picture.chunks(wide) { raw.push(0); for p in line { for s in [0, 5, 10] { let v = (p >> s & 31) as u8; raw.push(v << 3 | v >> 2); } } }
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw { a = (a + *x as u32) % 65521; b = (b + a) % 65521; }
    let mut z = vec![0x78, 1];
    let n = raw.chunks(0xFFFF).count();
    for (i, c) in raw.chunks(0xFFFF).enumerate() { z.push((i + 1 == n) as u8); z.extend((c.len() as u16).to_le_bytes()); z.extend((!(c.len() as u16)).to_le_bytes()); z.extend(c); }
    z.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let head = [(wide as u32).to_be_bytes().as_slice(), &160u32.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
    for (kind, data) in [(b"IHDR", &head), (b"IDAT", &z), (b"IEND", &Vec::new())] {
        let body = [kind.as_slice(), data].concat();
        let crc = !body.iter().fold(!0u32, |c, x| (0..8).fold(c ^ *x as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }));
        out.extend((data.len() as u32).to_be_bytes()); out.extend(body); out.extend(crc.to_be_bytes());
    }
    std::fs::write(path, out).unwrap();
}

fn main() {
    let mut words = std::env::args().skip(1);
    let rom = words.next().expect("ROM --out FOLDER --frames N");
    let (mut out, mut frames, mut every, mut at, mut ram) = (String::from("out"), 600u32, 0u32, Vec::new(), false);
    let (mut script, mut save, mut like): (Vec<(u32, u16)>, Vec<u8>, Vec<u16>) = Default::default();
    let (mut writes, mut wide) = (0u32, 240usize);
    while let Some(w) = words.next() {
        let mut next = || words.next().unwrap_or_else(|| panic!("{w} needs a value"));
        match w.as_str() {
            "--writes" => writes = next().parse().unwrap(),
            "--interp-fallback" => console::interp::set_enabled(true),
            "--wide" => wide = next().parse().unwrap(),
            "--out" => out = next(),
            "--frames" => frames = next().parse().unwrap(),
            "--every" => every = next().parse().unwrap(),
            "--at" => at = next().split(',').map(|x| x.parse::<u32>().unwrap()).collect(),
            "--ram" => ram = true,
            "--like" => like = std::fs::read_to_string(next()).unwrap().lines().skip(1).filter_map(|l| { let x: Vec<&str> = l.split('\t').collect(); (*x.get(3).expect("--like needs the column `asked` in frames.tsv: a newer gba-headless writes it") == "1").then(|| x[1].parse().unwrap()) }).collect(),
            "--save" => save = std::fs::read(next()).unwrap(),
            "--input" => script = std::fs::read_to_string(next()).unwrap().lines().filter_map(|l| {
                let (f, b) = l.split('#').next().unwrap().trim().split_once(char::is_whitespace)?;
                Some((f.parse().unwrap(), b.trim().split('+').filter_map(|b| BUTTONS.iter().position(|x| *x == b)).fold(0, |k, i| k | 1 << i)))
            }).collect(),
            _ => panic!("what is {w}?"),
        }
    }
    std::fs::create_dir_all(&out).unwrap();
    let rom = std::fs::read(rom).unwrap();
    let mut list = std::io::BufWriter::new(std::fs::File::create(format!("{out}/frames.tsv")).unwrap());
    writeln!(list, "frame\tkeys\tpicture\tasked").unwrap();
    let mut calls = BufWriter::new(std::fs::File::create(format!("{out}/calls.tsv")).unwrap());
    let mut audio = BufWriter::new(std::fs::File::create(format!("{out}/sound.wav")).unwrap());
    audio.write_all(&[0; 44]).unwrap();
    let mut size = 0u32;
    unsafe { console::picture::LIKE_MGBA = true; }
    let start = console::start(&rom);
    let mut looks = 0;
    let mut pos = 0;
    let mut press = move |f: u32, asked: bool| if !like.is_empty() { looks += asked as usize; like.get(looks).copied().unwrap_or(0) } else {
        while pos < script.len() && script[pos].0 <= f { pos += 1; }
        if pos == 0 { 0 } else { script[pos - 1].1 }
    };
    let mut held = press(1, false);
    let initial = held;
    let mut wave: Vec<i16> = Vec::new();
    let begin = std::time::Instant::now();
    // Programs call deeper here than on the console, where a call takes a few bytes.
    let counts = format!("{out}/fallback.tsv");
    let result = std::thread::Builder::new().stack_size(256 << 20).spawn(move || {
        let mut m = Gba::new(rom, 0x0800_0000, rom_calls::ported);
        m.thumb = rom_calls::thumb;
        if ram || writes > 0 { m.links = Some(Default::default()); }
        if writes>0 {
            let mut file=BufWriter::new(std::fs::File::create(format!("{out}/writes.tsv")).unwrap());
            let mut count=0;
            m.trace=Some(Box::new(move |frame,caller,a,width,v,cycle| {
                if frame>=writes && count<65536 {
                    writeln!(file,"{frame}\t{caller:08x}\t{a:08x}\t{width}\t{v:08x}\trust\t{cycle}").unwrap();
                    count+=1;
                    if count==1 || count%1024==0 { file.flush().unwrap(); }
                }
            }));
        }
        console::viewport(wide, &m);
        let each = move |m: &mut Gba, s: &mut console::Seen| {
            let f = s.frame;
            m.trace_frame=f+1;
            let hash = s.picture().iter().flat_map(|p| p.to_le_bytes()).fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
            writeln!(list, "{f}\t{}\t{hash:016x}\t{}", held, s.asked.get() as u8).unwrap();
            write!(calls, "{f}").unwrap();
            for address in m.recent_calls() { write!(calls, "\t{address:08x}").unwrap(); }
            writeln!(calls).unwrap();
            if f % 60 == 0 { list.flush().unwrap(); calls.flush().unwrap(); }
            wave.clear();
            s.raw_sound(&mut wave);
            for sample in &wave { audio.write_all(&sample.to_le_bytes()).unwrap(); }
            size = size.checked_add(wave.len() as u32 * 2).expect("WAV too long");
            if at.contains(&f) || every > 0 && f % every == 0 {
                png(&format!("{out}/{f:06}.png"), s.picture());
                std::fs::write(format!("{out}/{f:06}.sav"), &s.save).unwrap();
                for (name, a, n) in [("ewram", 0x0200_0000, 0x40000), ("iwram", 0x0300_0000, 0x8000), ("io", 0x0400_0000, 0x400), ("palette", 0x0500_0000, 0x400), ("vram", 0x0600_0000, 0x18000), ("oam", 0x0700_0000, 0x400)] {
                    if ram { std::fs::write(format!("{out}/{f:06}.{name}.bin"), m.with_links(a, n)).unwrap(); }
                }
            }
            console::viewport(wide, m);
            if f < frames { held = press(f + 1, s.asked.get()); return Some(held); }
            println!("{f} frames in {:.1} s", begin.elapsed().as_secs_f32());
            let w = [b"RIFF".as_slice(), &(size + 36).to_le_bytes(), b"WAVEfmt ", &[16, 0, 0, 0, 1, 0, 2, 0], &32768u32.to_le_bytes(), &131072u32.to_le_bytes(), &[4, 0, 16, 0], b"data", &size.to_le_bytes()].concat();
            audio.seek(SeekFrom::Start(0)).unwrap();
            audio.write_all(&w).unwrap();
            audio.flush().unwrap();
            list.flush().unwrap();
            calls.flush().unwrap();
            None
        };
        console::run_with_keys(&mut m, start, &save, initial, Box::new(each));
    }).unwrap().join();
    // A panic in the guest must not discard counts from the frames already played.
    let misses = console::interp::misses();
    if console::interp::is_enabled() {
        let mut file = std::fs::File::create(counts).unwrap();
        for (entry, calls) in &misses {
            writeln!(file, "{entry:08x}\t{calls}").unwrap();
        }
    }
    if !misses.is_empty() {
        eprintln!("Interpreter fallback ran {} unique unported target(s):", misses.len());
        for (addr, count) in misses {
            let mode = if addr & 1 != 0 { "Thumb" } else { "ARM" };
            eprintln!("  0x{:08x} ({mode}): {count} call(s)", addr & !1);
        }
    }
    if result.is_err() { std::process::exit(3); }
}
