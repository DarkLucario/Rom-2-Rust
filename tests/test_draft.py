"""Rust that the pipeline writes itself, from the compiler's reading of the C. Every function here holds something that is easy to get wrong. All must match the original, without a model."""
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from pipeline import cards, compare, draft, leash, runner

C = r"""typedef unsigned char u8; typedef signed char s8; typedef unsigned short u16; typedef short s16; typedef unsigned int u32; typedef int s32;
enum Kind { KIND_NONE, KIND_A, KIND_B = 5, KIND_C };
struct Pair { s16 x, y; };
struct Item { u8 kind; u16 count:10; u16 flag:1; s16 lean:5; struct Pair at[3]; struct Item *next; enum Kind sort; };
union Mix { u32 all; u8 one[4]; struct { u16 low; u16 high; } half; };
struct Host { u8 tag; union { u16 wide; u8 part[2]; } u; u8 bit0:3; u8 bit3:5; };
struct { u16 a; struct { u8 b; u8 c[2]; } in; } gNoName;
typedef void (*Task)(u8);
struct Item gItems[4]; union Mix gMix; struct Host gHost; u16 gCount; s32 gGrid[3][4]; Task gTask; Task *gTaskSpot; u8 *gCursor;
static const u8 sTable[5] = {1, 2, 3, 200, 5}; static const struct Pair sPairs[2] = {{-1, 2}, {3, -4}}; static const u16 sLimit = 300;
static u8 One(u8 a) { return a + 1; } static u8 Two(u8 a) { return a * 2; }
void Outside(u8 a); int Asked(int a, u16 b);
u32 Signs(s8 a, u8 b, u16 c) { return (a < b) + (a - c > 0) + ((u32)a > c) + (u16)(a * c) + (b - 1u > 5) + ~b + -c; }
s32 Shifts(s32 a, u32 b, u8 n) { n &= 15; return (a >> n) + (b >> n) + (s16)(b << 4) + ((u8)a << 24 >> 24) + (1 << n); }
u32 Wraps(u32 a, u32 b, u16 c) { a -= b; a *= 2654435761u; c -= 1; c += a; return a + c * (u32)c; }
s32 Divide(s32 a, u16 b) { b |= 1; return a / b + a % b + a / -7 + (u32)a % 10u; }
int Order(int a, u8 b) { int c = a & 0xff | b << 3 ^ a; int d = b + 3 >> 1 & 7; return c - d - (a & 1 ? b, 2 : ~d); }
int Steps(u16 *p, int n) { u16 *q = p; n &= 3; q += n; *q++ = 7; *--q += 2; q = p; q[n] ^= n++; return *(p + n - 1) + (q == p) + (int)(&p[n] - p); }
int Fall(int a, u8 b) { int r = 0; switch (a & 7) { case 0: r++; case 1: r += 2; break; case 2: if (b & 1) break; r = 9; default: r += b; case 5: r *= 3; break; case 6: return 77; } return r; }
int Clean(u8 a) { switch (a) { case KIND_A: return 1; case KIND_B: case KIND_C: a += 1; break; case 10 ... 20: a = 3; break; default: break; } return a; }
int Nested(u8 a, u8 b) { int s = 0; for (int i = 0; i < (a & 7); i++) { if (i == 2) continue; for (int j = 0; ; j++) { if (j > (b & 3)) break; if ((i ^ j) & 1) continue; s += i * j + 1; switch (j) { case 2: continue; case 3: s++; break; } s += 2; } } return s; }
int While(u16 a) { int n = 0; while (a) { a >>= 1; if (a & 1) continue; n++; } do { n += 3; if (n > 40) break; if (n & 1) continue; n++; } while (n < 30); return n; }
int Jump(int a, u8 b) { int r = b; if (a < 0) goto fail; again: r += 3; if (r < 20) goto again; if (r == 21) goto done; r *= 2; done: return r; fail: r = -r; return r; }
void Bits(u8 i, s16 v) { struct Item *it = &gItems[i & 3]; it->count += v; it->flag = v; it->lean = v; it->lean++; it->at[2].y = it->lean - it->count; if (it->flag) it->kind |= 0x80; it->sort = KIND_C; }
void Mixed(u32 a) { gMix.all = a; gMix.one[1]++; gMix.half.high ^= gMix.half.low; gHost.u.wide = a; gHost.u.part[1] += 3; gHost.bit3 = a >> 2; gHost.bit0 -= 1; gNoName.in.c[1] = a; gNoName.a += gNoName.in.b; }
int Grid(u8 r, u8 c) { gGrid[r % 3][c & 3] += r; return gGrid[2][c & 3] - gGrid[r % 3][0] + sizeof(gGrid) / sizeof(gGrid[0]) + sTable[c % 5] + sPairs[r & 1].y + sLimit; }
int Weave(int a, u8 b) { int r = 0, i = 0; if (a & 1) goto in; for (; i < (b & 7); i++) { r += i; if (r & 4) { r += 3; in: r ^= a & 255; if (r & 8) continue; r++; } if (r > 200) goto out; } switch (b >> 3 & 3) { case 0: r++; break; case 1: again: r += 5; if (r < 40 && r > 0) goto again; case 2: r *= 2; break; default: goto late; } r--; while (r > 9000) { late: r -= 7; if (a & 2) break; else { r ^= 1; } } out: return r; }
u32 Where(u8 a) { return __builtin_offsetof(struct Item, sort) + a * __builtin_offsetof(struct Item, at); }
u32 Place(struct Item *it, u8 a) { return __builtin_offsetof(struct Item, at[2].y) + a * __builtin_offsetof(struct Host, u) + __builtin_offsetof(typeof(*it), next) + (it != 0); }
void Further(u8 a); static void (*const sOut[2])(u8) = {Outside, Further}; void Through(u8 a) { sOut[a & 1](a); gCount++; }
static const struct Pair sMany[] = {{1, 2}, {3, 4}, {5, 6}}; static const s32 sHowMany = (unsigned long long)(sizeof(sMany) / sizeof((sMany)[0]));
int Roomy(u8 a) { u8 own[sHowMany]; int i; for (i = 0; i < sHowMany; i++) own[i] = a * i; return own[2] + sMany[a % 3].y; }
int Leaning(s16 a, s16 b) { return a + b < -32 ? 1 : (16 - a << 8) + (a * b << 1); }
int Named(u8 a) { struct { u8 (*func)(u8); s8 area; } static const list[] = {{One, 3}, {Two, 5}, {}}; u16 i = 0; while (list[i].func != 0) { if (list[i].area == a) return list[i].func(a); i++; } return -1; }
int Inside(u8 a) { enum { FIRST = 3, SECOND }; typedef u8 (*Way)(u8); static const Way ways[] = {One, Two}; return a == SECOND ? FIRST : a < 2 ? ways[a](a) : -(int)(sizeof(ways) / sizeof(ways[0])); }
u16 (*gPixels)[][8]; u8 gAfterPixels[4]; int Pixels(u8 y, u8 x) { (*gPixels)[y & 7][x & 7] += 3; return gAfterPixels[x & 3] + (*gPixels)[0][x & 7]; }
static const struct Pair sLeft[2][3] = {{{1, 2}, {3, 4}}, {{5, 6}}}; static const struct Pair (*const sSides[2])[3] = {sLeft, &sLeft[1]}; int Sides(u8 a, u8 b) { const struct Pair (*const *all)[3] = sSides; return all[a & 1][0][b % 3].y; }
int Elsewhere(u8 a) { typedef int (*Special)(u16); extern const Special gSpecials[]; return gSpecials[a & 3] == 0 ? 1 : gSpecials[a & 3](a); }
void *Part(int which); struct Menu { int at; u32 (*step)(struct Menu *); }; u32 Stepped(void) { struct Menu *m = Part(3); return m->step(m); }
void Joined(u8 *to, const u8 *from); int Room(const u8 *s, u16 n) { n = (n & 63) + 1; u8 copy[n]; for (int i = 0; i < n; i++) copy[i] = i; Joined(copy, s); return n > 2 ? copy[2] : 0; }
int Hidden(u8 a) { int Elsewhere2(int); return Elsewhere2(a) + 1; } int Folded(int a) { switch (a) { case (KIND_B ? -2 : 2): return 1; case ~KIND_B: return 2; } return 3; }
static void Wait(u8 a) { gCount += a; } int Which(void) { return gTask == Wait ? 7 : gTask == Outside ? 8 : gTask == 0; }
static int StepA(u8 a) { return Asked(a, 1); } static int StepB(u8 a) { gCount++; return a; } static int (*const sSteps[2])(u8) = {StepA, StepB}; int Stepping(u8 a) { return sSteps[a & 1](a); }
union Shade { struct { u8 back, front; }; u8 both[2]; u16 all; }; struct Shaded { u8 kind; union { u8 one; u16 two; }; union Shade shade; };
int Shades(u8 a) { union Shade x = {.front = 3, .back = a}; struct Shaded y = {.kind = 2, .two = 700, .shade = {.all = 515}}; return x.all + y.kind + y.two + y.shade.front; }
struct Bits { u8 low : 3, high : 5; }; static struct Bits sBits[4]; static u8 NextBits(u8 a) { gCount++; return a & 3; }
int Bitten(u8 a) { sBits[NextBits(a)].high += 9; sBits[NextBits(a)].low++; return sBits[a & 3].high; }
union Way { const struct Bits *bits; const int *count; }; int Ways(union Way way, u8 a) { return a & 1 ? way.bits->high : *way.count; }
static const u8 sRow[4] = {4, 5, 6, 7}; static const u8 *const sRowAt = sRow; int Rowed(u8 a) { return sRowAt[a & 3]; }
int Huge(int a) { return a > 6u; } int Waiting(void) { return Which() == 7; }
static short sArgs[4]; int Args(u8 a) { struct { short speed, turn; } *cmd = (void *)sArgs; struct { u8 x, y; } spot = {a, 2}; cmd->turn += 3; return cmd->speed * a + spot.x + spot.y; }
int Lands(u8 a) { enum Landing { MISS, MAYBE, HIT }; enum Landing lands = MISS; if (a > 4) lands = HIT; else if (a) lands = MAYBE; return lands == HIT ? 9 : lands; }
void Pack(short *h, unsigned w); void Packed(void) { Pack(sArgs, (unsigned long long)gCursor); Pack(sArgs + 2, (unsigned long long)gTask); }
struct Far { int *step; int count; }; static struct Far sFar[3]; static struct Far *const gFarAt = sFar; int Farther(u8 a) { if (gFarAt->count == a) return 5; return gFarAt->count > a; }
extern const u8 *gScript; void Bitwise(void) { const struct __attribute__((packed)) { u8 code; u8 who:7; u8 calm:1; u32 at; short low:5; short high:11; } *const cmd = (const void *)gScript; gCount = cmd->who + cmd->high * 3 - cmd->low; if (cmd->calm) gScript += cmd->at % 7; }
void Command(void) { const struct __attribute__((packed)) { u8 code; u32 at; u8 who; u16 far; const u8 next[0]; } *const cmd = (const void *)gScript; gCount = cmd->far + cmd->who; if (cmd->at & 1) gScript = cmd->next; else gScript += cmd->at % 7; }
struct Named { const u8 *name; int id; }; struct Stack { int top; struct Named *all; }; void Push(struct Stack *s, struct Named one) { if (s->top >= 0 && s->top < 3) s->all[++s->top] = one; }
struct Sprite2 { short x; void (*step)(void); }; void Halves(struct Item *it) { struct { short a, high, low; } *h = (void *)sArgs; h->high = (unsigned)(unsigned long long)Wait >> 16; h->low = (unsigned)(unsigned long long)Wait; }
static int Idle(u8 a) { gCount += 2; return a; } static int (*const sOnly[])(u8) = {Idle}; int Only(u8 a) { return sOnly[a](a); }
typedef char *Rest; int Total(int n, Rest rest) { int sum = 0; for (int i = 0; i < (n & 3); i++) sum += *(int *)((rest += 8) - 8); return sum; }
int Sum(int n, const char *text, ...) { Rest rest; __va_start(&rest, text); return Total(n, rest) + (text != 0); }
int Summed(u8 a, s8 b) { return Sum(2, "ab", a, b, 7) + Sum(3, 0, a, b, -4); }
u8 Cut(u8 a, s8 b) { s16 far = a * 300.5f; return (u8)(a * 2.5f) + (s8)(b * 3.25f) + far; }
static int Busy(u8 a) { gCount += 3; return a + 1; } static int (*const sChecks[])(u8) = {Idle, Busy}; int Second(u8 a) { return sChecks[1](a); }
static const char sWord[] = "Rust"; int Worded(u8 a) { char it[8]; __builtin_strcpy(it, sWord); it[a & 3] = 'u'; return __builtin_strcmp(it, sWord) == 0; }
struct Waits { union { int all; short half[2]; } u; struct { u8 on; u16 wait; u8 kind; } acts[4]; }; extern struct Waits *gQueue; int Queued(u16 wait, u8 kind) { int n = 0; for (int i = 0; i < (int)(sizeof(gQueue->acts) / sizeof(gQueue->acts[0])); i++) { if (!gQueue->acts[i].on) { gQueue->acts[i].wait = wait; gQueue->acts[i].kind = kind; gQueue->acts[i].on = 1; break; } n += gQueue->acts[i].kind; } return n; }
struct Choice { const u8 *text; union { void (*run)(u8); int (*ask)(u8); } does; }; static const struct Choice sChoice[2] = {{sTable, {.run = Wait}}, {sTable, {0}}}; int IsWait(u8 a) { return sChoice[a & 1].does.run == Wait ? 5 : 6; }
static inline u32 Half(void) { return (50); } int Halved(u8 a) { return ({ int p = (Half()); int r; if (__builtin_constant_p(p == 50) && (p == 50)) { r = Asked(1, a); } else { r = Asked(2, a); } r; }); }
int Chance(u8 a) { return ({ int p = (50); int r; if (__builtin_constant_p((p == 50) ? 0 : *(int *)0)) { r = Asked(1, a); } else { r = Asked(2, a); } r; }) ? 3 : 4; }
struct Lined { int (*run)(int); __attribute__((aligned(4))) u8 room[6]; }; int RunLined(int a) { struct Lined *l = Part(9); return l->run(a); }
int Reset(void); struct Doer { void (*step)(u8); u8 on; }; extern struct Doer gDoers[4]; void Finish(u8 a) { struct Doer *d = &gDoers[a & 3]; if (d->step == Outside) { d->on = 0; Reset(); } }
static const u8 *const sLists[2] = {sTable, sTable}; int Kinds(u8 a) { return __builtin_types_compatible_p(typeof(sLists[a & 1]), const u8 *) ? sLists[a & 1][1] : -1; }
static int (*Handler(u8 a))(u8) { if (a > 9) return StepA; return StepB; }
int Handled(u8 a) { return Handler(a)(a) + (Handler(a) == StepB); }
int Again(u8 a) { enum { FIRST = 8, SECOND }; return a == SECOND ? FIRST : 0; }
enum { BASE = 14 }; int Sums(int a) { switch (a) { case (BASE + 2) * 0 + KIND_A: return 5; case BASE + KIND_B: return 6; case (BASE | 1) << 1: return 7; } return 0; }
struct Pair Made(s16 a) { struct Pair p = {a, .y = 3}; struct Pair list[2] = {{1, a}}; struct Pair q = (struct Pair){.y = a}; p.y += list[0].y + list[1].x + q.x; return p; }
int Value(int a, u16 b) { int x, y; x = y = a + 1; b = x = y; gCount = b += 3; return (x > 2 && (y = 4)) + y + (a ?: 9) + (gCount++ & 1) + ({ int z = a; z * 2; }); }
int Calls(int a) { int r = Asked(a, a) + Asked(a + 1, 2); if (gTask) gTask(a); Outside(r); return r * Asked(r, r); }
void (*gAny)(); void Note(const char *s, ...); char gName[4];
void Any(u8 a, u16 b) { if (gAny != (void *)0) gAny(a, b); if (gCursor == (void *)0) gAny = (void *)0; if (b & 1) Note("%d", a, gName); else Note("%d", 1, sPairs); Note("%u", (unsigned)a); Note("%u", (u32)b); }
int List(void) { int n = 0; for (struct Item *it = gItems; it != 0 && n < 9; it = it->next) n += it->kind == KIND_A ? 2 : 1; return n; }
u8 Text(u8 i) { static u8 sSeen; const u8 *s = sTable; sSeen += i; if (gCursor != 0 && *gCursor != 0xff) *gCursor++ = s[i % 5]; return sSeen; }
static u8 (*const sWays[2])(u8) = {One, Two}; static u8 (*const sBack[2])(u8) = {Two, One}; static u8 (*const *const sAll[2])(u8) = {sWays, sBack};
u8 Table(u8 a, u8 b) { return sAll[a & 1][b & 1](b); }
s16 Shadow(s16 a) { s16 b = a; { s16 b = 5; a += b; } for (int a = 0; a < 2; a++) b += a; return a + b; }
"""
NAMES = re.findall(r"^(?:struct )?\w+ (\w+)\([^;]*?\) \{", C, re.M)
MISTAKES = {"Signs": ("> 5", "> 6"), "Fall": ("77", "78"), "Bits": ("KIND_C", "KIND_B"), "Jump": ("< 20", "< 22"), "Weave": ("40", "41")}


