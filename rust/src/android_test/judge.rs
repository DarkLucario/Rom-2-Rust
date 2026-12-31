//! Pictures and frame lists of two players, side by side. Nothing here knows a console or a device.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;

use crate::common::{Res, any_text};

#[derive(Clone, Debug, PartialEq)]
pub struct Picture { pub width: usize, pub height: usize, /** R, G, B */ pub rgb: Vec<u8> }

impl Picture {
    /// What the app wrote: width, height, and R, G, B, A for every pixel.
    pub fn from_raw(data: &[u8]) -> Res<Picture> {
        let number = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
        let (Some(width), Some(height)) = (number(0), number(4)) else { return Err("The app's picture is empty.".into()) };
        if width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(data.len() - 8) {
            return Err("The app's picture is not complete.".into());
        }
        Ok(Picture { width, height, rgb: data[8..].chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect() })
    }

    /// 8 bits for each colour, as all players in headless/ write it.
    pub fn from_png(data: &[u8]) -> Option<Picture> {
        let mut at = data.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
        let (mut width, mut height, mut each, mut packed) = (0, 0, 0, vec![]);
        while at.len() >= 12 {
            let size = u32::from_be_bytes(at[..4].try_into().unwrap()) as usize;
            let body = at.get(8..8 + size)?;
            match &at[4..8] {
                b"IHDR" => {
                    width = u32::from_be_bytes(body.get(..4)?.try_into().unwrap()) as usize;
                    height = u32::from_be_bytes(body.get(4..8)?.try_into().unwrap()) as usize;
                    each = match body.get(8..13)? { [8, 2, 0, 0, 0] => 3, [8, 6, 0, 0, 0] => 4, _ => return None };
                }
                b"IDAT" => packed.extend(body),
                _ => {}
            }
            at = at.get(12 + size..)?;
        }
        let mut lines = vec![];
        flate2::read::ZlibDecoder::new(packed.as_slice()).read_to_end(&mut lines).ok()?;
        let row = width * each;
        if row == 0 || lines.len() != (row + 1) * height { return None }
        let (mut above, mut rgb) = (vec![0u8; row], Vec::with_capacity(width * height * 3));
        for line in lines.chunks_exact(row + 1) {
            let mut now = line[1..].to_vec();
            for x in 0..row {
                let (left, up, corner) = (if x < each { 0 } else { now[x - each] }, above[x], if x < each { 0 } else { above[x - each] });
                let guess = match line[0] {
                    0 => 0,
                    1 => left,
                    2 => up,
                    3 => ((left as u16 + up as u16) / 2) as u8,
                    4 => {
                        let (a, b, c) = (left as i32, up as i32, corner as i32);
                        let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
                        if pa <= pb && pa <= pc { left } else if pb <= pc { up } else { corner }
                    }
                    _ => return None,
                };
                now[x] = now[x].wrapping_add(guess);
            }
            rgb.extend(now.chunks_exact(each).flat_map(|p| [p[0], p[1], p[2]]));
            above = now;
        }
        Some(Picture { width, height, rgb })
    }

    pub fn read(path: &Path) -> Res<Picture> {
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Picture::from_png(&data).ok_or_else(|| format!("{} is not a picture that can be read.", path.display()))
    }

    pub fn png(&self) -> Vec<u8> {
        let mut lines = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        for line in self.rgb.chunks_exact(self.width * 3) { lines.write_all(&[0]).and_then(|()| lines.write_all(line)).unwrap() }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let head = [&(self.width as u32).to_be_bytes()[..], &(self.height as u32).to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
        for (kind, data) in [(b"IHDR", head), (b"IDAT", lines.finish().unwrap()), (b"IEND", vec![])] {
            let body = [kind.as_slice(), &data].concat();
            let mut crc = flate2::Crc::new();
            crc.update(&body);
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(body);
            out.extend(crc.sum().to_be_bytes());
        }
        out
    }

    /// The columns in the middle: what the original's screen shows of a wider picture.
    pub fn middle(&self, width: usize) -> Picture {
        let (width, side) = (width.min(self.width), self.width.saturating_sub(width) / 2);
        Picture { width, height: self.height, rgb: self.rgb.chunks_exact(self.width * 3).flat_map(|l| &l[side * 3..(side + width) * 3]).copied().collect() }
    }

    /// How many pixels are not the same, and where: white is different, the rest is dark.
    pub fn difference(&self, other: &Picture) -> Res<(usize, Picture)> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(format!("the sizes differ: {} x {} and {} x {}", self.width, self.height, other.width, other.height));
        }
        let mut count = 0;
        let rgb = self.rgb.chunks_exact(3).zip(other.rgb.chunks_exact(3)).flat_map(|(a, b)| if a == b { [a[0] / 5, a[1] / 5, a[2] / 5] } else { count += 1; [255; 3] }).collect();
        Ok((count, Picture { rgb, ..*self }))
    }

    /// The two ways in which the players write a picture as one number: 15 bits for a pixel, or R, G and B.
    pub fn hashes(&self) -> [String; 2] {
        let hash = |bytes: &mut dyn Iterator<Item = u8>| format!("{:016x}", bytes.fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3)));
        [hash(&mut self.rgb.chunks_exact(3).flat_map(|p| (p[0] as u16 >> 3 | (p[1] as u16 >> 3) << 5 | (p[2] as u16 >> 3) << 10).to_le_bytes())), hash(&mut self.rgb.iter().copied())]
    }
}

