/* Runs single functions of a GBA ROM with many inputs, and writes down what they do. The Rust port is compared with these records.
 *
 *   record ROM BASE FUNCTIONS OUT RUNS [SNAPSHOT [FROM,TO,BYTES ...]]
 *   SNAPSHOT is the start of the memory files of gba-headless --ram, such as run1/000600, or a minus sign. Then the code that the program copies to RAM when it starts.
 *
 * The processor is mGBA's. Memory is ours, so every access is seen. The functions that the tested one calls really run, and the record
 * keeps what they changed: the port is given the same, so a function can be tested before the ones it calls are ported.
 *
 * Some code, mostly written by hand, takes values in registers that no compiler uses for it (r4 to r11). They come after the usual arguments. In a call,
 * bits 20 to 27 of the number that says which arguments count stand for r4 to r11: those are at the end of the arguments.
 * A function that works with what was left in registers or on the stack, or reads where nothing is, gets "ROM2": the port sees the same leftovers, and 0 where nothing is.
 *
 * A record file is 32-bit numbers: "ROM1", how many cases, then for each case
 *   its length in bytes, its number, the lowest stack address, how many arguments, the arguments, and ranges: the memory that it read;
 *   then what happened, in order:
 *     1  a hardware register or the save chip was written: address, size, value
 *     2  a call: address (or the number of a BIOS function), ranges: what the function had written since the last call, how many arguments,
 *        one bit for each that counts, the arguments, ranges: what the other function read of our stack, ranges: what it wrote, r0, r1,
 *        and the flags N Z C V as the lowest 4 bits (after a function of the BIOS: r3).
 *        Bits 4 to 16 stand for r0 to r12. They tell what else it gives, against the usual rules: the values follow
 *        Bit 20: it did not come back to the place after the call. It took an older stack pointer from memory and went on in the middle of the tested
 *        function (an object that removes itself while the list of objects is worked off). Then follow the address,
 *        one bit for each of r0 to r12 that is not as before the call, and those 13 values (0 without the bit)
 *     3  the end: r0, r1, ranges: what the function had written. 4 instead of 3: the last call never came back
 *     5  instead of 3: it does such a thing itself: stack pointer, address, bits and values as above, ranges: what it had written
 * Ranges are: how many, then for each one its address, its length and its bytes, filled up to a multiple of 4.
 *
 * With -DNDS it is the recorder for the main processor of the Nintendo DS (ARMv5TE). ROM is then a file with the memory after the start: address, length and
 * bytes of each part, filled up to 4. mGBA's processor is older, so `newer` does what ARMv5TE added. The program is in RAM, where all of it can change, but not the
 * constants that its instructions carry with them (`ldr r0,[pc,#8]`). The fast memory for data is part of the main memory, as Nintendo's own programs place it there.
 * The first 16 MB are no memory, so that a pointer that is 0 is noticed. */
#include <math.h>
#include <mgba/internal/arm/arm.h>
#include <mgba/internal/arm/isa-inlines.h>

typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;

/* Seconds that this program has worked. On Windows clock() goes on while other programs have the processor, and a function would get fewer tries on a busy PC. */
#ifdef _WIN32
static double worked(void) { u64 t[4] = { 0 }; GetProcessTimes(GetCurrentProcess(), (FILETIME*) t, (FILETIME*) t + 1, (FILETIME*) t + 2, (FILETIME*) t + 3); return (double) (t[2] + t[3]) / 1e7; }
#else
static double worked(void) { return (double) clock() / CLOCKS_PER_SEC; }
#endif

#define IWRAM 0x8000
#ifdef NDS
#define EWRAM 0x400000
#define ITCM 0x8000            /* fast memory for code */
#define IO_SIZE 0x2020         /* and the 32 bytes at 0x04100000 */
#define PAL_SIZE 0x800
#define VRAM_SIZE 0x1A4000
#define OAM_SIZE 0x800
#define SAVE_SIZE 0
#else
#define EWRAM 0x40000
#define ITCM 0
#define IO_SIZE 0x400
#define PAL_SIZE 0x400
#define VRAM_SIZE 0x18000
#define OAM_SIZE 0x400
#define SAVE_SIZE 0x10000
#endif
#define ITCM_AT (EWRAM + IWRAM)
#define IO_AT (ITCM_AT + ITCM)
#define PAL_AT (IO_AT + IO_SIZE)
#define VRAM_AT (PAL_AT + PAL_SIZE)
#define OAM_AT (VRAM_AT + VRAM_SIZE)
#define SAVE_AT (OAM_AT + OAM_SIZE)
#define FLAT (SAVE_AT + SAVE_SIZE)
#define SP0 0x03007F00u        /* the stack at the start of every test (above 0x03007E00, which boot routines clear) */
#define STACK 0x600u           /* below it: filled with garbage, as nothing may depend on it */
#define DEEPEST 0x4000u        /* the same for functions with big lists on the stack: see `room` */
#define ABOVE 0x40u
#define RET 0x00000FF0u        /* the return address: nothing is there */
#define KEEP 32                /* cases for each function, besides those that reach something new */
#define KEEP_ALL 320           /* the same with those that go another way through the function */
#define OWN_STEPS 60000
#define LONG_STEPS 1000000     /* for a function that calls nothing and is not done by then: it fills or copies a lot */
#define CALL_STEPS 60000
#define MAX_POKES 24
#define MAX_ROM 0x2000000

/* ---- The program ---- */

struct Slot { int stack, at, size, pointer; }; /* one 32-bit piece of an argument: a register, or a place on the stack */
struct Fn { u32 address, *range; int thumb, ranges, slots, all, wanted, result, slow, gives; struct Slot slot[20]; int samples; u32 regs[4][13]; }; /* slot: `slots` usual arguments, then registers that only hand-written code uses, `all` together */

static u8 rom[MAX_ROM + 8];
static u32 romSize, base;
static struct Fn* fns;
static int fnCount;
static u8 flavour[4][FLAT];    /* what memory holds at the start */
static u8* mem;
static struct ARMCore cpu;

static u64 seed = 0x9E3779B97F4A7C15ull;
static u32 rnd(void) { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; return (u32) (seed >> 16); }
static u32 mix(u32 a, u32 b) { a = (a ^ b) * 0x9E3779B1u; a ^= a >> 15; a *= 0x85EBCA77u; return a ^ a >> 13; }

static void fail(const char* what, const char* which) { fprintf(stderr, "record: %s %s\n", what, which); exit(1); }

#ifdef NDS
/* The video memory as the main processor sees it: backgrounds and sprites of both screens, then all of it for loading. gba.rs has the same. */
static const struct { u32 at, size, flat; } VIDEO[5] = { { 0x06000000, 0x80000, 0 }, { 0x06200000, 0x20000, 0x80000 }, { 0x06400000, 0x40000, 0xA0000 }, { 0x06600000, 0x20000, 0xE0000 }, { 0x06800000, 0xA4000, 0x100000 } };

static int flat(u32 a) {
	switch (a >> 24) {
	case 1: return ITCM_AT + (a & (ITCM - 1));
	case 2: return a & (EWRAM - 1);
	case 3: return EWRAM + (a & (IWRAM - 1));
	case 4: return (a & 0xFFFFFF) < 0x2000 ? IO_AT + (a & 0x1FFF) : (a & 0xFFFFE0) == 0x100000 ? IO_AT + 0x2000 + (a & 0x1F) : -1;
	case 5: return PAL_AT + (a & 0x7FF);
	case 6: for (int i = 0; i < 5; ++i) if (a - VIDEO[i].at < VIDEO[i].size) return VRAM_AT + VIDEO[i].flat + (a - VIDEO[i].at);
		return -1;
	case 7: return OAM_AT + (a & 0x7FF);
	}
	return -1;
}

static u32 unflat(int f) {
	if (f < EWRAM) return 0x02000000 + f;
	if (f < ITCM_AT) return 0x03000000 + f - EWRAM;
	if (f < IO_AT) return 0x01FF8000 + f - ITCM_AT;
	if (f < PAL_AT) return f - IO_AT < 0x2000 ? 0x04000000 + f - IO_AT : 0x04100000 + f - IO_AT - 0x2000;
	if (f < VRAM_AT) return 0x05000000 + f - PAL_AT;
	if (f >= OAM_AT) return 0x07000000 + f - OAM_AT;
	int i = 4;
	while ((u32) (f - VRAM_AT) < VIDEO[i].flat) --i;
	return VIDEO[i].at + (f - VRAM_AT - VIDEO[i].flat);
}
#else
static int flat(u32 a) {
	switch (a >> 24) {
	case 2: return a & (EWRAM - 1);
	case 3: return EWRAM + (a & (IWRAM - 1));
	case 4: return (a & 0xFFFFFF) < 0x400 ? IO_AT + (a & 0x3FF) : -1;
	case 5: return PAL_AT + (a & 0x3FF);
	case 6: a &= 0x1FFFF; return VRAM_AT + (a >= 0x18000 ? a - 0x8000 : a);
	case 7: return OAM_AT + (a & 0x3FF);
	case 14: case 15: return SAVE_AT + (a & 0xFFFF);
	}
	return -1;
}

static u32 unflat(int f) {
	return f < EWRAM ? 0x02000000 + f : f < IO_AT ? 0x03000000 + f - EWRAM : f < PAL_AT ? 0x04000000 + f - IO_AT : f < VRAM_AT ? 0x05000000 + f - PAL_AT
		: f < OAM_AT ? 0x06000000 + f - VRAM_AT : f < SAVE_AT ? 0x07000000 + f - OAM_AT : 0x0E000000 + f - SAVE_AT;
}
#endif

static int inRom(u32 a) { return base == 0x08000000 && a >= 0x08000000 && a < 0x0E000000 && (a & (MAX_ROM - 1)) < romSize; }
#ifdef NDS
static u32 parts[16][2];       /* the parts of the program: address and size */
static int partCount;
/* Whether this is an instruction or constant of the program itself. */
static int isCode(u32 a) { for (int i = 0; i < partCount; ++i) if (a - parts[i][0] < parts[i][1]) return 1; return 0; }
#else
#define isCode inRom
#endif
static int isHardware(int f) { return (f >= IO_AT && f < PAL_AT) || f >= SAVE_AT; }

static struct Fn* find(u32 address) {
	int a = 0, b = fnCount;
	while (a < b) {
		int m = (a + b) / 2;
		if (fns[m].address < address) a = m + 1; else b = m;
	}
	return a < fnCount && fns[a].address == address ? &fns[a] : NULL;
}

/* ---- One test case ---- */

enum { ARG, MEM, GIVEN, FILL };  /* an argument, something in memory, what the k-th call gave back, or what it left in a local variable of its caller */
struct Poke { u8 kind, size, call; u32 at, value, more; };  /* more: so many words after it are filled too, each with another number */
struct Case { u32 id; int flavour, pokes; u32 arg[20]; struct Poke poke[MAX_POKES]; };

/* Values that the tested function saw, so that a new case can change them. */
static struct Poke source[256];
static int sources;
static struct { u32 a, b; } compared[256];
static int compares;

/* ---- What happens in a run ---- */

enum { FINE, FAULT, ENDLESS, LOST, BIG };
static int state;          /* one of those */
static u32 faultAt, stuckAt; /* the address that is no memory, and the last instruction */
static int badTarget; /* an invalid call destination, not a data access */
static struct Fn* now;     /* the tested function */
static int depth;          /* 0 in the tested function, 1 in what it calls */
static u32 lowest, callSp, calleeLow, run, garbage;
static u32 turned;         /* the second kind of garbage is the first with every bit turned: its sign and its lowest bit are always others, and those decide most */
static int given;          /* calls so far */
static int failed;         /* one of them could not run: its number + 1 */
static u32 lostAt, lostMore; /* a local variable that a call should have filled in, and how many words after it are needed too */
static u32 copying;        /* the hardware copies so many bytes from here on */
static int lostBy;         /* the number of that call */
static struct { int call; u32 to; } unfilled[256]; /* calls that could not run, and the places on the stack of their caller that they got */
static int unfilledCount;
static int oddly;          /* numbers at addresses that do not fit their size count, as the console reads and writes them. Only when nothing else works: mostly it is a random pointer */
static int loose;          /* what was left in registers and on the stack may count, and there is a 0 where no memory is */
static u32 deepest = DEEPEST;  /* less for a function in RAM: garbage must not lie over its own code */
static u32 room = STACK;   /* the free stack of this function. More only when it needs that: the program can have its own data there */
static const char* full = ""; /* which limit was reached */
static int popping;        /* registers are taken back from the stack */
static u32 seenAt;         /* what the tested function read last, outside its stack: when it then waits for an interrupt, it waits for a change of this */
static int seenSize, waited;
static int cutAfter;       /* for functions that never end: stop after so many calls */
static int mostCalls;      /* that one run of this function made */
static const struct Case* playing;
#ifdef NDS
static int literal;        /* this instruction loads one of its own constants */
static u32 ownEnd;         /* what stands behind the tested function, up to here, belongs to it too: the table of a switch */
static u32 loadedPc;       /* what was loaded into PC, with the bit for Thumb */
#else
enum { literal = 0 };
#endif

static u32 readAt[FLAT], wroteAt[FLAT], ownAt[FLAT], calleeAt[FLAT], spyAt[FLAT];
static u32 stamp;          /* new for every part between two events */
static struct { int f; u8 old; } undo[1 << 19];
static int undone;
static int inputs[1 << 19], inputCount, own[1 << 19], ownCount, callee[1 << 19], calleeCount, spied[1 << 14], spiedCount;
static u8 calleeOld[1 << 19];
#define POLLED 64  /* gba.rs has the same */
static struct { u32 at, count; } polled[POLLED], polledDeep[POLLED];

