//! Errors: compile errors point at a token; other errors are plain messages.

use std::fmt;

use crate::lexer::Token;

#[derive(Debug, Clone)]
pub struct CompileError {
    pub token: Token,
    pub message: String,
}

impl CompileError {
    pub fn new(token: Token, message: impl Into<String>) -> CompileError {
        CompileError { token, message: message.into() }
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Anything that can stop a compile: a diagnostic or an environment problem
/// (missing file, import cycle, ...).
#[derive(Debug)]
pub enum EshError {
    Compile(CompileError),
    Other(String),
}

impl From<CompileError> for EshError {
    fn from(error: CompileError) -> EshError {
        EshError::Compile(error)
    }
}

impl fmt::Display for EshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EshError::Compile(error) => write!(f, "{}", error.message),
            EshError::Other(message) => f.write_str(message),
        }
    }
}

pub type CResult<T> = Result<T, CompileError>;

/// Shorthand for `Err(CompileError::new(token.clone(), message))`.
pub fn fail<T>(token: &Token, message: impl Into<String>) -> CResult<T> {
    Err(CompileError::new(token.clone(), message))
}
