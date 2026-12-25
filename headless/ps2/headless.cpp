/* ps2-headless: plays a PlayStation 2 game without a window or a sound device, and writes down what happened.
 * The same game, BIOS, buttons, memory card and clock give the same result every time. README.md explains the files it writes. */
#include "pcsx2/PrecompiledHeader.h"

#include "common/Assertions.h"
#include "common/Console.h"
#include "common/Error.h"
#include "common/MemorySettingsInterface.h"
#include "common/ProgressCallback.h"
#include "common/RedtapeWindows.h"
#include "common/Threading.h"
#include "pcsx2/Achievements.h"
#include "pcsx2/Config.h"
#include "pcsx2/GS/GSCapture.h"
#include "pcsx2/GS/Renderers/Common/GSRenderer.h"
#include "pcsx2/GameList.h"
#include "pcsx2/Host.h"
#include "pcsx2/ImGui/FullscreenUI.h"
#include "pcsx2/ImGui/ImGuiFullscreen.h"
#include "pcsx2/ImGui/ImGuiManager.h"
#include "pcsx2/Input/InputManager.h"
#include "pcsx2/MTGS.h"
#include "pcsx2/Memory.h"
#include "pcsx2/SIO/Memcard/MemoryCardFile.h"
#include "pcsx2/SIO/Memcard/MemoryCardFolder.h"
#include "pcsx2/SIO/Pad/Pad.h"
#include "pcsx2/SIO/Pad/PadDualshock2.h"
#include "pcsx2/SPU2/spu2.h"
#include "pcsx2/VMManager.h"

#include <filesystem>
#include <mutex>
#include <string>
#include <vector>

#define SOUND_RATE 48000
#define POINTER "STICK:"
#define POINTER2 "RSTICK:"
#include "../common/common.h"

namespace fs = std::filesystem;

static const char USAGE[] =
	"ps2-headless GAME --bios FILE --out FOLDER --frames N [options]\n"
	"  GAME              a disc as .iso, .chd, .cso or .zso, or a program: .elf\n"
	"  --bios FILE       the BIOS of a PlayStation 2, such as scph39001.bin\n"
	"  --input FILE      button script: lines of FRAME BUTTONS, for example \"120 CROSS+RIGHT\", \"130 STICK:255,127+RSTICK:127,0\" or \"140 -\"\n"
	"  --at 60,120,600   write a picture and the memory card after these frames\n"
	"  --every N         the same, after every N frames\n"
	"  --ram             at those frames, also write the console's memory\n"
	"  --save FILE       start with this memory card, a .ps2 file (the file itself is never changed)\n"
	"  --clock SECONDS   the console's clock at the start, in seconds since 1970 (default 946684800: 1 January 2000)\n"
	"  --no-sound        do not write sound.wav\n"
	"Exit code: 0 done, 1 wrong arguments or files, 3 the game crashed\n";

/* In PCSX2's order. */
static const char* const BUTTONS[] = { "UP", "RIGHT", "DOWN", "LEFT", "TRIANGLE", "CIRCLE", "CROSS", "SQUARE", "SELECT", "START", "L1", "L2", "R1", "R2", "L3", "R3" };
static const int BUTTON_COUNT = 16, STICK_PLACES = 256, STICK_MIDDLE = 127;
static const size_t CARD_SIZE = 0x4000 * 528; /* 8 MB, with 16 check bytes for each 512 */

static Options options;
static Script script;
static Press held;
static uint32_t frame;
static FILE *logFile, *trace, *wav;
static uint32_t soundBytes;
static std::mutex logLock;
static fs::path home;           /* the folder that PCSX2 may write in */
static std::vector<uint8_t> card, rgb(640 * 448 * 3);
static uint32_t width = 640, height = 448;
static MemorySettingsInterface settings;

/* ---- log.txt ---- */

