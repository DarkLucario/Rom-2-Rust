//! The data of a ROM: files for people and back, and what proves itself without playing. All of it is made up here.
use super::*;
use std::cell::RefCell;

pub(crate) const LOAD: &str = "P\tLOAD\tr:20:4\tc:80000f0:4\n";
const START: u32 = 0x0800_0000;
type Player = Box<dyn Fn(&[Vec<u32>]) -> Vec<Tried>>;

thread_local!(static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) });

/// What a test says instead of the emulator.
pub(super) fn made_up(calls: &[Vec<u32>]) -> Option<Vec<Tried>> {
    PLAYER.with_borrow(|p| p.as_ref().map(|p| p(calls)))
}

fn play_with(p: impl Fn(&[Vec<u32>]) -> Vec<Tried> + 'static) {
    PLAYER.set(Some(Box::new(p)));
}

pub(crate) fn words(all: &[u32]) -> Vec<u8> {
    all.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub(crate) fn halves(all: impl IntoIterator<Item = u16>) -> Vec<u8> {
    all.into_iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub(crate) fn noise(r: &mut Chance, n: usize) -> Vec<u8> {
    (0..n).map(|_| r.below(256) as u8).collect()
}

/// Up to a whole word.
pub(crate) fn pad(mut b: Vec<u8>) -> Vec<u8> {
    b.resize(b.len().next_multiple_of(4), 0);
    b
}

/// A ROM made by hand: 0x100 bytes of code, then data.
pub(crate) fn rom(data: &[u8], pcode: &str) -> Rom {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("functions.tsv"), "FUN_08000000\t08000000\tT\t08000000-080000ef\t-\t0\n").unwrap();
    std::fs::write(t.path().join("pcode.tsv"), pcode).unwrap();
    Rom::new(&t.keep(), [&vec![0; 0xF0][..], &words(&[0x08000100, 0, 0, 0]), data].concat()).unwrap()
}

impl Drop for Rom {
    fn drop(&mut self) {
        if self.folder.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }
}

/// Addresses of parts that lie one behind the other.
pub(crate) fn places(first: u32, parts: &[Vec<u8>]) -> Vec<u32> {
    parts.iter().scan(first, |at, b| { let was = *at; *at += b.len() as u32; Some(was) }).collect()
}

pub(crate) fn block(data: Vec<u8>, p: u32, size: u32) -> (u32, Packed) {
    (p, Packed { end: p + size, data: Rc::new(data), how: 0, format: None })
}

#[test]
fn unknown_fragments_require_a_bounded_record() {
    let mut raw = halves([0x4b01,0x0080,0x5818,0x4770]);
    raw.extend(words(&[START+64,0x3c00,START+512,0x89ff00ff]));
    raw.resize(64,0);
    raw.extend(words(&(0..18).map(|n| START+160+n*16).collect::<Vec<_>>()));
    raw.resize(512, 0xab);
    raw.extend(words(&[0, 16000*1024, 0, 128]));
    raw.resize(768, 0x5c);
    let check = |bytes: &[u8]| {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("recovered");
        std::fs::create_dir_all(folder.join("data/unknown_data")).unwrap();
        std::fs::write(folder.join("functions.tsv"), "f\t08000000\tT\t08000000-08000007\t-\t4\n").unwrap();
        std::fs::write(folder.join("unpackers.json"), "[]").unwrap();
        let source = t.path().join("fixture.gba");
        let mut rows = String::new();
        let cards = [176,432,528,656].map(|offset| {
            let a = START+offset;
            let file = format!("data/unknown_data/data_{a:08x}.c");
            rows += &format!("{a:08x}\t{:08x}\tunknown\t0\t-\tunused\n",a+16);
            std::fs::write(folder.join(&file),format!("ROM {a:08x} to {:08x},",a+16)).unwrap();
            json!({"file":file,"kind":"data","id":offset.to_string(),"recovered":true})
        });
        std::fs::write(folder.join("pieces.tsv"),rows).unwrap();
        std::fs::write(&source, bytes).unwrap();
        carry(&json!({"root":folder,"source":source,"cards":cards}), &t.path().join("port")).unwrap()
    };
    let result = check(&raw);
    assert_eq!(result["432"]["state"],"partial");
    assert_eq!(result["656"]["state"],"partial");
    assert_eq!(result["176"]["state"],"done");
    assert_eq!(result["528"]["state"],"done");
    raw[4] = 0;
    raw[524..528].copy_from_slice(&u32::MAX.to_le_bytes());
    let invalid = check(&raw);
    assert!(invalid.values().all(|v| v["state"]=="partial"));
}

#[test]
fn exported_instructions_inside_an_unknown_piece_leave_gaps_unclassified() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("recovered");
    std::fs::create_dir_all(folder.join("data/unknown_data")).unwrap();
    let source = temp.path().join("fixture.gba");
    std::fs::write(&source, halves([0x2001, 0x4770, 0xabcd, 0x4770])).unwrap();
    std::fs::write(folder.join("functions.tsv"), "f\t08000000\tT\t08000000-08000007\t-\t0\n").unwrap();
    std::fs::write(folder.join("pcode.tsv"), "F\t08000000\tf\nI\t08000000\t08000002\tmov r0,#1\nI\t08000002\t-\tbx lr\nI\t08000006\t-\tbx lr\n").unwrap();
    std::fs::write(folder.join("unpackers.json"), "[]").unwrap();
    std::fs::write(folder.join("pieces.tsv"), "08000000\t08000004\tunknown\t0\t-\tunused\n08000004\t08000008\tunknown\t0\t-\tunused\n").unwrap();
    let cards = [0, 4].map(|at| {
        let file = format!("data/unknown_data/data_{:08x}.c", START + at);
        std::fs::write(folder.join(&file), format!("ROM {:08x} to {:08x},", START + at, START + at + 4)).unwrap();
        json!({"file":file,"kind":"data","id":at.to_string(),"recovered":true})
    });
    let result = carry(&json!({"root":folder,"source":source,"cards":cards}), temp.path()).unwrap();
    assert_eq!(result["4"]["state"], "partial");
    assert_eq!(result["0"]["state"], "done");
}

