/* psp-headless: plays a PSP game without a window or a sound device, and writes down what happened.
 * The same game, buttons, save and clock give the same result every time. README.md explains the files it writes. */
#include "ppsspp_config.h"

#include "Common/CommonWindows.h"
#include "Common/CPUDetect.h"
#include "Common/ExceptionHandlerSetup.h"
#include "Common/File/VFS/DirectoryReader.h"
#include "Common/File/VFS/VFS.h"
#include "Common/GPU/GraphicsContext.h"
#include "Common/Log/LogManager.h"
#include "Common/Net/Resolve.h"
#include "Common/System/Request.h"
#include "Common/System/System.h"
#include "Common/Thread/ThreadManager.h"
#include "Common/TimeUtil.h"
#include "Core/Config.h"
#include "Core/Core.h"
#include "Core/CoreTiming.h"
#include "Core/HLE/sceCtrl.h"
#include "Core/HLE/sceUtility.h"
#include "Core/HW/Display.h"
#include "Core/Instance.h"
#include "Core/Loaders.h"
#include "Core/MemMap.h"
#include "Core/System.h"
#include "GPU/GPUCommon.h"

#include <filesystem>
#include <memory>
#include <mutex>
#include <string>

#define SOUND_RATE 44100
#define POINTER "STICK:"
#include "../common/common.h"
#include "stubs/clock.h"
#undef time

namespace fs = std::filesystem;

static const int WIDTH = 480, HEIGHT = 272;

static const char USAGE[] =
	"psp-headless GAME --out FOLDER --frames N [options]\n"
	"  GAME              a disc as .iso or .cso, or homebrew: EBOOT.PBP in a folder of its own, .elf or .prx\n"
	"  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 CROSS+RIGHT\", \"130 STICK:255,128\" or \"140 -\"\n"
	"  --at 60,120,600   write a picture and the saves after these frames\n"
	"  --every N         the same, after every N frames\n"
	"  --ram             at those frames, also write the console's memory\n"
	"  --save FOLDER     start with the saves in this SAVEDATA folder (the folder itself is never changed)\n"
	"  --clock SECONDS   the console's clock at the start, in seconds since 1970 (default 946684800: 1 January 2000)\n"
	"  --no-sound        do not write sound.wav\n"
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* The console's own button bits. Those without a name are not buttons of a PSP. */
static const char* const BUTTONS[] = { "SELECT", "", "", "START", "UP", "RIGHT", "DOWN", "LEFT", "L", "R", "", "", "TRIANGLE", "CIRCLE", "CROSS", "SQUARE" };
static const int BUTTON_COUNT = 16, STICK_PLACES = 256, STICK_MIDDLE = 128;

static Options options;
static Script script;
static Press held;
static uint32_t frame;
static FILE *logFile, *trace, *wav;
static uint32_t soundBytes;
static std::mutex logLock;
static std::string gameText, card; /* the folder that is the console's memory stick */
static uint8_t rgb[WIDTH * HEIGHT * 3];

/* ---- log.txt ---- */

/* One line for each message. The memory stick has another name in every run, so that is left out. */
static void logLine(const char* source, std::string text) {
	for (size_t at; !card.empty() && (at = text.find(card)) != std::string::npos;) {
		text.replace(at, card.size(), "ms0:");
	}
	while (!text.empty() && (text.back() == '\n' || text.back() == '\0')) {
		text.pop_back();
	}
	for (size_t at; (at = text.find('\n')) != std::string::npos;) {
		text.replace(at, 1, " | ");
	}
	std::lock_guard<std::mutex> guard(logLock);
	if (logFile && !text.empty()) {
		fprintf(logFile, "%u\t%s\t%s\n", frame, source, text.c_str());
	}
}

static void onLog(const LogMessage& message, void*) {
	logLine("PPSSPP", message.msg);
}

/* What the game itself prints. PPSSPP's own messages also come by here, but those are in the log already. */
static void onText(DebugOutputChannel channel, std::string_view text) {
	if (channel != DebugOutputChannel::Debug) {
		gameText += text;
		for (size_t end; (end = gameText.find('\n')) != std::string::npos; gameText.erase(0, end + 1)) {
			logLine("game", gameText.substr(0, end));
		}
	}
}

