//! Semantic checks and C emission, part 2: statements, declarations, and
//! assembling the final C program.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::compiler::*;
use crate::error::{fail, CResult, CompileError};
use crate::lexer::Token;
use crate::runtime;

impl Compiler {
    // ----- statements ------------------------------------------------------

    /// Drop code for the given scope range, innermost first.
    pub fn drop_scopes(&mut self, from: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let scopes: Vec<Vec<Binding>> =
            self.scopes[from..].iter().map(|scope| scope.values().cloned().collect()).collect();
        for scope in scopes.iter().rev() {
            for (typ, _, cname) in scope.iter().rev() {
                if cname == "(*esh_self)" {
                    continue; // methods borrow self; the owner drops it
                }
                if let Some(code) = self.guarded_drop(typ, cname) {
                    lines.push(code);
                }
            }
        }
        lines
    }

    pub fn nested(&mut self, nodes: &[Stmt], result: &str, is_loop: bool) -> CResult<(String, bool)> {
        if is_loop {
            self.loops.push(self.scopes.len());
        }
        let outcome = self.block(nodes, result, None, None);
        if is_loop {
            self.loops.pop();
        }
        outcome
    }

    fn immutable_message(root: Option<&Token>) -> String {
        if let Some(root) = root {
            if root.text == "self" {
                return "self is read-only here; declare the method with mut func".into();
            }
        }
        match root {
            Some(root) => format!("{} is immutable; declare it with let mut", repr(&root.text)),
            None => "this value cannot be changed (a constant or a temporary); copy it into a let mut variable first".into(),
        }
    }

    pub fn block(
        &mut self,
        nodes: &[Stmt],
        result: &str,
        parameters: Option<&Params>,
        self_binding: Option<(String, bool)>,
    ) -> CResult<(String, bool)> {
        self.scopes.push(OrderedMap::default());
        let outcome = self.block_body(nodes, result, parameters, self_binding);
        if outcome.is_ok() {
            let scope = self.scopes.last().cloned().unwrap_or_default();
            self.note_scope_end(&scope);
        }
        self.scopes.pop();
        outcome
    }

