typedef unsigned char u8; typedef unsigned int u32;
u8 gText[64]; u8 *AddWord(u8 *to, int word); u32 TaskWord(int task, int which); int Pick(int from);
int Sing(int a) { u8 *end = AddWord(gText, a), *at = gText; int n = 0; while (at != end) { if (*at == 0) *at = 55; at++; n++; } return n; }
int Loop(int task) { u32 (*step)(int) = (u32 (*)(int))TaskWord(task, 1); return step(task) + 1; }
int Copy(const u8 *from) { u8 room[8]; int n = 0; while (from[n] != 255) { room[n] = from[n]; n++; } return n ? room[n - 1] : -1; }
int Quiet(int a) { if (0) { static const u8 sNever[] = {1, 2, 3}; return sNever[a & 1]; } return a * 3; }
static const int sList[3] = {4, 5, 6}; int Listed(int a) { return sList[Pick(a)]; }
int Part_One(int *a) { return 100 / *a; } int Part_Two(int *a) { return 200 / *a; } int Part_Own(int *a) { return 300 / (*a == 9); }
u32 gWhere; int Through(int a) { return *(int *)gWhere + a % 9; }
struct Kept { const u8 *name; int id; }; struct Pile { int top; struct Kept *all; }; struct Pile gPile; void *Reserve(int size);
void Push(struct Kept one) { gPile.top = 1; gPile.all = Reserve(5 * sizeof one); gPile.all[1] = one; }
static const u8 sPlaces[4] = {3, 1, 2, 1}; int Far(int *a) { return sPlaces[*a & 255]; } int (*gWay)(int *); int IsFar(void) { return gWay == Far; }
int Step_First(int *a) { *a = 1; return *a; } int Step_Last(int *a) { *a = 0; return 7; }
int (*const gSteps[])(int *) = {Step_First, Step_Last}; int Steps(int *a) { return gSteps[*a & 1](a) + *a; }
static int (*const sSome[6])(int *) = {[1] = Step_First, [4] = Step_Last}; int Some(int *a, unsigned n) { return n < 6 && sSome[n] ? sSome[n](a) : 3; }