/// A frames.tsv, by the names of its columns.
#[derive(Clone, Default)]
pub struct Frames { names: Vec<String>, rows: Vec<Vec<String>> }
impl Frames {
    pub fn parse(text: &str) -> Frames {
        let mut lines = text.lines().map(|l| l.split('\t').map(str::to_owned).collect::<Vec<_>>());
        let names = lines.next().unwrap_or_default();
        Frames { rows: lines.filter(|r| r.len() == names.len()).collect(), names }
    }
    pub fn read(path: &Path) -> Res<Frames> { any_text(path).map(|t| Frames::parse(&t)) }
    pub fn len(&self) -> usize { self.rows.len() }
    pub fn column(&self, name: &str) -> Option<Vec<&str>> {
        let at = self.names.iter().position(|n| n == name)?;
        Some(self.rows.iter().map(|r| r[at].as_str()).collect())
    }
    /// Frame 1, 2, 3 and so on, none missing and none twice.
    pub fn in_order(&self) -> bool { self.column("frame").is_some_and(|c| c.iter().enumerate().all(|(i, f)| f.parse() == Ok(i + 1))) }
}

/// Which column of the app's list has the same kind of number as this player's `picture`. Its own pictures tell. None: only the chosen pictures can be compared.
pub fn kind(folder: &Path, frames: &Frames, at: &[u32]) -> Option<&'static str> {
    let numbers = frames.column("picture")?;
    let mut kinds = [true; 2];
    let mut seen = false;
    for n in at {
        let (Ok(picture), Some(number)) = (Picture::read(&folder.join(format!("{n:06}.png"))), numbers.get(*n as usize - 1)) else { continue };
        seen = true;
        for (k, hash) in kinds.iter_mut().zip(picture.hashes()) { *k &= hash == *number }
    }
    match kinds { _ if !seen => None, [true, _] => Some("picture"), [_, true] => Some("rgb"), _ => None }
}

#[derive(Debug, Default, PartialEq)]
pub struct Compared { pub same: usize, pub different: usize, pub first: Option<u32>, /** Frames for which one of them has no picture. */ pub missing: usize }

/// Every frame of two lists.
pub fn compare(app: &Frames, column: &str, other: &Frames, wanted: usize) -> Compared {
    let (a, b) = (app.column(column).unwrap_or_default(), other.column("picture").unwrap_or_default());
    let mut out = Compared::default();
    for i in 0..wanted.max(a.len()).max(b.len()) {
        match (a.get(i), b.get(i)) {
            (Some(_), Some(&"-")) => {} // that console made no picture in this frame
            (Some(x), Some(y)) if x == y => out.same += 1,
            (Some(_), Some(_)) => { out.different += 1; out.first.get_or_insert(i as u32 + 1); }
            _ => out.missing += 1,
        }
    }
    out
}

/// The buttons were the same in every frame. Players may give the same button another number, but always the same one.
pub fn same_buttons(app: &Frames, other: &Frames) -> bool {
    let (Some(a), Some(b)) = (app.column("keys"), other.column("keys")) else { return false };
    let (mut there, mut back) = (HashMap::new(), HashMap::new());
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| (*a == "0") == (*b == "0") && there.entry(*a).or_insert(*b) == b && back.entry(*b).or_insert(*a) == a)
}

/// How long the game takes for its frames, as pictures per second that it could make: on average, and in its slowest 60 frames.
pub fn speed(app: &Frames) -> Option<(f64, f64)> {
    let times: Vec<f64> = app.column("microseconds")?.iter().filter_map(|x| x.parse().ok()).collect();
    if times.is_empty() { return None }
    let rate = |t: &[f64]| t.len() as f64 * 1e6 / t.iter().sum::<f64>().max(1.0);
    Some((rate(&times), times.windows(60.min(times.len())).map(rate).fold(f64::MAX, f64::min)))
}