class Drafts(unittest.TestCase):
    def test_one_function_that_two_files_declare(self):
        item = 'pub unsafe extern "C-unwind" fn Step({0}: u32, {1}: *mut u8) -> u8 {{\n    f({0}, {1})\n}}'
        file = Path(self.enterContext(tempfile.TemporaryDirectory())) / "c_calls.rs"
        compare.add_items(file, {"Step": item.format("a0", "a1")})
        compare.add_items(file, {"Step": item.format("idx", "p")})  # only the names differ
        with self.assertRaises(RuntimeError):
            compare.add_items(file, {"Step": item.format("idx", "p").replace("u32", "u16")})
        with self.assertRaises(RuntimeError):
            compare.add_items(file, {"Step": item.format("idx", "p").replace("f(idx, p)", "f(p, idx)")})

    def test_inputs_for_a_function_of_another_card(self):
        file = Path(self.enterContext(tempfile.TemporaryDirectory())) / "inputs/game.c"
        file.parent.mkdir()
        file.write_text("INPUT(Other) { a->x = 1; }\nINPUT(Mine) { a->x = 2; }\nINPUT(Third) {\n    a->x = 3;\n}\n", "utf-8")
        text, found = compare.shapes(str(file), {"Mine": set()})
        self.assertEqual(found, {"Mine"})
        self.assertIn("a->x = 2;", text)
        self.assertNotIn("a->x = 1;", text)
        self.assertNotIn("a->x = 3;", text)

    def test_a_struct_that_only_one_file_knows(self):
        file = Path(self.enterContext(tempfile.TemporaryDirectory())) / "c_globals.rs"
        item = "/// C: struct Seen *\npub static gSeen: Global<*mut {}> = Global::new();"
        for name in ("core::ffi::c_void", "Seen", "core::ffi::c_void"):
            compare.add_items(file, {"gSeen": item.format(name)})
        self.assertIn("Global<*mut Seen>", file.read_text("utf-8"))

    def test_everything_matches_without_a_model(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game").mkdir()
        (top / "game/game.c").write_text(C, "utf-8")
        port, work = top / "port", top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)

        def nobody(*a, **k):
            raise AssertionError("a model was asked")
        runner.run([str(work), str(port), "--models", "none"], ask=nobody)
        data, status = cards._load(work)
        log = (work / ".rom2rust/run.log").read_text("utf-8")
        compared, why = set(), {}
        for cid in data["generated"]:
            compared |= set(data["generated"][cid]["compared"])
            why |= json.loads((work / ".rom2rust/compare" / cid / "drafts.json").read_text("utf-8"))["why"]
        self.assertEqual(why, {})
        self.assertEqual(set(NAMES) - compared, set(), log + str(data.get("why_manual")))
        self.assertEqual({v["state"] for k, v in status.items() if k in data["generated"]}, {"done"}, log)
        cid = next(iter(data["generated"]))
        file = port / "src" / f"port_{cid.replace('-', '_')}.rs"
        text = file.read_text("utf-8")
        for name, (a, b) in MISTAKES.items():  # the comparison would have noticed
            if f"fn {name}(" in text:
                head, tail = text.split(f"fn {name}(", 1)
                body = tail.split("{", 1)
                self.assertIn(a, body[1].split("\n}\n")[0], name)
                text = head + f"fn {name}(" + body[0] + "{" + body[1].replace(a, b, 1)
        file.write_text(text, "utf-8", newline="\n")
        said = leash.run(["cargo", "test", "--offline", "--no-fail-fast", "--test", "original_" + cid.replace("-", "_")], cwd=port, capture_output=True, encoding="utf8").stdout
        self.assertEqual({n for n in MISTAKES if re.search(rf"^test {n} \.\.\. FAILED", said, re.M)}, set(MISTAKES), said[-1500:])

    def test_a_header_with_only_macros_is_no_work(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game").mkdir()
        (top / "game/macros.h").write_text("#define WHEN(x) if (x) { gOn++; }\n#define TWICE(x) do { x; x; } while (0)\n#define LOOP(n) for (int i = 0; i < (n); i++) { gOn += i; }\n", "utf-8")
        (top / "game/game.c").write_text('int gOn;\n#include "macros.h"\nvoid Go(int a) { WHEN(a & 1) TWICE(gOn++); LOOP(a & 7) }\n', "utf-8")
        port, work = top / "port", top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)
        self.assertEqual({c["file"]: c["kind"] for c in cards._load(work)[0]["cards"]}, {"macros.h": "logic", "game.c": "logic"})
        runner.run([str(work), str(port), "--models", "none"], ask=None)
        data, status = cards._load(work)
        self.assertEqual({c["file"]: c["kind"] for c in data["cards"]}, {"macros.h": "types", "game.c": "logic"})
        self.assertEqual([v["state"] for v in status.values()], ["done"])

    def test_what_the_old_console_allowed(self):
        """Pointers in 32 bits, structs declared inside a function, and many answers of the same kind."""
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game").mkdir()
        (top / "game/game.c").write_text("""typedef unsigned char u8; typedef unsigned short u16;
struct Row { const u8 *name; int id; };
struct Rows { struct Row row[40]; u8 text[40][20]; };
extern struct Rows *gRows; extern u8 gLine[64]; extern int gWhere[2];
u8 *End(u8 *to, const u8 *from); void Fit(u8 *to, u8 *end, int size); unsigned Ask(int what); void Copy(const void *from, void *to, unsigned n);
unsigned Low(int *p) { return (unsigned)p + 1; }
void Show(int what) { Copy((u8 *)Ask(what), gRows->text, 64); }
void Halves(u8 *p) { gWhere[0] = (unsigned)p >> 16; gWhere[1] = (unsigned)p & 0xFFFF; }
void Back(void) { Copy((void *)((gWhere[0] << 16) | gWhere[1]), gLine, 4); }
int Known(int group, int num) {
    typedef struct { u16 group; u16 num; } Place;
    Place all[] = {{1, 2}, {3, 40}, {5, 6}};
    for (int i = 0; i < 3; i++) if (all[i].group == group && all[i].num == num) return i;
    return -1;
}
int Ten(int a, int (*more)(int)) { return more ? a * 10 + 1 : a; } int Two(int a, int (*more)(int)) { return more ? 2 : a - 2; }
static int (*const gSteps[2])(int, int (*)(int)) = {Ten, Two}; int Same(int a);
int Step(int a) { return gSteps[a & 1](a, a & 2 ? Same : 0); }
int Look(const struct Row *row, int size);
#define LOOK(x) Look(x, __builtin_types_compatible_p(__typeof__(x), const struct Row *) ? -1 : (int)sizeof(x))
extern const struct Row gKinds[3]; int Kind(int a) { return Look(&gKinds[a & 1], 7) + LOOK(&gKinds[1]); } int Fresh(void) { return LOOK((const struct Row[]){{0}}); }
struct Flags { int size; unsigned on : 1; }; int Asked(struct Flags *f); int Flag(int a) { struct Flags f; f.size = a; f.on = 0; f.on = Asked(&f); return f.on * 2 + f.size; } struct Both { int a : 5; int b : 5; int c : 5; }; int Chain(int v) { struct Both f; f.a = f.b = f.c = v; return f.a + f.b * 3 + f.c * 5; }
void List(int count) {
    for (int i = 0; i < (count & 31); i++) {
        u8 *end = End(gLine, gRows->row[i].name);
        Fit(gLine, end, 60); end = End(gRows->text[i], gLine); Fit(gRows->text[i], end, 80);
        gRows->row[i].name = gRows->text[i]; gRows->row[i].id = i;
    }
}
""", "utf-8")
        port, work = top / "port", top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)
        said = runner.run([str(work), str(port), "--models", "none"], ask=None)
        self.assertEqual([v["state"] for v in cards._load(work)[1].values()], ["done"], said)
        (port / "tests/whole.rs").write_text("""use port::c_calls::{from_32, to_32};
#[test] fn the_full_address_comes_back() {
    let all: Vec<Box<[u8; 5000]>> = (0..50).map(|_| Box::new([7; 5000])).collect();
    let low: Vec<u32> = all.iter().map(|x| to_32(x.as_ptr())).collect();
    for (x, v) in all.iter().zip(&low) {
        assert_eq!(from_32::<u8>(*v as usize) as *const u8, x.as_ptr());
        assert_eq!(from_32::<u8>(*v as i32 as usize) as *const u8, x.as_ptr());
        assert_eq!(from_32::<u8>(*v as usize + 4500) as *const u8, x.as_ptr().wrapping_add(4500));
    }
    for v in &low { assert!(*v >= 0x1000_0000, "could be the number of a script or a song"); }
    let mut apart = low.clone(); apart.sort(); apart.dedup(); assert_eq!(apart.len(), low.len());
    assert!(from_32::<u8>(0).is_null());
    assert!(all[0].as_ptr() as usize > u32::MAX as usize);
}
""", "utf-8")
        ran = leash.output(["cargo", "test", "--offline", "--test", "whole"], port, 300)
        self.assertEqual(ran.returncode, 0, ran.stdout[-1500:])

    def test_a_console_goes_on_where_a_pc_stops(self):
        """Division by 0, item number -1 without a sign, and an address from two halves."""
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game/include/gba").mkdir(parents=True)
        (top / "game/include/gba/io_reg.h").write_text("#define REG_BASE 0x4000000\n", "utf-8")
        (top / "game/game.c").write_text("""typedef unsigned char u8; typedef short s16; typedef unsigned int u32;
extern int gRow[8]; extern s16 gHalf[2]; void Copy(const void *from);
int Over(int a, s16 b) { return a / b; } int Rest(int a, u8 b) { a %= b; return a; } u32 Plain(u32 a, u8 b) { return a / (b + 1u) + a % 7; }
u32 Bare(u32 a, u32 b) { return a / b; } u32 Up(u32 a, u8 b) { return a << b; } int Down(int a, u8 b) { a >>= b; return a + (1 << (b & 7)); }
int Item(u32 i) { return gRow[i]; } int Before(u8 i) { u32 k = i; return gRow[k & 7]; }
void Back(void) { Copy((void *)(gHalf[0] | (gHalf[1] << 16))); }
""", "utf-8")
        port, work = top / "port", top / "work"
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)
        said = runner.run([str(work), str(port), "--models", "none"], ask=None)
        self.assertEqual({v["state"] for k, v in cards._load(work)[1].items() if k.startswith("game-c")}, {"done"}, said)
        code = "".join(re.sub(r"^ *//.*$", "", f.read_text("utf-8"), flags=re.M) for f in (port / "src").glob("port_game*.rs"))
        for text in ("i as i32 as isize", "(k & 7) as usize", "low_half("):
            self.assertIn(text, code)
        name = next((port / "src").glob("port_game*.rs")).stem
        (port / "tests/whole.rs").write_text("""use port::{c_calls::*, c_globals::gRow, %s::*};
#[test] fn the_console_goes_on() { unsafe {
    assert_eq!((Over(5, 0), Over(-5, 0), Over(0, 0), Over(7, -2)), (i32::MAX, i32::MIN, 0, -3));
    assert_eq!((Rest(5, 0), Rest(-5, 0), Rest(-7, 4), Bare(5, 0), Bare(0, 0)), (i32::MAX, i32::MIN, -3, u32::MAX, 0));
    assert_eq!((Up(5, 32), Up(5, 33), Up(1, 31), Down(-5, 40), Down(80, 4)), (0, 0, 1 << 31, 0, 21));
    assert_eq!(low_half(-2), 0xFFFE);
    let mut all = [1, 2, 3, 4, 5, 6, 7, 8, 9];
    gRow.bind(all.as_mut_ptr().add(1).cast());
    assert_eq!((Item(u32::MAX), Item(0), Before(8 + 7)), (1, 2, 9));
} }
""" % name, "utf-8")
        ran = leash.output(["cargo", "test", "--offline", "--test", "whole"], port, 300)
        self.assertEqual(ran.returncode, 0, ran.stdout[-1500:])

    def test_a_model_gets_only_what_is_left(self):
        top = Path(self.enterContext(tempfile.TemporaryDirectory(ignore_cleanup_errors=True))).resolve()
        (top / "game").mkdir()
        (top / "game/game.c").write_text("int gOn;\nint Plus(int a) { return a + gOn; }\nint Twice(int a) { return Plus(a) * 2; }\n"
                                         "int Choice(int a) { return _Generic(a, int: a + 1, default: 0); }\n", "utf-8")
        port, work, real, asked = top / "port", top / "work", draft.drafts, []
        subprocess.run(["cargo", "new", "--lib", "--vcs", "none", str(port)], check=True, capture_output=True)
        cards.split(top / "game", work)

        def some(plan):
            written, why = real(plan)
            self.assertNotIn("Choice", written)
            written.pop("Plus", None)
            return written, why | {"Plus": "left out by this test"}

        def ask(model, prompt, limit, heat):
            asked.append(prompt)
            return 'pub unsafe extern "C-unwind" fn Plus(a: i32) -> i32 { a.wrapping_add(*gOn.get()) }', False
        with mock.patch.object(draft, "drafts", some):
            runner.run([str(work), str(port), "--models", "none"], ask=ask)
            self.assertEqual(asked, [])
            state = {k: v.get("reason") for k, v in cards._load(work)[1].items()}
            self.assertTrue(any(x.startswith(runner.REST) and "Twice" in x for x in state.values()), state)
            runner.run([str(work), str(port), "--models", "Quick"], ask=ask)
        self.assertTrue(asked)
        for prompt in asked:
            self.assertNotIn("The C of Twice:", prompt)
        self.assertIn("The C of Plus:", asked[0])
        kept = (work / ".rom2rust/run/game-c-001.json").read_text("utf-8")
        self.assertIn("Plus(a).wrapping_mul(2)", kept)
        self.assertIn("a.wrapping_add(*gOn.get())", kept)


if __name__ == "__main__":
    unittest.main()
