//! The compiler's side of borrow checking (see `borrowck.rs`): which types
//! can hold views, where the views in an expression come from, and helpers
//! that record facts while a function is compiled.

use std::collections::HashSet;

use crate::ast::Expr;
use crate::borrowck::{EventKind, Loan, Origins};
use crate::compiler::*;
use crate::lexer::Token;

impl Compiler {
    /// Can a value of this type point into memory owned by someone else?
    pub fn carries_view(&mut self, typ: &str) -> bool {
        if let Some(&known) = self.view_types.get(typ) {
            return known;
        }
        let mut seen = HashSet::new();
        let result = self.carries_view_in(typ, &mut seen);
        self.view_types.insert(typ.to_string(), result);
        result
    }

    fn carries_view_in(&self, typ: &str, seen: &mut HashSet<String>) -> bool {
        if typ == "str" {
            return true;
        }
        if let Some(inner) = typ.strip_prefix('&') {
            return self.carries_view_in(inner, seen);
        }
        if is_ptr(typ) || is_scalar(typ) || self.is_enum(typ) {
            return false; // raw pointers are the unsafe code's responsibility
        }
        if is_list(typ) {
            return self.carries_view_in(list_element(typ), seen);
        }
        if is_box(typ) {
            return self.carries_view_in(inner_type(typ), seen);
        }
        if is_array(typ) {
            return self.carries_view_in(&array_parts(typ).0, seen);
        }
        if crate::sums::is_sum(typ) {
            return crate::sums::sum_parts(typ).iter().any(|part| self.carries_view_in(part, seen));
        }
        if self.is_interface(typ) {
            return true; // any implementation might hold one
        }
        if self.is_struct(typ) {
            if !seen.insert(typ.to_string()) {
                return false;
            }
            let fields: Vec<String> = self.struct_info(typ).borrow().fields.values().map(|(t, _)| t.clone()).collect();
            return fields.iter().any(|field| self.carries_view_in(field, seen));
        }
        false
    }

    /// Does dropping this type run user code (a `drop()` method) that could
    /// read the views it holds?
    pub fn has_user_drop(&self, typ: &str) -> bool {
        fn walk(compiler: &Compiler, typ: &str, seen: &mut HashSet<String>) -> bool {
            if is_list(typ) {
                return walk(compiler, list_element(typ), seen);
            }
            if is_box(typ) {
                return walk(compiler, inner_type(typ), seen);
            }
            if is_array(typ) {
                return walk(compiler, &array_parts(typ).0, seen);
            }
            if crate::sums::is_sum(typ) {
                return crate::sums::sum_parts(typ).iter().any(|part| walk(compiler, part, seen));
            }
            if !compiler.is_struct(typ) || !seen.insert(typ.to_string()) {
                return false;
            }
            let info = compiler.struct_info(typ);
            let info = info.borrow();
            info.methods.contains("drop") || info.fields.values().any(|(t, _)| walk(compiler, t, seen))
        }
        walk(self, typ, &mut HashSet::new())
    }

    /// A variable that can be borrowed from: an owned value (not a borrow).
    fn is_owner(&self, typ: &str) -> bool {
        !typ.starts_with('&') && self.is_owned(typ)
    }

    /// The local variable at the root of a place expression, and the path of
    /// the place: the variable's C name followed by `.field` parts (an index
    /// stands for the whole container).
    pub fn place_path(&self, node: &Expr) -> Option<(Binding, String)> {
        match node {
            Expr::Name(token) => self.lookup_local(&token.text).map(|binding| {
                let path = binding.2.clone();
                (binding, path)
            }),
            Expr::Field(token, base) => self.place_path(base).map(|(binding, path)| (binding, format!("{}.{}", path, token.text))),
            Expr::Index(_, base, _) => self.place_path(base),
            _ => {
                let name = self.stored_receivers.get(&(node as *const Expr))?;
                self.lookup_local(name).map(|binding| {
                    let path = binding.2.clone();
                    (binding, path)
                })
            }
        }
    }