/// The frames that took the game longer than this.
pub fn longer(app: &Frames, seconds: f64) -> Vec<u32> {
    app.column("microseconds").unwrap_or_default().iter().zip(1..).filter(|(x, _)| x.parse::<f64>().is_ok_and(|x| x > seconds * 1e6)).map(|(_, n)| n).collect()
}

/// The game's own bytes in a save file of `base::saves`. None: damaged.
pub fn save_data(file: &[u8]) -> Option<&[u8]> {
    let (sum, data) = file.strip_prefix(b"ANYSAVE1")?.split_at_checked(8)?;
    (sum == data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)).to_le_bytes()).then_some(data)
}

/// One moment of sound: left and right.
pub type Pair = [i16; 2];
pub fn pairs(data: &[u8]) -> Vec<Pair> { data.chunks_exact(4).map(|s| [i16::from_le_bytes([s[0], s[1]]), i16::from_le_bytes([s[2], s[3]])]).collect() }
/// A WAV file as the players in headless/ write it: 16 bits, two sides. None: there is none, or it is another kind.
pub fn wav(path: &Path) -> Option<Vec<Pair>> {
    let data = std::fs::read(path).ok()?;
    (data.get(20..24)? == [1, 0, 2, 0] && data.get(34..36)? == [16, 0]).then(|| pairs(&data[44..]))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard { pub same: usize, pub different: usize, /** Counted from 0, in the app's sound. */ pub first: Option<usize>, /** The app asked before there was new sound, and got the last sample again. */ pub again: usize, /** What the app has not asked for. */ pub left: usize }

/// Every sample of the app against the PC's. An app asks for the same number in every frame, a console does not make the same number in every frame.
/// So the last sample may come again, and the rest comes later. Nothing else may differ. An app may take out what stands still in the sound
/// (`heard` in console_base/rom/sound.rs): then the PC's sound goes the same way first.
pub fn listen(app: &[Pair], pc: &[Pair]) -> Heard {
    let walk = |still: bool| {
        let (mut out, mut at, mut last, mut middle) = (Heard::default(), 0, [0i16; 2], [0f32; 2]);
        for (i, a) in app.iter().enumerate() {
            let given = |v: Pair| {
                if !still { return (middle, v) }
                let m: [f32; 2] = std::array::from_fn(|s| middle[s] + (v[s] as f32 - middle[s]) / 512.0);
                (m, std::array::from_fn(|s| (v[s] as f32 - m[s]) as i16))
            };
            let next = pc.get(at).map(|v| (*v, given(*v)));
            let old = given(last);
            match next {
                Some((v, (m, shown))) if shown == *a => { (at, last, middle) = (at + 1, v, m); out.same += 1 }
                _ if old.1 == *a => { middle = old.0; out.again += 1 }
                _ => {
                    if let Some((v, (m, _))) = next { (at, last, middle) = (at + 1, v, m) }
                    out.different += 1;
                    out.first.get_or_insert(i);
                }
            }
        }
        out.left = pc.len() - at;
        out
    };
    let (plain, still) = (walk(false), walk(true));
    if (still.different, still.again) < (plain.different, plain.again) { still } else { plain }
}

/// How many samples are not the same in two players' sound, one by one, and the first of them.
pub fn unlike(a: &[Pair], b: &[Pair]) -> (usize, Option<usize>) {
    let wrong = |i: &usize| a.get(*i) != b.get(*i);
    let all = 0..a.len().max(b.len());
    (all.clone().filter(wrong).count(), all.clone().find(wrong))
}

/// The other way round: a save for the app from the game's own bytes.
pub fn save_file(data: &[u8]) -> Vec<u8> {
    let sum = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)).to_le_bytes();
    [b"ANYSAVE1".as_slice(), &sum, data].concat()
}

