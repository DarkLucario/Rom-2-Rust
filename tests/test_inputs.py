"""What random inputs alone do not get through: a valid list, a deliberate stop, two names for one thing, a chip behind a port, an address of the stack in a register, a function or a variable in 32 bits, more calls than fit in the list."""
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards, compare, leash, runner

HEAD = """#define REG_IME (*(volatile unsigned short *)0x4000208)
#define REG_FROM (*(volatile unsigned int *)0x40000D4)
#define PORT_DATA (*(volatile unsigned short *)0x80000C4)
#define PORT_WAY (*(volatile unsigned short *)0x80000C6)
"""
C = """#include "../include/gba/io_reg.h"
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32;
struct Node { u16 magic; struct Node *next; int size; };
struct Node *gFirst; struct Node *gChosen;
void Fatal(const char *why) __attribute__((noreturn));
int Walk(int more) {
    struct Node *n = gFirst;
    do {
        if (n->magic != (u16)((n->size + 1234567u) * 40503u >> 7)) Fatal("bad");
        more += n->size;
        n = n->next;
    } while (n != gFirst);
    return more;
}
int Even(int a) { if (a & 1) Fatal("odd"); return a * 2; }
int Chosen(struct Node *a) { if (a == gChosen) return a->size; return 0; }
void Fill(u16 v) { volatile u16 spot = v; REG_FROM = (u32)&spot; REG_IME = spot; }
u32 gKept[2]; void Later(void); void Sooner(void);
void Keep(int i) { gKept[i & 1] = i & 4 ? (u32)Later : (u32)Sooner; }
void Tell(int what); void Many(int a) { for (int i = 0; i < 3000; i++) Tell(i == 2900 ? a : i); }
u8 Ask(void) { u8 v = 0; PORT_WAY = 5; for (int i = 0; i < 8; i++) { PORT_DATA = 4; PORT_DATA = 5; v = v >> 1 | (PORT_DATA & 2) << 6; } return v; }
"""
SONG = """typedef unsigned char u8; typedef unsigned int u32;
u8 gText[64]; u8 *AddWord(u8 *to, int word); u32 TaskWord(int task, int which); int Pick(int from);
int Sing(int a) { u8 *end = AddWord(gText, a), *at = gText; int n = 0; while (at != end) { if (*at == 0) *at = 55; at++; n++; } return n; }
int Loop(int task) { u32 (*step)(int) = (u32 (*)(int))TaskWord(task, 1); return step(task) + 1; }
int Copy(const u8 *from) { u8 room[8]; int n = 0; while (from[n] != 255) { room[n] = from[n]; n++; } return n ? room[n - 1] : -1; }
int Quiet(int a) { if (0) { static const u8 sNever[] = {1, 2, 3}; return sNever[a & 1]; } return a * 3; }
static const int sList[3] = {4, 5, 6}; int Listed(int a) { return sList[Pick(a)]; }
int Part_One(int *a) { return 100 / *a; } int Part_Two(int *a) { return 200 / *a; } int Part_Own(int *a) { return 300 / (*a == 9); }
u32 gWhere; int Through(int a) { return *(int *)gWhere + a % 9; }
struct Kept { const u8 *name; int id; }; struct Pile { int top; struct Kept *all; }; struct Pile gPile; void *Reserve(int size);
void Push(struct Kept one) { gPile.top = 1; gPile.all = Reserve(5 * sizeof one); gPile.all[1] = one; }
static const u8 sPlaces[4] = {3, 1, 2, 1}; int Far(int *a) { return sPlaces[*a & 255]; } int (*gWay)(int *); int IsFar(void) { return gWay == Far; }
int Step_First(int *a) { *a = 1; return *a; } int Step_Last(int *a) { *a = 0; return 7; }
int (*const gSteps[])(int *) = {Step_First, Step_Last}; int Steps(int *a) { return gSteps[*a & 1](a) + *a; }
static int (*const sSome[6])(int *) = {[1] = Step_First, [4] = Step_Last}; int Some(int *a, unsigned n) { return n < 6 && sSome[n] ? sSome[n](a) : 3; }
"""
SONG_INPUTS = """static u32 some_step(int task) { return task * 3u; }
ANSWER(AddWord) { int n = (u32)p1 % 6; for (int i = 0; i < n; i++) p0[i] = p1 >> i & 1; *r = p0 + n; }
ANSWER(TaskWord) {
    *r = p1 == 1 ? rom2rust_low(some_step) : 0;
}
INPUT(Part_*) {  // for the first two
    *a->a = 1 + rom2rust_below(5);
}
INPUT(Part_Own) { *a->a = 9; }
INPUT(Through) { gWhere = (u32)(unsigned long long)rom2rust_room(4); }
INPUT(Far) { *a->a &= 3; }
INPUT(Copy) { u8 *text = rom2rust_room(4000); int n = rom2rust_below(4) ? rom2rust_below(9) : 3000; for (int i = 0; i < n; i++) text[i] = rom2rust_below(255); text[n] = 255; a->from = text; }
"""
INPUTS = """// a ring of up to five nodes
static int often(void) { return rom2rust_below(4) != 0; }
INPUT(Walk) {
    int n = 1 + rom2rust_below(5);
    struct Node *all = rom2rust_room(n * sizeof *all);
    for (int i = 0; i < n; i++) {
        all[i].next = &all[(i + 1) % n];
        all[i].size = rom2rust_below(100);
        all[i].magic = ((all[i].size + 1234567u) * 40503u >> 7) + 1 - often();
    }
    gFirst = all;
    a->more = rom2rust_below(1000);
}
INPUT(InAnotherCard) {
    a->missing = 1;
}
"""
MISTAKES = {"Walk": ("0x9e37", "0x9e39"), "Even": ("a & 1", "a & 2"), "Chosen": ("(*a).size", "0"), "Fill": ("= v;", "= v ^ 1;"), "Ask": ("= 4;", "= 6;"), "Keep": ("& 4", "& 2"), "Many": ("2900", "2901")}


