//! `ciphers.rs` against what the standards say (FIPS 180, FIPS 197, SP 800-38A, RFC 1321, 2202, 4231 and 4493).
#![allow(dead_code)]
include!("ciphers.rs");

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn raw(s: &str) -> Vec<u8> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect()
}

fn digest<const N: u8>(parts: &[&[u8]]) -> String {
    let mut d = CppDigest::<N>::default();
    parts.iter().for_each(|p| d.feed(p));
    hex(&d.done())
}

#[test]
fn digests_are_those_of_the_standards() {
    assert_eq!(digest::<2>(&[b"abc"]), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(digest::<2>(&[]), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(digest::<2>(&[b"abcdbcdecdefdefgefghfghighij", b"hijkijkljklmklmnlmnomnopnopq"]), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    assert_eq!(digest::<1>(&[b"abc"]), "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(digest::<5>(&[b"abc"]), "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(digest::<5>(&[b"message digest"]), "f96b697d7cb7938d525a2f31aaf161d0");
    let many = vec![b'a'; 1_000_000];
    assert_eq!(digest::<1>(&many.chunks(977).collect::<Vec<_>>()), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
}

#[test]
fn aes_and_its_codes_are_those_of_the_standards() {
    let plain: [u8; 16] = std::array::from_fn(|i| (i * 17) as u8);
    for (n, says) in [(16, "69c4e0d86a7b0430d8cdb78070b4c55a"), (24, "dda97ca4864cdfe06eaf70a0ec0d7191"), (32, "8ea2b7ca516745bfeafc49904b496089")] {
        let aes = CppAes::new(&(0..n).collect::<Vec<u8>>());
        assert_eq!(hex(&aes.lock(plain)), says);
        assert_eq!(aes.open(aes.lock(plain)), plain);
    }
    let key = raw("2b7e151628aed2a6abf7158809cf4f3c");
    let text = raw("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51");
    let mut out = vec![0; 32];
    let mut chain = CppCipher::<1>::default();
    chain.set(&key, &(0..16).collect::<Vec<u8>>());
    unsafe { chain.run(out.as_mut_ptr(), text.as_ptr(), 32) };
    assert_eq!(hex(&out), "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2");
    let mut back = CppCipher::<2>::default();
    back.set(&key, &(0..16).collect::<Vec<u8>>());
    let at = out.as_mut_ptr();
    unsafe { back.run(at, at, 32) };
    assert_eq!(out, text);
    let mut count = CppCipher::<0>::default();
    count.set(&key, &raw("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff"));
    for (from, to) in [(0, 5), (5, 21), (21, 32)] {
        unsafe { count.run(out.as_mut_ptr().add(from), text.as_ptr().add(from), to - from) };
    }
    assert_eq!(hex(&out), "874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff");
    count.seek(19);
    let mut one = [0u8];
    unsafe { count.run(one.as_mut_ptr(), text.as_ptr().add(19), 1) };
    assert_eq!(one[0], out[19]);
    let mut code = CppCmac::default();
    code.set(&key);
    assert_eq!(hex(&code.done()), "bb1d6929e95937287fa37d129b756746");
    code.feed(&text[..16]);
    assert_eq!(hex(&code.done()), "070a16b46b4d4144f79bdd9dd04a287c");
    code.feed(&text[..7]);
    code.feed(&raw("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411")[7..]);
    assert_eq!(hex(&code.done()), "dfa66747de9ae63030ca32611497c827");
    let mut code = CppHmac::<2>::default();
    code.set(b"Jefe");
    for _ in 0..2 {
        code.feed(b"what do ya want ");
        code.feed(b"for nothing?");
        assert_eq!(hex(&code.done()), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }
    code.set(&[0xaa; 131]);
    code.feed(b"Test Using Larger Than Block-Size Key - Hash Key First");
    assert_eq!(hex(&code.done()), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
    let mut code = CppHmac::<1>::default();
    code.set(b"Jefe");
    code.feed(b"what do ya want for nothing?");
    assert_eq!(hex(&code.done()), "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79");
}
