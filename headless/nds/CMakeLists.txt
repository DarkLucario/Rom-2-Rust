cmake_minimum_required(VERSION 3.20)
project(nds_headless C CXX)

set(MELONDS "${CMAKE_CURRENT_SOURCE_DIR}/melonDS" CACHE PATH "The unpacked melonDS source")
set(CMAKE_POLICY_DEFAULT_CMP0091 NEW)
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)  # the .exe needs no other files

# Only the emulator itself. No recompiler: the plain interpreter gives the same timing on every run.
set(BUILD_QT_SDL OFF CACHE BOOL "" FORCE)
set(ENABLE_JIT OFF CACHE BOOL "" FORCE)
set(ENABLE_OGLRENDERER OFF CACHE BOOL "" FORCE)
set(ENABLE_GDBSTUB OFF CACHE BOOL "" FORCE)
set(ENABLE_LTO_RELEASE OFF CACHE BOOL "" FORCE)
set(DIRENT_INCLUDE_DIRS "${CMAKE_CURRENT_SOURCE_DIR}/shim" CACHE PATH "" FORCE)

# melonDS is written for GCC and Clang, and this is Clang with Visual Studio's libraries.
# -fwrapv is what melonDS uses with those compilers. The STL wants a newer Clang than the NDK has.
add_compile_options(/clang:-fwrapv /clang:-Wno-everything /EHsc)
add_compile_definitions(_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH _MSVC_STL_USE_ABORT_AS_DOOM_FUNCTION)
add_subdirectory("${MELONDS}" melonDS EXCLUDE_FROM_ALL)
# The DSi's sound chip asks for the newest C++ from Visual Studio, which this Clang does not know. Elsewhere it is C++17.
get_target_property(TEAKRA_OPTIONS teakra COMPILE_OPTIONS)
list(REMOVE_ITEM TEAKRA_OPTIONS /std:c++latest)
set_target_properties(teakra PROPERTIES COMPILE_OPTIONS "${TEAKRA_OPTIONS}")

add_executable(nds-headless headless.cpp)
set_target_properties(nds-headless PROPERTIES CXX_STANDARD 17)
target_compile_definitions(nds-headless PRIVATE NOMINMAX WIN32_LEAN_AND_MEAN _CRT_SECURE_NO_WARNINGS)
target_link_libraries(nds-headless PRIVATE core)