/* One line for each message. The folder has another name in every run, so that is left out. */
static void logLine(const char* source, std::string text) {
	const std::u8string name = home.u8string();
	const std::string folder(name.begin(), name.end());
	for (size_t at; !folder.empty() && (at = text.find(folder)) != std::string::npos;) {
		text.replace(at, folder.size(), "PCSX2");
	}
	while (!text.empty() && (text.back() == '\n' || text.back() == '\r' || text.back() == '\0')) {
		text.pop_back();
	}
	for (size_t at; (at = text.find_first_of("\r\n")) != std::string::npos;) {
		text.replace(at, 1, " | ");
	}
	std::lock_guard<std::mutex> guard(logLock);
	if (logFile && !text.empty()) {
		fprintf(logFile, "%u\t%s\t%s\n", frame, source, text.c_str());
		fflush(logFile); /* it should be there when PCSX2 crashes */
	}
}

/* What the game itself prints comes in these two colours. */
static void onLog(LOGLEVEL level, ConsoleColors color, std::string_view message) {
	if (level <= LOGLEVEL_WARNING) {
		logLine("PCSX2", std::string(message));
	} else if (color == Color_Cyan || color == Color_Yellow) {
		logLine(color == Color_Cyan ? "game" : "game-iop", std::string(message));
	}
}

/* PCSX2 would show a window for this. */
void pxOnAssertFail(const char* file, int line, const char* function, const char* message) {
	fprintf(stderr, "%s: PCSX2 gave up in %s: %s\n", program, function ? function : "?", message ? message : "?");
	if (logFile) {
		fflush(logFile);
	}
	TerminateProcess(GetCurrentProcess(), CRASHED);
}

/* ---- Sound. PCSX2 would give it to its video recorder, and this is that. ---- */

void GSCapture::DeliverAudioPacket(const float* samples) {
	if (!wav || !frame || frame > options.frames) {
		return;
	}
	s16 data[64 * 2]; /* AudioStream::CHUNK_SIZE */
	for (int i = 0; i < 64 * 2; ++i) {
		const float v = std::round(samples[i] * 32767.0f);
		data[i] = (s16) std::clamp(v, -32768.0f, 32767.0f);
	}
	put(wav, data, sizeof(data));
	soundBytes += sizeof(data);
}

static Threading::ThreadHandle noThread;
bool GSCapture::BeginCapture(float, GSVector2i, float, std::string) { return false; }
bool GSCapture::DeliverVideoFrame(GSTexture*) { return false; }
void GSCapture::EndCapture() {}
bool GSCapture::IsCapturing() { return false; }
bool GSCapture::IsCapturingVideo() { return false; }
bool GSCapture::IsCapturingAudio() { return false; }
TinyString GSCapture::GetElapsedTime() { return {}; }
const Threading::ThreadHandle& GSCapture::GetEncoderThreadHandle() { return noThread; }
GSVector2i GSCapture::GetSize() { return {}; }
std::string GSCapture::GetNextCaptureFileName() { return {}; }
void GSCapture::Flush() {}
GSCapture::CodecList GSCapture::GetVideoCodecList(const char*) { return {}; }
GSCapture::CodecList GSCapture::GetAudioCodecList(const char*) { return {}; }
GSCapture::FormatList GSCapture::GetVideoFormatList(const char*) { return {}; }

/* ---- Checkpoints ---- */

/* Black when the game shows nothing. */
static void takePicture() {
	std::vector<u32> pixels;
	u32 w, h;
	if (MTGS::SaveMemorySnapshot(0, 0, false, true, &w, &h, &pixels) && w && h) {
		width = w;
		height = h;
		rgb.resize((size_t) w * h * 3);
		uint8_t* to = rgb.data();
		for (const u32 p : pixels) {
			*to++ = (uint8_t) p;
			*to++ = (uint8_t) (p >> 8);
			*to++ = (uint8_t) (p >> 16);
		}
	} else {
		std::fill(rgb.begin(), rgb.end(), (uint8_t) 0);
	}
}

/* Writes the memory card, unless it is still as it was at the start. */
static void writeCard(const wchar_t* name) {
	std::vector<uint8_t> now(card.size());
	if (!FileMcd_Read(0, 0, now.data(), 0, (int) now.size())) {
		fail("cannot read the memory card of the game", NULL);
	}
	if (now == card) {
		std::error_code error;
		fs::remove(fs::path(out) / name, error); /* of an earlier run */
	} else {
		FILE* f = create(name);
		put(f, now.data(), now.size());
		finish(f);
	}
}

