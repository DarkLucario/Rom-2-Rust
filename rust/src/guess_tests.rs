//! What a piece is, told from its bytes and its neighbours. All of it is made up here.
use super::*;
use crate::chance::Chance;
use crate::rom_calls::Function;
use crate::rom_data::tests::{LOAD, block, halves, noise, pad, places, rom, words};

fn function(a: u32, c: &str) -> (u64, Function) {
    (a as u64, Function { address: a as u64, name: format!("FUN_{a:08x}"), ranges: format!("{a:08x}-{:08x}", a + 15), c: c.into(), ..Default::default() })
}

fn seen(first: u32, size: u32, uses: u32, who: u32) -> Seen {
    Seen { first, end: first + size, uses: 1 | uses, who: [who].into() }
}

const SOUND: u32 = 1 << 5;

/// Nothing is known but this.
fn unknown(at: &[u32], other: &[(u32, Kind)]) -> Kinds {
    at.iter().map(|a| (*a, "unknown")).chain(other.iter().copied()).map(|(a, k)| (a, (k, ""))).collect()
}

/// The mixer reads the samples, which reach the speaker. Only the mixer's caller also calls the one that reads the notes: so that is a part of the sound program.
#[test]
fn notes_are_known_by_the_program_that_reads_them() {
    let at: Vec<u32> = (0..6).map(|i| 0x08000120 + i * 0x400).collect();
    let r = rom(&[words(&[at[0], 1, at[1], at[2], at[3], 2, at[4], at[5]]), noise(&mut Chance::new(5), 0x9000)].concat(), LOAD);
    let known = Functions::from([function(0x08000010, ""), function(0x08000020, ""), function(0x08000030, "FUN_08000010(); FUN_08000020();"), function(0x08000040, "")]);
    let seen = [seen(at[0], 0x400, SOUND, 0x08000010), seen(at[1], 0x200, 0, 0x08000020), seen(at[4], 0x200, 0, 0x08000040)];
    let kinds = name(&r, &[&[0x08000100], &at[..]].concat(), &All::new(), &seen, &known);
    assert_eq!(at.iter().map(|a| kinds[a].0).collect::<Vec<_>>(), ["sound", "sound", "sound", "sound", "table", "unknown"]);
}

#[test]
fn text_with_two_bytes_a_letter() {
    assert!(text(&halves("Bring the seven stones to the old master.\0".encode_utf16())));
    assert!(!text(&halves(1..21)));
}

/// One function was seen reading some short scripts, another one its records. The scripts that nobody ran use the same commands in another order. Noise stays unknown.
#[test]
fn scripts_are_known_by_their_habits() {
    let rand = std::cell::RefCell::new(Chance::new(8));
    let below = |n: usize| rand.borrow_mut().below(n);
    let script = |n: usize| pad([(0..n).flat_map(|_| match below(3) { 0 => vec![0x1D, 2, 4 + below(5) as u8, 2, b'S'], 1 => vec![0, 0x1E, 2, b'x'], _ => vec![2, 0x1B, 0x13, 0, 6] }).collect(), vec![0x11]].concat());
    let record = |n: usize| (0..n).flat_map(|_| [halves([below(900) as u16]), vec![77, 9], ((below(1 << 24) as f64 / (1 << 24) as f64 * 1e9) as f32).to_le_bytes().to_vec()].concat()).collect::<Vec<u8>>();
    let mut parts: Vec<Vec<u8>> = (0..12).map(|_| script(8)).collect();
    parts.extend((0..12).map(|_| record(6)));
    parts.extend([script(40), noise(&mut Chance::new(4), 200), record(30)]);
    let at = places(0x08000100 + 4 * parts.len() as u32 + 4, &parts);
    let mut r = rom(&[words(&at), vec![0; 4], parts.concat()].concat(), LOAD);
    r.behind = at[0];
    let known = Functions::from([function(0x08000010, ""), function(0x08000040, "")]);
    let seen: Vec<Seen> = at[..24].iter().zip(&parts).enumerate().map(|(i, (a, b))| seen(*a, b.len() as u32, 0, if i < 12 { 0x08000010 } else { 0x08000040 })).collect();
    let (packed, ends) = (All::new(), ends(&at, r.end));
    let other: Vec<(u32, Kind)> = at[..24].iter().enumerate().map(|(i, a)| (*a, if i < 12 { "values" } else { "sprites" })).collect();
    let mut g = Guess::new(&r, &at, &packed, &ends, unknown(&at, &other));
    g.sure = at[..24].to_vec();
    g.reads(&readers(&seen, &at, &ends, &packed, &known));
    assert_eq!(at[24..].iter().map(|a| g.kind(*a).unwrap()).collect::<Vec<_>>(), ["values", "unknown", "sprites"]);
}

