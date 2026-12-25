/* gba-headless: plays a GBA ROM without a window or a sound device, and writes down what happened.
 * The same ROM, buttons, save and clock give the same result every time. README.md explains the files it writes. */
#include <mgba/core/blip_buf.h>
#include <mgba/core/config.h>
#include <mgba/core/core.h>
#include <mgba/core/log.h>
#include <mgba/internal/gba/gba.h>
#include <mgba-util/vfs.h>

#include "../common/common.h"

#define WIDTH 240
#define HEIGHT 160
#define MAX_ROM 0x2000000

static const char USAGE[] =
	"gba-headless ROM.gba --out FOLDER --frames N [options]\n"
	"  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 A+RIGHT\" or \"130 -\"\n"
	"  --at 60,120,600   write a picture and the save after these frames\n"
	"  --every N         the same, after every N frames\n"
	"  --ram             at those frames, also write the console's memory\n"
	"  --save FILE.sav   start with this save (the file itself is never changed)\n"
	"  --clock SECONDS   the cartridge clock at the start, in seconds since 1970 (default 946684800: 1 January 2000)\n"
	"  --bios FILE       use this BIOS instead of mGBA's own replacement\n"
	"  --no-sound        do not write sound.wav\n"
	"  --hear 1234AB     only these sound channels: 1 and 2 tones, 3 wave, 4 noise, A and B samples\n"
	"  --always AT:MASK=VALUE   before every frame, set these bits of a byte, all in hexadecimal: 0200A014:7=3. With 03005044+14:7=3\n"
	"                    the byte is 14 after the place that the pointer at 03005044 holds. For settings such as the text speed. Up to 8 times\n"
	"  --watch           write watch.tsv: what the game did with each part of the ROM\n"
	"  --try FILE        after the last frame, call functions of the game: lines of FUNCTION R0 R1 R2 R3 STEPS in hexadecimal\n"
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* The console's own button bits. The pipeline's game base uses the same ones. */
static const char* const BUTTONS[] = { "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L" };

static bool crashed;
#include "watch.h"

static FILE* logFile;
static uint32_t frame;

/* A copy in memory, so that nothing the game does can reach the file on disk. An extra ENDING of that many bytes is left out. */
static struct VFile* loadCopy(const wchar_t* path, size_t limit, size_t ending) {
	size_t size;
	uint8_t* data = readFile(path, limit + ending, &size);
	if (ending && size > ending && size % 0x200 == ending) {
		size -= ending;
	}
	struct VFile* vf = VFileMemChunk(data, size);
	free(data);
	if (!vf) {
		fail("out of memory", NULL);
	}
	return vf;
}

static uint32_t drainSound(struct mCore* core, FILE* f) {
	int16_t samples[2 * 1024];
	struct blip_t* left = core->getAudioChannel(core, 0);
	struct blip_t* right = core->getAudioChannel(core, 1);
	uint32_t bytes = 0;
	int count;
	while ((count = blip_read_samples(left, samples, 1024, true)) > 0) {
		blip_read_samples(right, samples + 1, count, true);
		if (f) {
			put(f, samples, count * 4);
		}
		bytes += count * 4;
	}
	return bytes;
}

/* ---- What the game and the emulator say ---- */

static void onLog(struct mLogger* logger, int category, enum mLogLevel level, const char* format, va_list args) {
	(void) logger;
	const char* name = mLogCategoryName(category);
	bool fromGame = name && !strcmp(name, "GBA Debug"); /* text that the game itself prints */
	if (!logFile || !(fromGame || (level & (mLOG_FATAL | mLOG_ERROR | mLOG_WARN | mLOG_GAME_ERROR)))) {
		return;
	}
	fprintf(logFile, "%u\t%s\t", frame, name ? name : "?");
	vfprintf(logFile, format, args);
	fputc('\n', logFile);
}

static void onCrash(void* context) {
	(void) context;
	crashed = true;
}

/* ---- Checkpoints ---- */