static void checkpoint() {
	writePng(frame, rgb.data(), width, height);
	wchar_t name[32];
	swprintf(name, 32, L"%06u.ps2", frame);
	writeCard(name);
	if (options.ram) {
		putAt(frame, L"main.bin", eeMem->Main, Ps2MemSize::MainRam);
		putAt(frame, L"scratchpad.bin", eeMem->Scratch, Ps2MemSize::Scratch);
		putAt(frame, L"iop.bin", iopMem->Main, Ps2MemSize::IopRam);
		MTGS::RunOnGSThread([]() { putAt(frame, L"vram.bin", g_gs_renderer->m_mem.vm8(), 0x400000); });
		MTGS::WaitGS(false, false, false);
	}
}

/* ---- Frames ---- */

/* PCSX2 has one button for each direction. This gives back the exact number: 0 to 126 is left or up, 128 to 255 right or down. */
static void tilt(int place, int low, int high) {
	const int down = place < STICK_MIDDLE ? 2 * (STICK_MIDDLE - place) : 0, up = place > STICK_MIDDLE ? 2 * (place - STICK_MIDDLE) - 1 : 0;
	Pad::SetControllerState(0, low, down ? (down + 0.5f) / 255 : 0);
	Pad::SetControllerState(0, high, up ? (up + 0.5f) / 255 : 0);
}

static void hold(const Press& p) {
	held = p;
	if (p.x == NO_TOUCH) {
		held.x = held.y = STICK_MIDDLE;
	}
	if (p.stickX == NO_TOUCH) {
		held.stickX = held.stickY = STICK_MIDDLE;
	}
	for (int i = 0; i < BUTTON_COUNT; ++i) {
		Pad::SetControllerState(0, i, p.keys >> i & 1 ? 1.0f : 0.0f);
	}
	tilt(held.x, PadDualshock2::PAD_L_LEFT, PadDualshock2::PAD_L_RIGHT);
	tilt(held.y, PadDualshock2::PAD_L_UP, PadDualshock2::PAD_L_DOWN);
	tilt(held.stickX, PadDualshock2::PAD_R_LEFT, PadDualshock2::PAD_R_RIGHT);
	tilt(held.stickY, PadDualshock2::PAD_R_UP, PadDualshock2::PAD_R_DOWN);
}

static void endFrame() {
	takePicture();
	fprintf(trace, "%u\t%u\t%d,%d\t%d,%d\t%016llx\n", frame, held.keys, held.x, held.y, held.stickX, held.stickY, (unsigned long long) fnv1a(rgb.data(), rgb.size()));
}

/* PCSX2 calls this at every vertical blank, before the game hears of it. */
void Host::PumpMessagesOnCPUThread() {
	if (!frame || frame > options.frames) {
		return;
	}
	endFrame();
	if (isCheckpoint(&options, frame)) {
		checkpoint();
	}
	if (++frame <= options.frames) {
		hold(pressAt(&script, frame));
	} else {
		VMManager::SetState(VMState::Stopping);
	}
}

/* ---- What PCSX2 asks from the PC. It gets no window, network or controller. ---- */

