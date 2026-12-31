/* gba-headless: plays a GBA ROM without a window or a sound device, and writes down what happened.
 * The same ROM, buttons, save and clock give the same result every time. README.md explains the files it writes. */
#include <mgba/core/blip_buf.h>
#include <mgba/core/config.h>
#include <mgba/core/core.h>
#include <mgba/core/log.h>
#include <mgba/internal/gba/gba.h>
#include <mgba-util/vfs.h>

#define MEMORY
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
	"  --raw-sound       write sound.wav as the console mixes it, without the emulator's smoothing\n"
	"  --hear 1234AB     only these sound channels: 1 and 2 tones, 3 wave, 4 noise, A and B samples\n"
	MEMORY_USAGE
	"  --watch           write watch.tsv: what the game did with each part of the ROM\n"
	"  --try FILE        after the last frame, call functions of the game: lines of FUNCTION R0 R1 R2 R3 STEPS in hexadecimal\n"
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* The console's own button bits. The pipeline's game base uses the same ones. */
static const char* const BUTTONS[] = { "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L" };

static uint32_t frame;
static bool crashed, asked; /* asked: the game has looked at the buttons in this frame */
#include "watch.h"

static FILE* logFile;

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

/* The mix before it is smoothed. A game can have it made 1, 2, 4 or 8 times as often as SOUND_RATE: then the average. */
static FILE* rawFile;
static uint32_t rawBytes;
static struct mCore* console;

static void onSample(struct mAVStream* stream, int16_t left, int16_t right) {
	(void) stream;
	static int32_t sums[2];
	static int count;
	int fine = GBARegisterSOUNDBIASGetResolution(((struct GBA*) console->board)->audio.soundbias);
	sums[0] += left;
	sums[1] += right;
	if (++count >= 1 << fine) {
		int16_t pair[2] = { (int16_t) (sums[0] >> fine), (int16_t) (sums[1] >> fine) };
		put(rawFile, pair, sizeof(pair));
		rawBytes += sizeof(pair);
		sums[0] = sums[1] = count = 0;
	}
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

static void onKeysRead(void* context) {
	(void) context;
	asked = true;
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
	if (ram && watched) {
		static uint8_t left[SIZE_WORKING_IRAM];
		leftOver(left);
		putAt(frame, L"leftover.bin", left, sizeof(left));
	}
}

/* ---- Memory ---- */

/* Work memory only, and from its first address: the game itself always uses that one. */
static bool isMemory(uint32_t at, uint32_t size) {
	return (at >= 0x02000000 && at < 0x02040000 && size <= 0x02040000 - at) || (at >= 0x03000000 && at < 0x03008000 && size <= 0x03008000 - at);
}

static bool readMemory(uint32_t at, void* to, uint32_t size) {
	for (uint32_t i = 0; isMemory(at, size) && i < size; ++i) {
		((uint8_t*) to)[i] = (uint8_t) console->rawRead8(console, at + i, -1);
	}
	return isMemory(at, size);
}

static bool writeMemory(uint32_t at, const void* from, uint32_t size) {
	for (uint32_t i = 0; isMemory(at, size) && i < size; ++i) {
		console->rawWrite8(console, at + i, -1, ((const uint8_t*) from)[i]);
	}
	return isMemory(at, size);
}

int wmain(int argc, wchar_t** argv) {
	program = "gba-headless";
	bool raw = false;
	bool watch = false; /* only this console has it, so it is taken out before the common options are read */
	const wchar_t* tries = NULL;
	const wchar_t* targets = NULL;
	const wchar_t* hear = NULL;
	int kept = 1;
	for (int i = 1; i < argc; ++i) {
		if (!wcscmp(argv[i], L"--writes") && i + 1 < argc) {
            writeFrame = wcstoul(argv[++i], NULL, 10);
        } else if (!wcscmp(argv[i], L"--probe") && i + 1 < argc) {
            targets = argv[++i];
            watch = true;
        } else if (!wcscmp(argv[i], L"--watch")) {
			watch = true;
		} else if (!wcscmp(argv[i], L"--try") && i + 1 < argc) {
			watch = true;
			tries = argv[++i];
		} else if (!wcscmp(argv[i], L"--raw-sound")) {
			raw = true;
		} else if (!wcscmp(argv[i], L"--hear") && i + 1 < argc) {
			hear = argv[++i];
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
	/* Emulators can add 16 bytes that would change the clock. Without a save it is an empty file, as in mGBA itself:
	 * with no file at all, mGBA leaves zeros behind the first 512 bytes of a new 8 KB EEPROM, and a new chip has 0xFF there. */
	struct VFile* saveFile = o.save ? loadCopy(o.save, 0x20000, 16) : VFileMemChunk(NULL, 0);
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
	struct mCoreCallbacks callbacks = { .coreCrashed = onCrash, .keysRead = onKeysRead };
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
	console = core;
	for (size_t i = 0; hear && i < 6; ++i) {
		core->enableAudioChannel(core, i, wcschr(hear, L"1234AB"[i]) != NULL);
	}
	if (watch || writeFrame) {
		watchStart(core);
		if (writeFrame) writes = create(L"writes.tsv");
		if (targets) probeStart(core, targets);
	}
	for (int side = 0; side < 2; ++side) {
		blip_set_rates(core->getAudioChannel(core, side), core->frequency(core), SOUND_RATE);
	}

	FILE* trace = create(L"frames.tsv");
	FILE* wav = o.sound ? startWav() : NULL;
	uint32_t soundBytes = 0;
	static struct mAVStream stream = { .postAudioFrame = onSample };
	if (raw && wav) {
		rawFile = wav;
		core->setAVStream(core, &stream);
	}
	fputs("frame\tkeys\tpicture\tasked\n", trace);
	clock_t started = clock();
	static uint16_t picture[WIDTH * HEIGHT];
	for (frame = 1; frame <= o.frames && !crashed; ++frame) {
		uint32_t keys = pressAt(&script, frame).keys;
		core->setKeys(core, keys);
		setAlways();
		asked = false;
		core->runFrame(core);
		followMemory(frame);
		soundBytes += drainSound(core, rawFile ? NULL : wav);
		if (watch) {
			watchFrame();
		}
		for (int i = 0; i < WIDTH * HEIGHT; ++i) {
			picture[i] = pixels[i] & 0x7FFF;
		}
		fprintf(trace, "%u\t%u\t%016llx\t%d\n", frame, keys, (unsigned long long) fnv1a(picture, sizeof(picture)), asked);
		if (isCheckpoint(&o, frame) || crashed) {
			checkpoint(core, picture, o.ram);
		}
	}
	--frame; /* the last one that ran */
	if (writes) finish(writes);
	if (branches) finish(branches);
	if (states) finish(states);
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
		finishWav(wav, rawFile ? rawBytes : soundBytes);
	}
	finish(trace);
	finishFollow();
	finish(logFile);
	logFile = NULL;
	printf("%u frames in %.1f s%s\n", frame, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : "");
	mCoreConfigDeinit(&core->config);
	core->deinit(core);
	return crashed ? CRASHED : DONE;
}