#[test]
fn every_file_stands_for_exactly_its_bytes() {
    let mut r = Chance::new(1);
    for kind in ["tiles", "sprites", "sound", "colours", "maps", "text", "table", "bitmap", "animation", "positions", "values", "unknown", "other"] {
        for size in [1, 2, 4, 6, 31, 32, 64, 66, 96, 198, 256, 512, 2048, 15424, 16384, 65348] {
            for b in [noise(&mut r, size), vec![0; size], (0..size).map(|i| ((i / 9) & 15) as u8).collect(), b"Hero: \\x41 100%\n\0".iter().copied().cycle().take(size).collect()] {
                let (ending, file) = export(kind, &b);
                assert!(back(ending, &file).as_deref() == Some(&b[..]), "{kind}, {size} bytes, {ending}");
            }
        }
    }
}

#[test]
fn tiles_become_a_picture() {
    let (ending, made) = export("sprites", &[vec![5; 64], vec![9; 64], vec![0; 128]].concat());
    assert_eq!((ending, &made[..4]), (".256.png", &b"\x89PNG"[..]));
    let (w, h, dots) = pixels(&made).unwrap();
    assert_eq!((w, h, dots[0], dots[8]), (16, 16, 5, 9));
}

#[test]
fn tables_lead_to_all_pieces_and_every_byte_has_a_card() {
    let at: Vec<u32> = (0..8).map(|i| 0x08000120 + i * 0x1200).collect();
    let r = rom(&[words(&at), noise(&mut Chance::new(2), 0x9000), vec![1]].concat(), LOAD);
    let pieces = follow(&r, &All::new()).unwrap();
    assert!(at.iter().chain(&[0x08000100]).all(|a| pieces.contains(a)));
    assert!(pieces.len() < 14, "a number in the noise that looks like an address leads nowhere");
    let seen = |a: u32, uses: u32| Seen { first: a, end: a + 0x1200, uses: 1 | uses, who: [0x08000010].into() };
    let kinds = name(&r, &pieces, &All::new(), &[seen(at[0], 1 << 5), seen(at[1], 0)], &Functions::new());
    assert_eq!(kinds[&at[0]].0, "sound");
    assert!(kinds[&at[1]].1.contains("same instruction"));
    let all = cut(&r, &pieces, &kinds, 0x08000100);
    assert_eq!((all[0].0, all.last().unwrap().1), (0x08000100, r.end));
    assert!(all.windows(2).all(|x| x[0].1 == x[1].0), "no hole and nothing twice");
}

