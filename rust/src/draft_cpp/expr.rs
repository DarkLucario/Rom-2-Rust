//! C++ expression lowering for `draft_cpp`.
use super::{Ctx, templates, types, known};
use crate::ast::N;
use crate::types::ident;

/// Extracts a compile-time integer constant from an `EnumConstantDecl`.
pub fn enum_const_val(node: N<'_>) -> Option<i128> {
    if let Some(v) = node.number() {
        return Some(v);
    }
    for k in node.inner() {
        if let Some(v) = k.number() {
            return Some(v);
        }
        if let Some(v) = enum_const_val(k) {
            return Some(v);
        }
    }
    None
}

/// Integers whose arithmetic wraps in C++. The two small signed ones are calculated
/// as `int` and cut off when stored. Overflow of `int` itself has no meaning in C++,
/// so there the plain operators stay.
const WRAPS: [&str; 7] = ["u8", "u16", "u32", "u64", "usize", "i8", "i16"];

/// `x` as something that a method can be called on. A bare number has no type yet.
fn typed<'a>(x: &str, node: N<'a>, ctx: &Ctx<'a>) -> String {
    if x.contains(|c: char| c.is_ascii_alphabetic()) {
        format!("({x})")
    } else {
        format!("(({x}) as {})", types::map_cpp_type(node.plain_type(), ctx))
    }
}

/// True when writing the place twice would do something twice.
fn acts(place: N<'_>) -> bool {
    crate::ast::walk(place).any(|n| n.kind.ends_with("CallExpr") || n.kind == "CompoundAssignOperator"
        || (n.kind == "UnaryOperator" && matches!(n.opcode, "++" | "--")) || (n.kind == "BinaryOperator" && n.opcode == "="))
}

/// `+`, `-`, `*` and their assignments for the types that wrap. None for everything else.
fn wrapping<'a>(node: N<'a>, lhs: &str, rhs: &str, ctx: &Ctx<'a>) -> Option<String> {
    let method = match node.opcode.trim_end_matches('=') {
        "+" => "wrapping_add",
        "-" => "wrapping_sub",
        "*" => "wrapping_mul",
        _ => return None,
    };
    let (left, right) = (node.inner()[0], node.inner()[1]);
    let ty = types::map_cpp_type(left.plain_type(), ctx);
    if !WRAPS.contains(&ty.as_str()) {
        return None;
    }
    if node.kind == "BinaryOperator" {
        return Some(format!("{}.{method}({rhs})", typed(lhs, left, ctx)));
    }
    // Calculated in a wider type and then cut off gives the same as cutting off first.
    // That is not so for a floating-point value.
    let from = types::map_cpp_type(right.plain_type(), ctx);
    if !WRAPS.contains(&from.as_str()) && !matches!(from.as_str(), "i32" | "i64" | "isize") {
        return None;
    }
    let rhs = if from == ty { rhs.to_owned() } else { format!("({rhs}) as {ty}") };
    Some(if acts(left) {
        format!("{{ let __by = {rhs}; let __at = &mut ({lhs}); *__at = __at.{method}(__by); }}")
    } else {
        format!("{lhs} = {lhs}.{method}({rhs})")
    })
}

/// `++` and `--`. After the operand they give the value from before.
fn step<'a>(node: N<'a>, place: N<'a>, x: &str, ctx: &Ctx<'a>) -> String {
    let ty = types::map_cpp_type(node.plain_type(), ctx);
    let (op, method) = if node.opcode == "++" { ("+", "wrapping_add") } else { ("-", "wrapping_sub") };
    let number = WRAPS.contains(&ty.as_str()) || matches!(ty.as_str(), "i32" | "i64" | "isize");
    if !number {
        return format!("{{ {x} {op}= 1; {x} }}");
    }
    let (first, x) = if acts(place) { (format!("let __at = &mut ({x}); "), "(*__at)") } else { (String::new(), x) };
    let change = if WRAPS.contains(&ty.as_str()) { format!("{x} = {x}.{method}(1)") } else { format!("{x} {op}= 1") };
    if node.postfix {
        format!("{{ {first}let __old = {x}; {change}; __old }}")
    } else {
        format!("{{ {first}{change}; {x} }}")
    }
}