/// 24 rooms: a map, a list of numbers with an odd length, and pictures of which most are known. All rooms name the same function table.
#[test]
fn one_place_in_a_record_is_for_one_kind() {
    let (mut rand, mut packed, mut list, mut out) = (Chance::new(3), All::new(), vec![], Kinds::new());
    let (shared, first) = (0x08000110, 0x08002000);
    let at = |i: u32, k: u32| first + (i * 3 + k) * 16;
    for i in 0..24 {
        let numbers = |rand: &mut Chance, n: usize| halves((0..n).map(|_| rand.below(200) as u16).collect::<Vec<_>>());
        let three = [(numbers(&mut rand, 512), "tiles"), (numbers(&mut rand, 51), "sound"), (noise(&mut rand, 1024), if i % 4 != 0 { "sprites" } else { "unknown" })];
        for (k, (data, guess)) in three.into_iter().enumerate() {
            packed.extend([block(data, at(i, k as u32), 16)]);
            out.insert(at(i, k as u32), (guess, ""));
        }
        list.extend([at(i, 0), at(i, 1), at(i, 2), shared, i]);
    }
    let mut r = rom(&[vec![0; 16], words(&list), vec![0; 0x3000]].concat(), LOAD);
    r.behind = shared;
    let pieces: Vec<u32> = [shared].into_iter().chain(packed.keys().copied()).collect();
    out.insert(shared, ("table", ""));
    let ends = ends(&pieces, r.end);
    let mut g = Guess::new(&r, &pieces, &packed, &ends, out);
    g.slots();
    for (k, kind) in ["maps", "maps", "sprites"].into_iter().enumerate() {
        assert!((0..24).all(|i| g.kind(at(i, k as u32)) == Some(kind)), "{kind}");
    }
}

#[test]
fn packed_words_and_pictures() {
    let words = halves("Do you really think you can win? ".repeat(8).encode_utf16());
    let ring: Vec<u8> = (0..16i32 * 64).map(|i| { // 16 tiles of 8 x 8 dots
        let (x, y) = (i / 64 % 4 * 8 + i % 8, i / 256 * 8 + i / 8 % 8);
        if (10..200).contains(&((x - 16).pow(2) + (y - 16).pow(2))) && (x + y) % 9 != 0 { 6 } else { 0 }
    }).collect();
    let noise = noise(&mut Chance::new(4), 1024);
    assert_eq!([&words, &ring, &noise, &b"@@AABBBA".repeat(40)].map(|b| story(b)), [true, false, false, false]);
    assert_eq!([&words, &ring, &noise].map(|b| drawn(b)), [false, true, false]);
}

#[test]
fn tables_show_by_themselves() {
    let waves = halves((0..256).map(|i| ((i as f64 / 128.0 * std::f64::consts::PI).sin() * 4096.0).round() as i16 as u16));
    let swap: Vec<u8> = (0..=255u8).map(|i| match i { 100 | 101 => 7, 102 => 9, _ => i }).collect();
    let rows: Vec<u8> = (0..8).flat_map(|i| words(&[0xE0F0D0C0 + i, 0x91827364 - i, 0x08000110])).collect();
    let at = [0x08000110, 0x08000310, 0x08000410, 0x08000510];
    let mut r = rom(&[words(&at), waves, swap, noise(&mut Chance::new(2), 256), rows].concat(), LOAD);
    r.behind = at[0];
    let (packed, ends) = (All::new(), ends(&at, r.end));
    let mut g = Guess::new(&r, &at, &packed, &ends, unknown(&at, &[]));
    g.numbers();
    assert_eq!(at.map(|a| g.kind(a).unwrap()), ["table", "table", "unknown", "table"]);
}

#[test]
fn a_line_of_speech_behind_a_short_head() {
    let said = b"GUARD: Halt!\x0bWho goes there?";
    let all = [[b"\x05\0\x01\x2d", &said[..], b"\0\0"].concat(), [b"\x05\0\x03\x2d\x01\x02\x03\x08\x02\x0c\x11\0", &said[..], b"\0"].concat(), said.to_vec(), [b"\x05\0\x01\x2d", &said[..], b"\xe2\xe3", said, b"\0"].concat()];
    assert_eq!(all.map(|b| line(&b)), [true, true, false, false]);
}

