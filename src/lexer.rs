//! Tokens and the lexer. Alternatives are tried in a fixed order, exactly like
//! an ordered regex alternation: the first alternative that matches wins.

use std::rc::Rc;

use crate::error::CompileError;

#[derive(Clone, Debug)]
pub struct Token {
    /// `name`, `int`, `float`, `string`, `fstring`, `newline`, `eof`, a keyword,
    /// or the symbol text itself (`(`, `->`, ...).
    pub kind: String,
    pub text: String,
    pub line: usize,
    pub column: usize,
    pub source: Option<Rc<str>>,
}

impl Token {
    pub fn new(kind: &str, text: &str, line: usize, column: usize, source: Option<Rc<str>>) -> Token {
        Token { kind: kind.to_string(), text: text.to_string(), line, column, source }
    }

    pub fn eof() -> Token {
        Token::new("eof", "", 1, 1, None)
    }

    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
}

pub const KEYWORDS: &[&str] = &[
    "func", "struct", "enum", "interface", "let", "mut", "move", "if", "else", "while", "for", "in",
    "break", "continue", "match", "return", "true", "false", "import", "package", "unsafe", "extern",
    "export", "const", "priv", "static", "packed",
];

pub fn is_keyword(text: &str) -> bool {
    KEYWORDS.contains(&text)
}

const SYMBOLS2: &[&str] = &["??", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", ".."];
const SYMBOLS1: &str = "(){}[]:.,;+*/%!=<>&|^~-?";

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn digits_underscore(chars: &[char], mut pos: usize, allowed: fn(char) -> bool) -> usize {
    while pos < chars.len() && (allowed(chars[pos]) || chars[pos] == '_') {
        pos += 1;
    }
    pos
}

/// Length of a `"..."` string body starting at `start` (the opening quote), or None.
fn string_length(chars: &[char], start: usize) -> Option<usize> {
    let mut pos = start + 1;
    while pos < chars.len() {
        match chars[pos] {
            '"' => return Some(pos + 1 - start),
            '\n' => return None,
            '\\' => {
                if pos + 1 >= chars.len() || chars[pos + 1] == '\n' {
                    return None;
                }
                pos += 2;
            }
            _ => pos += 1,
        }
    }
    None
}

/// `[0-9][0-9_]*\.[0-9][0-9_]*(?:[eE][+-]?[0-9]+)?|[0-9][0-9_]*[eE][+-]?[0-9]+`
fn float_length(chars: &[char], start: usize) -> Option<usize> {
    if !is_digit(chars[start]) {
        return None;
    }
    let after_int = digits_underscore(chars, start + 1, is_digit);
    let exponent = |pos: usize| -> Option<usize> {
        if pos < chars.len() && (chars[pos] == 'e' || chars[pos] == 'E') {
            let mut p = pos + 1;
            if p < chars.len() && (chars[p] == '+' || chars[p] == '-') {
                p += 1;
            }
            let digits_start = p;
            while p < chars.len() && is_digit(chars[p]) {
                p += 1;
            }
            if p > digits_start {
                return Some(p);
            }
        }
        None
    };
    // First alternative: with a fraction.
    if after_int < chars.len() && chars[after_int] == '.' && after_int + 1 < chars.len() && is_digit(chars[after_int + 1]) {
        let after_fraction = digits_underscore(chars, after_int + 2, is_digit);
        let end = exponent(after_fraction).unwrap_or(after_fraction);
        return Some(end - start);
    }
    // Second alternative: exponent only.
    exponent(after_int).map(|end| end - start)
}

/// `0[xX][0-9A-Fa-f_]+|0[bB][01_]+|[0-9][0-9_]*`
fn int_length(chars: &[char], start: usize) -> Option<usize> {
    if !is_digit(chars[start]) {
        return None;
    }
    if chars[start] == '0' && start + 1 < chars.len() {
        let marker = chars[start + 1];
        if marker == 'x' || marker == 'X' {
            let end = digits_underscore(chars, start + 2, |c| c.is_ascii_hexdigit());
            if end > start + 2 {
                return Some(end - start);
            }
        } else if marker == 'b' || marker == 'B' {
            let end = digits_underscore(chars, start + 2, |c| c == '0' || c == '1');
            if end > start + 2 {
                return Some(end - start);
            }
        }
    }
    Some(digits_underscore(chars, start + 1, is_digit) - start)
}

pub fn lex(source: &str, filename: Option<Rc<str>>) -> Result<Vec<Token>, CompileError> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let (mut pos, mut line, mut column) = (0usize, 1usize, 1usize);
    while pos < chars.len() {
        let c = chars[pos];
        let (kind, length): (&str, usize) = if c == ' ' || c == '\t' || c == '\r' {
            let mut end = pos;
            while end < chars.len() && matches!(chars[end], ' ' | '\t' | '\r') {
                end += 1;
            }
            ("space", end - pos)
        } else if c == '\n' {
            ("newline", 1)
        } else if c == '#' || (c == '/' && pos + 1 < chars.len() && chars[pos + 1] == '/') {
            let mut end = pos;
            while end < chars.len() && chars[end] != '\n' {
                end += 1;
            }
            ("comment", end - pos)
        } else if let Some(n) = (c == 'f' && pos + 1 < chars.len() && chars[pos + 1] == '"')
            .then(|| string_length(&chars, pos + 1))
            .flatten()
        {
            ("fstring", n + 1)
        } else if let Some(n) = (c == '"').then(|| string_length(&chars, pos)).flatten() {
            ("string", n)
        } else if let Some(n) = float_length(&chars, pos) {
            ("float", n)
        } else if let Some(n) = int_length(&chars, pos) {
            ("int", n)
        } else if c.is_ascii_alphabetic() || c == '_' {
            let mut end = pos + 1;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            ("name", end - pos)
        } else if pos + 1 < chars.len() && SYMBOLS2.contains(&chars[pos..pos + 2].iter().collect::<String>().as_str()) {
            ("symbol", 2)
        } else if SYMBOLS1.contains(c) {
            ("symbol", 1)
        } else {
            return Err(CompileError::new(
                Token::new("error", &c.to_string(), line, column, filename.clone()),
                "unexpected character or unterminated string",
            ));
        };
        let value: String = chars[pos..pos + length].iter().collect();
        if kind != "space" && kind != "comment" {
            let token_kind = if kind == "symbol" || is_keyword(&value) { value.as_str() } else { kind };
            tokens.push(Token::new(token_kind, &value, line, column, filename.clone()));
        }
        if kind == "newline" {
            line += 1;
            column = 1;
        } else {
            column += length;
        }
        pos += length;
    }
    tokens.push(Token::new("eof", "", line, column, filename));
    Ok(tokens)
}