void Host::CommitBaseSettingChanges() {}
void Host::LoadSettings(SettingsInterface&, std::unique_lock<std::mutex>&) {}
void Host::CheckForSettingsChanges(const Pcsx2Config&) {}
bool Host::RequestResetSettings(bool, bool, bool, bool, bool) { return false; }
void Host::SetDefaultUISettings(SettingsInterface&) {}
bool Host::LocaleCircleConfirm() { return false; }
std::unique_ptr<ProgressCallback> Host::CreateHostProgressCallback() { return ProgressCallback::CreateNullProgressCallback(); }
void Host::ReportInfoAsync(const std::string_view, const std::string_view) {}
void Host::ReportErrorAsync(const std::string_view title, const std::string_view message) { logLine("PCSX2", std::string(title) + ": " + std::string(message)); }
void Host::OpenURL(const std::string_view) {}
bool Host::CopyTextToClipboard(const std::string_view) { return false; }
std::string Host::GetTextFromClipboard() { return {}; }
void Host::BeginTextInput() {}
void Host::EndTextInput() {}
std::optional<WindowInfo> Host::GetTopLevelWindowInfo() { return Host::AcquireRenderWindow(false); }
void Host::OnInputDeviceConnected(const std::string_view, const std::string_view) {}
void Host::OnInputDeviceDisconnected(const InputBindingKey, const std::string_view) {}
void Host::SetMouseMode(bool, bool) {}
void Host::SetMouseLock(bool) {}
std::optional<WindowInfo> Host::AcquireRenderWindow(bool) {
	WindowInfo none;
	none.surface_width = 640;
	none.surface_height = 480;
	return none;
}
void Host::ReleaseRenderWindow() {}
void Host::BeginPresentFrame() {}
void Host::RequestResizeHostDisplay(s32, s32) {}
void Host::OnVMStarting() {}
void Host::OnVMStarted() {}
void Host::OnVMDestroyed() {}
void Host::OnVMPaused() {}
void Host::OnVMResumed() {}
void Host::OnGameChanged(const std::string&, const std::string&, const std::string&, const std::string&, u32, u32) {}
void Host::OnPerformanceMetricsUpdated() {}
void Host::OnSaveStateLoading(const std::string_view) {}
void Host::OnSaveStateLoaded(const std::string_view, bool) {}
void Host::OnSaveStateSaved(const std::string_view) {}
void Host::RunOnCPUThread(std::function<void()>, bool) {}
void Host::RefreshGameListAsync(bool) {}
void Host::CancelGameListRefresh() {}
bool Host::IsFullscreen() { return false; }
void Host::SetFullscreen(bool) {}
void Host::OnCaptureStarted(const std::string&) {}
void Host::OnCaptureStopped() {}
void Host::RequestExitApplication(bool) {}
void Host::RequestExitBigPicture() {}
void Host::RequestVMShutdown(bool, bool, bool) { VMManager::SetState(VMState::Stopping); }
void Host::OnAchievementsLoginSuccess(const char*, u32, u32, u32) {}
void Host::OnAchievementsLoginRequested(Achievements::LoginRequestReason) {}
void Host::OnAchievementsHardcoreModeChanged(bool) {}
void Host::OnAchievementsRefreshed() {}
bool Host::InBatchMode() { return true; }
bool Host::InNoGUIMode() { return true; }
bool Host::ShouldPreferHostFileSelector() { return false; }
void Host::OpenHostFileSelectorAsync(std::string_view, bool, FileSelectorCallback, FileSelectorFilters, std::string_view) {}
int Host::LocaleSensitiveCompare(std::string_view a, std::string_view b) { return a.compare(b); }
std::string Host::TranslatePluralToString(const char*, const char* message, const char*, int) { return message; }
s32 Host::Internal::GetTranslatedStringImpl(const std::string_view, const std::string_view message, char* to, size_t space) {
	if (message.size() > space) {
		return -1;
	}
	memcpy(to, message.data(), message.size());
	return (s32) message.size();
}
std::optional<u32> InputManager::ConvertHostKeyboardStringToCode(const std::string_view) { return std::nullopt; }
std::optional<std::string> InputManager::ConvertHostKeyboardCodeToString(u32) { return std::nullopt; }
const char* InputManager::ConvertHostKeyboardCodeToIcon(u32) { return nullptr; }
BEGIN_HOTKEY_LIST(g_host_hotkeys)
END_HOTKEY_LIST()

/* ---- Start ---- */

static std::string utf8(const fs::path& path) {
	const std::u8string text = path.u8string();
	return std::string(text.begin(), text.end());
}

