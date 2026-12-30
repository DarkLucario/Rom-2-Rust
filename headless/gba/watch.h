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
static FILE *writes, *branches, *states;
static uint32_t writeFrame, writeCount, saved;
static uint32_t lastWriteTime;
static uint64_t writeElapsed;
static struct mCore* probe;
static uint32_t wanted[8192];
static size_t wantedCount;
static void probeStart(struct mCore* core, const wchar_t* path) {
    size_t size;
    char* data = (char*) readFile(path, 0x100000, &size);
    data = memory(data, size + 1);
    data[size] = 0;
    for (char* p = data; *p && wantedCount < 8192;) {
        char* before = p;
        uint32_t key = strtoul(p, &p, 16);
        if (p == before) break;
        if (key) wanted[wantedCount++] = key;
    }
    free(data);
    probe = core;
    branches = create(L"branches.tsv");
    states = create(L"entry.bin");
}
static int compareKeys(const void* a, const void* b) {
    uint32_t x = *(const uint32_t*)a, y = *(const uint32_t*)b;
    return (x > y) - (x < y);
}
static void captureEntry(struct ARMCore* cpu, uint32_t key) {
    uint32_t pc = key & ~1u;
    fprintf(branches, "%08x\t%08x\t%u\t", key, cpu->gprs[ARM_LR], frame);
    if (pc >> 24 == 2 || pc >> 24 == 3) {
        for (int i=0; i<64; ++i) fprintf(branches,"%02x",probe->rawRead8(probe,pc+i,-1)&255);
    }
    fprintf(branches,"\n");
    if (saved>=32 || (wantedCount && !bsearch(&key,wanted,wantedCount,sizeof(uint32_t),compareKeys))) return;
    // Save the architectural register file and six mapped areas, plus mGBA's
    // serialized machine state at the branch hook (before the pipeline refill).
    uint32_t h[22] = {0x31453252, key, frame, (uint32_t)probe->stateSize(probe)};
    memcpy(h+4,cpu->gprs,64);
    h[20]=cpu->cpsr.packed; h[21]=cpu->spsr.packed;
    void* machine=memory(NULL,h[3]);
    if (!probe->saveState(probe,machine)) { free(machine); return; }
    put(states,h,sizeof(h));
    const int ids[]={REGION_WORKING_RAM,REGION_WORKING_IRAM,REGION_IO,REGION_PALETTE_RAM,REGION_VRAM,REGION_OAM};
    const size_t len[]={0x40000,0x8000,0x400,0x400,0x18000,0x400};
    for(int i=0;i<6;++i){
        size_t n=SIZE_IO;
        const void* ptr=i==2?(const void*)watched->memory.io:probe->getMemoryBlock(probe,ids[i],&n);
        if(!ptr || n<len[i]) fail("incomplete entry memory",L"entry.bin");
        put(states,ptr,len[i]);
    }
    put(states,machine,h[3]);
    free(machine);
    ++saved;
}
static void traceWrite(struct ARMCore* cpu,uint32_t a,uint32_t v,unsigned width) {
    if (!writes || frame<writeFrame || writeCount>=65536 || a>>24<2 || a>>24>7) return;
    uint32_t pc=cpu->gprs[ARM_PC]-(cpu->executionMode==MODE_THUMB?4:8);
    uint32_t now = (uint32_t)mTimingCurrentTime(&watched->timing);
    writeElapsed += (uint32_t)(now-lastWriteTime);
    lastWriteTime = now;
    fprintf(writes,"%u\t%08x\t%08x\t%u\t%08x\t%s\t%llu\n",frame,pc,a,width,v,cpu->executionMode==MODE_THUMB?"thumb":"arm",(unsigned long long)writeElapsed);
    ++writeCount;
}
/* Which stack each byte of the fast memory was last written for: 1 + the bank of its stack pointer, and 8 when a push put a register aside there. 0: it is no part of a stack. */
static uint8_t stacked[0x8000];
static uint32_t stackTop[6]; /* the highest that each stack pointer was */
static bool fast(uint32_t a) { return a >> 24 == 3; }

/* Is this str r,[sp,#-4]!, which puts one register aside? Several go through wStoreMultiple. */
static bool pushesOne(struct ARMCore* cpu) {
	return cpu->executionMode == MODE_ARM && cpu->memory.activeRegion && (cpu->memory.activeRegion[((cpu->gprs[ARM_PC] - 8) & cpu->memory.activeMask) >> 2] & 0x0FFF0FFF) == 0x052D0004;
}

