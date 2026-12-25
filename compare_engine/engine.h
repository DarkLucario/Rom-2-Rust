// Types shared by the comparison engine and the generated file around the original C code.
#pragma once
enum { K_INT, K_FLOAT, K_BOOL, K_PTR, K_REC, K_FN };
typedef struct Ty Ty;
typedef struct Fld Fld;
struct Ty { int kind, size, sign; const Ty *to; const Fld *f; int n; const char *name; void *const *fns; };  // a pointer: sign is 1 when it points to constants
struct Fld { const char *name; int off; const Ty *t; int count, bits; void (*set)(void *, unsigned long long); };
typedef struct { const char *name; void *at; const Ty *t; int count, steps; } Ref;  // steps: a constant list of functions. No real function belongs there but its own
typedef struct { const char *name; void (*call)(void *, void *); const Ty *args; int ret; const long long *lits; int nlits; const short *uses; int nuses; void (*shape)(void *); } Fn;  // shape: makes a random input valid
extern const Fn anyrust_fns[];
extern const Ty *const anyrust_types[];
extern const int anyrust_nfns, anyrust_ntypes;
extern const Ref anyrust_globals[];
extern const Ref anyrust_fakes[];
extern const Ref anyrust_named[];  // functions of this file whose address the code stores or that belong to another card
extern const int anyrust_aligns[], anyrust_nfakes, anyrust_nnamed;
void anyrust_called(int which, int n, const void *const *args, const int *sizes, const Ty *const *types);
void anyrust_called_more(int which, int n, const void *const *args, const int *sizes, const Ty *const *types, const char *format, const void *more);
void anyrust_answer(void *out, const Ty *t);
void anyrust_stops(void);  // the program stops itself here on purpose
void anyrust_waits(void);  // it waits for the next picture
extern void *const anyrust_device;  // the port of a chip that answers bit by bit, or 0
// For the files in WORK_FOLDER/inputs. INPUT(Name) { ... } gets the random arguments of the function Name as `a` and corrects them and the variables.
#define INPUT(f) static void anyrust_shape_##f(A_##f *a)
unsigned long long anyrust_below(unsigned long long n);  // a random number under n
void *anyrust_room(int size);  // memory for the input, filled with random bytes
unsigned int anyrust_low(void *function);  // an address of 32 bits that leads to this function, for programs that keep one in a u32
// ANSWER(Name) { ... } corrects what a function outside the card answers: `*r` is the random answer, p0, p1 and so on are the arguments.