static void setUp() {
	SettingsInterface& s = settings;
	Host::Internal::SetBaseSettingsLayer(&s);
	VMManager::SetDefaultSettings(s, true, true, true, false, false);
	s.SetBoolValue("Logging", "EnableFileLogging", false);
	s.SetBoolValue("Logging", "EnableLogWindow", true); /* else it does not listen to the game */
	s.SetBoolValue("Logging", "EnableTimestamps", false);
	s.SetBoolValue("Logging", "EnableEEConsole", true);
	s.SetBoolValue("Logging", "EnableIOPConsole", true);
	s.SetBoolValue("EmuCore", "EnableDiscordPresence", false);
	s.SetBoolValue("EmuCore", "InhibitScreensaver", false);
	s.SetBoolValue("EmuCore", "WarnAboutUnsafeSettings", false);
	s.SetBoolValue("Achievements", "Enabled", false);
	s.SetBoolValue("InputSources", "SDL", false);
	s.SetBoolValue("InputSources", "XInput", false);
	s.SetBoolValue("InputSources", "DInput", false);
	s.SetBoolValue("DEV9/Eth", "EthEnable", false);
	s.SetBoolValue("DEV9/Hdd", "HddEnable", false);
	/* The same in every run: the clock, and no second thread for the vector unit. */
	const time_t start = (time_t) options.clock;
	tm t;
	gmtime_s(&t, &start);
	s.SetBoolValue("EmuCore", "ManuallySetRealTimeClock", true);
	s.SetIntValue("EmuCore", "RtcYear", t.tm_year - 100);
	s.SetIntValue("EmuCore", "RtcMonth", t.tm_mon + 1);
	s.SetIntValue("EmuCore", "RtcDay", t.tm_mday);
	s.SetIntValue("EmuCore", "RtcHour", t.tm_hour);
	s.SetIntValue("EmuCore", "RtcMinute", t.tm_min);
	s.SetIntValue("EmuCore", "RtcSecond", t.tm_sec);
	s.SetBoolValue("EmuCore/Speedhacks", "vuThread", false);
	s.SetBoolValue("EmuCore/CPU/Recompiler", "PauseOnTLBMiss", true); /* a crash must be seen */
	/* The picture: PCSX2's software renderer, and Windows' own software for Direct3D, so the graphics card does not matter. */
	s.SetIntValue("EmuCore/GS", "Renderer", (int) GSRendererType::SW);
	s.SetStringValue("EmuCore/GS", "Adapter", "Microsoft Basic Render Driver");
	s.SetBoolValue("EmuCore/GS", "VsyncEnable", false);
	/* Sound goes to GSCapture above. */
	s.SetStringValue("SPU2/Output", "Backend", "Null");
	/* One controller and one memory card. */
	s.SetStringValue("Pad1", "Type", "DualShock2");
	s.SetFloatValue("Pad1", "AxisScale", 1);
	s.SetFloatValue("Pad1", "Deadzone", 0);
	s.SetFloatValue("Pad1", "ButtonDeadzone", 0);
	s.SetStringValue("Pad2", "Type", "None");
	s.SetBoolValue("MemoryCards", "Slot1_Enable", true);
	s.SetStringValue("MemoryCards", "Slot1_Filename", "card.ps2");
	s.SetBoolValue("MemoryCards", "Slot2_Enable", false);
	s.SetStringValue("Filenames", "BIOS", "bios.bin");
	VMManager::Internal::LoadStartupSettings();
}

static void removeHome() {
	std::error_code error;
	if (!home.empty()) {
		fs::remove_all(home, error);
	}
}

static void copyBios() {
	std::error_code error;
	const fs::path from = options.bios, to = home / "bios";
	const uintmax_t size = fs::file_size(from, error);
	if (error || size < 0x100000 || size > 0x800000) {
		fail("--bios needs the BIOS of a PlayStation 2, of 4 MB", options.bios);
	}
	fs::create_directories(to, error);
	fs::copy_file(from, to / "bios.bin", error);
	for (const wchar_t* part : { L"rom1", L"rom2", L"erom" }) { /* its DVD player and more. Settings (.nvm) stay behind: every run starts with new ones. */
		std::error_code missing;
		fs::copy_file(fs::path(from).replace_extension(part), to / fs::path(L"bios").replace_extension(part), missing);
	}
	if (error) {
		fail("cannot copy this BIOS", options.bios);
	}
}

