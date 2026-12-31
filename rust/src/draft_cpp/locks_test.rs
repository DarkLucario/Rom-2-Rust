//! `locks.rs` against what OpenSSL and the Python package `cryptography` say. The keys were made for this test only.
#![allow(dead_code)]
include!("ciphers.rs");
include!("locks.rs");

/// As in `own.rs`, without what is of no use here.
struct CppThrown;

impl CppThrown {
    fn text(kinds: &'static [&'static str], what: &str) -> ! { panic!("{}: {what}", kinds[0]) }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn raw(s: &str) -> Vec<u8> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect()
}

fn stops(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
    *std::panic::catch_unwind(f).unwrap_err().downcast::<String>().unwrap()
}

const SAID: &[u8] = b"what the original says";

#[test]
fn large_numbers_are_right() {
    let (a, b, m) = (CppBig::read(&raw("1f40fc92da241694750979ee6cf582f2d5d7d28e18335de05abc54d0560e0f5302860c652bf08d560252aa5e74210546f369fbbbce8c12cfc7957b2652fe9a75")), CppBig::read(&raw("5267768822ee624d48fce15ec5ca79cbd602cb7f4c2157a516556991f22ef8c7b5ef7b18d1ff41c59370efb0858651d44a936c11b7b144c48fe04df3c6a3e8da")), CppBig::read(&raw("f14aae6a0e050b74e4b7b9a5b2ef1a60ceccbbca39b132ae3e8bf88d3a946c6d8687f3266fd2b626419d8b67dcf1d8d7c0fe72d4919d9bd05efbd37070cfb41b")));
    assert_eq!(a.power(&b, &m), CppBig::read(&raw("2970b5b5a662b008608f27df2759086dc31802a3f8660c468d559906a781eb2ac4a0e8fbfdb2b76e3d31155eb1124a27d517f9916134269d37c2d61c6c6c97a3")));
    assert_eq!(a.power(&b, &m.minus(&CppBig::from(1))), CppBig::read(&raw("08d6ea6632dcef596c7c262b097be586a3afdaec0fb37b1ee07ae5f85d2387fe7932d6216a12ec2e9ba1594b63ec2ba342ef757ea1aafdb7fe5a76280c10e97b")));
    assert_eq!(a.times(&b).plus(&m).rest(&a), m.rest(&a));
    let mut small = [0u8; 3];
    CppBig::from(0x1234_5678).write(&mut small);
    assert_eq!(small, [0x34, 0x56, 0x78]);
    assert_eq!((CppBig::from(256).bits(), CppBig::from(255).bytes(), CppBig::default().bits()), (9, 1, 0));
    assert_eq!(CppBig::read_as(&[1, 2], 0), CppBig::from(0x201));
    assert!(stops(|| { CppBig::from(1).rest(&CppBig::default()); }).contains("DivideByZero"));
}

#[test]
fn rsa_signs_and_checks_like_openssl() {
    let (n, e, d) = (CppBig::read(&raw("a7671944f213fce336d78a8d0112acab99c5e3604e052b563b5e06e98e27ca9ce8f9dc4e81285ada6aa9fd19536ad154827b9d4006516c02ab4d7d1821f1bc5e607174e1366721df0c735eca5ed2cb01020d3bf245c73706ebc59728732d0152cf509c4cc621aed36310024e63294ce126e6cfb5350ec450c809afd6ed120781")), CppBig::from(65537), CppBig::read(&raw("2435217b0f1d11a297771149a444c4c22cf56753aa2c660e35b305adb88894c35184d188cd58cc25d7d242a31aaeccee0976f1312aecab7efc4c3b555fea2842abc990b853b835ee1c4bd1ec866eeb285ae63b15b78225f20ced6ce8c04df436b711e1567b73aa730878af7fb8fd29dee2d751d14e65e4bd79117175a74c302d")));
    let (mut key, mut open) = (CppRsa::default(), CppRsa::default());
    key.set_all(&n, &e, &d);
    open.set(&n, &e);
    let mut signature = key.sign(SAID);
    assert_eq!(hex(&signature), "12009626762d6e71a992e72de0e1c5aa940e3d7d3ef78c0d15660a60cdbe6d2aa232e1e154dafe569b8bb8f289e7ab805099ef4cdd5a9673ceaa4ff86ba8c740a729b5aaa91f0a2533dcdac39c53c16328aeb0dacbdfc2ac48f4a806ba6b5295dcb02ef618b73896597b7455acbdda2b84819eb7fdbe26d76d973bb3858ed1ff");
    assert!(open.check(SAID, &signature) && !open.check(b"something else", &signature));
    signature[5] ^= 1;
    assert!(!open.check(SAID, &signature));
    assert!(stops(|| { CppRsa::default().check(SAID, &[1]); }).contains("KeyTooShort"));
}

