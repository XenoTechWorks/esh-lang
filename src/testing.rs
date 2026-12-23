//! `test "name" { ... }` blocks, `assert`, and the runner `esh test` builds.
//!
//! In test mode the compiler registers each test block of the project's own
//! modules as a function, does not require `main`, and emits a `main` that
//! runs the tests (see `runtime/testing.c`). A failing `assert`, `panic`, or
//! runtime check inside a test jumps back to the runner, which reports it and
//! moves on. Property tests (`cases N`) run N times with choices from
//! `std.testing`; a failure is shrunk to the smallest failing choices.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::Expr;
use crate::compiler::*;
use crate::error::CResult;
use crate::lexer::Token;

/// A registered test: (name, function, cases; 0 for a plain test).
pub type TestEntry = (String, FRef, i64);

impl Compiler {
    /// Register the test blocks of `module` as functions (test mode only).
    pub fn register_tests(&mut self, module: &ModRef, functions: &mut Vec<FRef>) {
        let own = match &module.path {
            Some(path) => self.test_paths.as_ref().is_some_and(|paths| paths.contains(path)),
            None => self.test_paths.is_some(),
        };
        if !own {
            return;
        }
        for test in &module.tests {
            let qname = qualify(&module.package, &test.func.name.text);
            let info = Rc::new(RefCell::new(FuncInfo::new(qname, test.func.clone(), module.clone(), String::new())));
            functions.push(info.clone());
            self.tests.push((test.name.clone(), info, test.cases));
        }
    }

    /// The runner: give each test a C name and emit `main`.
    pub fn name_tests(&mut self) {
        for (index, (_, info, _)) in self.tests.iter().enumerate() {
            info.borrow_mut().cname = format!("esh_test_{}", index);
        }
    }

    pub fn test_runner(&self) -> String {
        let entries: Vec<String> = self
            .tests
            .iter()
            .map(|(name, info, cases)| format!("    {{ {}, {}, {} }},", c_string(name), info.borrow().cname, cases))
            .collect();
        format!(
            "{}\nint main(int argc, char **argv) {{\n    esh_argc = argc;\n    esh_argv = argv;\n    static const EshTest tests[] = {{\n{}\n    }};\n    return esh_run_tests(tests, {}, argc, argv);\n}}",
            crate::runtime::testing(),
            entries.join("\n"),
            self.tests.len()
        )
    }

    /// `assert condition` (with an optional message). A failed comparison
    /// shows both sides: `assertion failed: total == 10 (left: 9, right: 10)`.
    pub fn assert_stmt(&mut self, token: &Token, condition: &Expr, message: Option<&Expr>, text: &str) -> CResult<String> {
        let mut values: Vec<(String, String)> = Vec::new();
        let test_code = match condition {
            Expr::Binary(op, left, right) if matches!(op.kind.as_str(), "==" | "!=" | "<" | ">" | "<=" | ">=") => {
                // Evaluate each side once into a hidden local, then compare those.
                let (left_typed, right_typed) = self.operands(left, right)?;
                let mut names = Vec::new();
                let mut plain = true;
                for (side, (typ, code)) in [("left", left_typed.clone()), ("right", right_typed.clone())] {
                    if self.is_owned(&typ) || typ == "void" {
                        plain = false;
                        break;
                    }
                    self.counter += 1;
                    let hidden = Token::new("name", &format!("#assert{}", self.counter), op.line, op.column, op.source.clone());
                    let cname = self.bind(&hidden, &typ, false)?;
                    let ctype = self.c_type(&typ);
                    self.prelude.push(format!("{} {} = {};", ctype, cname, code));
                    if let Some(format) = self.format_value(&typ, &cname) {
                        values.push((side.to_string(), format));
                    }
                    names.push(hidden);
                }
                if plain {
                    let compare = Expr::Binary(op.clone(), Box::new(Expr::Name(names[0].clone())), Box::new(Expr::Name(names[1].clone())));
                    self.expect(&compare, "bool")?.1
                } else {
                    values.clear();
                    self.expect(condition, "bool")?.1
                }
            }
            _ => self.expect(condition, "bool")?.1,
        };
        let label = match message {
            Some(message) => {
                let (_, code) = self.expect(message, "str")?;
                Some(code)
            }
            None => None,
        };
        if self.freestanding {
            let what = format!("assertion failed: {}", text);
            return Ok(match label {
                Some(label) => format!("if (!({})) esh_fail_str({});", test_code, label),
                None => format!("if (!({})) esh_fail({});", test_code, c_string(&what)),
            });
        }
        let mut format = String::from("assertion failed: %s");
        let mut arguments = vec![c_string(text)];
        if let Some(label) = &label {
            format.push_str(": %.*s");
            arguments.push(format!("(int)({}).len, (const char *)({}).ptr", label, label));
        }
        if values.len() == 2 {
            format.push_str(" (left: %s, right: %s)");
        }
        let mut lines = vec![format!("if (!({})) {{", test_code), "    char esh_shown[2][256];".to_string()];
        if values.len() == 2 {
            for (index, (_, value)) in values.iter().enumerate() {
                lines.push(format!("    {}", value.replace("@BUF@", &format!("esh_shown[{}]", index))));
            }
            arguments.push("esh_shown[0]".into());
            arguments.push("esh_shown[1]".into());
        }
        lines.push("    char esh_message[1024];".into());
        lines.push(format!("    snprintf(esh_message, sizeof esh_message, {}, {});", c_string(&format), arguments.join(", ")));
        lines.push("    (void)esh_shown;".into());
        lines.push("    esh_fail(esh_message);".into());
        lines.push("}".into());
        let _ = token;
        Ok(lines.join("\n"))
    }

