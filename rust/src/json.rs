//! JSON as Python's json.dumps writes it, so that both versions make the same files.
use serde_json::Value;

/// Between two things, and after a name: `", "` and `": "` when Python is not asked for something else.
pub fn dumps(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out, ", ", ": ", true);
    out
}

/// With separators=(",", ":").
pub fn compact(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out, ",", ":", true);
    out
}

/// With ensure_ascii=False.
pub fn readable(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out, ", ", ": ", false);
    out
}

/// With indent=N. Letters outside ASCII stay as they are when `ascii` is false.
pub fn indented(v: &Value, indent: usize, ascii: bool) -> String {
    let mut out = String::new();
    lines(v, &mut out, indent, 0, ascii);
    out
}

fn lines(v: &Value, out: &mut String, indent: usize, deep: usize, ascii: bool) {
    let gap = |out: &mut String, deep: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', indent * deep));
    };
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                gap(out, deep + 1);
                lines(x, out, indent, deep + 1, ascii);
            }
            gap(out, deep);
            out.push(']');
        }
        Value::Object(o) if !o.is_empty() => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(if i > 0 { "," } else { "" });
                gap(out, deep + 1);
                text(k, out, ascii);
                out.push_str(": ");
                lines(x, out, indent, deep + 1, ascii);
            }
            gap(out, deep);
            out.push('}');
        }
        _ => write(v, out, ", ", ": ", ascii),
    }
}

fn write(v: &Value, out: &mut String, comma: &str, colon: &str, ascii: bool) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) if n.is_f64() => out.push_str(&float(n.as_f64().unwrap_or_default())),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => text(s, out, ascii),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                out.push_str(if i > 0 { comma } else { "" });
                write(x, out, comma, colon, ascii);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(if i > 0 { comma } else { "" });
                text(k, out, ascii);
                out.push_str(colon);
                write(x, out, comma, colon, ascii);
            }
            out.push('}');
        }
    }
}

fn text(s: &str, out: &mut String, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || ascii && !(' '..='~').contains(&c) => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A number as Python's repr() writes it.
pub fn float(x: f64) -> String {
    if !x.is_finite() {
        return if x.is_nan() { "NaN" } else if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let short = format!("{x:e}");
    let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
    match exponent.parse::<i32>().unwrap_or(0) {
        e if (-4..16).contains(&e) => format!("{x:?}"),
        e => format!("{digits}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Python itself says what is right.
    #[test]
    fn the_same_as_in_python() {
        let v = json!({"a": [1, 2.0, 0.1, 1e-5, 1e-4, 1.5e16, 1e15, -0.0, 123456789012i64], "é \"\\\n\u{1}\u{7f}😀": {}, "n": null, "l": [], "b": [true, {"x": "y"}]});
        let code = "import json,sys; v=json.loads(sys.stdin.buffer.read()); sys.stdout.reconfigure(encoding='utf8',newline='\\n'); print(json.dumps(v)); print(json.dumps(v,separators=(',',':'))); print(json.dumps(v,ensure_ascii=False)); print(json.dumps(v,indent=1,ensure_ascii=False))";
        let done = crate::leash::Program::new("python").args(["-I", "-c", code]).input(v.to_string().into()).out(crate::leash::Out::Kept).run().unwrap();
        assert_eq!(format!("{}\n{}\n{}\n{}\n", dumps(&v), compact(&v), readable(&v), indented(&v, 1, false)), String::from_utf8(done.out).unwrap());
    }
}