    fn block_body(
        &mut self,
        nodes: &[Stmt],
        result: &str,
        parameters: Option<&Params>,
        self_binding: Option<(String, bool)>,
    ) -> CResult<(String, bool)> {
        for (name, binding) in std::mem::take(&mut self.scope_extras) {
            self.scopes.last_mut().unwrap().insert(name, binding);
        }
        if let Some((owner, mutable)) = self_binding {
            self.scopes.last_mut().unwrap().insert("self".into(), (owner, mutable, "(*esh_self)".into()));
        }
        let mut lines: Vec<String> = Vec::new();
        if let Some(parameters) = parameters {
            for (token, typ) in parameters {
                let cname = self.bind(token, typ, false)?;
                if self.is_owned(typ) {
                    lines.push(format!("bool {} = true;", crate::moves::flag_name(&cname)));
                }
            }
        }
        let mut returns = false;
        // The block cannot fall through (return, break, or continue on every path).
        let mut diverges = false;
        for node in nodes {
            if returns {
                return fail(node.token(), "unreachable statement after return");
            }
            if diverges {
                return fail(node.token(), "unreachable statement after break or continue");
            }
            self.prelude = Vec::new();
            let start = lines.len();
            self.node_types.clear();
            self.receiver_types.clear();
            match node {
                Stmt::Let { name, mutable, annotation, value, .. } => {
                    let (typ, code) = match annotation {
                        Some(annotation) => {
                            let annotated = self.resolve_type(name, annotation)?;
                            self.check_type(name, &annotated, false)?;
                            self.expect(value, &annotated)?
                        }
                        None => self.expression(value)?,
                    };
                    if typ.starts_with('&') {
                        let what = if is_borrowed_list(&typ) { "lists" } else { "values" };
                        return fail(name, format!("borrowed {} cannot be stored yet", what));
                    }
                    self.check_type(name, &typ, false)?;
                    let origins = self.origin_of(value);
                    let cname = self.bind(name, &typ, *mutable)?;
                    self.note_flow(&cname, origins);
                    let ctype = self.c_type(&typ);
                    lines.push(format!("{} {} = {};", ctype, cname, code));
                    if self.is_owned(&typ) {
                        lines.push(format!("bool {} = true;", crate::moves::flag_name(&cname)));
                    }
                }
                Stmt::Assign { .. } => {
                    let line = self.assignment(node)?;
                    lines.push(line);
                }
                Stmt::Return { token, value } => {
                    let mut returned: Option<Typed> = None;
                    let (actual, code) = match value {
                        None => ("void".to_string(), String::new()),
                        Some(value) if result == "void" => {
                            let (actual, code) = self.expression(value)?;
                            if actual == "void" {
                                return fail(token, "void return must not have a value");
                            }
                            (actual, code)
                        }
                        Some(value) => {
                            returned = self.returned_local(value)?;
                            match &returned {
                                // `return name` moves an owned local out: the function
                                // ends here, so this is safe even inside control flow.
                                Some((typ, cname)) => {
                                    let code = self.coerce(value.token(), typ, cname, result)?;
                                    (typ.clone(), code)
                                }
                                None => self.expect(value, result)?,
                            }
                        }
                    };
                    self.require(token, &actual, result)?;
                    if let Some(value) = value {
                        self.note_return(value);
                    }
                    match &returned {
                        Some((_, cname)) if !self.moved.contains(cname) => {
                            self.moved.insert(cname.clone());
                            let drops = self.drop_scopes(0);
                            lines.extend(drops);
                            self.moved.remove(cname);
                        }
                        _ => {
                            let drops = self.drop_scopes(0);
                            lines.extend(drops);
                        }
                    }
                    lines.push(format!("return {};", code));
                    returns = true;
                    diverges = true;
                }
                Stmt::Break(token) | Stmt::Continue(token) => {
                    let keyword = if matches!(node, Stmt::Break(_)) { "break" } else { "continue" };
                    let loop_start = match self.loops.last() {
                        Some(&start) => start,
                        None => return fail(token, format!("{} outside of a loop", keyword)),
                    };
                    if keyword == "break" {
                        self.note_break();
                    } else {
                        self.check_back_edge()?;
                    }
                    diverges = true;
                    let drops = self.drop_scopes(loop_start);
                    lines.extend(drops);
                    lines.push(format!("{};", keyword));
                }
                Stmt::With { .. } => {
                    let (code, body_returns) = self.with_stmt(node, result)?;
                    returns = body_returns;
                    diverges = self.moves.diverged;
                    lines.push(code);
                }
                Stmt::Unsafe { body, .. } => {
                    self.unsafe_depth += 1;
                    let outcome = self.block(body, result, None, None);
                    self.unsafe_depth -= 1;
                    let (body, body_returns) = outcome?;
                    returns = body_returns;
                    diverges = self.moves.diverged;
                    self.prelude = Vec::new();
                    lines.push(format!("{{\n{}\n}}", body));
                }
                Stmt::If { token, condition, yes, no } => {
                    let (typ, condition) = self.expression(condition)?;
                    self.require(token, &typ, "bool")?;
                    let condition_steps = std::mem::take(&mut self.prelude);
                    let before = self.move_state();
                    let (yes_code, yes_returns) = self.nested(yes, result, false)?;
                    let mut rejoin = Vec::new();
                    if !self.moves.diverged {
                        rejoin.push(self.move_state());
                    }
                    self.set_move_state(before.clone());
                    self.prelude = condition_steps;
                    lines.push(format!("if ({}) {{\n{}\n}}", condition, yes_code));
                    if !no.is_empty() {
                        let saved = std::mem::take(&mut self.prelude);
                        let (no_code, no_returns) = self.nested(no, result, false)?;
                        if !self.moves.diverged {
                            rejoin.push(self.move_state());
                        }
                        self.prelude = saved;
                        lines.push(format!("else {{\n{}\n}}", no_code));
                        returns = yes_returns && no_returns;
                    } else {
                        rejoin.push(before);
                    }
                    if rejoin.is_empty() {
                        diverges = true;
                    } else {
                        self.set_move_state(crate::moves::merge(&rejoin));
                    }
                }
                Stmt::While { token, condition, body } => {
                    let loop_start = self.bc.as_mut().map(|bc| bc.begin_loop());
                    self.lazy_depth += 1;
                    let condition_result = self.expression(condition);
                    self.lazy_depth -= 1;
                    let (typ, condition) = condition_result?;
                    self.require(token, &typ, "bool")?;
                    let condition_steps = std::mem::take(&mut self.prelude);
                    let after_condition = self.move_state();
                    self.enter_loop();
                    let body = self.nested(body, result, true);
                    let body = body.and_then(|outcome| {
                        if !self.moves.diverged {
                            self.check_back_edge()?;
                        }
                        Ok(outcome)
                    });
                    self.exit_loop(after_condition);
                    let (body_code, _) = body?;
                    if let (Some(bc), Some(start)) = (self.bc.as_mut(), loop_start) {
                        bc.end_loop(start);
                    }
                    lines.push(format!(
                        "while (true) {{\n{}\nif (!{}) break;\n{}\n}}",
                        condition_steps.join("\n"),
                        condition,
                        body_code
                    ));
                    self.prelude = Vec::new();
                }
                Stmt::For { .. } => {
                    let line = self.for_loop(node, result)?;
                    lines.push(line);
                }
                Stmt::Match { .. } => {
                    let (line, match_returns) = self.match_stmt(node, result)?;
                    lines.push(line);
                    returns = match_returns;
                    diverges = self.moves.diverged;
                }
                Stmt::Assert { token, condition, message, text } => {
                    let line = self.assert_stmt(token, condition, message.as_ref(), text)?;
                    lines.push(line);
                }
                Stmt::Expr { token, value: expr } => {
                    if let Expr::Call { token: call_token, args, .. } = expr {
                        if call_token.text == "print" {
                            if self.freestanding {
                                return fail(token, "print requires a hosted build (not --freestanding)");
                            }
                            if args.len() != 1 {
                                return fail(token, "print expects exactly one argument");
                            }
                            if let Expr::FStr(fstring) = &args[0] {
                                let parts = self.interpolated_print(fstring)?;
                                lines.extend(parts);
                                let prelude = std::mem::take(&mut self.prelude);
                                lines.splice(start..start, prelude);
                                continue;
                            }
                            let (typ, code) = self.expression(&args[0])?;
                            match self.print_code(&typ, &code, true) {
                                Some(line) => lines.push(line),
                                None => {
                                    let message = if typ == "void" {
                                        "cannot print void".to_string()
                                    } else {
                                        format!("cannot print values of type {}", typ)
                                    };
                                    return fail(token, message);
                                }
                            }
                            let prelude = std::mem::take(&mut self.prelude);
                            lines.splice(start..start, prelude);
                            continue;
                        }
                    }
                    if matches!(expr, Expr::ListNew(..)) {
                        return fail(token, "a new list must be stored in a variable");
                    }
                    let (expr_type, code) = self.expression(expr)?;
                    if expr_type.starts_with('&') {
                        return fail(token, "a borrow must be passed directly to a function");
                    }
                    if self.is_owned(&expr_type) {
                        // list.pop() and list.remove(i) on their own drop the element.
                        let removed = matches!(expr, Expr::Method(member, _, _) if matches!(member.text.as_str(), "pop" | "remove"));
                        if !removed {
                            return fail(token, "an owned result must be stored, returned, or moved");
                        }
                        self.counter += 1;
                        let temp = format!("esh_t{}", self.counter);
                        let drop = self.drop_code(&expr_type, &temp).unwrap_or_default();
                        lines.push(format!("{{ {} {} = {}; {} }}", self.c_type(&expr_type), temp, code, drop));
                    } else {
                        lines.push(format!("{};", code));
                    }
                }
            }
            let prelude = std::mem::take(&mut self.prelude);
            lines.splice(start..start, prelude);
        }
        if !returns && !diverges {
            let from = self.scopes.len() - 1;
            let drops = self.drop_scopes(from);
            lines.extend(drops);
        }
        self.moves.diverged = returns || diverges;
        Ok((lines.join("\n"), returns))
    }

    fn assignment(&mut self, node: &Stmt) -> CResult<String> {
        let (target, value) = match node {
            Stmt::Assign { target, value, .. } => (target, value),
            _ => unreachable!(),
        };
        if let Expr::Name(token) = target {
            if token.text == "self" {
                return fail(token, "self cannot be replaced; assign its fields instead");
            }
            let owned_local = self.lookup_local(&token.text).filter(|(typ, _, _)| self.is_owned(typ) && !typ.starts_with('&'));
            if let Some((typ, mutable, cname)) = owned_local {
                if !mutable {
                    return fail(token, Self::immutable_message(Some(token)));
                }
                return self.reassign_owned(target, value, &typ, &cname);
            }
            let (typ, mutable, cname) = self.variable(token)?;
            if !mutable {
                return fail(token, Self::immutable_message(Some(token)));
            }
            if typ.starts_with('&') {
                return fail(token, "borrowed parameters cannot be reassigned");
            }
            let (_, code) = self.expect(value, &typ)?;
            let origins = self.origin_of(value);
            self.note_flow(&cname, origins);
            return Ok(format!("{} = {};", cname, code));
        }
        let mut place = if matches!(target, Expr::Field(..) | Expr::Index(..)) { self.try_place(target)? } else { None };
        if place.is_none() {
            if let Expr::Index(_, base, _) = target {
                let (typ, code) = self.expression(base)?;
                place = Some(self.project(target, Place { typ, code, mutable: false, root: None, lvalue: LValue::No })?);
            }
        }
        let place = match place {
            Some(place) => place,
            None => return fail(target.token(), "cannot assign to this expression"),
        };
        if !place.mutable {
            return fail(target.token(), Self::immutable_message(place.root.as_ref()));
        }
        let line = match &place.lvalue {
            // Replacing an owned field or list element: compute the new value,
            // then drop the old one in place and store through one pointer.
            LValue::Yes if self.is_owned(&place.typ) => {
                let (_, value_code) = self.expect(value, &place.typ)?;
                self.counter += 1;
                let (fresh, slot) = (format!("esh_t{}", self.counter), format!("esh_s{}", self.counter));
                let ctype = self.c_type(&place.typ);
                let drop = self.drop_code(&place.typ, &format!("(*{})", slot)).unwrap_or_default();
                format!("{{ {ct} {f} = {v}; {ct} *{s} = &({p}); {d} *{s} = {f}; }}", ct = ctype, f = fresh, v = value_code, s = slot, p = place.code, d = drop)
            }
            LValue::List { element, pointer, index } => {
                let (_, value_code) = self.expect(value, element)?;
                let setter = self.list_function(element, "set");
                format!("{}({}, {}, {});", setter, pointer, index, value_code)
            }
            LValue::No => return fail(target.token(), "cannot assign to this expression"),
            LValue::Yes => {
                let (_, value_code) = self.expect(value, &place.typ)?;
                format!("{} = {};", place.code, value_code)
            }
        };
        // After compiling the value, so its views are known.
        self.note_change(target, std::slice::from_ref(value), target.token());
        Ok(line)
    }