static u8 out[1 << 22];    /* the record of this run */
static u32 outSize;

static void tooMuch(const char* what) {
	if (state == FINE) { state = BIG; full = what; }
}

static void put32(u32 v) {
	if (outSize + 4 > sizeof(out)) { tooMuch("the record of one run"); return; }
	memcpy(out + outSize, &v, 4);
	outSize += 4;
}

static int byInt(const void* a, const void* b) { return *(const int*) a - *(const int*) b; }

/* Number of ranges, then for each one its address, its length and its bytes, filled up to 4. */
static void putRanges(int* list, int count) {
	u32 at = outSize, n = 0;
	put32(0);
	qsort(list, count, sizeof(int), byInt);
	for (int i = 0; i < count && state == FINE;) {
		int j = i + 1;
		while (j < count && list[j] == list[j - 1] + 1 && unflat(list[j]) == unflat(list[j - 1]) + 1) ++j;
		put32(unflat(list[i]));
		put32(j - i);
		if (outSize + (j - i) + 4 > sizeof(out)) { tooMuch("the record of one run"); return; }
		for (int k = i; k < j; ++k) out[outSize++] = mem[list[k]];
		while (outSize & 3) out[outSize++] = 0;
		++n;
		i = j;
	}
	memcpy(out + at, &n, 4);
}

static int onStack(int f) { u32 a = unflat(f); return a >= lowest && a < SP0; }

/* What the tested function itself wrote since the last event. Its stack is its own business. */
static void putOwn(void) {
	int n = 0;
	for (int i = 0; i < ownCount; ++i) if (!onStack(own[i])) own[n++] = own[i];
	putRanges(own, n);
	ownCount = 0;
	++stamp;
}

/* ---- Memory ---- */

static void bad(u32 address) {
	if (state == FINE) { state = FAULT; faultAt = address; }
}

/* The lowest 5 bits of the control of the copying hardware do not exist: nothing is ever in them. gba.rs has the same. */
static u8 there(int f, u8 v) {
#ifndef NDS
	if (f >= IO_AT + 0xBA && f <= IO_AT + 0xDE && (f - IO_AT - 0xBA) % 12 == 0) return v & 0xE0;
#endif
	return v;
}

static void change(int f, u8 v) {
	v = there(f, v);
	if (wroteAt[f] != run) {
		if (undone == sizeof(undo) / sizeof(undo[0])) { tooMuch("changed memory"); return; }
		undo[undone].f = f; undo[undone++].old = mem[f];
		wroteAt[f] = run;
	}
	if (!depth && ownAt[f] != stamp) {
		if (ownCount == sizeof(own) / sizeof(own[0])) { tooMuch("memory written between two calls"); return; }
		ownAt[f] = stamp; own[ownCount++] = f;
	}
	if (depth && calleeAt[f] != stamp) {
		if (calleeCount == sizeof(callee) / sizeof(callee[0])) { tooMuch("memory written by a called function"); return; }
		calleeAt[f] = stamp; calleeOld[calleeCount] = mem[f]; callee[calleeCount++] = f;
	}
	mem[f] = v;
}

static void looked(int f) {
	if (wroteAt[f] != run) mem[f] = there(f, mem[f]);  /* a test put any number there */
	if (depth) {  /* what does a function that was called see of the caller's stack? */
		if (wroteAt[f] == run && calleeAt[f] != stamp && spyAt[f] != stamp && f >= EWRAM && f < IO_AT && unflat(f) >= callSp && unflat(f) < SP0 && spiedCount < (int) (sizeof(spied) / sizeof(spied[0]))) {
			spyAt[f] = stamp; spied[spiedCount++] = f;
		}
		return;
	}
	u32 a = unflat(f);
	int mine = a >= SP0 - room && a < SP0;
	/* A compiler can release the frame before the final loads through a saved pointer.
	 * Require a write in this run for every released byte, within the caller's frame.
	 * A pop that only clears the stack takes such a thing back too, and nobody looks at it. */
	if (mine && !popping && (a < lowest || ((a < (u32) cpu.gprs[ARM_SP] || failed) && wroteAt[f] != run)) && state == FINE) {
		/* Only a call that got the address of this variable, or of the structure around it, can have filled it in. */
		u32 nearest = 0;
		if (a >= lowest) for (int i = 0; i < unfilledCount; ++i) if (unfilled[i].to <= a && unfilled[i].to >= nearest) {
			nearest = unfilled[i].to; lostBy = unfilled[i].call; lostAt = a & ~3u;
			u32 end = a + copying < SP0 ? a + copying : SP0;
			lostMore = copying > 4 ? (end - 1 - lostAt) / 4 : 0;
		}
		/* An unrelated failure cannot turn a local bitfield read into a missing call result.
		 * Only strict runs may prove the unused bits irrelevant by replaying with inverted stack bytes. */
		if (nearest || loose || a < lowest || a < (u32) cpu.gprs[ARM_SP]) state = LOST;
	}
	if (mine || wroteAt[f] == run || readAt[f] == run) return;
	if (inputCount == sizeof(inputs) / sizeof(inputs[0])) { tooMuch("memory read"); return; }
	readAt[f] = run; inputs[inputCount++] = f;
}

/* A hardware register that is read over and over changes in the end, or a loop that waits for it would never stop. */
static u32 poll(u32 address, int reset) {
	for (int i = 0; i < POLLED; ++i) {
		if (depth) {
			if (polledDeep[i].at == address || !polledDeep[i].at) { polledDeep[i].at = address; return polledDeep[i].count = reset ? 0 : polledDeep[i].count + 1; }
		} else if (polled[i].at == address || !polled[i].at) { polled[i].at = address; return polled[i].count = reset ? 0 : polled[i].count + 1; }
	}
	return 0;
}

#ifdef NDS
static int isOwn(u32 a) { return a >= now->address && a < ownEnd && isCode(a); }
/* Whether one of the program's constants is still what the cartridge has. */
static int isWhole(u32 a, u32 v) {
	for (u32 i = 0, from = 0; i < (u32) partCount; from += 8 + ((parts[i][1] + 3) & ~3u), ++i) {
		u32 first;
		if (a - parts[i][0] + 4 > parts[i][1] || a < parts[i][0]) continue;
		memcpy(&first, rom + from + 8 + (a - parts[i][0]), 4);
		return first == v;
	}
	return 1;
}
#else
#define isOwn(a) 0
#endif
static u32 load(u32 address, int size) {
	u32 exact = address;
	address &= ~(size - 1);
	u32 v = 0;
	if (inRom(address)) { memcpy(&v, rom + (address & (MAX_ROM - 1)), size); return v; }
	int f = flat(address);
	if (f < 0) { if (!loose || (address >= 0x4000 && address < 0x10000000)) bad(address); return 0; }
	if (f >= SAVE_AT) { f = flat(exact); looked(f); v = mem[f] * 0x01010101u; }  /* this chip has 8 wires, and all bits of the address. gba.rs has the same */
	else {
		if (!depth && !literal && !isOwn(address) && wroteAt[f] != run && sources < 256 && !(address >= SP0 - room && address < SP0 + ABOVE)) {
			u32 whole = 0; memcpy(&whole, mem + f, size);
			/* Polling loops can exhaust the mutation list before the first
			 * pointer read. Coalesce recent inputs, never the reads themselves. */
			int duplicate = 0;
			for (int i = sources - 1; i >= 0 && i >= sources - 8; --i) {
				if (source[i].kind == MEM && source[i].at == address &&
				    source[i].size == size && source[i].value == whole) { duplicate = 1; break; }
			}
			if (!duplicate) source[sources++] = (struct Poke) { MEM, (u8) size, 0, address, whole };
		}
		if (!depth && f < IO_AT && !(address >= SP0 - room && address < SP0 + ABOVE)) { seenAt = address; seenSize = size; }
		for (int i = 0; i < size; ++i) looked(f + i);
		memcpy(&v, mem + f, size);
	}
#ifdef NDS
	if (literal && !depth && size == 4 && !isWhole(address, v)) state = LOST;  /* a random pointer wrote over the program itself */
	if ((address & ~15u) == 0x040000E0) return size == 4 ? v : v & ((1u << size * 8) - 1);  /* room for numbers that the copying hardware fills memory with: nothing changes it */
#endif
	if (isHardware(f)) { u32 n = poll(address, 0); if (n > 32) v = mix(address, n); }
	return size == 4 ? v : v & ((1u << size * 8) - 1);
}

static void store(u32 address, u32 v, int size);

/* A copy that starts at once. The other kinds wait for the screen or the sound, and are the platform's business. */
static void dma(int channel) {
	int r = IO_AT + 0xB0 + channel * 12;
	u32 from, to; u16 count, control;
	memcpy(&from, mem + r, 4); memcpy(&to, mem + r + 4, 4); memcpy(&count, mem + r + 8, 2); memcpy(&control, mem + r + 10, 2);
#ifdef NDS
	if (!(control & 0x8000) || control & 0x3800) return;
#else
	if (!(control & 0x8000) || control & 0x3000) return;
#endif
	/* Starting DMA implicitly reads the channel. Replay needs the bytes
	 * that were already configured on entry, even without a CPU load. */
	for (int i = 0; i < 12; ++i) looked(r + i);
	int size = control & 0x400 ? 4 : 2, stepTo = control >> 5 & 3, stepFrom = control >> 7 & 3;
	if (stepFrom == 3) stepFrom = 0;  /* no program means to do that. mGBA goes up then, and so does gba.rs */
#ifdef NDS
	u32 n = count | (control & 0x1F) << 16;
	if (!n) n = 0x200000;
#else
	u32 n = channel == 3 ? count ? count : 0x10000 : count & 0x3FFF ? count & 0x3FFF : 0x4000;
#endif
	from &= ~(size - 1); to &= ~(size - 1);
	for (; n && state == FINE; --n) {
		int hardware = flat(to);
		/* Avoid recursive DMA writes to DMA control registers and raw save-chip DMAs; regular IO registers are recorded by store(). */
		if (hardware >= SAVE_AT || (hardware >= IO_AT + 0xB0 && hardware < IO_AT + 0xE0)) { bad(to); return; }
		copying = stepFrom == 0 ? n * size : 0;
		u32 v = load(from, size);
		copying = 0;
		store(to, v, size);
		from += stepFrom == 0 ? size : stepFrom == 1 ? -size : 0;
		to += stepTo == 0 || stepTo == 3 ? size : stepTo == 1 ? -size : 0;
	}
	mem[r + 11] &= 0x7F;
}

static void store(u32 address, u32 v, int size) {
	address &= ~(size - 1);
	int f = flat(address);
#ifndef NDS
	/* Nothing changes in a cartridge that is written to. Some games do it by mistake, and the port has to make the same one. */
	if (oddly && address >> 24 >= 8 && address >> 24 < 14) {
		if (!depth) { put32(1); put32(address); put32(size); put32(size == 4 ? v : v & ((1u << size * 8) - 1)); }
		return;
	}
#endif
	if (f < 0) { bad(address); return; }
	/* A fuzzed DMA or block copy must not overwrite the test stack above SP0 (keep 0x03007FF0 SOUND_INFO_PTR, 0x03007FF8 INTR_CHECK_BUF and 0x03007FFC INTR_VECTOR open).
	 * Start-up code that fills the whole stack area does so with its own constants: it takes nothing, and has read nothing yet that a test could have changed. */
	if (!depth && (now->all || inputCount) && address >= SP0 + ABOVE && address < 0x03007FF0u) { bad(address); return; }
	if (isHardware(f)) {
		if (f >= SAVE_AT) size = 1;
		poll(address, 1);
		if (!depth) { put32(1); put32(address); put32(size); put32(size == 4 ? v : v & ((1u << size * 8) - 1)); }
		int kept = ownCount;
		for (int i = 0; i < size; ++i) change(f + i, (u8) (v >> i * 8));
		if (!depth) { ownCount = kept; for (int i = 0; i < size; ++i) ownAt[f + i] = 0; } /* these are compared in order, above */
		for (int c = 0; f < PAL_AT && c < 4; ++c) {
			int control = IO_AT + 0xB0 + c * 12 + 11;
			if (f <= control && control < f + size) dma(c);
		}
		return;
	}
	if (size == 1 && f >= PAL_AT) {  /* video memory has no single bytes */
#ifdef NDS
		return;
#endif
		if (f >= OAM_AT || (f >= VRAM_AT + 0x10000 && f < OAM_AT)) return;
		f &= ~1; v = (v & 0xFF) * 0x101; size = 2;
	}
	for (int i = 0; i < size; ++i) change(f + i, (u8) (v >> i * 8));
}

/* A number at an address that does not fit its size gives turned bytes, or goes to the place before it. Few programs do that, some of them on purpose: not an input to test with
 * as long as there are others. gba.rs has the same in load16, load32, store16 and store32. */
