/* nds-headless: plays a Nintendo DS ROM without a window or a sound device, and writes down what happened.
 * The same ROM, buttons, save and clock give the same result every time. README.md explains the files it writes. */
#include "Args.h"
#include "CRC32.h"
#include "NDS.h"
#include "NDSCart.h"
#include "Platform.h"
#include "RTC.h"
#include "SPI_Firmware.h"
#include "SPU.h"

#include <cstdarg>
#include <memory>
#include <string>

#define MEMORY
#include "../common/common.h"

using namespace melonDS;

static const int WIDTH = 256, HEIGHT = 192;
static const size_t MAX_ROM = 0x20000000;

static const char USAGE[] =
	"nds-headless ROM.nds --out FOLDER --frames N [options]\n"
	"  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 A+RIGHT\", \"130 TOUCH:128,96\" or \"140 -\"\n"
	"  --at 60,120,600   write a picture and the save after these frames\n"
	"  --every N         the same, after every N frames\n"
	"  --ram             at those frames, also write the console's memory\n"
	"  --save FILE.sav   start with this save (the file itself is never changed)\n"
	"  --clock SECONDS   the console's clock at the start, in seconds since 1970 (default 946684800: 1 January 2000)\n"
	"  --bios FOLDER     use bios9.bin, bios7.bin and, when it is there, firmware.bin from this folder instead of melonDS's own replacements\n"
	"  --no-sound        do not write sound.wav\n"
	MEMORY_USAGE
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* The console's own button bits: the first ten are those of the GBA. */
static const char* const BUTTONS[] = { "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y" };

static FILE* logFile;
static uint32_t frame;
static bool stopped, crashed;
static std::string gameText;

/* A whole line, so that text which the game prints in pieces stays together. */
static void logLine(const char* source, const std::string& text) {
	if (logFile) {
		fprintf(logFile, "%u\t%s\t%s\n", frame, source, text.c_str());
	}
}

/* ---- What melonDS asks from the PC. It gets no files, no network, no microphone and no camera. ---- */