static void checkpoint(struct mCore* core, const uint16_t* pixels, bool ram) {
	static const struct { size_t id; const wchar_t* name; } AREAS[] = {
		{ REGION_WORKING_RAM, L"ewram.bin" }, { REGION_WORKING_IRAM, L"iwram.bin" }, { REGION_IO, L"io.bin" },
		{ REGION_PALETTE_RAM, L"palette.bin" }, { REGION_VRAM, L"vram.bin" }, { REGION_OAM, L"oam.bin" },
	};
	static uint8_t rgb[WIDTH * HEIGHT * 3];
	for (int i = 0; i < WIDTH * HEIGHT * 3; ++i) {
		uint8_t v = (pixels[i / 3] >> (i % 3 * 5)) & 31;
		rgb[i] = v << 3 | v >> 2; /* the same as from_555 in the game base */
	}
	writePng(frame, rgb, WIDTH, HEIGHT);
	void* save = NULL;
	size_t saveSize = core->savedataClone(core, &save);
	if (saveSize) {
		putAt(frame, L"sav", save, saveSize);
	}
	free(save);
	for (int i = 0; ram && i < 6; ++i) {
		size_t size = 0;
		const void* data;
		if (AREAS[i].id == REGION_IO) { /* mGBA has no block for the hardware registers */
			data = ((struct GBA*) core->board)->memory.io;
			size = SIZE_IO;
		} else {
			data = core->getMemoryBlock(core, AREAS[i].id, &size);
		}
		if (!data) {
			fail("this memory cannot be read", AREAS[i].name);
		}
		putAt(frame, AREAS[i].name, data, size);
	}
}

/* ---- Values that stay ---- */

static struct Always { uint32_t at, offset; bool pointer; uint8_t mask, value; } always[8];
static size_t alwaysCount;

static void readAlways(const wchar_t* text) {
	struct Always a = { 0 };
	wchar_t* end;
	unsigned long mask, value = 0;
	a.at = wcstoul(text, &end, 16);
	bool good = end != text;
	if (*end == L'+') {
		a.pointer = true;
		a.offset = wcstoul(end + 1, &end, 16);
	}
	good = good && *end == L':';
	mask = good ? wcstoul(end + 1, &end, 16) : 0;
	good = good && *end == L'=';
	if (good) {
		const wchar_t* start = end + 1;
		value = wcstoul(start, &end, 16);
		good = end != start && !*end;
	}
	if (!good || !mask || mask > 0xFF || (value & ~mask) || alwaysCount == 8) {
		fail("--always needs AT:MASK=VALUE or POINTER+OFFSET:MASK=VALUE, up to 8 times", text);
	}
	a.mask = (uint8_t) mask;
	a.value = (uint8_t) value;
	always[alwaysCount++] = a;
}

static void setAlways(struct mCore* core) {
	for (size_t i = 0; i < alwaysCount; ++i) {
		const struct Always* a = &always[i];
		uint32_t at = a->pointer ? core->rawRead32(core, a->at, -1) + a->offset : a->at;
		if (at >> 24 != 2 && at >> 24 != 3) {
			continue; /* the game has not set its pointer yet */
		}
		core->rawWrite8(core, at, -1, (uint8_t) ((core->rawRead8(core, at, -1) & ~a->mask) | a->value));
	}
}

