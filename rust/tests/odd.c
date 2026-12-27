typedef unsigned char u8; typedef signed char s8; typedef unsigned short u16; typedef short s16; typedef unsigned int u32; typedef int s32;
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
