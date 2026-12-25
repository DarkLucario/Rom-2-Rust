/* --watch: follows the data of the ROM through the running game. Every byte in the console's memory remembers which part of the ROM it was made from, so that the data can be
 * told apart by what the game does with it. It is a good guess and no proof: a value counts as made from what was read last. The game itself runs as always. */
#include <mgba/internal/arm/arm.h>
#include <mgba/internal/arm/isa-inlines.h>
#include <mgba/internal/gba/dma.h>
#include <mgba/internal/gba/io.h>
#include <mgba/internal/gba/memory.h>

enum { W_READ = 1, W_TILES = 2, W_MAP = 4, W_SPRITES = 8, W_COLOURS = 16, W_SOUND = 32, W_PLACES = 64, W_HARDWARE = 128, W_MEMORY = 256, W_COPIED = 512 };

static struct ARMMemory plain; /* mGBA's own functions */
static struct GBA* watched;
static uint16_t* uses;     /* one for each word of the ROM */
static uint32_t* readers;  /* the instruction that read it first */
static size_t romWords;
static uint32_t fromWork[0x40000], fromFast[0x8000], fromVideo[0x18000]; /* the ROM address that each byte was made from */
static struct { uint32_t rom, ram; int age; } last[2]; /* what the processor and the copying hardware read last */

/* --try: what one call of a function read and wrote */
#define PLACE 0x02000000
static bool trying;
static uint32_t readLow, readHigh, wroteLow, wroteHigh, wroteBytes, wroteElsewhere;
static uint8_t wrote[0x40000];

static uint32_t* origin(uint32_t a) {
	switch (a >> 24) {
	case 2: return &fromWork[a & 0x3FFFF];
	case 3: return &fromFast[a & 0x7FFF];
	case 6: return &fromVideo[(a & 0x1FFFF) >= 0x18000 ? (a & 0x1FFFF) - 0x8000 : a & 0x1FFFF];
	}
	return NULL;
}

/* The register that the running instruction takes the address from, when that is sp or pc. Otherwise 0. */
static int through(struct ARMCore* cpu) {
	if (!cpu->memory.activeRegion) {
		return 0;
	}
	uint32_t pc = cpu->gprs[ARM_PC], mask = cpu->memory.activeMask;
	if (cpu->executionMode == MODE_THUMB) {
		uint16_t op = ((const uint16_t*) cpu->memory.activeRegion)[((pc - 4) & mask) >> 1];
		return (op & 0xF000) == 0x9000 || (op & 0xF600) == 0xB400 ? ARM_SP : (op & 0xF800) == 0x4800 ? ARM_PC : 0; /* ldr and str with sp, push and pop; ldr with pc */
	}
	int base = cpu->memory.activeRegion[((pc - 8) & mask) >> 2] >> 16 & 15;
	return base == ARM_SP || base == ARM_PC ? base : 0;
}

/* Registers that a function puts aside and takes back say nothing about the data. A buffer that happens to lie on the stack does, so the instruction decides. */
static bool onStack(struct ARMCore* cpu, uint32_t a) {
	return a >> 24 == 3 && through(cpu) == ARM_SP;
}

static void sawRead(struct ARMCore* cpu, uint32_t a, unsigned bytes) {
	bool copy = watched->performingDMA;
	int who = copy;
	if (a >> 24 >= 8 && a >> 24 < 14) {
		uint32_t pc = cpu->gprs[ARM_PC], at = a & 0x1FFFFFF;
		if (!copy && through(cpu) == ARM_PC) { /* a number that belongs to the code */
			return;
		}
		if (trying) {
			readLow = a < readLow ? a : readLow;
			readHigh = a + bytes > readHigh ? a + bytes : readHigh;
			return;
		}
		for (unsigned i = 0; i < bytes; i += 4) {
			size_t w = (at + i) >> 2;
			if (w < romWords) {
				uses[w] |= W_READ | (copy ? W_COPIED : 0);
				if (!readers[w]) {
					readers[w] = copy ? 1 : pc;
				}
			}
		}
		last[who].rom = 0x08000000 | at;
		last[who].age = 0;
	} else if (copy || !onStack(cpu, a)) {
		uint32_t* o = origin(a);
		last[who].ram = o ? *o : 0;
		++last[who].age;
		if (copy) {
			last[who].rom = 0;
		}
	}
}