/* ---- The clock: it runs with the frames, 60000 in 1001 seconds ---- */

double headlessNow() { return (double) options.clock + frame * 1001 / 60000.0; }

time_t headlessTime(time_t* to) {
	time_t now = (time_t) headlessNow();
	if (to) {
		*to = now;
	}
	return now;
}

int64_t headlessFileTicks(void) { return (options.clock + 11644473600) * 10000000; } /* since 1601 */

void headlessFileTime(FILETIME* to) {
	int64_t ticks = headlessFileTicks() + (int64_t) frame * 1001 * 10000000 / 60000;
	to->dwLowDateTime = (DWORD) ticks;
	to->dwHighDateTime = (DWORD) (ticks >> 32);
}

/* ---- What PPSSPP asks from the PC. It gets no window, network, microphone or camera. ---- */

void NativeFrame(GraphicsContext*) {}
void NativeResized() {}
bool NativeSaveSecret(std::string_view, std::string_view) { return false; }
std::string NativeLoadSecret(std::string_view) { return ""; }
void System_LaunchUrl(LaunchUrlType, std::string_view) {}
std::string System_GetProperty(SystemProperty) { return ""; }
std::vector<std::string> System_GetPropertyStringVec(SystemProperty) { return {}; }
int64_t System_GetPropertyInt(SystemProperty) { return -1; }
float System_GetPropertyFloat(SystemProperty) { return -1; }
bool System_GetPropertyBool(SystemProperty what) { return what == SYSPROP_IS_HEADLESS || what == SYSPROP_CAN_JIT; }
void System_Notify(SystemNotification) {}
void System_PostUIMessage(UIMessage, std::string_view) {}
void System_RunOnMainThread(std::function<void()>) {}
void System_AskForPermission(SystemPermission) {}
PermissionStatus System_GetPermissionStatus(SystemPermission) { return PERMISSION_STATUS_DENIED; }
bool System_MakeRequest(SystemRequestType, int, const std::string&, const std::string&, int64_t, int64_t) { return false; }
void System_AudioGetDebugStats(char* text, size_t size) {
	if (text && size) {
		*text = 0;
	}
}
void System_AudioClear() {}

void System_AudioPushSamples(const s32* samples, int count, float volume) {
	if (!wav) {
		return;
	}
	std::vector<s16> data(count * 2);
	for (int i = 0; i < count * 2; ++i) {
		int v = (int) (samples[i] * volume);
		data[i] = (s16) (v < -32768 ? -32768 : v > 32767 ? 32767 : v);
	}
	put(wav, data.data(), data.size() * 2);
	soundBytes += count * 4;
}

/* ---- Checkpoints ---- */

/* Spreads the lowest BITS bits over 8. */
static uint8_t widen(uint32_t v, int bits) {
	v &= (1 << bits) - 1;
	return (uint8_t) (bits == 4 ? v * 17 : bits == 5 ? v << 3 | v >> 2 : v << 2 | v >> 4);
}

/* Black when the game shows nothing. */
static void takePicture() {
	memset(rgb, 0, sizeof(rgb));
	gpu->FlushPendingDrawing();
	GPUDebugBuffer from;
	if (!gpu->GetCurrentFramebuffer(from, GPU_DBG_FRAMEBUF_DISPLAY, 1)) {
		return;
	}
	const u32* wide = (const u32*) from.GetData();
	const u16* narrow = (const u16*) from.GetData();
	uint8_t* to = rgb;
	for (int i = 0; i < WIDTH * HEIGHT; ++i, to += 3) {
		switch (from.GetFormat()) {
		case GPU_DBG_FORMAT_8888: to[0] = (uint8_t) wide[i]; to[1] = (uint8_t) (wide[i] >> 8); to[2] = (uint8_t) (wide[i] >> 16); break;
		case GPU_DBG_FORMAT_565: to[0] = widen(narrow[i], 5); to[1] = widen(narrow[i] >> 5, 6); to[2] = widen(narrow[i] >> 11, 5); break;
		case GPU_DBG_FORMAT_5551: to[0] = widen(narrow[i], 5); to[1] = widen(narrow[i] >> 5, 5); to[2] = widen(narrow[i] >> 10, 5); break;
		case GPU_DBG_FORMAT_4444: to[0] = widen(narrow[i], 4); to[1] = widen(narrow[i] >> 4, 4); to[2] = widen(narrow[i] >> 8, 4); break;
		default: fail("PPSSPP gave a picture in an unknown format", NULL);
		}
	}
}

