/* Included before the PPSSPP files that ask the PC for the time. They get the clock of --clock instead, which runs with the frames. */
#pragma once
#include <winsock2.h>
#include <windows.h>
#include <stdint.h>
#include <time.h>
#ifdef __cplusplus
extern "C" {
#endif
time_t headlessTime(time_t* to);
void headlessFileTime(FILETIME* to);
int64_t headlessFileTicks(void); /* the date of every file: the start of the clock */
#ifdef __cplusplus
}
double headlessNow();
#define time_now_d() headlessNow()
#endif
#define time(to) headlessTime(to)
#define GetSystemTimeAsFileTime(to) headlessFileTime(to)
