//! Reading what comes in: cartridges, headers, story scripts and C sources. Python makes the examples and says what is right.
//! Real games: put their paths in ROM2RUST_GAMES (with ";" between them). They are read from there and nothing of them is kept.
mod both;
use both::*;
use rom2rust::roms::{self, Rom};
use rom2rust::{bytes, intake, relatives, sources, story};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const TOP: &str = "
import hashlib, json, random, struct, sys, zipfile
from pathlib import Path
sys.stdout.reconfigure(encoding='utf8', newline='\\n')
from pipeline import roms, intake, relatives, sources, story
sha = lambda b: hashlib.sha1(bytes(b)).hexdigest()
def about(make):
    try:
        r = make()
    except (ValueError, struct.error) as e:
        return 'ERROR ' + str(e)
    return r and '\\n'.join([f'{r.base:x} {r.processor} {r.writable} {sha(r.image)}', *r.notes, *(f'{n} {at:x} {shared} {sha(b)}' for n, at, b, shared in r.parts), *r.plan])
";

fn ask(code: &str, args: &[&Path]) -> Value {
    let top = format!("import sys; sys.path[:0]=[{:?}, {:?}]\n{TOP}\n{code}", repo(), repo().join("tests"));
    let done = Command::new("python").args(["-I", "-X", "utf8", "-c", &top]).args(args).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    serde_json::from_slice(&done.stdout).unwrap()
}

fn sha(b: &[u8]) -> String {
    bytes::hex(&Sha1::digest(b))
}

fn about(made: Result<Option<Rom>, String>) -> Value {
    let r = match made {
        Err(e) => return json!(format!("ERROR {e}")),
        Ok(None) => return Value::Null,
        Ok(Some(r)) => r,
    };
    let yes = |x: bool| if x { "True" } else { "False" };
    let mut out = vec![format!("{:x} {} {} {}", r.base, r.processor, yes(r.writable), sha(&r.image))];
    out.extend(r.notes);
    out.extend(r.parts.iter().map(|p| format!("{} {:x} {} {}", p.name, p.at, yes(p.shared), sha(&p.body))));
    out.extend(r.plan);
    json!(out.join("\n"))
}

fn alike(name: &str, new: &Value, old: &Value) {
    if new == old {
        return;
    }
    let (a, b) = (new.as_str().map_or(new.to_string(), str::to_owned), old.as_str().map_or(old.to_string(), str::to_owned));
    let differ: Vec<_> = a.lines().zip(b.lines()).filter(|(x, y)| x != y).take(5).collect();
    panic!("{name}: {} lines in Rust, {} in Python. {differ:#?}", a.lines().count(), b.lines().count());
}

const EXAMPLES: &str = "
from test_roms import *
t = Path(sys.argv[1]); rng = random.Random(4); said = {}
def add(name, data):
    (t / name).write_bytes(bytes(data))
