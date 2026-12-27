// Runs the original C and the Rust port on the same random inputs, at the same addresses, and compares every byte.
// Inputs on which the original itself crashes, never ends, or has undefined behaviour are skipped.
#include <malloc.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include "engine.h"
typedef unsigned long long u64;
typedef unsigned char u8;
#define ARENA (512 * 1024)
#define SPACE (1ull << 34)  // address space around the arena that faults when touched
#define LOW_SPACE (1ull << 30)  // the same, when the arena is below 4 GB
static u64 around = SPACE;
#define EDGES (1 << 22)
#define STEPS 400000
#define TAPE 4096
#define KEEP 128

typedef struct { u8 *at; int size; const Ty *t; char name[72]; } Buf;
typedef struct {
    u64 rng; u8 *mem; int top, scale, most_bufs, most_top, keen; const Fn *fn; Buf bufs[384]; const Ty *kinds[384]; int nbufs; char text[1400]; int len;
    int trace, calls, alias;
    // The choices behind an input, one place each, so that an input can be made again with a few of them changed. `loose` makes the bulk: choices nobody keeps.
    int pos, ntape, cap; u64 loose; u64 tape[TAPE];
} Run;
// What was learned from earlier inputs: those that got further than any before, and what the original compared in them.
typedef struct { u64 a, b; } Pair;
typedef struct { int n, good, npairs; Pair pairs[64]; u64 tape[TAPE]; } Kept;
typedef struct { int n, fresh, npairs, seen_pairs, ntrail; int trail[8192]; Pair pairs[64]; Kept kept[KEEP]; u8 seen[EDGES]; } Learned;
static Learned *learned;  // like `hits`, not among the variables that get restored

static u8 *hits;  // not among the variables that get restored
extern char __ImageBase;
__asm__(".globl ___chkstk_ms\n___chkstk_ms:\n\tjmp __chkstk");  // the original is built with GCC's rules, which call it by this name
static __declspec(thread) int steps, counting;
static __declspec(thread) Run *now, *shaped;
static int wishing;  // this input was changed by hand, so its choices alone do not lead here again
static void mark(int at) {  // bit 1: reached, bit 2: reached by an input that the original finished
    if (!learned || wishing || counting != 1 || learned->seen[at] & 2) return;
    if (!(learned->seen[at] & 1)) learned->seen[at] |= 1, learned->fresh++;
    if (learned->ntrail < 8192 && !(learned->seen[at] & 4)) learned->seen[at] |= 4, learned->trail[learned->ntrail++] = at;
}
static u64 passed;  // the last place of the original that was reached
void __sanitizer_cov_trace_pc(void) {
    if (!counting) return;
    passed = (u64)__builtin_return_address(0) - 1;
    int at = (int)(((char *)__builtin_return_address(0) - &__ImageBase) % EDGES);
    hits[at] = 1; mark(at);
    if (++steps > STEPS) { steps = 0; RaiseException(0xE0000001, 0, 0, 0); }
}
// The original compares two values. Numbers that came close to each other are worth trying.
static struct { u64 a, b; int bits; } last;  // before the original stops at the end of a table: the place it wanted, and the size of the table
static int an_address(u64 v) {  // below 4 GB: in the arena, or in this library
    const IMAGE_NT_HEADERS *h = (void *)(&__ImageBase + ((const IMAGE_DOS_HEADER *)&__ImageBase)->e_lfanew);
    return now && v - (u64)now->mem < ARENA || v - (u64)&__ImageBase < h->OptionalHeader.SizeOfImage;
}
static void compares(u64 a, u64 b, char *from) {
    if (counting != 1 || !learned) return;
    last.a = a; last.b = b;
    if (a == b) { mark((int)((((u64)(from - &__ImageBase)) * 2654435761u >> 3) % EDGES)); return; }
    if (a + 65536 > 1ull << 40 && a + 65536 < ~0ull << 32 || b + 65536 > 1ull << 40 && b + 65536 < ~0ull << 32) return;  // addresses
    if (an_address(a) || an_address(b)) return;
    int k = learned->seen_pairs++; if (k >= 64) k = (int)(((u64)learned->seen_pairs * 0x9E3779B97F4A7C15ull >> 20) % (u64)learned->seen_pairs);
    if (k < 64) { learned->pairs[k] = (Pair){a, b}; if (learned->npairs < 64 && k == learned->npairs) learned->npairs++; }
}
#define COMPARES(bytes, type) \
    void __sanitizer_cov_trace_cmp##bytes(type a, type b) { compares(a, b, __builtin_return_address(0)); last.bits = bytes * 8; } \
    void __sanitizer_cov_trace_const_cmp##bytes(type a, type b) { compares(b, a, __builtin_return_address(0)); last.bits = bytes * 8; }
COMPARES(1, u8) COMPARES(2, unsigned short) COMPARES(4, unsigned) COMPARES(8, u64)
void __sanitizer_cov_trace_switch(u64 v, u64 *cases) { if (counting && learned) for (u64 k = 0; k < cases[0] && k < 40; k++) compares(v, cases[2 + k], (char *)__builtin_return_address(0) + k); }
const char *rom2rust_missing;  // the function that a test ran into, and that is not in this card
void rom2rust_outside(void) { ULONG_PTR name = (ULONG_PTR)rom2rust_missing; rom2rust_missing = 0; RaiseException(0xE0000002, 0, 1, &name); }
#define STOPS 0xE0000003  // a result like any other: the port must stop at the same place
void rom2rust_stops(void) { RaiseException(STOPS, 0, 0, 0); }

static u64 roll(u64 *g) { *g ^= *g << 13; *g ^= *g >> 7; *g ^= *g << 17; return *g; }
static u64 next(Run *r) { return roll(r->loose ? &r->loose : &r->rng); }
static u64 any(Run *r, u64 n) { return (u64)(((unsigned __int128)next(r) * n) >> 64); }  // a random number that is not a choice of its own
static int known(Run *r, u64 *v) { if (r->loose || r->pos >= r->ntape) return 0; *v = r->tape[r->pos++]; return 1; }
static u64 chosen(Run *r, u64 v) { if (!r->loose) { if (r->pos < TAPE) r->tape[r->pos] = v; r->pos++; } return v; }
static u64 below(Run *r, u64 n) { u64 v; return known(r, &v) ? v % n : chosen(r, any(r, n)); }
// The bulk of the data: one choice stands for all of it. Returns what to give to `tight` afterwards.
static u64 loosen(Run *r) { u64 was = r->loose; if (!was) r->loose = (below(r, 1ull << 62) + 1) * 0x9E3779B97F4A7C15ull | 1; return was; }
static void tight(Run *r, u64 was) { r->loose = was; }
static void say(Run *r, const char *f, ...) {
    va_list v; va_start(v, f);
    if (r->len < (int)sizeof r->text - 100) { int n = vsnprintf(r->text + r->len, 100, f, v); r->len += n > 99 ? 99 : n; }
    va_end(v);
}
static u64 invent(Run *r, u64 max) {
    int p = (int)any(r, 100);
    if (!r->scale) return any(r, 9) & max;
    if (r->cap && p < 85) return any(r, r->cap) & max;  // small numbers everywhere: each of them can be a place in a short table
    if (r->cap) p = (int)any(r, 100);
    if (r->keen && r->fn->nlits && any(r, 4)) return (u64)r->fn->lits[any(r, r->fn->nlits)] & max;  // code that waits for several exact numbers at once
    if (p < 42) return any(r, 33) & max;
    if (p < 60) return any(r, 256) & max;
    if (p < 78 && r->fn->nlits) return (u64)(r->fn->lits[any(r, r->fn->nlits)] + (p < 72 ? 0 : (long long)any(r, 3) - 1)) & max;
    if (p < 85) return any(r, 2000) & max;
    if (p < 95) { u64 e[] = {0, 1, max, max >> 1, (max >> 1) + 1}; return e[any(r, 5)]; }
    return next(r) & max;
}
static u64 pick(Run *r, int bits, int sign) {
    u64 v, max = bits >= 64 ? ~0ull : (1ull << bits) - 1;
    return known(r, &v) ? v & max : chosen(r, invent(r, max));
}
// Start from an input that got further than others, and change a little.
static void vary(Run *r) {
    Learned *l = learned; const Kept *k = &l->kept[any(r, l->n)];
    for (int i = 0; i < 3 && !k->good; i++) k = &l->kept[any(r, l->n)];  // rather one that the original finished
    memcpy(r->tape, k->tape, sizeof(u64) * k->n); r->ntape = k->n;
    if (!k->n) return;
    for (int todo = 1 + (int)any(r, 4); todo; todo--) {
        int what = (int)any(r, 10), at = (int)any(r, any(r, 2) && k->n > 48 ? 48 : k->n);
        if (what < 5 && k->npairs) {  // a number the original compared: give it the value it was compared to
            Pair p = k->pairs[any(r, k->npairs)]; if (any(r, 2)) { u64 t = p.a; p.a = p.b; p.b = t; }
            for (int off = 0, done = 0; off <= 16 && !done; off = off ? off * 2 : 1) for (int i = 0, j = (int)any(r, k->n); i < k->n && !done; i++, j = (j + 1) % k->n) {
                long long d = (long long)(p.a - r->tape[j]); if (d > 1ll << 31) d -= 1ll << 32;
                if ((unsigned)p.a >= 0xFFFF0000u && r->tape[j] < 65536 && off == 0) d = (short)p.a == (short)r->tape[j] ? 0 : 99;  // a negative number that was a short one
                if (d >= -off && d <= off) r->tape[j] = p.b - (u64)d, done = 1;
            }
        } else if (what < 6) for (int i = 0, one = any(r, 2) ? 2 : 8, top = 2 + (int)any(r, 8); i < k->n; i++) { if (!any(r, one)) r->tape[i] %= top; }  // many smaller numbers
        else if (what < 7) r->ntape = at;  // new from here on
        else if (what < 8) r->tape[at] += any(r, 3) - 1;
        else r->tape[at] = invent(r, ~0ull);
    }
}
static void learn(Run *r, int good) {
    Learned *l = learned; int better = l->fresh; 
    for (int i = 0; i < l->ntrail; i++) { u8 *m = &l->seen[l->trail[i]]; *m &= ~4; if (good && !(*m & 2)) *m |= 2, better++; }
    if (better && r->pos) {
        int at = l->n < KEEP ? l->n++ : (int)any(r, KEEP);
        Kept *k = &l->kept[at]; k->n = r->pos < TAPE ? r->pos : TAPE; k->good = good; memcpy(k->tape, r->tape, sizeof(u64) * k->n); k->npairs = l->npairs; memcpy(k->pairs, l->pairs, sizeof k->pairs);
    }
}
// Where a value sits, for messages. Only written out when needed: a save file has thousands of fields.
typedef struct Path { const char *name; const struct Path *up; } Path;
static int spell(const Path *p, char *out, int n) {
    int k = p->up ? spell(p->up, out, n) : 0; *out = k ? *out : 0;
    int w = snprintf(out + k, n - k, "%s%s", k && *p->name != '[' ? "." : "", p->name);
    return w > n - k - 1 ? n - 1 : k + w;
}
static int steps_only;  // a constant list of functions is filled: with recording ones, never with another real function
static int real_ones;  // this input holds the address of a real function
static void fill(Run *r, u8 *p, const Ty *t, const Path *path, int depth, int quiet);
static u8 *make(Run *r, const Ty *t, const Path *path, int depth, int quiet) {
    int one = t ? t->size : 1, n = one == 1 ? 32768 : t->kind == K_REC ? 16 : 512;
    if (depth > 1) n = one == 1 ? 4096 : t->kind == K_REC ? 4 : 64;
    if (depth > 3) n = one == 1 ? 256 : t->kind == K_REC ? 2 : 16;
    if (one > 1024) n = 1;  // a save file: nobody keeps a list of those
    int size = one * n;
    if (size > 65536) { n = 65536 / one; if (n < 1) n = 1; size = n * one; }
    int kept = now ? 0 : 1;  // room that the inputs leave for what other functions return
    int most = kept ? r->most_top : ARENA - 65536;
    if (kept && r->top + size + 64 > most) {  // less of it, and at least one: a null pointer here would stop every input
        n = (most - r->top - 64) / one; if (n < 1) n = one == 1 ? 64 : 1; size = n * one;
        if (depth < 2) most = ARENA - 65536 - ARENA / 8;
    }
    if (r->top + size + 64 > most || r->nbufs >= (kept ? depth < 2 && !quiet ? 240 : r->most_bufs : 256)) {  // full: point at something of the same kind
        int n = r->nbufs, k = (int)below(r, n + 1); if (k == n) k = 0;
        for (int i = k; i < n; i++) if (r->kinds[i] == t) return r->bufs[i].at;
        for (int i = 0; i < k; i++) if (r->kinds[i] == t) return r->bufs[i].at;
        return 0;
    }
    r->kinds[r->nbufs] = t; Buf *b = &r->bufs[r->nbufs++]; b->at = r->mem + r->top; b->size = size; b->t = t; spell(path, b->name, sizeof b->name);
    r->top += (size + 64 + 15) & ~15;
    u8 *at = b->at;
    if (one == 1) {  // bytes: random data, small numbers, or text
        int how = (int)below(r, 3); u64 was = loosen(r);
        if (how) for (int i = 0; i < size; i++) at[i] = how == 1 ? (u8)any(r, 17) : (u8)(32 + any(r, 95));
        if (how == 2) at[any(r, 40)] = 0;
        tight(r, was);
    } else {
        Path sub = {"[]", path};
        u64 was = 0; int few = depth > 1 ? 1 : 4;
        for (int i = 0; i < n; i++) { if (i == few) was = loosen(r); fill(r, at + i * one, t, i ? &sub : path, depth, quiet || i); }
        if (n > few) tight(r, was);
    }
    return at;
}
// The bulk of big tables, which is most of the work of a test: exactly what `fill`, `pick` and `invent` do there, with the random number kept at hand in `g`.
#define ANY(n) (roll(&g), (u64)(((unsigned __int128)g * (u64)(n)) >> 64))
#define INVENT(max) { \
    int p_ = (int)ANY(100); const Fn *fn = r->fn; v = 0; \
    if (!r->scale) v = ANY(9); \
    else if (r->cap && p_ < 85) v = ANY(r->cap); \
    else { \
        if (r->cap) p_ = (int)ANY(100); \
        if (r->keen && fn->nlits && ANY(4)) v = (u64)fn->lits[ANY(fn->nlits)]; \
        else if (p_ < 42) v = ANY(33); \
        else if (p_ < 60) v = ANY(256); \
        else if (p_ < 78 && fn->nlits) { v = (u64)fn->lits[ANY(fn->nlits)]; if (p_ >= 72) v += ANY(3) - 1; } \
        else if (p_ < 85) v = ANY(2000); \
        else if (p_ < 95) { u64 e[] = {0, 1, max, max >> 1, (max >> 1) + 1}; v = e[ANY(5)]; } \
        else v = roll(&g); \
    } \
    v &= max; }