/* An empty card that is already formatted: some games refuse a new one and do not offer to format it. */
static void formatCard() {
	const uint32_t clusters = 0x2000, fatAt = 9, dataAt = fatAt + clusters / 256, dataEnd = clusters - 16 - dataAt; /* of 1024 bytes */
	card.assign(CARD_SIZE, 0xFF);
	const auto page = [](uint32_t number, const void* data) {
		uint8_t* to = &card[number * 528];
		memcpy(to, data, 512);
		memset(to + 512, 0, 16);
		for (int i = 0; i < 4; ++i) {
			FolderMemoryCard::CalculateECC(to + 512 + i * 3, to + i * 128);
		}
	};
	uint8_t raw[512];
	memset(raw, 0xFF, sizeof(raw));
	superblock& first = *(superblock*) raw;
	memcpy(first.magic, "Sony PS2 Memory Card Format ", 28);
	memcpy(first.version, "1.2.0.0\0\0\0\0", 12);
	first.page_len = 512;
	first.pages_per_cluster = 2;
	first.pages_per_block = 16;
	first.unused = 0xFF00;
	first.clusters_per_card = clusters;
	first.alloc_offset = dataAt;
	first.alloc_end = dataEnd;
	first.rootdir_cluster = 0;
	first.backup_block1 = clusters / 8 - 1;
	first.backup_block2 = clusters / 8 - 2;
	memset(first.ifc_list, 0, sizeof(first.ifc_list));
	first.ifc_list[0] = 8;
	first.card_type = 2;
	first.card_flags = 0x2B;
	page(0, raw);
	/* Cluster 8 says where the table is, the table says which clusters are free. */
	uint32_t places[256], table[256];
	memset(places, 0xFF, sizeof(places));
	for (uint32_t i = 0; i < clusters / 256; ++i) {
		places[i] = fatAt + i;
		for (uint32_t j = 0; j < 256; ++j) {
			const uint32_t cluster = i * 256 + j;
			table[j] = cluster && cluster < dataEnd ? 0x7FFFFFFF : 0xFFFFFFFF;
		}
		page((fatAt + i) * 2, table);
		page((fatAt + i) * 2 + 1, table + 128);
	}
	page(16, places);
	page(17, places + 128);
	/* The top folder, with itself and its parent in it. */
	const time_t start = (time_t) options.clock;
	tm t;
	gmtime_s(&t, &start);
	for (int i = 0; i < 2; ++i) {
		MemoryCardFileEntry entry = {};
		entry.entry.data.mode = i ? 0xA426 : 0x8427;
		entry.entry.data.length = i ? 0 : 2;
		entry.entry.data.timeCreated = { 0, (u8) t.tm_sec, (u8) t.tm_min, (u8) t.tm_hour, (u8) t.tm_mday, (u8) (t.tm_mon + 1), (u16) (t.tm_year + 1900) };
		entry.entry.data.timeModified = entry.entry.data.timeCreated;
		memcpy(entry.entry.data.name, "..", i + 1);
		page(dataAt * 2 + i, entry.entry.raw);
	}
}

/* PCSX2 only sees copies of the BIOS and the memory card, in a new folder in the PC's temporary folder. It is removed at the end. */
static void makeHome() {
	const fs::path to = fs::temp_directory_path() / ("ps2-headless-" + std::to_string(GetCurrentProcessId()));
	std::error_code error;
	fs::remove_all(to, error);
	if (!fs::create_directories(to / "memcards", error)) {
		fail("cannot make this folder", to.c_str());
	}
	home = to;
	atexit(removeHome);
	copyBios();
	formatCard();
	if (options.save) {
		size_t size;
		uint8_t* data = readFile(options.save, 0x10800000, &size);
		if (size < CARD_SIZE || size % 528) {
			fail("--save needs a memory card as PCSX2 has it, a .ps2 file of 8650752 bytes or more", options.save);
		}
		card.assign(data, data + size);
		free(data);
	}
	FILE* f = openFile((home / "memcards/card.ps2").c_str(), L"wb");
	put(f, card.data(), card.size());
	finish(f);
}