/// Packs as pairs of (how often, value), with a zero at the end. `mask` hides the value.
fn unpacker(rom: Vec<u8>, mask: u8) -> impl Fn(&[Vec<u32>]) -> Vec<Tried> {
    move |calls| calls.iter().map(|c| {
        let (mut i, mut data) = ((c[2] - START) as usize, vec![]);
        while i + 1 < rom.len() && rom[i] != 0 && data.len() < 0x4000 {
            data.extend(vec![rom[i + 1] ^ mask; rom[i] as usize]);
            i += 2;
        }
        Tried { ok: true, read: (c[2], START + i as u32 + 1), at: 0, whole: true, data }
    }).collect()
}

fn known_way() -> Vec<Way> {
    vec![Way { function: 0x08000011, skip: 8, size: Some(1), same: [(0, 1)].into_iter().collect(), ..Default::default() }]
}

/// Run lengths up to a zero, behind a count and a mark. One record hides a block, one piece has two blocks of which the second has no address, and one only looks packed.
#[test]
fn the_end_proves_a_packed_block_without_a_size() {
    let mut rand = Chance::new(6);
    let mut block = |mark: u16, size: usize| {
        let (mut left, mut b) = (size, halves([rand.from_to(1, 90) as u16, mark]));
        while left > 0 {
            let n = left.min(rand.from_to(1, 60));
            b.extend([n as u8, rand.from_to(1, 255) as u8]);
            left -= n;
        }
        b.push(0);
        pad(b)
    };
    let scripts: Vec<Vec<u8>> = (0..30).map(|i| block(4, 300 + 19 * i)).collect();
    let pictures: Vec<Vec<u8>> = (0..30).map(|i| block(0, 64 * (10 + i % 11))).collect();
    let record = [words(&[0x91827364, 0xE0F0D0C0, 0xA1B2C3D4]), block(4, 500)].concat();
    let pair = [pictures[0].clone(), vec![0; 4], block(0, 640)].concat();
    let looks = [block(4, 500), noise(&mut Chance::new(7), 40)].concat();
    let parts = [&scripts[..], &pictures[1..], &[record, pair, looks]].concat();
    let at = places(0x08000100 + 4 * 62, &parts);
    let mut r = rom(&[words(&at), parts.concat()].concat(), LOAD);
    r.behind = 0x08000100;
    play_with(unpacker(r.rom.clone(), 0));
    let (mut how, mut packed) = (known_way(), All::new());
    unsized_(&r, Path::new("none"), &mut packed, &mut how).unwrap();
    let sizes: BTreeMap<u32, u32> = packed.iter().map(|(p, x)| (*p, x.data.len() as u32)).collect();
    let again = unpack(&r, Path::new("none"), &sizes.keys().copied().collect::<Vec<_>>(), &how, Some(&sizes)).unwrap();
    let plain = |all: &All| all.iter().map(|(p, x)| (*p, x.end, x.data.clone(), x.how)).collect::<Vec<_>>();
    assert!(plain(&again) == plain(&packed), "they are found again later");
    let mut wanted: BTreeSet<u32> = at[..59].iter().copied().collect();
    wanted.extend([at[59] + 12, at[60], at[60] + pictures[0].len() as u32 + 4]);
    assert_eq!(packed.keys().copied().collect::<BTreeSet<_>>(), wanted);
    assert!(packed.values().all(|x| how[x.how].skip == 4));
}

/// 40 lines of 40 speakers: too few of each to prove anything, but all can be read. Four have an address before their text, and one unpacks to noise.
#[test]
fn speech_is_unpacked_whoever_speaks() {
    let mut rand = Chance::new(6);
    let all: Vec<&str> = "the of and you will never find our seven golden stones before that monster wakes again my friend".split(' ').collect();
    let pack = |b: &[u8]| [b.iter().flat_map(|c| [1, c ^ 0x80]).collect(), vec![0]].concat();
    let mut said = || pack((rand.some(&all, 12).join(" ") + ".").as_bytes());
    let mut parts: Vec<Vec<u8>> = (0..40u8).map(|i| pad([vec![i + 1, 0, 2, i + 1], said()].concat())).collect();
    parts.extend((0..4u8).map(|i| pad([vec![i + 1, 0, 4, i + 1], words(&[0x08000100]), said()].concat())));
    parts.push(pad([vec![3, 0, 2, 90], pack(&noise(&mut Chance::new(8), 60))].concat()));
    let at = places(0x08000100 + 4 * 45, &parts);
    let mut r = rom(&[words(&at), parts.concat()].concat(), LOAD);
    r.behind = 0x08000100;
    play_with(unpacker(r.rom.clone(), 0x80));
    let (mut how, mut packed) = (known_way(), All::new());
    unsized_(&r, Path::new("none"), &mut packed, &mut how).unwrap();
    assert_eq!(packed.keys().copied().collect::<Vec<_>>(), at[..44]);
    assert!(at[40..44].iter().all(|p| how[packed[p].how].skip == 8));
}

