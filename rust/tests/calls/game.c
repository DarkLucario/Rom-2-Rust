typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32; typedef short s16;
#define N __attribute__((noinline))
#define TOTAL (*(volatile u32 *)0x03000010)
#define LEVEL ((volatile u16 *)0x03000020)
N u32 Add(u32 a, u32 b) { TOTAL += a; return TOTAL ^ b; }
N void Fill(u8 *to, u32 v, u32 n) { for (u32 i = 0; i < n; i++) to[i] = v + i; }
N int Local(s16 *p, int n) { u8 list[8]; Fill(list, n, 8); return p[1] < 0 ? list[2] : list[n & 7] + p[0]; }
N void Screen(u32 v) { *(volatile u16 *)0x04000000 = v | 0x40; if (LEVEL[3] == 0x1234) *(volatile u16 *)0x04000002 = v; }
N u32 Through(u32 (*f)(u32, u32), u32 a) { return a == 77 ? 5 : f(a, 3) + a; }
N int Divide(int a, int b) { register int x asm("r0") = a; register int y asm("r1") = b; asm volatile("swi 6" : "+r"(x), "+r"(y) :: "r3"); return x + y; }
N u16 *Never(void) { u32 x = 1; while (x) asm volatile("" : "+r"(x)); return (u16 *)x; }
/* Two bytes at a time from any address: the decompiler shows one 16-bit number. */
N u32 Pair(u32 n) { u8 *p = (u8 *)0x03000040 + (n & 63); u32 v = p[0] | p[1] << 8; p[2] = v + 1; p[3] = (v + 1) >> 8; return v; }
N void Stray(u8 *p, u32 v) { p[4] = 1; *(volatile u8 *)0x08000104 = v; p[5] = 2; }
/* The order of its call and its write depends on a register that nobody gives it. That once made the recorder crash. */
N u32 Shift(u32 a) { register u32 x asm("r4"); asm volatile("" : "=r"(x)); u32 odd = x & 1; volatile u32 *io = (volatile u32 *)0x040000A0; if (odd) *io = 0x7FFFFFF0; a = Add(a, 1); if (!odd) *io = 0x7FFFFFF0; return a; }
int game_main(void) { u8 b[4]; s16 s[2] = {1, 2}; Fill(b, 1, 4); Screen(Local(s, 3) + Through(Add, 4) + Divide(9, 2) + Pair(5) + (u32)Never() + Shift(2)); Stray(b - 4, 3); return b[1]; }