code = {}
gba, _ = link(t / 'gba', 0x08000000, {'crt.s': CRT, 'game.c': GAME})
main, _ = link(t / 'nds', 0x02000000, {'game.c': GAME}, 'arm946e-s', 'thumbv5te-none-eabi'); easy = bytes(1200) + b'attack' * 90 + bytes(100) + main; main += bytes(700)
module = struct.pack('<3I', 0x01FF8000, 12, 64) + main[:12] + easy
head = struct.pack('<9I', 0x02000000 + 36, 0x02000000 + 48, 0x02000000 + 48, 0, 0, 0xAAAAAAAA, 0, 0xDEC00621, 0x2106C0DE)
plain = head.replace(struct.pack('<I', 0xAAAAAAAA), bytes(4)) + module
packed = pack(head + module, 48)
packed = packed.replace(struct.pack('<I', 0xAAAAAAAA), struct.pack('<I', 0x02000000 + len(packed)))
add('a.gba', gba); add('b.gba', gba.ljust(0x30000, b'\\xff')); add('ram.gba', gba.replace(b'\\x00\\x08', b'\\x00\\x02') + struct.pack('<64I', *[0x02000080] * 64))
part = main[:len(main) // 2 & ~3]
add('a.nds', ds_rom(main, 0x02000000, [])); add('b.nds', ds_rom(plain, 0x02000000, [(0x02100000, len(part), part, False), (0x02100000, len(easy), pack(easy, 64), True)]))
add('c.nds', ds_rom(packed, 0x02000000, [])); add('d.nds', ds_rom(rng.randbytes(0x4000), 0x02000000, []))
bank = bytes.fromhex('20048060A207861260').ljust(0x4000, b'\\xff')
for mapper, count in ((0, 0), (2, 2), (4, 5), (5, 3), (7, 3), (66, 7), (206, 1)):
    add(f'{mapper}.nes', nes_rom(b''.join(bank[:0x2000] + rng.randbytes(0x2000) for _ in range(count)) + nes_program(), mapper))
g = genesis_rom(); add('a.md', g); add('b.smd', bytes(512) + b''.join(g[i:i + 0x4000][1::2] + g[i:i + 0x4000][0::2] for i in range(0, len(g), 0x4000)))
add('c.md', g[:0x300] + bytes(b for _ in range(9000) for b in rng.choice((b'\\x4e\\xb9\\0\\0', b'\\x61\\x10', b'\\x4e\\x75', b'\\x48\\xe7', b'\\x61\\0\\xff\\xf0', b'\\x4e\\xba\\1\\0', b'\\x12\\x34'))))
half = lambda: b''.join(struct.pack('<H', x) for _ in range(6000) for x in rng.choice(((0xB500,), (0xBD00,), (0x4770,), (0x46C0,), (0,), (0xF000 | rng.randrange(8), 0xF800 | rng.randrange(2048)), (0xF7FF, 0xE800 | rng.randrange(2048)), (0x4800 | rng.randrange(40),), (0xE7FE,), (rng.randrange(65536),))))
word = lambda base: b''.join(struct.pack('<I', x & 0xFFFFFFFF) for i in range(3000) for x in rng.choice(((base + rng.randrange(0x9000),), (0xE92D4010,), (0xE12FFF1E,), (0xE8BD8010,), (0xEB000000 | rng.randrange(4000),), (0xFA000000 | rng.randrange(1 << 25),), (rng.randrange(0x8000) * 2 + 1 - i * 4,), (0x03000000 + rng.randrange(400) * 4,), (0xE59FC008, 0xE2400008, 0xE08FC00C, 0xE12FFF1C, rng.randrange(4000)))))
def table():
    own = 0x9000
    return b''.join(struct.pack('<I', rng.choice((0, rng.randrange(0x4000) * 2 + 1 - own)) & 0xFFFFFFFF) for _ in range(200))
for i in range(40):  # nonsense that looks like code
    body = bytes(0xC0) + struct.pack('<4I', 0, 0x08005000 + i * 4, 0x03000000, 0x400) + half() + word(0x08000000) + table() * 2
    add(f'r{i}.gba', body)
    add(f'r{i}.nds', ds_rom(half() + word(0x02000000), 0x02000000, [(0x02080000, 0x5000, word(0x02080000)[:0x5000], False), (0x02080000, 0x5000, half(), False)]))
files = sorted(p for p in t.iterdir() if p.is_file())
for p in list(files):  # cut off or changed
    data = bytearray(p.read_bytes())
    for i in range(3):
        for _ in range(rng.randrange(1, 40)):
            data[rng.choice((rng.randrange(len(data)), rng.randrange(min(len(data), 0x200))))] = rng.randrange(256)
        add(f'x{i}{p.name}', data if i else data[:rng.randrange(len(data))])
ram = bytearray(rng.randbytes(0x8000)); ram[0x100:0x500] = (t / 'r1.gba').read_bytes()[0x7000:0x7400]; (t / 'm.iwram.bin').write_bytes(ram)
";

const KIND: &str = "kind = {'.gba': 'gba', '.nds': 'nds', '.nes': 'nes', '.md': 'genesis', '.smd': 'genesis'}.get\n";

fn kind(p: &Path) -> &'static str {
    match p.extension().unwrap().to_str().unwrap() { "gba" => "gba", "nds" => "nds", "nes" => "nes", "md" | "smd" => "genesis", _ => "" }
}

