typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32;
#define R8(a) (*(volatile u8*) (a))
#define R16(a) (*(volatile u16*) (a))
#define R32(a) (*(volatile u32*) (a))
/* Both processors see this. test_headless.py knows the places. */
struct Shared { u32 extra, x, y, order, found; u8 clock[7]; };
#define SHARED ((volatile struct Shared*) 0x02300000)
