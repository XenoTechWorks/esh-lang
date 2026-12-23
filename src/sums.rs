//! `Option<T>` and `Result<T, E>`: values that may be absent or failed, with
//! no null pointers and no sentinel values.
//!
//! - Construct with `Some(x)`, `None`, `Ok(v)`, `Err(e)`. `Some(x)` infers its
//!   type; the others take it from context (an annotation, a parameter, the
//!   function's return type).
//! - Inspect with `is_some()`/`is_none()`, `is_ok()`/`is_err()`; extract with
//!   `unwrap()`, `expect(msg)`, `unwrap_or(default)`, `unwrap_err()`.
//! - Branch with `match`: `Some(x) => { ... }`, `None => { ... }`,
//!   `Ok(v) => { ... }`, `Err(e) => { ... }` (both cases are required).
//! - `value?` returns early: `None` from a function returning an Option, or
//!   the `Err` from a function returning a Result with the same error type.
//!
//! In C each one is a small struct: `{ bool some; T value; }` and
//! `{ bool ok; T value; E error; }`. With an owned payload the whole value is
//! owned: it is freed (only the live part) when dropped, and `unwrap`,
//! `expect`, `match`, and `?` move it.

use crate::ast::{Expr, MatchArm};
use crate::compiler::*;
use crate::error::{fail, CResult};
use crate::lexer::Token;

pub fn is_option(t: &str) -> bool {
    t.starts_with("Option<") && t.ends_with('>')
}

pub fn is_result(t: &str) -> bool {
    t.starts_with("Result<") && t.ends_with('>')
}

pub fn is_sum(t: &str) -> bool {
    is_option(t) || is_result(t)
}

/// `[T]` for `Option<T>`, `[T, E]` for `Result<T,E>`.
pub fn sum_parts(t: &str) -> Vec<String> {
    split_generic(t).map(|(_, args)| args.into_iter().map(|a| a.trim().to_string()).collect()).unwrap_or_default()
}

impl Compiler {
    /// Compile a constructor (`Some(x)`, `None`, `Ok(v)`, `Err(e)`), using
    /// `expected` for the parts it cannot infer. `None` if `node` is not one.
    pub fn sum_value(&mut self, node: &Expr, expected: Option<&str>) -> CResult<Option<Typed>> {
        let expected = expected.filter(|e| is_sum(e));
        match node {
            Expr::Name(token) if token.text == "None" && self.lookup_local("None").is_none() => {
                let Some(typ) = expected.filter(|e| is_option(e)) else {
                    return fail(token, "cannot infer the type of None; give it a type, like let x: Option<i64> = None");
                };
                let ctype = self.c_type(typ);
                Ok(Some((typ.to_string(), format!("(({}){{ .some = false }})", ctype))))
            }
            Expr::Call { token, args, type_args } if matches!(token.text.as_str(), "Some" | "Ok" | "Err") => {
                if type_args.is_some() {
                    return fail(token, format!("{} takes no type arguments; the type comes from context", token.text));
                }
                if args.len() != 1 {
                    return fail(token, format!("{} expects 1 argument, found {}", token.text, args.len()));
                }
                let argument = &args[0];
                if token.text == "Some" {
                    let (typ, code) = match expected.filter(|e| is_option(e)) {
                        Some(typ) => {
                            let inner = sum_parts(typ).remove(0);
                            (typ.to_string(), self.expect(argument, &inner)?.1)
                        }
                        None => {
                            let (inner, code) = self.expression(argument)?;
                            if inner == "void" || inner.starts_with('&') {
                                return fail(argument.token(), format!("an Option cannot hold {}", inner));
                            }
                            let typ = format!("Option<{}>", inner);
                            self.check_type(token, &typ, false)?;
                            (typ, code)
                        }
                    };
                    let ctype = self.c_type(&typ);
                    return Ok(Some((typ, format!("(({}){{ .some = true, .value = {} }})", ctype, code))));
                }
                let Some(typ) = expected.filter(|e| is_result(e)) else {
                    return fail(
                        token,
                        format!(
                            "cannot infer the full Result type of {}(...); give it a type, like let r: Result<i64, str> = {}(...)",
                            token.text, token.text
                        ),
                    );
                };
                let parts = sum_parts(typ);
                let (field, part, ok) = if token.text == "Ok" { ("value", &parts[0], true) } else { ("error", &parts[1], false) };
                let (_, code) = self.expect(argument, part)?;
                let ctype = self.c_type(typ);
                Ok(Some((typ.to_string(), format!("(({}){{ .ok = {}, .{} = {} }})", ctype, ok, field, code))))
            }
            _ => Ok(None),
        }
    }

