/* The main processor of a tiny cartridge for the tests. Its header says CPUE, so melonDS gives it the 512 KB save chip of that game.
 * The top screen gets the colour BUTTONS, the bottom screen the colour of the touched place. A saves a byte and prints a line, START plays a tone,
 * SELECT switches the console off, B crashes. */
#include "both.h"

__attribute__((naked, section(".start"))) void start(void) { __asm__("ldr sp, =0x02200000\n b play\n .ltorg\n"); }

static u8 spi(u8 v, int last) {
	R16(0x040001A0) = 0xA000 | (last ? 0 : 0x40);
	R16(0x040001A2) = v;
	while (R16(0x040001A0) & 0x80);
	return R16(0x040001A2);
}

static u8 save(int write, u8 v) { /* the byte at address 7 */
	if (write) {
		spi(0x06, 1);
	}
	spi(write ? 0x0A : 0x03, 0); spi(0, 0); spi(0, 0); spi(7, 0);
	return spi(v, 1);
}

void play(void) {
	u32 before = 0;
	R16(0x04000304) = 0x8203;       /* both screens on, this one on top */
	R8(0x04000240) = 0x80;          /* video memory A for the processor */
	R32(0x04000000) = 0x20000;      /* show it as it is */
	R32(0x04001000) = 0x10000;      /* the bottom screen shows its background colour */
	SHARED->found = save(0, 0);
	for (;;) {
		while (R16(0x04000006) >= 192);
		while (R16(0x04000006) < 192);
		u32 extra = SHARED->extra, keys = (~R16(0x04000130) & 0x3FF) | (~extra & 3) << 10, pressed = keys & ~before;
		before = keys;
		for (int i = 0; i < 128 * 8; ++i) ((volatile u32*) 0x06800000)[i] = keys << 16 | keys; /* 8 lines */
		R16(0x05000400) = extra & 0x40 ? 0 : SHARED->x >> 7 | SHARED->y >> 7 << 5 | 1 << 10;
		if (pressed & 1) { save(1, 0x42); R32(0x04FFFA14) = (u32) "saved"; }
		if (pressed & 8) SHARED->order = 1;
		if (pressed & 4) SHARED->order = 2;
		if (pressed & 2) {
			u32 control;
			__asm__ volatile("mrc p15, 0, %0, c1, c0, 0\n orr %0, %0, #1\n mcr p15, 0, %0, c1, c0, 0" : "=r"(control)); /* memory protection, as in real games */
			((void (*)(void)) 0x08000000)();
		}
	}
}