    /// Both operands of a comparison, typed the way `binary` types them.
    fn operands(&mut self, left: &Expr, right: &Expr) -> CResult<(Typed, Typed)> {
        let literal_left = int_literal(left)?.is_some();
        let literal_right = int_literal(right)?.is_some();
        if literal_left && !literal_right {
            let right_typed = self.expression(right)?;
            let left_typed = if is_numeric(&right_typed.0) { self.expect(left, &right_typed.0)? } else { self.expression(left)? };
            return Ok((left_typed, right_typed));
        }
        let left_typed = self.expression(left)?;
        let right_typed = if is_numeric(&left_typed.0) || crate::sums::is_sum(&left_typed.0) {
            self.expect(right, &left_typed.0)?
        } else {
            self.expression(right)?
        };
        Ok((left_typed, right_typed))
    }

    /// C that writes a readable form of `code` into the buffer `@BUF@`.
    fn format_value(&self, typ: &str, code: &str) -> Option<String> {
        let size = "sizeof @BUF@";
        if is_signed(typ) {
            return Some(format!("snprintf(@BUF@, {}, \"%\" PRId64, (int64_t)({}));", size, code));
        }
        if is_int(typ) {
            return Some(format!("snprintf(@BUF@, {}, \"%\" PRIu64, (uint64_t)({}));", size, code));
        }
        match typ {
            "f64" | "f32" => Some(format!("snprintf(@BUF@, {}, \"%.17g\", (double)({}));", size, code)),
            "bool" => Some(format!("snprintf(@BUF@, {}, \"%s\", ({}) ? \"true\" : \"false\");", size, code)),
            "str" => Some(format!(
                "snprintf(@BUF@, {}, \"\\\"%.*s\\\"\", (int)(({c}).len > 200 ? 200 : ({c}).len), (const char *)({c}).ptr);",
                size,
                c = code
            )),
            _ if crate::sums::is_option(typ) => {
                let inner = crate::sums::sum_parts(typ).remove(0);
                let shown = self.format_value(&inner, &format!("({}).value", code))?;
                Some(format!(
                    "if (({c}).some) {{ char esh_inner[200]; {s} snprintf(@BUF@, {z}, \"Some(%s)\", esh_inner); }} else snprintf(@BUF@, {z}, \"None\");",
                    c = code,
                    s = shown.replace("@BUF@", "esh_inner"),
                    z = size
                ))
            }
            _ => None,
        }
    }
}

/// Whether any test-mode module declares tests.
pub fn has_tests(modules: &[ModRef], paths: &std::collections::HashSet<std::path::PathBuf>) -> bool {
    modules.iter().any(|m| !m.tests.is_empty() && m.path.as_ref().is_some_and(|p| paths.contains(p)))
}
