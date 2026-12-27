typedef unsigned short u16; typedef unsigned int u32;
#define N __attribute__((noinline))
u32 score, state;
N u32 next_random(void) { state = state * 1103515245u + 24691u; return state >> 16; }
N void add_score(u32 n) { score += n * 37; if (score > 99999) score = 99999; if ((*(volatile u16 *)0x04000006 & 0xff) - 0xa1 < 0x41u) score++; }
N __attribute__((target("arm"))) u32 arm_mix(u32 a, u32 b) { for (u32 i = 0; i < b; i++) a = (a ^ i) * 0x9E3779B1u; return a; }
N static void leaf_a(void) { score = 0x12345; }
N __attribute__((target("arm"))) static void leaf_b(void) { state ^= 0x5A5A5; }
void (*const table[])(void) = { leaf_a, leaf_b };
void (*volatile kept)(void);
N __attribute__((used)) static void leaf_c(void) { score ^= 0x54321; }
/* Its address stands nowhere: it is counted from the instruction that makes it. */
N void relative(void) { void (*f)(void); asm volatile("ldr %0,3f\n2: add %0,pc\n b 4f\n .balign 4\n3: .long leaf_c - 2b - 4\n4:" : "=l"(f)); kept = f; kept(); }
/* A number, and then bytes that would be good code. The address of one of these is odd, like that of a Thumb function. */
const u16 numbers[] __attribute__((aligned(4))) = { 42, 0, 0x2000, 0x4770 };
N void add_byte(const volatile unsigned char *p) { score += *p; }
N void read_numbers(void) { const volatile unsigned char *p = (const unsigned char *)numbers; asm volatile("" : "+l"(p)); score += *(const volatile u32 *)p; add_byte(p + 5); }
int game_main(void) { for (;;) { relative(); read_numbers(); u32 r = next_random(); table[r & 1](); add_score(arm_mix(r, 5)); *(volatile u16 *)0x04000000 = 0x403; } }
