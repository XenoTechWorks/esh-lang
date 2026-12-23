//! More built-in list methods: sorting, searching, copying, and editing.
//!
//! Each method becomes a small C helper per element type, generated on first
//! use. Methods that change the list need a mutable list; methods that copy
//! elements out (first, copy, extend, ...) need copyable elements.

use crate::ast::Expr;
use crate::lexer::Token;
use crate::compiler::{is_numeric, repr, Compiler, Typed};
use crate::error::{fail, CResult};

/// What a method needs from the element type.
#[derive(PartialEq)]
enum Needs {
    Anything,
    Copyable,
    Equality,
    Order,
    Number,
}

impl Compiler {
    /// Compile `list.name(arguments)` if `name` is one of these methods.
    #[allow(clippy::too_many_arguments)]
    pub fn list_extra_method(
        &mut self,
        token: &Token,
        receiver: &Expr,
        arguments: &[Expr],
        element: &str,
        code: &str,
        borrowed: bool,
        mutable: bool,
    ) -> CResult<Option<Typed>> {
        let name = token.text.as_str();
        let (count, needs, changes) = match name {
            "is_empty" => (0, Needs::Anything, false),
            "reverse" => (0, Needs::Anything, true),
            "truncate" => (1, Needs::Anything, true),
            "first" | "last" | "copy" => (0, Needs::Copyable, false),
            "extend" | "fill" => (1, Needs::Copyable, true),
            "contains" | "index_of" | "count" => (1, Needs::Equality, false),
            "dedup" => (0, Needs::Equality, true),
            "sort" | "sort_desc" => (0, Needs::Order, true),
            "is_sorted" | "min" | "max" => (0, Needs::Order, false),
            "binary_search" => (1, Needs::Order, false),
            "sum" => (0, Needs::Number, false),
            _ => return Ok(None),
        };
        if arguments.len() != count {
            let plural = if count == 1 { "" } else { "s" };
            return fail(token, format!("{} expects {} argument{}, found {}", name, count, plural, arguments.len()));
        }
        let copyable = self.is_copyable(element);
        let ordered = copyable && (is_numeric(element) || element == "str");
        let equality = copyable && self.eq_code(token, element, "a", "b")?.is_some();
        let fits = match needs {
            Needs::Anything => true,
            Needs::Copyable => copyable,
            Needs::Equality => equality,
            Needs::Order => ordered,
            Needs::Number => is_numeric(element),
        };
        if !fits {
            let why = match needs {
                Needs::Copyable => "elements that can be copied",
                Needs::Equality => "elements that can be compared with ==",
                Needs::Order => "numbers or str elements",
                _ => "number elements",
            };
            return fail(token, format!("{} needs {}; this list holds {}", repr(name), why, element));
        }
        if changes && (borrowed || !mutable) {
            return fail(token, format!("{} requires a mutable list", name));
        }
        let list_type = format!("List<{}>", element);
        let mut compiled = Vec::new();
        match name {
            "truncate" => compiled.push(self.expect(&arguments[0], "i64")?.1),
            "extend" => compiled.push(self.expect(&arguments[0], &format!("&{}", list_type))?.1),
            "fill" | "contains" | "index_of" | "count" | "binary_search" => {
                compiled.push(self.expect(&arguments[0], element)?.1)
            }
            _ => {}
        }
        if changes {
            let stored: &[Expr] = if name == "fill" { arguments } else { &[] };
            self.note_change(receiver, stored, token);
        }
        if name == "is_empty" {
            let access = if borrowed { "->" } else { "." };
            return Ok(Some(("bool".into(), format!("({}{}length == 0)", code, access))));
        }
        let pointer = if borrowed { code.to_string() } else { format!("&{}", code) };
        let result = match name {
            "first" | "last" | "min" | "max" => format!("Option<{}>", element),
            "index_of" | "binary_search" => "Option<i64>".to_string(),
            "copy" => list_type.clone(),
            "contains" | "is_sorted" => "bool".to_string(),
            "count" => "i64".to_string(),
            "sum" => element.to_string(),
            _ => "void".to_string(),
        };
        if result.starts_with("Option<") {
            self.check_type(token, &result, false)?;
        }
        if result == list_type {
            self.check_type(token, &list_type, false)?;
        }
        let helper = self.list_extra_helper(token, name, element, &result)?;
        let mut all = vec![pointer];
        all.extend(compiled);
        Ok(Some((result, format!("{}({})", helper, all.join(", ")))))
    }