    /// Type of a place expression (borrows looked through).
    fn place_type(&self, node: &Expr) -> Option<String> {
        let typ = match node {
            Expr::Name(token) => self.lookup_local(&token.text)?.0,
            Expr::Field(token, base) => {
                let base = self.place_type(base)?;
                let info = self.struct_info(base.trim_start_matches('&'));
                let field = info.borrow().fields.get(&token.text)?.0.clone();
                field
            }
            Expr::Index(_, base, _) => {
                let base = self.place_type(base)?;
                let base = base.trim_start_matches('&');
                if is_list(base) {
                    list_element(base).to_string()
                } else if is_array(base) {
                    array_parts(base).0
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        Some(typ.trim_start_matches('&').to_string())
    }

    fn loan_on_root(&mut self, node: &Expr, token: &Token) -> Option<Loan> {
        let ((typ, _, _), path) = self.place_path(node)?;
        if !self.is_owner(&typ) {
            return None;
        }
        let pos = self.bc.as_mut()?.tick();
        Some(Loan { owner: path, token: token.clone(), pos })
    }

    /// Where the views in an already compiled expression come from.
    pub fn origin_of(&mut self, node: &Expr) -> Origins {
        if self.bc.is_none() {
            return Origins::default();
        }
        let key = node as *const Expr;
        match node {
            Expr::Name(token) => match self.lookup_local(&token.text) {
                Some((typ, _, cname)) if self.carries_view(&typ) => Origins::var(&cname),
                _ => Origins::default(),
            },
            Expr::Move(_, inner) => self.origin_of(inner),
            Expr::Borrow(token, inner) => {
                let mut origins = self.origin_of(inner);
                if let Some(loan) = self.loan_on_root(inner, token) {
                    origins.loans.push(loan);
                }
                origins
            }
            Expr::Field(_, base) | Expr::Index(_, base, _) => {
                match self.node_types.get(&key).cloned() {
                    Some(typ) if !self.carries_view(&typ) => Origins::default(),
                    _ => self.origin_of(base),
                }
            }
            Expr::Construct { fields, .. } => {
                let mut origins = Origins::default();
                for (_, value) in fields {
                    let more = self.origin_of(value);
                    origins.extend(more);
                }
                origins
            }
            Expr::ArrayLiteral(_, items) => {
                let mut origins = Origins::default();
                for item in items {
                    let more = self.origin_of(item);
                    origins.extend(more);
                }
                origins
            }
            Expr::ArrayRepeat(_, item, _) => self.origin_of(item),
            Expr::Call { token, args, .. } => {
                if !matches!(token.text.as_str(), "Box" | "Some" | "Ok" | "Err") {
                    match self.node_types.get(&key).cloned() {
                        Some(typ) if self.carries_view(&typ) => {}
                        _ => return Origins::default(),
                    }
                }
                let mut origins = Origins::default();
                for arg in args {
                    let more = self.origin_of(arg);
                    origins.extend(more);
                }
                origins
            }
            Expr::Method(token, receiver, args) => {
                match self.node_types.get(&key).cloned() {
                    Some(typ) if self.carries_view(&typ) => {}
                    _ => return Origins::default(),
                }
                let receiver_type = self.receiver_types.get(&key).cloned();
                let Some(receiver_type) = receiver_type else {
                    // A static method: only the arguments can be borrowed from.
                    let mut origins = Origins::default();
                    for arg in args {
                        let more = self.origin_of(arg);
                        origins.extend(more);
                    }
                    return origins;
                };
                let plain = receiver_type.trim_start_matches('&');
                if is_ptr(plain) {
                    return Origins::default();
                }
                // Built-in getters copy an element out; they do not point into the container.
                if (is_list(plain) && matches!(token.text.as_str(), "get" | "pop" | "remove"))
                    || (is_box(plain) && token.text == "get")
                    || crate::sums::is_sum(plain)
                {
                    return self.origin_of(receiver);
                }
                // Lifetime elision: the result may borrow from the receiver and
                // from every argument.
                let mut origins = self.origin_of(receiver);
                if let Some(loan) = self.loan_on_root(receiver, token) {
                    origins.loans.push(loan);
                }
                for arg in args {
                    let more = self.origin_of(arg);
                    origins.extend(more);
                }
                origins
            }
            Expr::Try(_, inner) => self.origin_of(inner),
            Expr::GenericCall(_, _, args) => {
                let mut origins = Origins::default();
                for arg in args {
                    let more = self.origin_of(arg);
                    origins.extend(more);
                }
                origins
            }
            _ => Origins::default(),
        }
    }

    // ----- recording ----------------------------------------------------------

    pub fn note_use(&mut self, cname: &str, token: &Token) {
        if let Some(bc) = self.bc.as_mut() {
            bc.use_var(cname, token.line);
        }
    }

    pub fn note_define(&mut self, cname: &str, name: &str) {
        if let Some(bc) = self.bc.as_mut() {
            bc.define(cname, name);
        }
    }

    pub fn note_flow(&mut self, target: &str, origins: Origins) {
        if let Some(bc) = self.bc.as_mut() {
            bc.flow(target, origins);
        }
    }

    /// The place `target` is changed in place (a mut method, a list or Box
    /// setter, or an assignment to it); the views in `args` flow into it.
    /// Arguments stay borrowed for the whole call, so an argument that
    /// borrows the changed place is an error.
    pub fn note_change(&mut self, target: &Expr, args: &[Expr], token: &Token) {
        if self.bc.is_none() {
            return;
        }
        let Some(((typ, _, cname), path)) = self.place_path(target) else { return };
        let held: Vec<Origins> = args.iter().map(|arg| self.origin_of(arg)).collect();
        // `&x` itself cannot be stored, only the views inside x.
        let stored: Vec<Origins> = args
            .iter()
            .map(|arg| match arg {
                Expr::Borrow(_, inner) => self.origin_of(inner),
                other => self.origin_of(other),
            })
            .collect();
        // Views can only be stored into a place whose type can hold them.
        let can_store = match self.place_type(target) {
            Some(place) => self.carries_view(&place),
            None => true,
        };
        let owner = self.is_owner(&typ);
        let bc = self.bc.as_mut().unwrap();
        let temps: Vec<String> = held.into_iter().filter(|o| !o.is_empty()).map(|o| bc.hold(o)).collect();
        if owner {
            bc.event(EventKind::Change, &path, token);
        }
        for temp in &temps {
            bc.release(temp, token.line);
        }
        if can_store {
            for origin in stored {
                bc.flow(&cname, origin);
            }
        }
    }

    pub fn note_move(&mut self, cname: &str, token: &Token) {
        if let Some(bc) = self.bc.as_mut() {
            bc.event(EventKind::Move, cname, token);
        }
    }

    pub fn note_return(&mut self, value: &Expr) {
        if self.bc.is_none() {
            return;
        }
        let origins = self.origin_of(value);
        self.bc.as_mut().unwrap().escape(origins);
    }

    /// The scope's owned locals are dropped, innermost declaration first.
    pub fn note_scope_end(&mut self, scope: &OrderedMap<Binding>) {
        if self.bc.is_none() {
            return;
        }
        let bindings: Vec<Binding> = scope.values().cloned().collect();
        for (typ, _, cname) in bindings.iter().rev() {
            if cname == "(*esh_self)" || self.moved.contains(cname) || !self.is_owner(typ) {
                continue;
            }
            let token = self.decl_tokens.get(cname).cloned();
            let Some(token) = token else { continue };
            let reads_views = self.carries_view(typ) && self.has_user_drop(typ);
            let bc = self.bc.as_mut().unwrap();
            bc.event(EventKind::Drop, cname, &token);
            if reads_views {
                bc.use_var(cname, token.line);
            }
        }
    }
}