    /// `name = value` for an owned local, even one that was moved: compute the
    /// new value, free the old one if it may still be there, and the name is
    /// live again.
    fn reassign_owned(&mut self, target: &Expr, value: &Expr, typ: &str, cname: &str) -> CResult<String> {
        let (_, code) = self.expect(value, typ)?;
        self.counter += 1;
        let fresh = format!("esh_t{}", self.counter);
        let ctype = self.c_type(typ);
        let drop = self.guarded_drop(typ, cname).unwrap_or_default();
        self.revive(cname);
        self.note_change(target, std::slice::from_ref(value), target.token());
        Ok(format!("{{ {ct} {f} = {v}; {d} {c} = {f}; {flag} = true; }}", ct = ctype, f = fresh, v = code, d = drop, c = cname, flag = crate::moves::flag_name(cname)))
    }

    fn for_loop(&mut self, node: &Stmt, result: &str) -> CResult<String> {
        let (token, name, start, stop, body) = match node {
            Stmt::For { token, name, start, stop, body } => (token, name, start, stop, body),
            _ => unreachable!(),
        };
        let (start_type, start_code, stop_type, stop_code);
        if int_literal(start)?.is_some() && int_literal(stop)?.is_none() {
            let (t, c) = self.expression(stop)?;
            stop_type = t;
            stop_code = c;
            let (t, c) = if is_int(&stop_type) { self.expect(start, &stop_type)? } else { self.expression(start)? };
            start_type = t;
            start_code = c;
        } else {
            let (t, c) = self.expression(start)?;
            start_type = t;
            start_code = c;
            let (t, c) = if is_int(&start_type) { self.expect(stop, &start_type)? } else { self.expression(stop)? };
            stop_type = t;
            stop_code = c;
        }
        if !is_int(&start_type) {
            return fail(token, format!("for range bounds must be integers, found {}", start_type));
        }
        self.require(token, &stop_type, &start_type)?;
        let ctype = scalar_c(&start_type).unwrap();
        let end_name = self.temp(&start_type, &stop_code);
        let outer_steps = std::mem::take(&mut self.prelude);
        self.scopes.push(OrderedMap::default());
        let entry = self.move_state();
        self.enter_loop();
        let loop_start = self.bc.as_mut().map(|bc| bc.begin_loop());
        let outcome = (|| -> CResult<(String, String)> {
            let cname = self.bind(name, &start_type, false)?;
            let (code, _) = self.nested(body, result, true)?;
            if !self.moves.diverged {
                self.check_back_edge()?;
            }
            Ok((cname, code))
        })();
        if let (Some(bc), Some(start)) = (self.bc.as_mut(), loop_start) {
            bc.end_loop(start);
        }
        self.scopes.pop();
        self.exit_loop(entry);
        self.prelude = outer_steps;
        let (cname, code) = outcome?;
        Ok(format!("for ({} {c} = {}; {c} < {}; {c}++) {{\n{}\n}}", ctype, start_code, end_name, code, c = cname))
    }

    fn match_stmt(&mut self, node: &Stmt, result: &str) -> CResult<(String, bool)> {
        let (token, value, arms) = match node {
            Stmt::Match { token, value, arms } => (token, value, arms),
            _ => unreachable!(),
        };
        // Read a named value in place: matching an owned Option or Result moves it.
        let (value_type, value_code) = match value {
            Expr::Name(name) if self.lookup_local(&name.text).is_some() => {
                let place = self.try_place(value)?.expect("local");
                (place.typ, place.code)
            }
            Expr::Field(..) | Expr::Index(..) => match self.try_place(value)? {
                Some(place) => (place.typ, place.code),
                None => self.expression(value)?,
            },
            _ => self.expression(value)?,
        };
        if crate::sums::is_sum(&value_type) {
            return self.sum_match(token, value, &value_type, &value_code, arms, result);
        }
        if !self.is_enum(&value_type) {
            return fail(token, format!("match requires an enum, Option, or Result value, found {}", value_type));
        }
        let condition_steps = std::mem::take(&mut self.prelude);
        let variants = self.enum_variants(&value_type);
        let mut seen: HashSet<String> = HashSet::new();
        let mut compiled_arms = Vec::new();
        let mut arm_returns = Vec::new();
        let before = self.move_state();
        let mut rejoin = Vec::new();
        for arm in arms {
            let Some(enum_name) = arm.enum_name.as_ref() else {
                return fail(&arm.variant, format!("expected a {}.Variant pattern", value_type));
            };
            if arm.binding.is_some() {
                return fail(&arm.variant, "enum variants carry no value to bind");
            }
            let resolved = self.find_type(enum_name, &enum_name.text)?;
            if resolved.as_deref() != Some(value_type.as_str()) {
                return fail(enum_name, format!("expected enum {}, found {}", value_type, enum_name.text));
            }
            if !variants.iter().any(|v| *v == arm.variant.text) {
                return fail(&arm.variant, format!("enum {} has no variant {}", value_type, repr(&arm.variant.text)));
            }
            if seen.contains(&arm.variant.text) {
                return fail(&arm.variant, format!("duplicate match arm {}.{}", value_type, arm.variant.text));
            }
            seen.insert(arm.variant.text.clone());
            self.set_move_state(before.clone());
            self.prelude = condition_steps.clone();
            let (arm_code, does_return) = self.nested(&arm.body, result, false)?;
            if !self.moves.diverged {
                rejoin.push(self.move_state());
            }
            compiled_arms.push((arm.variant.text.clone(), arm_code));
            arm_returns.push(does_return);
        }
        if let Some(missing) = variants.iter().find(|v| !seen.contains(*v)) {
            return fail(token, format!("non-exhaustive match; missing {}.{}", value_type, missing));
        }
        self.prelude = condition_steps;
        let mut branches = Vec::new();
        for (index, (variant, arm_code)) in compiled_arms.iter().enumerate() {
            let prefix = if index == 0 { "if" } else { "else if" };
            branches.push(format!(
                "{} ({} == esh_enum_{}_{}) {{\n{}\n}}",
                prefix,
                value_code,
                mangle(&value_type),
                variant,
                arm_code
            ));
        }
        // Every arm left (return, break, or continue): the match does not fall through.
        self.moves.diverged = rejoin.is_empty();
        self.set_move_state(if rejoin.is_empty() { before } else { crate::moves::merge(&rejoin) });
        branches.push("else { esh_fail(\"invalid enum value\"); }".into());
        Ok((branches.join("\n"), arm_returns.iter().all(|&r| r)))
    }

