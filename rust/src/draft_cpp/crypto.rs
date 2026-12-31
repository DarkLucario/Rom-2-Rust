//! What the drafter says for the rest of Crypto++: `locks.rs` has the numbers, keys, curves and filters themselves.

use super::Ctx;
use super::bodies::at;
use super::keys::own_name;

/// The type of ours for a class of the library. `name` is without `CryptoPP::`.
pub fn class(name: &str, ctx: &Ctx<'_>) -> Option<String> {
    let own = |n: &str| Some(ctx.own(n));
    if let Some(of) = name.strip_prefix("CCM_Final<") {
        let all: Vec<&str> = of.strip_suffix('>')?.split(',').map(str::trim).collect();
        let [cipher, tag, _] = all.as_slice() else { return None };
        return (cipher.ends_with("Rijndael") && tag.parse::<usize>().is_ok()).then(|| format!("{}<{tag}>", ctx.own("CppCcm")));
    }
    if name.starts_with("SecBlock<unsigned char") || name.starts_with("SecBlock<CryptoPP::byte") {
        return Some("Vec<u8>".into());
    }
    let two = name.contains("EC2N");
    let sha = name.contains("SHA256");
    match name.split('<').next()? {
        "CCM_Base" | "AuthenticatedSymmetricCipher" | "AuthenticatedSymmetricCipherBase" => Some(format!("{}<0>", ctx.own("CppCcm"))),
        "RandomNumberGenerator" => own("CppSecret"),
        "Integer" => own("CppBig"),
        "PolynomialMod2" => own("CppPoly"),
        "EC2NPoint" => own("CppPoint"),
        "OID" => own("CppCurve"),
        "DL_GroupParameters_EC" | "DL_GroupParameters" | "DL_SimpleKeyAgreementDomainBase" if two => own("CppCurve"),
        // Cofactor or not, here only the one without.
        "DH_Domain" if two && name.contains("CofactorMultiplicationOption, 0>") => own("CppCurve"),
        "PK_FinalTemplate" if sha && name.contains("DL_SignerImpl<") && two && name.contains("DL_Algorithm_ECDSA") => own("CppCurveKey"),
        "PK_FinalTemplate" if sha && name.contains("DL_VerifierImpl<") && two && name.contains("DL_Algorithm_ECDSA") => own("CppCurveOpen"),
        "PK_FinalTemplate" if sha && (name.contains("TF_SignerImpl<") || name.contains("TF_VerifierImpl<")) && name.contains("PKCS1v15") && name.contains("CryptoPP::RSA,") => own("CppRsa"),
        "DL_PrivateKey" | "DL_PrivateKeyImpl" | "DL_PrivateKey_EC" | "DL_PrivateKey_WithSignaturePairwiseConsistencyTest" if two => own("CppCurveKey"),
        "DL_PublicKey" | "DL_PublicKeyImpl" | "DL_PublicKey_EC" if two => own("CppCurveOpen"),
        "RSAFunction" | "InvertibleRSAFunction" => own("CppRsa"),
        "NameValuePairs" | "AlgorithmParameters" => own("CppNames"),
        "BufferedTransformation" | "Filter" | "Sink" | "StringSinkTemplate" | "ArraySink" | "StringSource" | "ArraySource" | "Redirector" | "HexEncoder" | "HexDecoder" | "Base64Encoder" | "Base64Decoder"
        | "AuthenticatedEncryptionFilter" | "AuthenticatedDecryptionFilter" => own("CppPipe"),
        _ => None,
    }
}

/// If `made` makes it.
pub fn is(ty: &str) -> bool {
    matches!(own_name(ty), Some("CppCcm" | "CppBig" | "CppPoly" | "CppPoint" | "CppCurve" | "CppCurveKey" | "CppCurveOpen" | "CppRsa" | "CppNames" | "CppPipe"))
}