#[test]
fn addresses_in_the_working_memory_are_no_dots() {
    assert_eq!([0x03001120, 0x0201C000, 0x02020202, 0x02000200, 0x03009000, 0x03001121].map(memory), [true, true, false, false, false, false]);
    let dots: Vec<u8> = [vec![2; 28], vec![0x4C, 0x4B, 0x4C, 0x4B]].concat();
    for (part, kind) in [(words(&[0x03001120, 0x0300389C, 0x02011000, 5, 0x03000E90, 0, 0x03002080, 1]), "table"), (dots, "unknown")] {
        let r = rom(&[words(&[0x08000110, 0x08000170, 0, 0]), part.repeat(3), noise(&mut Chance::new(1), 64)].concat(), LOAD);
        assert_eq!(name(&r, &[0x08000100, 0x08000110, 0x08000170], &All::new(), &[], &Functions::new())[&0x08000110].0, kind);
    }
}

/// The kinds after `described`.
fn described(data: Vec<u8>, at: &[u32], other: &[(u32, Kind)]) -> Vec<Kind> {
    let mut r = rom(&data, LOAD);
    r.behind = at[0];
    let (packed, ends) = (All::new(), ends(at, r.end));
    let mut g = Guess::new(&r, at, &packed, &ends, unknown(at, other));
    g.described();
    at.iter().map(|a| g.kind(*a).unwrap()).collect()
}

#[test]
fn a_table_says_how_long_a_sound_is() {
    for (wrong, kind) in [(0, "sound"), (1, "unknown")] {
        let size = [1000u32, 700, 1300, 900];
        let sounds = places(0x08000100 + 48, &size.map(|n| vec![0; n as usize]));
        let rows: Vec<u8> = sounds.iter().zip(size).flat_map(|(a, n)| words(&[*a, 0, 16000 << 16 | (n + wrong)])).collect();
        let kinds = described([rows, noise(&mut Chance::new(4), 3900)].concat(), &[&[0x08000100], &sounds[..]].concat(), &[]);
        assert_eq!(kinds, ["unknown", kind, kind, kind, kind]);
    }
}

/// 16 x 16 dots in two pieces, and a record whose width does not fit the shape that the console is told.
#[test]
fn a_record_has_the_size_of_its_picture() {
    let at = [0x08000100, 0x08000118, 0x08000118 + 100, 0x08000118 + 256];
    let rows = [vec![8, 8, 16, 16], words(&[0x40002000, at[1]]), vec![8, 8, 16, 32], words(&[0x40002000, at[3]])].concat();
    let mut r = rom(&[rows, noise(&mut Chance::new(4), 768)].concat(), LOAD);
    r.behind = at[0];
    let (packed, ends) = (All::new(), ends(&at, r.end));
    let mut out = unknown(&at, &[]);
    out.insert(at[1], ("sound", "looks like others that are known"));
    let mut g = Guess::new(&r, &at, &packed, &ends, out);
    g.described();
    assert_eq!(at.map(|a| g.kind(a).unwrap()), ["unknown", "sprites", "sprites", "unknown"]);
}

#[test]
fn lists_that_turn_each_byte_into_another() {
    let (mut rand, at) = (Chance::new(4), [0x08000100, 0x08000110, 0x08000210, 0x08000310]);
    for (first, kind) in [(0, "table"), (7, "unknown")] {
        let lists: Vec<u8> = (0..768).map(|i| if i % 256 == 0 { first } else { rand.from_to(1, 255) as u8 }).collect();
        assert_eq!(described([words(&[at[1], at[2], at[3], 0]), lists].concat(), &at, &[])[1..], [kind; 3]);
    }
}

#[test]
fn a_row_of_small_packed_pictures() {
    let mut rand = Chance::new(4);
    let small: Vec<u32> = (0..5).map(|i| 0x08000114 + i * 8).collect();
    let at = [&[0x08000100], &small[..]].concat();
    let mut r = rom(&[words(&small), vec![0; 40]].concat(), LOAD);
    r.behind = at[0];
    for (grid, kind) in [(false, "tiles"), (true, "unknown")] {
        let packed: All = small.iter().map(|a| block((0..144).map(|i| if grid && i % 2 == 1 { rand.below(4) as u8 } else { rand.from_to(10, 20) as u8 }).collect(), *a, 8)).collect();
        let ends = ends(&at, r.end);
        let mut g = Guess::new(&r, &at, &packed, &ends, unknown(&at, &[]));
        g.beside();
        assert!(small.iter().all(|a| g.kind(*a) == Some(kind)), "{kind}");
    }
}

#[test]
fn one_stray_mark_decides_nothing() {
    let r = rom(&noise(&mut Chance::new(3), 0x1000), LOAD);
    assert_eq!(name(&r, &[0x08000100], &All::new(), &[seen(0x08000200, 4, SOUND, 0x08000010)], &Functions::new())[&0x08000100].0, "unknown");
}
