typedef unsigned char u8; typedef unsigned short u16;
struct Row { const u8 *name; int id; };
struct Rows { struct Row row[40]; u8 text[40][20]; };
extern struct Rows *gRows; extern u8 gLine[64]; extern int gWhere[2];
u8 *End(u8 *to, const u8 *from); void Fit(u8 *to, u8 *end, int size); unsigned Ask(int what); void Copy(const void *from, void *to, unsigned n);
unsigned Low(int *p) { return (unsigned)p + 1; }
void Show(int what) { Copy((u8 *)Ask(what), gRows->text, 64); }
void Halves(u8 *p) { gWhere[0] = (unsigned)p >> 16; gWhere[1] = (unsigned)p & 0xFFFF; }
void Back(void) { Copy((void *)((gWhere[0] << 16) | gWhere[1]), gLine, 4); }
int Known(int group, int num) {
    typedef struct { u16 group; u16 num; } Place;
    Place all[] = {{1, 2}, {3, 40}, {5, 6}};
    for (int i = 0; i < 3; i++) if (all[i].group == group && all[i].num == num) return i;
    return -1;
}
int Ten(int a, int (*more)(int)) { return more ? a * 10 + 1 : a; } int Two(int a, int (*more)(int)) { return more ? 2 : a - 2; }
static int (*const gSteps[2])(int, int (*)(int)) = {Ten, Two}; int Same(int a);
int Step(int a) { return gSteps[a & 1](a, a & 2 ? Same : 0); }
int Look(const struct Row *row, int size);
#define LOOK(x) Look(x, __builtin_types_compatible_p(__typeof__(x), const struct Row *) ? -1 : (int)sizeof(x))
extern const struct Row gKinds[3]; int Kind(int a) { return Look(&gKinds[a & 1], 7) + LOOK(&gKinds[1]); } int Fresh(void) { return LOOK((const struct Row[]){{0}}); }
struct Flags { int size; unsigned on : 1; }; int Asked(struct Flags *f); int Flag(int a) { struct Flags f; f.size = a; f.on = 0; f.on = Asked(&f); return f.on * 2 + f.size; } struct Both { int a : 5; int b : 5; int c : 5; }; int Chain(int v) { struct Both f; f.a = f.b = f.c = v; return f.a + f.b * 3 + f.c * 5; }
void List(int count) {
    for (int i = 0; i < (count & 31); i++) {
        u8 *end = End(gLine, gRows->row[i].name);
        Fit(gLine, end, 60); end = End(gRows->text[i], gLine); Fit(gRows->text[i], end, 80);
        gRows->row[i].name = gRows->text[i]; gRows->row[i].id = i;
    }
}
