//! Syntax tree. Types stay as source text (`List<i64>`, `[u8;4]`, `&Shape`)
//! until the compiler resolves them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use crate::lexer::Token;

#[derive(Debug, Clone)]
pub enum Expr {
    Int(Token),
    Float(Token),
    Str(Token),
    FStr(Token),
    Bool(Token),
    Name(Token),
    /// `-x`, `!x`, `~x`; the token is the operator.
    Unary(Token, Box<Expr>),
    Move(Token, Box<Expr>),
    Borrow(Token, Box<Expr>),
    /// `[value; count]`
    ArrayRepeat(Token, Box<Expr>, Token),
    ArrayLiteral(Token, Vec<Expr>),
    /// `alloc<T>(...)`, `null<T>()`, `size_of<T>()`, ...
    GenericCall(Token, String, Vec<Expr>),
    /// `List<T>()`
    ListNew(Token, String),
    /// `Name<T>` used as a value (only valid before `.static_method()`).
    TypeRef(Token, String),
    Call { token: Token, args: Vec<Expr>, type_args: Option<Vec<String>> },
    Construct { token: Token, fields: Vec<(Token, Expr)>, type_args: Option<Vec<String>> },
    /// `receiver.member(args)`; the token is the member name.
    Method(Token, Box<Expr>, Vec<Expr>),
    Field(Token, Box<Expr>),
    /// `base[index]`; the token is the `[`.
    Index(Token, Box<Expr>, Box<Expr>),
    /// The token is the operator.
    Binary(Token, Box<Expr>, Box<Expr>),
    /// `value?`: unwrap an Option or Result or return early; the token is `?`.
    Try(Token, Box<Expr>),
}

impl Expr {
    pub fn token(&self) -> &Token {
        match self {
            Expr::Int(t) | Expr::Float(t) | Expr::Str(t) | Expr::FStr(t) | Expr::Bool(t) | Expr::Name(t) => t,
            Expr::Unary(t, _) | Expr::Move(t, _) | Expr::Borrow(t, _) => t,
            Expr::ArrayRepeat(t, _, _) | Expr::ArrayLiteral(t, _) => t,
            Expr::GenericCall(t, _, _) | Expr::ListNew(t, _) | Expr::TypeRef(t, _) => t,
            Expr::Call { token, .. } | Expr::Construct { token, .. } => token,
            Expr::Method(t, _, _) | Expr::Field(t, _) | Expr::Index(t, _, _) | Expr::Binary(t, _, _) => t,
            Expr::Try(t, _) => t,
        }
    }

