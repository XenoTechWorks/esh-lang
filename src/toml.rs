//! A small TOML reader for `esh.toml` and `esh.lock`: tables (`[a]`,
//! `[a.b]`), bare and quoted keys, basic and literal strings, integers,
//! floats, booleans, arrays and inline tables. Unsupported syntax is an error
//! with a line number rather than a guess.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<Value>),
    Table(Table),
}

/// An insertion-ordered table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table(pub Vec<(String, Value)>);

impl Table {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn table(&self, key: &str) -> Option<&Table> {
        match self.get(key) {
            Some(Value::Table(table)) => Some(table),
            _ => None,
        }
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Value::Str(text)) => Some(text),
            _ => None,
        }
    }
    pub fn contains(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Str(text) => f.write_str(text),
            Value::Int(n) => write!(f, "{}", n),
            Value::Float(x) => write!(f, "{}", x),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Array(items) => {
                let parts: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Value::Table(_) => f.write_str("{...}"),
        }
    }
}

struct Reader<'a> {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    source: &'a str,
}

type Res<T> = Result<T, String>;

impl<'a> Reader<'a> {
    fn error<T>(&self, message: impl fmt::Display) -> Res<T> {
        Err(format!("{}:{}: {}", self.source, self.line, message))
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }
    /// Spaces and tabs on the current line.
    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
    }
    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n')) {
                self.pos += 1;
            }
        }
    }
    /// Whitespace, newlines and comments (inside arrays).
    fn skip_all(&mut self) {
        loop {
            self.skip_spaces();
            self.skip_comment();
            match self.peek() {
                Some('\n') => {
                    self.bump();
                }
                Some('\r') if self.peek_at(1) == Some('\n') => {
                    self.pos += 1;
                }
                _ => return,
            }
        }
    }
    /// After a value or header: optional comment, then end of line.
    fn end_line(&mut self) -> Res<()> {
        self.skip_spaces();
        self.skip_comment();
        if self.peek() == Some('\r') {
            self.pos += 1;
        }
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some(c) => self.error(format!("unexpected {:?} after value", c)),
        }
    }

    fn key_part(&mut self) -> Res<String> {
        match self.peek() {
            Some('"') => self.basic_string(),
            Some('\'') => self.literal_string(),
            _ => {
                let start = self.pos;
                while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    self.pos += 1;
                }
                if start == self.pos {
                    return self.error("expected a key");
                }
                Ok(self.chars[start..self.pos].iter().collect())
            }
        }
    }

    fn dotted_key(&mut self) -> Res<Vec<String>> {
        let mut parts = vec![self.key_part()?];
        loop {
            self.skip_spaces();
            if self.peek() != Some('.') {
                return Ok(parts);
            }
            self.pos += 1;
            self.skip_spaces();
            parts.push(self.key_part()?);
        }
    }

    fn basic_string(&mut self) -> Res<String> {
        if self.peek_at(1) == Some('"') && self.peek_at(2) == Some('"') {
            return self.error("multi-line strings are not supported");
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return self.error("unterminated string"),
                Some('"') => return Ok(out),
                Some('\\') => {
                    let escape = self.bump();
                    match escape {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('r') => out.push('\r'),
                        Some('b') => out.push('\u{8}'),
                        Some('f') => out.push('\u{c}'),
                        Some(kind @ ('u' | 'U')) => {
                            let digits = if kind == 'u' { 4 } else { 8 };
                            let hex: String = (0..digits).filter_map(|_| self.bump()).collect();
                            match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                Some(c) if hex.len() == digits => out.push(c),
                                _ => return self.error(format!("invalid unicode escape \\{}{}", kind, hex)),
                            }
                        }
                        _ => return self.error("invalid string escape"),
                    }
                }
                Some(c) => out.push(c),
            }
        }
    }

    fn literal_string(&mut self) -> Res<String> {
        if self.peek_at(1) == Some('\'') && self.peek_at(2) == Some('\'') {
            return self.error("multi-line strings are not supported");
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return self.error("unterminated string"),
                Some('\'') => return Ok(out),
                Some(c) => out.push(c),
            }
        }
    }

    fn value(&mut self) -> Res<Value> {
        match self.peek() {
            Some('"') => Ok(Value::Str(self.basic_string()?)),
            Some('\'') => Ok(Value::Str(self.literal_string()?)),
            Some('[') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_all();
                    if self.peek() == Some(']') {
                        self.pos += 1;
                        return Ok(Value::Array(items));
                    }
                    items.push(self.value()?);
                    self.skip_all();
                    match self.peek() {
                        Some(',') => self.pos += 1,
                        Some(']') => {}
                        _ => return self.error("expected , or ] in array"),
                    }
                }
            }
            Some('{') => {
                self.pos += 1;
                let mut table = Table::default();
                self.skip_spaces();
                if self.peek() == Some('}') {
                    self.pos += 1;
                    return Ok(Value::Table(table));
                }
                loop {
                    self.skip_spaces();
                    let key = self.dotted_key()?;
                    self.skip_spaces();
                    if self.bump() != Some('=') {
                        return self.error("expected = in inline table");
                    }
                    self.skip_spaces();
                    let value = self.value()?;
                    self.insert(&mut table, &key, value)?;
                    self.skip_spaces();
                    match self.bump() {
                        Some(',') => {}
                        Some('}') => return Ok(Value::Table(table)),
                        _ => return self.error("expected , or } in inline table"),
                    }
                }
            }
            _ => {
                let start = self.pos;
                while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || "+-_.".contains(c)) {
                    self.pos += 1;
                }
                let word: String = self.chars[start..self.pos].iter().collect();
                match word.as_str() {
                    "true" => return Ok(Value::Bool(true)),
                    "false" => return Ok(Value::Bool(false)),
                    "" => return self.error("expected a value"),
                    _ => {}
                }
                let digits = word.replace('_', "");
                if let Ok(n) = digits.parse::<i64>() {
                    return Ok(Value::Int(n));
                }
                if let Some(hex) = digits.strip_prefix("0x") {
                    if let Ok(n) = i64::from_str_radix(hex, 16) {
                        return Ok(Value::Int(n));
                    }
                }
                if digits.chars().any(|c| c.is_ascii_digit()) {
                    if let Ok(x) = digits.parse::<f64>() {
                        return Ok(Value::Float(x));
                    }
                }
                self.error(format!("unsupported value {:?}", word))
            }
        }
    }

    fn insert(&self, table: &mut Table, key: &[String], value: Value) -> Res<()> {
        let (last, parents) = key.split_last().unwrap();
        let mut current = table;
        for part in parents {
            if current.get(part).is_none() {
                current.0.push((part.clone(), Value::Table(Table::default())));
            }
            current = match current.get_mut(part) {
                Some(Value::Table(inner)) => inner,
                _ => return self.error(format!("key {:?} is not a table", part)),
            };
        }
        if current.contains(last) {
            return self.error(format!("duplicate key {:?}", last));
        }
        current.0.push((last.clone(), value));
        Ok(())
    }
}

