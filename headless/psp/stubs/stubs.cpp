/* The few functions that PPSSPP's core calls in the files that CMakeLists.txt leaves out. */
#include "ppsspp_config.h"

#include "Common/GPU/GraphicsContext.h"
#include "Common/File/DiskFree.h"
#include "Common/GPU/OpenGL/GLFeatures.h"
#include "Common/GPU/Shader.h"
#include "Common/GPU/ShaderTranslation.h"
#include "Common/GPU/Vulkan/VulkanLoader.h"
#include "Common/VR/PPSSPPVR.h"
#include "Core/Core.h"
#include "Core/HLE/AdhocTransport.h"
#include "Core/MIPS/MIPSAsm.h"
#include "Core/RetroAchievements.h"
#include "Core/Util/PortManager.h"
#include "GPU/GPU.h"
#include "GPU/GPUCommon.h"
#include "GPU/Null/GPU_Null.h"
#include "GPU/Software/SoftGpu.h"
#include "Windows/CaptureDevice.h"

/* GPU/GPU.cpp, with only the software renderer. */
GPUStatistics gpuStats;
GPUCommon *gpu;
bool GPU_Init(GPUCore, GraphicsContext *context, Draw::DrawContext *draw) {
	gpu = new SoftGPU(context, draw);
	return true;
}
void GPU_Shutdown() {
	delete gpu;
	gpu = nullptr;
}
const char *RasterChannelToString(RasterChannel channel) { return channel == RASTER_COLOR ? "COLOR" : "DEPTH"; }

void ShaderTranslationInit() {}
void ShaderTranslationShutdown() {}
ShaderLanguageDesc::ShaderLanguageDesc(ShaderLanguage language) { Init(language); }
void ShaderLanguageDesc::Init(ShaderLanguage language) { shaderLanguage = language; }
const char *ShaderLanguageAsString(ShaderLanguage) { return "none"; }
const char *ShaderStageAsString(ShaderStage) { return "none"; }
bool TranslateShader(std::string *, ShaderLanguage, const ShaderLanguageDesc &, TranslatedShaderMetadata *, std::string, ShaderLanguage, ShaderStage, std::string *) { return false; }

bool MipsAssembleOpcode(std::string_view, DebugInterface *, u32, std::string *error) {
	*error = "no assembler";
	return false;
}

PortManager g_PortManager;
void __UPnPInit(unsigned int) {}
void __UPnPShutdown() {}
void UPnP_Add(const char *, unsigned short, unsigned short) {}
void UPnP_Remove(const char *, unsigned short) {}
void UPnP_Notify() {}

/* Playing with other consoles. WLAN is switched off, so PPSSPP does not get this far. */
void RelayTransport::CloseHostSocket(AdhocSocket *) {}
void RelayTransport::Poll() {}
int RelayTransport::PdpCreate(const SceNetEtherAddr *, int, int, u32, bool, bool) { return -1; }
int RelayTransport::PdpDelete(int) { return -1; }
int RelayTransport::PdpSendTo(int, const SceNetEtherAddr *, uint16_t, const sockaddr_in &, const void *, int, int *) { return -1; }
bool RelayTransport::PdpTakeDatagram(int, SceNetEtherAddr *, uint16_t *, std::vector<u8> &) { return false; }
int RelayTransport::PtpOpen(const SceNetEtherAddr *, int, const SceNetEtherAddr *, int, int, int, int, int) { return -1; }
int RelayTransport::PtpListen(const SceNetEtherAddr *, int, int, int, int, int, bool, int) { return -1; }
int RelayTransport::PtpClose(int) { return -1; }
int RelayTransport::PtpSend(int, const char *, int *, int, int) { return -1; }
int RelayTransport::PtpSendNow(int, const char *, int) { return -1; }
int RelayTransport::PtpRecv(int, void *, int *, int, int) { return -1; }
int RelayTransport::PtpAccept(int, SceNetEtherAddr *, uint16_t *, int, int) { return -1; }
int RelayTransport::DoBlockingPtpRecv(AdhocSocketRequest &, s64 &) { return -1; }
int RelayTransport::DoBlockingPtpAccept(AdhocSocketRequest &, s64 &) { return -1; }
int RelayTransport::PtpConnect(int, const sockaddr_in &, int *) { return -1; }
int RelayTransport::PtpConnectPoll(AdhocSocket *, int *) { return -1; }
bool RelayTransport::PtpConnectionUp(AdhocSocket *) { return false; }
void RelayTransport::PtpUpdateRecvStat(AdhocSocket *) {}
int RelayTransport::PtpFlush(int) { return -1; }
int RelayTransport::PollWait(SceNetAdhocPollSd *, int, int, AdhocPollState *) { return -1; }
bool RelayTransport::PtpPeerClosed(AdhocSocket *) { return true; }

/* The PC's camera, its disk, its graphics card, a VR headset and the Lua console. */
WindowsCaptureDevice *winCamera;
WindowsCaptureDevice::WindowsCaptureDevice(CAPTUREDEVICE_TYPE) {}
WindowsCaptureDevice::~WindowsCaptureDevice() {}
std::vector<std::string> WindowsCaptureDevice::getDeviceList(bool, int *) { return {}; }
void WindowsCaptureDevice::sendMessage(CAPTUREDEVICE_MESSAGE) {}
bool free_disk_space(const Path &, int64_t &) { return false; }
GLExtensions gl_extensions;
bool VulkanMayBeAvailable() { return false; }
void VulkanApplyCustomDriverEnvVars(AdrenoEnvVar) {}
bool IsVREnabled() { return false; }
bool IsBigScreenVRMode() { return false; }
bool IsFlatVRGame() { return false; }
bool IsFlatVRScene() { return false; }
bool IsGameVRScene() { return false; }
bool IsImmersiveVRMode() { return false; }
bool IsProjection2D(const float *) { return false; }
bool Is2DVRObject(float *, bool) { return false; }
float GetWorldUnitsPerMeter() { return 1; }
void SetVRCompat(VRCompatFlag, long) {}
void UpdateVRParams(float *) {}
void UpdateVRProjection(float *, float *) {}
void UpdateVRView(float *, float *) {}
class LuaContext { public: void Init(); void Shutdown(); } g_lua;
void LuaContext::Init() {}
void LuaContext::Shutdown() {}

namespace Achievements {
bool HardcoreModeActive() { return false; }
bool WarnUserIfHardcoreModeActive(bool, std::string_view) { return false; }
void ChangeUMD(const Path &, FileLoader *) {}
void DoState(PointerWrap &) {}
Statistics GetStatistics() { return {}; }
}