    // ----- declarations ----------------------------------------------------

    fn declare_type(&mut self, token: &Token, package: &str, kind: &str, entry: TypeEntry) -> CResult<String> {
        let name = &token.text;
        let reserved = is_scalar(name) || RESERVED_TYPES.contains(&name.as_str());
        let names = self.package_types.entry(package.to_string()).or_default();
        if reserved || names.contains(name) || is_keyword(name) {
            return fail(token, format!("duplicate or reserved {} {}", kind, repr(name)));
        }
        let qualified = qualify(package, name);
        names.insert(name.clone(), qualified.clone());
        self.types.insert(qualified.clone(), entry);
        Ok(qualified)
    }

    pub fn declare_value(&mut self, token: &Token, package: &str, kind: &str, entry: ValueEntry) -> CResult<String> {
        let name = &token.text;
        let reserved = RESERVED_FUNCTIONS.contains(&name.as_str());
        let names = self.package_values.entry(package.to_string()).or_default();
        if reserved || names.contains(name) || is_keyword(name) {
            let label = if kind == "func" { "function" } else { kind };
            return fail(token, format!("duplicate or reserved {} {}", label, repr(name)));
        }
        let qualified = qualify(package, name);
        names.insert(name.clone(), qualified.clone());
        self.values.insert(qualified.clone(), entry);
        Ok(qualified)
    }

    fn build_visibility(&self, module: &ModRef) -> CResult<()> {
        let mut types: HashMap<String, Vec<String>> = HashMap::new();
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let empty = OrderedMap::default();
        for (kind, _, target) in &module.imports {
            if *kind != ImportKind::Wildcard {
                continue;
            }
            for (table, package_table) in [(&mut types, &self.package_types), (&mut values, &self.package_values)] {
                for (simple, qualified) in package_table.get(target).unwrap_or(&empty).iter() {
                    let entry = table.entry(simple.clone()).or_default();
                    if !entry.contains(qualified) {
                        entry.push(qualified.clone());
                    }
                }
            }
        }
        for (table, package_table) in [(&mut types, &self.package_types), (&mut values, &self.package_values)] {
            for (simple, qualified) in package_table.get(&module.package).unwrap_or(&empty).iter() {
                table.insert(simple.clone(), vec![qualified.clone()]);
            }
        }
        for (kind, token, target) in &module.imports {
            if *kind != ImportKind::Single {
                continue;
            }
            let (package, simple) = match target.rfind('.') {
                Some(dot) => (&target[..dot], &target[dot + 1..]),
                None => ("", target.as_str()),
            };
            let mut found = false;
            for (table, package_table) in [(&mut types, &self.package_types), (&mut values, &self.package_values)] {
                if let Some(qualified) = package_table.get(package).and_then(|names| names.get(simple)) {
                    table.insert(simple.to_string(), vec![qualified.clone()]);
                    found = true;
                }
            }
            if !found {
                return fail(token, format!("package {} has no declaration {}", package, repr(simple)));
            }
        }
        *module.vis_types.borrow_mut() = types;
        *module.vis_values.borrow_mut() = values;
        Ok(())
    }

    pub fn signature_types(&mut self, decl: &FuncDecl, module: &ModRef) -> CResult<(Params, String)> {
        let mut params = Vec::new();
        let mut seen = HashSet::new();
        for (param, raw) in &decl.params {
            if !seen.insert(param.text.clone()) {
                return fail(param, format!("duplicate or reserved name {}", repr(&param.text)));
            }
            let typ = self.resolve_type_in(param, raw, module)?;
            self.check_type(param, &typ, false)?;
            params.push((param.clone(), typ));
        }
        let result = self.resolve_type_in(&decl.name, &decl.result, module)?;
        self.check_type(&decl.name, &result, true)?;
        if result.starts_with('&') {
            let what = if is_borrowed_list(&result) { "lists" } else { "values" };
            return fail(&decl.name, format!("functions cannot return borrowed {} yet", what));
        }
        Ok((params, result))
    }

    fn check_type_params(type_params: &TypeParams) -> CResult<()> {
        let mut seen = HashSet::new();
        for (param, _) in type_params {
            if !seen.insert(param.text.clone()) || is_scalar(&param.text) || RESERVED_TYPES.contains(&param.text.as_str()) {
                return fail(param, format!("duplicate or reserved type parameter {}", repr(&param.text)));
            }
        }
        Ok(())
    }

    pub fn resolve_struct_fields(&mut self, info: &SRef) -> CResult<()> {
        let decl = info.borrow().decl.clone();
        for (field_token, raw, private) in &decl.fields {
            if info.borrow().fields.contains(&field_token.text) {
                return fail(field_token, format!("duplicate field {}", repr(&field_token.text)));
            }
            let typ = self.resolve_type(field_token, raw)?;
            if typ.starts_with('&') || typ == "void" || self.is_interface(&typ) {
                return fail(field_token, "struct fields support only values, not borrows or interfaces");
            }
            info.borrow_mut().fields.insert(field_token.text.clone(), (typ, *private));
        }
        for interface_token in &decl.implements {
            let interface = self.find_type(interface_token, &interface_token.text)?;
            match interface {
                Some(i) if self.is_interface(&i) => info.borrow_mut().implements.push(i),
                _ => return fail(interface_token, format!("{} is not an interface", repr(&interface_token.text))),
            }
        }
        Ok(())
    }

    /// Validate fields and resolve method signatures (module/subst already set).
    pub fn finish_struct(&mut self, info: &SRef) -> CResult<()> {
        let (decl, module, name, cname, subst) = {
            let i = info.borrow();
            (i.decl.clone(), i.module.clone(), i.name.clone(), i.cname.clone(), i.subst.clone())
        };
        for (field_token, _, _) in &decl.fields {
            let typ = info.borrow().fields.get(&field_token.text).unwrap().0.clone();
            self.check_type(field_token, &typ, false)?;
        }
        for method in &decl.methods {
            if info.borrow().methods.contains(&method.name.text) {
                return fail(&method.name, format!("duplicate method {}", repr(&method.name.text)));
            }
            let (params, result) = self.signature_types(method, &module)?;
            if method.name.text == "drop" && (!method.is_mut || method.is_static || !params.is_empty() || result != "void") {
                return fail(&method.name, "drop must be declared as mut func drop() with no parameters");
            }
            let method_cname = format!("esh_m_{}_{}{}", &cname[6..], method.name.text.len(), method.name.text);
            let mut func = FuncInfo::new(format!("{}.{}", name, method.name.text), method.clone(), module.clone(), method_cname);
            func.params = params;
            func.result = result;
            func.owner = Some(name.clone());
            func.subst = subst.clone();
            info.borrow_mut().methods.insert(method.name.text.clone(), Rc::new(RefCell::new(func)));
        }
        let implements = info.borrow().implements.clone();
        for interface in implements {
            let signatures: Vec<(String, (Params, String))> = self
                .interface_info(&interface)
                .borrow()
                .methods
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            for (method_name, (params, result)) in signatures {
                let method = info.borrow().methods.get(&method_name).cloned();
                let method = match method {
                    Some(m) if !m.borrow().decl.is_static && !m.borrow().decl.private => m,
                    _ => return fail(&decl.name, format!("{} does not implement {}.{}", name, interface, method_name)),
                };
                let method = method.borrow();
                if method.decl.is_mut {
                    return fail(&method.decl.name, "interface methods cannot be mut yet");
                }
                let mine: Vec<&String> = method.params.iter().map(|(_, t)| t).collect();
                let theirs: Vec<&String> = params.iter().map(|(_, t)| t).collect();
                if mine != theirs || method.result != result {
                    return fail(&method.decl.name, format!("{}.{} does not match {}.{}", name, method_name, interface, method_name));
                }
            }
        }
        Ok(())
    }