/// Walk (creating as needed) to the table at `path`.
fn table_at<'t>(root: &'t mut Table, path: &[String]) -> Option<&'t mut Table> {
    let mut current = root;
    for part in path {
        if current.get(part).is_none() {
            current.0.push((part.clone(), Value::Table(Table::default())));
        }
        current = match current.get_mut(part) {
            Some(Value::Table(inner)) => inner,
            _ => return None,
        };
    }
    Some(current)
}

/// Parse a document; `source` names it in error messages.
pub fn parse(text: &str, source: &str) -> Result<Table, String> {
    let mut reader = Reader { chars: text.chars().collect(), pos: 0, line: 1, source };
    let mut root = Table::default();
    let mut current: Vec<String> = Vec::new();
    let mut headers: Vec<Vec<String>> = Vec::new();
    loop {
        reader.skip_all();
        match reader.peek() {
            None => return Ok(root),
            Some('[') => {
                if reader.peek_at(1) == Some('[') {
                    return reader.error("arrays of tables are not supported");
                }
                reader.pos += 1;
                reader.skip_spaces();
                let path = reader.dotted_key()?;
                reader.skip_spaces();
                if reader.bump() != Some(']') {
                    return reader.error("expected ] after table name");
                }
                reader.end_line()?;
                if headers.contains(&path) {
                    return reader.error(format!("duplicate table [{}]", path.join(".")));
                }
                if table_at(&mut root, &path).is_none() {
                    return reader.error(format!("[{}] is not a table", path.join(".")));
                }
                headers.push(path.clone());
                current = path;
            }
            Some(_) => {
                let key_line = reader.line;
                let key = reader.dotted_key()?;
                reader.skip_spaces();
                if reader.bump() != Some('=') {
                    return reader.error("expected = after key");
                }
                reader.skip_spaces();
                let value = reader.value()?;
                reader.end_line()?;
                let after = reader.line;
                reader.line = key_line; // report problems at the key
                let table = table_at(&mut root, &current).expect("current table exists");
                let inserted = reader.insert(table, &key, value);
                reader.line = after;
                inserted?;
            }
        }
    }
}

/// A string as a JSON/TOML basic string literal (non-ASCII escaped).
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest() {
        let doc = parse(
            "# top\n[package]\nname = \"app\" # trailing\nversion = '0.1.0'\n\n[build]\nfreestanding = false\ncflags = [\"-Wall\",\n  \"-O3\", # c\n]\n\n[dependencies]\nshapes = { git = \"file:///x\", tag = \"v1.0\" }\nlocal = \"../l\"\n",
            "esh.toml",
        )
        .unwrap();
        assert_eq!(doc.table("package").unwrap().str("name"), Some("app"));
        assert_eq!(doc.table("build").unwrap().get("freestanding"), Some(&Value::Bool(false)));
        assert_eq!(
            doc.table("build").unwrap().get("cflags"),
            Some(&Value::Array(vec![Value::Str("-Wall".into()), Value::Str("-O3".into())]))
        );
        let shapes = doc.table("dependencies").unwrap().table("shapes").unwrap();
        assert_eq!(shapes.str("tag"), Some("v1.0"));
    }

    #[test]
    fn errors_name_the_line() {
        let error = parse("[package]\nname = \"a\"\nname = \"b\"\n", "esh.toml").unwrap_err();
        assert!(error.starts_with("esh.toml:3:"), "{}", error);
        assert!(parse("[a]\nx = nope\n", "f").unwrap_err().contains("unsupported value"));
    }

    #[test]
    fn quoting_round_trips() {
        let text = "a \"b\" \\ é\n";
        let doc = parse(&format!("[t]\nk = {}\n", quote(text)), "f").unwrap();
        assert_eq!(doc.table("t").unwrap().str("k"), Some(text));
    }
}