/// An object of `said`, which is `ty` here. The arguments are values or places with their types.
pub fn made(said: &str, ty: &str, args: &[(String, String)]) -> Option<String> {
    let name = said.trim_start_matches("::").trim_start_matches("CryptoPP::").split('<').next()?;
    let kind = own_name(ty)?;
    let v = |i: usize| args[i].0.as_str();
    let is_place = |i: usize| args.get(i).is_some_and(|a| a.1.starts_with('*'));
    // The place of an object, whether it has a name or not.
    let place = |i: usize, to: &str| format!("(&({}) as *const _ as *mut {to})", v(i));
    let bytes = |a: usize, n: usize| format!("crate::cpp::cpp_own::cpp_bytes(({}) as *const u8, ({}) as usize)", v(a), v(n));
    let next = |i: usize| args.get(i).map_or_else(|| "std::ptr::null_mut()".to_owned(), |a| format!("(({}) as *mut {ty})", a.0));
    let n = args.len();
    if n == 0 && kind != "CppPipe" {
        return Some(format!("<{ty}>::default()"));
    }
    Some(match (kind, name, n) {
        ("CppBig", _, 2 | 3) if is_place(0) => format!("<{ty}>::read({})", bytes(0, 1)),
        ("CppBig", _, 4) if is_place(0) => format!("<{ty}>::read_as({}, ({}) as i32)", bytes(0, 1), v(3)),
        ("CppBig", _, 1) if matches!(args[0].1.as_str(), "u8" | "u16" | "u32" | "u64") => format!("<{ty}>::from(({}) as u64)", v(0)),
        ("CppPoly", _, 2) if is_place(0) => format!("<{ty}>::read({})", bytes(0, 1)),
        ("CppPoint", _, 2) => format!("{ty} {{ identity: false, x: {}, y: {} }}", v(0), v(1)),
        // Parameters or a domain from the name of the curve, or from the parameters.
        ("CppCurve", _, 1) if own_name(&args[0].1) == Some("CppCurve") => v(0).to_owned(),
        ("CppCurveKey" | "CppCurveOpen" | "CppRsa", "PK_FinalTemplate", 1) => format!("(*{}).clone()", place(0, ty)),
        ("CppPipe", "StringSinkTemplate", 1) if args[0].1 == "String" => format!("<{ty}>::text({})", place(0, "String")),
        ("CppPipe", "StringSinkTemplate", 1) if args[0].1 == "Vec<u8>" => format!("<{ty}>::bytes({})", place(0, "Vec<u8>")),
        ("CppPipe", "ArraySink", 2) => format!("<{ty}>::room(({}) as *mut u8, ({}) as usize)", v(0), v(1)),
        ("CppPipe", "Redirector", 1) => format!("<{ty}>::other({})", place(0, ty)),
        ("CppPipe", "HexDecoder", 0 | 1) => format!("<{ty}>::letters(4, {})", next(0)),
        ("CppPipe", "Base64Decoder", 0 | 1) => format!("<{ty}>::letters(6, {})", next(0)),
        ("CppPipe", "HexEncoder", 0 | 1) => format!("<{ty}>::written(4, 0, {})", next(0)),
        ("CppPipe", "Base64Encoder", 0 | 1) => format!("<{ty}>::written(6, 72, {})", next(0)),
        ("CppPipe", "Base64Encoder", 2 | 3) => format!("<{ty}>::written(6, if {} {{ {} }} else {{ 0 }}, {})", v(1), if n == 3 { format!("({}) as usize", v(2)) } else { "72".into() }, next(0)),
        ("CppPipe", "AuthenticatedEncryptionFilter", 1 | 2) if own_name(&args[0].1) == Some("CppCcm") => format!("<{ty}>::lock({}, {})", place(0, &args[0].1), next(1)),
        // An error is thrown when nothing else is said.
        ("CppPipe", "AuthenticatedDecryptionFilter", 1..=3) if own_name(&args[0].1) == Some("CppCcm") => format!("<{ty}>::open({}, {}, {})", place(0, &args[0].1), next(1), if n == 3 { format!("({}) as u32", v(2)) } else { "16".into() }),
        ("CppPipe", "StringSource" | "ArraySource", 3 | 4) if is_place(0) && args[1].1 != "bool" => format!("<{ty}>::source({}, {}, {})", bytes(0, 1), v(2), next(3)),
        ("CppPipe", "StringSource" | "ArraySource", 2 | 3) if args[0].1.ends_with("i8") => format!("<{ty}>::source(std::ffi::CStr::from_ptr(({}) as *const i8).to_bytes(), {}, {})", v(0), v(1), next(2)),
        ("CppPipe", "StringSource" | "ArraySource", 2 | 3) if args[0].1 == "String" => format!("<{ty}>::source((*{}).as_bytes(), {}, {})", place(0, "String"), v(1), next(2)),
        _ => return None,
    })
}