    /// The C helper for one method and element type, generated once.
    fn list_extra_helper(&mut self, token: &Token, name: &str, element: &str, result: &str) -> CResult<String> {
        let suffix = self.type_suffix(element);
        let helper = format!("esh_listx_{}_{}", suffix, name);
        if self.drop_functions.contains(&helper) {
            return Ok(helper);
        }
        let ct = self.c_type(element);
        let lt = self.c_type(&format!("List<{}>", element));
        let rt = self.c_type(result);
        let eq = self.eq_code(token, element, "a", "b")?.unwrap_or_default();
        let less = |a: &str, b: &str| -> String {
            if element == "str" {
                format!("(esh_str_order({}, {}) < 0)", a, b)
            } else {
                format!("({} < {})", a, b)
            }
        };
        let some = |value: &str| format!("return ({}){{ .some = true, .value = {} }};", rt, value);
        let none = format!("return ({}){{ .some = false }};", rt);
        let (params, body) = match name {
            "reverse" => (
                format!("{} *list", lt),
                format!(
                    "for (int64_t low = 0, high = list->length - 1; low < high; low++, high--) {{\n        \
                     {ct} value = list->data[low];\n        list->data[low] = list->data[high];\n        list->data[high] = value;\n    }}"
                ),
            ),
            "truncate" => {
                let drop = self.drop_code(element, "list->data[index]").unwrap_or_default();
                (
                    format!("{} *list, int64_t length", lt),
                    format!(
                        "if (length < 0) esh_fail(\"cannot truncate to a negative length\");\n    \
                         if (length >= list->length) return;\n    \
                         for (int64_t index = length; index < list->length; index++) {{ {drop} }}\n    \
                         list->length = length;"
                    ),
                )
            }
            "first" => (format!("const {} *list", lt), format!("if (list->length == 0) {}\n    {}", none, some("list->data[0]"))),
            "last" => {
                (format!("const {} *list", lt), format!("if (list->length == 0) {}\n    {}", none, some("list->data[list->length - 1]")))
            }
            "copy" => (
                format!("const {} *list", lt),
                format!(
                    "{lt} out = {{ .data = NULL, .length = 0, .capacity = 0 }};\n    \
                     if (list->length == 0) return out;\n    \
                     out.data = esh_heap_realloc(NULL, (size_t)list->length * sizeof({ct}));\n    \
                     if (!out.data) esh_fail(\"list allocation failed\");\n    \
                     for (int64_t index = 0; index < list->length; index++) out.data[index] = list->data[index];\n    \
                     out.length = list->length;\n    out.capacity = list->length;\n    return out;"
                ),
            ),
            // `other` may be the list itself: read its data only after growing.
            "extend" => (
                format!("{} *list, const {} *other", lt, lt),
                format!(
                    "int64_t count = other->length;\n    \
                     if (count == 0) return;\n    \
                     int64_t needed = esh_add(list->length, count);\n    \
                     if (needed > list->capacity) {{\n        \
                     int64_t capacity = list->capacity == 0 ? 4 : list->capacity;\n        \
                     while (capacity < needed) capacity = esh_mul(capacity, 2);\n        \
                     if ((uint64_t)capacity > SIZE_MAX / sizeof({ct})) esh_fail(\"list capacity overflow\");\n        \
                     {ct} *data = esh_heap_realloc(list->data, (size_t)capacity * sizeof({ct}));\n        \
                     if (!data) esh_fail(\"list allocation failed\");\n        \
                     list->data = data;\n        list->capacity = capacity;\n    }}\n    \
                     for (int64_t index = 0; index < count; index++) list->data[list->length + index] = other->data[index];\n    \
                     list->length = needed;"
                ),
            ),
            "fill" => (
                format!("{} *list, {} value", lt, ct),
                "for (int64_t index = 0; index < list->length; index++) list->data[index] = value;".to_string(),
            ),
            "contains" => (
                format!("const {} *list, {} b", lt, ct),
                format!(
                    "for (int64_t index = 0; index < list->length; index++) {{\n        \
                     {ct} a = list->data[index];\n        if ({eq}) return true;\n    }}\n    return false;"
                ),
            ),
            "index_of" => (
                format!("const {} *list, {} b", lt, ct),
                format!(
                    "for (int64_t index = 0; index < list->length; index++) {{\n        \
                     {ct} a = list->data[index];\n        if ({eq}) {}\n    }}\n    {}",
                    some("index"),
                    none
                ),
            ),
            "count" => (
                format!("const {} *list, {} b", lt, ct),
                format!(
                    "int64_t total = 0;\n    for (int64_t index = 0; index < list->length; index++) {{\n        \
                     {ct} a = list->data[index];\n        if ({eq}) total++;\n    }}\n    return total;"
                ),
            ),
            "dedup" => (
                format!("{} *list", lt),
                format!(
                    "if (list->length < 2) return;\n    int64_t kept = 1;\n    \
                     for (int64_t index = 1; index < list->length; index++) {{\n        \
                     {ct} a = list->data[kept - 1];\n        {ct} b = list->data[index];\n        \
                     if (!({eq})) list->data[kept++] = b;\n    }}\n    list->length = kept;"
                ),
            ),
            // Merge sort: stable, O(n log n) always.
            "sort" | "sort_desc" => {
                let before = if name == "sort" { less("right[j]", "left[i]") } else { less("left[i]", "right[j]") };
                (
                    format!("{} *list", lt),
                    format!(
                        "int64_t n = list->length;\n    if (n < 2) return;\n    \
                         {ct} *scratch = esh_heap_realloc(NULL, (size_t)n * sizeof({ct}));\n    \
                         if (!scratch) esh_fail(\"list allocation failed\");\n    \
                         {ct} *from = list->data, *to = scratch;\n    \
                         for (int64_t width = 1; width < n; width *= 2) {{\n        \
                         for (int64_t start = 0; start < n; start += 2 * width) {{\n            \
                         int64_t middle = start + width < n ? start + width : n;\n            \
                         int64_t end = start + 2 * width < n ? start + 2 * width : n;\n            \
                         {ct} *left = from + start, *right = from + middle;\n            \
                         int64_t i = 0, j = 0, left_n = middle - start, right_n = end - middle, k = start;\n            \
                         while (i < left_n && j < right_n) {{\n                \
                         if ({before}) to[k++] = right[j++]; else to[k++] = left[i++];\n            }}\n            \
                         while (i < left_n) to[k++] = left[i++];\n            \
                         while (j < right_n) to[k++] = right[j++];\n        }}\n        \
                         {ct} *swap = from; from = to; to = swap;\n    }}\n    \
                         if (from != list->data) for (int64_t index = 0; index < n; index++) list->data[index] = from[index];\n    \
                         esh_heap_free(scratch);"
                    ),
                )
            }
            "is_sorted" => (
                format!("const {} *list", lt),
                format!(
                    "for (int64_t index = 1; index < list->length; index++) {{\n        \
                     if ({}) return false;\n    }}\n    return true;",
                    less("list->data[index]", "list->data[index - 1]")
                ),
            ),
            "min" | "max" => {
                let better = if name == "min" { less("list->data[index]", "best") } else { less("best", "list->data[index]") };
                (
                    format!("const {} *list", lt),
                    format!(
                        "if (list->length == 0) {}\n    {ct} best = list->data[0];\n    \
                         for (int64_t index = 1; index < list->length; index++) {{\n        \
                         if ({better}) best = list->data[index];\n    }}\n    {}",
                        none,
                        some("best")
                    ),
                )
            }
            // The first index holding `value` in a sorted list.
            "binary_search" => (
                format!("const {} *list, {} value", lt, ct),
                format!(
                    "int64_t low = 0, high = list->length;\n    \
                     while (low < high) {{\n        int64_t middle = low + (high - low) / 2;\n        \
                     if ({}) low = middle + 1; else high = middle;\n    }}\n    \
                     if (low < list->length && !({})) {}\n    {}",
                    less("list->data[middle]", "value"),
                    less("value", "list->data[low]"),
                    some("low"),
                    none
                ),
            ),
            "sum" => {
                let add = if element.starts_with('f') {
                    "total = total + list->data[index];".to_string()
                } else {
                    format!("total = {}(total, list->data[index]);", self.int_helper("add", element))
                };
                (
                    format!("const {} *list", lt),
                    format!("{ct} total = 0;\n    for (int64_t index = 0; index < list->length; index++) {add}\n    return total;"),
                )
            }
            _ => unreachable!(),
        };
        if element == "str" {
            self.str_order_helper();
        }
        let signature = format!("static {} {}({})", rt, helper, params);
        self.drop_functions
            .insert(helper.clone(), Some((format!("{};", signature), format!("{} {{\n    {}\n}}", signature, body))));
        Ok(helper)
    }

    /// `esh_str_order(a, b)`: negative, zero or positive, byte by byte.
    pub fn str_order_helper(&mut self) {
        let name = "esh_str_order";
        if self.drop_functions.contains(name) {
            return;
        }
        let signature = format!("static int {}(EshStr a, EshStr b)", name);
        let body = "int64_t n = a.len < b.len ? a.len : b.len;\n    \
                    for (int64_t i = 0; i < n; i++) if (a.ptr[i] != b.ptr[i]) return a.ptr[i] < b.ptr[i] ? -1 : 1;\n    return a.len < b.len ? -1 : a.len > b.len;";
        self.drop_functions.insert(name.to_string(), Some((format!("{};", signature), format!("{} {{\n    {}\n}}", signature, body))));
    }
}
