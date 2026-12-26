/* 3ds-headless: plays a Nintendo 3DS game without a window or a sound device, and writes down what happened.
 * The same game, buttons, save and clock give the same result every time. README.md explains the files it writes. */
#include <filesystem>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

#include "common/file_util.h"
#include "common/logging/backend.h"
#include "common/logging/filter.h"
#include "common/logging/log.h"
#include "common/settings.h"
#include "core/core.h"
#include "core/core_timing.h"
#include "core/dumping/backend.h"
#include "core/frontend/applets/default_applets.h"
#include "core/frontend/emu_window.h"
#include "core/frontend/input.h"
#include "core/hle/kernel/kernel.h"
#include "core/hle/kernel/process.h"
#include "core/hle/service/hid/hid.h"
#include "core/hle/service/service.h"
#include "core/memory.h"
#include "video_core/gpu.h"
#include "video_core/renderer_software/renderer_software.h"

#include <winsock2.h>
#include <windows.h>

#define SOUND_RATE 32728
#define STICK_EDGE 154
#define MEMORY
#include "../common/common.h"
#include "stubs/pinned.h"

namespace fs = std::filesystem;
using Status = Core::System::ResultStatus;

static const int WIDTH = 400, HEIGHT = 480, SCREEN = 240, BOTTOM_WIDTH = 320;

static const char USAGE[] =
	"3ds-headless GAME --out FOLDER --frames N [options]\n"
	"  GAME              a decrypted cartridge or program: .3ds, .cci, .cxi, .app, .3dsx, .elf or .axf\n"
	"  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 A+RIGHT\", \"130 TOUCH:160,120\", \"140 STICK:0,154\" or \"150 -\"\n"
	"  --at 60,120,600   write a picture and the saves after these frames\n"
	"  --every N         the same, after every N frames\n"
	"  --ram             at those frames, also write the console's memory (262 MB each time)\n"
	"  --save FOLDER     start with what is in this folder on the SD card, saves included (the folder itself is never changed)\n"
	"  --clock SECONDS   the console's clock at the start, in seconds since 1970 (default 946684800: 1 January 2000)\n"
	"  --no-sound        do not write sound.wav\n"
	MEMORY_USAGE
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* The console's own button bits. Those without a name are not buttons. */
static const char* const BUTTONS[] = { "A", "B", "SELECT", "START", "RIGHT", "LEFT", "UP", "DOWN", "R", "L", "X", "Y", "", "", "ZL", "ZR" };
static const int BUTTON_COUNT = 16, ZL = 14, ZR = 15;

static Options options;
static Script script;
static Press held;
static uint32_t frame;
static bool ended; /* the game has left */
static FILE *logFile, *trace, *wav;
static uint32_t soundBytes;
static std::vector<std::array<s16, 2>> sound; /* of this frame */
static std::recursive_mutex logLock;
static std::string console; /* the folder with the console's SD card and built-in memory */
static uint8_t rgb[WIDTH * HEIGHT * 3];

static Core::System& threeDs() { return Core::System::GetInstance(); }

/* ---- log.txt ---- */

/* One line for each message. The console's folder has another name in every run, so that is left out. */
static void logLine(const char* source, std::string text) {
	for (size_t at; !console.empty() && (at = text.find(console)) != std::string::npos;) {
		text.replace(at, console.size(), "3ds:/");
	}
	while (!text.empty() && (text.back() == '\n' || text.back() == '\r' || text.back() == '\0')) {
		text.pop_back();
	}
	for (size_t at; (at = text.find('\n')) != std::string::npos;) {
		text.replace(at, 1, " | ");
	}
	std::lock_guard guard(logLock);
	if (logFile && !text.empty()) {
		fprintf(logFile, "%u\t%s\t%s\n", frame, source, text.c_str());
	}
}

/* In place of Azahar's own logging/backend.cpp. */
namespace Common::Log {
void Initialize(std::string_view) {}
void Start() {}
void Stop() {}
void DisableLoggingInTests() {}
void SetGlobalFilter(const Filter&) {}
bool SetRegexFilter(const std::string&) { return true; }
void SetColorConsoleBackendEnabled(bool) {}

void FmtLogMessageImpl(Class part, Level level, const char*, unsigned int, const char*, fmt::string_view format, const fmt::format_args& args) {
	bool game = part == Class::Debug_Emulated;
	if (logFile && (game || level >= Level::Warning)) {
		logLine(game ? "game" : GetLogClassName(part), fmt::vformat(format, args));
	}
}
} // namespace Common::Log

/* ---- In place of the PC's clock, chance and network, see stubs/pinned.h ---- */

int64_t headlessNanoseconds() { return threeDs().CoreTiming().GetGlobalTimeUs().count() * 1000; }
time_t headlessTime() { return (time_t) (options.clock + threeDs().CoreTiming().GetGlobalTimeUs().count() / 1000000); }
unsigned headlessSeed() { static unsigned seed; return ++seed; }
void headlessNoNetwork() { WSASetLastError(WSAENETDOWN); }

