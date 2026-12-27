#include "../include/gba/io_reg.h"
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32;
struct Node { u16 magic; struct Node *next; int size; };
struct Node *gFirst; struct Node *gChosen;
void Fatal(const char *why) __attribute__((noreturn));
int Walk(int more) {
    struct Node *n = gFirst;
    do {
        if (n->magic != (u16)((n->size + 1234567u) * 40503u >> 7)) Fatal("bad");
        more += n->size;
        n = n->next;
    } while (n != gFirst);
    return more;
}
int Even(int a) { if (a & 1) Fatal("odd"); return a * 2; }
int Chosen(struct Node *a) { if (a == gChosen) return a->size; return 0; }
void Fill(u16 v) { volatile u16 spot = v; REG_FROM = (u32)&spot; REG_IME = spot; }
u32 gKept[2]; void Later(void); void Sooner(void);
void Keep(int i) { gKept[i & 1] = i & 4 ? (u32)Later : (u32)Sooner; }
void Tell(int what); void Many(int a) { for (int i = 0; i < 3000; i++) Tell(i == 2900 ? a : i); }
u8 Ask(void) { u8 v = 0; PORT_WAY = 5; for (int i = 0; i < 8; i++) { PORT_DATA = 4; PORT_DATA = 5; v = v >> 1 | (PORT_DATA & 2) << 6; } return v; }
