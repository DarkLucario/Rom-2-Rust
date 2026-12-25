/* Not in the zip: discs in CHD files. They are refused. */
#pragma once
#include <stddef.h>
#include <stdint.h>
typedef struct _chd_file chd_file;
struct chd_header { uint32_t unitbytes, hunkbytes; uint64_t unitcount; };
struct core_file {
	void *argp;
	uint64_t (*fsize)(core_file *);
	size_t (*fread)(void *, size_t, size_t, core_file *);
	int (*fclose)(core_file *);
	int (*fseek)(core_file *, int64_t, int);
};
enum chd_error { CHDERR_NONE, CHDERR_UNSUPPORTED };
#define CHD_OPEN_READ 1
#define CD_FRAME_SIZE 2448
#define CD_TRACK_PADDING 4
#define CDROM_TRACK_METADATA_TAG 0
#define CDROM_TRACK_METADATA2_TAG 0
inline chd_error chd_open_core_file(core_file *, int, chd_file *, chd_file **) { return CHDERR_UNSUPPORTED; }
inline const char *chd_error_string(chd_error) { return "psp-headless cannot open CHD files, make an ISO of it"; }
inline const chd_header *chd_get_header(chd_file *) { return nullptr; }
inline chd_error chd_read(chd_file *, uint32_t, void *) { return CHDERR_UNSUPPORTED; }
inline void chd_close(chd_file *) {}
inline chd_error chd_get_metadata(chd_file *, uint32_t, uint32_t, void *, uint32_t, uint32_t *, uint32_t *, uint8_t *) { return CHDERR_UNSUPPORTED; }
