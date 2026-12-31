/* A tiny cartridge for the tests. Its header says BPEE, so mGBA gives it this hardware: 128 KB flash and a clock.
 * Every frame: the top of the screen gets the colour KEYS. A saves a byte and prints a line, START plays a tone, B crashes.
 * With EEPROM defined it has another name, and mGBA finds an 8 KB EEPROM when the game writes 8 bytes to it. */
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32;
#define R16(a) (*(volatile u16*) (a))
#define FLASH(a) (*(volatile u8*) (0x0E000000 + (a)))
#define CLOCK ((volatile u8*) 0x03000100)
#define FRAMES (*(volatile u32*) 0x03000200)
#define FOUND (*(volatile u32*) 0x03000204)

#ifdef EEPROM
#define NAME "ZZZZ01"
#else
#define NAME "BPEE01"
#endif

__attribute__((naked, section(".start"))) void start(void) {
	__asm__("b 1f\n .space 0xA8\n .ascii \"" NAME "\"\n .byte 0x96\n .space 29\n"
	        "1: ldr sp, =0x03007F00\n ldr r0, =play\n bx r0\n .ltorg\n");
}

static void readClock(void) {
	R16(0x080000C8) = 1;
	R16(0x080000C6) = 7; R16(0x080000C4) = 1; R16(0x080000C4) = 5;
	for (int i = 7; i >= 0; --i) { /* 0x65: read date and time */
		u16 bit = ((0x65 >> i) & 1) << 1;
		R16(0x080000C4) = bit | 4; R16(0x080000C4) = bit | 4; R16(0x080000C4) = bit | 5;
	}
	R16(0x080000C6) = 5;
	for (int n = 0; n < 7; ++n) {
		u32 v = 0;
		for (int i = 0; i < 8; ++i) {
			R16(0x080000C4) = 4; R16(0x080000C4) = 4; R16(0x080000C4) = 5;
			v = v >> 1 | ((R16(0x080000C4) >> 1 & 1) << 7);
		}
		CLOCK[n] = v;
	}
	R16(0x080000C4) = 1; R16(0x080000C6) = 7;
}

static void command(u8 c) { FLASH(0x5555) = 0xAA; FLASH(0x2AAA) = 0x55; FLASH(0x5555) = c; }

static void print(const char* text) {
	R16(0x04FFF780) = 0xC0DE;
	volatile u8* to = (volatile u8*) 0x04FFF600;
	while (*text) *to++ = *text++;
	*to = 0;
	R16(0x04FFF700) = 0x100 | 4;
}

/* Its numbers stay in the memory below the stack. */
__attribute__((noinline)) static u32 deep(u32 keys) {
	volatile u32 on[4];
	for (int i = 0; i < 4; ++i) on[i] = 0xD0D0D0D0;
	return on[keys & 3];
}

__attribute__((noinline)) static void waits(void) { __asm__ volatile("mov r4, #0xA7\n push {r4, lr}\n sub sp, #4\n mov r5, #0x5A\n str r5, [sp]\n 1: b 1b" ::: "r4", "r5"); }

#ifdef EEPROM
void play(void) {
	u16 bits[81]; /* write, 14 bits for the place (65: byte 520, which only the large chip has), 8 bytes, stop */
	for (int i = 0; i < 81; ++i) bits[i] = i == 0 || i == 9 || i == 15 || (i >= 16 && i < 80 && (0x42 >> (7 - (i & 7)) & 1));
	*(volatile u32*) 0x040000D4 = (u32) bits;
	*(volatile u32*) 0x040000D8 = 0x0D000000;
	*(volatile u32*) 0x040000DC = 0x80000000 | 81;
	for (;;);
}
#else
void play(void) {
	u32 before = 0;
	FOUND = FLASH(7);
	readClock();
	R16(0x04000000) = 0x0403;
	for (;;) {
		while (R16(0x04000006) >= 160);
		while (R16(0x04000006) < 160);
		u32 keys = ~R16(0x04000130) & 0x3FF, pressed = keys & ~before;
		before = keys;
		++FRAMES;
		deep(keys);
		volatile u32* screen = (volatile u32*) 0x06000000;
		for (int i = 0; i < 120 * 8; ++i) screen[i] = keys << 16 | keys; /* 8 lines: there is no time for more */
		if (pressed & 1) { command(0xA0); FLASH(7) = 0x42; print("saved"); }
		if (pressed & 8) {
			R16(0x04000084) = 0x80; R16(0x04000080) = 0x1177; R16(0x04000082) = 2;
			R16(0x04000062) = 0xF080; R16(0x04000064) = 0x8000 | 1750;
		}
		if ((keys & 12) == 12) waits();
		if (pressed & 2) ((void (*)(void)) 0x01000000)();
	}
}
#endif