/// A packed block, and behind it a list with the addresses of its own parts.
#[test]
fn what_follows_a_packed_block_leads_on() {
    let a = 0x08000110u32;
    let list = [a + 32, a + 40, a + 48, a + 56];
    let r = rom(&[vec![0; 16], (1..33).collect(), words(&[1, 2, 3, 4, 5, 6, 7, 8]), words(&list)].concat(), &format!("P\tLOAD\tr:20:4\tc:{a:07x}:4\n"));
    let found = follow(&r, &All::from([block(vec![], a, 32)])).unwrap();
    assert!(list.iter().all(|x| found.contains(x)));
}

#[test]
fn a_block_of_a_library_is_cut() {
    let numbers: Vec<u8> = (1..11).flat_map(|i| (1.0 / i as f64).to_le_bytes()).collect();
    let r = rom(&[(200..216).collect(), numbers, b"Illegal address\0\0Out of heap memory\0\0Stack overflow\0Termination request\0\0".to_vec()].concat(), LOAD);
    let a = 0x08000100;
    assert_eq!(inside(&r, a, r.end), [a + 16, a + 96].into());
}

/// As in one real game: 15 of 24 blocks begin with 1 and their size, the others are of a kind without a size.
#[test]
fn an_unpacker_is_believed_when_only_some_blocks_say_their_size() {
    for (sized, right) in [(15u32, true), (5, false)] { // a few can be chance
        let data: Vec<u32> = (0..24u32).flat_map(|i| (0..64u32).map(move |k| match k { 0 => 1, 1 if i < sized => 100 + i, _ => 0xABCD0000 + 0x100 * i + 4 * k })).collect();
        let r = Rom { rom: words(&data), base: START, folder: PathBuf::new(), end: START + 0x1800, words: data, code: vec![], behind: START, formats: Default::default() };
        play_with(|calls| calls.iter().map(|c| {
            let i = c[2] >> 8 & 255;
            if c[2] % 0x100 == 8 { Tried { ok: true, read: (c[2], c[2] + 40), at: 0, whole: true, data: vec![i as u8; 100 + i as usize] } } else { Tried::default() }
        }).collect());
        let pieces: Vec<u32> = (0..24).map(|i| START + i * 0x100).collect();
        let seen: Vec<Seen> = pieces.iter().map(|p| Seen { first: *p, end: p + 4, uses: MEMORY, who: [0x03000000].into() }).collect();
        let known = Functions::from([(0x03000000, crate::rom_calls::Function { thumb: false, ..Default::default() })]);
        let found = unpackers(&r, Path::new(""), &pieces, &seen, &known).unwrap();
        let found: Vec<_> = found.iter().map(|u| (u.function, u.skip, u.size, u.same.clone(), u.worked)).collect();
        assert_eq!(found, if right { vec![(0x03000000, 8, Some(1), [(0, 1)].into_iter().collect(), 15)] } else { vec![] });
    }
}

#[test]
fn a_function_that_stops_the_emulator_does_not_stop_the_search() {
    let once = |calls: &[Vec<u32>], _: f64| if calls[0][0] == 2 { Err(Bad::TooSlow) } else { Ok(calls.iter().map(|c| Tried { ok: true, at: c[1], ..Default::default() }).collect()) };
    let rows = call_each(&[vec![1, 5, 0, 0, 0, 9], vec![2, 6, 0, 0, 0, 9], vec![1, 7, 0, 0, 0, 9]], &once).unwrap();
    assert_eq!(rows.iter().map(|x| (x.ok, x.at)).collect::<Vec<_>>(), [(true, 5), (false, 0), (true, 7)]);
}

// ---- What proves itself without a function of the game. ----

/// Packed for the BIOS, without looking for anything that comes twice but the byte before.
fn lz(b: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (words(&[(b.len() as u32) << 8 | 0x10]), 0);
    while at < b.len() {
        let (mut flags, mut body) = (0u8, vec![]);
        for i in (0..8).rev() {
            let n = if at > 0 { b[at..].iter().take(18).take_while(|x| **x == b[at - 1]).count() } else { 0 };
            if n >= 3 {
                flags |= 1 << i;
                body.extend([(n as u8 - 3) << 4, 0]);
                at += n;
            } else if at < b.len() {
                body.push(b[at]);
                at += 1;
            }
        }
        out.push(flags);
        out.extend(body);
    }
    pad(out)
}