static u32 turn(u32 v, u32 bits) { return bits ? v >> bits | v << (32 - bits) : v; }
static u32 load32(struct ARMCore* c, u32 a, int* t) { (void) c; (void) t; if (a & 3 && !oddly) bad(a); return turn(load(a, 4), (a & 3) * 8); }
#ifdef NDS
/* The lowest bit of the address does not count here, and nothing is turned. No program means to do that. */
static u32 load16(struct ARMCore* c, u32 a, int* t) { (void) c; (void) t; if (a & 1) bad(a); return load(a, 2); }
#else
static u32 load16(struct ARMCore* c, u32 a, int* t) { (void) c; (void) t; if (a & 1 && !oddly) bad(a); return turn(load(a, 2), (a & 1) * 8); }
#endif
static u32 load8(struct ARMCore* c, u32 a, int* t) { (void) c; (void) t; return load(a, 1); }
static void store32(struct ARMCore* c, u32 a, int32_t v, int* t) { (void) c; (void) t; if (a & 3 && !oddly) bad(a); else store(a, v, 4); }
static void store16(struct ARMCore* c, u32 a, int16_t v, int* t) { (void) c; (void) t; if (a & 1 && !oddly) bad(a); else store(a, (u16) v, 2); }
static void store8(struct ARMCore* c, u32 a, int8_t v, int* t) { (void) c; (void) t; store(a, (u8) v, 1); }

static u32 many(struct ARMCore* c, u32 address, int mask, enum LSMDirection direction, int write) {
	int offset = 4, count = 0;
	for (int i = 0; i < 16; ++i) count += mask >> i & 1;
	if (direction & LSM_D) { offset = -4; address -= (count << 2) - 4; }
	if (direction & LSM_B) address += offset;
	u32 odd = address & 3;
	if (!mask || odd) { bad(address); return address; }  /* the same as for single numbers */
	for (int i = 0; i < 16; ++i) if (mask >> i & 1) {
		if (write) store(address, c->gprs[i] + (i == ARM_PC ? c->executionMode == MODE_ARM ? 4 : 2 : 0), 4);
		else c->gprs[i] = load(address, 4);
#ifdef NDS
		if (!write && i == ARM_PC) loadedPc = c->gprs[i];
#endif
		address += 4;
	}
	if (direction & LSM_B) address -= offset;
	if (direction & LSM_D) address -= (count << 2) + 4;
	return address | odd;
}
static u32 loadMany(struct ARMCore* c, u32 a, int mask, enum LSMDirection d, int* t) { (void) t; popping = a == (u32) c->gprs[ARM_SP]; u32 end = many(c, a, mask, d, 0); popping = 0; return end; }
static u32 storeMany(struct ARMCore* c, u32 a, int mask, enum LSMDirection d, int* t) { (void) t; return many(c, a, mask, d, 1); }
static int32_t stall(struct ARMCore* c, int32_t w) { (void) c; return w; }

static const u32 nothing[2];
static void region(struct ARMCore* c, u32 a) {
	int f = flat(a);
	if (inRom(a)) { c->memory.activeRegion = (u32*) rom; c->memory.activeMask = MAX_ROM - 1; }
	else if (f >= 0 && f < EWRAM) { c->memory.activeRegion = (u32*) mem; c->memory.activeMask = EWRAM - 1; }
	else if (f >= EWRAM && f < ITCM_AT) { c->memory.activeRegion = (u32*) (mem + EWRAM); c->memory.activeMask = IWRAM - 1; }
#ifdef NDS
	else if (f >= ITCM_AT && f < IO_AT) { c->memory.activeRegion = (u32*) (mem + ITCM_AT); c->memory.activeMask = ITCM - 1; }
#endif
	else { c->memory.activeRegion = nothing; c->memory.activeMask = 0; }
}

static void go(u32 address, int thumb) {
	cpu.executionMode = thumb ? MODE_THUMB : MODE_ARM;
	cpu.cpsr.t = thumb;
	cpu.gprs[ARM_PC] = address & ~(thumb ? 1u : 3u);
	if (thumb) ThumbWritePC(&cpu); else ARMWritePC(&cpu);
}

static u32 at(void) { return cpu.gprs[ARM_PC] - (cpu.executionMode == MODE_THUMB ? 2 : 4); }

static u32 opcodeAt(u32 pc, int thumb);

/* ARM code is at every fourth address. A `bx` to another one, without the bit for Thumb, follows a random pointer. */
static int leadsNowhere(u32 pc) {
	u32 thumb = cpu.executionMode == MODE_THUMB, op = opcodeAt(pc, thumb);
	int r = thumb ? (op & 0xFF87) == 0x4700 ? op >> 3 & 15 : 15 : (op & 0x0FFFFFF0) == 0x012FFF10 ? op & 15 : 15;
	return r != 15 && (cpu.gprs[r] & 3) == 2 && (thumb || ARMTestCondition(&cpu, op >> 28));
}

#ifdef NDS
static u32 saturate(int64_t v) {
	if (v == (int32_t) v) return (u32) v;
	cpu.cpsr.packed |= 1 << 27;
	return v < 0 ? 0x80000000u : 0x7FFFFFFFu;
}
static u32 noted(int64_t v) { if (v != (int32_t) v) cpu.cpsr.packed |= 1 << 27; return (u32) v; }

/* The lowest bit says whether it is Thumb code. ARM code is at every fourth address: with another one nobody can say what comes, so it is a random pointer. */
static void goTo(u32 to) { if ((to & 3) == 2) state = LOST; else go(to, to & 1); }

static int inBody(u32 pc);
/* A call through a pointer. One into the middle of the tested function is a random one. */
static void goThrough(u32 to) { if (!depth && inBody(to & ~1u) && !find(to & ~1u)) state = LOST; else goTo(to); }

/* What ARMv5TE has and mGBA's processor has not. 1: it is done. console_base/rom/armv5te.rs has the same, and rust/tests/nds_calls.rs compares them. */
static int newer(u32 pc) {
	u32* r = (u32*) cpu.gprs;
	if (cpu.executionMode == MODE_THUMB) {
		u32 op = opcodeAt(pc, 1) & 0xFFFF, to;
		if ((op & 0xFF87) == 0x4780) { int m = op >> 3 & 15; to = m == 15 ? pc + 4 : r[m]; }
		else if ((op & 0xF801) == 0xE800) to = (r[14] + ((op & 0x7FF) << 1)) & ~3u;
		else return 0;
		r[14] = (pc + 2) | 1;
		if ((op & 0xF800) == 0x4000) goThrough(to); else goTo(to);
		return 1;
	}
	u32 op = opcodeAt(pc, 0);
	if (op >> 28 == 15) {
		if ((op & 0x0E000000) == 0x0A000000) {
			r[14] = pc + 4;
			go(pc + 8 + (u32) ((int32_t) (op << 8) >> 6) + (op >> 24 & 1) * 2, 1);
		} else if ((op & 0xFD70F000) == 0xF550F000) go(pc + 4, 0);
		else state = LOST;
		return 1;
	}
	if (!ARMTestCondition(&cpu, op >> 28)) return 0;
	int n = op >> 16 & 15, d = op >> 12 & 15, s = op >> 8 & 15, m = op & 15;
	u32 vn = n == 15 ? pc + 8 : r[n], vd = d == 15 ? pc + 8 : r[d], vs = s == 15 ? pc + 8 : r[s], vm = m == 15 ? pc + 8 : r[m];
	if ((op & 0x0FFFFFF0) == 0x012FFF30) { r[14] = pc + 4; goThrough(vm); return 1; }
	if ((op & 0x0FFF0FF0) == 0x016F0F10) r[d] = vm ? __builtin_clz(vm) : 32;
	else if ((op & 0x0F900FF0) == 0x01000050) {  /* QADD, QSUB, QDADD, QDSUB */
		int64_t b = (int32_t) vn;
		if (op >> 22 & 1) b = (int32_t) saturate(b * 2);
		r[d] = saturate(op >> 21 & 1 ? (int32_t) vm - b : (int32_t) vm + b);
	} else if ((op & 0x0F900090) == 0x01000080) {  /* halves of numbers multiplied */
		int32_t b = op >> 6 & 1 ? (int32_t) vs >> 16 : (int16_t) vs, a = op >> 5 & 1 ? (int32_t) vm >> 16 : (int16_t) vm;
		int64_t wide = ((int64_t) (int32_t) vm * b) >> 16;
		switch (op >> 21 & 3) {
		case 0: r[n] = noted((int64_t) a * b + (int32_t) vd); break;
		case 1: r[n] = op >> 5 & 1 ? (u32) wide : noted(wide + (int32_t) vd); break;
		case 2: { u64 sum = ((u64) r[n] << 32 | r[d]) + (u64) ((int64_t) a * b); r[d] = (u32) sum; r[n] = (u32) (sum >> 32); break; }
		default: r[n] = (u32) (a * b);
		}
	} else if ((op & 0x0E1000D0) == 0x000000D0 && !(d & 1)) {  /* LDRD, STRD */
		u32 by = op >> 22 & 1 ? (op >> 4 & 0xF0) | m : vm, moved = op >> 23 & 1 ? vn + by : vn - by, a = op >> 24 & 1 ? moved : vn;
		int back = !(op >> 24 & 1) || op >> 21 & 1;
		if (a & 7 || d == 14) { bad(a); return 1; }
		if (op >> 5 & 1) {
			store(a, r[d], 4); store(a + 4, r[d + 1], 4);
			if (back) r[n] = moved;
		} else {
			popping = a == r[ARM_SP];
			u32 one = load(a, 4), two = load(a + 4, 4);
			popping = 0;
			if (back) r[n] = moved;
			r[d] = one; r[d + 1] = two;
		}
	} else if ((op & 0x0F000F10) == 0x0E000F10) {  /* the caches have nothing to do here. Anything else about the processor itself is not known */
		if (op >> 20 & 1 || n != 7) state = LOST;
	} else if ((op & 0x0E200000) == 0x08200000 && op >> n & 1) state = LOST;  /* the list has its own base, which moves: ARM calls it unpredictable */
	else return 0;
	go(pc + 4, 0);
	return 1;
}

/* Whether this instruction loads PC. That can change between ARM and Thumb. */
static int loadsPc(u32 pc) {
	if (cpu.executionMode == MODE_THUMB) return (opcodeAt(pc, 1) & 0xFF00) == 0xBD00;
	u32 op = opcodeAt(pc, 0);
	return ((op & 0x0C50F000) == 0x0410F000 || (op & 0x0E508000) == 0x08108000) && ARMTestCondition(&cpu, op >> 28);
}

static int isLiteral(u32 pc) { return cpu.executionMode == MODE_THUMB ? (opcodeAt(pc, 1) & 0xF800) == 0x4800 : (opcodeAt(pc, 0) & 0x0F7F0000) == 0x051F0000; }
#endif

/* ldr sp,[r11,#12]: it takes back a stack pointer that was kept in memory, and what is on the stack below that is thrown away.
 * Start-up code loads a constant (`ldr sp,[pc,#8]`), which is not the same thing. lift.rs looks for the same. */
static u32 ownSteps = OWN_STEPS;
static int thrown, left;    /* by a function that was called, and by the tested one */
static int throwsStack(u32 pc) {
	if (cpu.executionMode != MODE_ARM) return 0;
	u32 op = opcodeAt(pc, 0), from = op >> 16 & 15;
	return (op & 0x0C10F000) == 0x0410D000 && from != 13 && from != 15;
}

static void step(void) {
	cpu.cycles = 0;
	cpu.nextEvent = 1 << 30;
	u32 here = at();
	int strange = leadsNowhere(here), throws = throwsStack(here);
#ifdef NDS
	int jumps = loadsPc(here);
	if (newer(here)) goto done;
	literal = isLiteral(here);
#endif
	popping = !depth && cpu.executionMode == MODE_ARM && (opcodeAt(at(), 0) & 0x0FFF0000) == 0x049D0000;  /* ldr lr,[sp],#4 */
	ARMRun(&cpu);
	popping = 0;
#ifdef NDS
	literal = 0;
	if (jumps && state == FINE) goTo(loadedPc);
#endif
	if (state == FINE && strange) state = LOST;
	if (throws) { if (depth) thrown = 1; else left = 1; }
#ifdef NDS
done:
#endif
	if (cpu.privilegeMode != MODE_SYSTEM && cpu.privilegeMode != MODE_USER) return;  /* start-up code gives the interrupts a stack of their own */
	if (left) return;  /* this is another stack */
	if ((u32) cpu.gprs[ARM_SP] < calleeLow) calleeLow = cpu.gprs[ARM_SP];
	if (!depth && (u32) cpu.gprs[ARM_SP] < lowest) lowest = cpu.gprs[ARM_SP];
	if (lowest < SP0 - room) tooMuch("the stack");
}

/* ---- Calls ---- */

static void beginCall(void) {
	depth = 1; thrown = 0; callSp = calleeLow = cpu.gprs[ARM_SP]; calleeCount = spiedCount = 0;
	++stamp;
}

/* The numbers of the BIOS functions are those of the GBA in here. The DS has others for the same functions. */
enum { UNKNOWN = -1, WAIT_BY_LOOP = 100, CRC16 = 101 };
#ifdef NDS
static int inside(int n) {
	switch (n) {
	case 3: return WAIT_BY_LOOP;
	case 4: case 5: return n;
	case 6: return 2;       /* Halt */
	case 9: return 6;       /* Div */
	case 11: case 12: case 16: case 17: case 20: case 22: case 24: return n;
	case 13: return 8;      /* Sqrt */
	case 14: return CRC16;
	}
	return UNKNOWN;         /* also those that ask the program for each piece of what they unpack */
}
#else
static int inside(int n) { return n; }
#endif

