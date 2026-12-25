// Types shared by the comparison engine and the generated file around the original C code.
#pragma once
enum { K_INT, K_FLOAT, K_BOOL, K_PTR, K_REC, K_FN };
typedef struct Ty Ty;
typedef struct Fld Fld;
struct Ty { int kind, size, sign; const Ty *to; const Fld *f; int n; const char *name; void *const *fns; };  // a pointer: sign is 1 when it points to constants
struct Fld { const char *name; int off; const Ty *t; int count, bits; void (*set)(void *, unsigned long long); };
typedef struct { const char *name; void *at; const Ty *t; int count, steps; } Ref;  // steps: a constant list of functions. No real function belongs there but its own
typedef struct { const char *name; void (*call)(void *, void *); const Ty *args; int ret; const long long *lits; int nlits; const short *uses; int nuses; void (*shape)(void *); } Fn;  // shape: makes a random input valid
extern const Fn rom2rust_fns[];
extern const Ty *const rom2rust_types[];
extern const int rom2rust_nfns, rom2rust_ntypes;
extern const Ref rom2rust_globals[];
extern const Ref rom2rust_fakes[];
extern const Ref rom2rust_named[];  // functions of this file whose address the code stores or that belong to another card
extern const int rom2rust_aligns[], rom2rust_nfakes, rom2rust_nnamed;
void rom2rust_called(int which, int n, const void *const *args, const int *sizes, const Ty *const *types);
void rom2rust_called_more(int which, int n, const void *const *args, const int *sizes, const Ty *const *types, const char *format, const void *more);
void rom2rust_answer(void *out, const Ty *t);
void rom2rust_stops(void);  // the program stops itself here on purpose
void rom2rust_waits(void);  // it waits for the next picture
extern void *const rom2rust_device;  // the port of a chip that answers bit by bit, or 0
// For the files in WORK_FOLDER/inputs. INPUT(Name) { ... } gets the random arguments of the function Name as `a` and corrects them and the variables.
#define INPUT(f) static void rom2rust_shape_##f(A_##f *a)
unsigned long long rom2rust_below(unsigned long long n);  // a random number under n
void *rom2rust_room(int size);  // memory for the input, filled with random bytes
unsigned int rom2rust_low(void *function);  // an address of 32 bits that leads to this function, for programs that keep one in a u32
// ANSWER(Name) { ... } corrects what a function outside the card answers: `*r` is the random answer, p0, p1 and so on are the arguments.