static void sawWrite(struct ARMCore* cpu, uint32_t a, unsigned bytes) {
	bool copy = watched->performingDMA;
	int who = copy;
	if (!copy && onStack(cpu, a)) {
		return;
	}
	if (trying) {
		if (a >> 24 != 2) {
			wroteElsewhere += !copy;
			return;
		}
		for (unsigned i = 0; i < bytes; ++i) {
			uint32_t at = (a + i) & 0x3FFFF;
			wroteBytes += !wrote[at];
			wrote[at] = 1;
			wroteLow = at < wroteLow ? at : wroteLow;
			wroteHigh = at + 1 > wroteHigh ? at + 1 : wroteHigh;
		}
		return;
	}
	uint32_t rom = last[who].rom && last[who].age < 8 ? last[who].rom : last[who].ram;
	uint32_t* o = origin(a);
	for (unsigned i = 0; o && i < bytes; ++i) {
		o[i] = rom;
	}
	size_t w = (rom & 0x1FFFFFF) >> 2;
	if (!rom || w >= romWords) {
		return;
	}
	switch (a >> 24) {
	case 2: case 3: uses[w] |= W_MEMORY; break;
	case 4: uses[w] |= (a & 0xFFFFFF) >= 0x60 && (a & 0xFFFFFF) < 0xA8 ? W_SOUND : W_HARDWARE; break;
	case 5: uses[w] |= W_COLOURS; break;
	case 7: uses[w] |= W_PLACES; break;
	}
}

static uint32_t wLoad32(struct ARMCore* cpu, uint32_t a, int* c) { sawRead(cpu, a, 4); return plain.load32(cpu, a, c); }
static uint32_t wLoad16(struct ARMCore* cpu, uint32_t a, int* c) { sawRead(cpu, a, 2); return plain.load16(cpu, a, c); }
static uint32_t wLoad8(struct ARMCore* cpu, uint32_t a, int* c) { sawRead(cpu, a, 1); return plain.load8(cpu, a, c); }
static void wStore32(struct ARMCore* cpu, uint32_t a, int32_t v, int* c) { sawWrite(cpu, a & ~3u, 4); plain.store32(cpu, a, v, c); }
static void wStore16(struct ARMCore* cpu, uint32_t a, int16_t v, int* c) { sawWrite(cpu, a & ~1u, 2); plain.store16(cpu, a, v, c); }
static void wStore8(struct ARMCore* cpu, uint32_t a, int8_t v, int* c) { sawWrite(cpu, a, 1); plain.store8(cpu, a, v, c); }

static uint32_t several[16]; /* where each register of a block copy came from */
static uint32_t first(uint32_t a, int mask, enum LSMDirection d) {
	int n = 0;
	for (int i = 0; i < 16; ++i) {
		n += mask >> i & 1;
	}
	return d == LSM_IA ? a : d == LSM_IB ? a + 4 : d == LSM_DA ? a - n * 4 + 4 : a - n * 4;
}

static uint32_t wLoadMultiple(struct ARMCore* cpu, uint32_t a, int mask, enum LSMDirection d, int* c) {
	uint32_t at = first(a, mask, d) & ~3u;
	if (!onStack(cpu, at)) {
		for (int i = 0; i < 16; ++i) {
			if (mask >> i & 1) {
				sawRead(cpu, at, 4);
				several[i] = last[0].rom && !last[0].age ? last[0].rom : last[0].ram;
				at += 4;
			}
		}
	}
	return plain.loadMultiple(cpu, a, mask, d, c);
}

static uint32_t wStoreMultiple(struct ARMCore* cpu, uint32_t a, int mask, enum LSMDirection d, int* c) {
	uint32_t at = first(a, mask, d) & ~3u;
	if (!onStack(cpu, at)) {
		uint32_t rom = last[0].rom;
		int age = last[0].age;
		for (int i = 0; i < 16; ++i) {
			if (mask >> i & 1) {
				last[0].rom = several[i];
				last[0].age = 0;
				sawWrite(cpu, at, 4);
				at += 4;
			}
		}
		last[0].rom = rom;
		last[0].age = age;
	}
	return plain.storeMultiple(cpu, a, mask, d, c);
}

static void watchStart(struct mCore* core) {
	watched = core->board;
	romWords = watched->memory.romSize / 4;
	uses = memory(NULL, romWords * sizeof(*uses));
	readers = memory(NULL, romWords * sizeof(*readers));
	memset(uses, 0, romWords * sizeof(*uses));
	memset(readers, 0, romWords * sizeof(*readers));
	struct ARMMemory* m = &watched->cpu->memory;
	plain = *m;
	m->load32 = wLoad32, m->load16 = wLoad16, m->load8 = wLoad8, m->loadMultiple = wLoadMultiple;
	m->store32 = wStore32, m->store16 = wStore16, m->store8 = wStore8, m->storeMultiple = wStoreMultiple;
}