namespace melonDS::Platform {

void SignalStop(StopReason reason, void*) {
	stopped = true;
	crashed = reason != StopReason::PowerOff && reason != StopReason::External;
}

void Log(LogLevel level, const char* format, ...) {
	char text[2048];
	va_list args;
	va_start(args, format);
	vsnprintf(text, sizeof(text), format, args);
	va_end(args);
	/* These three are how melonDS passes on what the game itself prints. "PU: region" is its own remark, made in the same way. */
	if (level == LogLevel::Debug && strncmp(text, "PU: region", 10) && (!strcmp(format, "%s\n") || !strcmp(format, "%s") || !strcmp(format, "%c"))) {
		gameText += text;
		for (size_t end; (end = gameText.find('\n')) != std::string::npos; gameText.erase(0, end + 1)) {
			logLine("game", gameText.substr(0, end));
		}
	} else if (level >= LogLevel::Warn) {
		std::string line = text;
		while (!line.empty() && line.back() == '\n') {
			line.pop_back();
		}
		logLine("melonDS", line);
		/* The main processor touched memory that it may not use. melonDS goes on, but a game does not get over this. */
		if (!strncmp(format, "ARM9: prefetch abort", 20) || !strncmp(format, "ARM9: data abort", 16)) {
			stopped = crashed = true;
		}
	}
}

std::string GetLocalFilePath(const std::string& name) { return name; }
FileHandle* OpenFile(const std::string&, FileMode) { return nullptr; }
FileHandle* OpenLocalFile(const std::string&, FileMode) { return nullptr; }
bool FileExists(const std::string&) { return false; }
bool LocalFileExists(const std::string&) { return false; }
bool CheckFileWritable(const std::string&) { return false; }
bool CheckLocalFileWritable(const std::string&) { return false; }
bool CloseFile(FileHandle*) { return false; }
bool IsEndOfFile(FileHandle*) { return true; }
bool FileReadLine(char*, int, FileHandle*) { return false; }
u64 FilePosition(FileHandle*) { return 0; }
bool FileSeek(FileHandle*, s64, FileSeekOrigin) { return false; }
void FileRewind(FileHandle*) {}
u64 FileRead(void*, u64, u64, FileHandle*) { return 0; }
bool FileFlush(FileHandle*) { return false; }
u64 FileWrite(const void*, u64, u64, FileHandle*) { return 0; }
u64 FileWriteFormatted(FileHandle*, const char*, ...) { return 0; }
u64 FileLength(FileHandle*) { return 0; }

/* Everything runs in one thread, so there is nothing to wait for. Only the threaded 3D renderer needs these, and it stays off. */
Thread* Thread_Create(std::function<void()>) { fail("melonDS wants a second thread", NULL); return nullptr; }
void Thread_Free(Thread*) {}
void Thread_Wait(Thread*) {}
Semaphore* Semaphore_Create() { return nullptr; }
void Semaphore_Free(Semaphore*) {}
void Semaphore_Reset(Semaphore*) {}
void Semaphore_Wait(Semaphore*) {}
bool Semaphore_TryWait(Semaphore*, int) { return true; }
void Semaphore_Post(Semaphore*, int) {}
Mutex* Mutex_Create() { return nullptr; }
void Mutex_Free(Mutex*) {}
void Mutex_Lock(Mutex*) {}
void Mutex_Unlock(Mutex*) {}
bool Mutex_TryLock(Mutex*) { return true; }
void Sleep(u64) {}
/* The PC's time must not reach the game. */
u64 GetMSCount() { return frame * 1000ull / 60; }
u64 GetUSCount() { return frame * 1000000ull / 60; }

/* The save is read from the console's memory at each checkpoint. */
void WriteNDSSave(const u8*, u32, u32, u32, void*) {}
void WriteGBASave(const u8*, u32, u32, u32, void*) {}
void WriteFirmware(const Firmware&, u32, u32, void*) {}
void WriteDateTime(int, int, int, int, int, int, void*) {}

void MP_Begin(void*) {}
void MP_End(void*) {}
int MP_SendPacket(u8*, int, u64, void*) { return 0; }
int MP_RecvPacket(u8*, u64*, void*) { return 0; }
int MP_SendCmd(u8*, int, u64, void*) { return 0; }
int MP_SendReply(u8*, int, u64, u16, void*) { return 0; }
int MP_SendAck(u8*, int, u64, void*) { return 0; }
int MP_RecvHostPacket(u8*, u64*, void*) { return 0; }
u16 MP_RecvReplies(u8*, u64, u16, void*) { return 0; }
int Net_SendPacket(u8*, int, void*) { return 0; }
int Net_RecvPacket(u8*, void*) { return 0; }
void Camera_Start(int, void*) {}
void Camera_Stop(int, void*) {}
void Camera_CaptureFrame(int, u32* picture, int width, int height, bool yuv, void*) {
	memset(picture, 0, (size_t) width * height * (yuv ? 2 : 4));
}
void Mic_Start(void*) {}
void Mic_Stop(void*) {}
int Mic_ReadInput(s16* data, int length, void*) {
	memset(data, 0, length * sizeof(s16));
	return length;
}
AACDecoder* AAC_Init() { return nullptr; }
void AAC_DeInit(AACDecoder*) {}
bool AAC_Configure(AACDecoder*, int, int) { return false; }
bool AAC_DecodeFrame(AACDecoder*, const void*, int, void*, int) { return false; }
bool Addon_KeyDown(KeyType, void*) { return false; }
void Addon_RumbleStart(u32, void*) {}
void Addon_RumbleStop(void*) {}
float Addon_MotionQuery(MotionQueryType, void*) { return 0; }
DynamicLibrary* DynamicLibrary_Load(const char*) { return nullptr; }
void DynamicLibrary_Unload(DynamicLibrary*) {}
void* DynamicLibrary_LoadFunction(DynamicLibrary*, const char*) { return nullptr; }

}

/* ---- Files of the console ---- */

static uint32_t u32At(const uint8_t* p) {
	return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t) p[3] << 24;
}

/* melonDS trusts the header, so a wrong file has to be stopped here. */
static void checkRom(const uint8_t* rom, size_t size, const wchar_t* path) {
	if (size < 0x200 || CRC16(rom, 0x15E, 0xFFFF) != (rom[0x15E] | rom[0x15F] << 8)) {
		fail("this is not a Nintendo DS ROM", path);
	}
	if (rom[0x12] == 3) {
		fail("this game is for the DSi only", path);
	}
	for (int part = 0x20; part <= 0x30; part += 0x10) { /* the programs of both processors: where in the file, and how long */
		if ((uint64_t) u32At(rom + part) + u32At(rom + part + 12) > size) {
			fail("this ROM is cut off", path);
		}
	}
}