static void hle(int number) {
	u32* r = (u32*) cpu.gprs;
	switch (number) {
#ifdef NDS
	case UNKNOWN: state = LOST; break;
	case CRC16: {
		if ((r[1] | r[2]) & 1) { bad(r[1]); return; }
		u32 crc = r[0] & 0xFFFF;
		for (u32 i = 0; i < r[2] && state == FINE; ++i) {
			if (i > 0x20000) { tooMuch("a checksum"); return; }
			crc ^= load(r[1] + i, 1);
			for (int bit = 0; bit < 8; ++bit) crc = crc & 1 ? crc >> 1 ^ 0xA001 : crc >> 1;
		}
		r[0] = crc;
		break;
	}
#endif
	case 6: case 7: {
		int32_t a = r[number == 6 ? 0 : 1], b = r[number == 6 ? 1 : 0];
		if (!b) { bad(0); return; }
		int32_t q = b == -1 ? (int32_t) (0u - (u32) a) : a / b, m = b == -1 ? 0 : a % b;
		r[0] = q; r[1] = m; r[3] = q < 0 ? 0u - (u32) q : (u32) q;
		break;
	}
	case 8: {
		u32 v = r[0], root = 0;
		for (u32 bit = 0x8000; bit; bit >>= 1) if ((u64) (root | bit) * (root | bit) <= v) root |= bit;
		r[0] = root;
		break;
	}
	case 11: case 12: {
		u32 from = r[0], to = r[1], control = r[2], n = control & 0x1FFFFF;
		int size = number == 12 || control & 0x4000000 ? 4 : 2, fill = control >> 24 & 1;
#ifdef NDS
		if (number == 12 && n & 7) { state = LOST; return; }  /* the console's own way with such a number is not known here */
#endif
		if (number == 12) n = (n + 7) & ~7u;
		if (!(from >> 24) ) { bad(from); return; }
		from &= ~(size - 1); to &= ~(size - 1);
		u32 v = fill && n ? load(from, size) : 0;
		for (; n && state == FINE; --n, to += size) {
			if (!fill) { v = load(from, size); from += size; }
			store(to, v, size);
		}
		break;
	}
	case 14: case 15: {  /* turn and stretch: 14 for a background, 15 for sprites */
		u32 from = r[0], to = r[1];
		for (u32 n = r[2]; n && state == FINE; --n) {
			double ox = 0, oy = 0, cx = 0, cy = 0;
			if (number == 14) {
				ox = (int32_t) load(from, 4) / 256.; oy = (int32_t) load(from + 4, 4) / 256.;
				cx = (int16_t) load(from + 8, 2); cy = (int16_t) load(from + 10, 2);
				from += 12;
			}
			double sx = (int16_t) load(from, 2) / 256., sy = (int16_t) load(from + 2, 2) / 256., angle = (load(from + 4, 2) >> 8) / 128. * 3.14159265358979323846;
			double a = cos(angle) * sx, b = -sin(angle) * sx, c = sin(angle) * sy, d = cos(angle) * sy;
			u32 step = number == 14 ? 2 : r[3];
			store(to, (u32) (int32_t) (a * 256), 2); store(to + step, (u32) (int32_t) (b * 256), 2);
			store(to + step * 2, (u32) (int32_t) (c * 256), 2); store(to + step * 3, (u32) (int32_t) (d * 256), 2);
			from += 8;
			if (number == 14) {
				store(to + 8, (u32) (int32_t) ((ox - (a * cx + b * cy)) * 256), 4); store(to + 12, (u32) (int32_t) ((oy - (c * cx + d * cy)) * 256), 4);
				to += 16;
			} else to += step * 4;
		}
		break;
	}
	case 17: case 18: {
		if (!(r[0] & 0x0E000000)) break;  /* the BIOS does not unpack itself: it does nothing */
		u32 from = r[0], to = r[1], head = load(from, 4), left = head >> 8, start = to;
		if ((head & 0xF0) != 0x10) { bad(from); return; }
		static u8 done[1 << 16];
		if (left > sizeof(done)) { tooMuch("a block to unpack"); return; }
		u32 n = 0;
		from += 4;
		while (n < left && state == FINE) {
			u32 flags = load(from++, 1);
			for (int i = 0; i < 8 && n < left; ++i, flags <<= 1) {
				if (flags & 0x80) {
					u32 a = load(from++, 1), b = load(from++, 1), back = ((a & 15) << 8 | b) + 1;
					for (u32 k = (a >> 4) + 3; k && n < left; --k, ++n) {
						if (back > n) { bad(from); return; }
						done[n] = done[n - back];
					}
				} else done[n++] = (u8) load(from++, 1);
			}
		}
		if (number == 17) for (u32 i = 0; i < left; ++i) store(start + i, done[i], 1);
		else for (u32 i = 0; i + 1 < left; i += 2) store(start + i, done[i] | done[i + 1] << 8, 2);
		break;
	}
	case 19: {  /* Huffman: a tree of bytes, then bits that lead through it. The numbers at its ends have 4 or 8 bits. */
		if (!(r[0] & 0x0E000000)) break;
		u32 from = r[0] & ~3u, to = r[1], head = load(from, 4), left = head >> 8, bits = head & 15, tree = from + 5, at = tree, word = 0, seen = 0;
		if ((head & 0xF0) != 0x20 || (bits != 4 && bits != 8)) { bad(from); return; }
		if (left > 0x10000) { tooMuch("a block to unpack"); return; }
		from = tree + load(from + 4, 1) * 2 + 1;
		for (u32 n = 0; n < left && state == FINE; from += 4) {
			u32 way = load(from, 4);
			for (int i = 0; i < 32 && n < left && state == FINE; ++i, way <<= 1) {
				u32 node = load(at, 1), right = way >> 31;
				at = (at & ~1u) + (node & 63) * 2 + 2 + right;
				if (!(node & (right ? 0x40 : 0x80))) continue;
				word |= (load(at, 1) & ((1u << bits) - 1)) << seen;
				at = tree;
				if ((seen += bits) == 32) { store(to + n, word, 4); n += 4; word = seen = 0; }
			}
		}
		break;
	}
	case 20: case 21: {
		if (!(r[0] & 0x0E000000)) break;
		u32 from = r[0], to = r[1], head = load(from, 4), left = head >> 8, n = 0, held = 0;
		if ((head & 0xF0) != 0x30) { bad(from); return; }
		if (left > 0x10000) { tooMuch("a block to unpack"); return; }
		from += 4;
		while (n < left && state == FINE) {
			u32 flag = load(from++, 1), count = flag & 0x80 ? (flag & 0x7F) + 3 : flag + 1, v = flag & 0x80 ? load(from++, 1) : 0;
			for (; count && n < left; --count, ++n) {
				u32 b = flag & 0x80 ? v : load(from++, 1);
				if (number == 20) store(to + n, b, 1);
				else if (n & 1) store(to + n - 1, held | b << 8, 2);
				else held = b;
			}
		}
		break;
	}
	case 22: case 23: case 24: {  /* each number is the difference to the one before it: bytes, bytes written in pairs, or 16 bits */
		if (!(r[0] & 0x0E000000)) break;
		u32 from = r[0] & ~3u, to = r[1], left = load(from, 4) >> 8, size = number == 24 ? 2 : 1, sum = 0, held = 0;
		if (left > 0x20000) { tooMuch("a block to unpack"); return; }
		from += 4;
		for (u32 n = 0; n < left && state == FINE; n += size) {
			sum += load(from + n, size);
			if (number != 23) store(to + n, sum, size);
			else if (n & 1) store(to + n - 1, held | (sum & 0xFF) << 8, 2);
			else held = sum & 0xFF;
		}
		break;
	}
	case 25: break; /* SoundBias: no-op in mGBA */
	case 31: {  /* MidiKey2Freq */
		u32 key = load(r[0] + 4, 4);
		r[0] = (u32) (key / exp2f((180.f - (float) r[1] - (float) r[2] / 256.f) / 12.f));
		break;
	}
	default: break; /* sound, sleep, reset: nothing that one function can be tested with */
	}
}

/* How many registers a BIOS function takes. */
static int biosTakes(int n) {
	static const u8 takes[] = { 0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 1, 0, 0, 0, 0, 0, 3 };
	return n == CRC16 ? 3 : n == WAIT_BY_LOOP ? 1 : n >= 0 && n < (int) sizeof(takes) ? takes[n] : 0;
}

static u32 calls[4096]; /* where the arguments of each call are in the record */
static int callCount;
static u32 afterCall;   /* the size of the record after the last call */

/* The end of a call. The arguments were taken before it. The lowest TOP bytes of the stack held some of them. */
static void endCall(int count, const u32* args, u32 top, int more) {
	static u8 kept[1 << 14];
	static int same[1 << 14];
	int n = 0;
	depth = 0;
	callSp += top;
	if (callCount == 4096) { tooMuch("calls in one run"); return; }
	calls[callCount++] = outSize;
	put32(count);
	put32(((1u << count) - 1) | (u32) more << 20);
	for (int i = 0; i < count; ++i) put32(args[i]);
	/* What was read is given as it was at the call. What the function changed afterwards has its old value in calleeOld. */
	for (int i = 0; i < spiedCount; ++i) if (unflat(spied[i]) >= callSp) {
		int f = same[n] = spied[i];
		kept[n++] = mem[f];
		if (calleeAt[f] == stamp) for (int k = 0; k < calleeCount; ++k) if (callee[k] == f) { mem[f] = calleeOld[k]; break; }
	}
	memcpy(spied, same, n * sizeof(int));
	putRanges(spied, n);
	for (int i = 0; i < n; ++i) mem[same[i]] = kept[i];
	n = 0;
	for (int i = 0; i < calleeCount; ++i) if (unflat(callee[i]) < calleeLow || unflat(callee[i]) >= callSp) callee[n++] = callee[i];
	putRanges(callee, n);
	++stamp;
}

static void swi(struct ARMCore* c, int number) {
	int console = number;
	number = inside(number);
	if (depth) { hle(number); return; }
	u32 args[4];
	memcpy(args, c->gprs, 16);
	put32(2); put32(console);
	putOwn();
	beginCall();
	hle(number);
	if (number >= 2 && number <= 5 && seenAt && ++waited > 2) {  /* it waits again and again: an interrupt has to change what it looks at */
		u32 v = load(seenAt, seenSize), r = mix(playing->id, waited);
		store(seenAt, waited > 20 ? 0xFFFFFFFFu : v ^ 1u << r % (seenSize * 8 > 16 ? 16 : seenSize * 8), seenSize);
	}
	endCall(biosTakes(number), args, 0, 0);
	/* Only the calculations give something back. */
	put32((number >= 6 && number <= 10) || number == 31 || number == CRC16 ? c->gprs[0] : 0);
	put32(number == 6 || number == 7 ? c->gprs[1] : 0);
	put32(number == 6 || number == 7 ? c->gprs[3] : 0);
	afterCall = outSize;
}
static void swi32(struct ARMCore* c, int number) { swi(c, number > 0xFFFF ? number >> 16 : number); }
static void illegal(struct ARMCore* c, u32 opcode) { (void) c; (void) opcode; if (state == FINE) state = LOST; }
static void stop(struct ARMCore* c, int n) { (void) c; (void) n; if (state == FINE) state = LOST; }
static void nop(struct ARMCore* c) { (void) c; }

static u32 trash(int which) { return (mix(garbage, which + 77) ^ turned) | 0x40000000u; }

static int inBody(u32 pc);

/* Where it goes on, and the registers that are not as they were. What nobody set is garbage. */
static void putLeap(u32 to, const u32* old) {
	u32 set = 0;
	for (int i = 0; i < 13; ++i) set |= (u32) ((u32) cpu.gprs[i] != old[i]) << i;
	put32(to); put32(set);
	for (int i = 0; i < 13; ++i) put32(set >> i & 1 ? cpu.gprs[i] : 0);
}