class Inputs(unittest.TestCase):
    def test_all_of_it(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game/include/gba").mkdir(parents=True)
        (top / "game/src").mkdir()
        (top / "game/include/gba/io_reg.h").write_text(HEAD, "utf-8")
        (top / "game/src/list.c").write_text(C, "utf-8")
        (top / "game/src/song.c").write_text(SONG, "utf-8")
        port, work = top / "port", top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)
        (work / "inputs/src").mkdir(parents=True)
        (work / "inputs/src/song.c").write_text(SONG_INPUTS, "utf-8")
        (work / "inputs/usual.c").write_text("ANSWER(Pick) { *r %= 3u; }\n", "utf-8")
        runner.run([str(work), str(port), "--models", "none"], ask=None)
        data, status = cards._load(work)
        cid = "src-list-c-001a"
        self.assertEqual({k: v["state"] for k, v in status.items() if "list-c" in k}, {cid: "blocked", "src-list-c-001b": "done"})  # random memory is no ring
        self.assertTrue(status[cid]["reason"].startswith(cards.BETTER))
        self.assertIn("Walk", status[cid]["reason"] + str(status[cid]))

        self.assertEqual(status["src-song-c-001"]["state"], "done", status["src-song-c-001"])  # answers that make sense, a function in 32 bits, and a text that is too long for its place
        self.assertEqual(set(data["generated"]["src-song-c-001"]["compared"]), {"Sing", "Loop", "Copy", "Listed", "Through", "Part_One", "Part_Two", "Part_Own", "Push", "Far", "IsFar", "Step_First", "Step_Last", "Steps", "Quiet", "Some"})  # also the unused bytes of a record in reserved memory, and a constant list of functions: no other function belongs in it
        (work / "inputs/src/list.c").write_text(INPUTS, "utf-8")
        status[cid]["kit"] = 0  # as after an update of the pipeline
        cards._save(work, status)
        runner.run([str(work), str(port), "--models", "none", "--group", "blocked"], ask=None)
        data, status = cards._load(work)
        log = (work / ".rom2rust/run.log").read_text("utf-8")
        self.assertEqual({n for c, g in data["generated"].items() if "list" in c for n in g["compared"]}, set(MISTAKES), log)
        self.assertEqual(status[cid]["state"], "done", log)

        for name, (a, b) in MISTAKES.items():
            file = port / f"src/port_src_list_c_001{'a' if name == 'Walk' else 'b'}.rs"
            text = file.read_text("utf-8")
            head, tail = text.split(f"fn {name}(", 1)
            start, body = tail.split("{", 1)
            self.assertIn(a, body.split("\n}\n")[0], name + "\n" + body.split("\n}\n")[0])
            file.write_text(head + f"fn {name}(" + start + "{" + body.replace(a, b, 1), "utf-8", newline="\n")
        said = leash.run(["cargo", "test", "--offline", "--no-fail-fast", "--test", "original_src_list_c_001a", "--test", "original_src_list_c_001b"], cwd=port, capture_output=True, encoding="utf8").stdout
        self.assertEqual({n for n in MISTAKES if re.search(rf"^test {n} \.\.\. FAILED", said, re.M)}, set(MISTAKES), said[-3000:])
        self.assertIn("The chip on port", said)


if __name__ == "__main__":
    unittest.main()
