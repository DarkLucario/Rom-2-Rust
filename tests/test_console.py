"""A small GBA game goes the whole way: ported without a model, the console put around it, played in the app's frame loop. Its pictures must be those of the original in the emulator."""
import array
import sys
import tempfile
import unittest
import wave
from pathlib import Path

sys.path[:0] = [str(Path(__file__).resolve().parents[1]), str(Path(__file__).resolve().parent)]
from pipeline import cards, common, console, game, leash, runner
import test_roms

HEAD = """typedef unsigned char u8; typedef unsigned short u16; typedef short s16; typedef unsigned int u32; typedef volatile u16 vu16; typedef volatile u32 vu32;
#define REG_DISPCNT (*(vu16 *)0x4000000)
#define REG_DISPSTAT (*(vu16 *)0x4000004)
#define REG_VCOUNT (*(vu16 *)0x4000006)
#define REG_BG0CNT (*(vu16 *)0x4000008)
#define REG_BG0HOFS (*(vu16 *)0x4000010)
#define REG_SOUND1CNT_H (*(vu16 *)0x4000062)
#define REG_SOUND1CNT_X (*(vu16 *)0x4000064)
#define REG_SOUND4CNT_L (*(vu16 *)0x4000078)
#define REG_SOUND4CNT_H (*(vu16 *)0x400007C)
#define REG_SOUNDCNT_L (*(vu16 *)0x4000080)
#define REG_SOUNDCNT_H (*(vu16 *)0x4000082)
#define REG_SOUNDCNT_X (*(vu16 *)0x4000084)
#define REG_DMA3SAD (*(vu32 *)0x40000D4)
#define REG_DMA3DAD (*(vu32 *)0x40000D8)
#define REG_DMA3CNT_L (*(vu16 *)0x40000DC)
#define REG_DMA3CNT_H (*(vu16 *)0x40000DE)
#define REG_KEYINPUT (*(vu16 *)0x4000130)
#define REG_IE (*(vu16 *)0x4000200)
#define REG_IME (*(vu16 *)0x4000208)
#define PLTT ((u16 *)0x5000000)
#define VRAM ((u16 *)0x6000000)
#define OAM ((vu16 *)0x7000000)
"""
GAME = """#include "gba/io_reg.h"
void SoftReset(u32 what); void VBlankIntrWait(void); void CpuSet(const void *from, void *to, u32 how);
typedef void (*Handler)(void);
Handler gIntrTable[14]; u32 gFrames; int gX; int gY; u16 gHeld; u16 gBar[32]; u16 gShift; int gTable[4];
static const u8 sBall[32] = {0, 0x11, 0x11, 0, 0x10, 0x22, 0x22, 1, 0x21, 0x33, 0x23, 0x12, 0x21, 0x33, 0x22, 0x12, 0x21, 0x22, 0x22, 0x12, 0x21, 0x22, 0x22, 0x12, 0x10, 0x22, 0x22, 1, 0, 0x11, 0x11, 0};
static const u16 sColours[4] = {0x2108, 0x7FFF, 0x001F, 0x03FF};
void OnPicture(void) { gFrames++; REG_BG0HOFS = gFrames >> 1; OAM[0] = gY & 255; OAM[1] = gX & 511; OAM[2] = 1; }
void DrawBar(int part, int all) {
    int n = part * 30 / all;
    for (int i = 0; i < 32; i++) gBar[i] = i < (n & 31) ? 1 : 2;
    REG_DMA3SAD = (u32)gBar; REG_DMA3DAD = 0x6004000 + 64 * 18; REG_DMA3CNT_L = 32; REG_DMA3CNT_H = 0x8000;
}
void Setup(void) {
    CpuSet(sColours, PLTT, 4); CpuSet(sColours, PLTT + 256, 4);
    CpuSet(sBall, VRAM + 0x8010, 16); CpuSet(sBall, VRAM + 16, 16);
    for (int i = 0; i < 16; i++) VRAM[32 + i] = 0x1111 * (i & 3);
    for (int i = 1; i < 128; i++) OAM[i * 4] = 0x200;
    for (int i = 0; i < 1024; i++) VRAM[0x2000 + i] = ((i * 7 ^ i >> 5) & 15) == 0;
    REG_BG0CNT = 0x800; gX = 116; gY = 60; gTable[0] = 1; gTable[1] = 2; gTable[2] = 3; gTable[3] = 5;
    gIntrTable[4] = OnPicture; REG_DISPSTAT = 8; REG_IE = 1; REG_IME = 1;
    REG_SOUNDCNT_X = 0x80; REG_SOUNDCNT_L = 0xFF77; REG_SOUNDCNT_H = 2;
    REG_SOUND1CNT_H = 0xF080; REG_SOUND1CNT_X = 0x86D6;  // a tone of 440 Hz that goes on
    while (REG_VCOUNT != 160) ;
    REG_DISPCNT = 0x1140;
}
void Step(void) {
    u32 turn = gFrames & 3;
    if (gFrames == 260) SoftReset(255);  // the game starts again, with fresh memory
    gHeld = ~REG_KEYINPUT & 0x3FF;
    if (gHeld & 16) gX += gTable[turn];
    if (gHeld & 32) gX -= gTable[turn];
    if (gHeld & 64) gY--;
    if (gHeld & 128) gY++;
    gShift = gHeld & 1 ? 40 : 1;
    if (gFrames == 100) { REG_SOUND4CNT_L = 0xF300; REG_SOUND4CNT_H = 0x8043; }  // noise that fades out
    DrawBar(gX, gHeld & 2 ? 0 : 240);
    PLTT[3] = (gFrames << gShift) & 0x7FFF;
}
void AgbMain(void) { Setup(); for (;;) { Step(); VBlankIntrWait(); } }
"""
START = """.syntax unified
.section .init,"ax"
.arm
.global _start
_start: b start
.space 0xbc
start: mov r0,#0x12
 msr cpsr_c,r0
 ldr sp,=0x3007fa0
 mov r0,#0x1f
 msr cpsr_c,r0
 ldr sp,=0x3007e00
 ldr r1,=0x3007ffc
 ldr r0,=irq
 str r0,[r1]
 ldr r1,=AgbMain
 bx r1
irq: mov r3,#0x4000000
 mov r2,#1
 add r1,r3,#0x200
 strh r2,[r1,#2]
 ldr r1,=0x3007ff8
 strh r2,[r1]
 ldr r1,=gIntrTable
 ldr r1,[r1,#16]
 bx r1
.pool
.thumb
.global VBlankIntrWait, CpuSet, SoftReset
.type SoftReset, %function
.thumb_func
SoftReset: movs r0,#255
 swi 1
 swi 0
.type VBlankIntrWait, %function
.type CpuSet, %function
.thumb_func
VBlankIntrWait: movs r2,#0
 swi 5
 bx lr
.thumb_func
CpuSet: swi 11
 bx lr
"""
# What the library of the GBA's compiler answers, by 0 too (looked up in its machine code).
DIVIDE = """typedef unsigned u32;
u32 __aeabi_uidiv(u32 a, u32 b) { u32 q = 0, r = 0; if (!b) return a ? ~0u : 0; for (int i = 31; i >= 0; i--) { r = r << 1 | (a >> i & 1); if (r >= b) { r -= b; q |= 1u << i; } } return q; }
int __aeabi_idiv(int a, int b) { if (!b) return a > 0 ? 0x7FFFFFFF : a ? (int)0x80000000 : 0; u32 q = __aeabi_uidiv(a < 0 ? -(u32)a : a, b < 0 ? -(u32)b : b); return (a < 0) != (b < 0) ? -q : q; }
"""
KEYS = [(20, 16), (60, 0), (70, 128 | 16), (110, 2), (130, 1), (150, 32), (200, 64 | 1), (240, 0)]