/// Lines of Android's log that say that this app crashed or hung. Troubles of other programs on the test device do not count.
pub fn crashes(log: &str, package: &str) -> Vec<String> {
    let said = |l: &str| l.split_once("stopped: ").is_some_and(|(before, _)| before.trim_end().trim_end_matches(':').trim_end().ends_with(" game"));
    let mut lines = log.lines().peekable();
    let mut found = vec![];
    while let Some(l) = lines.next() {
        let own = l.contains(&format!(">>> {package} <<<")) || l.contains(&format!("Process: {package},")) || l.contains(&format!("ANR in {package}"));
        if !own && !said(l) { continue }
        let mut text = l.trim().to_owned();
        // Rust gives the reason on a line of its own.
        if said(l) && text.ends_with(':') && let Some((_, reason)) = lines.peek().and_then(|next| next.split_once(" game")) {
            text = format!("{text} {}", reason.trim_start().trim_start_matches(':').trim());
        }
        found.push(text);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: usize, height: usize) -> Picture { Picture { width, height, rgb: (0..width * height * 3).map(|i| (i * 37 % 251) as u8 & 0xF8).collect() } }

    #[test]
    fn a_picture_survives_png_and_the_middle_is_the_original_screen() {
        let p = picture(7, 3);
        assert_eq!(Picture::from_png(&p.png()), Some(p.clone()));
        assert_eq!(Picture::from_png(b"\x89PNG\r\n\x1a\nxx"), None);
        let raw: Vec<u8> = [7u32.to_le_bytes(), 3u32.to_le_bytes()].concat().into_iter().chain(p.rgb.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255])).collect();
        assert_eq!(Picture::from_raw(&raw), Ok(p.clone()));
        assert!(Picture::from_raw(&raw[..raw.len() - 1]).is_err() && Picture::from_raw(&[]).is_err());
        let middle = p.middle(5);
        assert_eq!((middle.width, &middle.rgb[..15]), (5, &p.rgb[3..18]));
    }

    #[test]
    fn png_filters() {
        // Two pixels a line, one line for each filter. All give the same colours.
        let (a, b) = ([10u8, 20, 30], [15u8, 26, 37]);
        let lines = [vec![0, 10, 20, 30, 15, 26, 37], vec![1, 10, 20, 30, 5, 6, 7], vec![2, 0, 0, 0, 0, 0, 0], vec![3, 5, 10, 15, 3, 3, 4], vec![4, 0, 0, 0, 0, 0, 0]].concat();
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        z.write_all(&lines).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(b"IHDR", vec![0, 0, 0, 2, 0, 0, 0, 5, 8, 2, 0, 0, 0]), (b"IDAT", z.finish().unwrap())] {
            png.extend((data.len() as u32).to_be_bytes());
            png.extend(kind);
            png.extend(data);
            png.extend([0; 4]);
        }
        assert_eq!(Picture::from_png(&png).unwrap().rgb, [a, b].concat().repeat(5));
    }

    #[test]
    fn one_wrong_pixel_is_a_difference() {
        let p = picture(6, 4);
        let mut wrong = p.clone();
        assert_eq!(p.difference(&wrong).unwrap().0, 0);
        wrong.rgb[4 * 3] ^= 1;
        let (count, shown) = p.difference(&wrong).unwrap();
        assert_eq!((count, &shown.rgb[12..15]), (1, &[255u8; 3][..]));
        assert!(p.difference(&picture(6, 5)).is_err());
        assert_ne!(p.hashes()[1], wrong.hashes()[1]);
    }

    #[test]
    fn every_frame_counts() {
        let app = Frames::parse("frame\tkeys\tpicture\trgb\tmicroseconds\n1\t0\ta\tx\t1000\n2\t8\tb\ty\t1000\n3\t0\tc\tz\t2000\n");
        let same = Frames::parse("frame\tkeys\tpicture\tasked\n1\t0\ta\t1\n2\t512\tb\t1\n3\t0\tc\t1\n");
        let wrong = Frames::parse("frame\tkeys\tpicture\n1\t0\ta\n2\t0\tB\n3\t0\tc\n");
        let short = Frames::parse("frame\tkeys\tpicture\n1\t0\ta\n");
        assert!(app.in_order() && !Frames::parse("frame\n1\n3\n").in_order());
        assert_eq!(compare(&app, "picture", &same, 3), Compared { same: 3, ..Compared::default() });
        assert_eq!(compare(&app, "picture", &wrong, 3), Compared { same: 2, different: 1, first: Some(2), missing: 0 });
        assert_eq!(compare(&short, "picture", &same, 3), Compared { same: 1, missing: 2, ..Compared::default() });
        assert_eq!(compare(&Frames::default(), "picture", &Frames::default(), 3).missing, 3);
        assert!(same_buttons(&app, &same) && !same_buttons(&app, &wrong) && !same_buttons(&app, &short));
        assert_eq!(speed(&app).map(|s| s.0.round()), Some(750.0));
    }

    #[test]
    fn the_kind_of_number_is_found_from_the_pictures() {
        let t = tempfile::tempdir().unwrap();
        let p = picture(4, 4);
        std::fs::write(t.path().join("000002.png"), p.png()).unwrap();
        let list = |number: &str| Frames::parse(&format!("frame\tpicture\n1\tq\n2\t{number}\n"));
        assert_eq!(kind(t.path(), &list(&p.hashes()[0]), &[2]), Some("picture"));
        assert_eq!(kind(t.path(), &list(&p.hashes()[1]), &[2]), Some("rgb"));
        assert_eq!(kind(t.path(), &list("other"), &[2]), None);
        assert_eq!(kind(t.path(), &list(&p.hashes()[0]), &[1]), None);
    }

    #[test]
    fn only_this_apps_crashes_count() {
        let log = "12-30 03:00:00.1  90  91 I game    : stopped: panicked at src/x.rs:3\n12-30 I game    : 59.73 steps/s\nF DEBUG   : pid: 9, name: gba  >>> com.a.b <<<\nF DEBUG   : pid: 9 >>> com.google.x <<<\nE AndroidRuntime: Process: com.a.b, PID: 9\nE ActivityManager: ANR in com.a.b (com.a.b/x)\nI other   : service stopped: fine\n";
        assert_eq!(crashes(log, "com.a.b").len(), 4);
        let log = "1 2 I game    : stopped: panicked at src/x.rs:3:9:\n1 2 I game    : no such room\n1 2 I game    : 59 steps/s\n";
        assert_eq!(crashes(log, "com.a.b"), ["1 2 I game    : stopped: panicked at src/x.rs:3:9: no such room"]);
        assert!(crashes("I game    : FALLBACK: unported target 0x08000008 (ARM)\n", "com.a.b").is_empty());
    }

    #[test]
    fn every_sample_counts() {
        let pc: Vec<Pair> = (0..3000i32).map(|i| [((i * 7919) % 20011 - 9000) as i16, (i % 100) as i16 + 300]).collect();
        let still = |pairs: &[Pair]| {
            let mut middle = [0f32; 2];
            pairs.iter().map(|p| std::array::from_fn(|s| { middle[s] += (p[s] as f32 - middle[s]) / 512.0; (p[s] as f32 - middle[s]) as i16 })).collect::<Vec<Pair>>()
        };
        // The first frame is short, and the app waits once more later on.
        let app: Vec<Pair> = [vec![[0, 0]; 5], pc[..900].to_vec(), vec![pc[899]; 2], pc[900..2990].to_vec()].concat();
        for app in [app.clone(), still(&app)] {
            assert_eq!(listen(&app, &pc), Heard { same: 2990, different: 0, first: None, again: 7, left: 10 });
            let mut wrong = app.clone();
            wrong[1500][1] += 3;
            assert_eq!((listen(&wrong, &pc).different, listen(&wrong, &pc).first), (1, Some(1500)));
            // Half as loud, silent, or a piece that is missing.
            assert!(listen(&app.iter().map(|p| p.map(|v| v / 2)).collect::<Vec<_>>(), &pc).different > 2000);
            assert!({ let h = listen(&vec![[0, 0]; 2997], &pc); h.different + h.again > 2900 });
            assert!(listen(&[&app[..1000], &app[1100..]].concat(), &pc).different > 1000);
        }
        assert_eq!(unlike(&[[1, 1], [2, 2]], &[[1, 1], [2, 3], [4, 4]]), (2, Some(1)));
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("a.wav");
        let head = [b"RIFF____WAVEfmt ".as_slice(), &[16, 0, 0, 0, 1, 0, 2, 0], &[0; 8], &[4, 0, 16, 0], b"data", &[4, 0, 0, 0]].concat();
        std::fs::write(&file, [head.as_slice(), &[1, 0, 255, 255]].concat()).unwrap();
        assert_eq!(wav(&file), Some(vec![[1, -1]]));
        assert_eq!(wav(&t.path().join("none.wav")), None);
    }

    #[test]
    fn slow_frames_are_named() {
        let list = Frames::parse("frame\tmicroseconds\n1\t2100586\n2\t900\n3\t3000000\n");
        assert_eq!(longer(&list, 2.0), [1, 3]);
        assert!(longer(&Frames::parse("frame\n1\n"), 2.0).is_empty());
    }

    #[test]
    fn a_damaged_save_is_seen() {
        let sum = b"ab".iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)).to_le_bytes();
        let mut file = [b"ANYSAVE1".as_slice(), &sum, b"ab"].concat();
        assert_eq!((save_data(&file), save_file(b"ab")), (Some(&b"ab"[..]), file.clone()));
        file[16] = b'x';
        assert_eq!(save_data(&file), None);
    }
}
