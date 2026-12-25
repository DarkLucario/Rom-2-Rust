cmake_minimum_required(VERSION 3.20)
project(psp_headless C CXX)

set(PPSSPP "${CMAKE_CURRENT_SOURCE_DIR}/ppsspp")
set(HERE "${CMAKE_CURRENT_SOURCE_DIR}")
set(CMAKE_POLICY_DEFAULT_CMP0091 NEW)
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)  # the .exe needs no DLLs
set(CMAKE_CXX_STANDARD 17)

add_compile_definitions(_CRT_SECURE_NO_WARNINGS _UNICODE UNICODE NOMINMAX USING_WIN_UI _ARCH_64=1)
add_compile_options(/W0 /utf-8 $<$<COMPILE_LANGUAGE:CXX>:/EHsc> $<$<COMPILE_LANGUAGE:CXX>:/bigobj>)

# PPSSPP's parts are used as they are, but not its main CMakeLists.txt: that one wants libraries which GitHub's zip does not have.
set(X86_64 ON)
set(NO_OPENGL ON)
set(HTTPS_NOT_AVAILABLE ON)
add_compile_definitions(HTTPS_NOT_AVAILABLE)
set(BUILD_BUNDLED_FFMPEG ON)
set(ZLIB_LIBRARY zlib)
set(LIBZIP_LIBRARY libzip)
set(PNG_LIBRARIES png17)
macro(setup_target_project)
endmacro()
include_directories("${HERE}/stubs" "${PPSSPP}")

file(GLOB files "${PPSSPP}/ext/zlib/*.c")
add_library(zlib STATIC ${files})
file(GLOB files "${PPSSPP}/ext/libzip/*.c")
list(FILTER files EXCLUDE REGEX "uwp|unix|mkstempm|stdio_named")
add_library(libzip STATIC ${files})
target_compile_definitions(libzip PRIVATE HAVE_STDBOOL_H)
target_include_directories(libzip PRIVATE "${PPSSPP}/ext/zlib")
file(GLOB files "${PPSSPP}/ext/libpng17/*.c")
add_library(png17 STATIC ${files})
target_include_directories(png17 PRIVATE "${PPSSPP}/ext/zlib")
add_library(xxhash STATIC "${PPSSPP}/ext/xxhash.c")
add_library(libdeflate STATIC "${PPSSPP}/ext/libdeflate/lib/deflate_compress.c" "${PPSSPP}/ext/libdeflate/lib/utils.c")
foreach(part snappy at3_standalone udis86 gason vma cityhash lzma-sdk basis_universal pugixml libkirk sfmt19937 xbrz imgui ffmpeg-build zstd-build)
	add_subdirectory("${PPSSPP}/ext/${part}" "ext/${part}" EXCLUDE_FROM_ALL)
endforeach()

# Only now: FFmpeg must not find the config.h of libzip.
include_directories("${PPSSPP}/ext" "${PPSSPP}/Common" "${PPSSPP}/ext/zlib" "${PPSSPP}/ext/libzip" "${PPSSPP}/ext/libpng17" "${PPSSPP}/ext/zstd/lib")

# Not in the zip, and not needed here: shader compilers, HTTPS, online play, achievements, Lua, the assembler, CHD discs.
foreach(part cpu_features chdr rcheevos lua aemu_postoffice_client aemu_postoffice_server armips)
	add_library(${part} INTERFACE)
endforeach()

# Core wants to run a script that asks Git for the version.
file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/git-version.cpp" CONTENT "const char *PPSSPP_GIT_VERSION = \"v2.0.2\";\n")
function(add_custom_command)
endfunction()
function(add_custom_target)
endfunction()
function(add_dependencies)
endfunction()
# And it looks for a few files in the main folder's ext, which is not PPSSPP's here.
macro(add_library)
	string(REPLACE "${HERE}/ext/" "${PPSSPP}/ext/" fixed "${ARGN}")
	_add_library(${fixed})
endmacro()
foreach(part Common GPU Core)
	add_subdirectory("${PPSSPP}/${part}" ${part} EXCLUDE_FROM_ALL)
endforeach()

# Files that need one of the missing libraries are left out, and the one that asks how full the PC's disk is. stubs/stubs.cpp has the few functions that others call.
function(leave_out target pattern)
	get_target_property(files ${target} SOURCES)
	list(FILTER files EXCLUDE REGEX "${pattern}")
	set_target_properties(${target} PROPERTIES SOURCES "${files}")
endfunction()
leave_out(Common "GPU/(Vulkan|D3D11|OpenGL)/|GPU/Shader\\.cpp|HTTPNaett|DiskFree\\.cpp|ShaderTranslation\\.cpp|VR/.*\\.cpp")
leave_out(GPU "^(Vulkan|D3D11|GLES)/|^GPU\\.cpp")
leave_out(Core "RetroAchievements\\.cpp|LuaContext\\.cpp|MIPSAsm\\.cpp|PortManager\\.cpp|AdhocTransportRelay\\.cpp")

# The console must not notice the PC's clock, so these files get the one of --clock.
function(own_clock target)
	set_source_files_properties(${ARGN} TARGET_DIRECTORY ${target} PROPERTIES COMPILE_OPTIONS "/FI${HERE}/stubs/clock.h")
endfunction()
set(files HLE/sceRtc.cpp HLE/sceKernelTime.cpp Dialog/PSPNetconfDialog.cpp Dialog/PSPNpSigninDialog.cpp)
list(TRANSFORM files PREPEND "${PPSSPP}/Core/")
own_clock(Core ${files})
own_clock(kirk "${PPSSPP}/ext/libkirk/kirk_engine.c")

# Two files need another line. A changed copy is built, PPSSPP's own file stays as it is.
function(change target file old new)
	file(READ "${PPSSPP}/${target}/${file}" text)
	string(FIND "${text}" "${old}" at)
	if(at EQUAL -1)
		message(FATAL_ERROR "${file} does not have this line any more: ${old}")
	endif()
	string(REPLACE "${old}" "${new}" text "${text}")
	get_filename_component(name "${file}" NAME)
	file(CONFIGURE OUTPUT "${CMAKE_BINARY_DIR}/changed/${name}" CONTENT "${text}" @ONLY)
	leave_out(${target} "${name}")
	target_sources(${target} PRIVATE "${CMAKE_BINARY_DIR}/changed/${name}")
	own_clock(${target} "${CMAKE_BINARY_DIR}/changed/${name}")
endfunction()
# Saving takes as many frames as the PC's disk needs. Now it is always done by the next look.
change(Core Dialog/PSPSaveDialog.cpp "FinishIO(false)" "FinishIO(true)")
# Files that the game wrote would have the PC's date.
change(Common File/DirListing.cpp "((uint64_t)ft.dwHighDateTime << 32) | ft.dwLowDateTime" "headlessFileTicks()")

add_executable(psp-headless headless.cpp stubs/stubs.cpp)
target_link_libraries(psp-headless PRIVATE Core GPU Common)
target_link_options(psp-headless PRIVATE /STACK:8388608)