static inline u64 most(int bits) { return bits >= 64 ? ~0ull : (1ull << bits) - 1; }
// A union of pointers: which of them this input uses.
static int other_way(Run *r, const Ty *t, int i) {
    int k = 1; while (i - k >= 0 && t->f[i - k].t->kind == K_PTR && t->f[i - k].off == t->f[i].off) k++;
    return k > 1 && below(r, k) != 0;
}
static u64 bulk(Run *r, u8 *p, const Ty *t, const Path *path, int depth, u64 g) {
    u64 v;
    if (t->kind == K_REC) {
        for (int i = 0; i < t->n; i++) {
            const Fld *f = &t->f[i]; const Ty *u = f->t; int count = f->count;
            if (u->kind == K_PTR && other_way(r, t, i)) continue;
            if (f->bits) { if (count) { u64 max = most(f->bits); INVENT(max) f->set(p, v); } continue; }
            u64 was = 0; Path sub = {f->name, path};
            for (int k = 0; k < count; k++) { if (k == 16) was = g; g = bulk(r, p + f->off + k * u->size, u, &sub, depth, g); }
            if (count > 16) g = was;
        }
    } else if (t->kind == K_INT) {
        u64 max = most(t->size * 8); INVENT(max)
        if (t->size == 1) *p = (u8)v; else if (t->size == 2) memcpy(p, &v, 2); else if (t->size == 4) memcpy(p, &v, 4); else memcpy(p, &v, t->size);
    } else { r->loose = g; fill(r, p, t, path, depth, 1); g = r->loose; }
    return g;
}
static void fill(Run *r, u8 *p, const Ty *t, const Path *path, int depth, int quiet) {
    if (quiet && r->loose && (t->kind == K_REC || t->kind == K_INT)) { r->loose = bulk(r, p, t, path, depth, r->loose); return; }
    char at[72]; if (!quiet && t->kind != K_REC) spell(path, at, sizeof at);
    if (t->kind == K_REC) {
        for (int i = 0; i < t->n; i++) {
            const Fld *f = &t->f[i]; Path sub = {f->name, path};
            if (f->bits && !f->count || f->t->kind == K_PTR && other_way(r, t, i)) continue;  // only there to say where it is
            if (f->bits) { u64 v = pick(r, f->bits, f->t->sign); f->set(p, v); if (!quiet) { spell(&sub, at, sizeof at); say(r, "%s=%llu ", at, v); } }
            else {
                u64 was = 0;
                for (int k = 0; k < f->count; k++) { if (k == 16) was = loosen(r); fill(r, p + f->off + k * f->t->size, f->t, &sub, depth, quiet || f->count > 4); }
                if (f->count > 16) tight(r, was);
            }
        }
    } else if (t->kind == K_PTR) {
        u8 *q = 0; int same = r->alias && t->to && t->to->kind == K_REC && !now && !below(r, 3);  // lists and trees point back to each other
        for (int i = same ? (int)below(r, r->nbufs + 1) : 0, k = 0; same && k < r->nbufs && !q; k++) if (r->kinds[(i + k) % r->nbufs] == t->to) q = r->bufs[(i + k) % r->nbufs].at;
        if (!q && depth < 4 && below(r, 50) != 49) q = make(r, t->to, path, depth + 1, quiet);
        memcpy(p, &q, 8);
        if (!q && !quiet) say(r, "%s=NULL ", at);
    } else if (t->kind == K_FN && t->fns) {
        int which = (int)below(r, 10), more = 0; void *q = which < 9 ? t->fns[which % 3] : 0;
        while (t->fns[3 + more]) more++;
        if (more && !now && below(r, 2) && !steps_only) q = t->fns[3 + below(r, more)], which = 0, real_ones = 1;  // `if (task->func == Task_Fade)`: a function that the code names
        if (steps_only == 2) { void *was; memcpy(&was, p, 8); q = was ? t->fns[which % 3] : 0; }  // the compiler has read this list: a place without a function stays one
        memcpy(p, &q, 8);
        if (!quiet) { if (q) say(r, "%s=function %d ", at, which % 3 + 1); else say(r, "%s=NULL ", at); }
    } else if (t->kind == K_FLOAT) {
        double v = ((double)below(r, 4001) - 2000) / (below(r, 2) ? 1 : 64); float f = (float)v;
        if (t->size == 4) memcpy(p, &f, 4); else memcpy(p, &v, 8);
        if (!quiet) say(r, "%s=%g ", at, v);
    } else {
        u64 v = t->kind == K_BOOL ? below(r, 2) : pick(r, t->size * 8, t->sign);
        memcpy(p, &v, t->size);
        if (!quiet) say(r, t->sign ? "%s=%lld " : "%s=%llu ", at, t->sign && t->size < 8 ? (long long)(v << (64 - 8 * t->size)) >> (64 - 8 * t->size) : (long long)v);
    }
}
unsigned long long rom2rust_below(unsigned long long n) { return n ? below(now ? now : shaped, n) : 0; }
unsigned int rom2rust_low(void *function) {
    static struct { void *to; u8 *at; } made[64]; static int n;
    for (int i = 0; i < n; i++) if (made[i].to == function) return (unsigned)(u64)made[i].at;
    if (n == 64) return 0;
    u8 *at = 0; for (u64 try_ = 0x20000000; !at && try_ < 0x70000000; try_ += 65536) at = VirtualAlloc((void *)try_, 4096, MEM_RESERVE | MEM_COMMIT, PAGE_EXECUTE_READWRITE);
    if (!at) return 0;
    memcpy(at, "\xFF\x25\0\0\0\0", 6); memcpy(at + 6, &function, 8);  // jump to the address that stands behind this
    made[n].to = function; made[n++].at = at; return (unsigned)(u64)at;
}
void *rom2rust_room(int size) {
    static const Ty byte = {K_INT, 1, 0}; Run *r = now ? now : shaped;
    if (size > 0 && now && (r->top + size + 64 > ARENA - 65536 || r->nbufs >= 380))  // an answer in a long loop: the same room again
        for (int i = 0; i < r->nbufs; i++) if (r->kinds[i] == &byte && r->bufs[i].size >= size) return r->bufs[i].at;
    if (size < 1 || r->top + size + 64 > ARENA - 65536 || r->nbufs >= 380) RaiseException(0xE0000002, 0, 0, 0);
    r->kinds[r->nbufs] = &byte; Buf *b = &r->bufs[r->nbufs++]; b->at = r->mem + r->top; b->size = size; b->t = &byte; strcpy(b->name, "shaped");
    r->top += (size + 64 + 15) & ~15; u64 was = loosen(r); for (int i = 0; i < size; i++) b->at[i] = (u8)any(r, 256); tight(r, was);
    return b->at;
}
// Addresses that cannot be the same in C and Rust get a common name before anything is compared.
#define LOCAL 0x10CA110CA110CA11ull  // a variable of the function itself
#define WORDS 0x7E877E877E877E87ull   // constant text in the program
#define CODE 0xC0DEC0DEC0DEC0DEull   // a place inside the original's code: nothing a port could copy
#define PAIRS 4096
static struct { u64 port, original; } pairs[PAIRS]; static int npairs;
// The lists are long, and nearly every value in memory is no function at all: its last 18 bits tell that at once.
static u8 ends[1 << 15];
static int in_pairs(u64 v) { return ends[v >> 3 & 0x7FFF] >> (v & 7) & 1; }
static void ends_in(u64 v) { ends[v >> 3 & 0x7FFF] |= 1 << (v & 7); }
__declspec(dllexport) void rom2rust_pair(u64 port, u64 original) {
    for (int i = 0; i < npairs; i++) if (pairs[i].port == port && pairs[i].original == original) return;
    if (npairs < PAIRS) { pairs[npairs].port = port; pairs[npairs++].original = original; ends_in(port); ends_in(original); }
}
// The original's address for a function. Rust keeps functions with the same code only once: then the originals of all of them get the address of the first.
static u64 paired(u64 v) {
    if (!in_pairs(v)) return v;
    int i = 0; while (i < npairs && pairs[i].port != v) i++;
    if (i == npairs) for (i = 0; i < npairs && pairs[i].original != v; i++) {}
    if (i == npairs) return v;
    for (int k = 0; k < i; k++) if (pairs[k].port == pairs[i].port) return pairs[k].original;
    return pairs[i].original;
}
// Constant tables are made writable for the random inputs. Texts can lie on the same page: remember that the page was read-only.
static u64 opened[4096]; static int nopened;
static void open_up(void *at, int size) {
    for (u64 page = (u64)at & ~4095ull; page < (u64)at + size; page += 4096) {
        DWORD old; if (!VirtualProtect((void *)page, 1, PAGE_READWRITE, &old) || old != PAGE_READONLY) continue;
        if (nopened < 4096) opened[nopened++] = page;
    }
}
static int was_constant(u64 v) { for (int i = 0; i < nopened; i++) if (opened[i] == (v & ~4095ull)) return 1; return 0; }
// Also a list whose length is a variable: C has it on the stack, a port as a Vec. Nothing else that a function can reach is on the heap.
static int is_local(u64 v) {
    ULONG_PTR a, b; GetCurrentThreadStackLimits(&a, &b); if (v >= a && v < b) return 1;
    if (v < 1ull << 32 || now && v >= (u64)now->mem && v < (u64)now->mem + ARENA) return 0;
    MEMORY_BASIC_INFORMATION m; return VirtualQuery((void *)v, &m, sizeof m) && m.State == MEM_COMMIT && m.Type == MEM_PRIVATE && m.Protect == PAGE_READWRITE;
}
static u64 common(u64 v, int text) {
    if (v < 65536) return v;
    if (is_local(v)) return LOCAL;
    if ((v = paired(v)), now && v >= (u64)now->mem && v < (u64)now->mem + ARENA) return v;
    for (int i = 0; i < rom2rust_nfakes; i++) if ((u64)rom2rust_fakes[i].at == v) return v;
    for (int i = 0; i < rom2rust_nnamed; i++) if ((u64)rom2rust_named[i].at == v) return v;
    for (const Ref *g = rom2rust_globals; g->name; g++) if (v >= (u64)g->at && v < (u64)g->at + g->t->size * g->count) return v;
    MEMORY_BASIC_INFORMATION m;
    if (!VirtualQuery((void *)v, &m, sizeof m) || m.State != MEM_COMMIT || m.Type != MEM_IMAGE) return v;
    if (m.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)) return CODE;
    return text && (m.Protect == PAGE_READONLY || was_constant(v)) ? WORDS : v;
}
// Which bytes of a value mean something: the gaps between fields do not.
static void meaning(const Ty *t, u8 *out) {
    if (t->kind != K_REC) { memset(out, 255, t->size); return; }
    for (int i = 0; i < t->n; i++) { const Fld *f = &t->f[i]; if (f->bits) f->set(out, ~0ull); else for (int k = 0; k < f->count; k++) meaning(f->t, out + f->off + k * f->t->size); }
}
// A main loop never ends by itself: when it has waited for the next picture often enough, that was all of it. Both sides have made the same number of calls then, or they differ.
void rom2rust_waits(void) { if (now && now->calls > 200) rom2rust_stops(); }
// Stand-ins for functions in other files: both sides get the same answers, and the calls themselves are compared.
// A call is written down as {function, bytes, number of arguments, where the contents start}, the arguments, then {argument, bytes} and the contents for each argument that
// points to a variable of the caller or to constant text.
#define TRACE 8192
#define FULL 48000
#define SEEN 3072  // what a device was asked, and the calls that came after the full list: how many, and all of them in one number
static void fill(Run *r, u8 *p, const Ty *t, const Path *path, int depth, int quiet);
void rom2rust_called(int which, int n, const void *const *args, const int *sizes, const Ty *const *types) {
    static const Path none = {"", 0};
    Run *r = now;
    if (!r || r->trace > 60000) rom2rust_outside();
    int *head = (int *)(r->mem + r->trace), at = r->trace + 16;
    for (int i = 0; i < n; i++) {
        if (at + sizes[i] + 8 > 65000) rom2rust_outside();
        int room = (sizes[i] + 7) & ~7; memset(r->mem + at, 0, room);
        if (types[i] && types[i]->kind == K_REC) { u8 *m = r->mem + at; meaning(types[i], m); for (int k = 0; k < sizes[i]; k++) m[k] &= ((const u8 *)args[i])[k]; }
        else memcpy(r->mem + at, args[i], sizes[i]);
        at += room;
    }
    int body = at;
    for (int i = 0, a = r->trace + 16; i < n; a += (sizes[i] + 7) & ~7, i++) {
        const Ty *t = types[i]; u64 v = 0, c;
        if (!t || (t->kind != K_PTR && t->kind != K_FN)) continue;
        memcpy(&v, r->mem + a, 8); c = common(v, t->kind == K_PTR && t->to && t->to->size == 1); memcpy(r->mem + a, &c, 8);
        if ((c != LOCAL && c != WORDS) || !t->to || t->to->size > 8192) continue;
        int size = t->to->size;
        if (c == WORDS) for (size = 0; size < 400 && ((u8 *)v)[size]; size++) {}
        int room = (size + 7) & ~7;
        if (at + room + 8 > 65000) rom2rust_outside();
        ((int *)(r->mem + at))[0] = i + 1; ((int *)(r->mem + at))[1] = size; at += 8;
        u8 *to = r->mem + at; memset(to, 0, room);
        if (c == LOCAL) meaning(t->to, to); else memset(to, 255, size);
        for (int k = 0; k < size; k++) to[k] &= ((u8 *)v)[k];
        if (c == LOCAL) for (int k = 0; k + 8 <= size; k += 8) { u64 x; memcpy(&x, to + k, 8); x = common(x, 0); memcpy(to + k, &x, 8); }
        at += room;
    }
    head[0] = which + 1; head[1] = at - r->trace; head[2] = n; head[3] = body - r->trace; r->calls++;
    if (r->trace < FULL) r->trace = at;
    else {  // a long loop: from here on the calls are added up in one number, each in the place of the one before
        u64 *late = (u64 *)(r->mem + SEEN) + 2; late[0]++;
        for (int k = r->trace; k < at; k += 8) { u64 v; memcpy(&v, r->mem + k, 8); if (v == CODE) v = 0; late[1] = (late[1] ^ v) * 0x9E3779B97F4A7C15ull; late[1] ^= late[1] >> 29; }
        memset(r->mem + r->trace, 0, at - r->trace);
    }
    if (at < 65000) memset(r->mem + at, 0, 16);
    // A function that gets a changeable variable of the caller usually fills it in.
    for (int i = 0; i < n; i++) if (types[i] && types[i]->kind == K_PTR && !types[i]->sign && types[i]->to) { u64 v; memcpy(&v, args[i], 8); if (is_local(v)) fill(r, (u8 *)v, types[i]->to, &none, 1, 1); }
}
// A call with any number of arguments: the text says how many there are and what they are.
void rom2rust_called_more(int which, int n, const void *const *args, const int *sizes, const Ty *const *types, const char *format, const void *more) {
    static const Ty number = {K_INT, 4, 1}, big = {K_INT, 8, 1}, letter = {K_INT, 1, 0}, text = {K_PTR, 8, 1, &letter}, place = {K_PTR, 8, 1};
    const void *a[24]; int s[24]; const Ty *t[24]; const u64 *slot = more;
    for (int i = 0; i < n; i++) a[i] = args[i], s[i] = sizes[i], t[i] = types[i];
    if (common((u64)format, 1) == WORDS) for (const char *c = format; *c && n < 24; c++) if (*c == '%' && c[1] == '%') c++; else if (*c == '%') {
        int wide = 0; for (c++; *c && !((*c >= 'a' && *c <= 'z' && *c != 'l' && *c != 'h') || (*c >= 'A' && *c <= 'Z')); c++) wide += *c == 'l';
        if (*c == 's' || *c == 'S') { MEMORY_BASIC_INFORMATION m; if (!VirtualQuery((void *)*slot, &m, sizeof m) || m.State != MEM_COMMIT) { t[n] = &number; a[n] = slot++; s[n++] = 4; if (!*c) break; continue; } }  // a number where text belongs: its upper half is whatever was there
        t[n] = *c == 's' || *c == 'S' ? &text : *c == 'p' ? &place : wide > 1 || *c == 'f' || *c == 'g' || *c == 'e' ? &big : &number;
        a[n] = slot++; s[n] = t[n]->size; n++;
        if (!*c) break;
    }
    rom2rust_called(which, n, a, s, t);
}
// A place past the end of a table, somewhere in the inputs: every field with that number gets one inside the table, and the original starts again.
// Both sides get the same repaired input. What other functions return is made during the call, so those repairs are kept for it.
static struct { u64 a, b, to; int bits, sum; } repairs[12];  // sum: no field alone was the place, such as in `list[page * 2 + line]`: all parts get smaller
 static int nrepairs;