static void call(u32 back) {
	u32 target = at(), args[20], sp = cpu.gprs[ARM_SP], top = 0;
	struct Fn* f = find(target);
	int count = f ? f->slots : 4, more4 = 0, k = given++, good = 0, landed = 0, before = state, undoneBefore = undone;
	u32 old[13], more = 0;
	memcpy(old, cpu.gprs, sizeof(old));
	if (!isCode(target) && target >> 24 != 2 && target >> 24 != 3) { badTarget = 1; bad(target); return; }  /* no code can be there */
	if (f && f->thumb != (cpu.executionMode == MODE_THUMB)) { state = LOST; return; }  /* a random pointer to a function in the wrong mode: it would run nonsense */
	put32(2); put32(target);
	putOwn();
	for (int i = 0; i < count; ++i) {
		if (f && f->slot[i].stack) {
			int from = flat(sp + f->slot[i].at);
			args[i] = 0;
			if (from >= 0) memcpy(&args[i], mem + from, 4);
			if ((u32) f->slot[i].at + 4 > top) top = f->slot[i].at + 4;
		} else args[i] = cpu.gprs[f ? f->slot[i].at : i];
		if (f && f->slot[i].size < 4) args[i] &= (1u << f->slot[i].size * 8) - 1;
	}
	for (int i = count; f && i < f->all; ++i) { args[i] = cpu.gprs[f->slot[i].at]; more4 |= 1 << (f->slot[i].at - 4); ++count; }
	beginCall();
	if (f && f->slow < 3) {
		struct ARMRegisterFile saved = cpu.regs;
		int steps = 0;
		while (state == FINE && steps < CALL_STEPS && !(at() == (back & ~1u) && (u32) cpu.gprs[ARM_SP] == sp)) {
			if (thrown && (u32) cpu.gprs[ARM_SP] == sp && inBody(at()) && !find(at())) { landed = 1; break; }
			int where = flat(at());
			if (!inRom(at()) && (where < 0 || where >= IO_AT)) state = LOST;
			else { step(); ++steps; }
		}
		good = state == FINE && steps < CALL_STEPS;
		f->slow += steps >= CALL_STEPS;
		if (!good) {  /* it cannot run with these inputs: go on as if it did nothing */
			for (int i = calleeCount - 1; i >= 0; --i) mem[callee[i]] = calleeOld[i];
			while (undone > undoneBefore) wroteAt[undo[--undone].f] = 0;  /* nothing was written there: when it is read later, it is an input */
			state = before;
			cpu.regs = saved;
			calleeCount = spiedCount = 0;
			++stamp;  /* what it wrote is forgotten: the same places can be written again */
		}
	}
	if (!good) for (int i = 0; i < playing->pokes; ++i) if (playing->poke[i].kind == FILL && playing->poke[i].call == k && playing->poke[i].at >= sp) {
		const struct Poke* p = &playing->poke[i];
		int got = 0;  /* on another way through the function, the k-th call is another one, which does not know this place */
		for (int j = 0; j < count; ++j) got |= args[j] >= sp && args[j] <= p->at;
		if (!got) continue;
		for (u32 w = 0; w <= p->more; ++w) {
			u32 v = w ? mix(p->value, w) : p->value;
			for (int b = 0; b < 4; ++b) change(flat(p->at) + w * 4 + b, (u8) (v >> b * 8));
		}
		if (sources < 256) source[sources++] = *p;
	}
	endCall(count, args, top, more4);
	if (landed) {
		if (back == (RET | now->thumb)) { state = LOST; return; }
		put32(0); put32(0); put32((u32) cpu.cpsr.packed >> 28 | 1u << 20);
		putLeap(at(), old);
		go(at(), cpu.executionMode == MODE_THUMB);
		return;
	}
	if (!good) {
		failed = k + 1;
		for (int i = 0; i < count && k < 256; ++i) if (args[i] >= sp && args[i] < SP0 && unfilledCount < 256) { unfilled[unfilledCount].call = k; unfilled[unfilledCount++].to = args[i]; }
		u32 r = mix(playing->id, k + 1000);
		cpu.gprs[0] = r & 1 ? r >> 8 & 3 : r & 2 ? r >> 8 & 0xFF : r;
		cpu.gprs[1] = mix(r, 5);
	}
	for (int i = 0; i < playing->pokes; ++i) if (playing->poke[i].kind == GIVEN && playing->poke[i].at == (u32) k) cpu.gprs[0] = playing->poke[i].value;
	if (sources < 256) source[sources++] = (struct Poke) { GIVEN, 4, 0, k, cpu.gprs[0] };
	/* Nobody may use what a function leaves in r1, r2, r3 and r12, so they hold garbage, except where it is known that a caller looks at them (`gives`).
	 * One that the function did not touch still has what the caller had there. r1 only where no way through the function touches it, which `gives` says too: lift.rs, `steady`.
	 * r4 to r11 are as before. Only code that is written by hand breaks these rules. */
	for (int i = 1; i < 13; ++i) {
		int free = i < 4 || i == 12, given = good && f && f->gives >> i & 1;
		if (i == 1 && good && f && f->result > 4) continue;
		if (free && !given && (i == 1 || !good || (u32) cpu.gprs[i] != old[i])) cpu.gprs[i] = trash(i);
		if (i > 1 && (free ? given : (u32) cpu.gprs[i] != old[i] || (f && f->gives >> i & 1))) more |= 1u << i;
	}
	put32(cpu.gprs[0]);
	put32(loose || (f && (f->result > 4 || (good && f->gives & 2))) ? cpu.gprs[1] : 0);
	put32((u32) cpu.cpsr.packed >> 28 | more << 4);
	for (int i = 0; i < 13; ++i) if (more >> i & 1) put32(cpu.gprs[i]);
	go(back & ~1u, back & 1);
}

/* ---- One run ---- */

static u32 edgeRun[1 << 16], edgeList[4096], *codeRun, codeList[1 << 15]; /* the jumps and instructions of this run, each once */
static int edgeCount, codeCount;
static u8 head[1 << 19];    /* the first part of the record: the inputs */
static u32 headSize;
static u32 shape, trail;    /* which jumps this run made, and in which order */

static int inBody(u32 pc) {
	for (int i = 0; i < now->ranges; ++i) if (pc >= now->range[2 * i] && pc <= now->range[2 * i + 1]) return 1;
	return 0;
}

/* In the middle of a function that is not the tested one. */
static int inOther(u32 pc) {
	if (find(pc)) return 0;
	for (int k = 0; k < fnCount; ++k) for (int i = 0; i < fns[k].ranges; ++i) if (pc >= fns[k].range[2 * i] && pc <= fns[k].range[2 * i + 1]) return 1;
	return 0;
}

static u32 opcodeAt(u32 pc, int thumb) {
	u32 v = 0;
	if (inRom(pc)) memcpy(&v, rom + (pc & (MAX_ROM - 1)), thumb ? 2 : 4);
	else { int f = flat(pc); if (f >= 0) memcpy(&v, mem + f, thumb ? 2 : 4); }
	return v;
}

static void watchCompare(u32 pc) {
	if (compares == 256) return;
	u32 a, b;
	if (cpu.executionMode == MODE_THUMB) {
		u32 op = opcodeAt(pc, 1);
		if (op >> 11 == 5) { a = cpu.gprs[op >> 8 & 7]; b = op & 0xFF; }
		else if (op >> 6 == 0x10A) { a = cpu.gprs[op & 7]; b = cpu.gprs[op >> 3 & 7]; }
		else if (op >> 8 == 0x45) { a = cpu.gprs[(op & 7) | (op >> 4 & 8)]; b = cpu.gprs[op >> 3 & 15]; }
		else return;
	} else {
		u32 op = opcodeAt(pc, 0);
		if ((op & 0x0DF00000) != 0x01500000 || (!(op & 0x02000000) && op & 0xFF0)) return;
		int r = (op >> 8 & 15) * 2;
		a = cpu.gprs[op >> 16 & 15];
		b = op & 0x02000000 ? r ? (op & 0xFF) >> r | (op & 0xFF) << (32 - r) : op & 0xFF : (u32) cpu.gprs[op & 15];
	}
	compared[compares].a = a; compared[compares++].b = b;
}

/* A jump to other code that only jumps on: _call_via_r3, or a bridge from Thumb to ARM. */
static int isBridge(u32 pc, int hops) {
	if (!find(pc) && find(pc + 4) && (opcodeAt(pc, 1) & 0xFFFF) == 0x4778) return 1;  /* bx pc in front of an ARM function. Some games come here in ARM mode too: 0x02004778 does nothing then that matters */
	if (!isCode(pc) && !find(pc)) return 0;  /* data that only looks like it */
	u32 op = opcodeAt(pc, cpu.executionMode == MODE_THUMB);
	if (cpu.executionMode == MODE_THUMB) {
		if ((op & 0xF800) == 0x4800 && (opcodeAt(pc + 2, 1) & 0xFFFF) == (0x4700 | (op >> 8 & 7) << 3)) return 1;  /* ldr r4,[constant]; bx r4: some games call everything that is far away through these */
		return (op & 0xFF87) == 0x4700 && (op >> 3 & 15) != 14;
	}
	if ((op & 0xFFFF0000) == 0xE59F0000 && opcodeAt(pc + 4, 0) == (0xE12FFF10u | (op >> 12 & 15))) return 1;  /* ldr rN,[constant]; bx rN */
	if (hops && (op & 0xFFFFFFF0) == 0xE12FFF10 && (op & 15) != 14 && (op & 15) != 15) return 1;
	return op == 0xE12FFF1C || (op & 0xFFFFF000) == 0xE59FC000 || op >> 24 == 0xEA || (op & 0xFFFFF000) == 0xE51FF000;
}

/* A Thumb call to an ARM routine using `mov r12, pc; bx rN`: the return address is in r12 (== before), not lr. */
static int isIpCall(u32 before, int beforeThumb) {
	return beforeThumb && before >= 4 && (inRom(before - 4) || flat(before - 4) >= 0)
		&& (opcodeAt(before - 4, 1) & 0xFFFF) == 0x46FC
		&& (opcodeAt(before - 2, 1) & 0xFF87) == 0x4700;
}

/* A non-linking jump (e.g. a switch-table `mov pc, rN`, `bx rN`, or `b`) leaves the caller's old LR intact. */
static int isTailJump(u32 before, int beforeThumb) {
	if (!before || isIpCall(before, beforeThumb)) return 0;
	u32 at = before - (beforeThumb ? 2 : 4);
	if (!inRom(at) && flat(at) < 0) return 0;
	u32 op = opcodeAt(at, beforeThumb);
	if (beforeThumb) {
		return ((op & 0xFF87) == 0x4687 && (op >> 3 & 15) < 14)   /* mov pc, rN (not lr/pc) */
			|| ((op & 0xFF87) == 0x4700 && (op >> 3 & 15) < 14)   /* bx rN (not lr/pc) */
			|| (op & 0xF800) == 0xE000;                           /* b imm11 */
	}
	return (op & 0x0F000000) == 0x0A000000                        /* b */
		|| ((op & 0x0FFFFFF0) == 0x012FFF10 && (op & 15) < 14);   /* bx rN (not lr/pc) */
}

/* An ARM helper that returns to Thumb code via `add r12, r12, #1; bx r12`. */
static int isIpReturn(const struct Fn* f) {
	if (f->thumb || f->ranges < 1) return 0;
	u32 end = f->range[1] - 3;
	return end >= f->range[0] + 4
		&& (inRom(end) || flat(end) >= 0)
		&& opcodeAt(end - 4, 0) == 0xE28CC001u
		&& opcodeAt(end, 0) == 0xE12FFF1Cu;
}

/* An ARM interrupt dispatcher (IntrMain): reads SPSR, switches to System mode for the handler, then back to IRQ mode.
 * Returns the byte count of its initial `stmdb sp!, {...}` push (or 0 if not IntrMain). */
static u32 intrMainPush(const struct Fn* f) {
	if (f->thumb || f->ranges < 1) return 0;
	int spsr = 0, cpsr = 0;
	u32 pushed = 0;
	for (u32 a = f->range[0]; a + 3 <= f->range[1]; a += 4) {
		if (!inRom(a) && flat(a) < 0) return 0;
		u32 op = opcodeAt(a, 0);
		if (!pushed && (op & 0x0FFF0000) == 0x092D0000) {
			for (int i = 0; i < 16; ++i) if (op >> i & 1) pushed += 4;
		}
		if ((op & 0x0FFF0FFF) == 0x014F0000) spsr = 1;
		if ((op & 0x0FFFFFF0) == 0x0129F000) ++cpsr;
	}
	return spsr && cpsr >= 2 ? (pushed ? pushed : 28) : 0;
}

/* BITS says which parts that the function should not look at get a second kind of garbage: registers 0 to 12, the free stack, the stack above.
 * With PORT the registers that a function has to give back are 0, as in the Rust of lift.rs. */
enum { PORT = 1 << 15 };
static u32 above[ABOVE / 4];  /* what the caller of a captured state had on the stack. `loadEntry` fills it */

