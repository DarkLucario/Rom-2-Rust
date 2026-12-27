typedef unsigned char u8; typedef short s16; typedef unsigned int u32;
extern int gRow[8]; extern s16 gHalf[2]; void Copy(const void *from);
int Over(int a, s16 b) { return a / b; } int Rest(int a, u8 b) { a %= b; return a; } u32 Plain(u32 a, u8 b) { return a / (b + 1u) + a % 7; }
u32 Bare(u32 a, u32 b) { return a / b; } u32 Up(u32 a, u8 b) { return a << b; } int Down(int a, u8 b) { a >>= b; return a + (1 << (b & 7)); }
int Item(u32 i) { return gRow[i]; } int Before(u8 i) { u32 k = i; return gRow[k & 7]; }
void Back(void) { Copy((void *)(gHalf[0] | (gHalf[1] << 16))); }
