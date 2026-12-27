// Runs the ORIGINAL C and the Rust port on the same random inputs. Fill in the three TODOs, then delete the panic.
// Never change this test, or the inputs, to hide a difference: fix the port.
#![allow(non_snake_case, unused)]

// TODO 1: declare the original functions, with the same argument types. Prototypes from the C file:
PROTOTYPES
extern "C" {
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, max: u64) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 11) % max }
}

/// Spare bytes on both sides, so a wrong offset shows up as a difference and not a crash.
const PAD: usize = 1 << 16;
/// `size` random bytes with the padding around them. Clone it to give each side its own copy.
fn buffer(rng: &mut Rng, size: usize) -> Vec<u8> { (0..size + 2 * PAD).map(|_| rng.below(256) as u8).collect() }
/// The address of the real data inside such a buffer. Compare whole buffers afterwards.
fn data(buffer: &mut Vec<u8>) -> *mut u8 { unsafe { buffer.as_mut_ptr().add(PAD) } }

// Tip: write one #[test] function for each original function. Then a mistake in one does not hide the others.
#[test]
fn port_matches_original() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for case in 0..500 {
        // TODO 2: make random but valid inputs for EVERY function above. Include 0, 1, the maximum and special values.
        // Buffers: let mut a = buffer(&mut rng, size); let mut b = a.clone(); then pass data(&mut a) and data(&mut b).
        // TODO 3: call the original on one copy and the port on the other. assert_eq! the results AND the whole
        // buffers, the inputs too, and print the inputs when they differ.
        panic!("this comparison is not written yet");
    }
}