int wmain(int argc, wchar_t** argv) {
	program = "ps2-headless";
	options = readOptions(argc, argv, USAGE);
	if (!options.bios) {
		fail("a PlayStation 2 needs its BIOS, add --bios FILE", NULL);
	}
	script = readScript(options.input, BUTTONS, BUTTON_COUNT, STICK_PLACES, STICK_PLACES);
	fclose(openFile(options.rom, L"rb"));
	wchar_t self[PATH_SIZE];
	GetModuleFileNameW(NULL, self, PATH_SIZE);
	const fs::path assets = fs::path(self).parent_path() / "assets";
	if (!fs::is_directory(assets)) {
		fail("PCSX2's files are missing, run build.py", assets.c_str());
	}
	std::error_code missing;
	const bool isProgram = fs::path(options.rom).extension() == L".elf";
	if (fs::file_size(options.rom, missing) < 0x34) {
		fail("this is not a PlayStation 2 game", options.rom);
	}
	if (isProgram) {
		uint8_t head[20];
		FILE* f = openFile(options.rom, L"rb");
		const size_t size = fread(head, 1, sizeof(head), f);
		fclose(f);
		if (size != sizeof(head) || memcmp(head, "\x7f" "ELF\1\1", 6) || head[18] != 8) {
			fail("this is not a PlayStation 2 game", options.rom);
		}
	}
	const char* problem;
	if (!VMManager::PerformEarlyHardwareChecks(&problem)) {
		fail(problem, NULL);
	}
	makeHome();
	makeOut();
	logFile = create(L"log.txt");
	Log::SetHostOutputLevel(LOGLEVEL_INFO, onLog);
	EmuFolders::AppRoot = utf8(fs::path(self).parent_path());
	EmuFolders::Resources = utf8(assets);
	size_t fontSize; /* PCSX2 does not start without a font for its messages */
	const uint8_t* font = readFile((assets / "fonts/Roboto-Regular.ttf").c_str(), 1 << 24, &fontSize);
	ImGuiManager::SetFonts({ { { font, fontSize }, {}, nullptr, false } });
	EmuFolders::DataRoot = EmuFolders::Settings = utf8(home);
	setUp();
	if (!VMManager::Internal::CPUThreadInitialize()) {
		fail("PCSX2 cannot start", NULL);
	}
	VMManager::ApplySettings();
	wav = options.sound ? startWav() : NULL;
	SPU2::SetAudioCaptureActive(true);

	VMBootParameters boot;
	boot.filename = utf8(fs::absolute(options.rom));
	boot.fast_boot = true;
	boot.start_unlimited = true;
	Error error;
	const bool started = VMManager::Initialize(boot, &error) == VMBootResult::StartupSuccess;
	if (!started || (!isProgram && VMManager::GetDiscELF().empty())) {
		if (started) {
			fprintf(stderr, "%s: this is not a PlayStation 2 game: %ls\n", program, options.rom);
		} else {
			fprintf(stderr, "%s: PCSX2 cannot start this game: %s\n", program, error.GetDescription().c_str());
		}
		fflush(stderr);
		removeHome();
		_exit(BAD_INPUT); /* PCSX2 cannot tidy up a start that failed */
	}
	trace = create(L"frames.tsv");
	fputs("frame\tkeys\tstick\trstick\tpicture\n", trace);
	frame = 1;
	hold(pressAt(&script, frame));
	const ULONGLONG begin = GetTickCount64();
	VMManager::SetState(VMState::Running);
	while (VMManager::GetState() == VMState::Running) {
		VMManager::Execute();
	}
	const double seconds = (GetTickCount64() - begin) / 1000.0;
	const bool stopped = frame <= options.frames, crashed = stopped && VMManager::GetState() == VMState::Paused;
	if (stopped) { /* in the middle of a frame */
		endFrame();
		checkpoint();
	} else {
		--frame;
	}
	writeCard(L"end.ps2");
	const uint32_t last = frame;
	frame = 0;
	VMManager::Shutdown(false);
	VMManager::Internal::CPUThreadShutdown();
	Log::SetHostOutputLevel(LOGLEVEL_NONE, nullptr);
	if (wav) {
		finishWav(wav, soundBytes);
	}
	finish(trace);
	finish(logFile);
	logFile = NULL;
	printf("%u frames in %.1f s%s\n", last, seconds, crashed ? ". THE GAME CRASHED, see log.txt" : stopped ? ". The game ended itself" : "");
	fflush(stdout);
	return crashed ? CRASHED : DONE;
}