    pub fn compile(&mut self) -> CResult<String> {
        let mut structs: Vec<SRef> = Vec::new();
        let mut interfaces: Vec<IRef> = Vec::new();
        let mut functions: Vec<FRef> = Vec::new();
        let mut consts: Vec<Rc<RefCell<ConstInfo>>> = Vec::new();
        let modules = self.modules.clone();
        for module in &modules {
            let package = module.package.clone();
            self.package_types.entry(package.clone()).or_default();
            self.package_values.entry(package.clone()).or_default();
            for decl in &module.enums {
                let mut variants: Vec<String> = Vec::new();
                for variant in &decl.variants {
                    if variants.contains(&variant.text) {
                        return fail(variant, format!("duplicate enum variant {}", repr(&variant.text)));
                    }
                    variants.push(variant.text.clone());
                }
                if variants.is_empty() {
                    return fail(&decl.name, "enum requires at least one variant");
                }
                self.declare_type(&decl.name, &package, "enum", TypeEntry::Enum(Rc::new(variants)))?;
            }
            for decl in &module.structs {
                let info = Rc::new(RefCell::new(StructInfo {
                    name: String::new(),
                    decl: decl.clone(),
                    module: module.clone(),
                    fields: OrderedMap::default(),
                    methods: OrderedMap::default(),
                    implements: Vec::new(),
                    cname: String::new(),
                    subst: HashMap::new(),
                }));
                let generic = !decl.type_params.is_empty();
                let (kind, entry) = if generic {
                    ("generic_struct", TypeEntry::GenericStruct(info.clone()))
                } else {
                    ("struct", TypeEntry::Struct(info.clone()))
                };
                let qualified = self.declare_type(&decl.name, &package, kind, entry)?;
                info.borrow_mut().name = qualified.clone();
                Self::check_type_params(&decl.type_params)?;
                if !generic {
                    info.borrow_mut().cname = format!("esh_s_{}", mangle(&qualified));
                    structs.push(info);
                }
            }
            for decl in &module.interfaces {
                let info = Rc::new(RefCell::new(InterfaceInfo {
                    name: String::new(),
                    decl: decl.clone(),
                    module: module.clone(),
                    methods: OrderedMap::default(),
                }));
                let qualified = self.declare_type(&decl.name, &package, "interface", TypeEntry::Interface(info.clone()))?;
                info.borrow_mut().name = qualified;
                interfaces.push(info);
            }
            for decl in &module.functions {
                let info = Rc::new(RefCell::new(FuncInfo::new(String::new(), decl.clone(), module.clone(), String::new())));
                let generic = !decl.type_params.is_empty();
                let entry = if generic { ValueEntry::GenericFunc(info.clone()) } else { ValueEntry::Func(info.clone()) };
                let qualified = self.declare_value(&decl.name, &package, "func", entry)?;
                info.borrow_mut().qname = qualified;
                Self::check_type_params(&decl.type_params)?;
                if !generic {
                    functions.push(info);
                }
            }
            if self.test_paths.is_some() {
                self.register_tests(module, &mut functions);
            }
            self.register_services(module)?;
            for library in &module.links {
                if !self.links.contains(library) {
                    self.links.push(library.clone());
                }
            }
            for node in &module.consts {
                let info = Rc::new(RefCell::new(ConstInfo {
                    qname: String::new(),
                    node: node.clone(),
                    module: module.clone(),
                    typ: String::new(),
                    cname: String::new(),
                    definition: String::new(),
                }));
                let qualified = self.declare_value(&node.name, &package, "const", ValueEntry::Const(info.clone()))?;
                info.borrow_mut().qname = qualified;
                consts.push(info);
            }
        }
        for module in &modules {
            self.build_visibility(module)?;
        }

        for info in &structs {
            self.module = info.borrow().module.clone();
            self.type_subst = HashMap::new();
            self.resolve_struct_fields(info)?;
        }
        self.phase_ready = true;
        for info in &interfaces {
            let (decl, module) = {
                let i = info.borrow();
                (i.decl.clone(), i.module.clone())
            };
            self.module = module.clone();
            self.type_subst = HashMap::new();
            for method in &decl.methods {
                if info.borrow().methods.contains(&method.name.text) {
                    return fail(&method.name, format!("duplicate method {}", repr(&method.name.text)));
                }
                let signature = self.signature_types(method, &module)?;
                info.borrow_mut().methods.insert(method.name.text.clone(), signature);
            }
        }
        let deferred = std::mem::take(&mut self.deferred);
        for info in structs.iter().chain(deferred.iter()) {
            self.module = info.borrow().module.clone();
            self.type_subst = info.borrow().subst.clone();
            self.finish_struct(info)?;
        }
        for info in &deferred {
            self.queue_instance_methods(info);
        }
        self.type_subst = HashMap::new();
        for info in &functions {
            let (decl, module, qname) = {
                let i = info.borrow();
                (i.decl.clone(), i.module.clone(), i.qname.clone())
            };
            self.module = module.clone();
            let (params, result) = self.signature_types(&decl, &module)?;
            if decl.extern_symbol.is_some() {
                for (param, typ) in &params {
                    if !self.c_compatible(typ) {
                        return fail(param, "extern parameters must be numbers, bool, str, Ptr<T>, or plain structs");
                    }
                }
                if !self.c_compatible(&result) {
                    return fail(&decl.name, "extern results must be void, numbers, bool, str, Ptr<T>, or plain structs");
                }
                info.borrow_mut().cname = format!("esh_x_{}", mangle(&qname));
            } else if decl.export {
                if decl.name.text == "main" && !self.freestanding {
                    return fail(&decl.name, "main cannot be exported in a hosted build");
                }
                if result == "str" {
                    return fail(&decl.name, "exported functions cannot return str (C expects a NUL-terminated string); return Ptr<u8> instead");
                }
                for (param, typ) in &params {
                    if typ != "str" && self.holds_str(typ) {
                        return fail(param, "exported parameters cannot be structs holding str; pass Ptr<u8> instead");
                    }
                }
                // With str parameters the body is compiled under an internal name
                // and a C wrapper with the real name converts the C strings.
                info.borrow_mut().cname = if params.iter().any(|(_, t)| t == "str") {
                    format!("esh_e_{}", decl.name.text)
                } else {
                    decl.name.text.clone()
                };
            } else {
                info.borrow_mut().cname = format!("esh_f_{}", mangle(&qname));
            }
            let mut i = info.borrow_mut();
            i.params = params;
            i.result = result;
        }
        self.name_tests();
        for info in &consts {
            let (node, module) = {
                let i = info.borrow();
                (i.node.clone(), i.module.clone())
            };
            self.module = module;
            let typ = self.resolve_type(&node.name, &node.typ)?;
            info.borrow_mut().typ = typ.clone();
            if is_array(&typ) {
                self.const_array(info, &node, &typ)?;
                continue;
            }
            if !is_scalar(&typ) || typ == "void" {
                return fail(&node.name, "constants must be numbers, bool, or str");
            }
            let literal = match &node.value {
                Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) => true,
                Expr::Unary(token, child) => token.kind == "-" && matches!(child.as_ref(), Expr::Int(_) | Expr::Float(_)),
                _ => false,
            };
            if !literal {
                return fail(node.value.token(), "constant values must be literals");
            }
            self.prelude = Vec::new();
            self.expect(&node.value, &typ)?;
        }

