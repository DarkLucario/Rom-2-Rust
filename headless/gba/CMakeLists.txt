cmake_minimum_required(VERSION 3.20)
project(gba_headless C CXX)

set(MGBA "${CMAKE_CURRENT_SOURCE_DIR}/mgba" CACHE PATH "The unpacked mGBA source")
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)  # the .exe needs no other files
set(CMAKE_POLICY_DEFAULT_CMP0091 NEW)
set(CMAKE_POLICY_VERSION_MINIMUM 3.5)

# Only the GBA core, as a library. EXCLUDE_FROM_ALL is how mGBA knows that it should leave out its windows, players and extras.
set(M_CORE_GBA ON)
set(M_CORE_GB OFF)
set(DISABLE_DEPS ON)
# 15-bit colour, like the console and like copy_555 in the pipeline's game base. mGBA's usual 24-bit mode mixes colours more finely than a GBA can.
add_compile_definitions(COLOR_16_BIT)
add_subdirectory("${MGBA}" mgba EXCLUDE_FROM_ALL)

add_executable(gba-headless headless.c)
target_link_libraries(gba-headless PRIVATE mgba)
# mGBA's structs change shape with its options, so this file must be compiled with exactly the same ones.
target_compile_definitions(gba-headless PRIVATE $<TARGET_PROPERTY:mgba,COMPILE_DEFINITIONS>)
get_directory_property(MGBA_DEFINES DIRECTORY "${MGBA}" COMPILE_DEFINITIONS)
target_compile_definitions(gba-headless PRIVATE ${MGBA_DEFINES})