#[test]
fn cartridges() {
    let t = tempfile::tempdir().unwrap();
    let memory = t.path().join("m");
    let old = ask(&format!("{EXAMPLES}{KIND}print(json.dumps({{p.name: [about(lambda: roms.prepare(p, kind(p.suffix), str(t / 'm'))), about(lambda: roms.prepare(p, kind(p.suffix)))] for p in t.iterdir() if kind(p.suffix)}}))"), &[t.path()]);
    let old = old.as_object().unwrap();
    assert!(old.len() > 250, "{}", old.len());
    for (name, right) in old {
        let p = t.path().join(name);
        alike(name, &about(roms::prepare(&p, kind(&p), memory.to_str().unwrap())), &right[0]);
        alike(name, &about(roms::prepare(&p, kind(&p), "")), &right[1]);
    }
    let good = old.values().filter(|x| !x[0].as_str().unwrap().starts_with("ERROR")).count();
    assert!(good > 200 && old.values().any(|x| x[0].as_str().unwrap().contains("ewram_code") || x[0].as_str().unwrap().contains("iwram_code")), "{good}");
    // what Ghidra gets
    let rom = roms::prepare(&t.path().join("b.nds"), "nds", "").unwrap().unwrap();
    let (a, b) = (t.path().join("new"), t.path().join("old"));
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let (image, import, scripts) = roms::ghidra_arguments(&rom, "é b!(1).nds", &a).unwrap();
    let right = ask("r = roms.prepare(Path(sys.argv[1]), 'nds'); a, b, c = roms.ghidra_arguments(r, 'é b!(1).nds', Path(sys.argv[2])); print(json.dumps([str(a), b, c]))", &[&t.path().join("b.nds"), &b]);
    let plain = |v: String| v.replace(&*a.to_string_lossy().replace('\\', "\\\\"), &b.to_string_lossy().replace('\\', "\\\\"));
    assert_eq!(plain(json!([image, import, scripts]).to_string()), right.to_string());
    let plan = a.join("plan.txt");
    fs::write(&plan, fs::read_to_string(&plan).unwrap().replace(&*a.to_string_lossy(), &b.to_string_lossy())).unwrap();
    same_files(&a, &b);
}