@unittest.skipUnless(common.EMULATORS[".gba"].is_file(), "gba-headless is not built")
class Console(unittest.TestCase):
    def test_the_pictures_are_those_of_the_original(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        port, work = top / "Small Game", top / "work"
        (top / "game/include/gba").mkdir(parents=True)
        (top / "game/include/gba/io_reg.h").write_text(HEAD, "utf-8")
        (top / "game/game.c").write_text(GAME.replace("gba/io_reg.h", "include/gba/io_reg.h"), "utf-8")
        game.create(port)
        cards.split(top / "game", work)
        said = runner.run([str(work), str(port), "--models", "none"], ask=None)
        self.assertEqual({k: v["state"] for k, v in cards._load(work)[1].items() if k.startswith("game-c") and v["state"] != "done"}, {}, said)
        with self.assertRaisesRegex(ValueError, "data"):
            console.install(port)
        cards.work([str(work), "data", str(port)])
        said = console.install(port)
        again = {f: f.read_bytes() for f in (port / "src").rglob("*.rs")}
        console.install(port)
        self.assertEqual({f.name for f in again if f.read_bytes() != again[f]}, set(), "a second time changes nothing")
        (port / "tests/pictures.rs").write_text("""use small_game::{base::{saves::Saves, Machine}, game::MyGame, gba};
#[test] fn pictures() {
    let folder = std::env::temp_dir().join(format!("rom2rust-console-{}", std::process::id()));
    let mut m = Machine::<MyGame>::new(Saves::new(&folder)); m.resize([1920.0, 1080.0]);
    // The controller's own numbers on Android, in the order of the GBA's bits: A B SELECT START right left up down
    let codes = [96, 97, 109, 108, 22, 21, 19, 20];
    let keys = %s;
    let (mut out, mut sound) = (String::new(), Vec::new());
    for f in 1..=400 {
        if let Some((_, held)) = keys.iter().find(|k| k.0 == f) { for (i, c) in codes.iter().enumerate() { m.pads.key(1, *c, held >> i & 1 != 0); } }
        m.frame();
        assert_eq!(m.screen.pixels.len(), 240 * 160);
        sound.extend(m.sound.iter().flat_map(|s| s.to_le_bytes()));
        let now = unsafe { &gba::picture::FRAME[..240 * 160] };
        let hash = now.iter().flat_map(|p| p.to_le_bytes()).fold(0xCBF29CE484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001B3));
        out += &format!("{hash:016x}\\n");
    }
    std::fs::write("pictures.txt", out).unwrap();
    std::fs::write("sound.raw", sound).unwrap();
}
""" % str(KEYS), "utf-8")
        ran = leash.output(["cargo", "test", "--offline", "--test", "pictures"], port, 300)
        self.assertEqual(ran.returncode, 0, said + ran.stdout[-2500:] + (ran.stderr or "")[-2500:])
        rust = (port / "pictures.txt").read_text().split()
        rom, _ = test_roms.link(top / "rom", 0x08000000, {"crt.s": START, "divide.c": DIVIDE, "game.c": GAME.replace('#include "gba/io_reg.h"\n', HEAD)})
        (top / "game.gba").write_bytes(rom.ljust(0x8000, b"\0"))
        names = {1: "A", 2: "B", 16: "RIGHT", 32: "LEFT", 64: "UP", 128: "DOWN"}
        (top / "keys.txt").write_text("".join(f"{f + 1} {'+'.join(v for k, v in names.items() if held & k) or '-'}\n" for f, held in KEYS))
        ran = leash.output([common.EMULATORS[".gba"], top / "game.gba", "--frames", "410", "--input", top / "keys.txt", "--out", top / "run"], top, 100)
        self.assertEqual(ran.returncode, 0, ran.stdout)
        real = [r.split("\t")[2] for r in (top / "run/frames.tsv").read_text().splitlines()[1:]]
        # The console needs one frame before the game's first one, so its buttons come one later too.
        differ = [i for i, (a, b) in enumerate(zip(rust, real[1:])) if a != b and i > 9 and i != 260]  # 260: the restart itself, for which the GBA needs part of a picture
        self.assertGreater(len(set(rust)), 150, "the picture hardly moves")
        self.assertEqual(differ, [])
        # The sound, in pieces of a tenth of a second: as loud, and as high (how often it changes sides). Not sample by sample: the emulator smooths it.
        with wave.open(str(top / "run/sound.wav")) as w:
            theirs = array.array("h", w.readframes(w.getnframes()))[::2]
        ours = array.array("h", (port / "sound.raw").read_bytes())[::2]
        loud = lambda a, i: (sum(x * x for x in a[i:i + 3277]) / 3277) ** 0.5
        high = lambda a, i: sum((x < 0) != (y < 0) for x, y in zip(a[i:i + 3277], a[i + 1:i + 3278]))
        for at in (16000, 32768, 52000, 66000, 80000, 180000):
            mine, original = loud(ours, at), loud(theirs, at + 549)
            self.assertGreater(original, 1000, f"silent at {at}")
            self.assertAlmostEqual(mine / original, 1, delta=0.15, msg=f"loudness at {at}")
            if at < 50000 or at == 180000:
                self.assertAlmostEqual(high(ours, at), high(theirs, at + 549), delta=2, msg=f"pitch at {at}")

    def test_a_rom_without_source_plays_like_the_original(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        port, work = top / "port", top / "work"
        rom, _ = test_roms.link(top / "rom", 0x08000000, {"crt.s": START, "divide.c": DIVIDE, "game.c": GAME.replace('#include "gba/io_reg.h"\n', HEAD)})
        (top / "game.gba").write_bytes(rom.ljust(0x8000, b"\0"))
        (port / "src").mkdir(parents=True)
        (port / "src/lib.rs").touch()
        (port / "Cargo.toml").write_text('[package]\nname = "small-game"\nversion = "0.1.0"\nedition = "2024"\n', "utf-8")
        cards.split(top / "game.gba", work)
        said = runner.run([str(work), str(port), "--models", "none"])
        console.install(port)
        again = {f: f.read_bytes() for f in (port / "src").rglob("*.rs")}
        self.assertIn("src/console/", console.install(port))
        self.assertEqual({f.name for f in again if f.read_bytes() != again[f]}, set(), "a second time changes nothing")
        names = {1: "A", 2: "B", 16: "RIGHT", 32: "LEFT", 64: "UP", 128: "DOWN"}
        (top / "keys.txt").write_text("".join(f"{f + 1} {'+'.join(v for k, v in names.items() if held & k) or '-'}\n" for f, held in KEYS))
        ran = leash.output([common.EMULATORS[".gba"], top / "game.gba", "--frames", "400", "--input", top / "keys.txt", "--out", top / "theirs"], top, 100)
        self.assertEqual(ran.returncode, 0, ran.stdout)
        theirs = [r.split("\t")[2] for r in (top / "theirs/frames.tsv").read_text().splitlines()[1:]]
        # The port may be one picture ahead or behind, because the time that its start takes is an estimate. With the buttons moved as much, all must be the same.
        differ = {}
        for s in (-1, 0, 1):
            (top / "moved.txt").write_text("".join(f"{int(f) - s} {b}\n" for f, b in (r.split() for r in (top / "keys.txt").read_text().splitlines())))
            ran = leash.output(["cargo", "run", "--offline", "--release", "--bin", "headless", "--", top / "game.gba", "--frames", "400", "--input", top / "moved.txt", "--out", top / "ours"], port, 300)
            self.assertEqual(ran.returncode, 0, said + ran.stdout[-2500:] + (ran.stderr or "")[-2500:])
            ours = [r.split("\t")[2] for r in (top / "ours/frames.tsv").read_text().splitlines()[1:]]
            self.assertGreater(len(set(ours)), 150, "the picture hardly moves")
            differ[s] = [i for i in range(5, 390) if ours[i] != theirs[i + s] and abs(i - 260) > 2]  # 260: the restart itself
        self.assertEqual(min(differ.values(), key=len), [])

    def test_a_rom_without_source_keeps_no_line_of_the_last_picture(self):
        # Its game runs between the lines. In Buu's Fury 13 of 3,000 pictures had old lines before this.
        text = (console.BASE / "rom/mod.rs").read_text("utf-8")
        self.assertRegex(text, r"picture::line\([^;]*\); picture::loose\(\);")

    def test_a_song_number_that_does_not_exist_does_nothing(self):
        port = "pub fn start(n: u16) {\n    let mut song: *const Song = songTable.wrapping_add(n as usize);\n    MPlayStart((*song).header);\n}\n"
        once = console.songs(port)
        self.assertIn("    if crate::music::no_song(n) { return; }\n    let mut song", once)
        self.assertEqual(console.songs(once), once)
        self.assertEqual(console.songs("let song = other;\n"), "let song = other;\n")

    def test_the_music_player_is_written_when_the_game_has_the_rest_of_it(self):
        src = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True)))
        item = lambda name, body: f'// ITEM {name}\npub unsafe extern "C-unwind" fn {name}() {{\n    if let Some(at) = stand_in("{name}") {{\n        return x(at)();\n    }}\n    {body}\n}}\n// END\n'
        calls = item("SoundMain", 'panic!("SoundMain is not ported yet") // PORT SoundMain()') + item("Other", 'panic!("Other is not ported yet") // PORT Other()')
        (src / "c_types.rs").write_text("pub struct SoundInfo(\npub struct SoundChannel {\n", "utf-8")
        (src / "port_m4a.rs").write_text('pub unsafe extern "C-unwind" fn MidiKeyToFreq(', "utf-8")
        self.assertEqual(console.music(src, calls), (calls, None), "a part of the player is missing")
        (src / "c_types.rs").write_text("pub struct SoundInfo(\npub struct SoundChannel {\npub struct MusicPlayerTrack {\n", "utf-8")
        new, said = console.music(src, calls)
        self.assertIn("crate::music::SoundMain()", new)
        self.assertIn("Other is not ported yet", new)
        self.assertIn("music.rs", said)
        self.assertIn("crate::port_m4a::MidiKeyToFreq(", (src / "music.rs").read_text("utf-8"))
        (src / "music.rs").write_text((src / "music.rs").read_text("utf-8") + "// mine", "utf-8")
        self.assertEqual(console.music(src, new), (new, None), "a second time changes nothing")
        self.assertEqual(console.music(src, calls)[0], new, "a new comparison is led there again")
        self.assertTrue((src / "music.rs").read_text("utf-8").endswith("// mine"))


if __name__ == "__main__":
    unittest.main()