static fs::path saves() { return fs::u8path(card) / "PSP" / "SAVEDATA"; }

/* Copies the saves to NAME in the results. Nothing is written while there are none. */
static void copySaves(const wchar_t* name) {
	__UtilityWaitForIO(); /* PPSSPP saves in the background */
	fs::path to = fs::path(out) / name;
	std::error_code error;
	fs::remove_all(to, error); /* of an earlier run */
	if (!error && !fs::is_empty(saves(), error)) {
		fs::copy(saves(), to, fs::copy_options::recursive, error);
	}
	if (error) {
		fail("cannot write the saves", to.c_str());
	}
}

static void checkpoint() {
	writePng(frame, rgb, WIDTH, HEIGHT);
	wchar_t name[32];
	swprintf(name, 32, L"%06u.sav", frame);
	copySaves(name);
	if (options.ram) {
		putAt(frame, L"main.bin", Memory::GetPointerUnchecked(0x08000000), Memory::g_MemorySize);
		putAt(frame, L"vram.bin", Memory::GetPointerUnchecked(0x04000000), Memory::VRAM_SIZE);
		putAt(frame, L"scratchpad.bin", Memory::GetPointerUnchecked(0x00010000), Memory::SCRATCHPAD_SIZE);
	}
}

/* ---- Frames ---- */

static void hold(const Press& p) {
	held = p;
	if (p.x == NO_TOUCH) {
		held.x = held.y = STICK_MIDDLE;
	}
	__CtrlUpdateButtons(p.keys, ~p.keys);
	/* PPSSPP counts from -1 to 1 with up as 1, and rounds up. This gives back the exact number. */
	__CtrlSetAnalogXY(0, (held.x - 128) / 127.5f, (128 - held.y) / 127.5f);
}

static void endFrame() {
	takePicture();
	fprintf(trace, "%u\t%u\t%d,%d\t%016llx\n", frame, held.keys, held.x, held.y, (unsigned long long) fnv1a(rgb, sizeof(rgb)));
}

/* PPSSPP calls this at every vertical blank, a moment before the console reads the buttons for the next frame. */
static void onVblank(void*) {
	if (frame > options.frames) {
		return;
	}
	endFrame();
	if (isCheckpoint(&options, frame)) {
		checkpoint();
	}
	if (++frame <= options.frames) {
		hold(pressAt(&script, frame));
	}
}

/* ---- Start ---- */

static void setUp() {
	g_Config.RestoreDefaults(RestoreSettingsBits::SETTINGS | RestoreSettingsBits::CONTROLS | RestoreSettingsBits::RECENT, false);
	g_Config.bFirstRun = false;
	g_Config.sReportHost.clear();
	g_Config.iDumpFileTypes = 0;
	g_Config.bAutoSaveSymbolMap = false;
	g_Config.bAutoUpgradeFirmware = false;
	g_Config.bLoadPlugins = g_Config.bEnablePlugins = false;
	g_Config.bIgnoreBadMemAccess = false; /* a crash must be seen */
	g_Config.bEnableLogging = true;
	/* The picture: PPSSPP's software renderer, at the console's size, at every vertical blank. */
	g_Config.bSoftwareRendering = true;
	g_Config.iInternalResolution = 1;
	g_Config.iAnisotropyLevel = 0;
	g_Config.iMultiSampleLevel = 0;
	g_Config.bSkipBufferEffects = false;
	g_Config.iFrameSkip = 0;
	g_Config.bRenderDuplicateFrames = true;
	g_Config.bVertexDecoderJit = true;
	g_Config.bEnableSound = true;
	g_Config.iGameVolume = g_Config.iReverbVolume = VOLUMEHI_FULL;
	g_Config.iAltSpeedVolume = -1;
	/* The console. */
	g_Config.iPSPModel = PSP_MODEL_SLIM;
	g_Config.iFirmwareVersion = PSP_DEFAULT_FIRMWARE;
	g_Config.sNickName = "PSP";
	g_Config.sMACAddress = "12:34:56:78:9A:BC";
	g_Config.iLanguage = PSP_SYSTEMPARAM_LANGUAGE_ENGLISH;
	g_Config.iTimeFormat = PSP_SYSTEMPARAM_TIME_FORMAT_24HR;
	g_Config.iDateFormat = PSP_SYSTEMPARAM_DATE_FORMAT_YYYYMMDD;
	g_Config.iButtonPreference = PSP_SYSTEMPARAM_BUTTON_CROSS;
	g_Config.iTimeZoneOffset = 0;
	g_Config.bEnableWlan = false;
	g_Config.bMemStickInserted = true;
	g_Config.iMemStickSizeGB = 16;
	PPSSPP_ID = 1;
}

