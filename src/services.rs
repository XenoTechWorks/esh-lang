//! Services: replaceable implementations of an interface.
//!
//! ```text
//!     service clock: Clock default SystemClock
//!
//!     func elapsed(start: i64) -> i64 uses clock {
//!         return clock.now_ms() - start
//!     }
//!
//!     test "elapsed" {
//!         let fake = FixedClock(at: 500)
//!         with clock = &fake { assert elapsed(100) == 400 }
//!     }
//! ```
//!
//! A service is a global slot holding a `&Interface`. It starts out as the
//! default provider (a struct with no fields). `with` puts another provider in
//! the slot for the rest of its block and restores the old one on every way out
//! (the end, `return`, `break`, `continue`, and `?`); the provider stays
//! borrowed for the whole block.
//!
//! Using a service is visible in signatures: a function may name a service, or
//! call a function that uses one, only if it lists it in `uses`, is inside a
//! `with` block for it, or is `main` or a test. Methods that implement an
//! interface cannot use services (calls through the interface would hide it).

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::{ServiceDecl, Stmt};
use crate::compiler::*;
use crate::error::{fail, CResult};
use crate::lexer::Token;

#[derive(Debug)]
pub struct ServiceInfo {
    pub qname: String,
    pub decl: Rc<ServiceDecl>,
    pub module: ModRef,
    /// Resolved on first use: (interface, default provider).
    pub types: Option<(String, String)>,
}

pub type ServiceRef = Rc<RefCell<ServiceInfo>>;

/// Type marker for the hidden binding that restores a service slot.
const RESTORE: &str = "#restore:";

impl Compiler {
    fn slot_name(qname: &str) -> String {
        format!("esh_svc_{}", mangle(qname))
    }

    /// (interface, default provider) of a service, checked once.
    pub fn service_types(&mut self, info: &ServiceRef) -> CResult<(String, String)> {
        if let Some(types) = info.borrow().types.clone() {
            return Ok(types);
        }
        let (decl, module) = {
            let i = info.borrow();
            (i.decl.clone(), i.module.clone())
        };
        let interface = self.resolve_type_in(&decl.name, &decl.interface, &module)?;
        if !self.is_interface(&interface) {
            return fail(&decl.name, format!("a service needs an interface type, found {}", interface));
        }
        let default = self.resolve_type_in(&decl.name, &decl.default, &module)?;
        if !self.is_struct(&default) {
            return fail(&decl.name, format!("the default provider must be a struct, found {}", default));
        }
        let (fields, implements) = {
            let s = self.struct_info(&default);
            let s = s.borrow();
            (s.fields.len(), s.implements.clone())
        };
        if fields != 0 {
            return fail(&decl.name, format!("the default provider {} must have no fields (it is created automatically)", default));
        }
        if !implements.contains(&interface) {
            return fail(&decl.name, format!("{} does not implement {}", default, interface));
        }
        let types = (interface, default);
        info.borrow_mut().types = Some(types.clone());
        Ok(types)
    }

    /// The service named `name` at `token`, if that name is a service.
    pub fn lookup_service(&self, token: &Token, name: &str, module: Option<&ModRef>) -> CResult<Option<ServiceRef>> {
        let Some(qualified) = self.find(false, token, name, module)? else { return Ok(None) };
        Ok(match self.values.get(&qualified) {
            Some(ValueEntry::Service(info)) => Some(info.clone()),
            _ => None,
        })
    }

    /// Whether the code being compiled may use `qname`.
    fn may_use(&self, qname: &str) -> bool {
        match &self.current_uses {
            None => true,
            Some(uses) => uses.iter().any(|u| u == qname) || self.with_stack.iter().any(|w| w == qname),
        }
    }

    /// A service used as a value: `clock.now_ms()`.
    pub fn service_value(&mut self, token: &Token, info: &ServiceRef) -> CResult<Typed> {
        let qname = info.borrow().qname.clone();
        if !self.may_use(&qname) {
            let short = &token.text;
            return fail(
                token,
                format!("this function does not declare that it uses service {s}; add `uses {s}` to its signature", s = short),
            );
        }
        let (interface, _) = self.service_types(info)?;
        Ok((format!("&{}", interface), format!("{}_get()", Self::slot_name(&qname))))
    }

    /// The services a function uses, resolved in its own module.
    pub fn function_uses(&mut self, info: &FRef) -> CResult<Vec<String>> {
        let (decl, module) = {
            let i = info.borrow();
            (i.decl.clone(), i.module.clone())
        };
        let mut uses = Vec::new();
        for name in &decl.uses {
            match self.lookup_service(name, &name.text, Some(&module))? {
                Some(service) => uses.push(service.borrow().qname.clone()),
                None => return fail(name, format!("{} is not a service", repr(&name.text))),
            }
        }
        Ok(uses)
    }

    /// A call to a function that uses services needs them here too.
    pub fn check_call_uses(&mut self, token: &Token, info: &FRef) -> CResult<()> {
        if info.borrow().decl.uses.is_empty() {
            return Ok(());
        }
        let callee_uses = self.function_uses(info)?;
        let names: Vec<String> = info.borrow().decl.uses.iter().map(|t| t.text.clone()).collect();
        for (qname, short) in callee_uses.iter().zip(names) {
            if !self.may_use(qname) {
                return fail(
                    token,
                    format!(
                        "{} uses service {s}; add `uses {s}` to this function, or call it inside `with {s} = ...`",
                        repr(&token.text),
                        s = short
                    ),
                );
            }
        }
        Ok(())
    }