/// The methods. `p0` is the object.
pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    if owner == "Vec<u8>" && name.starts_with("operator ") && matches!(result, "*mut u8" | "*const u8") && n == 1 {
        return Some(format!("(*p0).as_mut_ptr() as {result}")); // a `SecBlock` is where its bytes are
    }
    let kind = own_name(owner)?;
    let place = |i: usize, to: &str| format!("(*(&raw const *p{i}).cast::<crate::cpp::cpp_own::{to}>())");
    let is = |i: usize, what: &str| own_name(ty(i).trim_start_matches('&').trim_start_matches("*const ").trim_start_matches("*mut ")) == Some(what);
    let room = |at: &str, len: &str| format!("std::slice::from_raw_parts_mut(({at}) as *mut u8, ({len}) as usize)");
    let copied = |all: &str| format!("let all = {all}; std::ptr::copy_nonoverlapping(all.as_ptr(), OUT as *mut u8, all.len());");
    Some(match (kind, name, n) {
        ("CppBig" | "CppPoly", "Encode", 3 | 4) => format!("(*p0).write({});", room("p1", "p2")),
        ("CppBig", "MinEncodedSize", 1 | 2) => format!("(*p0).bytes().max(1) as {result}"),
        ("CppBig", "BitCount", 1) => format!("(*p0).bits() as {result}"),
        ("CppBig", "ByteCount", 1) => format!("(*p0).bytes() as {result}"),
        ("CppBig", "IsZero", 1) => "(*p0).zero()".into(),
        ("CppBig", "IsOdd", 1) => "(*p0).odd()".into(),
        ("CppRsa", "Initialize", 3) if is(1, "CppBig") => "(*p0).set(&*p1, &*p2);".into(),
        ("CppRsa", "Initialize", 4) if is(1, "CppBig") => "(*p0).set_all(&*p1, &*p2, &*p3);".into(),
        ("CppRsa", "SignatureLength" | "MaxSignatureLength", 1 | 2) => format!("(*p0).size() as {result}"),
        ("CppCurveKey" | "CppCurveOpen", "SignatureLength" | "MaxSignatureLength", 1 | 2) => format!("2 * CppCurve::SIZE as {result}"),
        ("CppRsa" | "CppCurveKey", "SignMessage", 5) => format!("let _ = p1; {} all.len() as {result}", copied("(*p0).sign(cpp_bytes(p2 as *const u8, p3 as usize))").replace("OUT", "p4")),
        ("CppRsa" | "CppCurveOpen", "VerifyMessage", 5) => "(*p0).check(cpp_bytes(p1 as *const u8, p2 as usize), cpp_bytes(p3 as *const u8, p4 as usize))".into(),
        ("CppCurveKey", "Initialize", 3) if is(1, "CppSecret") => "(*p0).any();".into(),
        ("CppCurveKey", "Initialize", 3) if is(2, "CppBig") => "(*p0).x = (*p2).clone();".into(),
        ("CppCurveKey", "Validate", 3) => "(*p0).sound()".into(),
        ("CppCurveKey", "GetPrivateExponent", 1) => "&raw const (*p0).x".into(),
        ("CppCurveKey", "MakePublicKey", 2) => "(*(&raw const *p1).cast_mut().cast::<CppCurveOpen>()) = (*p0).open();".into(),
        ("CppCurveOpen", "Initialize", 3) => format!("(*p0).at = {}.clone();", place(2, "CppPoint")),
        ("CppCurveOpen", "GetPublicElement", 1) => "&raw const (*p0).at".into(),
        ("CppCurve", "GetSubgroupOrder", 1) => "&raw const *(*p0).order()".into(),
        ("CppCurve", "EncodeElement", 4) => format!("{} ", copied(&format!("(*p0).encoded(&{}, p1)", place(2, "CppPoint"))).replace("OUT", "p3")),
        ("CppCurve", "GetEncodedElementSize", 2) => format!("if p1 {{ 1 + 2 * CppCurve::SIZE as {result} }} else {{ CppCurve::SIZE as {result} }}"),
        ("CppCurve", "AgreedValueLength" | "PrivateKeyLength", 1) => format!("CppCurve::SIZE as {result}"),
        ("CppCurve", "PublicKeyLength", 1) => format!("1 + 2 * CppCurve::SIZE as {result}"),
        ("CppCurve", "Agree", 4 | 5) => "(*p0).agree(cpp_bytes(p2 as *const u8, CppCurve::SIZE), cpp_bytes(p3 as *const u8, 1 + 2 * CppCurve::SIZE)).inspect(|all| std::ptr::copy_nonoverlapping(all.as_ptr(), p1 as *mut u8, all.len())).is_some()".into(),
        ("CppCcm", "SetKeyWithIV", 5) => "(*p0).set(cpp_bytes(p1 as *const u8, p2 as usize), cpp_bytes(p3 as *const u8, p4 as usize));".into(),
        ("CppCcm", "SpecifyDataLengths" | "UncheckedSpecifyDataLengths", 3 | 4) => "(*p0).lengths(p1 as u64, p2 as u64);".into(),
        ("CppNames", "operator()", 3 | 4) => format!("*p0 = std::mem::take(&mut *p0).with(p1, {}); p0", number("p2", ty(2))?),
        ("CppPipe", "ChannelPut", 4 | 5) => format!("let all = cpp_bytes(p2 as *const u8, p3 as usize); if {}.is_empty() {{ (*p0).put(all) }} else {{ (*p0).put_seen(all) }} 0", place_text()),
        ("CppPipe", "ChannelMessageEnd", 2..=4) => format!("if {}.is_empty() {{ (*p0).end(); }} false", place_text()),
        ("CppPipe", "Put", 3 | 4) if ty(1).starts_with('*') => "(*p0).put(cpp_bytes(p1 as *const u8, p2 as usize)); 0".into(),
        ("CppPipe", "MessageEnd", 1..=3) => "(*p0).end(); false".into(),
        ("CppPipe", "SetRetrievalChannel", 2) => String::new(),
        ("CppPipe", "GetLastResult", 1) => "(*p0).fine()".into(),
        ("CppPipe", "MaxRetrievable", 1) => format!("(*p0).ready() as {result}"),
        ("CppPipe", "Get", 3) => format!("if p2 == 0 {{ 0 }} else {{ (*p0).get({}) as {result} }}", room("p1", "p2")),
        ("CppPipe", "Attach", 2) => "(*p0).attach(p1.cast());".into(),
        ("CppPipe", "IsolatedInitialize" | "Initialize", 2) => format!("(*p0).set(&{});", place(1, "CppNames")),
        _ => return None,
    })
}