static int same_place(u64 v, int size, int k) {
    u64 all = repairs[k].bits >= 64 ? ~0ull : (1ull << repairs[k].bits) - 1, wide = size < 8 ? (u64)((long long)(v << (64 - 8 * size)) >> (64 - 8 * size)) : v;
    return (v & all) == repairs[k].a || (wide & all) == repairs[k].a;
}
static int first_bit(const Ty *t, const Fld *f) {  // where a bit field starts, found once by setting it
    static struct { const Fld *f; int at; } known_[1024]; int spot = (int)((u64)f / sizeof *f % 1024);
    if (known_[spot].f != f) {
        u8 one[264] = {0}; int at = 0; f->set(one, ~0ull); while (at < t->size * 8 && !(one[at / 8] >> at % 8 & 1)) at++;
        known_[spot].f = f; known_[spot].at = at < t->size * 8 ? at : -1;
    }
    return known_[spot].at;
}
static int repair(u8 *p, const u8 *old, const Ty *t, int k) {
    int n = 0; const u64 half_ = (repairs[k].b + 1) / 2;
    if (t->kind == K_REC) {
        for (int i = 0; i < t->n; i++) {
            const Fld *f = &t->f[i];
            if (!f->bits) for (int j = 0; j < f->count; j++) n += repair(p + f->off + j * f->t->size, old + f->off + j * f->t->size, f->t, k);
            else if (f->count && t->size <= 256 && !repairs[k].sum && (f->bits >= 63 || repairs[k].a < 1ull << f->bits)) {
                int at = first_bit(t, f); if (at < 0 || at / 8 + 8 > t->size && t->size >= 8) at = -1;
                u64 v = 0; if (at >= 0) { memcpy(&v, p + at / 8, t->size < 8 ? t->size - at / 8 : 8); v = v >> at % 8 & most(f->bits); }
                if (at >= 0 ? v != repairs[k].a && f->bits + at % 8 <= 64 : 0) continue;
                u8 was[256]; memcpy(was, p, t->size); f->set(p, repairs[k].a);
                if (memcmp(was, p, t->size)) memcpy(p, was, t->size); else f->set(p, repairs[k].to), n++;
            }
        }
    } else if (t->kind == K_INT) {
        u64 v = 0; memcpy(&v, old, t->size);
        if (repairs[k].sum) { if (v >= half_ && v <= repairs[k].a) v %= half_, memcpy(p, &v, t->size), n++; }
        else if (same_place(v, t->size, k)) v = repairs[k].to, memcpy(p, &v, t->size), n++;
    } else if (t->kind == K_PTR || t->kind == K_FN) memcpy(p, old, 8);  // the bytes of a union can lie over it
    return n;
}
// Memory that the original reads as another type than the one it was made for.
static int repair_raw(Run *r, int nbufs, int k) {
    int n = 0;
    for (int b = 0; b < nbufs; b++) for (int j = 0; j + 8 <= r->bufs[b].size; j += 8) {
        u8 *p = r->bufs[b].at + j; u64 v; memcpy(&v, p, 8);
        if (v - (u64)r->mem < ARENA || an_address(v) || v >> 40 && v >> 40 == (u64)&__ImageBase >> 40) continue;  // an address
        for (int one = 2; one <= 4; one += 2) for (int i = 0; i < 8; i += one) {
            u64 w = 0; memcpy(&w, p + i, one);
            if (same_place(w, one, k)) w = repairs[k].to, memcpy(p + i, &w, one), n++;
        }
    }
    return n;
}
void rom2rust_answer(void *out, const Ty *t) {
    static const Path none = {"", 0}; if (!now) return;
    int made = now->nbufs; fill(now, out, t, &none, 1, 1);
    for (int k = 0; k < nrepairs; k++) for (int b = made; b < now->nbufs; b++) {
        const Buf *f = &now->bufs[b]; int one = f->t ? f->t->size : 0; static u8 old[65536];
        if (one && f->size <= (int)sizeof old) { memcpy(old, f->at, f->size); for (int j = 0; j + one <= f->size; j += one) repair(f->at + j, old + j, f->t, k); }
    }
    for (int k = 0; k < nrepairs && t->size <= 1024 && t->kind != K_PTR; k++) { u8 old[1024]; memcpy(old, out, t->size); repair(out, old, t, k); }
}
static void call_text(Run *r, const u8 *mem, int at, char *out, int n) {
    const int *h = (const int *)(mem + at);
    if (h[0] < 1 || at >= 65000) { snprintf(out, n, "no more calls"); return; }
    int k = snprintf(out, n, "%s(", rom2rust_fakes[h[0] - 1].name);
    for (int i = 0; i < h[2] && k < n - 40; i++) {
        u64 v = *(const u64 *)(mem + at + 16 + 8 * i); const char *name = v == LOCAL ? "&local" : v == WORDS ? "text" : v == CODE ? "code" : 0;
        for (int j = 0; j < rom2rust_nfakes && !name; j++) if (v && (u64)rom2rust_fakes[j].at == v) name = rom2rust_fakes[j].name;
        for (int j = 0; j < rom2rust_nnamed && !name; j++) if (v && (u64)rom2rust_named[j].at == v) name = rom2rust_named[j].name;
        k += name ? snprintf(out + k, n - k, "%s%s", i ? ", " : "", name) : snprintf(out + k, n - k, "%s0x%llx", i ? ", " : "", v);
    }
    snprintf(out + k, n - k, ")");
}
// What an argument points to, when only that differs.
static void contents_text(const u8 *want, const u8 *mem, int at, char *out, int n) {
    const int *h = (const int *)(want + at), *g = (const int *)(mem + at); *out = 0;
    if (h[0] < 1 || h[0] != g[0] || h[2] != g[2]) return;
    int a = at + h[3], end = at + h[1]; if (memcmp(want + at + 16, mem + at + 16, h[3] - 16)) return;
    while (a < end) {
        int arg = *(const int *)(want + a), x = *(const int *)(want + a + 4), y = *(const int *)(mem + a + 4), k = 0;
        const char *p = (const char *)want + a + 8, *q = (const char *)mem + a + 8;
        while (k < x && k < y && p[k] == q[k]) k++;
        if (k < x || x != y) {
            if (*(const u64 *)(want + at + 8 + 8 * arg) == WORDS) snprintf(out, n, "The text in argument %d differs: original \"%.*s\", port \"%.*s\"\n", arg, x, p, y, q);
            else snprintf(out, n, "The variable that argument %d points to differs at byte %d: original 0x%02x, port 0x%02x\n", arg, k, (u8)p[k], (u8)q[k]);
            return;
        }
        a += 8 + ((x + 7) & ~7);
    }
}
// The name of the field at this byte, such as data[14]
static void field_at(const Ty *t, int at, char *out, int n) {
    *out = 0;
    while (t && t->kind == K_REC) {
        const Fld *f = 0;
        for (int i = 0; i < t->n; i++) if (!t->f[i].bits && at >= t->f[i].off && at < t->f[i].off + t->f[i].count * t->f[i].t->size) f = &t->f[i];
        if (!f) { if (!*out) snprintf(out, n, "a bit field or a gap"); return; }
        int k = (int)strlen(out), e = (at - f->off) / f->t->size;
        if (f->count > 1) snprintf(out + k, n - k, "%s%s[%d]", k ? "." : "", f->name, e); else snprintf(out + k, n - k, "%s%s", k ? "." : "", f->name);
        at -= f->off + e * f->t->size; t = f->t;
    }
}
static int ref_size(const Ref *g) { return g->t->size * g->count; }