#[test]
fn the_curve_is_that_of_openssl() {
    let curve = CppCurve;
    assert!(curve.has(&CppCurve::START) && curve.many(&CppCurve::START, curve.order()).identity);
    let key = |x: &str| CppCurveKey { x: CppBig::read(&raw(x)) };
    let (a, b) = (key("0018dd19428d4590ee71c5530ffbece13bf0c796bd2f62b50f2f26d45768"), key("006fdc26535d0143c1bb5c3700db11bfc5f413c255bb6ee1b75b1b1ee32c"));
    let (open_a, open_b) = (curve.encoded(&a.open().at, true), curve.encoded(&b.open().at, true));
    assert_eq!(hex(&open_a), "040149b6a1ed6eac74c57b5bf328b7754c3013bf86556ea4b574d93336f05301454680dc66d00cca3137cfd7c8f1ac43f7a76bcb321c54b72f6a0cea21");
    assert_eq!(hex(&open_b), "04004ad5ab5dc53b30dba289326fc162e2d93c35c788d5e44f80098b3224fc00f33f115deb7cd96b014977f3f0f8b7f54fc06b63a9c4f2a329c611f496");
    let mut secret = [0; 30];
    a.x.write(&mut secret);
    assert_eq!(hex(&curve.agree(&secret, &open_b).unwrap()), "005d805aae62a4cc9ab294956d5b2d1e846fc8f302861a2d1cbe285596f6");
    let mut wrong = open_b.clone();
    wrong[7] ^= 1;
    assert_eq!(curve.agree(&secret, &wrong), None);
    let mut signature = raw("00d680d83ad2085fd5e317c81dd60df9723661d8be3d040ced94ba5e144000a93329c0625c70ee7d8d2250ecc5fa9ccab04f88afcdcdc0f0634ecf65");
    assert!(a.open().check(SAID, &signature) && !b.open().check(SAID, &signature) && !a.open().check(b"no", &signature));
    signature[40] ^= 1;
    assert!(!a.open().check(SAID, &signature));
    let mut any = CppCurveKey::default();
    any.any();
    assert!(any.sound() && any.open().check(SAID, &any.sign(SAID)));
}

#[test]
fn ccm_and_its_filters_are_those_of_openssl() {
    let key: Vec<u8> = (0..16).collect();
    let data: Vec<u8> = (0..45u32).map(|i| (i * 7) as u8).collect();
    let lock = |header: &[u8]| {
        let mut by = CppCcm::<8>::default();
        by.set(&key, &(20..33).collect::<Vec<u8>>());
        by.lengths(header.len() as u64, 45);
        let mut pipe = CppPipe::lock(&raw mut by, std::ptr::null_mut());
        header.chunks(9).for_each(|h| pipe.put_seen(h));
        data.chunks(13).for_each(|d| pipe.put(d));
        pipe.end();
        let mut out = vec![0; pipe.ready()];
        assert_eq!(pipe.get(&mut out), out.len());
        out
    };
    let locked = lock(b"header of the message");
    assert_eq!(hex(&locked), "7402670a7c22eecc2247b8762e8bcfc7849b7666d3d9a3200a15ef6f461f0c8556e9a9328b2fc75f8293254ea83c12d2de21be2d1d");
    let mut digest = CppDigest::<2>::default();
    digest.feed(&lock(&vec![0; 70000]));
    assert_eq!(hex(&digest.done()), "2fd78e67526226c89db120d38ad84351f13c1384abbcd8aac05a283a52145d12");
    let open = |all: &[u8], flags: u32| {
        let mut by = CppCcm::<16>::default();
        by.set(&key, &(20..32).collect::<Vec<u8>>());
        by.lengths(0, 45);
        let mut out = vec![0; 45];
        let to = Box::into_raw(Box::new(CppPipe::room(out.as_mut_ptr(), 45)));
        let mut pipe = CppPipe::open(&raw mut by, to, flags);
        drop(unsafe { CppPipe::source(all, true, Box::into_raw(Box::new(CppPipe::other(&raw mut pipe)))) });
        (out, pipe.fine())
    };
    let mut locked = raw("98c8d1830c93f5d1ed4b28580782f912a1a0c3f3383da34321aebb9655e61d3b1468fcd899c9bfc7562238a7f5c38502bc9b3386b3300548789f8840a6");
    assert_eq!(open(&locked, 16), (data.clone(), true));
    locked[3] ^= 1;
    assert!(!open(&locked, 0).1);
    assert!(stops(move || { open(&locked, 16); }).contains("HashVerificationFailed"));
}

#[test]
fn letters_are_read_and_written() {
    let run = |what: &[u8], by: &dyn Fn(*mut CppPipe) -> CppPipe| {
        let mut out = String::new();
        let next = Box::into_raw(Box::new(by(Box::into_raw(Box::new(CppPipe::text(&raw mut out))))));
        drop(unsafe { CppPipe::source(what, true, next) });
        out
    };
    assert_eq!(run(b"4a 6F-", &|n| CppPipe::letters(4, n)), "Jo");
    assert_eq!(run(b"am\nVsbHk=", &|n| CppPipe::letters(6, n)), "jelly");
    assert_eq!(run(b"jelly", &|n| CppPipe::written(6, 0, n)), "amVsbHk=");
    assert_eq!(run(b"jelly", &|n| CppPipe::written(6, 5, n)), "amVsb\nHk=\n");
    assert_eq!(run(b"Jo", &|n| CppPipe::written(4, 0, n)), "4A6F");
    let letters: Vec<u8> = CPP_64.iter().map(|b| if *b == b'/' { b'-' } else { *b }).collect();
    let mut out = String::new();
    let mut pipe = CppPipe::written(6, 72, std::ptr::null_mut());
    let names = unsafe { CppNames::default().with(c"EncodingLookupArray".as_ptr().cast(), letters.as_ptr().expose_provenance() as u64).with(c"InsertLineBreaks".as_ptr().cast(), 0).with(c"Pad".as_ptr().cast(), 0) };
    pipe.set(&names);
    unsafe { pipe.attach(Box::into_raw(Box::new(CppPipe::text(&raw mut out)))) };
    pipe.put(&[0xff, 0xff, 0xff, 0]);
    pipe.end();
    assert_eq!(out, "----AA");
}
