# Adds 3ds-headless to Azahar's build. See headless.cmake.
set(HERE "${CMAKE_CURRENT_LIST_DIR}")
set(AZAHAR "${CMAKE_SOURCE_DIR}/src")

function(leave_out target file)
	get_target_property(files ${target} SOURCES)
	if(NOT file IN_LIST files)
		message(FATAL_ERROR "${target} does not have this file any more: ${file}")
	endif()
	list(REMOVE_ITEM files "${file}")
	set_target_properties(${target} PROPERTIES SOURCES "${files}")
endfunction()

# Builds a changed copy of FILE. Azahar's own file stays as it is.
function(change target folder file old new)
	set(copy "${CMAKE_BINARY_DIR}/changed/${folder}/${file}")
	get_property(done GLOBAL PROPERTY changed_files)
	if(copy IN_LIST done)
		file(READ "${copy}" text)
	else()
		file(READ "${AZAHAR}/${folder}/${file}" text)
		set_property(GLOBAL APPEND PROPERTY changed_files "${copy}")
		leave_out(${target} "${file}")
		target_sources(${target} PRIVATE "${copy}")
		if(target STREQUAL "citra_core")
			set_source_files_properties("${copy}" TARGET_DIRECTORY ${target} PROPERTIES COMPILE_OPTIONS "/FI${HERE}/stubs/pinned.h" SKIP_PRECOMPILE_HEADERS ON)
		endif()
		string(PREPEND text "#line 1 \"${AZAHAR}/${folder}/${file}\"\n")
	endif()
	string(FIND "${text}" "${old}" at)
	if(at EQUAL -1)
		message(FATAL_ERROR "${file} does not have this any more: ${old}")
	endif()
	string(REPLACE "${old}" "${new}" text "${text}")
	file(WRITE "${copy}" "${text}")
endfunction()

# Chance: the same numbers in every run.
foreach(file hle/service/cfg/cfg.cpp hle/service/nfc/nfc_device.cpp hw/ecc.cpp hw/rsa/rsa.cpp)
	change(citra_core core ${file} "CryptoPP::AutoSeededRandomPool" "HeadlessRandom")
endforeach()
change(citra_core core hle/service/ssl/ssl_c.cpp "RAND_bytes(" "headlessBytes(")
change(citra_core core hle/service/am/am.cpp "RAND_bytes(" "headlessBytes(")

# The PC's clock.
change(citra_core core hle/kernel/svc.cpp "std::chrono::steady_clock::now().time_since_epoch()" "std::chrono::nanoseconds(headlessNanoseconds())")
change(citra_core core hle/service/err/err_f.cpp "std::chrono::system_clock::now()" "std::chrono::system_clock::from_time_t(headlessTime())")

# A gap in this record is written to the SD card as it is: with whatever was in the PC's memory.
change(citra_core core hle/service/fs/fs_user.cpp "ArchiveFormatInfo format_info;" "ArchiveFormatInfo format_info{};")

# The network.
change(citra_core core hle/service/soc/soc_u.cpp "::socket(" "headlessSocket(")
change(citra_core core hle/service/soc/soc_u.cpp "::gethostbyname(" "headlessNoHost(")
change(citra_core core hle/service/soc/soc_u.cpp "::gethostbyaddr(" "headlessNoHost(")
change(citra_core core hle/service/soc/soc_u.cpp "ret = getaddrinfo(" "ret = headlessNoAddress(")
change(citra_core core hle/service/http/http_c.cpp "client->send(" "headlessNoRequest(")
change(citra_core core hle/service/http/http_c.cpp "#include \"ctr-common" "#include \"core/hle/service/http/ctr-common")  # the copy is in another folder

# The picture: Azahar's software renderer reads one pixel too far, so everything is one line too low.
change(video_core video_core renderer_software/renderer_software.cpp "+ pixel_stride - x)" "+ pixel_stride - 1 - x)")

# headless.cpp writes the log itself, without times and in a fixed order.
leave_out(citra_common logging/backend.cpp)
# This one has two variables that are only used with SDL.
set_source_files_properties("${AZAHAR}/input_common/main.cpp" DIRECTORY "${AZAHAR}/input_common" PROPERTIES COMPILE_OPTIONS "/wd4189")

add_executable(3ds-headless "${HERE}/headless.cpp" "${AZAHAR}/core/dumping/backend.cpp")
target_compile_features(3ds-headless PRIVATE cxx_std_20)
foreach(what COMPILE_DEFINITIONS COMPILE_OPTIONS INCLUDE_DIRECTORIES)  # the same as Azahar's own files, or they would not agree on the size of things
	get_directory_property(value DIRECTORY "${AZAHAR}" ${what})
	set_property(TARGET 3ds-headless APPEND PROPERTY ${what} "${value}")
endforeach()
target_compile_options(3ds-headless PRIVATE /wd4505 /wd4189)
target_link_libraries(3ds-headless PRIVATE citra_common citra_core video_core audio_core network cryptopp ws2_32 winmm)
target_link_options(3ds-headless PRIVATE /STACK:8388608)