    /// The node kind as the compiler's rules refer to it.
    pub fn kind(&self) -> &'static str {
        match self {
            Expr::Int(_) => "int",
            Expr::Float(_) => "float",
            Expr::Str(_) => "string",
            Expr::FStr(_) => "fstring",
            Expr::Bool(_) => "bool",
            Expr::Name(_) => "name",
            Expr::Unary(..) => "unary",
            Expr::Move(..) => "move",
            Expr::Borrow(..) => "borrow",
            Expr::ArrayRepeat(..) => "array_repeat",
            Expr::ArrayLiteral(..) => "array_literal",
            Expr::GenericCall(..) => "generic_call",
            Expr::ListNew(..) => "list_new",
            Expr::TypeRef(..) => "type_ref",
            Expr::Call { .. } => "call",
            Expr::Construct { .. } => "construct",
            Expr::Method(..) => "method",
            Expr::Field(..) => "field",
            Expr::Index(..) => "index",
            Expr::Binary(..) => "binary",
            Expr::Try(..) => "try",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatchArm {
    /// `Kind` in `Kind.Variant`; None for `Some(x)`, `None`, `Ok(v)`, `Err(e)`.
    pub enum_name: Option<Token>,
    pub variant: Token,
    /// The name bound to the payload in `Some(x)`, `Ok(v)`, `Err(e)`.
    pub binding: Option<Token>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let { token: Token, name: Token, mutable: bool, annotation: Option<String>, value: Expr },
    Return { token: Token, value: Option<Expr> },
    Unsafe { token: Token, body: Vec<Stmt> },
    While { token: Token, condition: Expr, body: Vec<Stmt> },
    For { token: Token, name: Token, start: Expr, stop: Expr, body: Vec<Stmt> },
    Break(Token),
    Continue(Token),
    If { token: Token, condition: Expr, yes: Vec<Stmt>, no: Vec<Stmt> },
    Match { token: Token, value: Expr, arms: Vec<MatchArm> },
    Assign { token: Token, target: Expr, value: Expr },
    /// `assert condition` or `assert condition, message`; `text` is the condition's source.
    Assert { token: Token, condition: Expr, message: Option<Expr>, text: String },
    /// `with service = provider { body }`: use `provider` for the service inside body.
    With { token: Token, service: Token, provider: Expr, body: Vec<Stmt> },
    Expr { token: Token, value: Expr },
}

impl Stmt {
    pub fn token(&self) -> &Token {
        match self {
            Stmt::Let { token, .. } | Stmt::Return { token, .. } | Stmt::Unsafe { token, .. } => token,
            Stmt::While { token, .. } | Stmt::For { token, .. } | Stmt::If { token, .. } => token,
            Stmt::Match { token, .. } | Stmt::Assign { token, .. } | Stmt::Expr { token, .. } => token,
            Stmt::Assert { token, .. } | Stmt::With { token, .. } => token,
            Stmt::Break(token) | Stmt::Continue(token) => token,
        }
    }
}

/// `service name: Interface default Provider`: a replaceable implementation of
/// an interface. `Provider` is a struct with no fields that implements it.
#[derive(Debug)]
pub struct ServiceDecl {
    pub name: Token,
    pub interface: String,
    pub default: String,
}

/// A `test "name" { ... }` block (`cases N` makes it a property test). The body
/// is a function with no parameters whose name no program can write.
#[derive(Debug)]
pub struct TestDecl {
    pub name: String,
    pub cases: i64,
    pub func: Rc<FuncDecl>,
}

pub type TypeParams = Vec<(Token, Option<Token>)>;

#[derive(Debug)]
pub struct FuncDecl {
    pub name: Token,
    pub params: Vec<(Token, String)>,
    pub result: String,
    pub body: Option<Vec<Stmt>>,
    pub export: bool,
    pub extern_symbol: Option<String>,
    pub is_static: bool,
    pub is_mut: bool,
    pub private: bool,
    pub type_params: TypeParams,
    /// Services the function may use (`uses clock, files`).
    pub uses: Vec<Token>,
}

#[derive(Debug)]
pub struct StructDecl {
    pub name: Token,
    pub fields: Vec<(Token, String, bool)>,
    pub methods: Vec<Rc<FuncDecl>>,
    pub implements: Vec<Token>,
    pub packed: bool,
    pub type_params: TypeParams,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImportKind {
    File,
    Wildcard,
    Single,
}

#[derive(Debug)]
pub struct Const {
    pub name: Token,
    pub typ: String,
    pub value: Expr,
}

#[derive(Debug)]
pub struct EnumDecl {
    pub name: Token,
    pub variants: Vec<Token>,
}

#[derive(Debug, Default)]
pub struct Module {
    pub path: Option<PathBuf>,
    pub package: String,
    pub package_token: Option<Token>,
    pub imports: Vec<(ImportKind, Token, String)>,
    pub structs: Vec<Rc<StructDecl>>,
    pub enums: Vec<EnumDecl>,
    pub interfaces: Vec<Rc<StructDecl>>,
    pub functions: Vec<Rc<FuncDecl>>,
    pub consts: Vec<Rc<Const>>,
    pub links: Vec<String>,
    /// `test "name" { ... }` blocks, compiled only by `esh test`.
    pub tests: Vec<Rc<TestDecl>>,
    pub services: Vec<Rc<ServiceDecl>>,
    /// Simple name -> qualified candidates visible in this module.
    pub vis_types: RefCell<HashMap<String, Vec<String>>>,
    pub vis_values: RefCell<HashMap<String, Vec<String>>>,
}