template <size_t N> static void readBios(std::unique_ptr<std::array<u8, N>>& to, const std::wstring& path) {
	size_t size;
	uint8_t* data = readFile(path.c_str(), N, &size);
	if (size != N) {
		fail("this BIOS has the wrong size", path.c_str());
	}
	to = std::make_unique<std::array<u8, N>>();
	memcpy(to->data(), data, N);
	free(data);
}

/* ---- Memory ---- */

/* Where the main processor sees this address. Its two small memories lie over the big one, wherever the game puts them. */
static uint8_t* memoryAt(uint32_t at, uint32_t size) {
	NDS& nds = *NDS::Current;
	uint32_t in = at - nds.ARM9.DTCMBase;
	if (nds.ARM9.DTCMMask && (at & nds.ARM9.DTCMMask) == nds.ARM9.DTCMBase && size <= DTCMPhysicalSize - (in & (DTCMPhysicalSize - 1))) {
		return nds.ARM9.DTCM + (in & (DTCMPhysicalSize - 1));
	}
	if (at < nds.ARM9.ITCMSize && size <= ITCMPhysicalSize - (at & (ITCMPhysicalSize - 1))) {
		return nds.ARM9.ITCM + (at & (ITCMPhysicalSize - 1));
	}
	if (at >> 24 == 2 && size <= nds.MainRAMMask + 1 - (at & nds.MainRAMMask)) {
		return nds.MainRAM + (at & nds.MainRAMMask);
	}
	return NULL;
}

static bool readMemory(uint32_t at, void* to, uint32_t size) {
	uint8_t* from = memoryAt(at, size);
	return from && memcpy(to, from, size);
}

static bool writeMemory(uint32_t at, const void* from, uint32_t size) {
	uint8_t* to = memoryAt(at, size);
	return to && memcpy(to, from, size);
}

/* ---- Checkpoints ---- */

/* The console's 6 bits for each colour, spread over 8. */
static void toRgb(const u32* pixels, uint8_t* rgb) {
	for (int i = 0; i < WIDTH * HEIGHT; ++i) {
		*rgb++ = (uint8_t) (pixels[i] >> 16);
		*rgb++ = (uint8_t) (pixels[i] >> 8);
		*rgb++ = (uint8_t) pixels[i];
	}
}

static void checkpoint(NDS& nds, const uint8_t* rgb, bool ram) {
	writePng(frame, rgb, WIDTH, HEIGHT * 2);
	if (nds.GetNDSSaveLength()) {
		putAt(frame, L"sav", nds.GetNDSSave(), nds.GetNDSSaveLength());
	}
	if (ram) {
		GPU& gpu = nds.GPU;
		putAt(frame, L"main.bin", nds.MainRAM, nds.MainRAMMask + 1);
		putAt(frame, L"wram.bin", nds.SharedWRAM, nds.SharedWRAMSize);
		putAt(frame, L"arm7.bin", nds.ARM7WRAM, nds.ARM7WRAMSize);
		putAt(frame, L"itcm.bin", nds.ARM9.ITCM, ITCMPhysicalSize);
		putAt(frame, L"dtcm.bin", nds.ARM9.DTCM, DTCMPhysicalSize);
		putAt(frame, L"palette.bin", gpu.Palette, 2 * 1024);
		putAt(frame, L"oam.bin", gpu.OAM, 2 * 1024);
		std::string vram; /* banks A to I, one after the other */
		vram.append((char*) gpu.VRAM_A, 0x20000).append((char*) gpu.VRAM_B, 0x20000).append((char*) gpu.VRAM_C, 0x20000).append((char*) gpu.VRAM_D, 0x20000);
		vram.append((char*) gpu.VRAM_E, 0x10000).append((char*) gpu.VRAM_F, 0x4000).append((char*) gpu.VRAM_G, 0x4000).append((char*) gpu.VRAM_H, 0x8000).append((char*) gpu.VRAM_I, 0x4000);
		putAt(frame, L"vram.bin", vram.data(), vram.size());
	}
}