/// Four bits at a time and a tree in which every number has four bits.
fn huff(b: &[u8]) -> Vec<u8> {
    let tree = [&[15, 0, 0, 1, 1, 2, 2, 3, 0xC3, 0xC4, 0xC4, 0xC5, 0xC5, 0xC6, 0xC6, 0xC7][..], &(0..16).collect::<Vec<u8>>()].concat(); // 32 bytes with its size: 15 knots and 16 leaves
    let bits: Vec<u32> = b.iter().flat_map(|c| [c & 15, c >> 4]).flat_map(|n| (0..4).rev().map(move |i| (n >> i & 1) as u32)).collect();
    [words(&[(b.len() as u32) << 8 | 0x24]), tree, words(&bits.chunks(32).map(|x| x.iter().enumerate().fold(0, |n, (i, b)| n | b << (31 - i))).collect::<Vec<_>>())].concat()
}

fn film(frames: usize) -> Vec<u8> {
    let body: Vec<u8> = (0..=frames).flat_map(|i| [words(&[16 + i as u32]), halves([0xF1FA]), vec![0; 10 + i]].concat()).collect();
    let mut head = [words(&[128 + body.len() as u32]), halves([0xAF11, frames as u16, 120, 80])].concat();
    head.resize(128, 0);
    [head, body].concat()
}

#[test]
fn the_bios_unpacks() {
    let b = [noise(&mut Chance::new(3), 200), vec![0; 90], b"abc".repeat(30)].concat();
    for packed in [lz(&b), huff(&b), huff(&lz(&b))] {
        let (data, end) = unpack_bios(&[&packed[..], b"more"].concat()).unwrap();
        assert_eq!(data[..b.len()], b);
        assert!(packed.len() as i64 - end as i64 <= 3);
    }
    let row: Vec<u8> = (0..12).collect();
    assert_eq!(bios_once(&[words(&[32 << 8 | 0x30]), vec![0x80 | 17, 7, 11], row.clone()].concat()).unwrap().0, [vec![7; 20], row].concat());
    assert_eq!(bios_once(&[words(&[32 << 8 | 0x81]), vec![1; 32]].concat()).unwrap().0, (1..33).collect::<Vec<u8>>());
    for cut in [5, 40, lz(&b).len() - 40] {
        assert!(unpack_bios(&lz(&b)[..cut]).is_none());
    }
    assert!(unpack_bios(&[words(&[32 << 8 | 0x81]), vec![0; 64]].concat()).is_none(), "a difference alone proves nothing");
}

#[test]
fn packed_blocks_and_animations_are_found_by_their_ends() {
    let (mut rand, film) = (Chance::new(4), film(6));
    let mut blocks: Vec<Vec<u8>> = (0..9).map(|i| huff(&lz(&noise(&mut rand, 300 + 4 * i)))).collect();
    blocks.push(pad(film.clone()));
    blocks.push(vec![1; 40]);
    let at = places(0x08000100 + 4 * 11, &blocks);
    let r = rom(&[words(&at), blocks.concat()].concat(), LOAD);
    let how = formats(&r);
    assert_eq!(how.iter().map(|u| (u.format.unwrap(), u.worked)).collect::<BTreeMap<_, _>>(), [("animation", 1), ("bios", 9)].into());
    let packed = unpack(&r, Path::new("no.gba"), &follow(&r, &All::new()).unwrap(), &how, None).unwrap();
    assert_eq!(packed.iter().map(|(p, x)| (*p, x.end)).collect::<Vec<_>>(), at.iter().copied().zip(at[1..].iter().copied()).collect::<Vec<_>>());
    assert!(*packed[&at[9]].data == film);
    assert_eq!(name(&r, &with(&r, &packed).unwrap(), &packed, &[], &Functions::new())[&at[9]].0, "animation");
    assert_eq!(export("animation", &film), (".flc", film.clone()));
    assert_eq!(animation(&film[..film.len() - 1]), 0, "a frame is missing");
}

