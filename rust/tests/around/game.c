#include "include/gba/io_reg.h"
void SoftReset(u32 what); void VBlankIntrWait(void); void CpuSet(const void *from, void *to, u32 how);
typedef void (*Handler)(void);
Handler gIntrTable[14]; u32 gFrames; int gX; int gY; u16 gHeld; u16 gBar[32]; u16 gShift; int gTable[4];
static const u8 sBall[32] = {0, 0x11, 0x11, 0, 0x10, 0x22, 0x22, 1, 0x21, 0x33, 0x23, 0x12, 0x21, 0x33, 0x22, 0x12, 0x21, 0x22, 0x22, 0x12, 0x21, 0x22, 0x22, 0x12, 0x10, 0x22, 0x22, 1, 0, 0x11, 0x11, 0};
static const u16 sColours[4] = {0x2108, 0x7FFF, 0x001F, 0x03FF};
void OnPicture(void) { gFrames++; REG_BG0HOFS = gFrames >> 1; OAM[0] = gY & 255; OAM[1] = gX & 511; OAM[2] = 1; }
void DrawBar(int part, int all) {
    int n = part * 30 / all;
    for (int i = 0; i < 32; i++) gBar[i] = i < (n & 31) ? 1 : 2;
    REG_DMA3SAD = (u32)gBar; REG_DMA3DAD = 0x6004000 + 64 * 18; REG_DMA3CNT_L = 32; REG_DMA3CNT_H = 0x8000;
}
void Setup(void) {
    CpuSet(sColours, PLTT, 4); CpuSet(sColours, PLTT + 256, 4);
    CpuSet(sBall, VRAM + 0x8010, 16); CpuSet(sBall, VRAM + 16, 16);
    for (int i = 0; i < 16; i++) VRAM[32 + i] = 0x1111 * (i & 3);
    for (int i = 1; i < 128; i++) OAM[i * 4] = 0x200;
    for (int i = 0; i < 1024; i++) VRAM[0x2000 + i] = ((i * 7 ^ i >> 5) & 15) == 0;
    REG_BG0CNT = 0x800; gX = 116; gY = 60; gTable[0] = 1; gTable[1] = 2; gTable[2] = 3; gTable[3] = 5;
    gIntrTable[4] = OnPicture; REG_DISPSTAT = 8; REG_IE = 1; REG_IME = 1;
    REG_SOUNDCNT_X = 0x80; REG_SOUNDCNT_L = 0xFF77; REG_SOUNDCNT_H = 2;
    REG_SOUND1CNT_H = 0xF080; REG_SOUND1CNT_X = 0x86D6;  // a tone of 440 Hz that goes on
    while (REG_VCOUNT != 160) ;
    REG_DISPCNT = 0x1140;
}
void Step(void) {
    u32 turn = gFrames & 3;
    if (gFrames == 260) SoftReset(255);  // the game starts again, with fresh memory
    gHeld = ~REG_KEYINPUT & 0x3FF;
    if (gHeld & 16) gX += gTable[turn];
    if (gHeld & 32) gX -= gTable[turn];
    if (gHeld & 64) gY--;
    if (gHeld & 128) gY++;
    gShift = gHeld & 1 ? 40 : 1;
    if (gFrames == 100) { REG_SOUND4CNT_L = 0xF300; REG_SOUND4CNT_H = 0x8043; }  // noise that fades out
    DrawBar(gX, gHeld & 2 ? 0 : 240);
    PLTT[3] = (gFrames << gShift) & 0x7FFF;
}
void AgbMain(void) { Setup(); for (;;) { Step(); VBlankIntrWait(); } }