static void removeCard() {
	std::error_code error;
	if (!card.empty()) {
		fs::remove_all(fs::u8path(card), error);
	}
}

/* The memory stick is a new folder in the PC's temporary folder. It is removed at the end. */
static void makeCard() {
	fs::path to = fs::temp_directory_path() / ("psp-headless-" + std::to_string(GetCurrentProcessId()));
	std::error_code error;
	fs::remove_all(to, error);
	if (!fs::create_directories(to, error)) {
		fail("cannot make this folder", to.c_str());
	}
	card = Path(to.wstring()).ToString();
	atexit(removeCard);
	g_Config.memStickDirectory = Path(card);
	CreateSysDirectories();
	g_Config.nandRootDirectory = Path(card) / "nand";
	if (options.save) {
		if (!fs::is_directory(options.save, error)) {
			fail("--save needs a folder like PSP/SAVEDATA, with a folder in it for each save", options.save);
		}
		fs::copy(options.save, saves(), fs::copy_options::recursive | fs::copy_options::overwrite_existing, error);
		if (error) {
			fail("cannot copy these saves", options.save);
		}
	}
}

/* Homebrew may write next to itself, so it gets a copy on the memory stick. */
static fs::path copyHomebrew(const fs::path& game) {
	bool alone = _wcsicmp(game.filename().c_str(), L"EBOOT.PBP") != 0;
	fs::path name = game.parent_path().filename(); /* some look for their own files by this name */
	fs::path to = fs::u8path(card) / "PSP" / "GAME" / (alone || name.empty() ? "HOMEBREW" : name);
	std::error_code error;
	fs::create_directories(to, error);
	if (alone) {
		fs::copy_file(game, to / game.filename(), error);
	} else {
		uint64_t size = 0;
		for (const auto& entry : fs::recursive_directory_iterator(game.parent_path(), error)) {
			size += entry.is_regular_file(error) ? entry.file_size(error) : 0;
		}
		if (size > 2000000000) {
			fail("everything next to EBOOT.PBP belongs to the game, and that is more than 2 GB here. Put it in a folder of its own", game.c_str());
		}
		fs::copy(game.parent_path(), to, fs::copy_options::recursive, error);
	}
	if (error) {
		fail("cannot copy this game", game.c_str());
	}
	return to / game.filename();
}

/* Many consoles have .iso files, so say what is wrong with this one. */
static bool isDisc(const wchar_t* path) {
	std::string error;
	std::unique_ptr<FileLoader> file(ConstructFileLoader(Path(std::wstring(path))));
	switch (file ? Identify_File(file.get(), &error) : IdentifiedFileType::ERROR_IDENTIFYING) {
	case IdentifiedFileType::PSP_ISO:
	case IdentifiedFileType::PSP_ISO_NP:
		return true;
	case IdentifiedFileType::PSP_PBP:
	case IdentifiedFileType::PSP_ELF:
		return false;
	default:
		fail("this is not a PSP game", path);
		return false;
	}
}

