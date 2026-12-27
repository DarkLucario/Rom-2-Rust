// a ring of up to five nodes
static int often(void) { return rom2rust_below(4) != 0; }
INPUT(Walk) {
    int n = 1 + rom2rust_below(5);
    struct Node *all = rom2rust_room(n * sizeof *all);
    for (int i = 0; i < n; i++) {
        all[i].next = &all[(i + 1) % n];
        all[i].size = rom2rust_below(100);
        all[i].magic = ((all[i].size + 1234567u) * 40503u >> 7) + 1 - often();
    }
    gFirst = all;
    a->more = rom2rust_below(1000);
}
INPUT(InAnotherCard) {
    a->missing = 1;
}