#[test]
fn equal_pieces_end_to_end() {
    let (size, count) = (0x100u32, 20u32);
    let first = 0x08000100 + 4 * count;
    let wild = first + 5 * size + 34; // a number in the last piece that looks like an address
    let mut rand = Chance::new(9);
    let mut cells: Vec<u8> = halves((0..128 * count).map(|_| rand.below(60) as u16));
    let last = (19 * size + 64) as usize;
    cells[last..last + 4].copy_from_slice(&wild.to_le_bytes());
    let r = rom(&[words(&(0..count).map(|i| first + i * size).collect::<Vec<_>>()), cells, noise(&mut rand, 0x9000)].concat(), LOAD);
    let mut pieces: BTreeSet<u32> = follow(&r, &All::new()).unwrap().into_iter().chain([wild]).collect();
    assert_eq!(strays(&r, &pieces), [wild].into());
    pieces.remove(&wild);
    let seen = [2, 7].map(|i| Seen { first: first + i * size, end: first + (i + 1) * size, uses: 1 | 1 << 2, who: [0x08000010].into() });
    let kinds = name(&r, &pieces.into_iter().collect::<Vec<_>>(), &All::new(), &seen, &Functions::new());
    assert!((0..count - 1).all(|i| kinds[&(first + i * size)].0 == "maps"));
}

#[test]
fn a_picture_in_rows_and_one_of_tiles() {
    let dots: Vec<u8> = (0..160).flat_map(|y| (0..240).map(move |x| ((x / 9 + y / 7) % 23 * 5 + 1) as u8)).collect();
    let tiles: Vec<u8> = (0..20 * 30 * 8).flat_map(|i| { let at = (i / 240 * 8 + i % 8) * 240 + i / 8 % 30 * 8; dots[at..at + 8].to_vec() }).collect();
    assert!(screen(&dots) && !screen(&tiles));
    let (ending, made) = export("bitmap", &dots);
    assert_eq!((ending, back(ending, &made).unwrap() == dots, pixels(&made).map(|x| (x.0, x.1))), (".screen.png", true, Some((240, 160))));
    let packed = All::from([block(tiles, 0x08000100, 0x100)].map(|(p, x)| (p, Packed { format: Some("bios"), ..x })));
    let r = rom(&noise(&mut Chance::new(1), 0x200), LOAD);
    assert_eq!(name(&r, &[0x08000100, 0x08000200], &packed, &[], &Functions::new())[&0x08000100].0, "tiles");
}

/// The packing of this game is nobody's: pairs of (how often, value), and the size in front.
const GAME: &str = r"typedef unsigned u; typedef unsigned char u8; typedef unsigned short u16;
#define N __attribute__((noinline))
extern const u *const list[]; extern const u16 colours[256];
N void grow(u8 *to, const u8 *from) { for (u n = *from++; n; n = *from++) { u v = *from++; while (n--) *to++ = v; } }
N void copy(u16 *to, const u16 *from, u n) { while (n--) *to++ = *from++; }
int game_main(void) {
  *(volatile u16 *)0x04000000 = 0x0100; *(volatile u16 *)0x04000008 = 31 << 8;
  copy((u16 *)0x05000000, colours, 256);
  for (u i = 0;; i = (i + 1) % 12) { const u *p = list[i]; grow((u8 *)0x02000000, (const u8 *)(p + 2)); copy((u16 *)0x06000000, (const u16 *)0x02000000, p[1] / 2); }
}
";