/* ---- Buttons ---- */

/* ZL and ZR of a New 3DS. The other buttons go straight to the console, see hold. */
struct Trigger : Input::ButtonDevice {
	uint32_t bit;
	explicit Trigger(int number) : bit(1u << number) {}
	bool GetStatus() const override { return held.keys & bit; }
};

struct Triggers : Input::Factory<Input::ButtonDevice> {
	std::unique_ptr<Input::ButtonDevice> Create(const Common::ParamPackage& what) override { return std::make_unique<Trigger>(what.Get("bit", 0)); }
};

static void hold(const Press& p) {
	held = p;
	Service::HID::Module::InputOverride to;
	to.buttons = p.keys & ~(1u << ZL | 1u << ZR);
	to.touch_pressed = p.x != NO_TOUCH;
	to.touch_x = (u16) (to.touch_pressed ? p.x : 0);
	to.touch_y = (u16) (to.touch_pressed ? p.y : 0);
	to.circle_pad_set = true;
	to.circle_pad_x = (s16) p.stickX;
	to.circle_pad_y = (s16) p.stickY;
	if (auto hid = Service::HID::GetModule(threeDs())) {
		hid->SetInputOverride(to);
	}
}

/* ---- Sound ---- */

/* Azahar gives every sample to whoever records a video. */
struct Recorder : VideoDumper::NullBackend {
	bool IsDumping() const override { return wav != NULL; }
	void AddAudioSample(const std::array<s16, 2>& sample) override { sound.push_back(sample); }
};

static void writeSound() {
	if (wav) {
		put(wav, sound.data(), sound.size() * 4);
		soundBytes += (uint32_t) sound.size() * 4;
	}
	sound.clear();
}

/* ---- Memory ---- */

/* The game, when it has all of this memory. */
static std::shared_ptr<Kernel::Process> gameWith(uint32_t at, uint32_t size) {
	auto list = threeDs().Kernel().GetProcessList();
	if (list.empty() || at + (uint64_t) size > 0x100000000) {
		return nullptr;
	}
	for (uint64_t page = at & ~(uint64_t) Memory::CITRA_PAGE_MASK; page < at + (uint64_t) size; page += Memory::CITRA_PAGE_SIZE) {
		if (!threeDs().Memory().IsValidVirtualAddress(*list[0], (VAddr) page)) {
			return nullptr;
		}
	}
	return list[0];
}

static bool readMemory(uint32_t at, void* to, uint32_t size) {
	auto game = gameWith(at, size);
	if (game) {
		threeDs().Memory().ReadBlock(*game, at, to, size);
	}
	return game != nullptr;
}

static bool writeMemory(uint32_t at, const void* from, uint32_t size) {
	auto game = gameWith(at, size);
	if (game) {
		threeDs().Memory().WriteBlock(*game, at, from, size);
	}
	return game != nullptr;
}

/* ---- Checkpoints ---- */

/* The top screen, and under it the bottom screen in the middle. The console draws its screens on their side: each line of memory is a column. */
static void drawScreen(VideoCore::ScreenId which, int width, int top) {
	const auto& from = static_cast<SwRenderer::RendererSoftware&>(threeDs().GPU().Renderer()).Screen(which);
	if ((int) from.width < SCREEN || (int) from.height < width) {
		return; /* off */
	}
	int step = from.height / width; /* 2 when the game draws the top screen 800 wide */
	for (int y = 0; y < SCREEN; ++y) {
		uint8_t* to = rgb + ((top + y) * WIDTH + (WIDTH - width) / 2) * 3;
		for (int x = 0; x < width; ++x, to += 3) {
			/* Some games have unused pixels after each column. Azahar counts from that end. */
			memcpy(to, &from.pixels[((from.width - SCREEN + y) * (size_t) from.height + x * step) * 4], 3);
		}
	}
}

static void takePicture() {
	memset(rgb, 0, sizeof(rgb));
	drawScreen(VideoCore::ScreenId::TopLeft, WIDTH, 0);
	drawScreen(VideoCore::ScreenId::Bottom, BOTTOM_WIDTH, SCREEN);
}

static fs::path card() { return fs::u8path(console) / "sdmc"; }

/* A game's saves lie deep in folders with long names, more than the 260 letters that Windows normally allows. */
static fs::path longPath(const fs::path& p) { return L"\\\\?\\" + fs::absolute(p).make_preferred().wstring(); }