        let main_name = qualify(&self.root.package, "main");
        if !self.freestanding && !self.library && self.test_paths.is_none() {
            match self.values.get(&main_name) {
                Some(ValueEntry::Func(info)) => {
                    let i = info.borrow();
                    if !i.params.is_empty() || i.result != "void" {
                        return fail(&i.decl.name, "main must have no parameters and no return type");
                    }
                }
                _ => return Err(CompileError::new(Token::eof(), "program requires func main()")),
            }
        }

        let mut declarations: Vec<String> = Vec::new();
        let mut definitions: Vec<String> = Vec::new();
        let mut externs: Vec<String> = Vec::new();
        let mut exported: HashSet<String> = HashSet::new();
        for info in &functions {
            let (extern_symbol, export, cname, params, result) = {
                let i = info.borrow();
                (i.decl.extern_symbol.clone(), i.decl.export, i.cname.clone(), i.params.clone(), i.result.clone())
            };
            if let Some(symbol) = extern_symbol {
                externs.extend(self.extern_binding(&cname, &symbol, &params, &result));
                continue;
            }
            let (declaration, definition) = self.compile_function(info)?;
            declarations.push(declaration);
            definitions.push(definition);
            if export {
                let name = info.borrow().decl.name.text.clone();
                if name != cname {
                    definitions.push(self.export_wrapper(&name, &cname, &params, &result));
                }
                exported.insert(name);
            }
        }
        for info in &structs {
            let methods: Vec<FRef> = info.borrow().methods.values().cloned().collect();
            for method in methods {
                let (declaration, definition) = self.compile_function(&method)?;
                declarations.push(declaration);
                definitions.push(definition);
            }
        }
        while !self.pending.is_empty() {
            let next = self.pending.remove(0);
            let (declaration, definition) = self.compile_function(&next)?;
            declarations.push(declaration);
            definitions.push(definition);
        }
        let all_structs: Vec<SRef> = self
            .types
            .values()
            .filter_map(|entry| match entry {
                TypeEntry::Struct(info) => Some(info.clone()),
                _ => None,
            })
            .collect();
        // List functions first: lists of owned elements register the drop
        // functions they call. Their bodies go after all declarations.
        let elements: Vec<String> = self.list_elements.iter().cloned().collect();
        let mut list_definitions = Vec::new();
        let mut late_lists = Vec::new();
        for element in &elements {
            let (prototypes, definitions) = self.list_runtime(element);
            if self.is_copyable(element) {
                list_definitions.push(definitions);
            } else {
                list_definitions.push(prototypes);
                late_lists.push(definitions);
            }
        }
        let drops: Vec<(String, String)> = self.drop_functions.values().filter_map(|entry| entry.clone()).collect();
        declarations.extend(drops.iter().map(|(declaration, _)| declaration.clone()));

        let (service_declarations, service_definitions) = self.service_code()?;
        declarations.splice(0..0, service_declarations);
        let mut thunks: Vec<String> = drops.iter().map(|(_, definition)| definition.clone()).collect();
        thunks.extend(late_lists);
        for info in &all_structs {
            let (implements, struct_cname, struct_name) = {
                let i = info.borrow();
                (i.implements.clone(), i.cname.clone(), i.name.clone())
            };
            for interface in implements {
                let signatures: Vec<(String, (Params, String))> = self
                    .interface_info(&interface)
                    .borrow()
                    .methods
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let mut entries = Vec::new();
                for (method_name, (params, result)) in signatures {
                    let method_cname = info.borrow().methods.get(&method_name).unwrap().borrow().cname.clone();
                    let thunk = format!("esh_th_{}_{}_{}{}", &struct_cname[6..], mangle(&interface), method_name.len(), method_name);
                    let mut param_decls = vec!["const void *esh_self".to_string()];
                    for (i, (_, t)) in params.iter().enumerate() {
                        param_decls.push(format!("{} esh_a{}", self.c_type(t), i));
                    }
                    let mut args = vec![format!("(const {} *)esh_self", self.c_type(&struct_name))];
                    args.extend((0..params.len()).map(|i| format!("esh_a{}", i)));
                    let call = format!("{}({})", method_cname, args.join(", "));
                    let body = if result == "void" { format!("{};", call) } else { format!("return {};", call) };
                    let result_c = self.c_type(&result);
                    thunks.push(format!("static {} {}({}) {{ {} }}", result_c, thunk, param_decls.join(", "), body));
                    entries.push(format!(".m_{} = {}", method_name, thunk));
                }
                let vtable = self.vtable_name(&struct_name, &interface);
                thunks.push(format!("static const EshVt_{} {} = {{ {} }};", mangle(&interface), vtable, entries.join(", ")));
            }
        }
        thunks.extend(service_definitions);

        let mut enum_definitions = Vec::new();
        let enum_entries: Vec<(String, Rc<Vec<String>>)> = self
            .types
            .iter()
            .filter_map(|(name, entry)| match entry {
                TypeEntry::Enum(variants) => Some((name.clone(), variants.clone())),
                _ => None,
            })
            .collect();
        for (qualified, variants) in enum_entries {
            let members: Vec<String> = variants
                .iter()
                .enumerate()
                .map(|(index, variant)| format!("    esh_enum_{}_{} = {}", mangle(&qualified), variant, index))
                .collect();
            let ctype = self.c_type(&qualified);
            enum_definitions.push(format!("typedef enum {{\n{}\n}} {};", members.join(",\n"), ctype));
        }

