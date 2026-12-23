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

    /// Evaluate `code` once into a temporary (unless it is a plain name) and
    /// return the name to read it through.
    pub fn sum_once(&mut self, typ: &str, code: &str) -> String {
        if code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return code.to_string();
        }
        self.counter += 1;
        let name = format!("esh_t{}", self.counter);
        let ctype = self.c_type(typ);
        self.prelude.push(format!("{} {} = {};", ctype, name, code));
        name
    }

    /// A C function that drops a value of `typ` through a pointer, for use in
    /// expressions. None if the type owns nothing.
    pub fn drop_helper(&mut self, typ: &str) -> Option<String> {
        if !self.is_owned(typ) {
            return None;
        }
        let name = format!("esh_dropv_{}", self.type_suffix(typ));
        if !self.drop_functions.contains(&name) {
            self.drop_functions.insert(name.clone(), None);
            let body = self.drop_code(typ, "(*value)").unwrap_or_default();
            let signature = format!("static void {}({} *value)", name, self.c_type(typ));
            self.drop_functions.insert(name.clone(), Some((format!("{};", signature), format!("{} {{ {} }}", signature, body))));
        }
        Some(name)
    }

    /// `value ?? default` and `value.unwrap_or(default)`: the payload, or the
    /// default, which is only evaluated when needed. A discarded Err is freed.
    pub fn sum_or(&mut self, token: &Token, receiver: &Expr, typ: &str, code: &str, default: &Expr) -> CResult<Typed> {
        let option = is_option(typ);
        let parts = sum_parts(typ);
        let part = parts[0].clone();
        if self.is_owned(&part) && matches!(default, Expr::Move(..) | Expr::Name(..)) {
            return fail(default.token(), "a default that is a variable would be lost when the value is present; use match or if let");
        }
        self.consume_sum(receiver, token, typ)?;
        let value = self.sum_once(typ, code);
        let saved = std::mem::take(&mut self.prelude);
        self.lazy_depth += 1;
        let default_result = self.expect(default, &part);
        self.lazy_depth -= 1;
        let (_, default_code) = default_result?;
        let default_steps = std::mem::replace(&mut self.prelude, saved);
        let error_drop = if option {
            String::new()
        } else {
            self.drop_helper(&parts[1]).map(|f| format!("{}(&{}.error);\n", f, value)).unwrap_or_default()
        };
        self.counter += 1;
        let result = format!("esh_t{}", self.counter);
        let flag = if option { "some" } else { "ok" };
        let ctype = self.c_type(&part);
        self.prelude.push(format!(
            "{ct} {r};\nif ({v}.{f}) {{\n{r} = {v}.value;\n}} else {{\n{d}{steps}\n{r} = {dc};\n}}",
            ct = ctype,
            r = result,
            v = value,
            f = flag,
            d = error_drop,
            steps = default_steps.join("\n"),
            dc = default_code
        ));
        Ok((part, result))
    }

    /// A small helper function registered once per type, emitted after the types.
    fn sum_helper(&mut self, name: &str, signature: impl FnOnce(&mut Self) -> (String, String)) -> String {
        if !self.drop_functions.contains(name) {
            self.drop_functions.insert(name.to_string(), None);
            let (signature, body) = signature(self);
            self.drop_functions.insert(name.to_string(), Some((format!("{};", signature), format!("{} {{\n{}\n}}", signature, body))));
        }
        name.to_string()
    }

    /// `==` on Options and Results whose parts can be compared.
    pub fn sum_eq(&mut self, token: &Token, typ: &str, left: &str, right: &str) -> CResult<String> {
        let name = format!("esh_eq_{}", self.type_suffix(typ));
        let parts = sum_parts(typ);
        let mut tests = Vec::new();
        for (part, field) in parts.iter().zip(["value", "error"]) {
            match self.eq_code(token, part, &format!("a.{}", field), &format!("b.{}", field))? {
                Some(test) => tests.push(test),
                None => return fail(token, format!("type {} cannot be compared: {} has no ==", typ, part)),
            }
        }
        let ctype = self.c_type(typ);
        let body = if is_option(typ) {
            format!("return a.some == b.some && (!a.some || {});", tests[0])
        } else {
            format!("return a.ok == b.ok && (a.ok ? {} : {});", tests[0], tests[1])
        };
        let helper = self.sum_helper(&name, |_| (format!("static bool {}({ct} a, {ct} b)", name, ct = ctype), body));
        Ok(format!("{}({}, {})", helper, left, right))
    }

    /// C code comparing two values of `typ`, if they can be compared.
    pub fn eq_code(&mut self, token: &Token, typ: &str, a: &str, b: &str) -> CResult<Option<String>> {
        if typ == "str" {
            return Ok(Some(format!("esh_str_eq({}, {})", a, b)));
        }
        if is_sum(typ) {
            return self.sum_eq(token, typ, a, b).map(Some);
        }
        if is_numeric(typ) || typ == "bool" || self.is_enum(typ) || is_ptr(typ) {
            return Ok(Some(format!("({} == {})", a, b)));
        }
        Ok(None)
    }

    pub fn sum_method(
        &mut self,
        token: &Token,
        receiver: &Expr,
        typ: &str,
        code: &str,
        arguments: &[Expr],
        in_place: bool,
    ) -> CResult<Typed> {
        let name = token.text.as_str();
        let option = is_option(typ);
        let parts = sum_parts(typ);
        let flag = if option { "some" } else { "ok" };
        let count = match name {
            "is_some" | "is_none" | "take" if option => 0,
            "replace" | "ok_or" if option => 1,
            "is_ok" | "is_err" | "unwrap_err" | "ok" | "err" if !option => 0,
            "unwrap" => 0,
            "expect" | "unwrap_or" => 1,
            _ => return fail(token, format!("type {} has no method {}", typ, repr(name))),
        };
        if arguments.len() != count {
            let plural = if count == 1 { "" } else { "s" };
            return fail(token, format!("{} expects {} argument{}, found {}", name, count, plural, arguments.len()));
        }
        let temporary = !matches!(receiver, Expr::Name(_) | Expr::Field(..) | Expr::Index(..));
        if temporary && self.is_owned(typ) && matches!(name, "is_some" | "is_none" | "is_ok" | "is_err") {
            // Only the flag is needed: free the owned temporary right away.
            let value = self.sum_once(typ, code);
            self.counter += 1;
            let result = format!("esh_t{}", self.counter);
            let not = if matches!(name, "is_none" | "is_err") { "!" } else { "" };
            self.prelude.push(format!("bool {} = {}{}.{};", result, not, value, flag));
            if let Some(drop) = self.sum_drop(typ, &value) {
                self.prelude.push(drop);
            }
            return Ok(("bool".into(), result));
        }
        let ctype = self.c_type(typ);
        match name {
            "is_some" | "is_ok" => return Ok(("bool".into(), format!("({}.{})", code, flag))),
            "is_none" | "is_err" => return Ok(("bool".into(), format!("(!{}.{})", code, flag))),
            "unwrap_or" => return self.sum_or(token, receiver, typ, code, &arguments[0]),
            "take" | "replace" => {
                // Take the value out of a variable or field, leaving None (or
                // the new value) behind.
                if !in_place {
                    return fail(token, format!("{} needs a mutable variable or field (let mut)", name));
                }
                let stored: &[Expr] = if name == "replace" { arguments } else { &[] };
                let helper = format!("esh_{}_{}", name, self.type_suffix(typ));
                let new_value = if name == "replace" {
                    let (_, value) = self.expect(&arguments[0], &parts[0])?;
                    format!(", {}", value)
                } else {
                    String::new()
                };
                let payload = self.c_type(&parts[0]);
                let helper = self.sum_helper(&helper, |_| {
                    if name == "take" {
                        (
                            format!("static {ct} {}({ct} *slot)", helper, ct = ctype),
                            format!("{} old = *slot;\nslot->some = false;\nreturn old;", ctype),
                        )
                    } else {
                        (
                            format!("static {ct} {}({ct} *slot, {} value)", helper, payload, ct = ctype),
                            format!("{ct} old = *slot;\n*slot = ({ct}){{ .some = true, .value = value }};\nreturn old;", ct = ctype),
                        )
                    }
                });
                self.note_change(receiver, stored, token);
                return Ok((typ.to_string(), format!("{}(&({}){})", helper, code, new_value)));
            }
            _ => {}
        }
        self.consume_sum(receiver, token, typ)?;
        let value = self.sum_once(typ, code);
        match name {
            "ok" | "err" => {
                let (keep, keep_type, lose_type) =
                    if name == "ok" { ("value", &parts[0], &parts[1]) } else { ("error", &parts[1], &parts[0]) };
                let result = format!("Option<{}>", keep_type);
                self.check_type(token, &result, false)?;
                let rc = self.c_type(&result);
                let lose = if name == "ok" { "error" } else { "value" };
                let drop = self.drop_helper(lose_type).map(|f| format!("{}(&{}.{}), ", f, value, lose)).unwrap_or_default();
                let has = if name == "ok" { format!("{}.ok", value) } else { format!("!{}.ok", value) };
                return Ok((
                    result,
                    format!("({} ? ({rc}){{ .some = true, .value = {v}.{k} }} : ({}({rc}){{ .some = false }}))", has, drop, rc = rc, v = value, k = keep),
                ));
            }
            "ok_or" => {
                let (error_type, error_code) = self.expression(&arguments[0])?;
                if error_type == "void" || error_type.starts_with('&') {
                    return fail(arguments[0].token(), format!("a Result cannot hold {}", error_type));
                }
                let result = format!("Result<{},{}>", parts[0], error_type);
                self.check_type(token, &result, false)?;
                let rc = self.c_type(&result);
                return Ok((
                    result,
                    format!(
                        "({v}.some ? ({rc}){{ .ok = true, .value = {v}.value }} : ({rc}){{ .ok = false, .error = {e} }})",
                        v = value,
                        rc = rc,
                        e = error_code
                    ),
                ));
            }
            _ => {}
        }
        let empty = if option { "None" } else { "an Err value" };
        let (wanted, field, part, message) = match name {
            "unwrap_err" => (false, "error", parts[1].clone(), "called unwrap_err on an Ok value".to_string()),
            _ => (true, "value", parts[0].clone(), format!("called {} on {}", name, empty)),
        };
        let test = if wanted { format!("{}.{}", value, flag) } else { format!("!{}.{}", value, flag) };
        let failure = match name {
            "expect" => format!("esh_fail_str({})", self.expect(&arguments[0], "str")?.1),
            _ => format!("esh_fail({})", c_string(&message)),
        };
        Ok((part, format!("({} ? {c}.{f} : ({}, {c}.{f}))", test, failure, c = value, f = field)))
    }

    /// `match` on an Option or Result.
    pub fn sum_match(&mut self, token: &Token, value: &Expr, typ: &str, code: &str, arms: &[MatchArm], result: &str) -> CResult<(String, bool)> {
        let option = is_option(typ);
        let parts = sum_parts(typ);
        let (first, second) = if option { ("Some", "None") } else { ("Ok", "Err") };
        if self.is_owned(typ) {
            if matches!(value, Expr::Field(..) | Expr::Index(..)) {
                return fail(token, "match on an owned Option or Result moves it out of the field; match on field.take() instead");
            }
            self.consume_sum(value, token, typ)?;
        }
        let once = self.sum_once(typ, code);
        let code = once.as_str();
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
            format!("(({}){{ .ok = false, .error = \u{0}.error }})", self.c_type(&result))
        };
        self.consume_sum(inner, token, &typ)?;
        self.note_return(inner);
        let flag = if is_option(&typ) { "some" } else { "ok" };
        let code = self.sum_once(&typ, &code);
        let early = early.replace("\u{0}", &code);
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