pub(super) fn arguments<'a>(callee: N<'a>, args: &[N<'a>], ctx:&mut Ctx<'a>) -> Result<Vec<String>,String> {
    let mut target=callee;
    while matches!(target.kind,"ImplicitCastExpr"|"ParenExpr") {
        target=target.inner().first().ok_or("missing call target")?;
    }
    let id=target.refers().map_or(target.decl_id,|d|d.id);
    args.iter().enumerate().map(|(i,a)| {
        if a.kind!="CXXDefaultArgExpr" || !a.inner().is_empty() {return draft_expr(a,ctx)}
        known::default_argument(id,i,ctx)
    }).collect()
}

pub fn draft_expr<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    match node.kind {
        "IntegerLiteral" => Ok(node.value.unwrap_or("0").to_owned()),
        "FloatingLiteral" => Ok(node.value.unwrap_or("0.0").to_owned()),
        "CharacterLiteral" => {
            let v = node.number().unwrap_or(0) as u8;
            Ok(format!("{v}u8"))
        }
        "StringLiteral" => Ok(node.value.unwrap_or("\"\"").to_owned()),
        "CXXBoolLiteralExpr" => Ok(node.value.unwrap_or("false").to_owned()),
        "CXXNullPtrLiteralExpr" => Ok("std::ptr::null_mut()".to_owned()),
        "CXXThisExpr" => Ok("self".to_owned()),
        "ParenExpr" => {
            let inner = node.inner().first().ok_or("empty ParenExpr")?;
            Ok(format!("({})", draft_expr(inner, ctx)?))
        }
        "ImplicitCastExpr"
        | "CXXRewrittenBinaryOperator"
        | "MaterializeTemporaryExpr"
        | "ExprWithCleanups"
        | "CXXBindTemporaryExpr"
        | "PredefinedExpr"
        | "CXXStdInitializerListExpr"
        | "CXXDefaultArgExpr"
        | "ConstantExpr" => {
            if let Some(v) = node.value
                && node.kind == "ConstantExpr"
                && (v.parse::<i128>().is_ok() || matches!(v, "true" | "false"))
            {
                return Ok(v.to_owned());
            }
            let inner = node.inner().first().ok_or_else(|| format!("empty {}", node.kind))?;
            let expr = draft_expr(inner, ctx)?;
            if node.kind == "ImplicitCastExpr" && node.cast == "IntegralToBoolean" {
                return Ok(format!("(({expr}) != 0)"));
            }
            if node.kind == "ImplicitCastExpr" && node.cast == "IntegralCast" {
                let target = types::map_cpp_type(node.plain_type(), ctx);
                if matches!(target.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "usize" | "isize") {
                    return Ok(format!("(({expr}) as {target})"));
                }
            }
            Ok(expr)
        }
        "CXXStaticCastExpr" | "CXXReinterpretCastExpr" | "CXXConstCastExpr" | "CStyleCastExpr" | "CXXFunctionalCastExpr" => {
            let inner = node.inner().first().ok_or_else(|| format!("empty {}", node.kind))?;
            let expr = draft_expr(inner, ctx)?;
            let target = types::map_cpp_type(node.plain_type(), ctx);
            if node.kind == "CXXConstCastExpr" || (node.kind == "CXXFunctionalCastExpr"
                && matches!(inner.kind, "InitListExpr" | "CXXConstructExpr")) {
                return Ok(expr);
            }
            Ok(format!("(({expr}) as {target})"))
        }
        "DeclRefExpr" => {
            let raw = node
                .refers()
                .map(|r| r.name())
                .filter(|s| !s.is_empty())
                .or(node.name)
                .unwrap_or("");
            if raw.is_empty() {
                return Err("unnamed DeclRefExpr".into());
            }
            if let Some(r) = node.refers()
                && let Some(tname) = ctx.template_names.get(r.id)
            {
                return Ok(tname.clone());
            }
            let id = ident(raw);
            if ctx.ref_locals.contains(&id) {
                Ok(format!("(*{id})"))
            } else {
                Ok(id)
            }
        }
        "MemberExpr" => {
            let base = node.inner().first().ok_or("empty MemberExpr")?;
            let b = draft_expr(base, ctx)?;
            let field = ctx.known.fields.get(node.decl_id);
            let fid = match (node.name(), field) {
                ("", Some(f)) => f.name.clone(),
                ("", None) => return Err("unnamed MemberExpr".into()),
                (name, _) => ident(name),
            };
            let place = if node.arrow && b != "self" { format!("(*{b}).{fid}") } else { format!("{b}.{fid}") };
            Ok(if field.is_some_and(|f| f.wrapped) { format!("(*{place})") } else { place })
        }
        "ArraySubscriptExpr" => {
            if node.inner().len() < 2 {
                return Err("malformed ArraySubscriptExpr".into());
            }
            let arr = draft_expr(node.inner()[0], ctx)?;
            let idx = draft_expr(node.inner()[1], ctx)?;
            Ok(format!("{arr}[({idx}) as usize]"))
        }
        "BinaryOperator" | "CompoundAssignOperator" => {
            if node.inner().len() < 2 {
                return Err(format!("malformed {}", node.kind));
            }
            let lhs = draft_expr(node.inner()[0], ctx)?;
            let rhs = draft_expr(node.inner()[1], ctx)?;
            let op = node.opcode;
            if let Some(wrapped) = wrapping(node, &lhs, &rhs, ctx) {
                Ok(wrapped)
            } else if op == "," {
                Ok(format!("{{ {lhs}; {rhs} }}"))
            } else {
                Ok(format!("{lhs} {op} {rhs}"))
            }
        }
        "UnaryOperator" => {
            let inner = node.inner().first().ok_or("empty UnaryOperator")?;
            let x = draft_expr(inner, ctx)?;
            match node.opcode {
                "++" | "--" => Ok(step(node, inner, &x, ctx)),
                "-" if WRAPS.contains(&types::map_cpp_type(node.plain_type(), ctx).as_str()) => Ok(format!("{}.wrapping_neg()", typed(&x, node, ctx))),
                "-" => Ok(format!("-({x})")),
                "+" => Ok(format!("+({x})")),
                "!" => Ok(format!("!({x})")),
                "~" => Ok(format!("!({x})")),
                "*" => Ok(format!("(*({x}))")),
                "&" => Ok(format!("(&mut ({x}))")),
                other => Err(format!("unsupported unary op {other}")),
            }
        }
        "ConditionalOperator" => {
            if node.inner().len() < 3 {
                return Err("malformed ConditionalOperator".into());
            }
            let c = draft_expr(node.inner()[0], ctx)?;
            let t = draft_expr(node.inner()[1], ctx)?;
            let e = draft_expr(node.inner()[2], ctx)?;
            Ok(format!("if {c} {{ {t} }} else {{ {e} }}"))
        }
        "CallExpr" => {
            let kids = node.inner();
            let callee = kids.first().ok_or("empty CallExpr")?;
            let callee_rs = draft_callee(callee, ctx)?;
            let args = arguments(callee,&kids[1..],ctx)?;
            Ok(format!("{callee_rs}({})", args.join(", ")))
        }
        "CXXMemberCallExpr" => super::class::draft_member_call(node, ctx),
        "CXXOperatorCallExpr" => super::class::draft_operator_call(node, ctx),
        "CXXConstructExpr" | "CXXTemporaryObjectExpr" => super::class::draft_construct(node, ctx),
        "CXXNewExpr" => super::class::draft_new(node, ctx),
        "CXXDeleteExpr" => super::class::draft_delete(node, ctx),
        "LambdaExpr" => templates::draft_lambda(node, ctx),
        "CXXThrowExpr" => {
            let payload = node
                .inner()
                .first()
                .map(|e| draft_expr(e, ctx))
                .transpose()?
                .unwrap_or_else(|| "\"cpp exception\"".into());
            if ctx.in_throwing_fn {
                Ok(format!("return Err(format!(\"{{:?}}\", {payload}))"))
            } else {
                Ok(format!("panic!(\"cpp throw: {{:?}}\", {payload})"))
            }
        }
        "InitListExpr" => {
            // std::array is an aggregate containing a single C array field.
            if types::strip_cv(node.plain_type()).starts_with("std::array<")
                && let [field] = node.inner()
                && field.plain_type().ends_with(']')
            {
                if field.kind == "InitListExpr" {
                    return draft_expr(field, ctx);
                }
                if field.kind == "ImplicitValueInitExpr" {
                    return Ok(types::default_value_for(&types::map_cpp_type(node.plain_type(), ctx)));
                }
            }
            if let Some(record) = known::record_list(node, ctx)? {
                return Ok(record);
            }
            let ty = types::map_cpp_type(node.plain_type(), ctx);
            if known::is_plain(&ty) && !ty.starts_with('[') {
                return match node.inner() {
                    [] => Ok(types::default_value_for(&ty)),
                    [one] => draft_expr(one, ctx),
                    _ => Err("list of values for one number".into()),
                };
            }
            // A table with fewer values than places: first what the other places get, then the values.
            if let [rest, given @ ..] = node.part("array_filler") {
                let (elem, places) = ty.strip_prefix('[').and_then(|t| t.strip_suffix(']')).and_then(|t| t.rsplit_once(';'))
                    .and_then(|(e, n)| Some((e.trim(), n.trim().parse::<usize>().ok()?)))
                    .ok_or("table of unknown length")?;
                let rest = match rest.kind {
                    "ImplicitValueInitExpr" => types::default_value_for(elem),
                    _ => draft_expr(rest, ctx)?,
                };
                let mut elems = given.iter().map(|k| draft_expr(k, ctx)).collect::<Result<Vec<_>, _>>()?;
                if elems.is_empty() && known::is_plain(elem) {
                    return Ok(format!("[{rest}; {places}]"));
                }
                if places <= 64 {
                    elems.resize(places.max(elems.len()), rest);
                    return Ok(format!("[{}]", elems.join(", ")));
                }
                let arms: String = elems.iter().enumerate().map(|(i, e)| format!("{i} => {e}, ")).collect();
                return Ok(format!("std::array::from_fn(|__i| match __i {{ {arms}_ => {rest} }})"));
            }
            let mut elems = Vec::new();
            for k in node.inner() {
                elems.push(draft_expr(k, ctx)?);
            }
            Ok(format!("[{}]", elems.join(", ")))
        }
        "UnaryExprOrTypeTraitExpr" => {
            let ty = node
                .part("argType")
                .first()
                .map(|t| types::map_cpp_type(t.plain_type(), ctx))
                .unwrap_or_else(|| "u8".into());
            match node.name() {
                "alignof" => Ok(format!("std::mem::align_of::<{ty}>()")),
                _ => Ok(format!("std::mem::size_of::<{ty}>()")),
            }
        }
        "OffsetOfExpr" => known::offset_of(node, ctx),
        // The parameter of the template, then what stands for it here.
        "SubstNonTypeTemplateParmExpr" => draft_expr(node.inner().last().ok_or("empty SubstNonTypeTemplateParmExpr")?, ctx),
        "UserDefinedLiteral" => {
            let (callee, given) = node.inner().split_first().ok_or("empty UserDefinedLiteral")?;
            let name = draft_callee(callee, ctx)?;
            let args = arguments(callee, given, ctx)?;
            match (name.as_str(), args.as_slice()) {
                ("lit_sv", [text, ..]) => Ok(text.clone()),
                ("lit_s", [text, _]) => Ok(format!("String::from({text})")),
                ("lit_h" | "lit_min" | "lit_s" | "lit_ms" | "lit_us" | "lit_ns", _) => Err(format!("literal of the C++ library: {name}")),
                _ => Ok(format!("{name}({})", args.join(", "))),
            }
        }
        "DefaultArgExpr" | "CXXScalarValueInitExpr" | "ImplicitValueInitExpr" => {
            let ty = types::map_cpp_type(node.plain_type(), ctx);
            Ok(types::default_value_for(&ty))
        }
        other => Err(format!("unsupported C++ expr kind: {other}")),
    }
}

fn draft_callee<'a>(node: N<'a>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    if matches!(node.kind, "ImplicitCastExpr" | "ParenExpr")
        && let Some(inner) = node.inner().first()
    {
        return draft_callee(inner, ctx);
    }
    if node.kind == "DeclRefExpr" {
        if let Some(r) = node.refers() {
            if let Some(tname) = ctx.template_names.get(r.id) {
                return Ok(tname.clone());
            }
            return Ok(known::function_name(r.name()));
        }
    }
    draft_expr(node, ctx)
}