static void play(const struct Case* c, u32 bits) {
	static u8 real[DEEPEST + ABOVE], old[MAX_POKES][4];
	int stack = flat(SP0 - room);
	mem = flavour[c->flavour];
	playing = c;
	state = FINE; badTarget = 0; depth = given = failed = unfilledCount = waited = thrown = left = 0; seenAt = 0; faultAt = lostAt = lostMore = 0; lowest = calleeLow = SP0;
	undone = inputCount = ownCount = calleeCount = spiedCount = sources = compares = edgeCount = codeCount = callCount = 0;
	outSize = headSize = afterCall = 0;
	++run; ++stamp;
	memset(polled, 0, sizeof(polled)); memset(polledDeep, 0, sizeof(polledDeep));
	garbage = c->id; shape = trail = 0;
	memcpy(real, mem + stack, room + ABOVE);
	for (u32 i = 0; i < (room + ABOVE) / 4; ++i) {  /* numbered from SP0 - STACK, also when there is more room: gba.rs does the same */
		u32 v = mix(garbage, i - (room - STACK) / 4) ^ (0u - (bits >> (i * 4 < room ? 13 : 14) & 1));
		memcpy(mem + stack + i * 4, &v, 4);
	}
	if (c->flavour == 3 && oddly) memcpy(mem + flat(SP0), above, ABOVE);  /* a function that is jumped to can work on in the frame of the one before it */
	memset(&cpu.regs, 0, sizeof(cpu.regs));
	u32 intrPush = intrMainPush(now);
	cpu.cpsr.priv = intrPush ? MODE_IRQ : MODE_SYSTEM; cpu.privilegeMode = intrPush ? MODE_IRQ : MODE_SYSTEM;
	for (int i = 0; i < 13; ++i) cpu.gprs[i] = (mix(garbage, i + 5000) ^ (0u - (bits >> i & 1))) | 0x40000000u;
	if (bits & PORT) memset(&cpu.gprs[4], 0, 9 * 4);
	turned = bits & 0x7FFF ? 0xFFFFFFFFu : 0;
	for (int i = 0; i < c->pokes; ++i) if (c->poke[i].kind == MEM) {
		int f = flat(c->poke[i].at);
		memcpy(old[i], mem + f, 4);
		memcpy(mem + f, &c->poke[i].value, c->poke[i].size);
	}
	for (int i = 0; i < now->all; ++i) {
		const struct Slot* s = &now->slot[i];
		if (s->stack) memcpy(mem + flat(SP0 + s->at), &c->arg[i], 4); else cpu.gprs[s->at] = c->arg[i];
		source[sources++] = (struct Poke) { ARG, (u8) s->size, 0, i, c->arg[i] };
	}
	cpu.gprs[ARM_SP] = SP0;
	cpu.gprs[ARM_LR] = RET | now->thumb;
	if (isIpReturn(now)) cpu.gprs[12] = RET;
	if (intrPush) { cpu.bankedRegisters[BANK_NONE][0] = SP0 - intrPush; cpu.bankedRegisters[BANK_NONE][1] = RET; }
	u32 start[13];
	memcpy(start, cpu.gprs, sizeof(start));
	go(now->address, now->thumb);
	u32 steps = 0, before = 0, beforeThumb = 0, ended = 0, bridge = 0, bridgeThumb = 0, hops = 0;
	u32 open = 0;  /* where a `bl` inside this function has to come back to, and has not yet */
	u32 stub = 0;  /* where that `bl` went. A lone `bx rN` there calls through a pointer: `pointed` */
	int pointed = 0;
	struct ARMRegisterFile atBridge;
	while (state == FINE) {
		u32 pc = at(), lr = cpu.gprs[ARM_LR];
		u32 link = isIpCall(before, beforeThumb) && ((u32) cpu.gprs[12] & ~1u) == before ? before | 1u : lr;
		if (pc == open) open = 0;
		if (pc == RET) {
			u32 sp = cpu.gprs[ARM_SP], popped = 0;
			/* It gave back that frame too, with the return address in it. */
			if (oddly && c->flavour == 3 && sp > SP0 && sp <= SP0 + ABOVE && !(sp & 3)) memcpy(&popped, mem + flat(sp - 4), 4);
			if (sp != SP0 && (popped & ~1u) != RET) state = LOST;
			break;
		}
		if (left && !inBody(pc) && inOther(pc)) {
			put32(5); put32(cpu.gprs[ARM_SP]);
			putLeap(pc, start);
			putOwn();
			ended = 2;
			break;
		}
		if ((bridge || hops || pointed) && inBody(pc) && !find(pc)) { state = LOST; break; }  /* a random pointer into the middle of this function */
		if (before && pc == now->address && (cpu.executionMode == MODE_THUMB) != now->thumb) { state = LOST; break; }  /* a random pointer to itself, in the wrong mode: no program does that */
		if (!inBody(pc) || (before && ((link & ~1u) == before || pointed) && find(pc))) {  /* a helper can stand inside the function that calls it */
			if (isBridge(pc, hops)) {
				if (!bridge && find(pc)) { bridge = pc; bridgeThumb = cpu.executionMode == MODE_THUMB; atBridge = cpu.regs; }
				if (++hops > 64) { state = LOST; break; }  /* a jump to the address in a register, which is its own */
				step();
				continue;
			}
			if (hops && !bridge && isCode(pc) && !find(pc)) { state = LOST; break; }  /* a random pointer into the middle of code that jumps on */
			int viaBridge = hops > 0;
			hops = 0;
			if (bridge && !find(pc)) { cpu.regs = atBridge; go(bridge, bridgeThumb); }  /* its other end has no name: the bridge is the function */
			bridge = 0;
			/* `bl` to a `bx rN` of its own is a call through a pointer, not a tail jump: LR is not stale before the code there has run. */
			if (!viaBridge && (link & ~1u) != before && (link & ~1u) != open && isTailJump(before, beforeThumb)) {
				call(RET | now->thumb);  /* a computed or unconditional tail jump leaves a stale LR: treat it as a tail call */
				ended = 1;
				break;
			}
			if ((link & ~1u) != RET && !inBody(link & ~1u) && (link & ~1u) != before && find(pc) && find(link & ~1u) && (link & ~1u) != pc) {
				call(link);  /* start-up code: one function, and at its end the program itself, which never comes back */
				if (state == FINE) call(RET);
				ended = 1;
				break;
			}
			if ((link & ~1u) != RET && !inBody(link & ~1u)) {
				if (!before || (link & ~1u) != before || !find(pc)) { state = LOST; break; }
				call(link);  /* the compiler knew that this function never comes back: there is no code after the call */
				ended = 1;
				break;
			}
			call(link);
			pointed = 0;
			before = 0;
			beforeThumb = 0;
			if (cutAfter && callCount >= cutAfter && state == FINE) { ended = 1; break; }
			afterCall = outSize;
			continue;
		}
		if (++steps > ownSteps) {
			if (cutAfter && callCount && !ownCount && outSize == afterCall) { ended = 1; break; }  /* it did its work, and then it waits for ever */
			state = ENDLESS;
			break;
		}
		u32 e = mix(before, pc) & 0xFFFF, i = (pc - now->range[0]) >> 1 & 0xFFFFF;
		if (edgeRun[e] != run && edgeCount < 4096) { edgeRun[e] = run; edgeList[edgeCount++] = e; shape += mix(e, 9); }
		trail = mix(trail, e);
		if (codeRun[i] != run && codeCount < 1 << 15) { codeRun[i] = run; codeList[codeCount++] = i; }
		watchCompare(pc);
		beforeThumb = cpu.executionMode == MODE_THUMB;
		before = pc + (beforeThumb ? 2 : 4);
		step();
		pointed = pc == stub && isTailJump(before, beforeThumb) && !(beforeThumb && (opcodeAt(pc, 1) & 0xF800) == 0xE000) && !(!beforeThumb && (opcodeAt(pc, 0) & 0x0F000000) == 0x0A000000);
		stub = 0;
		if ((cpu.gprs[ARM_LR] & ~1u) == before && (u32) cpu.gprs[ARM_LR] != lr && at() != before) { open = before; stub = at(); }
	}
	if (state == FINE && ended != 2) { put32(ended ? 4 : 3); put32(!ended && now->result ? cpu.gprs[0] : 0); put32(!ended && now->result > 4 ? cpu.gprs[1] : 0); putOwn(); }
	if (state != FINE) stuckAt = at();
	if (callCount > mostCalls) mostCalls = callCount;
	for (int i = undone - 1; i >= 0; --i) mem[undo[i].f] = undo[i].old;
	if (state == FINE) {  /* memory is as it was at the start: write down what was read */
		u32 end = outSize;
		put32(0); put32(c->id); put32(lowest); put32(now->all);
		for (int i = 0; i < now->all; ++i) put32(c->arg[i]);
		putRanges(inputs, inputCount);
		headSize = outSize - end;
		if (headSize > sizeof(head)) tooMuch("the inputs of one run"); else memcpy(head, out + end, headSize);
		outSize = end;
		u32 whole = headSize - 4 + outSize;
		memcpy(head, &whole, 4);
	}
	for (int i = c->pokes - 1; i >= 0; --i) if (c->poke[i].kind == MEM) memcpy(mem + flat(c->poke[i].at), old[i], 4);
	memcpy(mem + stack, real, room + ABOVE);
}

/* ---- Looking for inputs that reach all of a function ---- */

static u32 pointer(void) {
	u32 low = base == 0x02000000 ? (romSize + 3) & ~3u : 0;
	return 0x02000000 + ((low + rnd() % (EWRAM - 0x2000 - low)) & ~3u);
}

static u32 number(void) {
	static const u32 GOOD[] = { 0, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 63, 64, 100, 127, 128, 255, 256, 0x7FFF, 0x8000, 0xFFFF, 0x7FFFFFFF, 0x80000000u, 0xFFFFFFFFu };
	u32 r = rnd() % 10;
	return r < 4 ? GOOD[rnd() % (sizeof(GOOD) / 4)] : r < 7 ? rnd() % 40 : r < 8 ? rnd() & 0xFFFF : rnd();
}

static void set(struct Case* c, const struct Poke* s, u32 v) {
	if (s->kind == ARG) { c->arg[s->at] = s->size < 4 ? v & ((1u << s->size * 8) - 1) : v; return; }
	int i = 0;
	while (i < c->pokes && !(c->poke[i].kind == s->kind && c->poke[i].at == s->at && c->poke[i].call == s->call)) ++i;
	if (i == MAX_POKES) return;
	if (i == c->pokes) ++c->pokes;
	c->poke[i] = *s;
	c->poke[i].value = v;
}

static u32 nextId;
static struct Case fresh(void) {
	struct Case c = { .id = ++nextId * 2654435761u, .flavour = rnd() % 3 };
	for (int i = 0; i < now->all; ++i) {
		u32 v = now->slot[i].pointer ? rnd() % 16 ? pointer() : 0 : rnd() % 12 ? number() : pointer();
		c.arg[i] = now->slot[i].size < 4 ? v & ((1u << now->slot[i].size * 8) - 1) : v;
	}
	return c;
}

struct Seed { struct Case c; int sources, compares; struct Poke source[96]; struct { u32 a, b; } compared[96]; };
static struct Seed seeds[256];
static int seedCount;

static struct Case mutant(const struct Seed* s) {
	struct Case c = s->c;
	c.id = ++nextId * 2654435761u;
	for (int n = 1 + rnd() % 3; n; --n) {
		int how = rnd() % 8;
		if (how < 4 && s->compares && s->sources) {  /* make two things equal that were compared, or just not */
			int k = rnd() % s->compares, swap = rnd() & 1, from = rnd() % s->sources;
			u32 a = swap ? s->compared[k].b : s->compared[k].a, b = swap ? s->compared[k].a : s->compared[k].b;
			b += rnd() % 4 ? 0 : rnd() % 3 - 1;
			for (int i = 0; i < s->sources; ++i) {
				const struct Poke* p = &s->source[(i + from) % s->sources];
				u32 mask = p->size < 4 ? (1u << p->size * 8) - 1 : 0xFFFFFFFFu;
				if ((p->value & mask) == (a & mask)) { set(&c, p, b); break; }
				if (a && p->value << 24 == a) { set(&c, p, b >> 24); break; }
				if (a && p->value << 16 == a) { set(&c, p, b >> 16); break; }
			}
		} else if (s->sources) {
			const struct Poke* p = &s->source[rnd() % s->sources];
			set(&c, p, how == 4 ? p->value ^ 1u << rnd() % (p->size * 8) : how == 5 ? p->value + rnd() % 9 - 4 : number());
		}
	}
	return c;
}

/* A number that is used as an address, but is none, gets the address of free memory. One that makes a loop run for ages gets small.
 * Loops that do several things at once need a size in steps of 4, 8 or 16, or they step over their end. */
static void playWell(struct Case* c) {
	play(c, 0);
	for (int n = 0; n < 24 && ((n < 12 && (state == FAULT || state == ENDLESS || state == BIG)) || (state == LOST && lostAt)); ++n) {
		if (state == LOST) {  /* a function that was called could not run, and its result is missing: any other will do */
			struct Poke p = { FILL, 4, (u8) lostBy, lostAt, 0, lostMore };
			set(c, &p, rnd() % 4 ? number() : pointer());
			play(c, 0);
			continue;
		}
		int best = -1;
		/* A global pointer can lead to a field well beyond the first page.
		 * Only try offsets that fit in the RAM left above a candidate base. */
		u32 low = base == 0x02000000 ? (romSize + 3) & ~3u : 0;
		if (low > EWRAM - 4) return;
		u32 distance = EWRAM - low - 4, equal = 0;
		if (state != FAULT) {
			if (n >= 8 || (state == BIG && lowest < SP0 - room)) return;
			u32 unit = 1u << (n + rnd() % 2) % 5;
			for (int i = 0; i < sources; ++i) {
				u32 v = source[i].value;
				if ((v > 40 || v % unit || rnd() % 4 == 0) && !inRom(v) && (flat(v) < 0 || source[i].size < 4)) {
					struct Poke p = source[i];
					set(c, &p, unit * (rnd() % 8));
				}
			}
			play(c, 0);
			continue;
		}
		/* A callback needs code, not a data buffer. Only mutate an input
		 * matching the failed branch, then re-execute the original jump. */
		if (badTarget) {
			for (int i = 0; i < sources; ++i) {
				if (source[i].size != 4 || (source[i].value & ~3u) != (faultAt & ~3u)) continue;
				if (!equal || rnd() % (equal + 1) == 0) best = i;
				++equal;
			}
			if (best < 0 || fnCount < 2) return;
			int start = rnd() % fnCount;
			struct Fn* candidate = NULL;
			for (int i = 0; i < fnCount && i < 32; ++i) {
				struct Fn* f = &fns[(start + i) % fnCount];
				if (isCode(f->address) && !inBody(f->address)) { candidate = f; break; }
			}
			if (!candidate) return;
			set(c, &source[best], candidate->address | candidate->thumb);
			play(c, 0);
			continue;
		}
		/* A pointer can refer to the end of a buffer or to an interior field. */
		for (int i = 0; i < sources; ++i) if (source[i].size == 4) {
			u32 forward = faultAt - source[i].value, backward = source[i].value - faultAt;
			u32 d = forward < backward ? forward : backward;
			if (d > distance) continue;
			equal = d < distance || best < 0 ? 1 : equal + 1;
			if (equal == 1 || rnd() % equal == 0) best = i;  /* many numbers are 0: any of them can be the address */
			distance = d;
		}
		if (best < 0) {  /* the address was calculated, with a number that is far too big */
			int some = 0;
			if (n >= 8) return;
			for (int i = 0; i < sources; ++i) if (source[i].size == 4 && source[i].value > 0x10000 && !inRom(source[i].value) && flat(source[i].value) < 0) {
				struct Poke p = source[i];
				set(c, &p, (1u << rnd() % 5) * (rnd() % 8));
				some = 1;
			}
			if (!some) return;
			play(c, 0);
			continue;
		}
		struct Poke p = source[best];
		u32 reserve = distance + 3 > 0x2000 ? distance + 3 : 0x2000;
		if (reserve >= EWRAM - low) reserve = distance + 3;
		u32 replacement = 0x02000000 + low + ((rnd() % (EWRAM - low - reserve)) & ~3u);
		if (faultAt - p.value > distance) replacement += (distance + 3) & ~3u;
		set(c, &p, replacement);
		play(c, 0);
	}
}

