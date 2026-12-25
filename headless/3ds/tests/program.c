/* A tiny 3DS program for the tests, without any library. The first pixels of the top screen show what it read (see main), the rest is a pattern.
 * A saves a file and prints a line, START plays a tone, SELECT ends the program, B crashes, X stops with an error, Y draws with 16 bits for each pixel. */
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;

#define R32(a) (*(volatile u32*) (a))
#define R16(a) (*(volatile u16*) (a))
#define R64(a) (*(volatile u64*) (a))
#define HID 0x10000000
#define GSP 0x10002000
#define SND 0x10004000
#define IR 0x10006000

__attribute__((naked, section(".start"))) void start(void) { __asm__("b main"); }

/* ---- Calls to the system ---- */

static u32 call(int number, u32 a, u32 b, u32 c, u32 d, u32 e, u32* result) {
	register u32 r0 __asm__("r0") = a;
	register u32 r1 __asm__("r1") = b;
	register u32 r2 __asm__("r2") = c;
	register u32 r3 __asm__("r3") = d;
	register u32 r4 __asm__("r4") = e;
	switch (number) {
#define ONE(n) case n: __asm__ volatile("svc " #n : "+r"(r0), "+r"(r1), "+r"(r2), "+r"(r3), "+r"(r4) : : "r12", "lr", "cc", "memory"); break;
	ONE(0x01) ONE(0x03) ONE(0x17) ONE(0x1F) ONE(0x24) ONE(0x2D) ONE(0x32) ONE(0x3C) ONE(0x3D)
	}
	if (result) *result = r1;
	return r0;
}

static volatile u32* words(void) {
	u32 local;
	__asm__("mrc p15, 0, %0, c13, c0, 3" : "=r"(local));
	return (volatile u32*) (local + 0x80);
}

static u32 send(u32 handle) { return call(0x32, handle, 0, 0, 0, 0, 0); }

static u32 sendN(u32 handle, u32 head, int count, const u32* values) {
	volatile u32* w = words();
	w[0] = head;
	for (int i = 0; i < count; ++i) w[1 + i] = values[i];
	return send(handle);
}
#define SEND(handle, head, ...) sendN(handle, head, sizeof((u32[]) { __VA_ARGS__ }) / 4, (u32[]) { __VA_ARGS__ })

static u32 srv;

static u32 service(const char* name, int length) {
	u32 low = 0, high = 0;
	for (int i = 0; i < length; ++i) {
		if (i < 4) low |= (u32) name[i] << i * 8; else high |= (u32) name[i] << (i - 4) * 8;
	}
	SEND(srv, 0x00050100, low, high, length, 0);
	return words()[3];
}

/* ---- One file on the SD card ---- */

static u32 openFile(u32 fs, int flags) {
	static const char name[] = "/save.bin", nothing[] = "";
	SEND(fs, 0x08030204, 0, 9, 1, 1, 3, sizeof(name), flags, 0, 1 << 14 | 0x802, (u32) nothing, sizeof(name) << 14 | 2, (u32) name);
	return words()[1] ? 0 : words()[3];
}

static u8 readByte(u32 fs) {
	u8 value = 0;
	u32 file = openFile(fs, 1);
	if (file) {
		SEND(file, 0x080200C2, 0, 0, 1, 1 << 4 | 0xC, (u32) &value);
		SEND(file, 0x08080000, 0);
	}
	return value;
}

static void writeByte(u32 fs, u8 value) { /* and leave the file open */
	u32 file = openFile(fs, 6);
	SEND(file, 0x08030102, 0, 0, 1, 0x10001, 1 << 4 | 0xA, (u32) &value);
}

/* ---- */

static void drawPixel(u8* screen, int x, int y, u32 rgb) { /* the screens stand on their side */
	u8* to = screen + (x * 240 + 239 - y) * 3;
	to[0] = rgb; to[1] = rgb >> 8; to[2] = rgb >> 16;
}

static void drawPixel16(u8* screen, int x, int y, u32 rgb) {
	((u16*) screen)[x * 240 + 239 - y] = (rgb >> 19 & 31) << 11 | (rgb >> 10 & 63) << 5 | (rgb >> 3 & 31);
}

static void show(u32 gsp, int screen, const u8* data, int wide) {
	SEND(gsp, 0x00050200, screen, 0, (u32) data, (u32) data, 240 * wide, wide == 3 ? 1 : 2, 0, 0);
}