        let elements: Vec<String> = self.list_elements.iter().cloned().collect();
        let list_typedefs: Vec<(String, String)> = elements.iter().map(|e| self.list_typedef(e)).collect();
        let type_definitions = self.type_definitions(&all_structs, list_typedefs)?;
        let mut interface_definitions = Vec::new();
        for info in &interfaces {
            let name = info.borrow().name.clone();
            let vt = format!("EshVt_{}", mangle(&name));
            interface_definitions.push(format!("typedef struct {} {};", vt, vt));
            let dyn_type = self.c_type(&format!("&{}", name));
            interface_definitions.push(format!("typedef struct {{ const void *self; const {} *vt; }} {};", vt, dyn_type));
        }
        for info in &interfaces {
            let (name, methods) = {
                let i = info.borrow();
                let methods: Vec<(String, (Params, String))> = i.methods.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                (i.name.clone(), methods)
            };
            let vt = format!("EshVt_{}", mangle(&name));
            let mut members = Vec::new();
            for (method_name, (params, result)) in methods {
                let mut param_types = vec!["const void *".to_string()];
                for (_, t) in &params {
                    param_types.push(self.c_type(t));
                }
                let result_c = self.c_type(&result);
                members.push(format!("    {} (*m_{})({});", result_c, method_name, param_types.join(", ")));
            }
            interface_definitions.push(format!("struct {} {{\n{}\n}};", vt, members.join("\n")));
        }

