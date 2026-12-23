//! Semantic checks and C emission, part 1: tables, types, and expressions.
//! Statements, declarations, and program assembly live in `codegen.rs`.
//!
//! Types are represented as resolved strings (`i64`, `List<str>`, `[u8;4]`,
//! `&std.ui.Canvas`, `std.collections.Queue<i64>`), as in the original
//! stage-zero compiler, so rules read the same way.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::error::{fail, CResult, CompileError};
use crate::lexer::{decode_string, lex, parse_int, Token, KEYWORDS};
use crate::parser::Parser;

// ----- constant tables --------------------------------------------------------

pub const RESERVED_FUNCTIONS: &[&str] = &[
    "print", "panic", "alloc", "realloc", "free", "null", "Box", "asm", "from_address", "size_of", "align_of", "Some", "None", "Ok",
    "Err",
];
pub const RESERVED_TYPES: &[&str] = &["List", "Ptr", "Box", "File", "self", "Option", "Result"];
pub const INT_TYPES: &[&str] = &["i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize"];
pub const SIGNED_TYPES: &[&str] = &["i8", "i16", "i32", "i64", "isize"];
pub const FLOAT_TYPES: &[&str] = &["f32", "f64"];

pub fn is_int(t: &str) -> bool {
    INT_TYPES.contains(&t)
}
pub fn is_signed(t: &str) -> bool {
    SIGNED_TYPES.contains(&t)
}
pub fn is_float(t: &str) -> bool {
    FLOAT_TYPES.contains(&t)
}
pub fn is_numeric(t: &str) -> bool {
    is_int(t) || is_float(t)
}
pub fn is_keyword(t: &str) -> bool {
    KEYWORDS.contains(&t)
}

pub fn int_bits(t: &str) -> u32 {
    match t {
        "i8" | "u8" => 8,
        "i16" | "u16" => 16,
        "i32" | "u32" => 32,
        _ => 64,
    }
}

pub fn c_limits(t: &str) -> (&'static str, &'static str) {
    match t {
        "i8" => ("INT8_MIN", "INT8_MAX"),
        "i16" => ("INT16_MIN", "INT16_MAX"),
        "i32" => ("INT32_MIN", "INT32_MAX"),
        "i64" => ("INT64_MIN", "INT64_MAX"),
        "isize" => ("INTPTR_MIN", "INTPTR_MAX"),
        "u8" => ("0", "UINT8_MAX"),
        "u16" => ("0", "UINT16_MAX"),
        "u32" => ("0", "UINT32_MAX"),
        "u64" => ("0", "UINT64_MAX"),
        _ => ("0", "UINTPTR_MAX"),
    }
}

/// C spelling of scalar types, or None for non-scalars.
pub fn scalar_c(t: &str) -> Option<&'static str> {
    Some(match t {
        "i8" => "int8_t",
        "i16" => "int16_t",
        "i32" => "int32_t",
        "i64" => "int64_t",
        "isize" => "intptr_t",
        "u8" => "uint8_t",
        "u16" => "uint16_t",
        "u32" => "uint32_t",
        "u64" => "uint64_t",
        "usize" => "uintptr_t",
        "f32" => "float",
        "f64" => "double",
        "bool" => "bool",
        "str" => "EshStr",
        "void" => "void",
        _ => return None,
    })
}

pub fn is_scalar(t: &str) -> bool {
    scalar_c(t).is_some()
}

pub fn int_limits(t: &str) -> (i128, i128) {
    let bits = int_bits(t);
    if is_signed(t) {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

pub fn qualify(package: &str, name: &str) -> String {
    if package.is_empty() {
        name.to_string()
    } else {
        format!("{}.{}", package, name)
    }
}

pub fn mangle(qualified: &str) -> String {
    qualified.split('.').map(|part| format!("{}{}", part.len(), part)).collect()
}

/// Quoted form of a string, used in diagnostics: `'name'`.
pub fn repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

// ----- an insertion-ordered map ------------------------------------------------

#[derive(Debug, Clone)]
pub struct OrderedMap<V> {
    keys: Vec<String>,
    map: HashMap<String, V>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        OrderedMap { keys: Vec::new(), map: HashMap::new() }
    }
}

impl<V> OrderedMap<V> {
    pub fn get(&self, key: &str) -> Option<&V> {
        self.map.get(key)
    }
    pub fn contains(&self, key: &str) -> bool {
        self.map.contains_key(key)
    }
    pub fn insert(&mut self, key: String, value: V) {
        if !self.map.contains_key(&key) {
            self.keys.push(key.clone());
        }
        self.map.insert(key, value);
    }
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.keys.iter()
    }
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.keys.iter().map(move |k| &self.map[k])
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> {
        self.keys.iter().map(move |k| (k, &self.map[k]))
    }
}

// ----- declarations as the compiler sees them -----------------------------------

pub type ModRef = Rc<Module>;
pub type SRef = Rc<RefCell<StructInfo>>;
pub type IRef = Rc<RefCell<InterfaceInfo>>;
pub type FRef = Rc<RefCell<FuncInfo>>;
pub type Params = Vec<(Token, String)>;

#[derive(Debug)]
pub struct StructInfo {
    pub name: String,
    pub decl: Rc<StructDecl>,
    pub module: ModRef,
    /// field name -> (type, private)
    pub fields: OrderedMap<(String, bool)>,
    pub methods: OrderedMap<FRef>,
    pub implements: Vec<String>,
    pub cname: String,
    pub subst: HashMap<String, String>,
}

#[derive(Debug)]
pub struct InterfaceInfo {
    pub name: String,
    pub decl: Rc<StructDecl>,
    pub module: ModRef,
    pub methods: OrderedMap<(Params, String)>,
}

#[derive(Debug)]
pub struct FuncInfo {
    pub qname: String,
    pub decl: Rc<FuncDecl>,
    pub module: ModRef,
    pub cname: String,
    pub params: Params,
    pub result: String,
    pub owner: Option<String>,
    pub subst: HashMap<String, String>,
}

impl FuncInfo {
    pub fn new(qname: String, decl: Rc<FuncDecl>, module: ModRef, cname: String) -> FuncInfo {
        FuncInfo { qname, decl, module, cname, params: Vec::new(), result: "void".into(), owner: None, subst: HashMap::new() }
    }
}

#[derive(Debug)]
pub struct ConstInfo {
    pub qname: String,
    pub node: Rc<Const>,
    pub module: ModRef,
    pub typ: String,
    /// For constant arrays: the C name of the static table, and its definition.
    pub cname: String,
    pub definition: String,
}

#[derive(Debug, Clone)]
pub enum TypeEntry {
    Struct(SRef),
    GenericStruct(SRef),
    Enum(Rc<Vec<String>>),
    Interface(IRef),
}

impl TypeEntry {
    pub fn kind(&self) -> &'static str {
        match self {
            TypeEntry::Struct(_) => "struct",
            TypeEntry::GenericStruct(_) => "generic_struct",
            TypeEntry::Enum(_) => "enum",
            TypeEntry::Interface(_) => "interface",
        }
    }
}

#[derive(Debug, Clone)]
pub enum ValueEntry {
    Func(FRef),
    GenericFunc(FRef),
    Const(Rc<RefCell<ConstInfo>>),
    Service(crate::services::ServiceRef),
}

/// How a place can be assigned: as a C lvalue, through a list setter, or not at all.
#[derive(Debug, Clone)]
pub enum LValue {
    Yes,
    No,
    List { element: String, pointer: String, index: String },
}

/// A resolved chain rooted at a local (or a temporary when `root` is None).
#[derive(Debug, Clone)]
pub struct Place {
    pub typ: String,
    pub code: String,
    pub mutable: bool,
    pub root: Option<Token>,
    pub lvalue: LValue,
}

/// (type, mutable, C name) for a local binding.
pub type Binding = (String, bool, String);
pub type Typed = (String, String);

pub struct Compiler {
    pub modules: Vec<ModRef>,
    pub root: ModRef,
    pub freestanding: bool,
    pub library: bool,
    pub types: OrderedMap<TypeEntry>,
    pub values: HashMap<String, ValueEntry>,
    pub package_types: HashMap<String, OrderedMap<String>>,
    pub package_values: HashMap<String, OrderedMap<String>>,
    pub list_elements: BTreeSet<String>,
    pub array_types: Vec<String>,
    pub type_ids: HashMap<String, usize>,
    pub helpers: OrderedMap<String>,
    pub scopes: Vec<OrderedMap<Binding>>,
    pub loops: Vec<usize>,
    pub counter: usize,
    pub prelude: Vec<String>,
    pub moved: HashSet<String>,
    pub moves: crate::moves::MoveTracker,
    pub unsafe_depth: usize,
    pub module: ModRef,
    pub current_struct: Option<String>,
    pub type_subst: HashMap<String, String>,
    pub pending: Vec<FRef>,
    /// Methods of generic instances not compiled yet: compiled on first use, so
    /// a method that needs more of T (copying it, say) only matters if called.
    pub lazy_methods: HashSet<usize>,
    pub deferred: Vec<SRef>,
    pub instances: HashMap<String, FRef>,
    pub drop_functions: OrderedMap<Option<(String, String)>>,
    pub links: Vec<String>,
    pub phase_ready: bool,
    pub generic_ids: usize,
    /// Borrow facts for the function being compiled.
    pub bc: Option<crate::borrowck::BorrowState>,
    /// Types of expressions compiled in the current statement (by node address).
    pub node_types: HashMap<*const Expr, String>,
    /// Receiver types of method calls in the current statement.
    pub receiver_types: HashMap<*const Expr, String>,
    /// Owned temporaries stored so a method can be called on them
    /// (`f().len()`): the receiver expression and its hidden local.
    pub stored_receivers: HashMap<*const Expr, String>,
    /// Above zero while compiling code that may run several times or not at
    /// all (a `while` condition, the right side of `&&`, `||`, `??`): no
    /// temporaries can be stored there.
    pub lazy_depth: usize,
    pub view_types: HashMap<String, bool>,
    /// Declaration token of each local, by C name.
    pub decl_tokens: HashMap<String, Token>,
    /// Return type of the function being compiled (for `?`).
    pub current_result: String,
    /// Test mode: the files whose `test` blocks are compiled (None otherwise).
    pub test_paths: Option<HashSet<std::path::PathBuf>>,
    pub tests: Vec<crate::testing::TestEntry>,
    pub services: Vec<crate::services::ServiceRef>,
    /// Services the current function may use; None for `main` and tests.
    pub current_uses: Option<Vec<String>>,
    /// Services provided by the `with` blocks around the current code.
    pub with_stack: Vec<String>,
    /// Hidden bindings for the next block's scope (restores of `with`).
    pub scope_extras: Vec<(String, Binding)>,
}

pub fn split_generic(typ: &str) -> Option<(String, Vec<String>)> {
    let open = typ.find('<')?;
    let base = &typ[..open];
    if base.is_empty() || base.contains(['<', '>', '[', ']']) || !typ.ends_with('>') {
        return None;
    }
    let inner = &typ[open + 1..typ.len() - 1];
    let (mut arguments, mut depth, mut start) = (Vec::new(), 0i32, 0usize);
    for (index, c) in inner.char_indices() {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                arguments.push(inner[start..index].to_string());
                start = index + 1;
            }
            _ => {}
        }
    }
    arguments.push(inner[start..].to_string());
    Some((base.to_string(), arguments))
}

pub fn is_list(name: &str) -> bool {
    name.starts_with("List<") && name.ends_with('>')
}
pub fn list_element(name: &str) -> &str {
    &name[5..name.len() - 1]
}
pub fn is_ptr(name: &str) -> bool {
    name.starts_with("Ptr<") && name.ends_with('>')
}
pub fn is_box(name: &str) -> bool {
    name.starts_with("Box<") && name.ends_with('>')
}
pub fn inner_type(name: &str) -> &str {
    &name[4..name.len() - 1]
}
pub fn is_array(name: &str) -> bool {
    name.starts_with('[') && name.ends_with(']')
}
pub fn array_parts(name: &str) -> (String, i128) {
    let body = &name[1..name.len() - 1];
    let split = body.rfind(';').unwrap();
    (body[..split].to_string(), body[split + 1..].parse().unwrap_or(0))
}
pub fn is_borrowed_list(name: &str) -> bool {
    name.starts_with('&') && is_list(&name[1..])
}

/// Octal escapes encode exact UTF-8 bytes without C escape ambiguities.
pub fn c_string(value: &str) -> String {
    let mut out = String::from("\"");
    for byte in value.bytes() {
        out.push_str(&format!("\\{:03o}", byte));
    }
    out.push('"');
    out
}

