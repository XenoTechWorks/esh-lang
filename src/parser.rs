//! Recursive-descent parser producing `ast::Module`.

use std::rc::Rc;

use crate::ast::*;
use crate::error::{fail, CResult, CompileError};
use crate::lexer::{decode_string, parse_int, scalars_to_string, Token};

pub const GENERIC_BUILTINS: &[&str] = &["alloc", "null", "from_address", "size_of", "align_of"];
const UNARY: i32 = 12;

fn precedence(kind: &str) -> i32 {
    match kind {
        "??" => 1,
        "||" => 2,
        "&&" => 3,
        "==" | "!=" => 4,
        "<" | ">" | "<=" | ">=" => 5,
        "|" => 6,
        "^" => 7,
        "&" => 8,
        "<<" | ">>" => 9,
        "+" | "-" => 10,
        "*" | "/" | "%" => 11,
        _ => -1,
    }
}

fn is_c_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Decode a plain string literal used as a path or name (not program text).
fn literal_text(token: &Token) -> Option<String> {
    decode_string(&token.text).and_then(|scalars| scalars_to_string(&scalars))
}

pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    undo: Vec<(usize, Token)>,
    last_type_params: TypeParams,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Parser {
        Parser { tokens, pos: 0, undo: Vec::new(), last_type_params: Vec::new() }
    }

    pub fn current(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek_kind(&self, offset: usize) -> &str {
        let index = (self.pos + offset).min(self.tokens.len() - 1);
        &self.tokens[index].kind
    }

    fn take(&mut self) -> Token {
        let token = self.tokens[self.pos].clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        token
    }

    fn expect(&mut self, kind: &str) -> CResult<Token> {
        let token = self.current().clone();
        if token.kind != kind {
            return fail(&token, format!("expected '{}', found '{}'", kind, token.text));
        }
        Ok(self.take())
    }

    fn accept(&mut self, kind: &str) -> Option<Token> {
        if self.current().kind == kind {
            Some(self.take())
        } else {
            None
        }
    }

    fn newlines(&mut self) {
        while self.accept("newline").is_some() {}
    }

    fn end(&mut self) -> CResult<()> {
        if self.accept(";").is_some() {
            self.newlines();
        } else if matches!(self.current().kind.as_str(), "newline" | "}" | "eof") {
            self.newlines();
        } else {
            return fail(self.current(), "expected newline or semicolon");
        }
        Ok(())
    }

    /// `List<Ptr<i64>>` lexes its closing brackets as one `>>` token.
    fn close_angle(&mut self) -> CResult<()> {
        let token = self.current().clone();
        if token.kind == ">>" {
            self.undo.push((self.pos, token.clone()));
            self.tokens[self.pos] = Token::new(">", ">", token.line, token.column + 1, token.source.clone());
            return Ok(());
        }
        self.expect(">")?;
        Ok(())
    }

    fn type_ref(&mut self) -> CResult<String> {
        let borrowed = self.accept("&").is_some();
        let result = if self.accept("[").is_some() {
            let inner = self.type_ref()?;
            self.expect(";")?;
            let count_token = self.expect("int")?;
            let count = parse_int(&count_token)?;
            self.expect("]")?;
            format!("[{};{}]", inner, count)
        } else {
            let mut result = self.expect("name")?.text;
            if self.accept("<").is_some() {
                let mut arguments = vec![self.type_ref()?];
                while self.accept(",").is_some() {
                    arguments.push(self.type_ref()?);
                }
                self.close_angle()?;
                result = format!("{}<{}>", result, arguments.join(","));
            }
            result
        };
        Ok(if borrowed { format!("&{}", result) } else { result })
    }

    fn type_params(&mut self) -> CResult<TypeParams> {
        let mut params = Vec::new();
        if self.accept("<").is_some() {
            loop {
                let name = self.expect("name")?;
                let bound = if self.accept(":").is_some() { Some(self.expect("name")?) } else { None };
                params.push((name, bound));
                if self.accept(",").is_none() {
                    break;
                }
            }
            self.close_angle()?;
        }
        Ok(params)
    }

    /// Speculatively parse `<T, U>` before `(` or `.`; restore on failure.
    fn try_type_args(&mut self) -> Option<Vec<String>> {
        let (start, undo_length) = (self.pos, self.undo.len());
        let attempt = (|| -> CResult<Vec<String>> {
            self.expect("<")?;
            let mut arguments = vec![self.type_ref()?];
            while self.accept(",").is_some() {
                arguments.push(self.type_ref()?);
            }
            self.close_angle()?;
            if !matches!(self.current().kind.as_str(), "(" | ".") {
                return fail(self.current(), "not type arguments");
            }
            Ok(arguments)
        })();
        match attempt {
            Ok(arguments) => Some(arguments),
            Err(_) => {
                while self.undo.len() > undo_length {
                    let (position, token) = self.undo.pop().unwrap();
                    self.tokens[position] = token;
                }
                self.pos = start;
                None
            }
        }
    }

    fn dotted(&mut self) -> CResult<String> {
        let mut parts = vec![self.expect("name")?.text];
        while self.accept(".").is_some() {
            parts.push(self.expect("name")?.text);
        }
        Ok(parts.join("."))
    }

    pub fn program(&mut self) -> CResult<Module> {
        let mut module = Module::default();
        self.newlines();
        if self.current().kind == "package" {
            module.package_token = Some(self.take());
            module.package = self.dotted()?;
            self.end()?;
        }
        while self.current().kind == "import" || self.at_link() {
            if self.at_link() {
                self.link(&mut module)?;
                continue;
            }
            let token = self.take();
            if self.current().kind == "string" {
                let text = self.take();
                match literal_text(&text) {
                    Some(path) => module.imports.push((ImportKind::File, token, path)),
                    None => return fail(&text, "invalid import path"),
                }
            } else {
                let mut parts = vec![self.expect("name")?.text];
                let mut wildcard = false;
                while self.accept(".").is_some() {
                    if self.accept("*").is_some() {
                        wildcard = true;
                        break;
                    }
                    parts.push(self.expect("name")?.text);
                }
                let kind = if wildcard { ImportKind::Wildcard } else { ImportKind::Single };
                module.imports.push((kind, token, parts.join(".")));
            }
            self.end()?;
        }
        while self.current().kind != "eof" {
            let token = self.current().clone();
            if token.kind == "package" || token.kind == "import" {
                return fail(&token, format!("{} must appear at the top of the file", token.text));
            }
            if token.kind == "name" && token.text == "service" && self.peek_kind(1) == "name" && self.peek_kind(2) == ":" {
                self.take();
                let name = self.expect("name")?;
                self.expect(":")?;
                let interface = self.type_ref()?;
                let word = self.expect("name")?;
                if word.text != "default" {
                    return fail(&word, "expected default Provider after the service's interface");
                }
                let default = self.type_ref()?;
                self.end()?;
                module.services.push(Rc::new(ServiceDecl { name, interface, default }));
                continue;
            }
            if token.kind == "name" && token.text == "test" && self.peek_kind(1) == "string" {
                let test = self.test_decl()?;
                module.tests.push(Rc::new(test));
                continue;
            }
            if self.accept("const").is_some() {
                let name = self.expect("name")?;
                self.expect(":")?;
                let typ = self.type_ref()?;
                self.expect("=")?;
                let value = self.expression(0)?;
                self.end()?;
                module.consts.push(Rc::new(Const { name, typ, value }));
            } else if token.kind == "struct" || token.kind == "packed" {
                let packed = self.accept("packed").is_some();
                self.expect("struct")?;
                let decl = self.struct_decl(packed)?;
                module.structs.push(Rc::new(decl));
            } else if self.accept("enum").is_some() {
                let name = self.expect("name")?;
                self.newlines();
                self.expect("{")?;
                self.newlines();
                let mut variants = Vec::new();
                while self.current().kind != "}" {
                    variants.push(self.expect("name")?);
                    if self.accept(",").is_some() {
                        self.newlines();
                    } else {
                        self.end()?;
                    }
                }
                self.expect("}")?;
                module.enums.push(EnumDecl { name, variants });
            } else if self.accept("interface").is_some() {
                let name = self.expect("name")?;
                self.newlines();
                self.expect("{")?;
                self.newlines();
                let mut methods = Vec::new();
                while self.current().kind != "}" {
                    self.expect("func")?;
                    let (method, params, result) = self.signature(false)?;
                    methods.push(Rc::new(FuncDecl {
                        name: method, params, result, body: None, export: false, extern_symbol: None,
                        is_static: false, is_mut: false, private: false, type_params: Vec::new(), uses: Vec::new(),
                    }));
                    self.end()?;
                }
                self.expect("}")?;
                module.interfaces.push(Rc::new(StructDecl {
                    name, fields: Vec::new(), methods, implements: Vec::new(), packed: false, type_params: Vec::new(),
                }));
            } else if self.at_link() {
                self.link(&mut module)?;
            } else if self.accept("extern").is_some() {
                let mut symbol = None;
                if self.current().kind == "string" {
                    let symbol_token = self.take();
                    let text = literal_text(&symbol_token).unwrap_or_default();
                    if !is_c_identifier(&text) {
                        return fail(&symbol_token, "extern symbol must be a C identifier");
                    }
                    symbol = Some(text);
                }
                self.expect("func")?;
                let (name, params, result) = self.signature(false)?;
                self.end()?;
                let extern_symbol = Some(symbol.unwrap_or_else(|| name.text.clone()));
                module.functions.push(Rc::new(FuncDecl {
                    name, params, result, body: None, export: false, extern_symbol,
                    is_static: false, is_mut: false, private: false, type_params: Vec::new(), uses: Vec::new(),
                }));
            } else {
                let export = self.accept("export").is_some();
                self.expect("func")?;
                let (name, params, result) = self.signature(true)?;
                let type_params = std::mem::take(&mut self.last_type_params);
                let uses = self.uses()?;
                let body = self.block()?;
                module.functions.push(Rc::new(FuncDecl {
                    name, params, result, body: Some(body), export, extern_symbol: None,
                    is_static: false, is_mut: false, private: false, type_params, uses,
                }));
            }
            self.newlines();
        }
        Ok(module)
    }

    fn at_link(&self) -> bool {
        self.current().kind == "name" && self.current().text == "link" && self.peek_kind(1) == "string"
    }

    fn link(&mut self, module: &mut Module) -> CResult<()> {
        self.take();
        let library_token = self.take();
        let library = literal_text(&library_token).unwrap_or_default();
        let valid = !library.is_empty()
            && library.chars().all(|c| c.is_ascii_alphanumeric() || "_.+-".contains(c));
        if !valid {
            return fail(&library_token, "link expects a library name like \"SDL2\"");
        }
        module.links.push(library);
        self.end()
    }

    fn signature(&mut self, generic: bool) -> CResult<(Token, Vec<(Token, String)>, String)> {
        let name = self.expect("name")?;
        let type_params = self.type_params()?;
        if !type_params.is_empty() && !generic {
            return fail(&name, "generic methods are not supported yet; make the struct generic instead");
        }
        self.last_type_params = type_params;
        self.expect("(")?;
        self.newlines();
        let mut params = Vec::new();
        if self.current().kind != ")" {
            loop {
                let param = self.expect("name")?;
                self.expect(":")?;
                params.push((param, self.type_ref()?));
                self.newlines();
                if self.accept(",").is_none() {
                    break;
                }
                self.newlines();
            }
        }
        self.expect(")")?;
        let result = if self.accept("->").is_some() { self.type_ref()? } else { "void".to_string() };
        Ok((name, params, result))
    }

    fn struct_decl(&mut self, packed: bool) -> CResult<StructDecl> {
        let name = self.expect("name")?;
        let type_params = self.type_params()?;
        let mut implements = Vec::new();
        if self.accept(":").is_some() {
            loop {
                implements.push(self.expect("name")?);
                if self.accept(",").is_none() {
                    break;
                }
            }
        }
        self.newlines();
        self.expect("{")?;
        self.newlines();
        let (mut fields, mut methods) = (Vec::new(), Vec::new());
        while self.current().kind != "}" {
            let private = self.accept("priv").is_some();
            if matches!(self.current().kind.as_str(), "func" | "static" | "mut") {
                let is_static = self.accept("static").is_some();
                let is_mut = self.accept("mut").is_some();
                self.expect("func")?;
                let (method, params, result) = self.signature(false)?;
                let uses = self.uses()?;
                let body = self.block()?;
                methods.push(Rc::new(FuncDecl {
                    name: method, params, result, body: Some(body), export: false, extern_symbol: None,
                    is_static, is_mut, private, type_params: Vec::new(), uses,
                }));
                self.newlines();
                continue;
            }
            let field_name = self.expect("name")?;
            self.expect(":")?;
            fields.push((field_name, self.type_ref()?, private));
            if self.accept(",").is_some() {
                self.newlines();
            } else {
                self.end()?;
            }
        }
        self.expect("}")?;
        Ok(StructDecl { name, fields, methods, implements, packed, type_params })
    }

    /// `uses a, b` after a signature: the services a function may use.
    fn uses(&mut self) -> CResult<Vec<Token>> {
        let mut names = Vec::new();
        if self.current().kind == "name" && self.current().text == "uses" {
            self.take();
            names.push(self.expect("name")?);
            while self.accept(",").is_some() {
                names.push(self.expect("name")?);
            }
        }
        Ok(names)
    }

    /// `test "name" { ... }` or `test "name" cases 200 { ... }`.
    fn test_decl(&mut self) -> CResult<TestDecl> {
        let token = self.take();
        let name_token = self.expect("string")?;
        let name = literal_text(&name_token).unwrap_or_default();
        let mut cases = 0;
        if self.current().kind == "name" && self.current().text == "cases" {
            self.take();
            let count = self.expect("int")?;
            cases = parse_int(&count)? as i64;
            if cases < 1 {
                return fail(&count, "a property test needs at least 1 case");
            }
        }
        let body = self.block()?;
        self.newlines();
        // The function name cannot be written in ESH, so it never clashes.
        let func_name = Token::new(
            "name",
            &format!("#test:{}:{}", token.line, token.column),
            token.line,
            token.column,
            token.source.clone(),
        );
        let func = Rc::new(FuncDecl {
            name: func_name, params: Vec::new(), result: "void".into(), body: Some(body), export: false,
            extern_symbol: None, is_static: false, is_mut: false, private: true, type_params: Vec::new(),
            uses: Vec::new(),
        });
        Ok(TestDecl { name, cases, func })
    }

    /// The source of tokens `start..end`, spaced the way people write it.
    fn source_text(&self, start: usize, end: usize) -> String {
        let mut text = String::new();
        let mut previous = "";
        for token in &self.tokens[start..end] {
            let kind = token.kind.as_str();
            let tight = matches!(kind, "." | "," | ")" | "]" | "?") || (kind == "(" && previous == "name")
                || (kind == "[" && matches!(previous, "name" | ")" | "]"))
                || matches!(previous, "." | "(" | "[" | "!" | "&");
            if !text.is_empty() && !tight {
                text.push(' ');
            }
            text.push_str(&token.text);
            previous = kind;
        }
        text
    }

    /// `let Some(x) = value` after `if` or `while`: (pattern, binding, value).
    fn let_pattern(&mut self) -> CResult<(Token, Token, Expr)> {
        self.expect("let")?;
        let pattern = self.expect("name")?;
        if !matches!(pattern.text.as_str(), "Some" | "Ok" | "Err") {
            return fail(&pattern, "expected Some(name), Ok(name), or Err(name) after let");
        }
        self.expect("(")?;
        let binding = self.expect("name")?;
        self.expect(")")?;
        self.expect("=")?;
        let value = self.expression(0)?;
        Ok((pattern, binding, value))
    }

    /// The other case of an `if let` / `while let` pattern. Its payload (if
    /// any) is bound to a name no program can write, and dropped.
    fn other_case(pattern: &Token) -> (Token, Option<Token>) {
        let make = |text: &str| Token::new("name", text, pattern.line, pattern.column, pattern.source.clone());
        match pattern.text.as_str() {
            "Some" => (make("None"), None),
            "Ok" => (make("Err"), Some(make("#unused"))),
            _ => (make("Ok"), Some(make("#unused"))),
        }
    }

    fn block(&mut self) -> CResult<Vec<Stmt>> {
        self.newlines();
        self.expect("{")?;
        self.newlines();
        let mut body = Vec::new();
        while self.current().kind != "}" {
            if self.current().kind == "eof" {
                return fail(self.current(), "expected closing brace");
            }
            body.push(self.statement()?);
            self.newlines();
        }
        self.expect("}")?;
        Ok(body)
    }

    fn statement(&mut self) -> CResult<Stmt> {
        let token = self.current().clone();
        if token.kind == "name" && token.text == "with" && self.peek_kind(1) == "name" && self.peek_kind(2) == "=" {
            self.take();
            let service = self.expect("name")?;
            self.expect("=")?;
            let provider = self.expression(0)?;
            let body = self.block()?;
            return Ok(Stmt::With { token, service, provider, body });
        }
        if token.kind == "name" && token.text == "assert" && !matches!(self.peek_kind(1), "=" | "." | "newline" | ";" | "}") {
            self.take();
            let start = self.pos;
            let condition = self.expression(0)?;
            let text = self.source_text(start, self.pos);
            let message = if self.accept(",").is_some() { Some(self.expression(0)?) } else { None };
            self.end()?;
            return Ok(Stmt::Assert { token, condition, message, text });
        }
        if self.accept("let").is_some() {
            let mutable = self.accept("mut").is_some();
            let name = self.expect("name")?;
            let annotation = if self.accept(":").is_some() { Some(self.type_ref()?) } else { None };
            self.expect("=")?;
            let value = self.expression(0)?;
            self.end()?;
            return Ok(Stmt::Let { token, name, mutable, annotation, value });
        }
        if self.accept("return").is_some() {
            let value = if matches!(self.current().kind.as_str(), ";" | "newline" | "}") {
                None
            } else {
                Some(self.expression(0)?)
            };
            self.end()?;
            return Ok(Stmt::Return { token, value });
        }
        if self.accept("unsafe").is_some() {
            return Ok(Stmt::Unsafe { token, body: self.block()? });
        }
        if self.accept("while").is_some() {
            if self.current().kind == "let" {
                // `while let Some(x) = value { body }` is a loop around a match.
                let (pattern, binding, value) = self.let_pattern()?;
                let body = self.block()?;
                let other = Self::other_case(&pattern);
                let arms = vec![
                    MatchArm { enum_name: None, variant: pattern, binding: Some(binding), body },
                    MatchArm { enum_name: None, variant: other.0, binding: other.1, body: vec![Stmt::Break(token.clone())] },
                ];
                let condition = Expr::Bool(Token::new("true", "true", token.line, token.column, token.source.clone()));
                return Ok(Stmt::While { token: token.clone(), condition, body: vec![Stmt::Match { token, value, arms }] });
            }
            let condition = self.expression(0)?;
            return Ok(Stmt::While { token, condition, body: self.block()? });
        }
        if self.accept("for").is_some() {
            let name = self.expect("name")?;
            self.expect("in")?;
            let start = self.expression(0)?;
            if self.accept("..").is_none() {
                let body = self.block()?;
                return Ok(for_each(token, name, start, body));
            }
            let stop = self.expression(0)?;
            return Ok(Stmt::For { token, name, start, stop, body: self.block()? });
        }
        if token.kind == "break" || token.kind == "continue" {
            self.take();
            self.end()?;
            return Ok(if token.kind == "break" { Stmt::Break(token) } else { Stmt::Continue(token) });
        }
        if self.accept("if").is_some() {
            let pattern = if self.current().kind == "let" { Some(self.let_pattern()?) } else { None };
            let condition = match &pattern {
                Some(_) => Expr::Bool(Token::new("true", "true", token.line, token.column, token.source.clone())),
                None => self.expression(0)?,
            };
            let yes = self.block()?;
            self.newlines();
            let mut no = Vec::new();
            if self.accept("else").is_some() {
                no = if self.current().kind == "if" { vec![self.statement()?] } else { self.block()? };
            }
            if let Some((pattern, binding, value)) = pattern {
                // `if let Some(x) = value { yes } else { no }` is a match.
                let other = Self::other_case(&pattern);
                let arms = vec![
                    MatchArm { enum_name: None, variant: pattern, binding: Some(binding), body: yes },
                    MatchArm { enum_name: None, variant: other.0, binding: other.1, body: no },
                ];
                return Ok(Stmt::Match { token, value, arms });
            }
            return Ok(Stmt::If { token, condition, yes, no });
        }
        if self.accept("match").is_some() {
            let value = self.expression(0)?;
            self.newlines();
            self.expect("{")?;
            self.newlines();
            let mut arms = Vec::new();
            while self.current().kind != "}" {
                let first = self.expect("name")?;
                let (enum_name, variant, binding) = if self.accept(".").is_some() {
                    (Some(first), self.expect("name")?, None)
                } else if self.accept("(").is_some() {
                    let binding = self.expect("name")?;
                    self.expect(")")?;
                    (None, first, Some(binding))
                } else {
                    (None, first, None)
                };
                self.expect("=>")?;
                let body = self.block()?;
                arms.push(MatchArm { enum_name, variant, binding, body });
                self.newlines();
                if self.accept(",").is_some() || self.accept(";").is_some() {
                    self.newlines();
                }
            }
            self.expect("}")?;
            return Ok(Stmt::Match { token, value, arms });
        }
        let value = self.expression(0)?;
        if self.accept("=").is_some() {
            let assigned = self.expression(0)?;
            self.end()?;
            return Ok(Stmt::Assign { token, target: value, value: assigned });
        }
        self.end()?;
        Ok(Stmt::Expr { token, value })
    }

    fn arguments(&mut self, close: &str) -> CResult<Vec<Expr>> {
        self.newlines();
        let mut items = Vec::new();
        if self.current().kind != close {
            loop {
                items.push(self.expression(0)?);
                self.newlines();
                if self.accept(",").is_none() {
                    break;
                }
                self.newlines();
            }
        }
        self.expect(close)?;
        Ok(items)
    }

    fn call_or_construct(&mut self, token: Token, type_args: Option<Vec<String>>) -> CResult<Expr> {
        self.newlines();
        if self.current().kind == "name" && self.peek_kind(1) == ":" {
            let mut fields = Vec::new();
            loop {
                let field_name = self.expect("name")?;
                self.expect(":")?;
                fields.push((field_name, self.expression(0)?));
                self.newlines();
                if self.accept(",").is_none() {
                    break;
                }
                self.newlines();
            }
            self.expect(")")?;
            return Ok(Expr::Construct { token, fields, type_args });
        }
        Ok(Expr::Call { token, args: self.arguments(")")?, type_args })
    }

    pub fn expression(&mut self, minimum: i32) -> CResult<Expr> {
        let token = self.take();
        let mut left = match token.kind.as_str() {
            "int" => Expr::Int(token),
            "float" => Expr::Float(token),
            "string" => Expr::Str(token),
            "fstring" => Expr::FStr(token),
            "true" | "false" => Expr::Bool(token),
            "-" | "!" | "~" => {
                let operand = self.expression(UNARY)?;
                Expr::Unary(token, Box::new(operand))
            }
            "move" => {
                let operand = self.expression(UNARY)?;
                Expr::Move(token, Box::new(operand))
            }
            "&" => {
                let operand = self.expression(UNARY)?;
                Expr::Borrow(token, Box::new(operand))
            }
            "(" => {
                self.newlines();
                let inner = self.expression(0)?;
                self.newlines();
                self.expect(")")?;
                inner
            }
            "[" => {
                self.newlines();
                // `[]`: an empty list, typed by where it is used.
                if self.accept("]").is_some() {
                    return Ok(Expr::ArrayLiteral(token, Vec::new()));
                }
                let first = self.expression(0)?;
                self.newlines();
                if self.accept(";").is_some() {
                    let count = self.expect("int")?;
                    self.newlines();
                    self.expect("]")?;
                    Expr::ArrayRepeat(token, Box::new(first), count)
                } else {
                    let mut items = vec![first];
                    while self.accept(",").is_some() {
                        self.newlines();
                        if self.current().kind == "]" {
                            break;
                        }
                        items.push(self.expression(0)?);
                        self.newlines();
                    }
                    self.expect("]")?;
                    Expr::ArrayLiteral(token, items)
                }
            }
            "name" => {
                if GENERIC_BUILTINS.contains(&token.text.as_str()) && self.current().kind == "<" {
                    self.expect("<")?;
                    let type_argument = self.type_ref()?;
                    self.close_angle()?;
                    self.expect("(")?;
                    let args = self.arguments(")")?;
                    Expr::GenericCall(token, type_argument, args)
                } else if token.text == "List" && self.current().kind == "<" {
                    self.take();
                    let element_type = self.type_ref()?;
                    self.close_angle()?;
                    self.expect("(")?;
                    self.expect(")")?;
                    Expr::ListNew(token, element_type)
                } else if self.current().kind == "<" {
                    match self.try_type_args() {
                        Some(type_args) => {
                            if self.accept("(").is_some() {
                                self.call_or_construct(token, Some(type_args))?
                            } else {
                                let text = format!("{}<{}>", token.text, type_args.join(","));
                                Expr::TypeRef(token, text)
                            }
                        }
                        None => Expr::Name(token),
                    }
                } else if self.accept("(").is_some() {
                    self.call_or_construct(token, None)?
                } else {
                    Expr::Name(token)
                }
            }
            _ => return fail(&token, "expected expression"),
        };
        loop {
            if self.accept(".").is_some() {
                let member = self.expect("name")?;
                if self.accept("(").is_some() {
                    let args = self.arguments(")")?;
                    left = Expr::Method(member, Box::new(left), args);
                } else {
                    left = Expr::Field(member, Box::new(left));
                }
            } else if self.current().kind == "[" {
                let bracket = self.take();
                self.newlines();
                let index = self.expression(0)?;
                self.newlines();
                self.expect("]")?;
                left = Expr::Index(bracket, Box::new(left), Box::new(index));
            } else if self.current().kind == "?" {
                let question = self.take();
                left = Expr::Try(question, Box::new(left));
            } else {
                break;
            }
        }
        while precedence(&self.current().kind) >= minimum {
            let operator = self.take();
            let right = self.expression(precedence(&operator.kind) + 1)?;
            left = Expr::Binary(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }
}

pub fn parse_module(tokens: Vec<Token>) -> Result<Module, CompileError> {
    Parser::new(tokens).program()
}

/// `for name in items { body }` over a list or array, as an index loop:
///
/// ```text
///     let #items = items                    # only if `items` is not a place
///     for #index in 0..#items.len() {
///         let name = #items[#index]
///         body
///     }
/// ```
///
/// Indexing is bounds checked, so changing the list in the body is safe.
fn for_each(token: Token, name: Token, items: Expr, body: Vec<Stmt>) -> Stmt {
    let hidden = |text: &str| Token::new("name", &format!("#{}{}_{}", text, token.line, token.column), token.line, token.column, token.source.clone());
    fn is_place(expr: &Expr) -> bool {
        match expr {
            Expr::Name(_) => true,
            Expr::Field(_, base) => is_place(base),
            _ => false,
        }
    }
    let mut statements = Vec::new();
    let items = if is_place(&items) {
        items
    } else if let Expr::Index(bracket, base, index) = &items {
        if is_place(base) {
            // `for x in rows[i]`: walk the element in place (an owned element
            // cannot be copied out); the index is fixed before the loop.
            let fixed = hidden("at");
            statements.push(Stmt::Let {
                token: token.clone(),
                name: fixed.clone(),
                mutable: false,
                annotation: None,
                value: (**index).clone(),
            });
            Expr::Index(bracket.clone(), base.clone(), Box::new(Expr::Name(fixed)))
        } else {
            let holder = hidden("items");
            statements.push(Stmt::Let { token: token.clone(), name: holder.clone(), mutable: false, annotation: None, value: items });
            Expr::Name(holder)
        }
    } else {
        let holder = hidden("items");
        statements.push(Stmt::Let { token: token.clone(), name: holder.clone(), mutable: false, annotation: None, value: items });
        Expr::Name(holder)
    };
    let index = hidden("index");
    let at = |text: &str, kind: &str| Token::new(kind, text, token.line, token.column, token.source.clone());
    let element = Expr::Index(at("[", "["), Box::new(items.clone()), Box::new(Expr::Name(index.clone())));
    let mut inner = vec![Stmt::Let { token: token.clone(), name, mutable: false, annotation: None, value: element }];
    inner.extend(body);
    let length = Expr::Method(at("len", "name"), Box::new(items), Vec::new());
    let zero = Expr::Int(at("0", "int"));
    statements.push(Stmt::For { token: token.clone(), name: index, start: zero, stop: length, body: inner });
    if statements.len() == 1 {
        return statements.pop().unwrap();
    }
    // A block of its own, so the hidden holder is freed after the loop.
    let truth = Expr::Bool(at("true", "true"));
    Stmt::If { token, condition: truth, yes: statements, no: Vec::new() }
}