#define SMASHED 0xE0000004  // it wrote past the end of an array of its own
// Why the original could not finish: counted for the message when too few inputs work.
typedef struct { int n; DWORD code; u64 at, pc; } Why;
static Why *why;  // in memory of its own: undoing a crash must not undo this
static void note(EXCEPTION_POINTERS *e) {
    DWORD c = e->ExceptionRecord->ExceptionCode; u64 at = c == EXCEPTION_ACCESS_VIOLATION ? e->ExceptionRecord->ExceptionInformation[1] : c == 0xE0000002 && e->ExceptionRecord->NumberParameters ? e->ExceptionRecord->ExceptionInformation[0] : 0;
    u64 pc = c == EXCEPTION_ILLEGAL_INSTRUCTION || c == SMASHED ? passed : (u64)e->ExceptionRecord->ExceptionAddress;  // all checks of a function share one such instruction, which has no line
    if (why) for (int i = 0; i < 64; i++) { if (!why[i].n) why[i].code = c, why[i].at = at, why[i].pc = pc; if (why[i].code == c && why[i].pc == pc) { why[i].n++; return; } }
}
// The original gets random inputs, so it may do anything, also write a long text over the addresses it would go back to. Windows cannot find its way back over
// such a stack and would end the program. So there is spare room behind the original's part of the stack, and after any error the engine jumps back itself.
#define KEEP_ROOM(p) __asm__ volatile("" : : "r"(p) : "memory")  // otherwise the compiler leaves out what nobody reads
static __declspec(thread) CONTEXT way_back; static __declspec(thread) volatile DWORD guarding, left;  // away from the variables of the game, which the original can write past
extern u64 __security_cookie;
void __security_check_cookie(u64 found) {  // the compiler puts this at the end of every function with an array
    if (found == __security_cookie) return;
    if (guarding != GetCurrentThreadId()) TerminateProcess(GetCurrentProcess(), 3);
    RaiseException(SMASHED, EXCEPTION_NONCONTINUABLE, 0, 0);
}
static LONG WINAPI leave(EXCEPTION_POINTERS *e) {
    DWORD code = e->ExceptionRecord->ExceptionCode;
    if (guarding != GetCurrentThreadId() || code < 0x80000000u) return EXCEPTION_CONTINUE_SEARCH;
    note(e); left = code; guarding = 0; *e->ContextRecord = way_back;
    return EXCEPTION_CONTINUE_EXECUTION;
}
static __declspec(thread) int leftover;
static __declspec(noinline) void with_room(void (*f)(void *, void *), void *a, void *b) { char *room = _alloca(256 * 1024); memset(room, leftover, 4096); KEEP_ROOM(room); f(a, b); KEEP_ROOM(room); }  // also what stands behind its own variables is something else in every run
static __declspec(noinline) int guard(void (*f)(void *, void *), void *a, void *b) {
    static LONG once; if (!InterlockedExchange(&once, 1)) AddVectoredExceptionHandler(0, leave);
    volatile CONTEXT outer; volatile DWORD was = guarding; memcpy((void *)&outer, &way_back, sizeof outer);
    left = 0; RtlCaptureContext(&way_back);  // after an error the engine is back here, with `left`
    if (!left) { guarding = GetCurrentThreadId(); with_room(f, a, b); }
    int code = (int)left; left = 0;
    if (code == (int)EXCEPTION_STACK_OVERFLOW) _resetstkoflw();
    guarding = was; memcpy(&way_back, (void *)&outer, sizeof outer);
    return code;
}
// What earlier calls left on the stack must not look like a result: every run finds something else there.
static __declspec(noinline) void smear(int with) { leftover = with; u8 *old = _alloca(300 * 1024); memset(old, with, 44 * 1024); KEEP_ROOM(old); }
// The same call with everything on the stack in another place: what depends on that is not a result.
static __declspec(noinline) int deeper(void (*f)(void *, void *), void *a, void *b) { char *room = _alloca(5008); KEEP_ROOM(room); int code = guard(f, a, b); KEEP_ROOM(room); return code; }
// A port that never comes back would hang the test: say which input did it, then end the program.
// Time is what this program itself has used: on a busy PC the clock runs on while it waits for its turn.
static ULONGLONG spent(void) {
    FILETIME a, b, k, u;
    if (!GetProcessTimes(GetCurrentProcess(), &a, &b, &k, &u)) return GetTickCount64();
    return ((((ULONGLONG)k.dwHighDateTime + u.dwHighDateTime) << 32) + k.dwLowDateTime + u.dwLowDateTime) / 10000;
}
static Run *volatile watched; static volatile ULONGLONG since;
static DWORD WINAPI watch(void *_) {
    for (;;) {
        Sleep(250);
        Run *r = watched;
        if (r && spent() - since > 8000) {
            fprintf(stderr, "%s differs from the original.\nInputs: %s\nThe port never finishes. The original does.\n", r->fn->name, r->text); fflush(stderr);
            ExitProcess(101);
        }
    }
}
static void shaping(void *shape, void *args) { ((void (*)(void *))shape)(args); }
// Where the port touched memory it must not: the address, and the line in the port that did it.
static struct { DWORD code; u64 at; int writes, n; u64 frames[40]; } crash;
static void remember(EXCEPTION_POINTERS *e) {
    CONTEXT c = *e->ContextRecord; EXCEPTION_RECORD *x = e->ExceptionRecord;
    crash.code = x->ExceptionCode; crash.at = crash.writes = crash.n = 0;
    if (x->ExceptionCode == EXCEPTION_ACCESS_VIOLATION) crash.writes = x->ExceptionInformation[0] == 1, crash.at = x->ExceptionInformation[1];
    if (x->ExceptionCode == EXCEPTION_STACK_OVERFLOW) return;
    for (int i = 0; i < 40 && c.Rip; i++) {
        crash.frames[crash.n++] = c.Rip + (i == 0);
        DWORD64 base, frame; void *data; RUNTIME_FUNCTION *f = RtlLookupFunctionEntry(c.Rip, &base, 0);
        if (f) RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, c.Rip, f, &c, &data, &frame, 0);
        else { MEMORY_BASIC_INFORMATION m; if (i || !VirtualQuery((void *)c.Rsp, &m, sizeof m) || m.State != MEM_COMMIT) break; c.Rip = *(u64 *)c.Rsp; c.Rsp += 8; }
    }
}
typedef struct { DWORD size; void *key; DWORD line; char *file; DWORD64 at; } Line;  // IMAGEHLP_LINE64
static int crash_line(char *out, int n) {
    HMODULE d = LoadLibraryA("dbghelp.dll"); *out = 0; if (!d) return 0;
    BOOL (WINAPI *init)(HANDLE, const char *, BOOL) = (void *)GetProcAddress(d, "SymInitialize"); DWORD (WINAPI *options)(DWORD) = (void *)GetProcAddress(d, "SymSetOptions");
    BOOL (WINAPI *line)(HANDLE, DWORD64, DWORD *, Line *) = (void *)GetProcAddress(d, "SymGetLineFromAddr64");
    DWORD (WINAPI *count)(HANDLE, DWORD64) = (void *)GetProcAddress(d, "SymAddrIncludeInlineTrace");
    BOOL (WINAPI *query)(HANDLE, DWORD64, DWORD, DWORD64, DWORD64, DWORD *, DWORD *) = (void *)GetProcAddress(d, "SymQueryInlineTrace");
    BOOL (WINAPI *inlined)(HANDLE, DWORD64, ULONG, DWORD64, DWORD *, Line *) = (void *)GetProcAddress(d, "SymGetLineFromInlineContext");
    DWORD64 (WINAPI *load)(HANDLE, HANDLE, const char *, const char *, DWORD64, DWORD, void *, DWORD) = (void *)GetProcAddress(d, "SymLoadModuleEx");
    if (!init || !line || !options || !inlined || !load) return 0;
    char exe[600]; HANDLE me = (HANDLE)&crash;  // a name of its own: Rust may be using the library for this process already
    if (!GetModuleFileNameA(0, exe, sizeof exe)) return 0;
    options(0x12); init(me, ".", FALSE); load(me, 0, exe, 0, (DWORD64)GetModuleHandleA(0), 0, 0, 0);  // lines, and only from files on this PC
    for (int i = 0; i < crash.n; i++) {
        DWORD64 at = crash.frames[i] - 1; DWORD first = 0, which = 0, more = count && query ? count(me, at) : 0;
        if (more && !query(me, at, 0, at, at, &first, &which)) more = 0;
        for (DWORD k = 0; k <= more; k++) {  // small functions that the compiler put inside others come first
            Line l = {sizeof l}; DWORD off;
            if (!(k < more ? inlined(me, at, first + k, 0, &off, &l) : line(me, at, &off, &l)) || !l.file) continue;
            char *name = strrchr(l.file, '\\'); name = name ? name + 1 : l.file; char *slash = strrchr(name, '/'); if (slash) name = slash + 1;
            if (!strncmp(name, "port_", 5)) { snprintf(out, n, "src/%s:%lu", name, l.line); return 1; }
        }
    }
    return 0;
}
static void crash_text(const Run *r, char *out, int n) {
    char where[200]; int k = 0; u64 v = crash.at;
    if (crash.code != EXCEPTION_ACCESS_VIOLATION) k = snprintf(out, n, crash.code == EXCEPTION_STACK_OVERFLOW ? "The port calls itself without end." : "The port stopped with error 0x%lx.", crash.code);
    else {
        k = snprintf(out, n, "The port %s memory it must not, at address 0x%llx", crash.writes ? "writes to" : "reads", v);
        if (v < 65536) k += snprintf(out + k, n - k, ": a null pointer%s", v ? " plus the position of a field or item" : "");
        else if (v == ~0ull) k += snprintf(out + k, n - k, ": an address that cannot exist, probably made from random bytes read at a wrong position");
        else {
            const char *name = 0; u64 best = 1 << 20; int after = 0;
            for (const Ref *g = rom2rust_globals; g->at; g++) { u64 a = (u64)g->at, b = a + g->t->size * g->count, away = v < a ? a - v : v - b; if ((v < a || v >= b) && away < best) best = away, name = g->name, after = v >= b; }
            if (name) k += snprintf(out + k, n - k, ": %llu bytes %s %s", best, after ? "after the end of" : "before", name);
            else if (v >= (u64)r->mem - around / 2 && v < (u64)r->mem + around / 2) k += snprintf(out + k, n - k, ": outside every buffer, so an index or a step is too large, or negative");
            else k += snprintf(out + k, n - k, ": no variable is there. Often a pointer read from the wrong position (on this PC and on Android a pointer has 8 bytes, not 4), or a pointer cut to 32 bits");
        }
        if (k < n) k += snprintf(out + k, n - k, ".");
    }
    if (k < n - 1 && crash_line(where, sizeof where)) k += snprintf(out + k, n - k, "\nIt happens at %s", where);
    if (k < n) snprintf(out + k, n - k, "\nThe original did not do this.\n");
}
static __declspec(noinline) int guard_port(int (*f)(void *, void *), void *a, void *b) {
    DWORD code = 0;
    __try { return f(a, b) ? 2 : 0; } __except (code = GetExceptionCode(), remember(GetExceptionInformation()), 1) { if (code == STOPS) return 3; if (code == EXCEPTION_STACK_OVERFLOW) _resetstkoflw(); return 1; }
}