/// Literal integer value of `node` (including a negated literal), if any.
pub fn int_literal(node: &Expr) -> CResult<Option<i128>> {
    match node {
        Expr::Int(token) => Ok(Some(parse_int(token)?)),
        Expr::Unary(token, child) if token.kind == "-" => match child.as_ref() {
            Expr::Int(inner) => Ok(Some(-parse_int(inner)?)),
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

/// Decode a string literal into text, rejecting NUL and surrogates.
pub fn string_value(token: &Token, text: &str, escape_message: &str) -> CResult<String> {
    let scalars = match decode_string(text) {
        Some(scalars) => scalars,
        None => return fail(token, escape_message),
    };
    if scalars.iter().any(|&s| s == 0 || (0xD800..=0xDFFF).contains(&s)) {
        return fail(token, "NUL and surrogate characters are unsupported in strings");
    }
    Ok(scalars.iter().map(|&s| char::from_u32(s).unwrap()).collect())
}

impl Compiler {
    pub fn new(modules: Vec<ModRef>, root: ModRef, freestanding: bool, library: bool) -> Compiler {
        let mut list_elements = BTreeSet::new();
        list_elements.insert("i64".to_string());
        Compiler {
            module: root.clone(),
            modules,
            root,
            freestanding,
            library,
            types: OrderedMap::default(),
            values: HashMap::new(),
            package_types: HashMap::new(),
            package_values: HashMap::new(),
            list_elements,
            array_types: Vec::new(),
            type_ids: HashMap::new(),
            helpers: OrderedMap::default(),
            scopes: Vec::new(),
            loops: Vec::new(),
            counter: 0,
            prelude: Vec::new(),
            moved: HashSet::new(),
            moves: crate::moves::MoveTracker::default(),
            unsafe_depth: 0,
            current_struct: None,
            type_subst: HashMap::new(),
            pending: Vec::new(),
            lazy_methods: HashSet::new(),
            deferred: Vec::new(),
            instances: HashMap::new(),
            drop_functions: OrderedMap::default(),
            links: Vec::new(),
            phase_ready: false,
            generic_ids: 0,
            bc: None,
            node_types: HashMap::new(),
            receiver_types: HashMap::new(),
            stored_receivers: HashMap::new(),
            lazy_depth: 0,
            view_types: HashMap::new(),
            decl_tokens: HashMap::new(),
            current_result: "void".into(),
            test_paths: None,
            tests: Vec::new(),
            services: Vec::new(),
            current_uses: None,
            with_stack: Vec::new(),
            scope_extras: Vec::new(),
        }
    }

    // ----- names and types -------------------------------------------------

    pub fn require(&self, token: &Token, actual: &str, expected: &str) -> CResult<()> {
        if actual != expected {
            return fail(token, format!("expected {}, found {}", expected, actual));
        }
        Ok(())
    }

    pub fn require_unsafe(&self, token: &Token, what: &str) -> CResult<()> {
        if self.unsafe_depth == 0 {
            return fail(token, format!("{} requires an unsafe block", what));
        }
        Ok(())
    }

    pub fn kind_of(&self, typ: &str) -> Option<&'static str> {
        self.types.get(typ).map(|entry| entry.kind())
    }
    pub fn is_struct(&self, typ: &str) -> bool {
        self.kind_of(typ) == Some("struct")
    }
    pub fn is_enum(&self, typ: &str) -> bool {
        self.kind_of(typ) == Some("enum")
    }
    pub fn is_interface(&self, typ: &str) -> bool {
        self.kind_of(typ) == Some("interface")
    }

    pub fn struct_info(&self, typ: &str) -> SRef {
        match self.types.get(typ) {
            Some(TypeEntry::Struct(info)) | Some(TypeEntry::GenericStruct(info)) => info.clone(),
            _ => panic!("not a struct: {}", typ),
        }
    }
    pub fn interface_info(&self, typ: &str) -> IRef {
        match self.types.get(typ) {
            Some(TypeEntry::Interface(info)) => info.clone(),
            _ => panic!("not an interface: {}", typ),
        }
    }
    pub fn enum_variants(&self, typ: &str) -> Rc<Vec<String>> {
        match self.types.get(typ) {
            Some(TypeEntry::Enum(variants)) => variants.clone(),
            _ => panic!("not an enum: {}", typ),
        }
    }
    pub fn implements(&self, struct_name: &str, interface: &str) -> bool {
        self.struct_info(struct_name).borrow().implements.iter().any(|i| i == interface)
    }

    pub fn is_owned(&self, name: &str) -> bool {
        self.owned_in(name, &mut HashSet::new())
    }

    fn owned_in(&self, typ: &str, seen: &mut HashSet<String>) -> bool {
        is_list(typ)
            || is_box(typ)
            || (self.is_struct(typ) && self.struct_owned(typ, seen))
            || (crate::sums::is_sum(typ) && crate::sums::sum_parts(typ).iter().any(|part| self.owned_in(part, seen)))
    }

    /// A struct owns resources if it defines drop() or has an owned field.
    pub fn struct_owned(&self, name: &str, seen: &mut HashSet<String>) -> bool {
        let info = self.struct_info(name);
        let info = info.borrow();
        if info.decl.methods.iter().any(|m| m.name.text == "drop") {
            return true;
        }
        if seen.contains(name) {
            return false;
        }
        seen.insert(name.to_string());
        let field_types: Vec<String> = info.fields.values().map(|(t, _)| t.clone()).collect();
        drop(info);
        field_types.iter().any(|t| self.owned_in(t, seen))
    }

    pub fn owned_struct(&self, name: &str) -> bool {
        self.struct_owned(name, &mut HashSet::new())
    }

    pub fn is_copyable(&self, typ: &str) -> bool {
        if is_scalar(typ) {
            return typ != "void";
        }
        if is_array(typ) {
            return self.is_copyable(&array_parts(typ).0);
        }
        if crate::sums::is_sum(typ) {
            return crate::sums::sum_parts(typ).iter().all(|part| self.is_copyable(part));
        }
        if self.is_struct(typ) {
            return !self.owned_struct(typ);
        }
        self.is_enum(typ) || is_ptr(typ)
    }

    pub fn next_generic_id(&mut self) -> usize {
        self.generic_ids += 1;
        self.generic_ids
    }

    pub fn find(&self, types: bool, token: &Token, name: &str, module: Option<&ModRef>) -> CResult<Option<String>> {
        let module = module.unwrap_or(&self.module);
        let table = if types { module.vis_types.borrow() } else { module.vis_values.borrow() };
        match table.get(name) {
            None => Ok(None),
            Some(found) if found.is_empty() => Ok(None),
            Some(found) if found.len() > 1 => fail(token, format!("{} is ambiguous: {}", repr(name), found.join(", "))),
            Some(found) => Ok(Some(found[0].clone())),
        }
    }

    pub fn find_type(&self, token: &Token, name: &str) -> CResult<Option<String>> {
        self.find(true, token, name, None)
    }
    pub fn find_type_in(&self, token: &Token, name: &str, module: &ModRef) -> CResult<Option<String>> {
        self.find(true, token, name, Some(module))
    }
    pub fn find_value(&self, token: &Token, name: &str) -> CResult<Option<String>> {
        self.find(false, token, name, None)
    }

    pub fn resolve_type(&mut self, token: &Token, raw: &str) -> CResult<String> {
        let module = self.module.clone();
        self.resolve_type_in(token, raw, &module)
    }

    pub fn resolve_type_in(&mut self, token: &Token, raw: &str, module: &ModRef) -> CResult<String> {
        if let Some(found) = self.type_subst.get(raw) {
            return Ok(found.clone());
        }
        if let Some(rest) = raw.strip_prefix('&') {
            return Ok(format!("&{}", self.resolve_type_in(token, rest, module)?));
        }
        if raw.starts_with('[') {
            let body = &raw[1..raw.len() - 1];
            let split = body.rfind(';').unwrap();
            let inner = self.resolve_type_in(token, &body[..split], module)?;
            return Ok(format!("[{};{}]", inner, &body[split + 1..]));
        }
        if let Some((base, raw_arguments)) = split_generic(raw) {
            if base == "Option" || base == "Result" {
                let wanted = if base == "Option" { 1 } else { 2 };
                if raw_arguments.len() != wanted {
                    return fail(token, format!("{} expects {} type argument{}", base, wanted, if wanted == 1 { "" } else { "s" }));
                }
                let mut arguments = Vec::new();
                for argument in &raw_arguments {
                    arguments.push(self.resolve_type_in(token, argument.trim(), module)?);
                }
                return Ok(format!("{}<{}>", base, arguments.join(",")));
            }
            if !matches!(base.as_str(), "List" | "Box" | "Ptr") {
                let template = self.find_type_in(token, &base, module)?;
                let template = match template {
                    Some(t) if self.kind_of(&t) == Some("generic_struct") => t,
                    _ => return fail(token, format!("unsupported type {}", repr(raw))),
                };
                let mut arguments = Vec::new();
                for argument in &raw_arguments {
                    arguments.push(self.resolve_type_in(token, argument, module)?);
                }
                return self.instantiate_struct(token, &template, arguments);
            }
            let inner_raw = &raw[base.len() + 1..raw.len() - 1];
            return match self.resolve_type_in(token, inner_raw, module) {
                Ok(inner) => Ok(format!("{}<{}>", base, inner)),
                Err(_) => {
                    let label = if base == "List" { "list".to_string() } else { base.clone() };
                    fail(token, format!("unsupported {} element type {}", label, repr(inner_raw)))
                }
            };
        }
        if is_scalar(raw) {
            return Ok(raw.to_string());
        }
        let resolved = match self.find_type_in(token, raw, module)? {
            Some(r) => r,
            None => return fail(token, format!("unsupported type {}", repr(raw))),
        };
        if self.kind_of(&resolved) == Some("generic_struct") {
            return fail(token, format!("generic struct {} needs type arguments, like {}<...>", raw, raw));
        }
        Ok(resolved)
    }

    pub fn check_type(&mut self, token: &Token, typ: &str, allow_void: bool) -> CResult<()> {
        if let Some(inner) = typ.strip_prefix('&') {
            if !(is_list(inner) || self.is_struct(inner) || is_array(inner) || self.is_interface(inner)) {
                return fail(token, format!("type {} cannot be borrowed", inner));
            }
            if !self.is_interface(inner) {
                self.check_type(token, inner, false)?;
            }
            return Ok(());
        }
        if is_ptr(typ) || is_box(typ) {
            let inner = inner_type(typ).to_string();
            if !self.is_copyable(&inner) {
                let kind = if is_ptr(typ) { "Ptr" } else { "Box" };
                return fail(token, format!("unsupported {} element type {}", kind, repr(&inner)));
            }
            return self.check_type(token, &inner, false);
        }
        if crate::sums::is_sum(typ) {
            for part in crate::sums::sum_parts(typ) {
                if part == "void" || part.starts_with('&') {
                    return fail(token, format!("unsupported {} payload type {}", if crate::sums::is_option(typ) { "Option" } else { "Result" }, repr(&part)));
                }
                self.check_type(token, &part, false)?;
            }
            if !self.array_types.iter().any(|a| a == typ) {
                self.array_types.push(typ.to_string());
            }
            return Ok(());
        }
        if is_list(typ) {
            let element = list_element(typ).to_string();
            if element.starts_with('&') || !(self.is_copyable(&element) || self.is_owned(&element)) {
                return fail(token, format!("unsupported list element type {}", repr(&element)));
            }
            self.check_type(token, &element, false)?;
            self.list_elements.insert(element);
            return Ok(());
        }
        if is_array(typ) {
            let (inner, count) = array_parts(typ);
            if count <= 0 {
                return fail(token, "array length must be positive");
            }
            if !self.is_copyable(&inner) {
                return fail(token, format!("unsupported array element type {}", repr(&inner)));
            }
            self.check_type(token, &inner, false)?;
            if !self.array_types.iter().any(|a| a == typ) {
                self.array_types.push(typ.to_string());
            }
            return Ok(());
        }
        if self.is_interface(typ) {
            return fail(token, format!("interface {} can only be used through a borrow (&{})", typ, typ));
        }
        if typ == "void" && !allow_void {
            return fail(token, format!("unsupported type {}", repr(typ)));
        }
        if is_scalar(typ) || self.is_struct(typ) || self.is_enum(typ) {
            return Ok(());
        }
        fail(token, format!("unsupported type {}", repr(typ)))
    }

    pub fn type_suffix(&mut self, typ: &str) -> String {
        if typ == "i64" {
            return "i64".into();
        }
        let next = self.type_ids.len() + 1;
        let id = *self.type_ids.entry(typ.to_string()).or_insert(next);
        format!("t{}", id)
    }

    pub fn c_type(&mut self, typ: &str) -> String {
        if let Some(inner) = typ.strip_prefix('&') {
            if self.is_interface(inner) {
                return format!("EshDyn_{}", mangle(inner));
            }
            return format!("const {} *", self.c_type(inner));
        }
        if is_ptr(typ) || is_box(typ) {
            return format!("{} *", self.c_type(inner_type(typ)));
        }
        if is_list(typ) {
            return format!("EshList_{}", self.type_suffix(list_element(typ)));
        }
        if is_array(typ) {
            return format!("EshArr_{}", self.type_suffix(typ));
        }
        if crate::sums::is_option(typ) {
            return format!("EshOpt_{}", self.type_suffix(typ));
        }
        if crate::sums::is_result(typ) {
            return format!("EshRes_{}", self.type_suffix(typ));
        }
        if self.is_struct(typ) {
            return self.struct_info(typ).borrow().cname.clone();
        }
        if self.is_enum(typ) {
            return format!("esh_e_{}", mangle(typ));
        }
        scalar_c(typ).unwrap_or_else(|| panic!("no C type for {}", typ)).to_string()
    }

    pub fn list_function(&mut self, element: &str, method: &str) -> String {
        format!("esh_list_{}_{}", self.type_suffix(element), method)
    }

    pub fn drop_code(&mut self, typ: &str, cname: &str) -> Option<String> {
        if let Some(code) = Self::restore_code(typ, cname) {
            return Some(code);
        }
        if is_list(typ) {
            return Some(format!("{}(&{});", self.list_function(list_element(typ), "drop"), cname));
        }
        if is_box(typ) {
            return Some(format!("esh_heap_free({});", cname));
        }
        if self.is_struct(typ) && self.owned_struct(typ) {
            return Some(format!("{}(&{});", self.struct_drop(typ), cname));
        }
        if crate::sums::is_sum(typ) {
            return self.sum_drop(typ, cname);
        }
        None
    }

    pub fn struct_drop(&mut self, struct_name: &str) -> String {
        let info = self.struct_info(struct_name);
        let (cname, drop_method, fields) = {
            let info = info.borrow();
            let drop_method = info.methods.get("drop").map(|m| m.borrow().cname.clone());
            let fields: Vec<(String, String)> = info.fields.iter().map(|(n, (t, _))| (n.clone(), t.clone())).collect();
            (info.cname.clone(), drop_method, fields)
        };
        let name = format!("esh_drop_{}", &cname[6..]);
        if !self.drop_functions.contains(&name) {
            self.drop_functions.insert(name.clone(), None);
            let mut lines = Vec::new();
            if let Some(method) = drop_method {
                lines.push(format!("{}(value);", method));
            }
            for (field_name, typ) in fields.iter().rev() {
                if let Some(code) = self.drop_code(typ, &format!("value->esh_field_{}", field_name)) {
                    lines.push(code);
                }
            }
            let signature = format!("static void {}({} *value)", name, cname);
            self.drop_functions.insert(
                name.clone(),
                Some((format!("{};", signature), format!("{} {{\n{}\n}}", signature, lines.join("\n")))),
            );
        }
        name
    }

    /// The list's C type: a forward typedef and its body, so lists of lists
    /// can name each other in any order.
    pub fn list_typedef(&mut self, element: &str) -> (String, String) {
        if element == "i64" {
            return (String::new(), String::new());
        }
        let list_type = self.c_type(&format!("List<{}>", element));
        (
            format!("typedef struct {} {};", list_type, list_type),
            format!("struct {} {{ {} *data; int64_t length; int64_t capacity; }};", list_type, self.c_type(element)),
        )
    }

    /// The list's functions as (prototypes, definitions). Lists of owned
    /// elements drop each element in `drop`, `clear` and `set`.
    pub fn list_runtime(&mut self, element: &str) -> (String, String) {
        let suffix = self.type_suffix(element);
        let ct = self.c_type(element);
        let lt = self.c_type(&format!("List<{}>", element));
        let s = &suffix;
        let mut functions: Vec<(String, String)> = Vec::new();
        let drop_one = |compiler: &mut Self, place: &str| compiler.drop_code(element, place).unwrap_or_default();
        if element != "i64" {
            let each_drop = drop_one(self, "list->data[index]");
            let drop_all = if each_drop.is_empty() {
                String::new()
            } else {
                format!("for (int64_t index = 0; index < list->length; index++) {{ {} }}\n    ", each_drop)
            };
            let old_drop = drop_one(self, "list->data[index]");
            functions.push((format!("static __attribute__((unused)) {lt} esh_list_{s}_new(void)"), format!("return ({lt}){{ .data = NULL, .length = 0, .capacity = 0 }};")));
            functions.push((
                format!("static __attribute__((unused)) void esh_list_{s}_drop({lt} *list)"),
                format!("{drop_all}esh_heap_free(list->data);\n    list->data = NULL;\n    list->length = 0;\n    list->capacity = 0;"),
            ));
            functions.push((
                format!("static __attribute__((unused)) void esh_list_{s}_grow({lt} *list)"),
                format!(
                    "int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);\n    \
                     if ((uint64_t)capacity > SIZE_MAX / sizeof({ct})) esh_fail(\"list capacity overflow\");\n    \
                     {ct} *data = esh_heap_realloc(list->data, (size_t)capacity * sizeof({ct}));\n    \
                     if (!data) esh_fail(\"list allocation failed\");\n    list->data = data;\n    list->capacity = capacity;"
                ),
            ));
            functions.push((
                format!("static __attribute__((unused)) void esh_list_{s}_add({lt} *list, {ct} value)"),
                format!("if (list->length == list->capacity) esh_list_{s}_grow(list);\n    list->data[list->length++] = value;"),
            ));
            functions.push((
                format!("static __attribute__((unused)) {ct} esh_list_{s}_get(const {lt} *list, int64_t index)"),
                "if (index < 0 || index >= list->length) esh_fail(\"list index out of bounds\");\n    return list->data[index];".to_string(),
            ));
            functions.push((
                format!("static __attribute__((unused)) void esh_list_{s}_set({lt} *list, int64_t index, {ct} value)"),
                format!("if (index < 0 || index >= list->length) esh_fail(\"list index out of bounds\");\n    {old_drop}\n    list->data[index] = value;"),
            ));
            functions.push((
                format!("static __attribute__((unused)) {ct} esh_list_{s}_pop({lt} *list)"),
                "if (list->length == 0) esh_fail(\"cannot pop an empty list\");\n    return list->data[--list->length];".to_string(),
            ));
            functions.push((format!("static __attribute__((unused)) void esh_list_{s}_clear({lt} *list)"), format!("{drop_all}list->length = 0;")));
        }
        functions.push((
            format!("static __attribute__((unused)) {ct} *esh_list_{s}_at(const {lt} *list, int64_t index)"),
            "if (index < 0 || index >= list->length) esh_fail(\"list index out of bounds\");\n    return &list->data[index];".to_string(),
        ));
        functions.push((
            format!("static __attribute__((unused)) {ct} esh_list_{s}_remove({lt} *list, int64_t index)"),
            format!(
                "if (index < 0 || index >= list->length) esh_fail(\"list index out of bounds\");\n    \
                 {ct} value = list->data[index];\n    \
                 for (int64_t at = index; at + 1 < list->length; at++) list->data[at] = list->data[at + 1];\n    \
                 list->length--;\n    return value;"
            ),
        ));
        functions.push((
            format!("static __attribute__((unused)) void esh_list_{s}_insert({lt} *list, int64_t index, {ct} value)"),
            format!(
                "if (index < 0 || index > list->length) esh_fail(\"list index out of bounds\");\n    \
                 if (list->length == list->capacity) esh_list_{s}_grow(list);\n    \
                 for (int64_t at = list->length; at > index; at--) list->data[at] = list->data[at - 1];\n    \
                 list->data[index] = value;\n    list->length++;"
            ),
        ));
        functions.push((
            format!("static __attribute__((unused)) void esh_list_{s}_swap({lt} *list, int64_t a, int64_t b)"),
            format!(
                "if (a < 0 || a >= list->length || b < 0 || b >= list->length) esh_fail(\"list index out of bounds\");\n    \
                 {ct} value = list->data[a];\n    list->data[a] = list->data[b];\n    list->data[b] = value;"
            ),
        ));
        let prototypes: Vec<String> = functions.iter().map(|(signature, _)| format!("{};", signature)).collect();
        let definitions: Vec<String> =
            functions.iter().map(|(signature, body)| format!("{} {{\n    {}\n}}", signature, body)).collect();
        (prototypes.join("\n"), definitions.join("\n"))
    }

    // ----- generated numeric helpers ---------------------------------------

    pub fn int_helper(&mut self, op: &str, typ: &str) -> String {
        if typ == "i64" && matches!(op, "add" | "sub" | "mul" | "div" | "rem" | "neg") {
            return format!("esh_{}", op);
        }
        let name = format!("esh_{}_{}", op, typ);
        if self.helpers.contains(&name) {
            return name;
        }
        let ctype = scalar_c(typ).unwrap();
        let low = c_limits(typ).0;
        let signed = is_signed(typ);
        let bits = int_bits(typ);
        let body = match op {
            "add" | "sub" | "mul" => {
                format!("{} r; if (__builtin_{}_overflow(a, b, &r)) esh_fail(\"integer overflow\"); return r;", ctype, op)
            }
            "div" | "rem" => {
                let mut body = "if (!b) esh_fail(\"division by zero\");".to_string();
                if signed {
                    if op == "div" {
                        body += &format!(" if (a == {} && b == -1) esh_fail(\"integer overflow\");", low);
                    } else {
                        body += &format!(" if (a == {} && b == -1) return 0;", low);
                    }
                }
                let symbol = if op == "div" { "/" } else { "%" };
                body + &format!(" return ({})(a {} b);", ctype, symbol)
            }
            "neg" => format!("if (a == {}) esh_fail(\"integer overflow\"); return ({})-a;", low, ctype),
            "abs" => format!("if (a == {}) esh_fail(\"integer overflow\"); return a < 0 ? ({})-a : a;", low, ctype),
            "shl" | "shr" => {
                let check = if signed { format!("if (b < 0 || b >= {})", bits) } else { format!("if (b >= {})", bits) };
                let shifted = if op == "shl" { "(uint64_t)a << b" } else { "a >> b" };
                format!("{} esh_fail(\"shift amount out of range\"); return ({})({});", check, ctype, shifted)
            }
            _ => {
                let operator = match op {
                    "wrapping_add" => "+",
                    "wrapping_sub" => "-",
                    _ => "*",
                };
                format!("return ({})((uint64_t)a {} (uint64_t)b);", ctype, operator)
            }
        };
        let params = if op == "neg" || op == "abs" { format!("{} a", ctype) } else { format!("{} a, {} b", ctype, ctype) };
        self.helpers.insert(name.clone(), format!("static {} {}({}) {{ {} }}", ctype, name, params, body));
        name
    }

    pub fn convert(&mut self, source: &str, target: &str, code: &str) -> String {
        let target_c = scalar_c(target).unwrap();
        if is_int(source) && is_int(target) {
            let (source_low, source_high) = int_limits(source);
            let (target_low, target_high) = int_limits(target);
            if target_low <= source_low && source_high <= target_high {
                return format!("(({}){})", target_c, code);
            }
            let name = format!("esh_to_{}_{}", source, target);
            let (low, high) = c_limits(target);
            let (declaration, condition) = if is_signed(source) {
                let condition = if is_signed(target) {
                    format!("v < {} || v > {}", low, high)
                } else {
                    format!("v < 0 || (uint64_t)v > (uint64_t){}", high)
                };
                ("int64_t v = a;", condition)
            } else {
                ("uint64_t v = a;", format!("v > (uint64_t){}", high))
            };
            self.helpers.insert(
                name.clone(),
                format!(
                    "static {} {}({} a) {{ {} if ({}) esh_fail(\"integer value cannot be represented as {}\"); return ({})v; }}",
                    target_c, name, scalar_c(source).unwrap(), declaration, condition, target, target_c
                ),
            );
            return format!("{}({})", name, code);
        }
        if is_float(source) && is_int(target) {
            let name = format!("esh_to_{}_{}", source, target);
            let bits = int_bits(target) as i32;
            let condition = if is_signed(target) {
                let low = -(2f64.powi(bits - 1));
                let high = 2f64.powi(bits - 1);
                format!("!__builtin_isfinite(v) || v < {:?} || v >= {:?}", low, high)
            } else {
                format!("!__builtin_isfinite(v) || v <= -1.0 || v >= {:?}", 2f64.powi(bits))
            };
            self.helpers.insert(
                name.clone(),
                format!(
                    "static {} {}({} a) {{ double v = a; if ({}) esh_fail(\"{} value cannot be represented as {}\"); return ({})v; }}",
                    target_c, name, scalar_c(source).unwrap(), condition, source, target, target_c
                ),
            );
            return format!("{}({})", name, code);
        }
        format!("(({}){})", target_c, code)
    }

    // ----- variables -------------------------------------------------------

    pub fn lookup_local(&self, name: &str) -> Option<Binding> {
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Some(binding.clone());
            }
        }
        None
    }

    pub fn variable(&self, token: &Token) -> CResult<Binding> {
        match self.lookup_local(&token.text) {
            None => fail(token, format!("unknown variable {}", repr(&token.text))),
            Some(binding) if self.moved.contains(&binding.2) => {
                fail(token, format!("owned value {} was already moved", repr(&token.text)))
            }
            Some(binding) if self.moves.maybe.contains(&binding.2) => fail(
                token,
                format!("owned value {} may have been moved: it is moved on some path before this point", repr(&token.text)),
            ),
            Some(binding) => Ok(binding),
        }
    }

    pub fn bind(&mut self, token: &Token, typ: &str, mutable: bool) -> CResult<String> {
        let name = &token.text;
        if is_keyword(name)
            || RESERVED_TYPES.contains(&name.as_str())
            || RESERVED_FUNCTIONS.contains(&name.as_str())
            || self.scopes.last().unwrap().contains(name)
        {
            return fail(token, format!("duplicate or reserved name {}", repr(name)));
        }
        self.counter += 1;
        let cname = format!("esh_v{}", self.counter);
        self.scopes.last_mut().unwrap().insert(name.clone(), (typ.to_string(), mutable, cname.clone()));
        self.decl_tokens.insert(cname.clone(), token.clone());
        self.note_define(&cname, name);
        Ok(cname)
    }

    pub fn temp(&mut self, typ: &str, code: &str) -> String {
        self.counter += 1;
        let name = format!("esh_t{}", self.counter);
        let ctype = self.c_type(typ);
        self.prelude.push(format!("{} {} = {};", ctype, name, code));
        name
    }

    pub fn field_type(&self, token: &Token, struct_name: &str) -> CResult<String> {
        let info = self.struct_info(struct_name);
        let info = info.borrow();
        match info.fields.get(&token.text) {
            None => fail(token, format!("struct {} has no field {}", struct_name, repr(&token.text))),
            Some((typ, private)) => {
                if *private && self.current_struct.as_deref() != Some(struct_name) {
                    return fail(token, format!("field {} of {} is private", repr(&token.text), struct_name));
                }
                Ok(typ.clone())
            }
        }
    }

    // ----- literals and expected types -------------------------------------

    pub fn literal_code(&self, value: i128, typ: &str, token: &Token) -> CResult<String> {
        let (low, high) = int_limits(typ);
        if value < low || value > high {
            return fail(token, format!("integer literal exceeds {} range", typ));
        }
        if typ == "i64" {
            return Ok(if value == low { "INT64_MIN".into() } else { format!("INT64_C({})", value) });
        }
        let ctype = scalar_c(typ).unwrap();
        if is_signed(typ) {
            if value == low {
                return Ok(format!("({})", c_limits(typ).0));
            }
            return Ok(format!("(({})INT64_C({}))", ctype, value));
        }
        Ok(format!("(({})UINT64_C({}))", ctype, value))
    }

    pub fn float_literal(&self, token: &Token, typ: &str) -> CResult<String> {
        let text: String = token.text.chars().filter(|&c| c != '_').collect();
        let value: f64 = match text.parse() {
            Ok(v) => v,
            Err(_) => return fail(token, format!("invalid {} literal", typ)),
        };
        let limit = if typ == "f32" { 3.4028234663852886e38 } else { f64::INFINITY };
        if !(value < limit) {
            return fail(token, format!("{} literal is out of range", typ));
        }
        Ok(if typ == "f32" { format!("{}f", text) } else { text })
    }

    /// Compile `node` where a value of type `expected` is required.
    pub fn expect(&mut self, node: &Expr, expected: &str) -> CResult<Typed> {
        if let Some(value) = int_literal(node)? {
            if is_int(expected) {
                return Ok((expected.to_string(), self.literal_code(value, expected, node.token())?));
            }
        }
        if expected == "f32" {
            if let Expr::Float(token) = node {
                return Ok(("f32".into(), self.float_literal(token, "f32")?));
            }
            if let Expr::Unary(token, child) = node {
                if token.kind == "-" {
                    if let Expr::Float(inner) = child.as_ref() {
                        return Ok(("f32".into(), format!("(-{})", self.float_literal(inner, "f32")?)));
                    }
                }
            }
        }
        if matches!(node, Expr::ArrayLiteral(..) | Expr::ArrayRepeat(..)) && is_array(expected) {
            return self.array_value(node, Some(&array_parts(expected).0));
        }
        // `[a, b]` or `&[a, b]` where a `&List<T>` is expected.
        let literal = match node {
            Expr::Borrow(_, child) if matches!(child.as_ref(), Expr::ArrayLiteral(..)) => child.as_ref(),
            _ => node,
        };
        if let Expr::ArrayLiteral(token, items) = literal {
            if let Some(list_type) = expected.strip_prefix('&') {
                if is_list(list_type) {
                    return self.borrowed_list_literal(token, items, list_type);
                }
            }
        }
        // `[a, b]` where an owned `List<T>` is expected: a new list.
        if let Expr::ArrayLiteral(token, items) = node {
            if is_list(expected) {
                return self.owned_list_literal(token, items, expected);
            }
        }
        if let Expr::Call { token, .. } = node {
            if token.text == "Box" && is_box(expected) {
                return self.box_value(node, Some(inner_type(expected)));
            }
        }
        if crate::sums::is_sum(expected) {
            if let Some(value) = self.sum_value(node, Some(expected))? {
                return Ok(value);
            }
        }
        let (typ, code) = self.expression(node)?;
        let code = self.coerce(node.token(), &typ, &code, expected)?;
        Ok((expected.to_string(), code))
    }

    pub fn coerce(&mut self, token: &Token, actual: &str, code: &str, expected: &str) -> CResult<String> {
        if actual == expected {
            return Ok(code.to_string());
        }
        if expected.starts_with('&') && actual.starts_with('&') && self.is_interface(&expected[1..]) && self.is_struct(&actual[1..]) {
            let (interface, struct_name) = (&expected[1..], &actual[1..]);
            if self.implements(struct_name, interface) {
                let ctype = self.c_type(expected);
                return Ok(format!("(({}){{ .self = {}, .vt = &{} }})", ctype, code, self.vtable_name(struct_name, interface)));
            }
            return fail(token, format!("{} does not implement {}", struct_name, interface));
        }
        fail(token, format!("expected {}, found {}", expected, actual))
    }

    pub fn index_code(&mut self, node: &Expr) -> CResult<String> {
        let (typ, code) = self.expression(node)?;
        if !is_int(&typ) {
            return fail(node.token(), format!("expected i64 (or another integer type), found {}", typ));
        }
        Ok(if typ == "i64" { code } else { format!("(int64_t)({})", code) })
    }

    pub fn array_value(&mut self, node: &Expr, element: Option<&str>) -> CResult<Typed> {
        match node {
            Expr::ArrayLiteral(token, items) if items.is_empty() => fail(
                token,
                "an empty [] needs a known list type, such as `let xs: List<i64> = []`; fixed-size arrays cannot be empty",
            ),
            Expr::ArrayRepeat(token, value, count_token) => {
                let count = parse_int(count_token)?;
                let (typ, code) = match element {
                    Some(element) => self.expect(value, element)?,
                    None => self.expression(value)?,
                };
                let array_type = format!("[{};{}]", typ, count);
                self.check_type(token, &array_type, false)?;
                let value_name = self.temp(&typ, &code);
                self.counter += 1;
                let name = format!("esh_t{}", self.counter);
                let ctype = self.c_type(&array_type);
                self.prelude.push(format!("{} {};", ctype, name));
                self.prelude
                    .push(format!("for (int64_t esh_i = 0; esh_i < {}; esh_i++) {}.data[esh_i] = {};", count, name, value_name));
                Ok((array_type, name))
            }
            Expr::ArrayLiteral(token, items) => {
                let (typ, codes) = match element {
                    Some(element) => {
                        let mut codes = Vec::new();
                        for item in items {
                            codes.push(self.expect(item, element)?.1);
                        }
                        (element.to_string(), codes)
                    }
                    None => {
                        let (typ, first) = self.expression(&items[0])?;
                        let mut codes = vec![first];
                        for item in &items[1..] {
                            codes.push(self.expect(item, &typ)?.1);
                        }
                        (typ, codes)
                    }
                };
                let array_type = format!("[{};{}]", typ, items.len());
                self.check_type(token, &array_type, false)?;
                let ctype = self.c_type(&array_type);
                Ok((array_type, format!("(({}){{ .data = {{ {} }} }})", ctype, codes.join(", "))))
            }
            _ => unreachable!(),
        }
    }

    /// `f(["a", "b"])` where `f` takes `&List<str>`: the items go into a hidden
    /// list that lives until the end of the block and is borrowed.
    fn borrowed_list_literal(&mut self, token: &Token, items: &[Expr], list_type: &str) -> CResult<Typed> {
        // `expected` is already a resolved type.
        let list_type = list_type.to_string();
        let element = list_element(&list_type).to_string();
        if !self.is_copyable(&element) {
            return fail(
                token,
                format!("a [..] literal can stand for a &List<{}> only with copyable items; build the list first", element),
            );
        }
        if self.lazy_depth > 0 || self.scopes.is_empty() {
            return fail(
                token,
                "store this list in a variable first (a `while` condition or the right side of `&&`, `||` or `??` may run several times or not at all)",
            );
        }
        self.check_type(token, &list_type, false)?;
        let mut codes = Vec::with_capacity(items.len());
        for item in items {
            codes.push(self.expect(item, &element)?.1);
        }
        self.counter += 1;
        let hidden = Token::new("name", &format!("#list{}", self.counter), token.line, token.column, token.source.clone());
        let cname = self.bind(&hidden, &list_type, false)?;
        let ctype = self.c_type(&list_type);
        let new = self.list_function(&element, "new");
        let add = self.list_function(&element, "add");
        self.prelude.push(format!("{} {} = {}();", ctype, cname, new));
        for code in codes {
            self.prelude.push(format!("{}(&{}, {});", add, cname, code));
        }
        Ok((format!("&{}", list_type), format!("&{}", cname)))
    }

    /// A new `List<T>` from `[a, b, ...]`, built in a C temporary. Items are
    /// checked like arguments, so owned ones must be moved in. The setup
    /// runs in the prelude, which lazy contexts keep inside their branch.
    fn owned_list_literal(&mut self, token: &Token, items: &[Expr], list_type: &str) -> CResult<Typed> {
        let list_type = list_type.to_string();
        let element = list_element(&list_type).to_string();
        self.check_type(token, &list_type, false)?;
        let mut codes = Vec::with_capacity(items.len());
        for item in items {
            codes.push(self.expect(item, &element)?.1);
        }
        self.counter += 1;
        let name = format!("esh_t{}", self.counter);
        let ctype = self.c_type(&list_type);
        let new = self.list_function(&element, "new");
        let add = self.list_function(&element, "add");
        self.prelude.push(format!("{} {} = {}();", ctype, name, new));
        for code in codes {
            self.prelude.push(format!("{}(&{}, {});", add, name, code));
        }
        Ok((list_type, name))
    }

    pub fn box_value(&mut self, node: &Expr, element: Option<&str>) -> CResult<Typed> {
        let (token, args) = match node {
            Expr::Call { token, args, .. } => (token, args),
            _ => unreachable!(),
        };
        if args.len() != 1 {
            return fail(token, format!("Box expects 1 argument, found {}", args.len()));
        }
        let (value_type, value_code) = match element {
            Some(element) => self.expect(&args[0], element)?,
            None => self.expression(&args[0])?,
        };
        let box_type = format!("Box<{}>", value_type);
        self.check_type(args[0].token(), &box_type, false)?;
        let ctype = self.c_type(&value_type);
        self.counter += 1;
        let name = format!("esh_t{}", self.counter);
        self.prelude.push(format!("{} *{} = esh_alloc(1, sizeof({}));", ctype, name, ctype));
        self.prelude.push(format!("*{} = {};", name, value_code));
        Ok((box_type, name))
    }

    // ----- places: locals, fields, and indexes ------------------------------

    /// Resolve a chain rooted at a local variable without copying it.
    pub fn try_place(&mut self, node: &Expr) -> CResult<Option<Place>> {
        match node {
            Expr::Name(token) => {
                if self.lookup_local(&token.text).is_none() {
                    return Ok(None);
                }
                let (typ, mutable, cname) = self.variable(token)?;
                self.note_use(&cname, token);
                Ok(Some(Place { typ, code: cname, mutable, root: Some(token.clone()), lvalue: LValue::Yes }))
            }
            Expr::Field(_, base) | Expr::Index(_, base, _) => match self.try_place(base)? {
                None => Ok(None),
                Some(place) => Ok(Some(self.project(node, place)?)),
            },
            _ => Ok(None),
        }
    }

    pub fn project(&mut self, node: &Expr, base: Place) -> CResult<Place> {
        let Place { mut typ, mut code, mut mutable, root, lvalue } = base;
        if typ.starts_with('&') && (self.is_struct(&typ[1..]) || is_array(&typ[1..])) {
            typ = typ[1..].to_string();
            code = format!("(*{})", code);
            mutable = false;
        }
        if let Expr::Field(token, _) = node {
            if !self.is_struct(&typ) {
                return fail(token, format!("type {} has no field {}", typ, repr(&token.text)));
            }
            let field_type = self.field_type(token, &typ)?;
            return Ok(Place { typ: field_type, code: format!("{}.esh_field_{}", code, token.text), mutable, root, lvalue });
        }
        let (token, index_node) = match node {
            Expr::Index(token, _, index) => (token, index.as_ref()),
            _ => unreachable!(),
        };
        if is_array(&typ) {
            let (element, count) = array_parts(&typ);
            let index = self.index_code(index_node)?;
            return Ok(Place {
                typ: element,
                code: format!("{}.data[esh_index({}, INT64_C({}))]", code, index, count),
                mutable,
                root,
                lvalue,
            });
        }
        if is_list(&typ) || is_borrowed_list(&typ) {
            let borrowed = is_borrowed_list(&typ);
            if !borrowed && root.is_none() {
                return fail(token, "an owned list must be stored before indexing");
            }
            let element = list_element(if borrowed { &typ[1..] } else { &typ }).to_string();
            let index = self.index_code(index_node)?;
            let pointer = if borrowed { code.clone() } else { format!("&{}", code) };
            // Copyable elements are read by value; owned ones are used in place,
            // through a pointer to the element (a true lvalue).
            if !self.is_copyable(&element) {
                let at = format!("(*{}({}, {}))", self.list_function(&element, "at"), pointer, index);
                return Ok(Place { typ: element, code: at, mutable: mutable && !borrowed, root, lvalue: LValue::Yes });
            }
            let getter = format!("{}({}, {})", self.list_function(&element, "get"), pointer, index);
            return Ok(Place {
                typ: element.clone(),
                code: getter,
                mutable: mutable && !borrowed,
                root,
                lvalue: LValue::List { element, pointer, index },
            });
        }
        if is_ptr(&typ) {
            self.require_unsafe(token, "pointer indexing")?;
            let index = self.index_code(index_node)?;
            return Ok(Place {
                typ: inner_type(&typ).to_string(),
                code: format!("(*(esh_ptr_check({}), &{}[{}]))", code, code, index),
                mutable: true,
                root,
                lvalue: LValue::Yes,
            });
        }
        if typ == "str" {
            let index = self.index_code(index_node)?;
            return Ok(Place { typ: "i64".into(), code: format!("esh_str_byte_at({}, {})", code, index), mutable: false, root, lvalue: LValue::No });
        }
        fail(token, format!("type {} cannot be indexed", typ))
    }

    pub fn receiver(&mut self, node: &Expr) -> CResult<Place> {
        if let Some(place) = self.try_place(node)? {
            return Ok(place);
        }
        let (typ, code) = self.expression(node)?;
        let storable = (self.is_struct(&typ) && self.owned_struct(&typ)) || is_list(&typ);
        if storable && self.lazy_depth == 0 && !self.scopes.is_empty() {
            // Keep the value in a hidden local until the end of the block, so a
            // method can be called on it (and views into it stay valid).
            self.counter += 1;
            let token = node.token().clone();
            let hidden = Token::new("name", &format!("#value{}", self.counter), token.line, token.column, token.source.clone());
            let cname = self.bind(&hidden, &typ, false)?;
            let ctype = self.c_type(&typ);
            self.prelude.push(format!("{} {} = {};", ctype, cname, code));
            self.stored_receivers.insert(node as *const Expr, hidden.text.clone());
            return Ok(Place { typ, code: cname, mutable: false, root: Some(hidden), lvalue: LValue::Yes });
        }
        Ok(Place { typ, code, mutable: false, root: None, lvalue: LValue::No })
    }

    // ----- printing --------------------------------------------------------

    pub fn print_code(&self, typ: &str, code: &str, newline: bool) -> Option<String> {
        let end = if newline { "\\n" } else { "" };
        if is_signed(typ) {
            return Some(format!("printf(\"%\" PRId64 \"{}\", (int64_t)({}));", end, code));
        }
        if is_int(typ) {
            return Some(format!("printf(\"%\" PRIu64 \"{}\", (uint64_t)({}));", end, code));
        }
        match typ {
            "f64" => Some(format!("printf(\"%.17g{}\", {});", end, code)),
            "f32" => Some(format!("printf(\"%.9g{}\", (double)({}));", end, code)),
            "bool" => Some(if newline {
                format!("puts({} ? \"true\" : \"false\");", code)
            } else {
                format!("fputs({} ? \"true\" : \"false\", stdout);", code)
            }),
            "str" => Some(format!("esh_print_str({}, {});", code, newline)),
            _ => None,
        }
    }

    pub fn interpolated_print(&mut self, token: &Token) -> CResult<Vec<String>> {
        let value = string_value(token, &token.text[1..], "invalid interpolated string escape")?;
        let chars: Vec<char> = value.chars().collect();
        let (mut parts, mut literal, mut index) = (Vec::new(), String::new(), 0usize);
        let starts = |chars: &[char], at: usize, pattern: &str| -> bool {
            let p: Vec<char> = pattern.chars().collect();
            at + p.len() <= chars.len() && chars[at..at + p.len()] == p[..]
        };
        while index < chars.len() {
            if starts(&chars, index, "{{") {
                literal.push('{');
                index += 2;
                continue;
            }
            if starts(&chars, index, "}}") {
                literal.push('}');
                index += 2;
                continue;
            }
            if chars[index] == '{' {
                let end = match chars[index + 1..].iter().position(|&c| c == '}') {
                    Some(offset) => index + 1 + offset,
                    None => return fail(token, "unclosed interpolation placeholder"),
                };
                let expression_source: String = chars[index + 1..end].iter().collect::<String>().trim().to_string();
                if expression_source.is_empty() {
                    return fail(token, "interpolation placeholder cannot be empty");
                }
                if !literal.is_empty() {
                    parts.push(format!("esh_print_str(ESH_STR({}, {}), false);", c_string(&literal), literal.len()));
                    literal.clear();
                }
                let mut parser = Parser::new(lex(&expression_source, token.source.clone())?);
                let expression = parser.expression(0)?;
                if parser.current().kind != "eof" {
                    return fail(token, "invalid interpolation expression");
                }
                let (typ, code) = self.expression(&expression)?;
                match self.print_code(&typ, &code, false) {
                    Some(line) => parts.push(line),
                    None => return fail(token, format!("type {} cannot be interpolated", typ)),
                }
                index = end + 1;
                continue;
            }
            if chars[index] == '}' {
                return fail(token, "unmatched closing brace in interpolated string");
            }
            literal.push(chars[index]);
            index += 1;
        }
        if !literal.is_empty() {
            parts.push(format!("esh_print_str(ESH_STR({}, {}), false);", c_string(&literal), literal.len()));
        }
        parts.push("putchar('\\n');".into());
        Ok(parts)
    }

    // ----- expressions -----------------------------------------------------

    pub fn expression(&mut self, node: &Expr) -> CResult<Typed> {
        let (typ, code) = self.expression_code(node)?;
        if self.bc.is_some() {
            self.node_types.insert(node as *const Expr, typ.clone());
        }
        if matches!(node.kind(), "call" | "method" | "field" | "construct" | "binary" | "unary" | "index")
            && typ != "void"
            && !typ.starts_with('&')
        {
            let name = self.temp(&typ, &code);
            return Ok((typ, name));
        }
        Ok((typ, code))
    }

    fn expression_code(&mut self, node: &Expr) -> CResult<Typed> {
        match node {
            Expr::Int(token) => Ok(("i64".into(), self.literal_code(parse_int(token)?, "i64", token)?)),
            Expr::Float(token) => Ok(("f64".into(), self.float_literal(token, "f64")?)),
            Expr::Str(token) => {
                let value = string_value(token, &token.text, "invalid string escape")?;
                Ok(("str".into(), format!("ESH_STR({}, {})", c_string(&value), value.len())))
            }
            Expr::FStr(token) => fail(token, "interpolated strings are currently valid only in print"),
            Expr::Bool(token) => Ok(("bool".into(), token.kind.clone())),
            Expr::Name(token) => {
                if self.lookup_local(&token.text).is_some() {
                    let (typ, _, name) = self.variable(token)?;
                    self.note_use(&name, token);
                    if self.is_owned(&typ) {
                        return fail(token, "owned values cannot be copied; use move to transfer ownership");
                    }
                    return Ok((typ, name));
                }
                if token.text == "None" {
                    return Ok(self.sum_value(node, None)?.expect("None"));
                }
                if let Some(qualified) = self.find_value(token, &token.text)? {
                    if let Some(ValueEntry::Service(info)) = self.values.get(&qualified).cloned() {
                        return self.service_value(token, &info);
                    }
                    if let Some(ValueEntry::Const(info)) = self.values.get(&qualified).cloned() {
                        if !info.borrow().cname.is_empty() {
                            let i = info.borrow();
                            return Ok((i.typ.clone(), i.cname.clone()));
                        }
                        let (value, typ) = {
                            let info = info.borrow();
                            (info.node.value.clone(), info.typ.clone())
                        };
                        return self.expect(&value, &typ);
                    }
                }
                fail(token, format!("unknown variable {}", repr(&token.text)))
            }
            Expr::Move(token, child) => {
                let child_token = match child.as_ref() {
                    Expr::Name(t) => t,
                    _ => return fail(token, "move requires a named owned value"),
                };
                let (typ, _, name) = self.variable(child_token)?;
                if name == "(*esh_self)" {
                    return fail(token, "methods borrow self and cannot move it");
                }
                if !self.is_owned(&typ) {
                    return fail(token, format!("type {} does not own resources and does not need move", typ));
                }
                self.note_use(&name, child_token);
                self.note_move(&name, token);
                self.record_move(&name, token);
                Ok((typ, name))
            }
            Expr::Borrow(token, child) => {
                let place = match self.try_place(child)? {
                    Some(place) => Some(place),
                    // `&make()`: an owned result is kept in a hidden local (see receiver).
                    None => Some(self.receiver(child)?),
                };
                let place = match place {
                    Some(place) if matches!(place.lvalue, LValue::Yes) => place,
                    // `&Point(x: 1, y: 2)`, `&(a + b)`: a copyable value is kept
                    // in a hidden local until the end of the block.
                    Some(place)
                        if !place.typ.starts_with('&')
                            && !self.is_owned(&place.typ)
                            && self.lazy_depth == 0
                            && !self.scopes.is_empty() =>
                    {
                        self.counter += 1;
                        let hidden = Token::new(
                            "name",
                            &format!("#value{}", self.counter),
                            token.line,
                            token.column,
                            token.source.clone(),
                        );
                        let cname = self.bind(&hidden, &place.typ, false)?;
                        let ctype = self.c_type(&place.typ);
                        self.prelude.push(format!("{} {} = {};", ctype, cname, place.code));
                        Place { typ: place.typ, code: cname, mutable: false, root: Some(hidden), lvalue: LValue::Yes }
                    }
                    _ => return fail(token, "borrow requires a named value, field, array element, owned list element, or an owned result"),
                };
                let (typ, code) = (place.typ, place.code);
                if typ.starts_with('&') {
                    return Ok((typ, code));
                }
                if !(is_list(&typ) || self.is_struct(&typ) || is_array(&typ)) {
                    return fail(token, format!("type {} cannot be borrowed", typ));
                }
                let borrowed = if matches!(child.as_ref(), Expr::Name(_)) { format!("&{}", code) } else { format!("&({})", code) };
                Ok((format!("&{}", typ), borrowed))
            }
            Expr::ListNew(token, element) => {
                let list_type = self.resolve_type(token, &format!("List<{}>", element))?;
                self.check_type(token, &list_type, false)?;
                let function = self.list_function(list_element(&list_type), "new");
                Ok((list_type, format!("{}()", function)))
            }
            Expr::ArrayLiteral(..) | Expr::ArrayRepeat(..) => self.array_value(node, None),
            Expr::GenericCall(..) => self.generic_call(node),
            Expr::Construct { token, fields, type_args } => {
                let struct_name = self.find_type(token, &token.text)?;
                if let Some(s) = &struct_name {
                    if self.kind_of(s) == Some("generic_struct") {
                        return self.generic_construct(token, fields, type_args.as_ref(), s);
                    }
                }
                let struct_name = match struct_name {
                    Some(s) if self.is_struct(&s) => s,
                    _ => return fail(token, format!("unknown struct {}", repr(&token.text))),
                };
                if type_args.is_some() {
                    return fail(token, format!("struct {} is not generic", struct_name));
                }
                self.construct(token, &struct_name, fields, None)
            }
            Expr::TypeRef(token, _) => fail(token, "a type is not a value; call a static method like Type<...>.new()"),
            Expr::Field(token, receiver) | Expr::Index(token, receiver, _) => {
                if let (Expr::Field(..), Expr::Name(receiver_token)) = (node, receiver.as_ref()) {
                    if self.lookup_local(&receiver_token.text).is_none() {
                        if let Some(enum_name) = self.find_type(receiver_token, &receiver_token.text)? {
                            if self.is_enum(&enum_name) {
                                if !self.enum_variants(&enum_name).iter().any(|v| *v == token.text) {
                                    return fail(token, format!("enum {} has no variant {}", enum_name, repr(&token.text)));
                                }
                                return Ok((enum_name.clone(), format!("esh_enum_{}_{}", mangle(&enum_name), token.text)));
                            }
                        }
                    }
                }
                let place = match self.try_place(node)? {
                    Some(place) => place,
                    None => {
                        let (typ, code) = self.expression(receiver)?;
                        if self.is_owned(&typ) {
                            return fail(token, "an owned value must be stored before reading its fields");
                        }
                        self.project(node, Place { typ, code, mutable: false, root: None, lvalue: LValue::No })?
                    }
                };
                if self.is_owned(&place.typ) {
                    if let Expr::Index(_, _, index) = node {
                        if matches!(index.as_ref(), Expr::Name(name) if name.text.starts_with("#index")) {
                            return fail(
                                token,
                                format!("for ... in cannot copy out owned {} elements; loop over the indexes and use each in place: for i in 0..items.len() {{ items[i].method() }}", place.typ),
                            );
                        }
                    }
                    if matches!(node, Expr::Index(..)) {
                        return fail(
                            token,
                            "owned list elements cannot be copied out; use them in place (list[i].method()), or take them out with pop() or remove(i)",
                        );
                    }
                    return fail(token, "owned fields cannot be copied out; call methods on them instead");
                }
                Ok((place.typ, place.code))
            }
            Expr::Unary(..) => self.unary(node),
            Expr::Binary(..) => self.binary(node),
            Expr::Call { .. } => self.call(node),
            Expr::Method(..) => self.method(node),
            Expr::Try(token, inner) => self.try_expr(token, inner),
        }
    }

    fn unary(&mut self, node: &Expr) -> CResult<Typed> {
        let (token, child) = match node {
            Expr::Unary(token, child) => (token, child.as_ref()),
            _ => unreachable!(),
        };
        if let Some(value) = int_literal(node)? {
            return Ok(("i64".into(), self.literal_code(value, "i64", token)?));
        }
        if token.kind == "-" {
            if let Expr::Float(inner) = child {
                return Ok(("f64".into(), format!("(-{})", self.float_literal(inner, "f64")?)));
            }
        }
        let (typ, code) = self.expression(child)?;
        if token.kind == "!" {
            self.require(token, &typ, "bool")?;
            return Ok((typ, format!("(!{})", code)));
        }
        if token.kind == "~" {
            if !is_int(&typ) {
                self.require(token, &typ, "i64")?;
            }
            return Ok((typ.clone(), format!("(({})~{})", scalar_c(&typ).unwrap(), code)));
        }
        if is_float(&typ) {
            return Ok((typ, format!("(-{})", code)));
        }
        if is_signed(&typ) {
            let helper = self.int_helper("neg", &typ);
            return Ok((typ, format!("{}({})", helper, code)));
        }
        if is_int(&typ) {
            return fail(token, format!("cannot negate unsigned type {}", typ));
        }
        self.require(token, &typ, "i64")?;
        unreachable!()
    }

    fn is_float_literal(node: &Expr) -> bool {
        matches!(node, Expr::Float(_))
    }

    fn binary(&mut self, node: &Expr) -> CResult<Typed> {
        let (token, left, right) = match node {
            Expr::Binary(token, left, right) => (token, left.as_ref(), right.as_ref()),
            _ => unreachable!(),
        };
        let op = token.kind.as_str();
        if op == "??" {
            let (lt, lc) = match left {
                Expr::Name(name) if self.lookup_local(&name.text).is_some() => {
                    let place = self.try_place(left)?.expect("local");
                    (place.typ, place.code)
                }
                _ => self.expression(left)?,
            };
            if !crate::sums::is_sum(&lt) {
                return fail(token, format!("?? needs an Option or Result on its left, found {}", lt));
            }
            return self.sum_or(token, left, &lt, &lc, right);
        }
        if op == "&&" || op == "||" {
            let (lt, lc) = self.expression(left)?;
            self.require(token, &lt, "bool")?;
            let saved = std::mem::take(&mut self.prelude);
            self.lazy_depth += 1;
            let right_result = self.expression(right);
            self.lazy_depth -= 1;
            let (rt, rc) = right_result?;
            self.require(token, &rt, "bool")?;
            let right_steps = std::mem::replace(&mut self.prelude, saved);
            self.counter += 1;
            let name = format!("esh_t{}", self.counter);
            self.prelude.push(format!("bool {} = {};", name, lc));
            let guard = if op == "&&" { name.clone() } else { format!("!{}", name) };
            self.prelude.push(format!("if ({}) {{\n{}\n{} = {};\n}}", guard, right_steps.join("\n"), name, rc));
            return Ok(("bool".into(), name));
        }
        let literal_left = int_literal(left)?.is_some() || Self::is_float_literal(left);
        let literal_right = int_literal(right)?.is_some() || Self::is_float_literal(right);
        let (lt, lc, rt, rc);
        if literal_left && !literal_right {
            // Let a literal take the type of the other operand: `1 + small_u8`.
            let (t, c) = self.expression(right)?;
            rt = t;
            rc = c;
            let (t, c) = if is_numeric(&rt) { self.expect(left, &rt)? } else { self.expression(left)? };
            lt = t;
            lc = c;
        } else {
            let (t, c) = self.expression(left)?;
            lt = t;
            lc = c;
            let (t, c) = if is_numeric(&lt) || crate::sums::is_sum(&lt) { self.expect(right, &lt)? } else { self.expression(right)? };
            rt = t;
            rc = c;
        }
        self.require(token, &rt, &lt)?;
        if op == "==" || op == "!=" {
            if lt == "void" {
                return fail(token, "cannot compare void values");
            }
            if crate::sums::is_sum(&lt) {
                let not = if op == "!=" { "!" } else { "" };
                let test = self.sum_eq(token, &lt, &lc, &rc)?;
                return Ok(("bool".into(), format!("({}{})", not, test)));
            }
            if lt == "str" {
                let not = if op == "!=" { "!" } else { "" };
                return Ok(("bool".into(), format!("({}esh_str_eq({}, {}))", not, lc, rc)));
            }
            if !is_numeric(&lt) && lt != "bool" && !self.is_enum(&lt) && !is_ptr(&lt) {
                return fail(token, format!("type {} cannot be compared directly", lt));
            }
            return Ok(("bool".into(), format!("({} {} {})", lc, op, rc)));
        }
        if lt == "str" && matches!(op, "<" | ">" | "<=" | ">=") {
            // Byte order (for UTF-8 this is code point order).
            self.str_order_helper();
            return Ok(("bool".into(), format!("(esh_str_order({}, {}) {} 0)", lc, rc, op)));
        }
        if !is_numeric(&lt) {
            self.require(token, &lt, "i64")?;
        }
        if matches!(op, "<" | ">" | "<=" | ">=") {
            return Ok(("bool".into(), format!("({} {} {})", lc, op, rc)));
        }
        if matches!(op, "&" | "|" | "^" | "<<" | ">>") {
            if !is_int(&lt) {
                return fail(token, format!("bitwise operators require integers, found {}", lt));
            }
            if op == "<<" || op == ">>" {
                let helper = self.int_helper(if op == "<<" { "shl" } else { "shr" }, &lt);
                return Ok((lt, format!("{}({}, {})", helper, lc, rc)));
            }
            return Ok((lt.clone(), format!("(({})({} {} {}))", scalar_c(&lt).unwrap(), lc, op, rc)));
        }
        if is_float(&lt) {
            if op == "%" {
                return fail(token, format!("remainder is not supported for {}", lt));
            }
            return Ok((lt, format!("({} {} {})", lc, op, rc)));
        }
        let helper_name = match op {
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            "/" => "div",
            _ => "rem",
        };
        let helper = self.int_helper(helper_name, &lt);
        Ok((lt, format!("{}({}, {})", helper, lc, rc)))
    }

    pub fn is_literal(node: &Expr) -> CResult<bool> {
        if int_literal(node)?.is_some() || matches!(node, Expr::Float(_)) {
            return Ok(true);
        }
        if let Expr::Unary(token, child) = node {
            return Ok(token.kind == "-" && matches!(child.as_ref(), Expr::Float(_)));
        }
        Ok(false)
    }

    fn literal_default(node: &Expr) -> CResult<&'static str> {
        Ok(if int_literal(node)?.is_some() { "i64" } else { "f64" })
    }

    /// Infer type parameters by matching a declared type against an actual one.
    fn unify(&self, token: &Token, raw: &str, actual: &str, params: &[String], binding: &mut HashMap<String, String>) -> CResult<()> {
        if params.iter().any(|p| p == raw) {
            if let Some(existing) = binding.get(raw) {
                if existing != actual {
                    return fail(token, format!("type parameter {} would be both {} and {}", raw, existing, actual));
                }
            }
            binding.insert(raw.to_string(), actual.to_string());
            return Ok(());
        }
        if let Some(rest) = raw.strip_prefix('&') {
            if let Some(actual_rest) = actual.strip_prefix('&') {
                self.unify(token, rest, actual_rest, params, binding)?;
            }
            return Ok(());
        }
        if raw.starts_with('[') && is_array(actual) {
            let body = &raw[1..raw.len() - 1];
            let raw_inner = &body[..body.rfind(';').unwrap()];
            return self.unify(token, raw_inner, &array_parts(actual).0, params, binding);
        }
        if let (Some((_, raw_arguments)), Some((_, actual_arguments))) = (split_generic(raw), split_generic(actual)) {
            if raw_arguments.len() == actual_arguments.len() {
                for (raw_argument, actual_argument) in raw_arguments.iter().zip(actual_arguments.iter()) {
                    self.unify(token, raw_argument, actual_argument, params, binding)?;
                }
            }
        }
        Ok(())
    }

    /// Return (type arguments, precompiled values) for a generic call/construct.
    fn infer(
        &mut self,
        token: &Token,
        name: &str,
        type_params: &TypeParams,
        pairs: &[(String, &Expr)],
        explicit: Option<&Vec<String>>,
    ) -> CResult<(Vec<String>, Vec<Option<Typed>>)> {
        let params: Vec<String> = type_params.iter().map(|(p, _)| p.text.clone()).collect();
        if let Some(explicit) = explicit {
            let mut arguments = Vec::new();
            for raw in explicit {
                arguments.push(self.resolve_type(token, raw)?);
            }
            if arguments.len() != params.len() {
                return fail(token, format!("{} expects {} type arguments, found {}", name, params.len(), arguments.len()));
            }
            return Ok((arguments, vec![None; pairs.len()]));
        }
        let mut binding = HashMap::new();
        let mut compiled = Vec::new();
        for (raw, value) in pairs {
            if Self::is_literal(value)? {
                compiled.push(None);
                continue;
            }
            let (typ, code) = self.expression(value)?;
            self.unify(value.token(), raw, &typ, &params, &mut binding)?;
            compiled.push(Some((typ, code)));
        }
        for ((raw, value), done) in pairs.iter().zip(compiled.iter()) {
            if done.is_none() && params.contains(raw) && !binding.contains_key(raw) {
                binding.insert(raw.clone(), Self::literal_default(value)?.to_string());
            }
        }
        if let Some(missing) = params.iter().find(|p| !binding.contains_key(*p)) {
            return fail(token, format!("cannot infer type parameter {} of {}; write {}<...>(...)", missing, name, name));
        }
        Ok((params.iter().map(|p| binding[p].clone()).collect(), compiled))
    }

    pub fn check_bounds(&self, token: &Token, type_params: &TypeParams, arguments: &[String], module: &ModRef) -> CResult<()> {
        for ((param, bound), argument) in type_params.iter().zip(arguments.iter()) {
            let bound = match bound {
                Some(b) => b,
                None => continue,
            };
            let interface = self.find_type_in(bound, &bound.text, module)?;
            let group: Option<fn(&str) -> bool> = match bound.text.as_str() {
                "Number" => Some(is_numeric),
                "Integer" => Some(is_int),
                "Float" => Some(is_float),
                _ => None,
            };
            let satisfied = match (&interface, group) {
                (None, Some(check)) => check(argument),
                (Some(i), _) if self.is_interface(i) => self.is_struct(argument) && self.implements(argument, i),
                _ => return fail(bound, format!("{} is not an interface or Number/Integer/Float", repr(&bound.text))),
            };
            if !satisfied {
                return fail(token, format!("{} does not satisfy {}: {}", argument, param.text, bound.text));
            }
        }
        Ok(())
    }

    pub fn instantiate_struct(&mut self, token: &Token, template: &str, arguments: Vec<String>) -> CResult<String> {
        let key = format!("{}<{}>", template, arguments.join(","));
        if self.types.contains(&key) {
            return Ok(key);
        }
        let template_info = self.struct_info(template);
        let (decl, module) = {
            let t = template_info.borrow();
            (t.decl.clone(), t.module.clone())
        };
        let params = decl.type_params.clone();
        if arguments.len() != params.len() {
            return fail(token, format!("{} expects {} type arguments, found {}", template, params.len(), arguments.len()));
        }
        let subst: HashMap<String, String> = params.iter().map(|(p, _)| p.text.clone()).zip(arguments.iter().cloned()).collect();
        let id = self.next_generic_id();
        let info = Rc::new(RefCell::new(StructInfo {
            name: key.clone(),
            decl,
            module: module.clone(),
            fields: OrderedMap::default(),
            methods: OrderedMap::default(),
            implements: Vec::new(),
            cname: format!("esh_s_{}_g{}", mangle(template), id),
            subst: subst.clone(),
        }));
        self.types.insert(key.clone(), TypeEntry::Struct(info.clone()));
        let saved_module = std::mem::replace(&mut self.module, module.clone());
        let saved_subst = std::mem::replace(&mut self.type_subst, subst);
        let result = (|| -> CResult<()> {
            self.check_bounds(token, &params, &arguments, &module)?;
            self.resolve_struct_fields(&info)?;
            if !self.phase_ready {
                self.deferred.push(info.clone());
            } else {
                self.finish_struct(&info)?;
                self.queue_instance_methods(&info);
            }
            Ok(())
        })();
        self.module = saved_module;
        self.type_subst = saved_subst;
        result?;
        Ok(key)
    }

    /// Queue what a new generic instance needs at once (`drop`, interface
    /// methods for its vtables); the rest waits for a call.
    pub fn queue_instance_methods(&mut self, info: &SRef) {
        let (methods, implements) = {
            let i = info.borrow();
            (i.methods.iter().map(|(n, m)| (n.clone(), m.clone())).collect::<Vec<_>>(), i.implements.clone())
        };
        for (name, method) in methods {
            let needed = name == "drop"
                || implements.iter().any(|interface| self.interface_info(interface).borrow().methods.contains(&name));
            if needed {
                self.pending.push(method);
            } else {
                self.lazy_methods.insert(Rc::as_ptr(&method) as usize);
            }
        }
    }

    /// A method is being called: compile it if it was waiting.
    pub fn use_method(&mut self, info: &FRef) {
        if self.lazy_methods.remove(&(Rc::as_ptr(info) as usize)) {
            self.pending.push(info.clone());
        }
    }

    pub fn instantiate_func(&mut self, token: &Token, qualified: &str, arguments: Vec<String>) -> CResult<FRef> {
        let key = format!("{}<{}>", qualified, arguments.join(","));
        if let Some(info) = self.instances.get(&key) {
            return Ok(info.clone());
        }
        let template = match self.values.get(qualified) {
            Some(ValueEntry::GenericFunc(info)) | Some(ValueEntry::Func(info)) => info.clone(),
            _ => unreachable!(),
        };
        let (decl, module) = {
            let t = template.borrow();
            (t.decl.clone(), t.module.clone())
        };
        let params = decl.type_params.clone();
        if arguments.len() != params.len() {
            return fail(token, format!("{} expects {} type arguments, found {}", qualified, params.len(), arguments.len()));
        }
        let id = self.next_generic_id();
        let mut info = FuncInfo::new(key.clone(), decl.clone(), module.clone(), format!("esh_f_{}_g{}", mangle(qualified), id));
        info.subst = params.iter().map(|(p, _)| p.text.clone()).zip(arguments.iter().cloned()).collect();
        let subst = info.subst.clone();
        let info = Rc::new(RefCell::new(info));
        self.instances.insert(key, info.clone());
        let saved_module = std::mem::replace(&mut self.module, module.clone());
        let saved_subst = std::mem::replace(&mut self.type_subst, subst);
        let result = (|| -> CResult<()> {
            self.check_bounds(token, &params, &arguments, &module)?;
            let (params, result) = self.signature_types(&decl, &module)?;
            let mut info = info.borrow_mut();
            info.params = params;
            info.result = result;
            Ok(())
        })();
        self.module = saved_module;
        self.type_subst = saved_subst;
        result?;
        self.pending.push(info.clone());
        Ok(info)
    }

    fn generic_construct(&mut self, token: &Token, fields: &[(Token, Expr)], type_args: Option<&Vec<String>>, template: &str) -> CResult<Typed> {
        let decl = self.struct_info(template).borrow().decl.clone();
        let raw_fields: HashMap<String, String> = decl.fields.iter().map(|(t, raw, _)| (t.text.clone(), raw.clone())).collect();
        let mut pairs = Vec::new();
        for (field_token, value) in fields {
            match raw_fields.get(&field_token.text) {
                None => return fail(field_token, format!("struct {} has no field {}", template, repr(&field_token.text))),
                Some(raw) => pairs.push((raw.clone(), value)),
            }
        }
        let (arguments, compiled) = self.infer(token, template, &decl.type_params, &pairs, type_args)?;
        let struct_name = self.instantiate_struct(token, template, arguments)?;
        let mut precompiled = HashMap::new();
        for ((field_token, _), done) in fields.iter().zip(compiled.into_iter()) {
            if let Some(done) = done {
                precompiled.insert(field_token.text.clone(), done);
            }
        }
        self.construct(token, &struct_name, fields, Some(&precompiled))
    }

    pub fn construct(&mut self, token: &Token, struct_name: &str, fields: &[(Token, Expr)], precompiled: Option<&HashMap<String, Typed>>) -> CResult<Typed> {
        let info = self.struct_info(struct_name);
        let declared: Vec<(String, String, bool)> =
            info.borrow().fields.iter().map(|(n, (t, p))| (n.clone(), t.clone(), *p)).collect();
        if declared.iter().any(|(_, _, private)| *private) && self.current_struct.as_deref() != Some(struct_name) {
            return fail(token, format!("struct {} has private fields; construct it inside its own methods", struct_name));
        }
        let mut supplied: HashMap<String, String> = HashMap::new();
        for (field_token, value) in fields {
            if supplied.contains_key(&field_token.text) {
                return fail(field_token, format!("duplicate field {}", repr(&field_token.text)));
            }
            let expected = match declared.iter().find(|(n, _, _)| *n == field_token.text) {
                Some((_, t, _)) => t.clone(),
                None => return fail(field_token, format!("struct {} has no field {}", struct_name, repr(&field_token.text))),
            };
            let code = match precompiled.and_then(|p| p.get(&field_token.text)) {
                Some((actual, code)) => self.coerce(value.token(), actual, code, &expected)?,
                None => self.expect(value, &expected)?.1,
            };
            supplied.insert(field_token.text.clone(), code);
        }
        if let Some((missing, _, _)) = declared.iter().find(|(n, _, _)| !supplied.contains_key(n)) {
            return fail(token, format!("missing field {} for struct {}", repr(missing), struct_name));
        }
        let values: Vec<String> = declared.iter().map(|(n, _, _)| format!(".esh_field_{} = {}", n, supplied[n])).collect();
        let ctype = self.c_type(struct_name);
        if values.is_empty() {
            return Ok((struct_name.to_string(), format!("(({}){{ 0 }})", ctype)));
        }
        Ok((struct_name.to_string(), format!("(({}){{ {} }})", ctype, values.join(", "))))
    }

    fn generic_call(&mut self, node: &Expr) -> CResult<Typed> {
        let (token, type_argument, arguments) = match node {
            Expr::GenericCall(token, type_argument, arguments) => (token, type_argument, arguments),
            _ => unreachable!(),
        };
        let typ = self.resolve_type(token, type_argument)?;
        let name = token.text.as_str();
        if name == "size_of" || name == "align_of" {
            if !arguments.is_empty() {
                return fail(token, format!("{} expects 0 arguments, found {}", name, arguments.len()));
            }
            self.check_type(token, &typ, false)?;
            let operator = if name == "size_of" { "sizeof" } else { "_Alignof" };
            let ctype = self.c_type(&typ);
            return Ok(("usize".into(), format!("((uintptr_t){}({}))", operator, ctype)));
        }
        let pointer_type = format!("Ptr<{}>", typ);
        self.check_type(token, &pointer_type, false)?;
        let ctype = self.c_type(&typ);
        if name == "null" {
            if !arguments.is_empty() {
                return fail(token, format!("null expects 0 arguments, found {}", arguments.len()));
            }
            return Ok((pointer_type, format!("(({} *)NULL)", ctype)));
        }
        self.require_unsafe(token, name)?;
        if arguments.len() != 1 {
            return fail(token, format!("{} expects 1 argument, found {}", name, arguments.len()));
        }
        if name == "from_address" {
            let (_, address) = self.expect(&arguments[0], "usize")?;
            return Ok((pointer_type, format!("(({} *)(uintptr_t)({}))", ctype, address)));
        }
        let count = self.index_code(&arguments[0])?;
        Ok((pointer_type, format!("(({} *)esh_alloc({}, sizeof({})))", ctype, count, ctype)))
    }

    fn call(&mut self, node: &Expr) -> CResult<Typed> {
        let (token, args, type_args) = match node {
            Expr::Call { token, args, type_args } => (token, args, type_args),
            _ => unreachable!(),
        };
        let name = token.text.as_str();
        match name {
            "print" => return fail(token, "print is only valid as a statement"),
            "Some" | "Ok" | "Err" => return Ok(self.sum_value(node, None)?.expect("constructor")),
            "Box" => return self.box_value(node, None),
            "panic" => {
                if args.len() != 1 {
                    return fail(token, format!("panic expects 1 argument, found {}", args.len()));
                }
                let (_, message) = self.expect(&args[0], "str")?;
                return Ok(("void".into(), format!("esh_fail_str({})", message)));
            }
            "asm" => {
                self.require_unsafe(token, "asm")?;
                if args.len() != 1 || !matches!(args[0], Expr::Str(_)) {
                    return fail(token, "asm expects one string literal");
                }
                let Expr::Str(literal) = &args[0] else { unreachable!() };
                let text = string_value(literal, &literal.text, "invalid string escape")?;
                return Ok(("void".into(), format!("__asm__ volatile ({})", c_string(&text))));
            }
            "free" | "realloc" => {
                self.require_unsafe(token, name)?;
                let expected_count = if name == "free" { 1 } else { 2 };
                if args.len() != expected_count {
                    return fail(token, format!("{} expects {} arguments, found {}", name, expected_count, args.len()));
                }
                let target = &args[0];
                let named = match target {
                    Expr::Move(_, inner) => inner.as_ref(),
                    other => other,
                };
                if let Expr::Name(named_token) = named {
                    if self.lookup_local(&named_token.text).is_some() && is_box(&self.variable(named_token)?.0) {
                        return fail(target.token(), "Box values are freed automatically; free accepts Ptr<T>");
                    }
                }
                let (pointer_type, pointer_code) = self.expression(target)?;
                if !is_ptr(&pointer_type) {
                    return fail(target.token(), format!("expected Ptr<T>, found {}", pointer_type));
                }
                if name == "free" {
                    return Ok(("void".into(), format!("esh_heap_free({})", pointer_code)));
                }
                let count = self.index_code(&args[1])?;
                let ctype = self.c_type(inner_type(&pointer_type));
                return Ok((pointer_type, format!("(({} *)esh_realloc({}, {}, sizeof({})))", ctype, pointer_code, count, ctype)));
            }
            _ => {}
        }
        let qualified = match self.find_value(token, name)? {
            Some(q) => q,
            None => {
                if let Some(struct_name) = self.find_type(token, name)? {
                    if self.is_struct(&struct_name) {
                        if !args.is_empty() {
                            return fail(token, format!("struct {} is constructed with named fields, like {}(field: value)", struct_name, name));
                        }
                        return self.construct(token, &struct_name, &[], None);
                    }
                }
                return fail(token, format!("unknown function {}", repr(name)));
            }
        };
        let entry = self.values.get(&qualified).cloned().unwrap();
        match entry {
            ValueEntry::GenericFunc(info) => {
                let decl = info.borrow().decl.clone();
                self.check_call_uses(token, &info)?;
                if decl.params.len() != args.len() {
                    return fail(token, format!("{} expects {} arguments, found {}", name, decl.params.len(), args.len()));
                }
                self.check_borrow_move(token, args)?;
                let pairs: Vec<(String, &Expr)> = decl.params.iter().map(|(_, raw)| raw.clone()).zip(args.iter()).collect();
                let (arguments, compiled) = self.infer(token, name, &decl.type_params, &pairs, type_args.as_ref())?;
                let instance = self.instantiate_func(token, &qualified, arguments)?;
                let (params, result, cname) = {
                    let i = instance.borrow();
                    (i.params.clone(), i.result.clone(), i.cname.clone())
                };
                let mut codes = Vec::new();
                for ((value, done), (_, expected)) in args.iter().zip(compiled.into_iter()).zip(params.iter()) {
                    codes.push(match done {
                        None => self.expect(value, expected)?.1,
                        Some((typ, code)) => self.coerce(value.token(), &typ, &code, expected)?,
                    });
                }
                Ok((result, format!("{}({})", cname, codes.join(", "))))
            }
            ValueEntry::Func(info) => {
                if type_args.is_some() {
                    return fail(token, format!("function {} is not generic", repr(name)));
                }
                if info.borrow().decl.extern_symbol.is_some() {
                    self.require_unsafe(token, &format!("calling extern function {}", repr(name)))?;
                }
                self.call_args(token, &info, args, Vec::new())
            }
            ValueEntry::Const(_) | ValueEntry::Service(_) => fail(token, format!("{} is not a function", repr(name))),
        }
    }

    fn check_borrow_move(&self, token: &Token, arguments: &[Expr]) -> CResult<()> {
        let mut borrowed = BTreeSet::new();
        let mut moved = BTreeSet::new();
        for argument in arguments {
            match argument {
                Expr::Borrow(_, inner) => {
                    if let Expr::Name(t) = inner.as_ref() {
                        borrowed.insert(t.text.clone());
                    }
                }
                Expr::Move(_, inner) => {
                    if let Expr::Name(t) = inner.as_ref() {
                        moved.insert(t.text.clone());
                    }
                }
                _ => {}
            }
        }
        if let Some(shared) = borrowed.intersection(&moved).next() {
            return fail(token, format!("cannot borrow and move {} in the same call", repr(shared)));
        }
        Ok(())
    }

    pub fn call_args(&mut self, token: &Token, info: &FRef, arguments: &[Expr], prefix: Vec<String>) -> CResult<Typed> {
        self.check_call_uses(token, info)?;
        let (params, result, cname) = {
            let i = info.borrow();
            (i.params.clone(), i.result.clone(), i.cname.clone())
        };
        if params.len() != arguments.len() {
            return fail(token, format!("{} expects {} arguments, found {}", token.text, params.len(), arguments.len()));
        }
        self.check_borrow_move(token, arguments)?;
        let mut codes = prefix;
        for (argument, (_, expected)) in arguments.iter().zip(params.iter()) {
            codes.push(self.expect(argument, expected)?.1);
        }
        Ok((result, format!("{}({})", cname, codes.join(", "))))
    }

    fn method(&mut self, node: &Expr) -> CResult<Typed> {
        let (token, receiver, arguments) = match node {
            Expr::Method(token, receiver, arguments) => (token, receiver.as_ref(), arguments),
            _ => unreachable!(),
        };
        let name = token.text.as_str();
        let arity = |count: usize| -> CResult<()> {
            if arguments.len() != count {
                let message = if count == 1 {
                    format!("{} expects {} argument, found {}", name, count, arguments.len())
                } else {
                    format!("{} expects {} arguments, found {}", name, count, arguments.len())
                };
                return fail(token, message);
            }
            Ok(())
        };

        let mut static_struct = None;
        if let Expr::TypeRef(receiver_token, text) = receiver {
            let resolved = self.resolve_type(receiver_token, text)?;
            if !self.is_struct(&resolved) {
                return fail(receiver_token, format!("type {} has no static methods", resolved));
            }
            static_struct = Some(resolved);
        }
        if let Expr::Name(receiver_token) = receiver {
            if self.lookup_local(&receiver_token.text).is_none() {
                if receiver_token.text == "File" {
                    if self.freestanding {
                        return fail(token, "File requires a hosted build (not --freestanding)");
                    }
                    if name != "read_bytes" {
                        return fail(token, format!("File has no method {}", repr(name)));
                    }
                    arity(1)?;
                    let (_, path_code) = self.expect(&arguments[0], "str")?;
                    return Ok(("List<i64>".into(), format!("esh_file_read_bytes({})", path_code)));
                }
                if let Some(struct_name) = self.find_type(receiver_token, &receiver_token.text)? {
                    if self.kind_of(&struct_name) == Some("generic_struct") {
                        return fail(
                            receiver_token,
                            format!("generic struct {} needs type arguments, like {}<...>.{}()", struct_name, receiver_token.text, name),
                        );
                    }
                    if self.is_struct(&struct_name) {
                        static_struct = Some(struct_name);
                    }
                }
            }
        }
        if let Some(struct_name) = static_struct {
            let info = self.struct_info(&struct_name).borrow().methods.get(name).cloned();
            let info = match info {
                Some(info) => info,
                None => return fail(token, format!("type {} has no method {}", struct_name, repr(name))),
            };
            if !info.borrow().decl.is_static {
                return fail(token, format!("{} is an instance method; call it on a {} value", name, struct_name));
            }
            self.use_method(&info);
            self.check_private(token, &struct_name, &info)?;
            return self.call_args(token, &info, arguments, Vec::new());
        }

        let Place { typ, code, mutable, root, lvalue } = self.receiver(receiver)?;
        if self.bc.is_some() {
            self.receiver_types.insert(node as *const Expr, typ.clone());
        }

        if name == "hash" && (is_numeric(&typ) || typ == "bool" || typ == "str" || self.is_enum(&typ)) {
            arity(0)?;
            if typ == "str" {
                return Ok(("u64".into(), format!("esh_hash_str({})", code)));
            }
            if is_float(&typ) {
                return Ok(("u64".into(), format!("esh_hash_f64((double)({}))", code)));
            }
            return Ok(("u64".into(), format!("esh_hash_u64((uint64_t)({}))", code)));
        }
        if crate::sums::is_sum(&typ) {
            let in_place = root.is_some() && mutable && matches!(lvalue, LValue::Yes);
            return self.sum_method(token, receiver, &typ, &code, arguments, in_place);
        }
        if is_numeric(&typ) {
            return self.numeric_method(token, &typ, &code, arguments);
        }
        if is_box(&typ) {
            if root.is_none() {
                return fail(token, "an owned Box must be stored in a variable before calling methods here (a `while` condition or the right side of `&&`, `||` or `??` may run several times or not at all)");
            }
            let inner = inner_type(&typ).to_string();
            if name == "get" {
                arity(0)?;
                return Ok((inner, format!("(*{})", code)));
            }
            if name == "set" {
                arity(1)?;
                if !mutable {
                    return fail(token, "set requires a mutable Box");
                }
                let (_, value) = self.expect(&arguments[0], &inner)?;
                self.note_change(receiver, arguments, token);
                return Ok(("void".into(), format!("(*{} = {})", code, value)));
            }
            return fail(token, format!("type {} has no method {}", typ, repr(name)));
        }
        if is_ptr(&typ) {
            let inner = inner_type(&typ).to_string();
            let count = match name {
                "is_null" | "address" => 0,
                "get" | "offset" | "read_volatile" => 1,
                "set" | "write_volatile" => 2,
                "as_str" if inner == "u8" => arguments.len().min(1),
                _ => return fail(token, format!("type {} has no method {}", typ, repr(name))),
            };
            arity(count)?;
            if name == "as_str" {
                // A borrowed view: the bytes must stay alive. Without a length they
                // must be NUL-terminated.
                self.require_unsafe(token, "pointer as_str")?;
                if let Some(length) = arguments.first() {
                    let (_, length) = self.expect(length, "i64")?;
                    return Ok(("str".into(), format!("esh_str_from_parts({}, {})", code, length)));
                }
                return Ok(("str".into(), format!("esh_str_from_c((const char *)(esh_ptr_check({}), {}))", code, code)));
            }
            if name == "is_null" {
                return Ok(("bool".into(), format!("({} == NULL)", code)));
            }
            if name == "address" {
                return Ok(("usize".into(), format!("((uintptr_t){})", code)));
            }
            self.require_unsafe(token, &format!("pointer {}", name))?;
            let index = self.index_code(&arguments[0])?;
            if name == "offset" {
                return Ok((typ.clone(), format!("({} + {})", code, index)));
            }
            let ctype = self.c_type(&inner);
            let element = if name == "read_volatile" || name == "write_volatile" {
                format!("(*(esh_ptr_check({}), ({} volatile *)&{}[{}]))", code, ctype, code, index)
            } else {
                format!("(*(esh_ptr_check({}), &{}[{}]))", code, code, index)
            };
            if name == "get" || name == "read_volatile" {
                return Ok((inner, element));
            }
            let (_, value) = self.expect(&arguments[1], &inner)?;
            return Ok(("void".into(), format!("({} = {})", element, value)));
        }
        if is_list(&typ) || is_borrowed_list(&typ) {
            let borrowed = is_borrowed_list(&typ);
            let list_type = if borrowed { typ[1..].to_string() } else { typ.clone() };
            if !borrowed && root.is_none() {
                return fail(token, "an owned list must be stored in a variable before calling methods here (a `while` condition or the right side of `&&`, `||` or `??` may run several times or not at all)");
            }
            let element = list_element(&list_type).to_string();
            if let Some(done) = self.list_extra_method(token, receiver, arguments, &element, &code, borrowed, mutable)? {
                return Ok(done);
            }
            let count = match name {
                "len" | "pop" | "clear" => 0,
                "add" | "get" | "remove" => 1,
                "set" | "insert" | "swap" => 2,
                "slice_eq" if element == "i64" => 3,
                _ => return fail(token, format!("type {} has no method {}", typ, repr(name))),
            };
            if arguments.len() != count {
                return fail(token, format!("{} expects {} arguments, found {}", name, count, arguments.len()));
            }
            if name == "get" && !self.is_copyable(&element) {
                return fail(
                    token,
                    format!(
                        "get would copy an owned {}; use it in place with list[i], or take it out with pop() or remove(i)",
                        element
                    ),
                );
            }
            let changes = matches!(name, "add" | "set" | "pop" | "clear" | "remove" | "insert" | "swap");
            if changes && (borrowed || !mutable) {
                return fail(token, format!("{} requires a mutable list", name));
            }
            let expected: Vec<String> = match name {
                "add" => vec![element.clone()],
                "get" | "remove" => vec!["i64".into()],
                "set" | "insert" => vec!["i64".into(), element.clone()],
                "swap" => vec!["i64".into(), "i64".into()],
                "slice_eq" => vec!["i64".into(), "i64".into(), "str".into()],
                _ => vec![],
            };
            let mut compiled = Vec::new();
            for (argument, wanted) in arguments.iter().zip(expected.iter()) {
                compiled.push(self.expect(argument, wanted)?.1);
            }
            if changes {
                let stored: &[Expr] = match name {
                    "add" => &arguments[..],
                    "set" | "insert" => &arguments[1..],
                    _ => &[],
                };
                self.note_change(receiver, stored, token);
            }
            if name == "len" {
                return Ok(("i64".into(), format!("({}{}length)", code, if borrowed { "->" } else { "." })));
            }
            let pointer = if borrowed { code.clone() } else { format!("&{}", code) };
            if name == "slice_eq" {
                return Ok(("bool".into(), format!("esh_list_i64_slice_eq({}, {})", pointer, compiled.join(", "))));
            }
            let result = match name {
                "get" | "pop" | "remove" => element.clone(),
                _ => "void".to_string(),
            };
            let function = self.list_function(&element, name);
            let mut all = vec![pointer];
            all.extend(compiled);
            return Ok((result, format!("{}({})", function, all.join(", "))));
        }
        if is_array(&typ) || (typ.starts_with('&') && is_array(&typ[1..])) {
            if name != "len" {
                return fail(token, format!("type {} has no method {}", typ, repr(name)));
            }
            arity(0)?;
            return Ok(("i64".into(), format!("INT64_C({})", array_parts(typ.trim_start_matches('&')).1)));
        }
        if typ.starts_with('&') && self.is_interface(&typ[1..]) {
            let interface = typ[1..].to_string();
            let signature = self.interface_info(&interface).borrow().methods.get(name).cloned();
            let (params, result) = match signature {
                Some(s) => s,
                None => return fail(token, format!("interface {} has no method {}", interface, repr(name))),
            };
            if params.len() != arguments.len() {
                return fail(token, format!("{} expects {} arguments, found {}", name, params.len(), arguments.len()));
            }
            let mut codes = vec![format!("{}.self", code)];
            for (argument, (_, wanted)) in arguments.iter().zip(params.iter()) {
                codes.push(self.expect(argument, wanted)?.1);
            }
            return Ok((result, format!("{}.vt->m_{}({})", code, name, codes.join(", "))));
        }
        if self.is_struct(&typ) || (typ.starts_with('&') && self.is_struct(&typ[1..])) {
            let borrowed = typ.starts_with('&');
            let struct_name = if borrowed { typ[1..].to_string() } else { typ.clone() };
            let info = self.struct_info(&struct_name).borrow().methods.get(name).cloned();
            let info = match info {
                Some(info) => info,
                None => return fail(token, format!("type {} has no method {}", struct_name, repr(name))),
            };
            if name == "drop" {
                return fail(token, "drop() runs automatically when the owner leaves scope");
            }
            self.use_method(&info);
            self.check_private(token, &struct_name, &info)?;
            if !borrowed && root.is_none() && self.owned_struct(&struct_name) {
                return fail(token, "an owned value must be stored in a variable before calling methods here (a `while` condition or the right side of `&&`, `||` or `??` may run several times or not at all)");
            }
            let (is_static, is_mut) = {
                let d = &info.borrow().decl;
                (d.is_static, d.is_mut)
            };
            if is_static {
                return fail(token, format!("{} is a static method; call it as {}.{}(...)", name, struct_name, name));
            }
            if is_mut {
                if borrowed {
                    return fail(token, "cannot call a mut method through a read-only borrow");
                }
                if root.is_none() || !matches!(lvalue, LValue::Yes) || !mutable {
                    return fail(token, format!("mut method {} requires a mutable receiver (let mut)", repr(name)));
                }
            }
            let self_pointer = if borrowed {
                code.clone()
            } else if matches!(lvalue, LValue::Yes) {
                format!("&({})", code)
            } else {
                // A copy read from a list (or another non-lvalue): a compound
                // literal gives it an address for the length of the call.
                format!("(({}[1]){{{}}})", self.c_type(&struct_name), code)
            };
            let called = self.call_args(token, &info, arguments, vec![self_pointer])?;
            if is_mut {
                self.note_change(receiver, arguments, token);
            }
            return Ok(called);
        }
        if typ == "str" {
            return self.string_method(token, &code, arguments);
        }
        fail(token, format!("type {} has no method {}", typ, repr(name)))
    }

    /// (type, C name) when `value` is a plain owned local, else None.
    pub fn returned_local(&self, value: &Expr) -> CResult<Option<Typed>> {
        let token = match value {
            Expr::Name(token) => token,
            _ => return Ok(None),
        };
        if self.lookup_local(&token.text).is_none() {
            return Ok(None);
        }
        let (typ, _, cname) = self.variable(token)?;
        if !self.is_owned(&typ) || cname == "(*esh_self)" {
            return Ok(None);
        }
        Ok(Some((typ, cname)))
    }

    pub fn check_private(&self, token: &Token, struct_name: &str, info: &FRef) -> CResult<()> {
        if info.borrow().decl.private && self.current_struct.as_deref() != Some(struct_name) {
            return fail(token, format!("method {} of {} is private", repr(&token.text), struct_name));
        }
        Ok(())
    }

    fn numeric_method(&mut self, token: &Token, typ: &str, code: &str, arguments: &[Expr]) -> CResult<Typed> {
        let name = token.text.as_str();
        let arity = |count: usize| -> CResult<()> {
            if arguments.len() != count {
                return fail(token, format!("{} expects {} arguments, found {}", name, count, arguments.len()));
            }
            Ok(())
        };
        let target = if name.len() > 3 { &name[3..] } else { "" };
        if name.starts_with("to_") && is_numeric(target) && target != typ {
            arity(0)?;
            return Ok((target.to_string(), self.convert(typ, target, code)));
        }
        if name.starts_with("as_") && is_int(target) && is_int(typ) && target != typ {
            arity(0)?;
            return Ok((target.to_string(), format!("(({}){})", scalar_c(target).unwrap(), code)));
        }
        // Bit patterns of floats, for binary formats and hashing.
        if name == "to_bits" && is_float(typ) {
            arity(0)?;
            let (float, int, result) = if typ == "f64" { ("double", "uint64_t", "u64") } else { ("float", "uint32_t", "u32") };
            return Ok((result.into(), format!("((union {{ {} f; {} u; }}){{ .f = ({}) }}).u", float, int, code)));
        }
        if (name == "bits_to_f64" && typ == "u64") || (name == "bits_to_f32" && typ == "u32") {
            arity(0)?;
            let (float, int, result) = if typ == "u64" { ("double", "uint64_t", "f64") } else { ("float", "uint32_t", "f32") };
            return Ok((result.into(), format!("((union {{ {} f; {} u; }}){{ .u = ({}) }}).f", float, int, code)));
        }
        if (name == "rotate_left" || name == "rotate_right") && is_int(typ) && !is_signed(typ) {
            arity(1)?;
            let bits = int_bits(typ);
            let (_, amount) = self.expect(&arguments[0], "i64")?;
            let ct = scalar_c(typ).unwrap();
            let (first, second) = if name == "rotate_left" { ("<<", ">>") } else { (">>", "<<") };
            // The amount is taken modulo the width; no undefined shifts.
            let helper = format!("esh_{}_{}", if name == "rotate_left" { "rotl" } else { "rotr" }, typ);
            if !self.drop_functions.contains(&helper) {
                let signature = format!("static {ct} {h}({ct} v, int64_t amount)", ct = ct, h = helper);
                let body = format!(
                    "unsigned n = (unsigned)(amount & {m});\n    return n ? ({ct})((v {first} n) | (v {second} ({bits} - n))) : v;",
                    m = bits - 1, ct = ct, first = first, second = second, bits = bits
                );
                self.drop_functions.insert(helper.clone(), Some((format!("{};", signature), format!("{} {{\n    {}\n}}", signature, body))));
            }
            return Ok((typ.to_string(), format!("{}({}, {})", helper, code, amount)));
        }
        if name == "abs" && (!is_int(typ) || is_signed(typ)) {
            arity(0)?;
            if is_float(typ) {
                return Ok((typ.to_string(), format!("({} < 0 ? -{} : {})", code, code, code)));
            }
            let helper = self.int_helper("abs", typ);
            return Ok((typ.to_string(), format!("{}({})", helper, code)));
        }
        if name == "min" || name == "max" {
            arity(1)?;
            let (_, other) = self.expect(&arguments[0], typ)?;
            let operator = if name == "min" { "<" } else { ">" };
            return Ok((typ.to_string(), format!("({} {} {} ? {} : {})", code, operator, other, code, other)));
        }
        if name == "clamp" {
            arity(2)?;
            let (_, low) = self.expect(&arguments[0], typ)?;
            let (_, high) = self.expect(&arguments[1], typ)?;
            return Ok((typ.to_string(), format!("({c} < {l} ? {l} : ({c} > {h} ? {h} : {c}))", c = code, l = low, h = high)));
        }
        if matches!(name, "wrapping_add" | "wrapping_sub" | "wrapping_mul") && is_int(typ) {
            arity(1)?;
            let (_, other) = self.expect(&arguments[0], typ)?;
            let helper = self.int_helper(name, typ);
            return Ok((typ.to_string(), format!("{}({}, {})", helper, code, other)));
        }
        fail(token, format!("type {} has no method {}", typ, repr(name)))
    }

    fn string_method(&mut self, token: &Token, code: &str, arguments: &[Expr]) -> CResult<Typed> {
        let name = token.text.as_str();
        let count = match name {
            "len" | "as_ptr" => 0,
            "byte_at" | "starts_with" | "ends_with" | "contains" | "find" => 1,
            "slice" => 2,
            "slice_eq" => 3,
            _ => return fail(token, format!("type str has no method {}", repr(name))),
        };
        if arguments.len() != count {
            let plural = if count == 1 { "" } else { "s" };
            return fail(token, format!("{} expects {} argument{}, found {}", name, count, plural, arguments.len()));
        }
        match name {
            "len" => Ok(("i64".into(), format!("({}).len", code))),
            "as_ptr" => Ok(("Ptr<u8>".into(), format!("((uint8_t *)({}).ptr)", code))),
            // A view of part of the same bytes: no copy, bounds checked.
            "slice" => {
                let (_, start) = self.expect(&arguments[0], "i64")?;
                let (_, end) = self.expect(&arguments[1], "i64")?;
                Ok(("str".into(), format!("esh_str_slice({}, {}, {})", code, start, end)))
            }
            "find" => {
                let (_, needle) = self.expect(&arguments[0], "str")?;
                self.check_type(token, "Option<i64>", false)?;
                let helper = "esh_str_find_option";
                if !self.drop_functions.contains(helper) {
                    let ctype = self.c_type("Option<i64>");
                    let signature = format!("static {} {}(EshStr value, EshStr needle)", ctype, helper);
                    let body = format!("int64_t at = esh_str_find(value, needle);\n    return ({}){{ .some = at >= 0, .value = at < 0 ? 0 : at }};", ctype);
                    self.drop_functions.insert(helper.to_string(), Some((format!("{};", signature), format!("{} {{\n    {}\n}}", signature, body))));
                }
                Ok(("Option<i64>".into(), format!("{}({}, {})", helper, code, needle)))
            }
            "byte_at" => {
                let (_, index) = self.expect(&arguments[0], "i64")?;
                Ok(("i64".into(), format!("esh_str_byte_at({}, {})", code, index)))
            }
            "slice_eq" => {
                let (_, start) = self.expect(&arguments[0], "i64")?;
                let (_, length) = self.expect(&arguments[1], "i64")?;
                let (_, expected) = self.expect(&arguments[2], "str")?;
                Ok(("bool".into(), format!("esh_str_slice_eq({}, {}, {}, {})", code, start, length, expected)))
            }
            _ => {
                let (_, other) = self.expect(&arguments[0], "str")?;
                Ok(("bool".into(), format!("esh_str_{}({}, {})", name, code, other)))
            }
        }
    }

    pub fn vtable_name(&self, struct_name: &str, interface: &str) -> String {
        let cname = self.struct_info(struct_name).borrow().cname.clone();
        format!("esh_vt_{}_{}", &cname[6..], mangle(interface))
    }
}

#[allow(dead_code)]
pub fn compile_error(token: &Token, message: &str) -> CompileError {
    CompileError::new(token.clone(), message)
}