struct Record { u8* data; u32 size; };
static struct Record records[1 << 12];
static int recordCount;
static u8 *covered, edgeGood[1 << 16], edgeAny[1 << 16];

/* A way through the function, with inputs that take it. */
static struct Way { u32 shape; int kept; struct Seed s; } ways[256];
static int wayCount, wayRecords, plain, ends[5], unstable;
static u32 culprits, lastStuck, lastFault;
static size_t bytes;
static u64 known[1 << 14], trails[1 << 14];

static void plant(struct Seed* s, const struct Case* c) {
	s->c = *c;
	s->sources = sources < 96 ? sources : 96; s->compares = compares < 96 ? compares : 96;
	memcpy(s->source, source, s->sources * sizeof(source[0]));
	memcpy(s->compared, compared, s->compares * sizeof(compared[0]));
}

/* Is this run the same as FIRST? Arguments that FIRST marks as leftovers of a caller do not count. */
static int alike(const u8* first) {
	for (int k = 0; k < callCount; ++k) {
		u32 at4 = calls[k], n, mask;
		memcpy(&n, first + at4, 4); memcpy(&mask, first + at4 + 4, 4);
		if (n > 32) return 0;
		memcpy(out + at4 + 4, &mask, 4);
		for (u32 i = 0; i < n; ++i) if (!(mask >> i & 1)) memset(out + at4 + 8 + 4 * i, 0, 4);
	}
	return !memcmp(first, out, outSize);
}

/* The run is over and was fine. Is it worth a record? ALWAYS: when it is not the same as one from before. Returns 0 when it is the same. */
static int keep(const struct Case* one, int always) {
	static u8 first[sizeof(out)], firstHead[sizeof(head)];
	static u32 wasEdge[4096], wasCode[1 << 15], wasCalls[4096];
	static int wasInputs[sizeof(inputs) / sizeof(inputs[0])];
	u64 hash = 0xCBF29CE484222325ull;  /* the same inputs and results as before: nothing new to test. The number of the case does not count. */
	for (u32 i = 8; i < headSize; ++i) hash = (hash ^ head[i]) * 0x100000001B3ull;
	int spot = hash >> 50, news = 0, w = 0;
	for (int i = 0; i < edgeCount; ++i) news += !edgeGood[edgeList[i]];
	if (known[spot] == hash && !news) return 0;
	known[spot] = hash;
	u32 size = headSize + outSize, firstOut = outSize, firstHeadSize = headSize, myShape = shape, line = mix(trail, 3) & ((1 << 14) - 1);
	while (w < wayCount && ways[w].shape != myShape) ++w;
	int turn = trails[line] != trail + 1ull, wanted = news || always || w == wayCount || ways[w].kept < 6 || (turn && ways[w].kept < 40) || plain < KEEP;
	trails[line] = trail + 1ull;
	if (!news && (!wanted || size > 1 << 16 || wayRecords >= KEEP_ALL || bytes + size > 3 << 20)) return 1;
	struct Seed* fresh = w == wayCount && wayCount < 256 ? &ways[w].s : NULL;
	if (fresh) plant(fresh, one);
	memcpy(first, out, outSize); memcpy(firstHead, head, headSize);
	int jumps = edgeCount, codes = codeCount, firstCalls = callCount, firstInputs = inputCount;
	memcpy(wasEdge, edgeList, jumps * 4); memcpy(wasCode, codeList, codes * 4); memcpy(wasCalls, calls, firstCalls * 4);
	memcpy(wasInputs, inputs, firstInputs * sizeof(wasInputs[0]));
	/* Nothing may depend on what a caller left in other registers or on the stack. An argument that does was never meant to be passed. */
	play(one, 0x7FFF);
	int same = state == FINE && outSize == firstOut && callCount == firstCalls && !memcmp(calls, wasCalls, firstCalls * 4);  /* FIRST has its calls at the same places */
	for (int k = 0; same && k < callCount; ++k) {
		u32 at4 = calls[k], n, mask;
		memcpy(&n, first + at4, 4); memcpy(&mask, first + at4 + 4, 4);
		for (u32 i = 0; i < n; ++i) if (memcmp(first + at4 + 8 + 4 * i, out + at4 + 8 + 4 * i, 4)) {
			mask &= ~(1u << i);
			memset(first + at4 + 8 + 4 * i, 0, 4); memset(out + at4 + 8 + 4 * i, 0, 4);
		}
		memcpy(first + at4 + 4, &mask, 4); memcpy(out + at4 + 4, &mask, 4);
	}
	if ((!same || memcmp(first, out, firstOut)) && !loose) {
		if (++unstable <= 20) for (int bit = 0; bit < 15; ++bit) {
			play(one, 1u << bit);
			if (state != FINE || outSize != firstOut || callCount != firstCalls || memcmp(calls, wasCalls, firstCalls * 4) || !alike(first)) culprits |= 1u << bit;
		}
		return 1;
	}
	/* Both kinds of garbage can lead to the same by chance, and what the port has there does not: an index past the end of a list on the stack finds the saved registers. */
	if (!loose) {
		play(one, PORT);
		if (state != FINE || outSize != firstOut || callCount != firstCalls || memcmp(calls, wasCalls, firstCalls * 4) || !alike(first)) { ++unstable; return 1; }
		if (inputCount != firstInputs) { ++unstable; return 1; }
		if (memcmp(wasInputs, inputs, inputCount * sizeof(inputs[0]))) {
			qsort(wasInputs, firstInputs, sizeof(wasInputs[0]), byInt);
			qsort(inputs, inputCount, sizeof(inputs[0]), byInt);
			if (memcmp(wasInputs, inputs, inputCount * sizeof(inputs[0]))) { ++unstable; return 1; }
		}
	}
	for (int i = 0; i < jumps; ++i) edgeGood[wasEdge[i]] = 1;
	for (int i = 0; i < codes; ++i) covered[wasCode[i]] = 1;
	if (recordCount == sizeof(records) / sizeof(records[0])) return 1;
	if (fresh) { ways[w].shape = myShape; ways[w].kept = 0; ++wayCount; }
	if (w < wayCount) ++ways[w].kept;
	if (!news) { ++wayRecords; ++plain; }
	u8* data = malloc(size);
	if (!data) fail("out of memory", "");
	memcpy(data, firstHead, firstHeadSize); memcpy(data + firstHeadSize, first, firstOut);
	records[recordCount++] = (struct Record) { data, size };
	bytes += size;
	return 1;
}

/* Take the same way again, but with other values wherever they do not decide about it. A port that treats such a value wrongly shows only then. */
static void varyValues(const struct Way* way) {
	static struct Seed s;
	static const int SHARE[] = { 1, 2, 2, 3, 4, 4, 6, 8, 8, 12, 16, 24, 32 };
	struct Case last = way->s.c;
	int changed = 0;
	s = way->s;
	for (int n = 0; n < (int) (sizeof(SHARE) / sizeof(SHARE[0])); ++n) {
		struct Case c = s.c;
		c.id = ++nextId * 2654435761u;
		for (int i = 0; i < s.sources; ++i) if (rnd() % SHARE[n] == 0) {
			u32 v = s.source[i].value;
			int address = s.source[i].size == 4 && (v >> 24) && (flat(v) >= 0 || inRom(v));
			if (address && rnd() % 4) continue;
			set(&c, &s.source[i], address ? pointer() : rnd() % 3 ? rnd() : number());
		}
		play(&c, 0);
		if (state == FINE && shape == way->shape) { plant(&s, &c); last = c; changed = 1; }
	}
	if (!changed) return;
	play(&last, 0);
	if (state == FINE) keep(&last, 1);
}

/* Replay entry memory as an additional seed. Keep the isolated return,
 * stack sentinel and stability perturbations used by every other case. */
static u32 entry[22];
static int captured;
/* Is there a call right before this address in the cartridge? */
static int isReturn(u32 a) {
	u32 at = a & ~1u;
	if (!inRom(at - 4) || !inRom(at)) return 0;
	if (a & 1) return (opcodeAt(at - 4, 1) & 0xF800) == 0xF000 && (opcodeAt(at - 2, 1) & 0xF800) == 0xF800;
	return !(at & 3) && (opcodeAt(at - 4, 0) & 0x0F000000) == 0x0B000000;
}

static void loadEntry(const char* prefix) {
    captured=0;
    char path[4096];
    if (snprintf(path,sizeof(path),"%s.entry.bin",prefix)>=(int)sizeof(path)) return;
    FILE* f=fopen(path,"rb");
    if (!f) return;
    for (int n=0;n<32 && fread(entry,1,sizeof(entry),f)==sizeof(entry);++n) {
        if(entry[0]!=0x31453252 || entry[3]>0x1000000) break;
        if(entry[1]==(now->address|now->thumb)) {
            memset(flavour[3],0,FLAT);
            captured=fread(flavour[3],1,SAVE_AT,f)==SAVE_AT;
            for (int i = 0; i < ABOVE / 4; ++i) {
                int from = flat(entry[17] + i * 4);
                above[i] = 0;
                if (from < 0 || from > IO_AT - 4) continue;
                memcpy(&above[i], flavour[3] + from, 4);
                if (isReturn(above[i])) above[i] = RET | (above[i] & 1);
            }
            break;
        }
        if(fseek(f,SAVE_AT+entry[3],SEEK_CUR)) break;
    }
    fclose(f);
}
/* A rare selector can be missed even after thousands of mutations. Change
 * one input at a time, preserving the other conditions of a known path.
 * Only keep new paths, with the usual stability and replay checks. */
static void exploreSelectors(void) {
    if (!wayCount) return;
    int step = now->thumb ? 2 : 4;
    int missing = 0;
    for (int r = 0; r < now->ranges && !missing; ++r)
        for (u32 a = now->range[2*r]; a <= now->range[2*r+1]; a += step)
            if (!covered[((a - now->range[0]) >> 1) & 0xFFFFF]) { missing = 1; break; }
    if (!missing) return;
    double began = worked();
    int tries = 0;
    for (int w = 0; w < wayCount; ++w) {
        const struct Seed* s = &ways[w].s;
        for (u32 value = 0; value <= 16; ++value) {
            for (int i = 0; i < s->sources; ++i) {
                const struct Poke* p = &s->source[i];
                if (p->value == value || p->kind == GIVEN) continue;
                if (++tries > 1024 || worked() - began > 0.25) return;
                struct Case c = s->c;
                c.id = ++nextId * 2654435761u;
                set(&c, p, value);
                play(&c, 0);
                if (state != FINE) continue;
                for (int j = 0; j < codeCount; ++j) {
                    if (!covered[codeList[j]]) { keep(&c, 1); break; }
                }
            }
        }
    }
}

static int tryOut(int runs) {
	int twice = 0, done = 0;
	double began = worked();
	memset(edgeGood, 0, sizeof(edgeGood)); memset(edgeAny, 0, sizeof(edgeAny)); memset(known, 0, sizeof(known)); memset(trails, 0, sizeof(trails));
	memset(covered, 0, 1 << 20); memset(ends, 0, sizeof(ends));
	seedCount = recordCount = wayCount = wayRecords = plain = unstable = 0;
	culprits = lastStuck = lastFault = 0;
	int dominant = FAULT;
	bytes = 0;
	seed = 0x9E3779B97F4A7C15ull ^ (u64) now->address * 0x2545F4914F6CDD1Dull;
	nextId = 0;
	for (; done < runs && twice < 400 && worked() - began < 6; ++done) {
		struct Case one = !seedCount || rnd() % 4 == 0 ? fresh() : mutant(&seeds[rnd() % 3 ? rnd() % seedCount : seedCount - 1 - rnd() % (seedCount < 8 ? seedCount : 8)]);
        if (captured && done==0) {
            one.flavour=3;
            for(int i=0;i<now->all;++i){
                const struct Slot* s=&now->slot[i];
                u32 value=0;
                if(s->stack) {
                    int from=flat(entry[17]+s->at);
                    if(from<0 || from>IO_AT-4) continue;
                    memcpy(&value,flavour[3]+from,4);
                } else if((unsigned)s->at<13) value=entry[4+s->at]; else continue;
                one.arg[i]=s->size<4 ? value & ((1u<<(8*s->size))-1) : value;
            }
        } else if (done-captured < now->samples) {
			one.flavour = 0;
			for (int i = 0; i < now->all; ++i) {
				const struct Slot* s = &now->slot[i];
				if (s->stack || (unsigned)s->at >= 13) continue;
				u32 value = now->regs[done-captured][s->at];
				one.arg[i] = s->size < 4 ? value & ((1u << (8 * s->size)) - 1) : value;
			}
		}
		playWell(&one);
		++ends[state];
		/* Match the first most frequent failure selected by the report. */
		if (state != FINE && (ends[state] > ends[dominant] || (ends[state] == ends[dominant] && state <= dominant))) {
			dominant = state; lastStuck = stuckAt; lastFault = state == FAULT ? faultAt : 0;
		}
		if (state == BIG && lowest < SP0 - room && room < deepest) return -1;
		int news = 0;
		for (int i = 0; i < edgeCount; ++i) if (!edgeAny[edgeList[i]]) { edgeAny[edgeList[i]] = 1; ++news; }
		if ((news || (state == FINE && rnd() % 64 == 0)) && seedCount < 256) plant(&seeds[seedCount++], &one);
		if (state == FINE) twice = keep(&one, 0) ? 0 : twice + 1;
	}
	wayRecords = 0;
	began = worked();
	for (int round = 0; round < (wayCount < 8 ? 16 : 8); ++round)
		for (int w = 0; w < wayCount && worked() - began < 4; ++w) varyValues(&ways[w]);
	exploreSelectors();
	return done;
}