__declspec(dllexport) int rom2rust_size(int i) { return i < rom2rust_ntypes ? rom2rust_types[i]->size : -1; }
__declspec(dllexport) int rom2rust_offset(int i, int f) { return rom2rust_types[i]->f[f].off; }
__declspec(dllexport) int rom2rust_align(int i) { return rom2rust_aligns[i]; }
__declspec(dllexport) void *rom2rust_global(int i) { return rom2rust_globals[i].at; }
__declspec(dllexport) void *rom2rust_fake(int i) { return rom2rust_fakes[i].at; }
__declspec(dllexport) void *rom2rust_named_at(int i) { return rom2rust_named[i].at; }
__declspec(dllexport) int rom2rust_place(int i) { return (int)((char *)rom2rust_fns[i].call - &__ImageBase); }
__declspec(dllexport) int rom2rust_edges(u8 *out, int n) { if (hits) memcpy(out, hits, n < EDGES ? n : EDGES); return 0; }
// The first bit of a bit field, found by setting it.
__declspec(dllexport) int rom2rust_bit(int i, int f) {
    const Ty *t = rom2rust_types[i]; if (t->kind != K_REC || f >= t->n || !t->f[f].bits) return -1;
    u8 *p = calloc(1, t->size + 8); int at = 0; t->f[f].set(p, ~0ull);
    while (at < t->size * 8 && !(p[at / 8] >> at % 8 & 1)) at++;
    free(p); return at;
}
// `list[i] = item` in C also copies the gaps between the fields. Rust need not.
static void gaps(Run *r, const Buf *b, const Ty *t, const u8 *want) {
    static u8 m[4096]; const u8 *w = want + (b->at - r->mem);
    if (!t || t->kind != K_REC || t->size > (int)sizeof m || t->size <= 0) return;
    memset(m, 0, t->size); meaning(t, m);
    if (memchr(m, 0, t->size)) for (int i = 0; i + t->size <= b->size; i += t->size) for (int k = 0; k < t->size; k++) if (!m[k]) b->at[i + k] = w[i + k];
}
// Memory that was reserved during the call comes without a type. The pointer that keeps it tells what it holds, and so which bytes of it are unused.
static void told(const Run *r, const Ty *t, const u8 *p, const Ty **kinds) {
    if (t->kind == K_REC) { for (int i = 0; i < t->n; i++) { const Fld *f = &t->f[i]; if (!f->bits) for (int k = 0; k < f->count; k++) told(r, f->t, p + f->off + k * f->t->size, kinds); } return; }
    if (t->kind != K_PTR || !t->to || t->to->kind != K_REC) return;
    u64 v; memcpy(&v, p, 8);
    if (v) for (int i = 0; i < r->nbufs; i++) if ((u64)r->bufs[i].at == v && (!kinds[i] || kinds[i]->kind != K_REC)) kinds[i] = t->to;
}
static unsigned half(unsigned v) {  // the same for a function's address that is kept in 32 bits
    if (!in_pairs(v)) return v;
    for (int i = 0; i < npairs; i++) if ((unsigned)pairs[i].port == v || (unsigned)pairs[i].original == v) return (unsigned)paired((unsigned)pairs[i].port == v ? pairs[i].port : pairs[i].original);
    return v;
}
// The next place where the two can differ: all before it is the same.
static int apart(const u8 *got, const u8 *want, int k, int n) { while (k + 72 <= n && !memcmp(got + k, want + k, 72)) k += 64; return k; }
// Function addresses differ between C and Rust. Where the port left its own version of the address that the original left, that is the same.
static void settle(u8 *got, const u8 *want, int n) {
    ULONG_PTR low, high; GetCurrentThreadStackLimits(&low, &high);
    if (memcmp(got, want, n)) for (int k = 0; (k = apart(got, want, k, n)) + 8 <= n; k += 2) { u64 a, b; memcpy(&a, got + k, 8); memcpy(&b, want + k, 8); if (a != b && (b == CODE || a - low < high - low && b - low < high - low || paired(a) == paired(b))) memcpy(got + k, &b, 8); }
    if (memcmp(got, want, n)) for (int k = 0; (k = apart(got, want, k, n)) + 4 <= n; k += 2) {  // a function given to the hardware or a script in 32 bits
        unsigned a, b; memcpy(&a, got + k, 4); memcpy(&b, want + k, 4);
        if (a != b && (half(a) == half(b) || half(a << 16 | a >> 16) == half(b << 16 | b >> 16))) memcpy(got + k, &b, 4);  // also with its upper half first
    }
}
// The same for a variable of the function itself whose address is kept in 32 bits. Any number can look like one, so OTHER decides: there the original ran with its
// stack in another place, and only such an address is another one then.
static void spots(u8 *got, const u8 *want, const u8 *other, int n) {
    ULONG_PTR low, high; GetCurrentThreadStackLimits(&low, &high); unsigned size = (unsigned)(high - low);
    if (memcmp(got, want, n)) for (int k = 0; (k = apart(got, want, k, n)) + 4 <= n; k += 2) {
        unsigned a, b, c; memcpy(&a, got + k, 4); memcpy(&b, want + k, 4); memcpy(&c, other + k, 4);
        if (a != b && b != c && a - (unsigned)low < size && b - (unsigned)low < size && c - (unsigned)low < size) memcpy(got + k, &b, 4);
    }
}
// An input from the folder inputs can hold the address of a real function: `task->func = Task_Fade`. The port gets the address of its own.
static int own_functions(u8 *p, int n) {
    int found = 0;
    for (int k = 0; k + 8 <= n; k += 8) {
        u64 v; memcpy(&v, p + k, 8);
        if (v >> 28 && in_pairs(v)) for (int i = 0; i < npairs; i++) if (pairs[i].original == v) { memcpy(p + k, &pairs[i].port, 8); found = 1; break; }
    }
    return found;
}
// A chip on a port, such as a clock. The page is closed during a call, so every access stops here: a read gets the next bit of a stream that both sides share,
// and the order and values of all accesses count as a result.
static int device_at, device_on; static u64 device_what; static DWORD device_old;
static void device_shut(int shut) { VirtualProtect((void *)((u64)rom2rust_device & ~4095ull), 4096, shut ? PAGE_NOACCESS : PAGE_READWRITE, &device_old); }
static void device_note(u64 v) { u64 *seen = (u64 *)(now->mem + SEEN); seen[0]++; seen[1] = (seen[1] ^ v) * 0x9E3779B97F4A7C15ull; seen[1] ^= seen[1] >> 29; }
static LONG WINAPI device(EXCEPTION_POINTERS *e) {
    const EXCEPTION_RECORD *x = e->ExceptionRecord; u64 page = (u64)rom2rust_device & ~4095ull;
    if (!device_on || !now) return EXCEPTION_CONTINUE_SEARCH;
    if (x->ExceptionCode == EXCEPTION_SINGLE_STEP && device_what) {
        if (device_what & 1) device_note(*(unsigned short *)(page + (device_what >> 16)) + 1);
        device_what = 0; device_shut(1); return EXCEPTION_CONTINUE_EXECUTION;
    }
    if (x->ExceptionCode != EXCEPTION_ACCESS_VIOLATION || (x->ExceptionInformation[1] & ~4095ull) != page) return EXCEPTION_CONTINUE_SEARCH;
    u64 at = x->ExceptionInformation[1] & 4094; int writes = x->ExceptionInformation[0] == 1;
    device_shut(0); device_what = at << 16 | 2 | writes; device_note(at << 1 | writes);
    if (!writes) { u64 g = now->rng + 0x9E3779B97F4A7C15ull * ++device_at | 1; roll(&g); roll(&g); *(unsigned short *)(page + at) = (unsigned short)(g >> 20); }
    e->ContextRecord->EFlags |= 0x100; return EXCEPTION_CONTINUE_EXECUTION;
}
static void device_begin(void) { if (rom2rust_device) { device_at = 0; device_what = 0; device_on = 1; device_shut(1); } }
static void device_end(void) { if (rom2rust_device) { device_on = 0; device_shut(0); memset(rom2rust_device, 0, 16); } }