/* Copies the files of the SD card to NAME in the results. Nothing is written while there are none. */
static void copyCard(const wchar_t* name) {
	fs::path from = longPath(card()), to = longPath(fs::path(out) / name);
	std::error_code error;
	fs::remove_all(to, error); /* of an earlier run */
	for (const auto& entry : fs::recursive_directory_iterator(from, error)) {
		if (entry.is_regular_file(error)) {
			fs::path copy = to / entry.path().lexically_relative(from);
			fs::create_directories(copy.parent_path(), error);
			if (!error) {
				fs::copy_file(entry.path(), copy, error);
			}
		}
		if (error) {
			break;
		}
	}
	if (error) {
		fprintf(stderr, "%s: cannot write the saves: %s\n", program, error.message().c_str());
		exit(BAD_INPUT);
	}
}

static void checkpoint() {
	writePng(frame, rgb, WIDTH, HEIGHT);
	wchar_t name[32];
	swprintf(name, 32, L"%06u.sav", frame);
	copyCard(name);
	if (options.ram) {
		auto& memory = threeDs().Memory();
		putAt(frame, L"main.bin", memory.GetFCRAMPointer(0), Memory::FCRAM_N3DS_SIZE);
		putAt(frame, L"vram.bin", memory.GetPhysicalPointer(Memory::VRAM_PADDR), Memory::VRAM_SIZE);
		putAt(frame, L"dsp.bin", memory.GetPhysicalPointer(Memory::DSP_RAM_PADDR), Memory::DSP_RAM_SIZE);
	}
}

/* ---- Frames ---- */

static void endFrame() {
	takePicture();
	writeSound();
	char touch[16] = "-";
	if (held.x != NO_TOUCH) {
		snprintf(touch, sizeof(touch), "%d,%d", held.x, held.y);
	}
	fprintf(trace, "%u\t%u\t%s\t%d,%d\t%016llx\n", frame, held.keys, touch, held.stickX, held.stickY, (unsigned long long) fnv1a(rgb, sizeof(rgb)));
}

/* Azahar asks its window for news at every vertical blank, a moment before the console reads the buttons for the next frame. */
struct Window : Frontend::EmuWindow {
	void PollEvents() override {
		if (ended || frame > options.frames) {
			return;
		}
		if (threeDs().Kernel().GetProcessList().empty()) {
			ended = true;
			return;
		}
		endFrame();
		followMemory(frame);
		if (isCheckpoint(&options, frame)) {
			checkpoint();
		}
		setAlways();
		if (++frame <= options.frames) {
			hold(pressAt(&script, frame));
		}
	}
};

/* ---- Start and end ---- */

static void removeConsole() {
	std::error_code error;
	if (!console.empty()) {
		fs::remove_all(longPath(fs::u8path(console)), error);
	}
}

/* The console's SD card and built-in memory are a new folder in the PC's temporary folder. It is removed at the end. */
static void makeConsole() {
	fs::path to = fs::temp_directory_path() / ("3ds-headless-" + std::to_string(GetCurrentProcessId()));
	std::error_code error;
	fs::remove_all(longPath(to), error);
	if (!fs::create_directories(to / "sdmc", error)) {
		fail("cannot make this folder", to.c_str());
	}
	std::u8string name = to.generic_u8string() + u8"/";
	console.assign(name.begin(), name.end());
	atexit(removeConsole);
	FileUtil::SetUserPath(console);
	if (options.save) {
		if (!fs::is_directory(options.save, error)) {
			fail("--save needs a folder like the SD card: an earlier end.sav, or one with \"Nintendo 3DS\" in it", options.save);
		}
		fs::copy(longPath(options.save), longPath(card()), fs::copy_options::recursive | fs::copy_options::overwrite_existing, error);
		if (error) {
			fail("cannot copy these saves", options.save);
		}
	}
}

static void setUp() {
	auto& s = Settings::values;
	/* The console. */
	s.is_new_3ds = true;
	s.region_value = Settings::REGION_VALUE_AUTO_SELECT;
	s.lle_applets = false; /* those need Nintendo's system files, and so would these */
	for (const auto& part : Service::service_module_map) {
		s.lle_modules.emplace(part.name, false);
	}
	s.init_clock = Settings::InitClock::FixedTime;
	s.init_time = (u64) options.clock;
	s.init_ticks_type = Settings::InitTicks::Fixed;
	s.init_ticks_override = 0;
	s.battery_state_source = Settings::BatteryLevelSource::Fixed;
	s.battery_level = 4;
	s.enable_exception_handler = true; /* a crash must be seen */
	s.plugin_loader_enabled = s.allow_plugin_loader = false;
	/* Everything in turn, not beside each other. */
	s.deterministic_async_operations = true;
	s.async_fs_operations = false;
	s.frame_limit = 0;
	s.use_cpu_jit = s.use_shader_jit = true;
	/* The picture: Azahar's software renderer. */
	s.graphics_api = Settings::GraphicsAPI::Software;
	s.use_hw_shader = false;
	s.use_disk_shader_cache = false;
	s.resolution_factor = 1;
	s.custom_textures = s.dump_textures = false;
	/* The sound: Azahar's own sound chip, straight to Recorder. */
	s.audio_emulation = Settings::AudioEmulation::HLE;
	s.enable_audio_stretching = s.enable_realtime_audio = false;
	s.output_type = AudioCore::SinkType::Null;
	s.input_type = AudioCore::InputType::Null;
	s.camera_name.fill("blank");
	s.camera_flip.fill(0);
	/* Buttons. */
	Input::RegisterFactory<Input::ButtonDevice>("script", std::make_shared<Triggers>());
	auto& buttons = s.current_input_profile.buttons;
	buttons[Settings::NativeButton::ZL] = "engine:script,bit:" + std::to_string(ZL);
	buttons[Settings::NativeButton::ZR] = "engine:script,bit:" + std::to_string(ZR);
}

