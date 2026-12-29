//! C++ expression lowering for `draft_cpp`.
use super::{Ctx, templates, types};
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
            if node.kind == "ImplicitCastExpr" && node.cast == "IntegralCast" {
                let target = types::map_cpp_type(node.plain_type(), ctx);
                if matches!(target.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "usize" | "isize") {
                    return Ok(format!("({expr} as {target})"));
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
            Ok(format!("({expr} as {target})"))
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
            let field = node.name();
            if field.is_empty() {
                return Err("unnamed MemberExpr".into());
            }
            let fid = ident(field);
            if node.arrow && b != "self" {
                Ok(format!("(*{b}).{fid}"))
            } else {
                Ok(format!("{b}.{fid}"))
            }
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
            if op == "," {
                Ok(format!("{{ {lhs}; {rhs} }}"))
            } else {
                Ok(format!("{lhs} {op} {rhs}"))
            }
        }
        "UnaryOperator" => {
            let inner = node.inner().first().ok_or("empty UnaryOperator")?;
            let x = draft_expr(inner, ctx)?;
            match node.opcode {
                "++" => Ok(format!("{{ {x} += 1; {x} }}")),
                "--" => Ok(format!("{{ {x} -= 1; {x} }}")),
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
            let mut args = Vec::new();
            for a in &kids[1..] {
                args.push(draft_expr(a, ctx)?);
            }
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
                && field.kind == "InitListExpr" && field.plain_type().ends_with(']')
            {
                return draft_expr(field, ctx);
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
        "DefaultArgExpr" | "CXXScalarValueInitExpr" => {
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
            return Ok(ident(r.name()));
        }
    }
    draft_expr(node, ctx)
}
