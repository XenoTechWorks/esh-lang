//! Borrow checking for views, in the spirit of Rust's non-lexical lifetimes.
//!
//! A *view* is a value that points into memory owned by someone else: a
//! `str` from `String.as_str()`, a struct or list holding such a `str`, and
//! so on. While compiling a function the compiler records facts:
//!
//! - **loans**: a view of owner `x` was created (`x.as_str()`, `f(&x)`, ...);
//! - **flows**: views flowed into a variable (`let`, assignment, `list.add`,
//!   struct fields, storing into `self`, `return`);
//! - **uses** of variables, **loops**, and the **events** that end a borrow:
//!   moving, changing, or dropping the owner.
//!
//! At the end of the function the facts are solved: a variable holds every
//! loan that can flow into it, and it is live from its definition to its last
//! use (through the end of a loop when it is used across iterations). An event
//! on owner `x` is an error when a variable holding a loan of `x` is still
//! live afterwards. Values that leave the function (`return`, `self`) stay
//! live forever, so they can never hold a loan of a local.

use std::collections::HashMap;

use crate::error::{CResult, CompileError};
use crate::lexer::Token;

/// A borrow of `owner` (a variable's C name) created at `pos`.
#[derive(Clone, Debug)]
pub struct Loan {
    pub owner: String,
    pub token: Token,
    pub pos: usize,
}

/// Where the views in a value come from: direct loans, plus everything the
/// listed variables may hold.
#[derive(Clone, Debug, Default)]
pub struct Origins {
    pub loans: Vec<Loan>,
    pub vars: Vec<String>,
}

impl Origins {
    pub fn var(cname: &str) -> Origins {
        Origins { loans: Vec::new(), vars: vec![cname.to_string()] }
    }
    pub fn is_empty(&self) -> bool {
        self.loans.is_empty() && self.vars.is_empty()
    }
    pub fn extend(&mut self, other: Origins) {
        self.loans.extend(other.loans);
        self.vars.extend(other.vars);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    Change,
    Move,
    Drop,
}

#[derive(Debug)]
struct Event {
    kind: EventKind,
    owner: String,
    pos: usize,
    token: Token,
}

#[derive(Clone, Copy, PartialEq)]
enum Forever {
    Returned,
    SelfValue,
}

#[derive(Default)]
pub struct BorrowState {
    pos: usize,
    names: HashMap<String, String>,
    defs: HashMap<String, usize>,
    uses: HashMap<String, Vec<(usize, usize)>>,
    flows: Vec<(String, Origins)>,
    events: Vec<Event>,
    loops: Vec<(usize, usize)>,
    forever: HashMap<String, Forever>,
    temps: usize,
}

impl BorrowState {
    pub fn new() -> BorrowState {
        BorrowState::default()
    }

    /// Advance and return the program position.
    pub fn tick(&mut self) -> usize {
        self.pos += 1;
        self.pos
    }

    pub fn define(&mut self, cname: &str, name: &str) {
        let pos = self.tick();
        self.defs.entry(cname.to_string()).or_insert(pos);
        self.names.entry(cname.to_string()).or_insert_with(|| name.to_string());
    }

    /// `self` in a method: borrowed from the caller, so it outlives the call.
    pub fn define_self(&mut self) {
        self.define("(*esh_self)", "self");
        self.forever.insert("(*esh_self)".into(), Forever::SelfValue);
    }

    pub fn use_var(&mut self, cname: &str, line: usize) {
        let pos = self.tick();
        self.uses.entry(cname.to_string()).or_default().push((pos, line));
    }

    pub fn flow(&mut self, target: &str, origins: Origins) {
        if !origins.is_empty() {
            self.flows.push((target.to_string(), origins));
        }
    }

    pub fn event(&mut self, kind: EventKind, owner: &str, token: &Token) {
        let pos = self.tick();
        self.events.push(Event { kind, owner: owner.to_string(), pos, token: token.clone() });
    }