static void finishFiles() {
	if (wav) {
		writeSound();
		FILE* f = wav;
		wav = NULL;
		finishWav(f, soundBytes);
	}
	if (trace) {
		finish(trace);
		trace = NULL;
	}
	finishFollow();
	std::lock_guard guard(logLock);
	if (logFile) {
		finish(logFile);
		logFile = NULL;
	}
}

/* A game did something that Azahar did not expect. */
static void giveUp(const char* why) {
	if (!frame) {
		fprintf(stderr, "%s: this is not a 3DS game that Azahar can start (%s): %ls\n", program, why, options.rom ? options.rom : L"");
	} else {
		fprintf(stderr, "%s: Azahar itself stopped in frame %u (%s), see log.txt\n", program, frame, why);
	}
	fflush(stderr);
	finishFiles();
	removeConsole();
	TerminateProcess(GetCurrentProcess(), frame ? CRASHED : BAD_INPUT);
}

static LONG WINAPI onBreak(EXCEPTION_POINTERS* what) {
	char code[16];
	snprintf(code, sizeof(code), "%08lx", what->ExceptionRecord->ExceptionCode);
	giveUp(code);
	return EXCEPTION_EXECUTE_HANDLER;
}

[[noreturn]] static void cannotStart(Status status) {
	switch (status) {
	case Status::ErrorLoader_ErrorEncrypted:
		fail("this game is encrypted. It must be decrypted first, on the console it belongs to", options.rom);
	case Status::ErrorLoader_ErrorGbaTitle:
		fail("this is a Game Boy Advance game for the 3DS, which only a real 3DS can play", options.rom);
	default:
		fprintf(stderr, "%s: this is not a 3DS game that Azahar can start (its error %u): %ls\n", program, (unsigned) status, options.rom);
		exit(BAD_INPUT);
	}
}

static int play(int argc, wchar_t** argv) {
	options = readOptions(argc, argv, USAGE);
	if (options.bios) {
		fail("--bios is not for the 3DS, which works without one", NULL);
	}
	script = readScript(options.input, BUTTONS, BUTTON_COUNT, BOTTOM_WIDTH, SCREEN);
	fclose(openFile(options.rom, L"rb"));
	_putenv_s("TZ", "UTC0");
	_tzset();
	SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
	SetUnhandledExceptionFilter(onBreak);

	makeConsole();
	setUp();
	makeOut();
	logFile = create(L"log.txt");
	auto& system = threeDs();
	Frontend::RegisterDefaultApplets(system);
	system.RegisterVideoDumper(std::make_shared<Recorder>());
	static Window window;
	std::u8string game = fs::absolute(options.rom).generic_u8string();
	Status status = system.Load(window, std::string(game.begin(), game.end()));
	if (status != Status::Success) {
		cannotStart(status);
	}

	wav = options.sound ? startWav() : NULL;
	trace = create(L"frames.tsv");
	fputs("frame\tkeys\ttouch\tstick\tpicture\n", trace);
	frame = 1;
	hold(pressAt(&script, frame));
	clock_t started = clock();
	while (status == Status::Success && !ended && frame <= options.frames) {
		status = system.RunLoop();
	}
	double seconds = (double) (clock() - started) / CLOCKS_PER_SEC;
	bool stopped = frame <= options.frames, crashed = stopped && !ended && status != Status::ShutdownRequested;
	if (stopped) { /* in the middle of a frame */
		endFrame();
		checkpoint();
	} else {
		--frame;
	}
	copyCard(L"end.sav");
	uint32_t last = frame;
	finishFiles();
	system.Shutdown();
	printf("%u frames in %.1f s%s\n", last, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : stopped ? ". The game ended itself" : "");
	return crashed ? CRASHED : DONE;
}

int wmain(int argc, wchar_t** argv) {
	program = "3ds-headless";
	try {
		return play(argc, argv);
	} catch (const std::exception& e) {
		giveUp(e.what());
	}
	return CRASHED;
}
