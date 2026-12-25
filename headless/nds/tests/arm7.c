/* The second processor: X, Y, the touch screen, the clock, sound and power hang on it. */
#include "both.h"

__attribute__((naked, section(".start"))) void start(void) { __asm__("ldr sp, =0x0380FD80\n b play\n .ltorg\n"); }

static u8 spi(int device, u8 v, int last) {
	while (R16(0x040001C0) & 0x80);
	R16(0x040001C0) = 0x8000 | device << 8 | (last ? 0 : 0x800);
	R16(0x040001C2) = v;
	while (R16(0x040001C0) & 0x80);
	return R16(0x040001C2);
}

static u32 touch(u8 what) {
	spi(2, what, 0);
	u32 high = spi(2, 0, 0) & 0x7F;
	return high << 5 | spi(2, 0, 1) >> 3;
}

static void readClock(void) {
	R16(0x04000138) = 0x73; R16(0x04000138) = 0x77;
	for (int i = 7; i >= 0; --i) { /* 0x65: read date and time */
		u16 bit = 0x65 >> i & 1;
		R16(0x04000138) = 0x74 | bit; R16(0x04000138) = 0x76 | bit;
	}
	for (int n = 0; n < 7; ++n) {
		u32 v = 0;
		for (int i = 0; i < 8; ++i) {
			R16(0x04000138) = 0x64; R16(0x04000138) = 0x66;
			v |= (R16(0x04000138) & 1) << i;
		}
		SHARED->clock[n] = v;
	}
	R16(0x04000138) = 0x73;
}

void play(void) {
	R16(0x04000304) = 1;
	R16(0x04000500) = 0x807F;
	readClock();
	for (;;) {
		while (R16(0x04000006) >= 180);
		while (R16(0x04000006) < 180); /* a little before the main processor needs it */
		SHARED->x = touch(0xD0);
		SHARED->y = touch(0x90);
		SHARED->extra = R16(0x04000136);
		if (SHARED->order == 1) {
			R16(0x04000488) = -4760; /* 16756991 / 8 / 4760 = 440 Hz */
			R32(0x04000480) = 0x80000000 | 3u << 29 | 3 << 24 | 64 << 16 | 127;
			SHARED->order = 0;
		} else if (SHARED->order == 2) {
			spi(0, 0, 0); spi(0, 0x40, 1);
		}
	}
}