    /// A value that is used later in the same expression (an argument while
    /// its call changes the receiver). Release it with [`release`].
    pub fn hold(&mut self, origins: Origins) -> String {
        self.temps += 1;
        let name = format!("#arg{}", self.temps);
        self.define(&name, "an argument");
        self.flow(&name, origins);
        name
    }

    pub fn release(&mut self, temp: &str, line: usize) {
        self.use_var(temp, line);
    }

    /// A returned value: it must not borrow anything this function owns.
    pub fn escape(&mut self, origins: Origins) {
        self.temps += 1;
        let name = format!("#ret{}", self.temps);
        self.define(&name, "the returned value");
        self.forever.insert(name.clone(), Forever::Returned);
        self.flow(&name, origins);
    }

    pub fn begin_loop(&mut self) -> usize {
        self.tick()
    }

    pub fn end_loop(&mut self, start: usize) {
        let end = self.tick();
        self.loops.push((start, end));
    }

    /// Source name of a variable or place path (`esh_v3.items` -> `list.items`).
    fn name(&self, path: &str) -> String {
        let (root, rest) = split_root(path);
        let base = self.names.get(root).cloned().unwrap_or_else(|| root.to_string());
        format!("{}{}", base, rest)
    }

    /// Solve the facts and report the first conflict in program order.
    pub fn check(&self) -> CResult<()> {
        // Loans each variable may hold (least fixed point of the flows).
        let mut holds: HashMap<&str, Vec<&Loan>> = HashMap::new();
        loop {
            let mut changed = false;
            for (target, origins) in &self.flows {
                let mut incoming: Vec<&Loan> = origins.loans.iter().collect();
                for var in &origins.vars {
                    if let Some(loans) = holds.get(var.as_str()) {
                        incoming.extend(loans.iter().copied());
                    }
                }
                let entry = holds.entry(target.as_str()).or_default();
                for loan in incoming {
                    if !entry.iter().any(|l| l.owner == loan.owner && l.pos == loan.pos) {
                        entry.push(loan);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // Liveness: the last use, extended to the end of every loop that a
        // variable defined outside of it is used in.
        let mut last_use: HashMap<&str, usize> = HashMap::new();
        for var in holds.keys() {
            let def = self.defs.get(*var).copied().unwrap_or(0);
            let uses = self.uses.get(*var).map(Vec::as_slice).unwrap_or(&[]);
            let mut last = uses.iter().map(|(pos, _)| *pos).max().unwrap_or(def);
            if self.forever.contains_key(*var) {
                last = usize::MAX;
            }
            for &(start, end) in &self.loops {
                if def < start && uses.iter().any(|(pos, _)| (start..=end).contains(pos)) {
                    last = last.max(end);
                }
            }
            last_use.insert(var, last);
        }
        let mut events: Vec<&Event> = self.events.iter().collect();
        events.sort_by_key(|e| e.pos);
        for event in events {
            for (var, loans) in &holds {
                let def = self.defs.get(*var).copied().unwrap_or(0);
                let last = last_use[var];
                if last <= event.pos {
                    continue;
                }
                for loan in loans.iter().filter(|l| overlaps(&l.owner, &event.owner)) {
                    let reaches = loan.pos < event.pos
                        || self.loops.iter().any(|&(start, end)| {
                            def < start && (start..=end).contains(&event.pos) && (start..=end).contains(&loan.pos)
                        });
                    if reaches {
                        return Err(self.conflict(event, var, loan));
                    }
                }
            }
        }
        Ok(())
    }

    fn conflict(&self, event: &Event, holder: &str, loan: &Loan) -> CompileError {
        let owner = self.name(&event.owner);
        let later = self
            .uses
            .get(holder)
            .and_then(|uses| uses.iter().filter(|(pos, _)| *pos > event.pos).map(|(_, line)| *line).next());
        let still_used = match later {
            Some(line) => format!("is still used at line {}", line),
            None => "is still used in a later loop iteration".to_string(),
        };
        let borrowed = format!("borrowed at line {}", loan.token.line);
        match (event.kind, self.forever.get(holder)) {
            (EventKind::Drop, Some(Forever::Returned)) => CompileError::new(
                loan.token.clone(),
                format!("cannot return a borrow of {}: it is dropped when the function returns", quote(&owner)),
            ),
            (EventKind::Drop, Some(Forever::SelfValue)) => CompileError::new(
                loan.token.clone(),
                format!("cannot store a borrow of {} in self: it is dropped when the method returns", quote(&owner)),
            ),
            (EventKind::Drop, None) => CompileError::new(
                loan.token.clone(),
                format!(
                    "{} does not live long enough: it is dropped at the end of the block where it is declared (line {}), but the borrow from line {} {}",
                    quote(&owner),
                    event.token.line,
                    loan.token.line,
                    still_used
                ),
            ),
            (kind, forever) => {
                let verb = if kind == EventKind::Move { "move" } else { "change" };
                let holder = match forever {
                    Some(Forever::Returned) => "the returned value".to_string(),
                    Some(Forever::SelfValue) => "self".to_string(),
                    None => self.name(holder),
                };
                let detail = if forever.is_some() {
                    format!("{} holds a borrow of it ({})", holder, borrowed)
                } else if holder.starts_with("an argument") {
                    format!("an argument of this call borrows it ({})", borrowed)
                } else {
                    format!("{} borrows it ({}) and {}", quote(&holder), borrowed, still_used)
                };
                CompileError::new(event.token.clone(), format!("cannot {} {} while it is borrowed: {}", verb, quote(&owner), detail))
            }
        }
    }
}

/// Split `esh_v3.a.b` into (`esh_v3`, `.a.b`); `(*esh_self).a` into (`(*esh_self)`, `.a`).
fn split_root(path: &str) -> (&str, &str) {
    let start = if path.starts_with('(') { path.find(')').map(|i| i + 1).unwrap_or(0) } else { 0 };
    match path[start..].find('.') {
        Some(dot) => path.split_at(start + dot),
        None => (path, ""),
    }
}

/// Two places overlap when one is the other or contains it.
fn overlaps(a: &str, b: &str) -> bool {
    let contains = |outer: &str, inner: &str| inner.len() > outer.len() && inner.starts_with(outer) && inner.as_bytes()[outer.len()] == b'.';
    a == b || contains(a, b) || contains(b, a)
}

fn quote(name: &str) -> String {
    if name.starts_with("#value") {
        // A temporary kept so a method could be called on it (`f().as_str()`).
        return "the temporary value".to_string();
    }
    format!("'{}'", name)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(split_root("esh_v3.a.b"), ("esh_v3", ".a.b"));
        assert_eq!(split_root("(*esh_self).buf"), ("(*esh_self)", ".buf"));
        assert_eq!(split_root("esh_v3"), ("esh_v3", ""));
        assert!(overlaps("esh_v1", "esh_v1.a"));
        assert!(overlaps("esh_v1.a.b", "esh_v1.a"));
        assert!(!overlaps("esh_v1.a", "esh_v1.ab"));
        assert!(!overlaps("esh_v1.a", "esh_v1.b"));
        assert!(!overlaps("esh_v1", "esh_v10"));
    }

    fn token(line: usize) -> Token {
        Token::new("name", "x", line, 1, None)
    }

    #[test]
    fn last_use_ends_a_borrow() {
        let mut facts = BorrowState::new();
        facts.define("s", "s");
        facts.define("v", "v");
        let pos = facts.tick();
        facts.flow("v", Origins { loans: vec![Loan { owner: "s".into(), token: token(2), pos }], vars: vec![] });
        facts.use_var("v", 3);
        facts.event(EventKind::Change, "s", &token(4));
        assert!(facts.check().is_ok());
        facts.use_var("v", 5);
        assert!(facts.check().unwrap_err().message.contains("cannot change 's'"));
    }
}
