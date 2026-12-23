//! Moves inside control flow.
//!
//! Every owned local is, at each point of a function, either live, moved on
//! every path that reaches the point ("moved"), or moved on some of them
//! ("maybe moved"). Branches start from the same state and merge where they
//! rejoin; a path that leaves with return, break, or continue does not rejoin.
//! Using a moved or maybe-moved value is an error. A maybe-moved value is
//! dropped through a runtime drop flag (`esh_vN_live`), so it is freed exactly
//! once on every path.
//!
//! Loops: a value declared outside a loop must be in the same state when the
//! next iteration starts, so moving it is only allowed on a path that leaves
//! the loop.

use std::collections::{HashMap, HashSet};

use crate::compiler::*;
use crate::error::{CResult, CompileError};
use crate::lexer::Token;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MoveState {
    pub moved: HashSet<String>,
    pub maybe: HashSet<String>,
}

impl MoveState {
    fn touched(&self) -> HashSet<&String> {
        self.moved.iter().chain(self.maybe.iter()).collect()
    }
}

/// Merge the states of paths that rejoin.
pub fn merge(states: &[MoveState]) -> MoveState {
    let Some(first) = states.first() else { return MoveState::default() };
    let moved: HashSet<String> =
        first.moved.iter().filter(|name| states.iter().all(|s| s.moved.contains(*name))).cloned().collect();
    let maybe: HashSet<String> = states
        .iter()
        .flat_map(|s| s.touched())
        .filter(|name| !moved.contains(*name))
        .cloned()
        .collect();
    MoveState { moved, maybe }
}

#[derive(Debug)]
pub struct LoopFrame {
    /// Owned locals visible when the loop started.
    pub outer: HashSet<String>,
    pub entry: MoveState,
    pub breaks: Vec<MoveState>,
}

#[derive(Debug, Default)]
pub struct MoveTracker {
    pub maybe: HashSet<String>,
    pub tokens: HashMap<String, Token>,
    pub loops: Vec<LoopFrame>,
    /// Whether the block just compiled can fall through to what follows.
    pub diverged: bool,
}

pub fn flag_name(cname: &str) -> String {
    format!("{}_live", cname)
}

impl Compiler {
    pub fn move_state(&self) -> MoveState {
        MoveState { moved: self.moved.clone(), maybe: self.moves.maybe.clone() }
    }

    pub fn set_move_state(&mut self, state: MoveState) {
        self.moved = state.moved;
        self.moves.maybe = state.maybe;
    }

    pub fn record_move(&mut self, cname: &str, token: &Token) {
        self.moved.insert(cname.to_string());
        self.moves.maybe.remove(cname);
        self.moves.tokens.insert(cname.to_string(), token.clone());
        // The flag matters only when the value might be dropped later.
        self.prelude.push(format!("{} = false;", flag_name(cname)));
    }

    /// A moved local was given a new value: it is live on every path again.
    pub fn revive(&mut self, cname: &str) {
        self.moved.remove(cname);
        self.moves.maybe.remove(cname);
    }

    /// Start a loop: remember which values exist outside it.
    pub fn enter_loop(&mut self) {
        let outer: HashSet<String> = self.scopes.iter().flat_map(|s| s.values().map(|b| b.2.clone())).collect();
        let entry = self.move_state();
        self.moves.loops.push(LoopFrame { outer, entry, breaks: Vec::new() });
    }

    /// The state at the start of the next iteration must match the loop's entry.
    pub fn check_back_edge(&self) -> CResult<()> {
        let Some(frame) = self.moves.loops.last() else { return Ok(()) };
        let state = self.move_state();
        let before = frame.entry.touched();
        for name in state.touched() {
            if frame.outer.contains(name) && !before.contains(name) {
                let token = self.moves.tokens.get(name).cloned().unwrap_or_else(Token::eof);
                let shown = self.source_name(name);
                return Err(CompileError::new(
                    token,
                    format!(
                        "{} is moved inside a loop, so the next iteration could use it after the move; \
                         move it only on a path that leaves the loop (break or return)",
                        repr(&shown)
                    ),
                ));
            }
        }
        Ok(())
    }

    pub fn note_break(&mut self) {
        let state = self.move_state();
        if let Some(frame) = self.moves.loops.last_mut() {
            frame.breaks.push(state);
        }
    }

    /// Finish a loop: afterwards, the state is that of the paths that left it.
    pub fn exit_loop(&mut self, fallthrough: MoveState) {
        let frame = self.moves.loops.pop().expect("loop frame");
        let mut states = vec![fallthrough];
        states.extend(frame.breaks);
        let merged = merge(&states);
        self.set_move_state(merged);
    }

    fn source_name(&self, cname: &str) -> String {
        for scope in self.scopes.iter().rev() {
            for (name, binding) in scope.iter() {
                if binding.2 == cname {
                    return name.clone();
                }
            }
        }
        cname.to_string()
    }

    /// Drop code for one binding given the current move state.
    pub fn guarded_drop(&mut self, typ: &str, cname: &str) -> Option<String> {
        if self.moved.contains(cname) {
            return None;
        }
        let code = self.drop_code(typ, cname)?;
        if self.moves.maybe.contains(cname) {
            return Some(format!("if ({}) {{ {} }}", flag_name(cname), code));
        }
        Some(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(moved: &[&str], maybe: &[&str]) -> MoveState {
        MoveState { moved: moved.iter().map(|s| s.to_string()).collect(), maybe: maybe.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn merging_paths() {
        assert_eq!(merge(&[state(&["a"], &[]), state(&["a"], &[])]), state(&["a"], &[]));
        assert_eq!(merge(&[state(&["a"], &[]), state(&[], &[])]), state(&[], &["a"]));
        assert_eq!(merge(&[state(&["a", "b"], &[]), state(&["b"], &["c"])]), state(&["b"], &["a", "c"]));
    }
}