static void stackWrite(struct ARMCore* cpu, uint32_t a, unsigned bytes, bool push) {
	if (!fast(a)) return;
	enum RegisterBank bank = ARMSelectBank(cpu->privilegeMode);
	uint32_t sp = cpu->gprs[ARM_SP];
	if (fast(sp) && sp > stackTop[bank]) stackTop[bank] = sp;
	/* A push writes below the pointer before it moves it. It has at most 16 registers. */
	bool in = fast(sp) && a < stackTop[bank] && a >= sp - (through(cpu) == ARM_SP ? 64 : 0);
	for (unsigned i = 0; i < bytes; ++i) stacked[(a + i) & 0x7FFF] = in ? (1 + bank) | (push ? 8 : 0) : 0;
}

/* 1 for each byte that was on a stack and is not any more: the game wrote it there, and the pointer of that stack is above it again.
 * 2 for each byte that is still there, of a register that a function put aside. What a function itself keeps on the stack, or gives to another one, stays 0. */
static void leftOver(uint8_t* out) {
	struct ARMCore* cpu = watched->cpu;
	enum RegisterBank now = ARMSelectBank(cpu->privilegeMode);
	for (uint32_t i = 0; i < 0x8000; ++i) {
		int bank = (stacked[i] & 7) - 1;
		uint32_t sp = bank < 0 ? 0 : bank == (int) now ? (uint32_t) cpu->gprs[ARM_SP] : (uint32_t) cpu->bankedRegisters[bank][0];
		out[i] = !fast(sp) ? 0 : i < (sp & 0x7FFF) ? 1 : stacked[i] & 8 ? 2 : 0;
	}
}

static void wStore32(struct ARMCore* cpu, uint32_t a, int32_t v, int* c) { traceWrite(cpu,a&~3u,v,4); stackWrite(cpu, a & ~3u, 4, pushesOne(cpu)); sawWrite(cpu, a & ~3u, 4); plain.store32(cpu, a, v, c); }
static void wStore16(struct ARMCore* cpu, uint32_t a, int16_t v, int* c) { traceWrite(cpu,a&~1u,(uint16_t)v,2); stackWrite(cpu, a & ~1u, 2, false); sawWrite(cpu, a & ~1u, 2); plain.store16(cpu, a, v, c); }
static void wStore8(struct ARMCore* cpu, uint32_t a, int8_t v, int* c) { traceWrite(cpu,a,(uint8_t)v,1); stackWrite(cpu, a, 1, false); sawWrite(cpu, a, 1); plain.store8(cpu, a, v, c); }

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
    if(writes) {
        uint32_t pos=first(a,mask,d)&~3u;
        for(int r=0;r<16;++r) if(mask>>r&1) { traceWrite(cpu,pos,cpu->gprs[r],4); pos+=4; }
    }
	uint32_t at = first(a, mask, d) & ~3u;
	for (int i = 0, n = 0; i < 16; ++i) if (mask >> i & 1) stackWrite(cpu, at + 4 * n++, 4, d == LSM_DB && through(cpu) == ARM_SP);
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

/* Bounded first observation of a branch target. Only the recorder knows
 * which targets are function entries. Never count a hit as a comparison. */
struct EntrySample { uint32_t key, regs[13]; };
static struct EntrySample entries[65536];
static void sampleBranch(struct ARMCore* cpu, uint32_t pc) {
	plain.setActiveRegion(cpu, pc);
	if (trying || !((pc >= 0x08000000 && pc < 0x0a000000) || (pc >> 24 == 2 || pc >> 24 == 3))) return;
	uint32_t key = pc | (cpu->executionMode == MODE_THUMB);
	unsigned start = (key * 2654435761u) >> 16;
	for (unsigned i = 0; i < 8; ++i) {
		struct EntrySample* s = &entries[(start + i) & 65535];
		if (s->key == key) break;
		if (!s->key) {
			s->key = key;
			if (probe) captureEntry(cpu,key);
			memcpy(s->regs, cpu->gprs, sizeof(s->regs));
			break;
		}
	}
}

static void watchStart(struct mCore* core) {
	watched = core->board;
    lastWriteTime = (uint32_t)mTimingCurrentTime(&watched->timing);
    writeElapsed = 0;
	romWords = watched->memory.romSize / 4;
	uses = memory(NULL, romWords * sizeof(*uses));
	readers = memory(NULL, romWords * sizeof(*readers));
	memset(uses, 0, romWords * sizeof(*uses));
	memset(readers, 0, romWords * sizeof(*readers));
	struct ARMMemory* m = &watched->cpu->memory;
	plain = *m;
	m->setActiveRegion = sampleBranch;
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
	FILE* f = create(L"entries.tsv");
	for (unsigned i = 0; i < 65536; ++i) {
		if (!entries[i].key) continue;
		fprintf(f, "%08x", entries[i].key);
		for (int r = 0; r < 13; ++r) fprintf(f, "\t%08x", entries[i].regs[r]);
		fprintf(f, "\n");
	}
	finish(f);
	f = create(L"watch.tsv");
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