int wmain(int argc, wchar_t** argv) {
	program = "psp-headless";
	options = readOptions(argc, argv, USAGE);
	if (options.bios) {
		fail("--bios is not for the PSP, which works without one", NULL);
	}
	script = readScript(options.input, BUTTONS, BUTTON_COUNT, STICK_PLACES, STICK_PLACES);
	fclose(openFile(options.rom, L"rb"));
	_putenv_s("TZ", "UTC0");
	_tzset();
	SetupCRT(true);
	if (!IsDebuggerPresent()) {
		SetCleanExitOnAssert();
	}
	TimeInit();
	g_Config.Init();
	setUp();
	g_logManager.Init(&g_Config.bEnableLogging, true);
	g_logManager.SetAllLogLevels(LogLevel::LWARNING);
	g_logManager.SetOutputsEnabled(LogOutput::ExternalCallback);
	g_logManager.AddExternalLogCallback(onLog, NULL);
	Core_RegisterDebugOutputListeners(onText, [](const DebugScreenshotDesc&) {});
	net::Init();
	g_threadManager.Init(cpu_info.num_cores, cpu_info.logical_cpu_count);
	wchar_t self[PATH_SIZE];
	GetModuleFileNameW(NULL, self, PATH_SIZE);
	fs::path assets = fs::path(self).parent_path() / "assets";
	if (!fs::is_directory(assets)) {
		fail("PPSSPP's files are missing, run build.py", assets.c_str());
	}
	g_VFS.Register("", new DirectoryReader(Path(assets.wstring())));

	bool disc = isDisc(options.rom);
	makeCard();
	fs::path game = disc ? fs::absolute(options.rom) : copyHomebrew(fs::absolute(options.rom));
	if (!disc) { /* no firmware files here, so PPSSPP must stand in for all of them. Discs bring their own. */
		g_Config.iForceEnableHLE = 0xFFFFFFFF & ~g_Config.iDisableHLE;
	}
	makeOut();
	logFile = create(L"log.txt");

	NullGraphicsContext graphics;
	CoreParameter core;
	core.cpuCore = CPUCore::JIT;
	core.gpuCore = GPUCORE_SOFTWARE;
	core.bUseVertexDecoderJit = true;
	core.graphicsContext = &graphics;
	core.fileToStart = Path(game.wstring());
	core.nandRoot = g_Config.nandRootDirectory;
	core.loadGameConfigs = false;
	core.headLess = true;
	core.fastForward = true;
	core.updateRecent = false;
	core.renderWidth = core.pixelWidth = WIDTH;
	core.renderHeight = core.pixelHeight = HEIGHT;
	Core_SetGraphicsContext(&graphics);
	wav = options.sound ? startWav() : NULL;
	std::string error;
	PSP_InitStart(core);
	while (PSP_InitUpdate(&error) == BootState::Booting) {
		Sleep(1);
	}
	if (!PSP_IsInited()) {
		fprintf(stderr, "%s: PPSSPP cannot start this game: %s\n", program, error.c_str());
		exit(BAD_INPUT);
	}

	trace = create(L"frames.tsv");
	fputs("frame\tkeys\tstick\tpicture\n", trace);
	frame = 1;
	hold(pressAt(&script, frame));
	__DisplayListenFlip(onVblank, NULL);
	const auto& layout = g_Config.GetDisplayLayoutConfig(DeviceOrientation::Landscape);
	gpu->BeginHostFrame(layout);
	clock_t started = clock();
	coreState = CORE_RUNNING_CPU;
	while (coreState == CORE_RUNNING_CPU && frame <= options.frames) {
		PSP_RunLoopFor((int) usToCycles(100000));
		if (coreState == CORE_NEXTFRAME) {
			coreState = CORE_RUNNING_CPU;
			gpu->EndHostFrame();
			gpu->BeginHostFrame(layout);
		}
	}
	double seconds = (double) (clock() - started) / CLOCKS_PER_SEC;
	bool stopped = frame <= options.frames, crashed = stopped && coreState != CORE_POWERDOWN;
	if (stopped) { /* in the middle of a frame */
		endFrame();
		checkpoint();
	} else {
		--frame;
	}
	copySaves(L"end.sav");
	gpu->EndHostFrame();
	uint32_t last = frame;
	PSP_Shutdown(true);

	if (wav) {
		FILE* f = wav;
		wav = NULL;
		finishWav(f, soundBytes);
	}
	finish(trace);
	logLine("game", gameText);
	finish(logFile);
	logFile = NULL;
	printf("%u frames in %.1f s%s\n", last, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : stopped ? ". The game ended itself" : "");
	return crashed ? CRASHED : DONE;
}