/* The video memory has to be looked at when it is shown: only then is it known which part holds tiles and which part says where they go. */
static void watchFrame(void) {
	const uint16_t* io = watched->memory.io;
	unsigned mode = io[0] & 7;
	static uint8_t map[0x10000 / 0x800];
	memset(map, 0, sizeof(map));
	if (io[0] & 0x80) {
		return;
	}
	for (int bg = 0; bg < 4 && mode < 3; ++bg) {
		if (io[0] >> (8 + bg) & 1) {
			uint16_t control = io[4 + bg];
			unsigned size = control >> 14, turned = (mode == 1 && bg == 2) || mode == 2;
			unsigned blocks = turned ? (size == 3 ? 8 : size == 2 ? 2 : 1) : size == 3 ? 4 : size ? 2 : 1;
			for (unsigned i = 0; i < blocks; ++i) {
				map[((control >> 8 & 31) + i) & 31] = 1;
			}
		}
	}
	unsigned sprites = mode < 3 ? 0x10000 : 0x14000;
	for (unsigned a = 0; a < 0x18000; a += 2) {
		uint32_t rom = fromVideo[a];
		size_t w = (rom & 0x1FFFFFF) >> 2;
		if (rom && w < romWords) {
			uses[w] |= a >= sprites ? W_SPRITES : a < 0x10000 && map[a >> 11] ? W_MAP : W_TILES;
		}
	}
}

/* First address, end, uses, the instruction that read it first (1: the copying hardware) */
static void watchEnd(void) {
	FILE* f = create(L"watch.tsv");
	for (size_t i = 0, j; i < romWords; i = j) {
		for (j = i + 1; j < romWords && uses[j] == uses[i] && readers[j] == readers[i]; ++j) {}
		if (uses[i]) {
			fprintf(f, "%08x\t%08x\t%x\t%08x\n", 0x08000000 + (unsigned) i * 4, 0x08000000 + (unsigned) j * 4, uses[i], readers[i]);
		}
	}
	finish(f);
}

/* Calls functions of the game with chosen numbers, each time from the same moment. Each line of the list: the function (odd for Thumb), r0, r1, r2, r3, and after how many steps to give up. All hexadecimal.
 * tries.tsv has for each: ok or stuck, r0, ROM bytes read from and to, bytes written in the work memory (first, end, how many), writes elsewhere. tries.bin has what lies between
 * first and end, one after the other. */
static void tryAll(struct mCore* core, const wchar_t* list, uint64_t steps) {
	struct ARMCore* cpu = watched->cpu;
	size_t size;
	char* text = (char*) readFile(list, 0x8000000, &size);
	text = memory(text, size + 1);
	text[size] = 0;
	size_t bytes = core->stateSize(core);
	void* state = memory(NULL, bytes);
	core->saveState(core, state);
	FILE* rows = create(L"tries.tsv");
	FILE* data = create(L"tries.bin");
	static uint8_t work[SIZE_WORKING_RAM], fast[SIZE_WORKING_IRAM];
	memcpy(work, watched->memory.wram, sizeof(work));
	memcpy(fast, watched->memory.iwram, sizeof(fast));
	trying = true;
	for (char* line = text; *line;) {
		uint32_t v[6] = { 0 };
		char* end = line + strcspn(line, "\r\n");
		for (int i = 0; i < 6 && line < end; ++i) {
			v[i] = strtoul(line, &line, 16);
		}
		line = end + strspn(end, "\r\n");
		if (!v[0]) {
			continue;
		}
		core->loadState(core, state);
		memcpy(watched->memory.wram, work, sizeof(work));
		memcpy(watched->memory.iwram, fast, sizeof(fast));
		memset(wrote, 0, sizeof(wrote));
		readLow = wroteLow = 0xFFFFFFFF;
		readHigh = wroteHigh = wroteBytes = wroteElsewhere = 0;
		cpu->halted = 0;
		ARMSetPrivilegeMode(cpu, MODE_SYSTEM);
		cpu->cpsr.i = 1; /* nothing may come between */
		cpu->cpsr.f = 1;
		for (int i = 0; i < 4; ++i) {
			cpu->gprs[i] = v[i + 1];
		}
		cpu->gprs[ARM_LR] = PLACE | 0x3FFF0; /* it is back when it wants to run from there */
		cpu->gprs[ARM_PC] = v[0] & ~1u;
		if (v[0] & 1) {
			_ARMSetMode(cpu, MODE_THUMB);
			ThumbWritePC(cpu);
		} else {
			_ARMSetMode(cpu, MODE_ARM);
			ARMWritePC(cpu);
		}
		bool back = false;
		for (uint64_t n = 0; n < (v[5] ? v[5] : steps) && !crashed; ++n) {
			uint32_t at = cpu->gprs[ARM_PC];
			if (at >> 24 == 2 && (at & 0x3FFFF) >= 0x3FFF0 && (at & 0x3FFFF) < 0x3FFFC) {
				back = true;
				break;
			}
			ARMRun(cpu);
			if (cpu->halted) { /* it waits for something that will not come */
				break;
			}
		}
		crashed = false;
		fprintf(rows, "%s\t%08x\t%08x\t%08x\t%x\t%x\t%x\t%x\n", back ? "ok" : "stuck", cpu->gprs[0], readHigh ? readLow : 0, readHigh, wroteBytes ? wroteLow : 0, wroteHigh, wroteBytes, wroteElsewhere);
		if (wroteBytes) {
			put(data, (uint8_t*) watched->memory.wram + wroteLow, wroteHigh - wroteLow);
		}
	}
	finish(rows);
	finish(data);
}