/// Integer literal value. Values beyond i128 saturate so range checks still fail
/// with the usual "exceeds <type> range" message.
pub fn parse_int(token: &Token) -> Result<i128, CompileError> {
    let text: String = token.text.chars().filter(|&c| c != '_').collect();
    if text.len() > 40 || text.is_empty() {
        return Err(CompileError::new(token.clone(), "integer literal exceeds i64 range"));
    }
    let lower = text.to_ascii_lowercase();
    let (digits, radix) = if lower.starts_with("0x") {
        (&text[2..], 16)
    } else if lower.starts_with("0b") {
        (&text[2..], 2)
    } else {
        (&text[..], 10)
    };
    if digits.is_empty() {
        return Err(CompileError::new(token.clone(), "integer literal exceeds i64 range"));
    }
    let mut value: i128 = 0;
    for c in digits.chars() {
        let digit = c.to_digit(radix).ok_or_else(|| CompileError::new(token.clone(), "invalid integer literal"))? as i128;
        value = match value.checked_mul(radix as i128).and_then(|v| v.checked_add(digit)) {
            Some(v) => v,
            None => return Ok(i128::MAX),
        };
    }
    Ok(value)
}

/// Decode a JSON-style string literal (including quotes) into Unicode scalar
/// values. Lone surrogates are returned as their code unit so callers can
/// reject them with a specific message.
pub fn decode_string(literal: &str) -> Option<Vec<u32>> {
    let chars: Vec<char> = literal.chars().collect();
    if chars.len() < 2 || chars[0] != '"' || chars[chars.len() - 1] != '"' {
        return None;
    }
    let body = &chars[1..chars.len() - 1];
    let mut units: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let c = body[i];
        if (c as u32) < 0x20 {
            return None; // JSON forbids raw control characters
        }
        if c != '\\' {
            units.push(c as u32);
            i += 1;
            continue;
        }
        i += 1;
        let escape = *body.get(i)?;
        i += 1;
        let value = match escape {
            '"' => '"' as u32,
            '\\' => '\\' as u32,
            '/' => '/' as u32,
            'b' => 8,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'u' => {
                if i + 4 > body.len() {
                    return None;
                }
                let hex: String = body[i..i + 4].iter().collect();
                if !hex.chars().all(|h| h.is_ascii_hexdigit()) {
                    return None;
                }
                i += 4;
                u32::from_str_radix(&hex, 16).ok()?
            }
            _ => return None,
        };
        units.push(value);
    }
    // Combine surrogate pairs like JSON does.
    let mut result = Vec::with_capacity(units.len());
    let mut j = 0;
    while j < units.len() {
        let unit = units[j];
        if (0xD800..0xDC00).contains(&unit) && j + 1 < units.len() && (0xDC00..0xE000).contains(&units[j + 1]) {
            result.push(0x10000 + ((unit - 0xD800) << 10) + (units[j + 1] - 0xDC00));
            j += 2;
        } else {
            result.push(unit);
            j += 1;
        }
    }
    Some(result)
}

/// Encode decoded scalars as a Rust string; None when a surrogate remains.
pub fn scalars_to_string(scalars: &[u32]) -> Option<String> {
    scalars.iter().map(|&s| char::from_u32(s)).collect()
}