int wmain(int argc, wchar_t** argv) {
	program = "nds-headless";
	Options o = readOptions(argc, argv, USAGE);
	Script script = readScript(o.input, BUTTONS, 12, WIDTH, HEIGHT);

	size_t size;
	uint8_t* rom = readFile(o.rom, MAX_ROM, &size);
	checkRom(rom, size, o.rom);
	NDSCart::NDSCartArgs cartArgs;
	if (o.save) { /* a copy in memory: the file on disk stays as it is */
		size_t length;
		uint8_t* save = readFile(o.save, 0x4000000, &length);
		cartArgs.SRAM = std::make_unique<u8[]>(length);
		memcpy(cartArgs.SRAM.get(), save, length);
		cartArgs.SRAMLength = (u32) length;
		free(save);
	}
	NDSArgs args;
	args.JIT = std::nullopt;
	args.OutputSampleRate = SOUND_RATE;
	if (o.bios) {
		std::wstring folder = std::wstring(o.bios) + L"/";
		readBios(args.ARM9BIOS, folder + L"bios9.bin");
		readBios(args.ARM7BIOS, folder + L"bios7.bin");
		if (!_waccess((folder + L"firmware.bin").c_str(), 0)) {
			size_t length;
			uint8_t* data = readFile((folder + L"firmware.bin").c_str(), 0x80000, &length);
			args.Firmware = Firmware(data, (u32) length);
			free(data);
		}
	}
	makeOut();
	logFile = create(L"log.txt");

	auto cart = NDSCart::ParseROM(rom, (u32) size, nullptr, std::move(cartArgs));
	free(rom);
	if (!cart) {
		fail("melonDS cannot use this ROM", o.rom);
	}
	auto console = std::make_unique<NDS>(std::move(args));
	NDS& nds = *console;
	NDS::Current = &nds;
	nds.SetNDSCart(std::move(cart));
	nds.Reset();
	time_t start = o.clock;
	struct tm t;
	gmtime_s(&t, &start);
	nds.RTC.SetDateTime(t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec);
	nds.SetupDirectBoot("game.nds"); /* the console's menu is skipped */
	nds.Start();

	FILE* trace = create(L"frames.tsv");
	FILE* wav = o.sound ? startWav() : NULL;
	uint32_t soundBytes = 0;
	fputs("frame\tkeys\ttouch\ttop\tbottom\tasked\n", trace);
	clock_t started = clock();
	static uint8_t rgb[WIDTH * HEIGHT * 2 * 3];
	const size_t screen = sizeof(rgb) / 2;
	for (frame = 1; frame <= o.frames && !stopped; ++frame) {
		Press p = pressAt(&script, frame);
		nds.SetKeyMask(~p.keys & 0xFFF);
		char touch[16] = "-";
		if (p.x == NO_TOUCH) {
			nds.ReleaseScreen();
		} else {
			nds.TouchScreen((u16) p.x, (u16) p.y);
			snprintf(touch, sizeof(touch), "%d,%d", p.x, p.y);
		}
		setAlways();
		nds.RunFrame();
		followMemory(frame);
		s16 samples[2 * 1024];
		for (int count; (count = nds.SPU.ReadOutput(samples, 1024)) > 0;) {
			if (wav) {
				put(wav, samples, count * 4);
			}
			soundBytes += count * 4;
		}
		int front = nds.GPU.FrontBuffer;
		toRgb(nds.GPU.Framebuffer[front][0].get(), rgb);
		toRgb(nds.GPU.Framebuffer[front][1].get(), rgb + screen);
		fprintf(trace, "%u\t%u\t%s\t%016llx\t%016llx\t%d\n", frame, p.keys, touch, (unsigned long long) fnv1a(rgb, screen), (unsigned long long) fnv1a(rgb + screen, screen), !nds.LagFrameFlag);
		if (isCheckpoint(&o, frame) || stopped) {
			checkpoint(nds, rgb, o.ram);
		}
	}
	--frame; /* the last one that ran */
	double seconds = (double) (clock() - started) / CLOCKS_PER_SEC;

	if (nds.GetNDSSaveLength()) {
		FILE* f = create(L"end.sav");
		put(f, nds.GetNDSSave(), nds.GetNDSSaveLength());
		finish(f);
	}
	if (wav) {
		finishWav(wav, soundBytes);
	}
	finish(trace);
	finishFollow();
	if (!gameText.empty()) {
		logLine("game", gameText);
	}
	finish(logFile);
	logFile = NULL;
	printf("%u frames in %.1f s%s\n", frame, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : stopped ? ". The game switched the console off" : "");
	return crashed ? CRASHED : DONE;
}