int wmain(int argc, wchar_t** argv) {
	program = "gba-headless";
	bool watch = false; /* only this console has it, so it is taken out before the common options are read */
	const wchar_t* tries = NULL;
	const wchar_t* hear = NULL;
	int kept = 1;
	for (int i = 1; i < argc; ++i) {
		if (!wcscmp(argv[i], L"--watch")) {
			watch = true;
		} else if (!wcscmp(argv[i], L"--try") && i + 1 < argc) {
			watch = true;
			tries = argv[++i];
		} else if (!wcscmp(argv[i], L"--hear") && i + 1 < argc) {
			hear = argv[++i];
		} else if (!wcscmp(argv[i], L"--always") && i + 1 < argc) {
			readAlways(argv[++i]);
		} else {
			argv[kept++] = argv[i];
		}
	}
	argc = kept;
	struct Options o = readOptions(argc, argv, USAGE);
	struct Script script = readScript(o.input, BUTTONS, 10, 0, 0);

	/* The cartridge clock shows local time. Without this, the result would depend on where the PC is. */
	_putenv("TZ=UTC0");
	_tzset();

	struct VFile* romFile = loadCopy(o.rom, MAX_ROM, 0);
	struct VFile* saveFile = o.save ? loadCopy(o.save, 0x20000, 16) : NULL; /* emulators can add 16 bytes that would change the clock */
	struct VFile* biosFile = o.bios ? loadCopy(o.bios, 0x4000, 0) : NULL;
	makeOut();
	logFile = create(L"log.txt");
	struct mLogger logger = { .log = onLog };
	mLogSetDefaultLogger(&logger);

	struct mCore* core = mCoreCreate(mPLATFORM_GBA);
	if (!core || !core->init(core)) {
		fail("the emulator does not start", NULL);
	}
	/* mCoreConfigLoad is left out on purpose: the settings of an mGBA installed on this PC must not change the result. */
	mCoreInitConfig(core, NULL);
	struct mCoreOptions options = { .useBios = false, .skipBios = true, .volume = 0x100, .audioBuffers = 1024 };
	mCoreConfigLoadDefaults(&core->config, &options);
	mCoreConfigSetDefaultValue(&core->config, "idleOptimization", "ignore"); /* its shortcuts change the timing */
	mCoreLoadConfig(core);
	static color_t pixels[WIDTH * HEIGHT];
	core->setVideoBuffer(core, pixels, WIDTH);
	core->setAudioBufferSize(core, 1024);
	core->rtc.override = RTC_FAKE_EPOCH; /* the clock runs with the frames */
	core->rtc.value = o.clock * 1000;
	struct mCoreCallbacks callbacks = { .coreCrashed = onCrash };
	core->addCoreCallbacks(core, &callbacks);

	if (!core->isROM(romFile) || !core->loadROM(core, romFile)) {
		fail("this is not a GBA ROM", o.rom);
	}
	if (saveFile && !core->loadSave(core, saveFile)) {
		fail("this save cannot be used", o.save);
	}
	if (biosFile && !core->loadBIOS(core, biosFile, 0)) {
		fail("this is not a GBA BIOS", o.bios);
	}
	core->reset(core);
	for (size_t i = 0; hear && i < 6; ++i) {
		core->enableAudioChannel(core, i, wcschr(hear, L"1234AB"[i]) != NULL);
	}
	if (watch) {
		watchStart(core);
	}
	for (int side = 0; side < 2; ++side) {
		blip_set_rates(core->getAudioChannel(core, side), core->frequency(core), SOUND_RATE);
	}

	FILE* trace = create(L"frames.tsv");
	FILE* wav = o.sound ? startWav() : NULL;
	uint32_t soundBytes = 0;
	fputs("frame\tkeys\tpicture\n", trace);
	clock_t started = clock();
	static uint16_t picture[WIDTH * HEIGHT];
	for (frame = 1; frame <= o.frames && !crashed; ++frame) {
		uint32_t keys = pressAt(&script, frame).keys;
		core->setKeys(core, keys);
		setAlways(core);
		core->runFrame(core);
		soundBytes += drainSound(core, wav);
		if (watch) {
			watchFrame();
		}
		for (int i = 0; i < WIDTH * HEIGHT; ++i) {
			picture[i] = pixels[i] & 0x7FFF;
		}
		fprintf(trace, "%u\t%u\t%016llx\n", frame, keys, (unsigned long long) fnv1a(picture, sizeof(picture)));
		if (isCheckpoint(&o, frame) || crashed) {
			checkpoint(core, picture, o.ram);
		}
	}
	--frame; /* the last one that ran */
	if (watch) {
		watchEnd();
		if (tries) {
			tryAll(core, tries, 20000000);
		}
	}
	double seconds = (double) (clock() - started) / CLOCKS_PER_SEC;

	void* save = NULL;
	size_t saveSize = core->savedataClone(core, &save);
	if (saveSize) {
		FILE* f = create(L"end.sav");
		put(f, save, saveSize);
		finish(f);
	}
	free(save);
	if (wav) {
		finishWav(wav, soundBytes);
	}
	finish(trace);
	finish(logFile);
	logFile = NULL;
	printf("%u frames in %.1f s%s\n", frame, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : "");
	mCoreConfigDeinit(&core->config);
	core->deinit(core);
	return crashed ? CRASHED : DONE;
}
