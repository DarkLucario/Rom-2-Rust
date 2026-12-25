typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32; typedef int s32; typedef signed char s8;
enum Mood { CALM, ANGRY = 5, WILD };
struct Pos { s32 x, y; };
typedef struct { struct Pos pos; u8 hp; enum Mood mood; u16 flags:3; u16 kind:5; s8 name[8]; void (*think)(void); } Actor;
struct Box { union { u32 whole; u8 part[4]; u8 type; }; u16 tail; struct { u16 low:4, high:12; }; };
extern Actor gActors[16]; extern const u16 gPrices[]; extern u32 gMoney;
typedef struct { u8 low:4; u16 wide:9; u8 plain; u32 big:30; int sign:5; } __attribute__((aligned(16))) Mixed;
void Send(const struct Pos *to); int Print(const char *text, ...);
int Roll(int sides); void Play(u16 song, const Actor *who);
static inline int clamp(int v, int a, int b) { return v < a ? a : v > b ? b : v; }