        let runtime_code = if self.freestanding {
            let weak = if exported.contains("esh_panic") {
                ""
            } else {
                "__attribute__((weak)) void esh_panic(const char *message) { (void)message; }"
            };
            runtime::freestanding(weak)
        } else {
            runtime::hosted()
        };
        let helpers: Vec<String> = self.helpers.values().cloned().collect();
        let mut parts = vec![runtime_code];
        parts.extend(helpers);
        parts.extend(enum_definitions);
        parts.extend(type_definitions);
        parts.extend(list_definitions);
        for info in &consts {
            let definition = info.borrow().definition.clone();
            parts.push(definition);
        }
        parts.extend(interface_definitions);
        parts.extend(externs);
        parts.extend(declarations);
        parts.extend(thunks);
        parts.extend(definitions);
        let mut program = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
        if self.test_paths.is_some() {
            program.push_str(&format!("\n{}", self.test_runner()));
        } else if !self.freestanding && !self.library {
            let main_cname = match self.values.get(&main_name) {
                Some(ValueEntry::Func(info)) => info.borrow().cname.clone(),
                _ => unreachable!(),
            };
            program.push_str(&format!(
                "\nint main(int argc, char **argv) {{ esh_argc = argc; esh_argv = argv; {}(); return 0; }}",
                main_cname
            ));
        }
        program.push('\n');
        Ok(program)
    }

    fn c_compatible(&self, typ: &str) -> bool {
        is_scalar(typ) || is_ptr(typ) || (self.is_struct(typ) && self.is_copyable(typ) && !self.holds_str(typ))
    }

    /// Whether a plain struct has a `str` inside (C cannot take it by value).
    fn holds_str(&self, typ: &str) -> bool {
        if typ == "str" {
            return true;
        }
        if is_array(typ) {
            return self.holds_str(&array_parts(typ).0);
        }
        if !self.is_struct(typ) {
            return false;
        }
        let fields: Vec<String> = self.struct_info(typ).borrow().fields.values().map(|(t, _)| t.clone()).collect();
        fields.iter().any(|t| self.holds_str(t))
    }

    /// The C entry point of an exported function with `str` parameters: it
    /// takes NUL-terminated C strings and passes them on as `str`.
    fn export_wrapper(&mut self, name: &str, inner: &str, params: &Params, result: &str) -> String {
        let mut declared = Vec::new();
        let mut arguments = Vec::new();
        for (index, (_, t)) in params.iter().enumerate() {
            if t == "str" {
                declared.push(format!("const char *a{}", index));
                arguments.push(format!("esh_str_from_c(a{})", index));
            } else {
                declared.push(format!("{} a{}", self.c_type(t), index));
                arguments.push(format!("a{}", index));
            }
        }
        let give = if result == "void" { "" } else { "return " };
        format!("{} {}({}) {{ {}{}({}); }}", self.c_type(result), name, declared.join(", "), give, inner, arguments.join(", "))
    }

    /// The C declaration of an extern function. C takes and returns
    /// NUL-terminated strings, so a function with `str` in its signature gets a
    /// wrapper: each `str` argument is copied into a NUL-terminated buffer for
    /// the call and freed after it, and a returned C string becomes a `str`.
    fn extern_binding(&mut self, cname: &str, symbol: &str, params: &Params, result: &str) -> Vec<String> {
        let wrapped = result == "str" || params.iter().any(|(_, t)| t == "str");
        let c_abi = |compiler: &mut Self, t: &str| if t == "str" { "const char *".to_string() } else { compiler.c_type(t) };
        let types: Vec<String> = params.iter().map(|(_, t)| c_abi(self, t)).collect();
        let params_c = if types.is_empty() { "void".to_string() } else { types.join(", ") };
        let result_c = c_abi(self, result);
        let raw = if wrapped { format!("{}_c", cname) } else { cname.to_string() };
        let mut lines = vec![format!("extern {} {}({}) __asm__(ESH_SYMBOL(\"{}\"));", result_c, raw, params_c, symbol)];
        if !wrapped {
            return lines;
        }
        let mut declared = Vec::new();
        let (mut before, mut arguments, mut after) = (Vec::new(), Vec::new(), Vec::new());
        for (index, (_, t)) in params.iter().enumerate() {
            declared.push(format!("{} a{}", self.c_type(t), index));
            if t == "str" {
                before.push(format!("    char *c{i} = esh_str_to_c(a{i});", i = index));
                arguments.push(format!("c{}", index));
                after.push(format!("    esh_heap_free(c{});", index));
            } else {
                arguments.push(format!("a{}", index));
            }
        }
        let call = format!("{}({})", raw, arguments.join(", "));
        let (store, give) = match result {
            "void" => (format!("    {};", call), String::new()),
            "str" => (format!("    EshStr r = esh_str_from_c({});", call), "    return r;".to_string()),
            _ => (format!("    {} r = {};", self.c_type(result), call), "    return r;".to_string()),
        };
        let declared = if declared.is_empty() { "void".to_string() } else { declared.join(", ") };
        let mut body = before;
        body.push(store);
        body.extend(after);
        if !give.is_empty() {
            body.push(give);
        }
        lines.push(format!("static {} {}({}) {{\n{}\n}}", self.c_type(result), cname, declared, body.join("\n")));
        lines
    }

    /// `const NAME: [T; N] = [...]`: a read-only lookup table of number or
    /// bool literals, emitted once as static data and shared by every use.
    fn const_array(&mut self, info: &Rc<RefCell<ConstInfo>>, node: &Rc<Const>, typ: &str) -> CResult<()> {
        let (element, count) = array_parts(typ);
        if !(is_numeric(&element) || element == "bool") {
            return fail(&node.name, "constant arrays must hold numbers or bool");
        }
        let items = match &node.value {
            Expr::ArrayLiteral(_, items) => items,
            _ => return fail(node.value.token(), "a constant array needs a literal [a, b, ...]"),
        };
        if items.is_empty() || items.len() as i128 != count {
            return fail(
                node.value.token(),
                format!("constant array {} needs exactly {} items, found {}", repr(&node.name.text), count, items.len()),
            );
        }
        let mut codes = Vec::with_capacity(items.len());
        self.prelude = Vec::new();
        for item in items {
            let literal = match item {
                Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) => true,
                Expr::Unary(token, child) => token.kind == "-" && matches!(child.as_ref(), Expr::Int(_) | Expr::Float(_)),
                _ => false,
            };
            if !literal {
                return fail(item.token(), "constant array items must be literals");
            }
            let code = match item {
                Expr::Unary(_, child) => format!("(-{})", self.expect(child, &element)?.1),
                _ => self.expect(item, &element)?.1,
            };
            codes.push(code);
        }
        if !self.prelude.is_empty() {
            return fail(node.value.token(), "constant array items must be plain literals");
        }
        self.check_type(&node.name, typ, false)?;
        let cname = format!("esh_k_{}", mangle(&info.borrow().qname));
        let ctype = self.c_type(typ);
        let definition = format!("static const {} {} = {{ .data = {{ {} }} }};", ctype, cname, codes.join(", "));
        let mut i = info.borrow_mut();
        i.cname = cname;
        i.definition = definition;
        Ok(())
    }

    pub fn compile_function(&mut self, info: &FRef) -> CResult<(String, String)> {
        let (module, subst, owner, decl, params, result, cname) = {
            let i = info.borrow();
            (i.module.clone(), i.subst.clone(), i.owner.clone(), i.decl.clone(), i.params.clone(), i.result.clone(), i.cname.clone())
        };
        self.module = module;
        self.type_subst = subst;
        self.current_struct = owner.clone();
        self.moved = HashSet::new();
        self.moves = crate::moves::MoveTracker::default();
        self.current_result = result.clone();
        let unrestricted = decl.name.text.starts_with("#test")
            || (owner.is_none() && decl.name.text == "main" && self.module.package == self.root.package && !self.freestanding);
        self.enter_function_uses(info, unrestricted)?;
        let mut names = Vec::new();
        for (i, (_, t)) in params.iter().enumerate() {
            names.push(format!("{} esh_v{}", self.c_type(t), self.counter + i + 1));
        }
        let mut self_param = Vec::new();
        let mut self_binding = None;
        if let Some(owner) = &owner {
            if !decl.is_static {
                let qualifier = if decl.is_mut { "" } else { "const " };
                self_param.push(format!("{}{} *esh_self", qualifier, self.c_type(owner)));
                self_binding = Some((owner.clone(), decl.is_mut));
            }
        }
        let storage = if decl.export && cname == decl.name.text { "" } else { "static " };
        let mut all_params = self_param;
        all_params.extend(names);
        let params_c = if all_params.is_empty() { "void".to_string() } else { all_params.join(", ") };
        let signature = format!("{}{} {}({})", storage, self.c_type(&result), cname, params_c);
        let body = decl.body.as_ref().expect("function body");
        let saved_bc = self.bc.replace(crate::borrowck::BorrowState::new());
        if self_binding.is_some() {
            self.bc.as_mut().unwrap().define_self();
        }
        let compiled = self.block(body, &result, Some(&params), self_binding);
        let facts = std::mem::replace(&mut self.bc, saved_bc);
        let (code, returns) = compiled?;
        facts.expect("borrow facts").check()?;
        if result != "void" && !returns {
            return fail(&decl.name, "function must return a value on every path");
        }
        self.current_struct = None;
        self.type_subst = HashMap::new();
        Ok((format!("{};", signature), format!("{} {{\n{}\n}}", signature, code)))
    }

    fn type_definitions(&mut self, structs: &[SRef], list_typedefs: Vec<(String, String)>) -> CResult<Vec<String>> {
        let mut forward = Vec::new();
        for info in structs {
            let name = info.borrow().name.clone();
            let ctype = self.c_type(&name);
            forward.push(format!("typedef struct {} {};", ctype, ctype));
        }
        for array in self.array_types.clone() {
            let ctype = self.c_type(&array);
            forward.push(format!("typedef struct {} {};", ctype, ctype));
        }
        let tokens: HashMap<String, Token> =
            structs.iter().map(|info| (info.borrow().name.clone(), info.borrow().decl.name.clone())).collect();
        let mut state: HashMap<String, bool> = HashMap::new(); // false = active, true = done
        let mut bodies = Vec::new();
        for info in structs {
            let (name, token) = (info.borrow().name.clone(), info.borrow().decl.name.clone());
            self.visit_type(&name, &token, &tokens, &mut state, &mut bodies)?;
        }
        for array in self.array_types.clone() {
            self.visit_type(&array, &Token::eof(), &tokens, &mut state, &mut bodies)?;
        }
        let mut all = forward;
        for (forward_list, _) in &list_typedefs {
            all.push(forward_list.clone());
        }
        for (_, body) in list_typedefs {
            all.push(body);
        }
        all.extend(bodies);
        Ok(all)
    }

    fn visit_type(
        &mut self,
        typ: &str,
        token: &Token,
        tokens: &HashMap<String, Token>,
        state: &mut HashMap<String, bool>,
        bodies: &mut Vec<String>,
    ) -> CResult<()> {
        match state.get(typ) {
            Some(true) => return Ok(()),
            Some(false) => return fail(token, format!("struct {} contains itself by value; use Ptr<{}>", typ, typ)),
            None => {}
        }
        state.insert(typ.to_string(), false);
        let candidates: Vec<String> = if self.is_struct(typ) {
            self.struct_info(typ).borrow().fields.values().map(|(t, _)| t.clone()).collect()
        } else if crate::sums::is_sum(typ) {
            crate::sums::sum_parts(typ)
        } else {
            vec![array_parts(typ).0]
        };
        let dependencies: Vec<String> =
            candidates.into_iter().filter(|t| self.is_struct(t) || is_array(t) || crate::sums::is_sum(t)).collect();
        for dependency in &dependencies {
            let dependency_token = tokens.get(dependency).cloned().unwrap_or_else(|| token.clone());
            self.visit_type(dependency, &dependency_token, tokens, state, bodies)?;
        }
        state.insert(typ.to_string(), true);
        let ctype = self.c_type(typ);
        if self.is_struct(typ) {
            let (fields, packed) = {
                let info = self.struct_info(typ);
                let info = info.borrow();
                let fields: Vec<(String, String)> = info.fields.iter().map(|(n, (t, _))| (n.clone(), t.clone())).collect();
                (fields, info.decl.packed)
            };
            let mut members = Vec::new();
            for (name, t) in fields {
                members.push(format!("    {} esh_field_{};", self.c_type(&t), name));
            }
            if members.is_empty() {
                members.push("    char esh_empty;".to_string()); // C has no empty structs
            }
            let packed = if packed { " __attribute__((packed))" } else { "" };
            bodies.push(format!("struct{} {} {{\n{}\n}};", packed, ctype, members.join("\n")));
        } else if crate::sums::is_sum(typ) {
            let definition = self.sum_definition(typ);
            bodies.push(definition);
        } else {
            let (element, count) = array_parts(typ);
            let element_c = self.c_type(&element);
            bodies.push(format!("struct {} {{ {} data[{}]; }};", ctype, element_c, count));
        }
        Ok(())
    }
}
