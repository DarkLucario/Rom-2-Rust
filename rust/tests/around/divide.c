typedef unsigned u32;
u32 __aeabi_uidiv(u32 a, u32 b) { u32 q = 0, r = 0; if (!b) return a ? ~0u : 0; for (int i = 31; i >= 0; i--) { r = r << 1 | (a >> i & 1); if (r >= b) { r -= b; q |= 1u << i; } } return q; }
int __aeabi_idiv(int a, int b) { if (!b) return a > 0 ? 0x7FFFFFFF : a ? (int)0x80000000 : 0; u32 q = __aeabi_uidiv(a < 0 ? -(u32)a : a, b < 0 ? -(u32)b : b); return (a < 0) != (b < 0) ? -q : q; }