#[test]
fn what_a_file_is() {
    let t = tempfile::tempdir().unwrap();
    let old = ask(&format!("{EXAMPLES}
def iso(files, system=b''):
    out = bytearray(0x20 * 2048); out[0x8001:0x8006] = b'CD001'; out[0x8008:0x8010] = system.ljust(8)[:8]; out[0x8028:0x8032] = b'VOLUME ONE'
    def record(name, lba, n, folder=0):
        name = name.encode(); body = bytearray(33 + len(name) + (len(name) + 1) % 2); body[0] = len(body); body[2:6] = struct.pack('<I', lba); body[10:14] = struct.pack('<I', n); body[25] = folder * 2; body[32] = len(name); body[33:33 + len(name)] = name
        return bytes(body)
    root, sub, at = b'', b'', 0x20
    for name, data in files:
        up, _, last = name.rpartition('/')
        r = record(last + ';1', at, len(data))
        if up: sub += r; folder = up
        else: root += r
        out += data.ljust(-(-len(data) // 2048) * 2048, b'\\0'); at += -(-len(data) // 2048)
    if sub: root += record(folder, 19, 2048, 1); out[19 * 2048:19 * 2048 + len(sub)] = sub
    out[18 * 2048:18 * 2048 + len(root)] = root; out[16 * 2048 + 156:16 * 2048 + 190] = record('\\0', 18, 2048, 1)[:34]
    return bytes(out)
add('psp.iso', iso([('SYSDIR/EBOOT.BIN', b'~PSP' + bytes(99)), ('SYSDIR/BOOT.BIN', bytes(99)), ('SYSDIR/A.PRX', b'\\x7fELF' + bytes(3000)), ('SYSDIR/B.PRX', b'~SCE')], b'PSP GAME'))
add('ps3.iso', iso([('PS3_GAME/X', b'x')])); add('ps2.iso', iso([('SYSTEM.CNF', b'BOOT2 = x')])); add('ps1.bin', iso([('system.cnf', b'BOOT = x')])); add('none.iso', iso([('A', b'x')]))
box = bytearray(0x11000); box[0x10000:0x10014] = b'MICROSOFT*XBOX*MEDIA'; add('box.iso', box)
heads = [b'FWS\\x09', b'CWS', b'\\0asm\\1\\0\\0\\0', b'\\0asm', b'MZ' + bytes(58) + struct.pack('<I', 64) + b'PE\\0\\0\\x64\\x86' + bytes(30), b'MZ' + bytes(70), b'PS-X EXE', b'~PSP', b'SCE\\0', b'\\xca\\xfe\\xba\\xbe', b'WBFS', b'RVZ\\1',
         b'PFS0', b'CISO', b'\\0PBP', b'\\x37\\x80\\x40\\x12' + b'N64 game title here ' * 4, b'XEX2' + bytes(16) + struct.pack('>3I', 1, 0x3FF, 0x40) + bytes(36) + b'\\0\\1\\0\\1', b'XEX2' + bytes(60), bytes(0x1C) + b'\\xc2\\x33\\x9f\\x3d' + b'Cube' * 30, bytes(0x18) + b'\\x5d\\x1c\\x9e\\xa3' + b'Wii ' * 30, bytes(0x100) + b'NCSD', bytes(0x100) + b'HEAD', b'', b'x']
for e, m, f, seven in ((1, 8, 0x00A20000, 0), (1, 8, 0x00920000, 0), (2, 0x15, 0, 0x66), (1, 0x28, 0, 0), (1, 99, 0, 0)):
    k = '<' if e == 1 else '>'; heads.append(b'\\x7fELF' + bytes([1, e, 1, seven]) + bytes(10) + struct.pack(k + 'H', m) + bytes(16) + struct.pack(k + 'I', f) + bytes(20))
for i, h in enumerate(heads): add(f'h{{i}}.bin2', h)
for i, e in enumerate('apk aab ipa dol wbfs rvz nro nso nsp xci xex xiso 3ds cia iso cso pbp dsi gbc gb z64 sfc smc md cdi gdi saturn cue chd bin txt GBA NDS'.split()): add(f'e{{i}}.{{e}}', bytes(rng.choices(range(256), k=0x900 + 512 * (i % 2)))); add(f's{{i}}.{{e}}', b'ab')
def what(p):
    try: return list(intake.detect_platform(p))
    except struct.error as e: return str(e)
print(json.dumps({{p.name: what(p) for p in t.iterdir() if p.is_file()}}))"), &[t.path()]);
    for (name, right) in old.as_object().unwrap() {
        let new = intake::detect_platform(&t.path().join(name)).map_or_else(|e| json!(e), |(id, facts)| json!([id, facts]));
        assert_eq!(new.to_string(), right.to_string(), "{name}: Rust is left");
    }
    let found: std::collections::HashSet<_> = old.as_object().unwrap().values().filter_map(|x| x[0].as_str()).collect();
    assert!(found.len() == 25, "{found:?}");

    // the whole command, in a folder of its own
    let root = tempfile::tempdir().unwrap();
    fs::copy(repo().join("platforms.json"), root.path().join("platforms.json")).unwrap();
    for name in ["a.gba", "psp.iso", "h0.bin2", "h22.bin2"] {
        let file = t.path().join(name);
        let args: [&OsStr; 2] = ["intake".as_ref(), file.as_ref()];
        let env: [(&str, &OsStr); 1] = [("ROM2RUST_ROOT", root.path().as_os_str())];
        let (new, out) = (rust(&args, &env), root.path().join("output/intake"));
        let kept = files(&out);
        fs::remove_dir_all(&out).unwrap();
        let old = Command::new("python").args(["-I", "-X", "utf8", "-c", &format!("import sys; sys.path.insert(0,{:?})\nfrom pathlib import Path\nfrom pipeline import intake; intake.intake(sys.argv[1], Path(sys.argv[2]))", repo())]).args([&file, &out]).output().unwrap();
        assert_eq!(new.out, String::from_utf8(old.stdout).unwrap().replace("\r\n", "\n"), "{}", String::from_utf8_lossy(&old.stderr));
        for (a, b) in kept.iter().zip(files(&out)) {
            assert_eq!((&a.0, String::from_utf8_lossy(&a.1)), (&b.0, String::from_utf8_lossy(&b.1)), "{name}");
        }
        assert_eq!(kept.len(), 4);
        fs::remove_dir_all(&out).unwrap();
    }
    let said = rust(&["intake".as_ref(), t.path().join("no").as_ref()], &[("ROM2RUST_ROOT", root.path().as_os_str())]);
    assert!(said.code == 1 && said.out.starts_with("Check failed: "));
}

/// Changed copies of a game, and what each says about the others.
#[test]
fn relatives_of_a_game() {
    let t = tempfile::tempdir().unwrap();
    let old = ask("
from test_relatives import *
import contextlib
at = Path(sys.argv[1]); relatives.KNOWN = at / 'kept'; games = at / 'games'; games.mkdir(); rng = random.Random(3)
def rom(name, source, data=b'', symbols=False):
    code, _ = link(at / name, 0x08000000, {'crt.s': CRT, 'game.c': source}); (games / f'{name}.gba').write_bytes(code.ljust(0x4000, b'\\0') + data)
    if symbols: shutil.copy(at / name / 'a.elf', games / f'{name}.elf')
numbers, data = [rng.randrange(1 << 20) for _ in NAMES], rng.randbytes(40000)
rom('Old', game(numbers, twins=True), data, True); numbers[2] += 12345
rom('new', game(numbers, 'N u32 added(u32 a) { return first(a ^ 77) * 5 + first(a); }\\n', twins=True), rng.randbytes(64) + data)
rom('other', game([rng.randrange(1 << 20) for _ in NAMES]), rng.randbytes(40000))
code, _ = link(at / 'ds', 0x02000800, {'game.c': game([7 ** i + 999 for i in range(6)])}, cpu='arm946e-s', target='thumbv5te-none-eabi')
(games / 'e.nds').write_bytes(ds_rom(random.Random(1).randbytes(0x800) + code, 0x02000000, [], entry=0x02000800))
boy = b''.join(rng.choice((b'\\xcd\\x12\\x34', b'\\xc9', b'\\xc3', bytes([rng.randrange(256)]))) for _ in range(9000)); (games / 'b.gbc').write_bytes(boy); (games / 'c.gb').write_bytes(boy[:5000] + b'\\xcd\\x44\\x55' + boy[5003:])
with zipfile.ZipFile(games / 'z.zip', 'w', zipfile.ZIP_DEFLATED) as z: z.write(games / 'other.gba', 'in/Zipped.GBA'); z.writestr('read.txt', 'x')
with zipfile.ZipFile(games / 'two.zip', 'w') as z: z.writestr('a.gba', 'x'); z.writestr('b.nds', 'x')
(games / 'bad.zip').write_bytes(b'no zip'); (games / 'short.gba').write_bytes(b'x')
(at / 'a.sym').write_text('08000204 g 00000010 Main\\n03001234 l 00000000 gCount\\n'); (at / 'a.map').write_text(' .text          0x08000200      0x100 main.o\\n                0x08000204                Main\\n                0x0800020c                . = 1\\n')
said = [relatives.identify(games / n, p) for n, p in (('new.gba', [games]), ('Old.gba', []), ('c.gb', []), ('e.nds', []), ('z.zip', []))]
print(json.dumps([said, [[f'{a:x}', b] for a, b in sorted(relatives.names(games / 'new.gba').items())], [relatives.symbols(p) for p in (at / 'a.sym', at / 'a.map', games / 'Old.elf')]]))
", &[t.path()]);
    let games = t.path().join("games");
    let root = t.path().join("root");
    let new: Vec<String> = [("new.gba", vec![games.clone()]), ("Old.gba", vec![]), ("c.gb", vec![]), ("e.nds", vec![]), ("z.zip", vec![])].iter().map(|(n, p)| relatives::identify(&root, &games.join(n), p).unwrap()).collect();
    let known = relatives::known(&root);
    for (a, b) in new.iter().zip(old[0].as_array().unwrap()) {
        assert_eq!(a.replace(&*known.to_string_lossy(), &t.path().join("kept").to_string_lossy()), b.as_str().unwrap());
    }
    assert!(new[0].contains("Left out two.zip: two.zip has 2 ROMs in it.") && new[0].contains("Names from Old.gba"), "{}", new[0]);
    same_files(&known, &t.path().join("kept"));
    let names: Vec<_> = relatives::names(&root, &games.join("new.gba")).unwrap().into_iter().map(|(a, b)| json!([format!("{a:x}"), b])).collect();
    assert_eq!(json!(names), old[1]);
    let symbols: Vec<_> = [t.path().join("a.sym"), t.path().join("a.map"), games.join("Old.elf")].iter().map(|p| relatives::symbols(p).unwrap()).collect();
    assert_eq!(json!(symbols).to_string(), old[2].to_string());
}

/// ROM2RUST_GAMES. Slow in Python, so only when asked.
#[test]
fn real_games() {
    let Some(games) = std::env::var_os("ROM2RUST_GAMES") else { return };
    let games: Vec<PathBuf> = std::env::split_paths(&games).collect();
    std::thread::scope(|scope| {
        for p in &games {
            scope.spawn(move || {
                let t = tempfile::tempdir().unwrap();
                let old = ask("p = Path(sys.argv[1]); kind = {'.gba': 'gba', '.nds': 'nds'}.get(p.suffix.lower(), '')\nrelatives.KNOWN = Path(sys.argv[2])\nr = about(lambda: roms.prepare(p, kind)); relatives.study(p); print(json.dumps([r, list(intake.detect_platform(p))]))", &[p, &t.path().join("old")]);
                let began = std::time::Instant::now();
                let kind = match p.extension().unwrap().to_str().unwrap() { "gba" => "gba", "nds" => "nds", _ => "" };
                let (new, what) = (about(roms::prepare(p, kind, "")), intake::detect_platform(p).unwrap());
                let study = relatives::study(t.path(), p).unwrap();
                println!("{:?}: {} functions, {:?}", p.file_name().unwrap(), study.functions.len(), began.elapsed());
                alike("plan", &new, &old[0]);
                assert_eq!(json!([what.0, what.1]).to_string(), old[1].to_string());
                same_files(&relatives::known(t.path()), &t.path().join("old"));
            });
        }
    });
}

#[test]
fn story_scripts() {
    let old = ask("
rng = random.Random(8); out = []
def say(f):
    try: return f()
    except story.StoryError as e: return 'ERROR ' + str(e)
for i in range(1500):
    d = story.WIDE if i % 2 else story.SHORT
    data = bytes(rng.choice((0, 1, 2, 5, 17, 18, 19, 20, 27, 28, 29, 30, 31, rng.randrange(256))) if rng.random() < .7 else rng.randrange(6) for _ in range(rng.randrange(1, 40))) + bytes([17])
    r = say(lambda: story.read_code(data, d)); w = None
    if not isinstance(r, str): r = [[[o.code, list(o.args)] for o in r[0]], r[1]]; w = [say(lambda: story.write_code([story.Op(c, tuple(a)) for c, a in r[0]], x).hex()) for x in (story.SHORT, story.WIDE)]
    out.append([data.hex(), r, w])
packs = []
for i in range(250):
    data = b''.join(rng.choice((b'attack', b'item', rng.randbytes(rng.randrange(6)), bytes(rng.randrange(20)))) for _ in range(rng.randrange(60)))
    p = story.pack(data); bad = bytearray(p); bad[rng.randrange(len(bad))] ^= 1 << rng.randrange(8); u = say(lambda: story.unpack(bytes(bad)))
    packs.append([data.hex(), p.hex(), bytes(bad).hex(), u if isinstance(u, str) else [u[0].hex(), u[1]]])
print(json.dumps([out, packs]))", &[]);
    let raw = |v: &Value| -> Vec<u8> { v.as_str().unwrap().as_bytes().as_chunks::<2>().0.iter().map(|x| u8::from_str_radix(std::str::from_utf8(x).unwrap(), 16).unwrap()).collect() };
    let error = |e: String| json!(format!("ERROR {e}"));
    let mut good = 0;
    for (i, row) in old[0].as_array().unwrap().iter().enumerate() {
        let read = story::read_code(&raw(&row[0]), if i % 2 == 1 { &story::WIDE } else { &story::SHORT });
        let new = read.clone().map_or_else(error, |(ops, used)| json!([ops.iter().map(|o| json!([o.code, o.args.iter().map(|a| *a as i64).collect::<Vec<_>>()])).collect::<Vec<_>>(), used]));
        assert_eq!(new, row[1], "{}", row[0]);
        if let Ok((ops, _)) = read {
            good += 1;
            assert_eq!(json!([story::SHORT, story::WIDE].map(|d| story::write_code(&ops, &d).map_or_else(error, |b| json!(bytes::hex(&b))))), row[2], "{}", row[0]);
        }
    }
    assert!(good > 200, "{good}");
    for row in old[1].as_array().unwrap() {
        assert_eq!(bytes::hex(&story::pack(&raw(&row[0]))), row[1].as_str().unwrap());
        assert_eq!(story::unpack(&raw(&row[2])).map_or_else(error, |(b, n)| json!([bytes::hex(&b), n])), row[3]);
    }
}

/// The C parts of this repository, a small project with odd includes, and ROM2RUST_SOURCES when it is set.
#[test]
fn c_sources() {
    let t = tempfile::tempdir().unwrap();
    for (name, text) in [("src/a.c", "#include \"b.h\"\r\n  # include \"../include/deep/c.h\"\nstatic int x = 1;\nEWRAM_DATA static u8 *sBuf[4] = {0};\n"), ("src/b.h", "#include \"deep/c.h\"\n#include \"gone.h\"\nstatic const char x[] = \"\";\n"), ("include/deep/c.h", "static int sBuf;\rstatic int f(void);\n"),
                         ("asm/m.s", ".include \"asm/n.inc\"\n"), ("asm/n.inc", "\t.include \"./o.inc\"\n"), ("asm/o.inc", ""), ("data/x.inc", "é"), ("data/y.s", "  .include \"data/x.inc\"\n.include \"o.inc\""), ("tools/no.c", "static int x = 1;"), ("Z/x.C", ""), ("z.c", "#include \"src/b.h\"\n")] {
        let file = t.path().join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let more = std::env::var_os("ROM2RUST_SOURCES").map(PathBuf::from);
    for root in [Some(t.path().to_path_buf()), Some(repo()), more].into_iter().flatten() {
        let old = ask("r = Path(sys.argv[1]); f = [p.relative_to(r).as_posix() for p in sources._files(r, '.c', '.h', '.s', '.inc')]\nprint(json.dumps([f, sources.assembly(r), sorted(sources.private_names(r)), [sources.users(r, x) for x in f]]))", &[&root]);
        let files: Vec<String> = sources::files(&root, &[".c", ".h", ".s", ".inc"]).iter().map(|p| sources::below(p, &root)).collect();
        let mut names: Vec<_> = sources::private_names(&root).unwrap().iter().cloned().collect();
        names.sort();
        let users: Vec<_> = files.iter().map(|f| sources::users(&root, f).unwrap().to_vec()).collect();
        assert_eq!(json!([files, sources::assembly(&root), names]).to_string(), json!([old[0], old[1], old[2]]).to_string());
        assert!(json!(users) == old[3], "{}", root.display());
    }
}