    /// A consuming use of an owned Option/Result: the receiver is moved.
    fn consume_sum(&mut self, receiver: &Expr, token: &Token, typ: &str) -> CResult<()> {
        if !self.is_owned(typ) {
            return Ok(());
        }
        match receiver {
            Expr::Name(name) if self.lookup_local(&name.text).is_some() => {
                let (_, _, cname) = self.variable(name)?;
                if cname == "(*esh_self)" {
                    return fail(token, "methods borrow self and cannot move it");
                }
                self.note_move(&cname, token);
                self.record_move(&cname, token);
                Ok(())
            }
            Expr::Field(..) | Expr::Index(..) => fail(
                token,
                format!("{} moves the value out, which cannot be done to a field; match on a local variable instead", token.text),
            ),
            _ => Ok(()), // a temporary: consumed here
        }
    }

    pub fn sum_method(&mut self, token: &Token, receiver: &Expr, typ: &str, code: &str, arguments: &[Expr]) -> CResult<Typed> {
        let name = token.text.as_str();
        let option = is_option(typ);
        let parts = sum_parts(typ);
        let flag = if option { "some" } else { "ok" };
        let count = match name {
            "is_some" | "is_none" if option => 0,
            "is_ok" | "is_err" if !option => 0,
            "unwrap" => 0,
            "unwrap_err" if !option => 0,
            "expect" | "unwrap_or" => 1,
            _ => return fail(token, format!("type {} has no method {}", typ, repr(name))),
        };
        if arguments.len() != count {
            let plural = if count == 1 { "" } else { "s" };
            return fail(token, format!("{} expects {} argument{}, found {}", name, count, plural, arguments.len()));
        }
        match name {
            "is_some" | "is_ok" => return Ok(("bool".into(), format!("({}.{})", code, flag))),
            "is_none" | "is_err" => return Ok(("bool".into(), format!("(!{}.{})", code, flag))),
            _ => {}
        }
        if name == "unwrap_or" && self.is_owned(typ) {
            return fail(token, "unwrap_or needs a copyable payload (the default would be lost); use match instead");
        }
        let empty = if option { "None" } else { "an Err value" };
        let (wanted, field, part, message) = match name {
            "unwrap_err" => (false, "error", parts[1].clone(), "called unwrap_err on an Ok value".to_string()),
            _ => (true, "value", parts[0].clone(), format!("called {} on {}", name, empty)),
        };
        let test = if wanted { format!("{}.{}", code, flag) } else { format!("!{}.{}", code, flag) };
        let failure = match name {
            "expect" => format!("esh_fail_str({})", self.expect(&arguments[0], "str")?.1),
            "unwrap_or" => {
                let (_, default) = self.expect(&arguments[0], &part)?;
                self.consume_sum(receiver, token, typ)?;
                return Ok((part, format!("({} ? {}.{} : {})", test, code, field, default)));
            }
            _ => format!("esh_fail({})", c_string(&message)),
        };
        self.consume_sum(receiver, token, typ)?;
        Ok((part, format!("({} ? {c}.{f} : ({}, {c}.{f}))", test, failure, c = code, f = field)))
    }