#[test]
fn the_unpacker_of_an_unknown_game_is_found() {
    use crate::made::{CRT, GBA, link};
    if emulator().is_err() {
        return println!("the GBA emulator is not built");
    }
    let (mut r, mut blocks, mut source) = (Chance::new(4), vec![], GAME.to_owned());
    for i in 0..12 {
        let mut runs: Vec<(usize, u8)> = (0..40).map(|_| (r.from_to(4, 200), r.below(256) as u8)).collect();
        let size: usize = runs.iter().map(|x| x.0).sum();
        runs.push(((size + 1).next_multiple_of(64) - size, 7));
        blocks.push(runs.iter().flat_map(|(n, v)| vec![*v; *n]).collect::<Vec<u8>>());
        let packed = pad([runs.iter().flat_map(|(n, v)| [*n as u8, *v]).collect(), vec![0]].concat());
        let numbers: Vec<String> = crate::bytes::words(&packed).iter().map(|x| format!("{x}u")).collect();
        source += &format!("const u b{i}[] = {{ 77, {}, {} }};\n", blocks[i].len(), numbers.join(", "));
    }
    let row = |x: &mut dyn Iterator<Item = String>| x.collect::<Vec<_>>().join(", ");
    source += &format!("const u *const list[] = {{ {} }};\nconst u16 colours[256] = {{ {} }};\n", row(&mut (0..12).map(|i| format!("b{i}"))), row(&mut (0..256).map(|i| ((i * 97) & 32767).to_string())));
    let t = tempfile::tempdir().unwrap();
    let (data, names) = link(&t.path().join("gba"), START, &[("crt.s", CRT), ("game.c", &source)], GBA);
    let cart = t.path().join("cart.gba");
    std::fs::write(&cart, &data).unwrap();
    let at: BTreeSet<u32> = names.values().copied().collect();
    std::fs::write(t.path().join("functions.tsv"), at.iter().map(|a| format!("FUN_{a:08x}\t{a:08x}\tT\t{a:08x}-{:08x}\tr0:4,r1:4\t0\n", a + 0x1F)).collect::<String>()).unwrap();
    std::fs::write(t.path().join("pcode.tsv"), (START..at.last().unwrap() + 0x100).step_by(4).map(|a| format!("P\tLOAD\tr:20:4\tc:{a:x}:4\n")).collect::<String>()).unwrap();
    let m = Rom::new(t.path(), data.clone()).unwrap();
    let starts: BTreeSet<u32> = m.words.iter().copied().filter(|x| m.inside(*x) && x % 4 == 0 && m.word(*x) == 77).collect();
    assert_eq!(starts.len(), 12);
    let known: Functions = at.iter().map(|a| (*a as u64, crate::rom_calls::Function { address: *a as u64, thumb: true, ..Default::default() })).collect();
    let colours = START + data.windows(8).position(|x| x == halves([0, 97, 194, 291])).unwrap() as u32;
    let pieces: Vec<u32> = starts.iter().copied().chain([START, colours]).collect::<BTreeSet<_>>().into_iter().collect();
    let seen = watch(&cart, t.path(), 1, 300).unwrap();
    let how = unpackers(&m, &cart, &pieces, &seen, &known).unwrap();
    assert_eq!((how[0].function & !1, how[0].order, how[0].skip, how[0].size, how[0].same.clone()), (names["grow"], 0, 8, Some(1), [(0, 77)].into_iter().collect()));
    let packed = unpack(&m, &cart, &pieces, &how, None).unwrap();
    assert_eq!(packed.keys().copied().collect::<BTreeSet<_>>(), starts);
    assert!(packed.iter().all(|(p, x)| x.data.len() as u32 == m.word(p + 4) && blocks.contains(&x.data)));
    let kinds = name(&m, &pieces, &packed, &seen, &Functions::new());
    assert!(starts.iter().all(|p| kinds[p].0 == "tiles"));
    assert_eq!(kinds[&colours].0, "colours");
}

#[test]
fn lz10_checks_source_distance_and_exact_output_length() {
    let mut packed = lz(&[3; 96]);
    assert_eq!(lz10_span(&packed), Some(18)); // two trailing alignment bytes
    assert_eq!(lz10_span(&packed[..17]), None);
    packed[1] = 95;
    assert_eq!(lz10_span(&packed), None);
    packed[1] = 96;
    packed[4] = 0x80;
    assert_eq!(lz10_span(&packed), None);
}

#[test]
fn palette_dma_requires_all_three_writes_and_checks_bounds() {
    let mut image = halves([0x4905,0x4806,0xe000,0xffff,0x6008,0x20a0,0x04c0,0x6048,0x4803,0x6088,0,0]);
    image.extend(words(&[0x040000d4,START+40,0x80000100]));
    image.resize(552,0);
    assert_eq!(palette_dma(&image,START,START),Some((START+40,START+552)));
    image[32]=1;
    assert_eq!(palette_dma(&image,START,START),None);
    image[32]=0;
    image[8]=0;
    assert_eq!(palette_dma(&image,START,START),None);
}

#[test]
fn palette_evidence_stops_at_invalid_banks() {
    let mut image = halves(0..768);
    image[1025] |= 128;
    assert_eq!(palette_banks(&image),1024);
    assert_eq!(palette_banks(&[0;512]),0);
}