fn place_text() -> &'static str { "(*p1)" }

/// A setting as a number. One that is read later through a place keeps its address.
fn number(p: &str, ty: &str) -> Option<String> {
    Some(match ty {
        "bool" | "i32" | "u32" | "u64" | "u8" | "i64" => format!("{p} as u64"),
        _ => match at(ty.trim_start_matches('&'))? {
            of if of.starts_with('*') => format!("(*{p}).expose_provenance() as u64"),
            "bool" | "i32" | "u32" | "u64" | "u8" | "i64" => format!("(*{p}) as u64"),
            _ => return None,
        },
    })
}

/// The functions beside the classes. Their types can stand there without `CryptoPP::`.
pub fn free(name: &str, given: &[String], result: &str) -> Option<String> {
    let big = |i: usize| format!("(*(&raw const *p{i}).cast::<CppBig>())");
    Some(match (name, given.len(), own_name(result)) {
        ("sect233r1", 0, Some("CppCurve")) => "CppCurve".into(),
        ("ModularExponentiation", 3, Some("CppBig")) => format!("{}.power(&{}, &{})", big(0), big(1), big(2)),
        ("operator%", 2, Some("CppBig")) => format!("{}.rest(&{})", big(0), big(1)),
        ("operator*", 2, Some("CppBig")) => format!("{}.times(&{})", big(0), big(1)),
        ("operator+", 2, Some("CppBig")) => format!("{}.plus(&{})", big(0), big(1)),
        ("MakeParameters", 2 | 3, Some("CppNames")) => format!("CppNames::default().with(p0, {})", number("p1", &given[1])?),
        ("EncodingLookupArray" | "InsertLineBreaks" | "Pad" | "PaddingByte" | "MaxLineLength", 0, _) if result == "*const i8" => format!("c\"{name}\".as_ptr().cast()"),
        _ => return None,
    })
}

/// What a variable of the library holds.
pub fn value(name: &str, ty: &str) -> Option<&'static str> {
    match (name, ty) {
        ("AAD_CHANNEL", "String") => Some("String::from(\"AAD\")"),
        ("DEFAULT_CHANNEL", "String") => Some("String::new()"),
        _ => None,
    }
}

/// A method of a library that only does the work of another one, which a class of the project can have changed.
pub fn asks(name: &str) -> Option<&'static str> {
    (name == "SpecifyDataLengths").then_some("UncheckedSpecifyDataLengths")
}