    /// What the function being compiled may use: None means anything (`main`
    /// and tests, which see the default providers).
    pub fn enter_function_uses(&mut self, info: &FRef, unrestricted: bool) -> CResult<()> {
        self.with_stack.clear();
        if unrestricted {
            self.current_uses = None;
            return Ok(());
        }
        let uses = self.function_uses(info)?;
        let (owner, decl) = {
            let i = info.borrow();
            (i.owner.clone(), i.decl.clone())
        };
        if !uses.is_empty() {
            if let Some(owner) = owner {
                let implements = self.struct_info(&owner).borrow().implements.clone();
                for interface in implements {
                    if self.interface_info(&interface).borrow().methods.contains(&decl.name.text) {
                        return fail(
                            &decl.uses[0],
                            format!("{} implements {}, so it cannot use services (callers through the interface would not see it)", decl.name.text, interface),
                        );
                    }
                }
            }
        }
        self.current_uses = Some(uses);
        Ok(())
    }

    /// `with service = provider { body }`.
    pub fn with_stmt(&mut self, node: &Stmt, result: &str) -> CResult<(String, bool)> {
        let Stmt::With { token, service, provider, body } = node else { unreachable!() };
        let Some(info) = self.lookup_service(service, &service.text, None)? else {
            return fail(service, format!("{} is not a service", repr(&service.text)));
        };
        let (interface, _) = self.service_types(&info)?;
        let qname = info.borrow().qname.clone();
        let wanted = format!("&{}", interface);
        let (_, provider_code) = self.expect(provider, &wanted)?;
        let provider_steps = std::mem::take(&mut self.prelude);
        // The provider stays borrowed while the block runs.
        let holder_token = Token::new("name", &format!("with {}", service.text), token.line, token.column, token.source.clone());
        let holder = self.bind(&holder_token, &wanted, false)?;
        let origins = self.origin_of(provider);
        self.note_flow(&holder, origins);
        let slot = Self::slot_name(&qname);
        self.counter += 1;
        let saved = format!("esh_wold{}", self.counter);
        let dyn_type = self.c_type(&wanted);
        let mut lines = provider_steps;
        lines.extend([
            format!("{} {} = {};", dyn_type, holder, provider_code),
            format!("{{\n{} {} = {}_get();", dyn_type, saved, slot),
            format!("{} = {};", slot, holder),
        ]);
        // Restored like a drop: at the end and on return, break, continue, `?`.
        self.scope_extras.push((format!("#with {}", self.counter), (format!("{}{}", RESTORE, qname), false, saved)));
        self.with_stack.push(qname);
        let outcome = self.block(body, result, None, None);
        self.with_stack.pop();
        let (code, returns) = outcome?;
        // Held to the end of the block (its last statement).
        let end = body.last().map(|s| s.token().clone()).unwrap_or_else(|| token.clone());
        self.note_use(&holder, &end);
        lines.push(code);
        lines.push("}".into());
        Ok((lines.join("\n"), returns))
    }

    /// Drop code for the hidden restore binding of a `with` block.
    pub fn restore_code(typ: &str, cname: &str) -> Option<String> {
        let qname = typ.strip_prefix(RESTORE)?;
        Some(format!("{} = {};", Self::slot_name(qname), cname))
    }

    /// Slots, accessors, and (in test mode) a reset for every service used.
    /// Returns (declarations, definitions); definitions go after the vtables.
    pub fn service_code(&mut self) -> CResult<(Vec<String>, Vec<String>)> {
        let (mut declarations, mut definitions) = (Vec::new(), Vec::new());
        let mut resets = Vec::new();
        for info in self.services.clone() {
            let (interface, default) = self.service_types(&info)?;
            let qname = info.borrow().qname.clone();
            let slot = Self::slot_name(&qname);
            let dyn_type = self.c_type(&format!("&{}", interface));
            let default_c = self.c_type(&default);
            let vtable = self.vtable_name(&default, &interface);
            declarations.push(format!("static {} {};", dyn_type, slot));
            declarations.push(format!("static {} {}_get(void);", dyn_type, slot));
            definitions.push(format!(
                "static {d} {s}_default;\nstatic {t} {s}_get(void) {{\n    if (!{s}.vt) {s} = ({t}){{ .self = &{s}_default, .vt = &{v} }};\n    return {s};\n}}",
                d = default_c,
                t = dyn_type,
                s = slot,
                v = vtable
            ));
            resets.push(format!("    {}.vt = NULL;", slot));
        }
        if self.test_paths.is_some() {
            definitions.push(format!("static void esh_services_reset(void) {{\n{}\n}}", resets.join("\n")));
        }
        Ok((declarations, definitions))
    }

    /// Register a module's services.
    pub fn register_services(&mut self, module: &ModRef) -> CResult<()> {
        for decl in &module.services {
            let info = Rc::new(RefCell::new(ServiceInfo { qname: String::new(), decl: decl.clone(), module: module.clone(), types: None }));
            let qname = self.declare_value(&decl.name, &module.package, "service", ValueEntry::Service(info.clone()))?;
            info.borrow_mut().qname = qname;
            self.services.push(info);
        }
        Ok(())
    }
}
