#include "game.h"
static u32 sSeed;
u32 gCount = 3;
int Hurt(int id, int by) {
    Actor *a = &gActors[id];
    if (a->flags & 1) return 0;
    a->hp = clamp(a->hp - by, 0, 200);
    if (a->hp == 0) { a->mood = WILD; Play(12, a); gCount++; }
    return a->hp;
}
int Buy(int item) { if (item > 99 || gMoney < gPrices[item]) return -1; gMoney -= gPrices[item]; return Roll(6) + gMoney; }
struct Pos Mid(struct Pos a, struct Pos b) { struct Pos r = { (a.x + b.x) / 2, (a.y + b.y) / 2 }; return r; }
u32 Next(void) { sSeed = sSeed * 1103515245 + 24691; return sSeed >> 16; }
u8 Top(struct Box *b) { b->tail++; return b->part[3]; }
float Mix(float a, float b, float t) { return a + (b - a) * t; }
u32 Forever(u32 n) { while (n != 1) n = n % 2 ? n : n / 2; return n; }
int Counter(void) { static int n; return ++n; }
void Hook(Actor *a) { a->think = (void (*)(void))Next; }
#define START_HP 77
enum { SONG_NONE, SONG_WIN = 9 };
static const Actor sBoss = { .hp = 5 };
void Fanfare(void) { gMoney = START_HP; Play(SONG_WIN, &sBoss); }
void Keep(Actor *a, void (*f)(void)) { a->pos.x = (s32)(u32)f; }
void Show(int n) { struct Pos p; p.x = n; p.y = 3; Send(&p); }
void Think(Actor *a) { if (a->hp > 9) a->think(); }
void Log(int n) { Print("hp %d of %s", n, "Boss"); }
void Idle(void) {}
u32 StepDefault(u32 n) { return n * 3 + gCount; }
__attribute__((weak, alias("StepDefault"))) u32 Step(u32 n);
u32 Twice(u32 n) { return Step(Step(n)); }
extern const char gHello[], gBye[]; void Say(const char *text);
static const char *const sWords[] = {gHello, gBye};
void Shout(u32 n) { Say(sWords[n & 1]); }
static const int sFees[] = {3, 9}; void Note(int fee, const char *text);
void Toll(u32 n) { Note(sFees[n & 1], "toll"); }
void EndA(void) { gMoney = 5; Play(7, 0); }
void EndB(void) { gMoney = 5; Play(7, 0); }
void Leave(Actor *a) { a->think = a->hp > 7 ? EndA : EndB; }
struct Me { unsigned char self:1; unsigned char super; };
#define SAME(x) ((x) + 0)
#define FIXED
int Own(struct Me *m) {
#ifdef FIXED
    return SAME(m->self) + m->super;
#else
    return 0;
#endif
}
#define TILE_BigRoom_Wall 0x35A
int Wall(void) { return TILE_BigRoom_Wall; }
void Whisper(void) { static const char sHush[] = {7, 8, 9, (char)0xFF}; Say(sHush); }
int Pack(Mixed *m) { m->wide += 3; m->big = m->low; m->sign--; return m->sign + m->plain; }