static void forget(void) {
	for (int i = 0; i < recordCount; ++i) free(records[i].data);
	recordCount = 0;
}

static u32 copies[16][2];  /* code that the program copies to RAM: address and end */
static int copyCount;

/* The garbage on the stack stays above this code, which the tested function needs. The first STACK bytes are always there. */
static void keepClear(u32 first, u32 end) {
	if (first < SP0 - STACK && end <= SP0 - STACK && end > SP0 - deepest) deepest = (SP0 - end) & ~3u;
}

/* Its own code, and all that was copied with it: its constants can stand behind other functions. */
static void keepOwn(void) {
	deepest = DEEPEST;
	for (int r = 0; r < now->ranges; ++r) keepClear(now->range[2 * r], now->range[2 * r + 1] + 1);
	for (int i = 0; i < copyCount; ++i) if (now->address >= copies[i][0] && now->address < copies[i][1]) keepClear(copies[i][0], copies[i][1]);
}

static void learn(const char* folder, int runs) {
	int done, firstEnds[5], firstUnstable = 0;
	u32 total = 0, firstCulprits = 0, firstStuck = 0, firstFault = 0;
	for (int i = 0; i < fnCount; ++i) fns[i].slow = 0;  /* what was slow for the function before this one can be quick here: the result must not depend on the order */
	mostCalls = 0;
	keepOwn();
	for (int level = 0; level < 3; ++level) {  /* first with strict rules */
		oddly = level > 0; loose = level > 1;
		room = STACK; cutAfter = 0; full = "";
		while ((done = tryOut(runs)) < 0) { forget(); room = room == STACK ? 0x1400 : room == 0x1400 ? 0x2800 : DEEPEST; if (room > deepest) room = deepest; full = ""; }
		/* It never comes back, or does too much for one record, as the main function of a program does: compare what it does up to a number of calls. */
		for (int most = 200; most > 4 && !recordCount && !unstable && ends[ENDLESS] + ends[BIG]; most /= 6) {
			if (!mostCalls) break;  /* it calls nothing: every turn would be the same again */
			int before[5];
			memcpy(before, ends, sizeof(ends));
			cutAfter = most;
			done = tryOut(runs);
			if (done < 0) done = 0;
			if (!recordCount) memcpy(ends, before, sizeof(ends));
		}
		if (!recordCount && !unstable && ends[ENDLESS] && !mostCalls) {
			int before[5];
			memcpy(before, ends, sizeof(ends));
			ownSteps = LONG_STEPS;
			done = tryOut(runs);
			ownSteps = OWN_STEPS;
			if (done < 0) { forget(); done = 0; }
			if (!recordCount) memcpy(ends, before, sizeof(ends));
		}
		if (!level) { memcpy(firstEnds, ends, sizeof(ends)); firstUnstable = unstable; firstCulprits = culprits; firstStuck = lastStuck; firstFault = lastFault; }
		if (recordCount || runs < 1000) break;  /* few runs: only a first look, which wants to know what is missing */
	}
	int isLoose = loose == 1 && recordCount;
	loose = oddly = 0;
	if (!recordCount) { memcpy(ends, firstEnds, sizeof(ends)); unstable = firstUnstable; culprits = firstCulprits; lastStuck = firstStuck; lastFault = firstFault; }
	char path[1024];
	snprintf(path, sizeof(path), "%s/%08x.rec", folder, now->address);
	FILE* f = fopen(path, "wb");
	if (!f) fail("cannot write", path);
	u32 count = recordCount;
	fwrite(isLoose ? "ROM2" : "ROM1", 1, 4, f); fwrite(&count, 4, 1, f);
	for (int i = 0; i < recordCount; ++i) { fwrite(records[i].data, 1, records[i].size, f); free(records[i].data); }
	if (ferror(f) || fclose(f)) fail("cannot write", path);
	int size = now->thumb ? 1 : 2, reached = 0;
	char left[600] = "";
	int at4 = 0;
	for (int r = 0; r < now->ranges; ++r) for (u32 a = now->range[2 * r]; a <= now->range[2 * r + 1]; a += size * 2) {
		++total;
		int hit = covered[(a - now->range[0]) >> 1 & 0xFFFFF];
		reached += hit;
		if (!hit && at4 < 560 && (a == now->range[2 * r] || covered[(a - now->range[0] - size * 2) >> 1 & 0xFFFFF])) at4 += snprintf(left + at4, sizeof(left) - at4, "%s%08x", at4 ? "," : "", a);
	}
	printf("%08x\t%d\t%d\t%u\t%d\t%d,%d,%d,%d,%d\t%d\t%x\t%s\t%08x %08x\t%s\n", now->address, recordCount, reached, total, done, ends[FINE], ends[FAULT], ends[ENDLESS], ends[LOST], ends[BIG], unstable, culprits, left, lastStuck, lastFault, full);
	fflush(stdout);
}

/* ---- Files ---- */

static size_t readAll(const char* path, u8* to, size_t limit) {
	FILE* f = fopen(path, "rb");
	if (!f) fail("cannot open", path);
	size_t n = fread(to, 1, limit, f);
	fclose(f);
	return n;
}

/* One line for each function: address, T or A, 1 when it is to be tested, first-last addresses of its code, its arguments (r0:4, s8:2, * for a pointer),
 * the size of its result, one bit for each register that it gives something in against the usual rules, and one for each that it takes something in. A minus sign stands for nothing. */
static void readFunctions(const char* path) {
	static char line[1 << 16];
	FILE* f = fopen(path, "r");
	if (!f) fail("cannot open", path);
	while (fgets(line, sizeof(line), f)) {
		if (!(fnCount & 1023) && !(fns = realloc(fns, (fnCount + 1024) * sizeof(*fns)))) fail("out of memory", "");
		struct Fn* n = &fns[fnCount++];
		memset(n, 0, sizeof(*n));
		char* part[8];
		int parts = 0;
		for (char* p = strtok(line, "\t\r\n"); p && parts < 8; p = strtok(NULL, "\t\r\n")) part[parts++] = p;
		if (parts != 8) fail("a line is wrong in", path);
		n->address = strtoul(part[0], NULL, 16); n->thumb = part[1][0] == 'T'; n->wanted = part[2][0] == '1'; n->result = atoi(part[5]); n->gives = strtoul(part[6], NULL, 16);
		for (char* p = part[3]; *p;) {
			n->range = realloc(n->range, (n->ranges + 1) * 8);
			n->range[2 * n->ranges] = strtoul(p, &p, 16);
			n->range[2 * n->ranges++ + 1] = strtoul(p + 1, &p, 16);
			p += *p == ',';
		}
		for (char* p = part[4]; *p && *p != '-' && n->slots < 20;) {
			struct Slot* s = &n->slot[n->slots++];
			s->stack = *p == 's';
			s->at = strtol(p + 1, &p, 10);
			s->size = strtol(p + 1, &p, 10);
			s->pointer = *p == '*';
			p += s->pointer;
			p += *p == ',';
			if (s->stack ? (u32) s->at + 4 > ABOVE : s->at > 12) fail("an argument is in a strange place in", path);
		}
		n->all = n->slots;
		for (int r = 4; r < 12 && n->all < 20; ++r) if (strtoul(part[7], NULL, 16) >> r & 1) n->slot[n->all++] = (struct Slot) { 0, r, 4, 0 };
		if (fnCount > 1 && fns[fnCount - 2].address >= n->address) fail("the functions are not in order in", path);
	}
	fclose(f);
}

/* These are test inputs only. All the normal stability and comparison checks apply. */
static void samples(const char* prefix) {
	char path[4096], line[512];
	if (snprintf(path, sizeof(path), "%s.entries.tsv", prefix) >= (int)sizeof(path)) return;
	FILE* f = fopen(path, "r");
	if (!f) return;
	while (fgets(line, sizeof(line), f)) {
		char* p;
		u32 key = strtoul(line, &p, 16);
		struct Fn* fn = find(key & ~1u);
		if (!fn || !fn->wanted || fn->thumb != (int)(key & 1) || fn->samples >= 4) continue;
		int r = 0;
		for (; r < 13; ++r) {
			char* before = p;
			fn->regs[fn->samples][r] = strtoul(p, &p, 16);
			if (before == p) break;
		}
		if (r == 13) {
			int i = 0;
			while (i < fn->samples && memcmp(fn->regs[i], fn->regs[fn->samples], sizeof(fn->regs[0]))) ++i;
			if (i == fn->samples) ++fn->samples;
		}
	}
	fclose(f);
}

int main(int argc, char** argv) {
	if (argc < 6) fail("ROM BASE FUNCTIONS OUT RUNS [SNAPSHOT [FROM,TO,BYTES ...]]", "");
	int snapshot = argc > 6 && strcmp(argv[6], "-");
	base = strtoul(argv[2], NULL, 16);
#ifdef NDS
	u32 whole = (u32) readAll(argv[1], rom, MAX_ROM);
	for (u32 from = 0; from + 8 <= whole; ++partCount) {
		u32 size;
		if (partCount == 16) fail("too many parts in", argv[1]);
		memcpy(parts[partCount], rom + from, 8);
		size = parts[partCount][1];
		int f = flat(parts[partCount][0]);
		if (size > whole - from - 8 || f < 0 || f + size > IO_AT || (f < EWRAM && f + size > EWRAM - 0x10000)) fail("a part does not fit in", argv[1]);
		for (int i = 0; i < 3; ++i) memcpy(flavour[i] + f, rom + from + 8, size);
		if (f < EWRAM && f + size > romSize) romSize = f + size;  /* the memory behind it is free */
		from += 8 + ((size + 3) & ~3u);
	}
	base = 0x02000000;
	snapshot = 0;
#else
	romSize = (u32) readAll(argv[1], rom, base == 0x02000000 ? EWRAM : MAX_ROM);
#endif
	readFunctions(argv[3]);
	if (snapshot) samples(argv[6]);
	for (int i = 0; i < FLAT; ++i) {
		u32 r = rnd();
#ifdef NDS
		if (isCode(unflat(i))) continue;
#endif
		flavour[1][i] = r & 0x30000 ? 0 : r >> 8 & 7;
		flavour[2][i] = (u8) r;
	}
	static const struct { const char* name; int at, size; } AREAS[] = { { "ewram", 0, EWRAM }, { "iwram", EWRAM, IWRAM }, { "io", IO_AT, 0x400 }, { "palette", PAL_AT, 0x400 }, { "vram", VRAM_AT, 0x18000 }, { "oam", OAM_AT, 0x400 } };
	for (int i = 0; snapshot && i < 6; ++i) {
		char path[1024];
		snprintf(path, sizeof(path), "%s.%s.bin", argv[6], AREAS[i].name);
		readAll(path, flavour[0] + AREAS[i].at, AREAS[i].size);
	}
#ifndef NDS
	if (base == 0x02000000) {  /* a program from the link cable is in RAM */
		for (int i = snapshot; i < 3; ++i) memcpy(flavour[i], rom, romSize);
	}
#endif
	for (int k = 7; k < argc; ++k) {
		char* p = argv[k];
		u32 from = strtoul(p, &p, 16), to = strtoul(p + 1, &p, 16), size = strtoul(p + 1, &p, 16);
		int f = flat(to);
		if (f < 0 || size > IO_AT || f + size > IO_AT || !inRom(from) || (from & (MAX_ROM - 1)) + size > romSize) fail("this copy does not fit:", argv[k]);
		if (copyCount < 16) { copies[copyCount][0] = to; copies[copyCount++][1] = to + size; }
		for (int i = snapshot; i < 3; ++i) memcpy(flavour[i] + f, rom + (from & (MAX_ROM - 1)), size);
	}
	codeRun = calloc(1 << 20, 4); covered = calloc(1 << 20, 1);
	cpu.memory = (struct ARMMemory) { .load32 = load32, .load16 = load16, .load8 = load8, .store32 = store32, .store16 = store16, .store8 = store8,
		.loadMultiple = loadMany, .storeMultiple = storeMany, .stall = stall, .setActiveRegion = region };
	cpu.irqh = (struct ARMInterruptHandler) { .reset = nop, .processEvents = nop, .swi16 = swi, .swi32 = swi32, .hitIllegal = illegal, .bkpt16 = stop, .bkpt32 = stop, .readCPSR = nop, .hitStub = illegal };
	for (int i = 0; i < fnCount; ++i) if (fns[i].wanted) {
		now = &fns[i];
#ifdef NDS
		ownEnd = now->address;
		for (int r = 0; r < now->ranges; ++r) if (now->range[2 * r + 1] >= ownEnd) ownEnd = now->range[2 * r + 1] + 1;
		ownEnd += 0x400;
		if (i + 1 < fnCount && fns[i + 1].address < ownEnd) ownEnd = fns[i + 1].address;
#endif
		if(snapshot) loadEntry(argv[6]);
		learn(argv[4], atoi(argv[5]));
	}
	return 0;
}