    /// `match` on an Option or Result.
    pub fn sum_match(&mut self, token: &Token, value: &Expr, typ: &str, code: &str, arms: &[MatchArm], result: &str) -> CResult<(String, bool)> {
        let option = is_option(typ);
        let parts = sum_parts(typ);
        let (first, second) = if option { ("Some", "None") } else { ("Ok", "Err") };
        if self.is_owned(typ) {
            if matches!(value, Expr::Field(..) | Expr::Index(..)) {
                return fail(token, "match on an owned Option or Result moves it; match on a local variable or a call result");
            }
            self.consume_sum(value, token, typ)?;
        }
        let origins = self.origin_of(value);
        let condition_steps = std::mem::take(&mut self.prelude);
        let before = self.move_state();
        let mut rejoin = Vec::new();
        let mut compiled: Vec<(String, String, bool)> = Vec::new();
        for arm in arms {
            let pattern = &arm.variant;
            if arm.enum_name.is_some() || (pattern.text != first && pattern.text != second) {
                return fail(pattern, format!("expected a {} or {} pattern for {}", first, second, typ));
            }
            if compiled.iter().any(|(name, _, _)| *name == pattern.text) {
                return fail(pattern, format!("duplicate match arm {}", pattern.text));
            }
            let payload = match pattern.text.as_str() {
                "Some" | "Ok" => Some((parts[0].clone(), "value")),
                "Err" => Some((parts[1].clone(), "error")),
                _ => None,
            };
            match (&payload, &arm.binding) {
                (Some(_), None) => return fail(pattern, format!("{} needs a name for its value, like {}(value)", pattern.text, pattern.text)),
                (None, Some(binding)) => return fail(binding, "None has no value to bind"),
                _ => {}
            }
            self.set_move_state(before.clone());
            self.prelude = condition_steps.clone();
            let arm_code = match (payload, &arm.binding) {
                (Some((payload_type, field)), Some(binding)) => {
                    let cname = format!("esh_v{}", self.counter + 1);
                    let params = vec![(binding.clone(), payload_type.clone())];
                    let (body, returns) = self.block(&arm.body, result, Some(&params), None)?;
                    self.note_flow(&cname, origins.clone());
                    let ctype = self.c_type(&payload_type);
                    (format!("{} {} = {}.{};\n{}", ctype, cname, code, field, body), returns)
                }
                _ => self.block(&arm.body, result, None, None)?,
            };
            if !self.moves.diverged {
                rejoin.push(self.move_state());
            }
            compiled.push((pattern.text.clone(), arm_code.0, arm_code.1));
        }
        for wanted in [first, second] {
            if !compiled.iter().any(|(name, _, _)| name == wanted) {
                return fail(token, format!("non-exhaustive match; missing {}", wanted));
            }
        }
        self.prelude = condition_steps;
        self.moves.diverged = rejoin.is_empty();
        self.set_move_state(if rejoin.is_empty() { before } else { crate::moves::merge(&rejoin) });
        let arm_for = |name: &str| compiled.iter().find(|(n, _, _)| n == name).unwrap();
        let (yes, no) = (arm_for(first), arm_for(second));
        let flag = if option { "some" } else { "ok" };
        Ok((format!("if ({}.{}) {{\n{}\n}} else {{\n{}\n}}", code, flag, yes.1, no.1), yes.2 && no.2))
    }

    /// `value?`: unwrap, or return the None / Err from the current function.
    pub fn try_expr(&mut self, token: &Token, inner: &Expr) -> CResult<Typed> {
        let (typ, code) = match inner {
            Expr::Name(name) if self.lookup_local(&name.text).is_some() => {
                let place = self.try_place(inner)?.expect("local");
                (place.typ, place.code)
            }
            _ => self.expression(inner)?,
        };
        if !is_sum(&typ) {
            return fail(token, format!("? needs an Option or Result value, found {}", typ));
        }
        let result = self.current_result.clone();
        let parts = sum_parts(&typ);
        let early = if is_option(&typ) {
            if !is_option(&result) {
                return fail(token, format!("? on an Option needs the function to return an Option, but it returns {}", result));
            }
            format!("(({}){{ .some = false }})", self.c_type(&result))
        } else {
            if !is_result(&result) || sum_parts(&result)[1] != parts[1] {
                return fail(
                    token,
                    format!("? on {} needs the function to return a Result with error type {}, but it returns {}", typ, parts[1], result),
                );
            }
            format!("(({}){{ .ok = false, .error = {}.error }})", self.c_type(&result), code)
        };
        self.consume_sum(inner, token, &typ)?;
        self.note_return(inner);
        let flag = if is_option(&typ) { "some" } else { "ok" };
        let drops = self.drop_scopes(0);
        self.prelude.push(format!("if (!{}.{}) {{\n{}\nreturn {};\n}}", code, flag, drops.join("\n"), early));
        Ok((parts[0].clone(), format!("{}.value", code)))
    }

    /// The C struct for an Option or Result.
    pub fn sum_definition(&mut self, typ: &str) -> String {
        let ctype = self.c_type(typ);
        let parts = sum_parts(typ);
        let value = self.c_type(&parts[0]);
        if is_option(typ) {
            return format!("struct {} {{ bool some; {} value; }};", ctype, value);
        }
        let error = self.c_type(&parts[1]);
        format!("struct {} {{ bool ok; {} value; {} error; }};", ctype, value, error)
    }

    /// Drop code for an owned Option or Result: only the live part.
    pub fn sum_drop(&mut self, typ: &str, cname: &str) -> Option<String> {
        let parts = sum_parts(typ);
        let value = self.drop_code(&parts[0], &format!("{}.value", cname));
        if is_option(typ) {
            return value.map(|code| format!("if ({}.some) {{ {} }}", cname, code));
        }
        let error = self.drop_code(&parts[1], &format!("{}.error", cname));
        match (value, error) {
            (None, None) => None,
            (value, error) => Some(format!(
                "if ({}.ok) {{ {} }} else {{ {} }}",
                cname,
                value.unwrap_or_default(),
                error.unwrap_or_default()
            )),
        }
    }
}