#[test]
fn sound_spans_require_ordered_and_terminated_records() {
    let mut b = vec![0;16];
    b.extend([0xbc,0,0,0xb1,0xbc,0,0,0xb1]);
    b.extend(words(&[0x80000002,START,START+16,START+20]));
    assert_eq!(sound_spans(&b,START,24).unwrap().len(),2);
    b[19]=0;
    assert!(sound_spans(&b,START,24).is_none());
    b[19]=0xb1;
    b[36]=15;
    assert!(sound_spans(&b,START,24).is_none());
}
#[test]
fn extended_sound_header_requires_four_valid_track_boundaries() {
    let mut b=vec![0;16];
    for _ in 0..4 { b.extend([0xbc,0,0,0xb1]); }
    b.extend(words(&[0x80824204,START,START+16,START+20,START+24,START+28]));
    assert_eq!(sound_spans(&b,START,32).unwrap().len(),4);
    b[32]=3;
    assert!(sound_spans(&b,START,32).is_none());
}

#[test]
fn standard_sound_header_without_reverb_requires_valid_track_boundaries() {
    let mut b = vec![0; 16];
    b.extend([0xbc, 0, 0, 0xb1, 0xbc, 0, 0, 0xb1]);
    b.extend(words(&[0x00820002, START, START + 16, START + 20]));
    assert_eq!(sound_spans(&b, START, 24).unwrap().len(), 2);
    b[19] = 0;
    assert!(sound_spans(&b, START, 24).is_none());
}

#[test]
fn lz10_sequence_accepts_aligned_back_to_back_blocks_and_rejects_gaps() {
    let one = lz(&[3; 96]);
    let mut seq = one.clone();
    seq.resize(seq.len().next_multiple_of(4), 0);
    seq.extend(&one);
    seq.resize(seq.len().next_multiple_of(4), 0);
    assert_eq!(lz10_sequence(&seq), Some(seq.len()));
    let mut bad = seq.clone();
    bad[one.len()] = 0x42;
    assert_eq!(lz10_sequence(&bad), None);
    let mut single_padded = one.clone();
    single_padded.extend([0xff, 0xff, 0xff, 0xff]);
    assert_eq!(lz10_sequence(&single_padded), Some(18));
}

#[test]
fn sentinel_i16_curve_validates_smoothness_and_terminator() {
    let vals: Vec<i16> = (-8..=10).chain([0x7fff, 0]).collect();
    let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(sentinel_i16_curve(&bytes), Some(bytes.len()));
    let mut bad = bytes.clone();
    bad[0..2].copy_from_slice(&500i16.to_le_bytes());
    assert_eq!(sentinel_i16_curve(&bad), None);
    let no_term: Vec<u8> = (-8..=10i16).flat_map(|v| v.to_le_bytes()).collect();
    assert_eq!(sentinel_i16_curve(&no_term), None);
}

#[test]
fn embedded_gba_header_requires_logo_and_valid_checksum() {
    let mut image = vec![0u8; 0x300];
    image[3] = 0xea;
    image[4..0xa0].iter_mut().enumerate().for_each(|(i, b)| *b = (i as u8).wrapping_mul(7).wrapping_add(3));
    image[0xb2] = 0x96;
    // Place valid embedded copy at 0x100
    image.copy_within(0..0xc0, 0x100);
    let sum = image[0x1a0..0x1bd].iter().fold(0x19u8, |a, &b| a.wrapping_add(b));
    image[0x1bd] = 0u8.wrapping_sub(sum);
    let r = Rom { words: crate::bytes::words(&image), rom: image, base: START, folder: PathBuf::new(), end: START + 0x300, code: vec![], behind: START + 0x300, formats: Default::default() };
    assert!(embedded_gba_header(&r, START + 0x100));
    let mut bad = r.rom.clone();
    bad[0x1bd] ^= 1;
    let r_bad = Rom { words: crate::bytes::words(&bad), rom: bad, base: START, folder: PathBuf::new(), end: START + 0x300, code: vec![], behind: START + 0x300, formats: Default::default() };
    assert!(!embedded_gba_header(&r_bad, START + 0x100));
}

#[test]
fn ptr_count_table_requires_aligned_data_ptrs_and_null_terminator() {
    let mut image = vec![0u8; 0x200];
    for i in 0..4u32 {
        let base = (i * 8) as usize;
        image[base..base + 4].copy_from_slice(&(START + 0x100 + i * 4).to_le_bytes());
        image[base + 4..base + 8].copy_from_slice(&(8u32 + i).to_le_bytes());
    }
    let r = Rom { words: crate::bytes::words(&image), rom: image, base: START, folder: PathBuf::new(), end: START + 0x200, code: vec![], behind: START + 0x200, formats: Default::default() };
    assert_eq!(ptr_count_table(&r, START, START + 0x80), Some(40));
    assert_eq!(ptr_count_table(&r, START, START + 32), None);
}