// Everything this library can write to. An input that makes the original run off the end of a buffer spoils more than the original's own data.
typedef struct { u8 *at, *copy; int size; } Part;
static int parts(Part *out, int max) {
    const IMAGE_NT_HEADERS *h = (const IMAGE_NT_HEADERS *)(&__ImageBase + ((const IMAGE_DOS_HEADER *)&__ImageBase)->e_lfanew);
    const IMAGE_SECTION_HEADER *s = IMAGE_FIRST_SECTION(h); int n = 0;
    for (int i = 0; i < h->FileHeader.NumberOfSections && n < max; i++) if (s[i].Characteristics & IMAGE_SCN_MEM_WRITE) {
        Part p = {(u8 *)&__ImageBase + s[i].VirtualAddress, 0, (int)s[i].Misc.VirtualSize};
        if ((p.copy = VirtualAlloc(0, p.size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE))) out[n++] = p;
    }
    return n;
}

static __declspec(thread) const Fn *mirror;
static int as_port(void *a, void *b) { char *room = _alloca(5008); KEEP_ROOM(room); int code = guard(mirror->call, a, b); KEEP_ROOM(room); if (code == (int)STOPS) RaiseException(STOPS, 0, 0, 0); return code != 0; }  // the original in the place of the port
// Returns the number of inputs compared, or -1 with the first difference in `report`. Without a port it only tries the inputs;
// `moved` then counts how many made the original return something or change memory.
__declspec(dllexport) int rom2rust_run(int which, int cases, int (*port)(void *, void *), char *report, int nreport, int *moved) {
    const Fn *fn = &rom2rust_fns[which]; int good = 0, bad = 0, stopped = 0;
    static const char *no = "The PC would not give memory for the test.";
    // Below 4 GB when there is room: a program from an old console keeps addresses in 32 bits, and here they fit.
    u8 *space = 0; around = LOW_SPACE;
    for (u64 at = 0x20000000; !space && at + LOW_SPACE <= 0x78000000; at += 0x4000000) space = VirtualAlloc((void *)at, LOW_SPACE, MEM_RESERVE, PAGE_NOACCESS);
    if (!space) space = VirtualAlloc(0, around = SPACE, MEM_RESERVE, PAGE_NOACCESS);
    u8 *mem = space ? VirtualAlloc(space + around / 2, ARENA, MEM_COMMIT, PAGE_READWRITE) : 0;
    u8 *before = VirtualAlloc(0, ARENA, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE), *want = VirtualAlloc(0, ARENA, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    u8 *noise = VirtualAlloc(0, 2 * ARENA, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);  // made once, used from a different place each time
    Run *r = VirtualAlloc(0, sizeof(Run), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!mem || !before || !want || !noise || !r) { snprintf(report, nreport, "%s", no); return -1; }
    r->rng = 0x2545F4914F6CDD1Dull; for (int k = 0; k < ARENA / 4; k++) ((u64 *)noise)[k] = next(r);
    if (!hits && !(hits = VirtualAlloc(0, EDGES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE))) { snprintf(report, nreport, "%s", no); return -1; }
    if (!learned && !(learned = VirtualAlloc(0, sizeof(Learned), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE))) { snprintf(report, nreport, "%s", no); return -1; }
    learned->n = 0; memset(learned->seen, 0, EDGES);
    *report = 0; if (moved) *moved = 0;
    if (!why) why = VirtualAlloc(0, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    static LONG once; if (port && !InterlockedExchange(&once, 1)) CloseHandle(CreateThread(0, 0, watch, 0, 0, 0));
    for (const Ref *g = rom2rust_globals; g->at; g++) if ((u64)g->at < 1ull << 28) {  // the console's own memory: put it where the program expects it
        MEMORY_BASIC_INFORMATION m; VirtualQuery(g->at, &m, sizeof m);
        if (m.State == MEM_FREE && !VirtualAlloc(g->at, ref_size(g), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)) { snprintf(report, nreport, "The PC would not give the memory at %p for %s.", g->at, g->name); return -1; }
    }
    static LONG chip; if (rom2rust_device && !InterlockedExchange(&chip, 1)) AddVectoredExceptionHandler(1, device);
    int gsize = 16;
    for (int k = 0; k < fn->nuses; k++) { const Ref *g = &rom2rust_globals[fn->uses[k]]; gsize += (ref_size(g) + 15) & ~15; open_up(g->at, ref_size(g)); }
    u8 *gkeep = malloc(gsize), *gbefore = malloc(gsize), *gwant = malloc(gsize);
    if (!gkeep || !gbefore || !gwant) { snprintf(report, nreport, "%s", no); return -1; }
#define EACH(...) { int o = 0; for (int k = 0; k < fn->nuses; k++) { const Ref *g = &rom2rust_globals[fn->uses[k]]; int z = ref_size(g); __VA_ARGS__; o += (z + 15) & ~15; } }
    EACH(memcpy(gkeep + o, g->at, z))
    Part part[8]; int nparts = parts(part, 8);
    // Every other global: the original never touches these, so a port that does is wrong.
    int ng = 0; while (rom2rust_globals[ng].at) ng++;
    Part *rest = calloc(ng + 1, sizeof(Part)); u8 *rest_keep = 0; int nrest = 0, rsize = 0, rbad = -1;
    if (!rest) { snprintf(report, nreport, "%s", no); return -1; }
    for (int k = 0; k < ng; k++) {
        int used = 0; for (int j = 0; j < fn->nuses; j++) used |= fn->uses[j] == k;
        const u8 *at = rom2rust_globals[k].at; int open = (u64)at < 1ull << 28;
        for (int j = 0; j < nparts; j++) open |= at >= part[j].at && at + ref_size(&rom2rust_globals[k]) <= part[j].at + part[j].size;
        if (used || !open) continue;
        rest[nrest++] = (Part){rom2rust_globals[k].at, 0, ref_size(&rom2rust_globals[k])}; rsize += rest[nrest - 1].size;
    }
    u8 *rnow = malloc(rsize + 1); rest_keep = malloc(rsize + 1);
    if (!rnow || !rest_keep) { snprintf(report, nreport, "%s", no); return -1; }
#define REST(...) { int o = 0; for (int k = 0; k < nrest; k++) { Part *g = &rest[k]; __VA_ARGS__; o += g->size; } }
    REST((memcpy(rest_keep + o, g->at, g->size), memcpy(rnow + o, g->at, g->size)))
    long long walked = 0;  // a fixed amount of work, not of time: the same inputs every time
#define REPAIR_WORK 250000000ll
    Learned *const my_learned = learned; __typeof__(hits) const my_hits = hits; __typeof__(why) const my_why = why;  // the original can write over these
    for (int i = 0; i < cases && !bad; i++) {
        learned = my_learned; hits = my_hits; why = my_why;
        r->rng = 0x9E3779B97F4A7C15ull * (u64)(i + 1) ^ 0xD1B54A32D192ED03ull; next(r); next(r);
        r->mem = mem; r->fn = fn; r->scale = i >= cases / 10; r->keen = r->scale && i % 4 == 3; r->nbufs = r->len = 0; r->top = 65536; *r->text = 0;
        r->alias = i % 8 == 5; r->pos = r->ntape = 0; r->loose = 0; r->cap = r->scale && !any(r, 3) ? 2 + (int)any(r, 7) : 0;
        Learned *l = learned; l->fresh = l->npairs = l->seen_pairs = l->ntrail = 0;
        if (l->n && any(r, 2)) vary(r);
        memcpy(mem, noise + below(r, ARENA), ARENA); real_ones = 0;
        u8 *args = mem + 4096, *ret = mem + 1024;
        memset(ret, 0, 1024);
        // Every variable gets a fair share of the buffers. Otherwise one big table takes them all, and the rest gets null pointers.
#define SHARE(left) (r->most_bufs = r->nbufs + (224 - r->nbufs) / (left), r->most_top = r->top + (ARENA - 65536 - ARENA / 6 - r->top) / (left))
        SHARE(fn->nuses ? 2 : 1);
        Path root = {"", 0};
        // The same for the arguments: a first one full of pointers would leave only null pointers for the others.
        int points = 0, bufs = r->most_bufs, room = r->most_top; for (int k = 0; k < fn->args->n; k++) points += fn->args->f[k].t->kind == K_PTR;
        for (int k = 0; k < fn->args->n; k++) {
            Ty one = *fn->args; one.f = &fn->args->f[k]; one.n = 1;
            if (one.f->t->kind == K_PTR) { r->most_bufs = r->nbufs + (bufs - r->nbufs) / points; r->most_top = r->top + (room - r->top) / points; points--; }
            fill(r, args, &one, &root, 0, 0);
        }
        EACH(SHARE(fn->nuses - k); u64 was = 0; steps_only = g->steps; for (int e = 0; e < g->count; e++) { if (e == 4) was = loosen(r); fill(r, (u8 *)g->at + e * g->t->size, g->t, &(Path){g->name, 0}, 0, e > 0 || g->t->size > 200); } if (g->count > 4) tight(r, was); steps_only = 0;)
        memset(mem + TRACE, 0, 16); memset(mem + SEEN, 0, 32);
        shaped = r; if (fn->shape && guard(shaping, (void *)fn->shape, args)) { for (int k = 0; i && k < nparts; k++) memcpy(part[k].at, part[k].copy, part[k].size); continue; }
        r->loose = 0; memcpy(before, mem, ARENA); EACH(memcpy(gbefore + o, g->at, z))
        u64 rng = r->rng; int top = r->top, nbufs = r->nbufs, len = r->len, pos = r->pos;
#define START() (r->rng = rng, r->pos = pos, r->loose = 0, r->top = top, r->nbufs = nbufs, r->trace = TRACE, r->calls = 0, now = r)
        for (int k = 0; !i && k < nparts; k++) memcpy(part[k].copy, part[k].at, part[k].size);
        if (i == cases / 2) {  // other values than zero, so that writing a zero shows too
            u64 keep = r->rng; REST(for (int j = 0; j < g->size; j++) g->at[j] = (u8)next(r)) r->rng = keep;
            REST(memcpy(rnow + o, g->at, g->size))
        }
        nrepairs = wishing = 0; START(); steps = 0; counting = 1; smear(0x11); device_begin(); int fault = guard(fn->call, args, ret); device_end(); counting = 0; now = 0;
        // An input that went through is also tried with a wish granted: what the original compared, `save->mapNum == save->eventMap`, becomes the same.
        int wishes = i % 8 == 7 ? 1 + i / 8 % 4 : 0;
        for (;;) {
            int wished = 0;
            u64 wide = 0x9E3779B97F4A7C15ull * (u64)(i + 1) + (u64)wishes * 0xD1B54A32D192ED03ull; wide ^= wide >> 31;
            if (!fault && wishes > 0 && l->npairs && nrepairs < 12 && walked < REPAIR_WORK / cases * (i + 1)) {
                Pair q = l->pairs[wide % (u64)l->npairs]; wishes--;
                if (!q.a && i / 8 % 3) continue;  // nothing is as common as a zero
                walked += ARENA / 4 + gsize; wishing = wished = 1;
                repairs[nrepairs].a = q.a; repairs[nrepairs].b = q.b; repairs[nrepairs].to = q.b; repairs[nrepairs].sum = 0; repairs[nrepairs++].bits = q.a >> 32 ? 64 : 32;
            } else if (fault == (int)EXCEPTION_ILLEGAL_INSTRUCTION && nrepairs < 12 && last.b && last.b <= 65536 && last.a >= last.b
               && walked < REPAIR_WORK / cases * (i + 1) && !(nrepairs > 1 && repairs[nrepairs - 2].a == last.a && repairs[nrepairs - 2].b == last.b && repairs[nrepairs - 1].a == last.a)) {
            walked += ARENA / 4 + gsize;
                repairs[nrepairs].a = last.a; repairs[nrepairs].b = last.b; repairs[nrepairs].to = last.a % last.b; repairs[nrepairs++].bits = last.bits;
                repairs[nrepairs - 1].sum = nrepairs > 1 && repairs[nrepairs - 2].a == last.a && repairs[nrepairs - 2].b == last.b;
            } else break;
            int k_ = nrepairs - 1, done = 0; l->npairs = l->seen_pairs = 0;
            memcpy(mem, before, ARENA); EACH(memcpy(g->at, gbefore + o, z)) REST(memcpy(g->at, rnow + o, g->size))
            done += repair(args, before + 4096, fn->args, k_);
            for (int b = 0; b < nbufs; b++) { const Ty *t = r->bufs[b].t; if (t && t->size) for (int j = 0; j + t->size <= r->bufs[b].size; j += t->size) done += repair(r->bufs[b].at + j, before + (r->bufs[b].at - mem) + j, t, k_); }
            EACH(for (int j = 0; j + g->t->size <= z; j += g->t->size) done += repair((u8 *)g->at + j, gbefore + o + j, g->t, k_);)
            if (!done && !repairs[k_].sum) repair_raw(r, nbufs, k_);
            if (wished && fn->shape) {  // the wish may have made it an input that the folder `inputs` rules out
                r->rng = rng; r->top = top; r->nbufs = nbufs; r->pos = pos; r->len = len; shaped = r;
                if (guard(shaping, (void *)fn->shape, args)) { fault = -1; break; }
                r->loose = 0; rng = r->rng; top = r->top; nbufs = r->nbufs; pos = r->pos; len = r->len;
            }
            memcpy(before, mem, ARENA); EACH(memcpy(gbefore + o, g->at, z))
            r->text[r->len = len] = 0; say(r, "(every %llu became %llu) ", repairs[k_].a, repairs[k_].to); len = r->len;
            START(); steps = 0; counting = 1; device_begin(); fault = guard(fn->call, args, ret); device_end(); counting = 0; now = 0;
        }
        int stops = fault == (int)STOPS; if (stops) fault = 0;
        r->text[r->len = len] = 0; r->loose = 0; wishing = 0; learn(r, !fault);
        if (fault) { for (int k = 0; k < nparts; k++) memcpy(part[k].at, part[k].copy, part[k].size); REST(memcpy(g->at, rnow + o, g->size)) continue; }
        REST(if (memcmp(rnow + o, g->at, g->size)) { nrest = 0; break; })  // reached through a pointer in a table after all
        good++; stopped += stops;
        int same = 1, gbad = -1; EACH(if (memcmp(gbefore + o, g->at, z)) same = 0)
        if (moved && (!same || memcmp(before, mem, ARENA))) ++*moved;
        if (!port) continue;
        memcpy(want, mem, ARENA); memcpy(mem, before, ARENA);
        EACH((memcpy(gwant + o, g->at, z), memcpy(g->at, gbefore + o, z)))
        int swapped = 0; if (fn->shape || real_ones || nrepairs) { swapped = own_functions(mem + 4096, r->top - 4096); EACH(swapped |= own_functions(g->at, z)) }
    once_more:
        START(); since = spent(); watched = r; smear(0x77); device_begin(); int p = guard_port(port, args, ret); device_end(); watched = 0; now = 0;
        if (stops && p == 3) p = 0; else if (stops || p == 3) p = p == 3 ? 3 : 4;
        r->text[r->len = len] = 0;
        settle(mem, want, ARENA); EACH(settle(g->at, gwant + o, z))
        for (int k = 0; k < r->nbufs && memcmp(want + 65536, mem + 65536, ARENA - 65536); k++) gaps(r, &r->bufs[k], r->kinds[k], want);
        if (memcmp(want + 65536, mem + 65536, ARENA - 65536)) {
            const Ty *known[384]; memcpy(known, r->kinds, sizeof known);
            EACH(for (int i = 0; i < g->count; i++) told(r, g->t, gwant + o + i * g->t->size, known))
            for (int k = 0; k < r->nbufs; k++) if (known[k] && known[k]->kind == K_REC) for (int i = 0; i + known[k]->size <= r->bufs[k].size; i += known[k]->size) told(r, known[k], want + (r->bufs[k].at - r->mem) + i, known);
            for (int k = 0; k < r->nbufs; k++) if (known[k] != r->kinds[k]) gaps(r, &r->bufs[k], known[k], want);
        }
        EACH(if (gbad < 0 && memcmp(gwant + o, g->at, z)) gbad = k)
        REST(if (memcmp(rnow + o, g->at, g->size)) { rbad = k; break; })
        if (!p && gbad < 0 && rbad < 0 && !memcmp(want, mem, ARENA)) continue;
        if (swapped) {  // `task->func == Task_Fade` can also be asked by a helper that is still the C one: it knows the original's address only
            swapped = 0; gbad = rbad = -1; memcpy(mem, before, ARENA); EACH(memcpy(g->at, gbefore + o, z)) REST(memcpy(g->at, rnow + o, g->size))
            goto once_more;
        }
        // Does the original agree with itself? If not, it read memory outside its own data, and this input proves nothing.
        u8 *got = malloc(ARENA), *ggot = malloc(gsize), *other = malloc(ARENA), *gother = malloc(gsize);
        if (!got || !ggot || !other || !gother) { snprintf(report, nreport, "%s", no); return -1; }
        memcpy(got, mem, ARENA); EACH((memcpy(ggot + o, g->at, z), memcpy(g->at, gbefore + o, z)))
        memcpy(mem, before, ARENA);
        START(); steps = 0; counting = 2; smear(0xEE); device_begin(); int again = deeper(fn->call, args, ret); device_end(); counting = 0; now = 0; if (stops && again == (int)STOPS) again = 0; r->text[r->len = len] = 0;
        memcpy(other, mem, ARENA); EACH(memcpy(gother + o, g->at, z))
#define SPOTS() { spots(mem, want, other, ARENA); EACH(spots(g->at, gwant + o, gother + o, z)) }
        SPOTS()
        int agrees = !again && !memcmp(want, mem, ARENA); EACH(if (memcmp(gwant + o, g->at, z)) agrees = 0)
        if (agrees) {  // and in the port's place? A wild index can also lead into the memory of this engine, which is not the same there
            const Fn *was = mirror; mirror = fn; memcpy(mem, before, ARENA); EACH(memcpy(g->at, gbefore + o, z))
            START(); since = spent(); watched = r; smear(0x77); device_begin(); int third = guard_port(as_port, args, ret); device_end(); watched = 0; now = 0; mirror = was;
            if (stops && third == 3) third = 0; r->text[r->len = len] = 0;
            SPOTS()
            agrees = !third && !memcmp(want, mem, ARENA); EACH(if (memcmp(gwant + o, g->at, z)) agrees = 0)
        }
        memcpy(mem, got, ARENA); EACH(memcpy(g->at, ggot + o, z))
        SPOTS()
        free(got); free(ggot); free(other); free(gother);
        if (!agrees) { good--; continue; }
        gbad = -1; EACH(if (gbad < 0 && memcmp(gwant + o, g->at, z)) gbad = k)
        if (!p && gbad < 0 && rbad < 0 && !memcmp(want, mem, ARENA)) continue;
        bad = 1;
        int n = snprintf(report, nreport, "%s differs from the original on test input %d.\nInputs: %s\n", fn->name, i, r->text);
        if (n > nreport - 700) n = nreport - 700;
        if (p == 2) snprintf(report + n, nreport - n, "The port panicked (message above). The original did not fail here.\n");
        else if (p > 2) n += snprintf(report + n, nreport - n, p == 3 ? "The port stops the program here, with the function that shows an error. The original goes on.\n" : "The original stops the program here, with the function that shows an error. The port goes on.\n");
        else if (p) crash_text(r, report + n, nreport - n);
        if (p && p < 3) break;
        if (memcmp(want + 1024, mem + 1024, 1024)) {
            u64 a = 0, b = 0; int s = fn->ret > 8 ? 8 : fn->ret; memcpy(&a, want + 1024, s); memcpy(&b, mem + 1024, s);
            n += snprintf(report + n, nreport - n, "Return value: original %llu (0x%llx), port %llu (0x%llx)\n", a, a, b, b); if (n > nreport - 200) n = nreport - 200;
        }
        if (memcmp(want + TRACE, mem + TRACE, 65536 - TRACE)) {
            int at = TRACE, nth = 1; char a[200], b[200];
            while (at < 65000 && ((int *)(want + at))[0] && !memcmp(want + at, mem + at, ((int *)(want + at))[1]) && ((int *)(mem + at))[1] == ((int *)(want + at))[1]) at += ((int *)(want + at))[1], nth++;
            call_text(r, want, at, a, 200); call_text(r, mem, at, b, 200);
            n += snprintf(report + n, nreport - n, "Calls to other functions differ at call %d: original %s, port %s\n", nth, a, b); if (n > nreport - 200) n = nreport - 200;
            contents_text(want, mem, at, report + n, nreport - n); n += (int)strlen(report + n); if (n > nreport - 200) n = nreport - 200;
        }
        if (memcmp(want + SEEN + 16, mem + SEEN + 16, 16)) {
            u64 a, b; memcpy(&a, want + SEEN + 16, 8); memcpy(&b, mem + SEEN + 16, 8);
            if (a != b) n += snprintf(report + n, nreport - n, "The original makes %lld calls to other functions more than the port, after a long list of the same calls.\n", (long long)(a - b));
            else n += snprintf(report + n, nreport - n, "Calls to other functions differ, after a long list of the same calls: one of the last %llu.\n", a);
        }
        if (memcmp(want + SEEN, mem + SEEN, 16)) {
            u64 a, b; memcpy(&a, want + SEEN, 8); memcpy(&b, mem + SEEN, 8);
            n += snprintf(report + n, nreport - n, "The chip on port %p was used in another way: original %llu reads and writes, port %llu, or other values.\n", rom2rust_device, a, b); if (n > nreport - 200) n = nreport - 200;
        }
        if (rbad >= 0) {
            const char *name = "?"; for (int k = 0; k < ng; k++) if (rom2rust_globals[k].at == (void *)rest[rbad].at) name = rom2rust_globals[k].name;
            n += snprintf(report + n, nreport - n, "Global %s: the port changed it. The original never touches it.\n", name); if (n > nreport - 200) n = nreport - 200;
        }
        if (gbad >= 0) EACH(if (k == gbad) {
            int c = 0, q = 0; const u8 *h = g->at; while (gwant[o + q] == h[q]) q++; for (int j = q; j < z; j++) c += gwant[o + j] != h[j];
            char field[120]; field_at(g->t, q % g->t->size, field, sizeof field);
            n += snprintf(report + n, nreport - n, "Global %s: %d byte(s) differ. First: item %d%s%s (byte %d in all). Before the call 0x%02x, original wrote 0x%02x, port left 0x%02x\n", g->name, c, q / g->t->size, *field ? ", field " : "", field, q, gbefore[o + q], gwant[o + q], h[q]);
            if (n > nreport - 200) n = nreport - 200; })
        int first = -1, total = 0;
        for (int k = 65536; k < ARENA; k++) if (want[k] != mem[k]) { if (first < 0) first = k; total++; }
        if (total) {
            const char *name = "unused memory"; int off = first; int was = before[first];
            for (int k = 0; k < r->nbufs; k++) if (mem + first >= r->bufs[k].at && mem + first < r->bufs[k].at + r->bufs[k].size) { name = r->bufs[k].name; off = (int)(mem + first - r->bufs[k].at); }
            snprintf(report + n, nreport - n, "Memory: %d byte(s) differ. First: byte %d of what `%s` points to. Before the call 0x%02x, original wrote 0x%02x, port left 0x%02x\n", total, off, name, was, want[first], mem[first]);
        }
    }
    EACH(memcpy(g->at, gkeep + o, z))
    for (int k = 0, o = 0; k < ng && rest[k].at; o += rest[k].size, k++) memcpy(rest[k].at, rest_keep + o, rest[k].size);
    free(rest); free(rest_keep); free(rnow);
    for (int k = 0; k < nparts; k++) VirtualFree(part[k].copy, 0, MEM_RELEASE);
    free(gkeep); free(gbefore); free(gwant);
    VirtualFree(space, 0, MEM_RELEASE); VirtualFree(before, 0, MEM_RELEASE); VirtualFree(want, 0, MEM_RELEASE); VirtualFree(noise, 0, MEM_RELEASE); VirtualFree(r, 0, MEM_RELEASE);
    learned = my_learned; hits = my_hits; why = my_why;
    if (!port || mirror) if (good < cases / 2 && !bad) {
        int k = 0; for (int i = 1; i < 64; i++) if (why[i].n > why[k].n) k = i;
        if (why[k].n && why[k].code == 0xE0000002 && why[k].at) snprintf(report, nreport, "it runs %s, which is not part of this card", (const char *)why[k].at);
        else if (why[k].n) snprintf(report, nreport, why[k].code == 0xE0000001 ? "it never ends" : why[k].code == SMASHED ? "it writes past the end of one of its own arrays" : why[k].code == 0xE0000002 ? "it makes more calls, or asks for more memory, than a test has room for"
            : why[k].code == EXCEPTION_ACCESS_VIOLATION ? "it reads or writes at 0x%llx" : why[k].code == EXCEPTION_ILLEGAL_INSTRUCTION ? "it goes past a table, divides by zero, or uses a null pointer" : "it stops with an error", why[k].at);
        if (why[k].n) { int n = (int)strlen(report); snprintf(report + n, nreport - n, "@%lld", (long long)(why[k].pc - (u64)fn->call)); }  // compare.rs says which line of the C that is
    }
    if (moved && !bad && stopped && good - stopped < 60) snprintf(report, nreport, "it stops with its own error on %d of %d inputs", stopped, good);
    return bad ? -1 : good;
}

// The original in the port's place. Anything but "all the same" means this function would give false alarms.
__declspec(dllexport) int rom2rust_self(int which, int cases, char *report, int nreport, int *moved) { mirror = &rom2rust_fns[which]; return rom2rust_run(which, cases, as_port, report, nreport, moved); }

// A helper process that tries inputs ends itself, whatever state the original left it in.
// Windows calls this instead of the C library's own start routine. When the process ends, nothing at all may run here: random inputs can
// overwrite the C library's lock, its clean-up would then wait for ever, and Windows cannot stop a process that is already ending.
BOOL WINAPI _DllMainCRTStartup(HINSTANCE self, DWORD reason, void *process);
BOOL WINAPI rom2rust_start(HINSTANCE self, DWORD reason, void *process) { return reason == DLL_PROCESS_ATTACH ? _DllMainCRTStartup(self, reason, process) : TRUE; }
static DWORD WINAPI watchdog(void *seconds) { while (spent() < (u64)seconds * 1000) Sleep(250); TerminateProcess(GetCurrentProcess(), 3); return 0; }
__declspec(dllexport) void rom2rust_end_after(int seconds) { CloseHandle(CreateThread(0, 65536, watchdog, (void *)(u64)seconds, 0, 0)); }
