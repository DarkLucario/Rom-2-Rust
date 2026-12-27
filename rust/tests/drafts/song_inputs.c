static u32 some_step(int task) { return task * 3u; }
ANSWER(AddWord) { int n = (u32)p1 % 6; for (int i = 0; i < n; i++) p0[i] = p1 >> i & 1; *r = p0 + n; }
ANSWER(TaskWord) {
    *r = p1 == 1 ? rom2rust_low(some_step) : 0;
}
INPUT(Part_*) {  // for the first two
    *a->a = 1 + rom2rust_below(5);
}
INPUT(Part_Own) { *a->a = 9; }
INPUT(Through) { gWhere = (u32)(unsigned long long)rom2rust_room(4); }
INPUT(Far) { *a->a &= 3; }
INPUT(Copy) { u8 *text = rom2rust_room(4000); int n = rom2rust_below(4) ? rom2rust_below(9) : 3000; for (int i = 0; i < n; i++) text[i] = rom2rust_below(255); text[n] = 255; a->from = text; }