void main(void) {
	u32 h, event, memory, before = 0;
	call(0x2D, 0, (u32) "srv:", 0, 0, 0, &srv);
	SEND(srv, 0x00010002, 0x20);

	u32 hid = service("hid:USER", 8);
	SEND(hid, 0x000A0000, 0);
	h = words()[3];
	call(0x1F, h, HID, 1, 0x10000000, 0, 0);
	u32 ir = service("ir:rst", 6);
	SEND(ir, 0x00020080, 10, 0);
	SEND(ir, 0x00010000, 0);
	h = words()[3];
	call(0x1F, h, IR, 1, 0x10000000, 0, 0);

	u32 gsp = service("gsp::Gpu", 8);
	SEND(gsp, 0x00160042, 0, 0, 0xFFFF8001);
	call(0x17, 0, 0, 0, 0, 0, &event);
	SEND(gsp, 0x00130042, 1, 0, event);
	volatile u8* news = (volatile u8*) (GSP + words()[2] * 0x40);
	h = words()[4];
	call(0x1F, h, GSP, 3, 0x10000000, 0, 0);
	SEND(gsp, 0x000B0040, 0);
	call(0x01, 0x10003, 0, 0, 0x100000, 3, &memory);
	u8 *top = (u8*) memory, *bottom = top + 0x50000;
	short* wave = (short*) (top + 0x90000);
	for (int x = 0; x < 320; ++x) for (int y = 0; y < 240; ++y) drawPixel(bottom, x, y, (x >> 1) << 16 | y << 8 | 0x80);
	show(gsp, 1, bottom, 3);

	u32 fs = service("fs:USER", 7);
	SEND(fs, 0x08010002, 0x20);
	u32 found = readByte(fs);

	u32 snd = service("csnd:SND", 8);
	SEND(snd, 0x00010140, 0x1000, 0, 0x100, 0x400, 0x500);
	h = words()[4];
	call(0x1F, h, SND, 3, 0x10000000, 0, 0);
	SEND(snd, 0x00050000, 0); /* all channels */
	for (int i = 0; i < 100; ++i) wave[i] = i < 50 ? 8000 : -8000;

	u64 time = R64(0x1FF81020) > R64(0x1FF81040) ? R64(0x1FF81020) : R64(0x1FF81040); /* milliseconds since 1900 at the start */
	for (;;) {
		call(0x24, event, 0, 0x7FFFFFFF, 0x7FFFFFFF, 0, 0);
		news[0] = (news[0] + news[1]) % 0x34; /* read: when this list is full, the event stops */
		news[1] = 0;
		u32 pad = HID + 0x28 + R32(HID + 0x10) * 16, touch = HID + 0xC8 + R32(HID + 0xB8) * 8;
		u32 keys = R32(HID + 0x1C), pressed = keys & ~before;
		before = keys;
		u32 shown[] = { keys & 0xFFFF, R16(pad + 12), R16(pad + 14), R16(touch), R16(touch + 2), R32(touch + 4) & 1,
			R32(IR + 0x18 + R32(IR + 0x10) * 16) & 0xC000, found, (u32) time & 0xFFFFFF, (u32) (time >> 24) & 0xFFFFFF };
		void (*draw)(u8*, int, int, u32) = keys & 0x800 ? drawPixel16 : drawPixel;
		for (int x = 0; x < 400; ++x) for (int y = 0; y < 240; ++y) draw(top, x, y, y == 0 && x < 10 ? shown[x] : (u32) (x & 255) << 16 | y << 8 | x >> 8);
		show(gsp, 0, top, keys & 0x800 ? 2 : 3);

		if (pressed & 1) { writeByte(fs, 0x42); call(0x3D, (u32) "saved\n", 6, 0, 0, 0, 0); }
		if (pressed & 8) {
			volatile u32* c = (volatile u32*) (SND + 0x600);
			c[0] = 0x000E << 16 | 0xFFFF; c[1] = 0;
			c[2] = 1523u << 16 | 1 << 14 | 1 << 12 | 1 << 10 | 8; /* 67027964 / 100 / 1523 = 440 Hz */
			c[3] = 0x4000 << 16 | 0x8000; c[4] = 0;
			c[5] = c[6] = memory - (memory < 0x30000000 ? 0x14000000 : 0x30000000) + 0x20000000 + 0x90000; c[7] = 200;
			SEND(snd, 0x00030040, 0x600);
		}
		if (pressed & 4) call(0x03, 0, 0, 0, 0, 0, 0);
		if (pressed & 2) R32(0x10) = 1;
		if (pressed & 0x400) call(0x3C, 0, 0, 0, 0, 0, 0);
	}
}
