#!/usr/bin/env python3
"""Stage-zero ESH compiler. Python 3.10+, no third-party dependencies."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile


@dataclass(frozen=True)
class Token:
    kind: str
    text: str
    line: int
    column: int


class CompileError(Exception):
    def __init__(self, token: Token, message: str):
        self.token = token
        super().__init__(message)


KEYWORDS = set('func struct enum let mut move if else while match return true false import'.split())
PATTERN = re.compile(
    r'(?P<space>[ \t\r]+)|(?P<newline>\n)|(?P<comment>//[^\n]*|\#[^\n]*)'
    r'|(?P<string>"(?:[^"\\\n]|\\[^\n])*")|(?P<int>[0-9]+)'
    r'|(?P<name>[A-Za-z_][A-Za-z_0-9]*)'
    r'|(?P<symbol>->|=>|==|!=|<=|>=|&&|\|\||[(){}:.,;+*/%!=<>&-])'
)


def lex(source: str) -> list[Token]:
    tokens = []
    pos, line, column = 0, 1, 1
    while pos < len(source):
        match = PATTERN.match(source, pos)
        if not match:
            raise CompileError(Token('error', source[pos], line, column),
                               'unexpected character or unterminated string')
        kind, value = match.lastgroup, match.group()
        if kind not in ('space', 'comment'):
            tokens.append(Token(value if kind == 'symbol' or value in KEYWORDS else kind,
                                value, line, column))
        if kind == 'newline':
            line, column = line + 1, 1
        else:
            column += len(value)
        pos = match.end()
    tokens.append(Token('eof', '', line, column))
    return tokens


@dataclass
class Node:
    kind: str
    token: Token
    items: tuple = ()


class Parser:
    PRECEDENCE = {'||': 1, '&&': 2, '==': 3, '!=': 3, '<': 4, '>': 4,
                  '<=': 4, '>=': 4, '+': 5, '-': 5, '*': 6, '/': 6, '%': 6}

    def __init__(self, tokens):
        self.tokens, self.pos = tokens, 0
        self.struct_names = {
            tokens[index + 1].text
            for index, token in enumerate(tokens[:-1])
            if token.kind == 'struct' and tokens[index + 1].kind == 'name'
        }
        self.enum_names = {
            tokens[index + 1].text
            for index, token in enumerate(tokens[:-1])
            if token.kind == 'enum' and tokens[index + 1].kind == 'name'
        }

    @property
    def current(self):
        return self.tokens[self.pos]

    def take(self, kind=None):
        token = self.current
        if kind is not None and token.kind != kind:
            raise CompileError(token, f'expected {kind!r}, found {token.text!r}')
        self.pos += 1
        return token

    def accept(self, kind):
        if self.current.kind == kind:
            return self.take()
        return None

    def newlines(self):
        while self.accept('newline'):
            pass

    def end(self):
        if self.accept(';'):
            self.newlines()
        elif self.current.kind in ('newline', '}', 'eof'):
            self.newlines()
        else:
            raise CompileError(self.current, 'expected newline or semicolon')

    def type_ref(self):
        borrowed = bool(self.accept('&'))
        name = self.take('name')
        result = name.text
        if self.accept('<'):
            inner = self.type_ref()
            self.take('>')
            result = f'{result}<{inner}>'
        return f'&{result}' if borrowed else result

    def program(self):
        structs = []
        enums = []
        functions = []
        self.newlines()
        while self.current.kind != 'eof':
            if self.current.kind == 'import':
                raise CompileError(self.current, 'packages are not implemented in stage zero')
            if self.accept('struct'):
                name = self.take('name')
                self.newlines()
                self.take('{')
                self.newlines()
                fields = []
                while self.current.kind != '}':
                    field = self.take('name')
                    self.take(':')
                    fields.append((field, self.type_ref()))
                    if self.accept(','):
                        self.newlines()
                    else:
                        self.end()
                self.take('}')
                structs.append(Node('struct', name, tuple(fields)))
                self.newlines()
                continue
            if self.accept('enum'):
                name = self.take('name')
                self.newlines()
                self.take('{')
                self.newlines()
                variants = []
                while self.current.kind != '}':
                    variants.append(self.take('name'))
                    if self.accept(','):
                        self.newlines()
                    else:
                        self.end()
                self.take('}')
                enums.append(Node('enum', name, tuple(variants)))
                self.newlines()
                continue
            start = self.take('func')
            name = self.take('name')
            self.take('(')
            params = []
            if self.current.kind != ')':
                while True:
                    param = self.take('name')
                    self.take(':')
                    params.append((param, self.type_ref()))
                    if not self.accept(','):
                        break
            self.take(')')
            result = self.type_ref() if self.accept('->') else 'void'
            body = self.block()
            functions.append(Node('func', start, (name, params, result, body)))
            self.newlines()
        return structs, enums, functions

    def block(self):
        self.newlines()
        self.take('{')
        self.newlines()
        body = []
        while self.current.kind != '}':
            if self.current.kind == 'eof':
                raise CompileError(self.current, 'expected closing brace')
            body.append(self.statement())
            self.newlines()
        self.take('}')
        return body

    def statement(self):
        token = self.current
        if self.accept('let'):
            mutable = bool(self.accept('mut'))
            name = self.take('name')
            annotation = self.type_ref() if self.accept(':') else None
            self.take('=')
            value = self.expression()
            self.end()
            return Node('let', token, (name, mutable, annotation, value))
        if self.accept('return'):
            value = None if self.current.kind in (';', 'newline', '}') else self.expression()
            self.end()
            return Node('return', token, (value,))
        if self.accept('while'):
            condition = self.expression()
            return Node('while', token, (condition, self.block()))
        if self.accept('if'):
            condition = self.expression()
            yes = self.block()
            self.newlines()
            no = []
            if self.accept('else'):
                no = [self.statement()] if self.current.kind == 'if' else self.block()
            return Node('if', token, (condition, yes, no))
        if self.accept('match'):
            value = self.expression()
            self.newlines()
            self.take('{')
            self.newlines()
            arms = []
            while self.current.kind != '}':
                enum_name = self.take('name')
                self.take('.')
                variant = self.take('name')
                self.take('=>')
                body = self.block()
                arms.append((enum_name, variant, body))
                self.newlines()
                if self.accept(',') or self.accept(';'):
                    self.newlines()
            self.take('}')
            return Node('match', token, (value, tuple(arms)))
        if token.kind == 'name' and self.tokens[self.pos + 1].kind == '=':
            self.take()
            self.take('=')
            value = self.expression()
            self.end()
            return Node('assign', token, (value,))
        value = self.expression()
        self.end()
        return Node('expr', token, (value,))

    def expression(self, minimum=0):
        token = self.take()
        if token.kind in ('int', 'string', 'true', 'false'):
            left = Node(token.kind, token)
        elif token.kind in ('-', '!'):
            left = Node('unary', token, (self.expression(7),))
        elif token.kind == 'move':
            left = Node('move', token, (self.expression(7),))
        elif token.kind == '&':
            left = Node('borrow', token, (self.expression(7),))
        elif token.kind == '(':
            left = self.expression()
            self.take(')')
        elif token.kind == 'name':
            if token.text in self.enum_names and self.accept('.'):
                left = Node('enum_variant', token, (self.take('name'),))
            elif token.text == 'List' and self.accept('<'):
                element_type = self.type_ref()
                self.take('>')
                self.take('(')
                self.take(')')
                left = Node('list_new', token, (element_type,))
            elif token.text in self.struct_names and self.accept('('):
                fields = []
                if self.current.kind != ')':
                    while True:
                        field = self.take('name')
                        self.take(':')
                        fields.append((field, self.expression()))
                        if not self.accept(','):
                            break
                self.take(')')
                left = Node('construct', token, tuple(fields))
            elif self.accept('('):
                args = []
                if self.current.kind != ')':
                    while True:
                        args.append(self.expression())
                        if not self.accept(','):
                            break
                self.take(')')
                left = Node('call', token, tuple(args))
            else:
                left = Node('name', token)
        else:
            raise CompileError(token, 'expected expression')
        while self.accept('.'):
            method = self.take('name')
            if self.accept('('):
                args = []
                if self.current.kind != ')':
                    while True:
                        args.append(self.expression())
                        if not self.accept(','):
                            break
                self.take(')')
                left = Node('method', method, (left, tuple(args)))
            else:
                left = Node('field', method, (left,))
        while self.PRECEDENCE.get(self.current.kind, -1) >= minimum:
            operator = self.take()
            right = self.expression(self.PRECEDENCE[operator.kind] + 1)
            left = Node('binary', operator, (left, right))
        return left


C_TYPES = {
    'i64': 'int64_t',
    'bool': 'bool',
    'str': 'const char *',
    'void': 'void',
    'List<i64>': 'EshList_i64',
}
RUNTIME = r'''
#include <stdint.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
static void esh_fail(const char *message) { fprintf(stderr, "ESH runtime error: %s\n", message); exit(1); }
static int64_t esh_add(int64_t a, int64_t b) {
    if ((b > 0 && a > INT64_MAX-b) || (b < 0 && a < INT64_MIN-b)) esh_fail("integer overflow");
    return a+b;
}
static int64_t esh_sub(int64_t a, int64_t b) {
    if ((b < 0 && a > INT64_MAX+b) || (b > 0 && a < INT64_MIN+b)) esh_fail("integer overflow");
    return a-b;
}
static int64_t esh_mul(int64_t a, int64_t b) {
    if (a > 0 ? (b > 0 ? a > INT64_MAX/b : b < INT64_MIN/a) :
        (a < 0 ? (b > 0 ? a < INT64_MIN/b : b < 0 && a < INT64_MAX/b) : false)) esh_fail("integer overflow");
    return a*b;
}
static int64_t esh_div(int64_t a, int64_t b) {
    if (!b) esh_fail("division by zero");
    if (a == INT64_MIN && b == -1) esh_fail("integer overflow");
    return a/b;
}
static int64_t esh_rem(int64_t a, int64_t b) {
    if (!b) esh_fail("division by zero");
    if (a == INT64_MIN && b == -1) return 0;
    return a%b;
}
static int64_t esh_neg(int64_t a) {
    if (a == INT64_MIN) esh_fail("integer overflow");
    return -a;
}
static int64_t esh_str_len(const char *value) {
    size_t length = strlen(value);
    if (length > INT64_MAX) esh_fail("string length exceeds i64 range");
    return (int64_t)length;
}
static int64_t esh_str_byte_at(const char *value, int64_t index) {
    size_t length = strlen(value);
    if (index < 0 || (uint64_t)index >= (uint64_t)length) esh_fail("string byte index out of bounds");
    return (int64_t)(unsigned char)value[index];
}
static bool esh_str_slice_eq(const char *value, int64_t start, int64_t length,
                             const char *expected) {
    size_t value_length = strlen(value);
    size_t expected_length = strlen(expected);
    if (start < 0 || length < 0 || (uint64_t)start > (uint64_t)value_length ||
        (uint64_t)length > (uint64_t)value_length - (uint64_t)start)
        esh_fail("string slice out of bounds");
    if ((uint64_t)length != (uint64_t)expected_length) return false;
    return memcmp(value + start, expected, (size_t)length) == 0;
}
typedef struct {
    int64_t *data;
    int64_t length;
    int64_t capacity;
} EshList_i64;
static EshList_i64 esh_list_i64_new(void) {
    return (EshList_i64){ .data = NULL, .length = 0, .capacity = 0 };
}
static void esh_list_i64_drop(EshList_i64 *list) {
    free(list->data);
    list->data = NULL;
    list->length = 0;
    list->capacity = 0;
}
static void esh_list_i64_grow(EshList_i64 *list) {
    int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);
    if ((uint64_t)capacity > SIZE_MAX / sizeof(int64_t)) esh_fail("list capacity overflow");
    int64_t *data = realloc(list->data, (size_t)capacity * sizeof(int64_t));
    if (!data) esh_fail("list allocation failed");
    list->data = data;
    list->capacity = capacity;
}
static void esh_list_i64_add(EshList_i64 *list, int64_t value) {
    if (list->length == list->capacity) esh_list_i64_grow(list);
    list->data[list->length++] = value;
}
static int64_t esh_list_i64_get(const EshList_i64 *list, int64_t index) {
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    return list->data[index];
}
static void esh_list_i64_set(EshList_i64 *list, int64_t index, int64_t value) {
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    list->data[index] = value;
}
static int64_t esh_list_i64_pop(EshList_i64 *list) {
    if (list->length == 0) esh_fail("cannot pop an empty list");
    return list->data[--list->length];
}
static void esh_list_i64_clear(EshList_i64 *list) {
    list->length = 0;
}
static bool esh_list_i64_slice_eq(const EshList_i64 *list, int64_t start,
                                  int64_t length, const char *expected) {
    size_t expected_length = strlen(expected);
    if (start < 0 || length < 0 || start > list->length || length > list->length - start)
        esh_fail("byte-list slice out of bounds");
    if ((uint64_t)length != (uint64_t)expected_length) return false;
    for (int64_t index = 0; index < length; index++) {
        int64_t byte = list->data[start + index];
        if (byte < 0 || byte > 255 || byte != (int64_t)(unsigned char)expected[index]) return false;
    }
    return true;
}
static EshList_i64 esh_file_read_bytes(const char *path) {
    FILE *file = fopen(path, "rb");
    if (!file) esh_fail("could not open file");
    EshList_i64 bytes = esh_list_i64_new();
    int byte;
    while ((byte = fgetc(file)) != EOF) esh_list_i64_add(&bytes, (int64_t)(unsigned char)byte);
    if (ferror(file)) {
        fclose(file);
        esh_list_i64_drop(&bytes);
        esh_fail("could not read file");
    }
    if (fclose(file) != 0) {
        esh_list_i64_drop(&bytes);
        esh_fail("could not close file");
    }
    return bytes;
}
'''


class Compiler:
    def __init__(self, program):
        self.structs, self.enums, self.functions = program
        self.struct_fields = {}
        self.enum_variants = {}
        self.list_elements = {'i64'}
        self.signatures = {}
        self.scopes = []
        self.counter = 0
        self.prelude = []
        self.moved = set()
        self.moves_allowed = True

    def require(self, token, actual, expected):
        if actual != expected:
            raise CompileError(token, f'expected {expected}, found {actual}')

    def type_name(self, token, name, allow_void=False):
        if self.is_borrowed_list(name):
            self.type_name(token, name[1:])
            return self.c_type(name)
        if self.is_list(name):
            element = self.list_element(name)
            if element == 'void' or self.is_list(element):
                raise CompileError(token, f'unsupported list element type {element!r}')
            if element not in C_TYPES and element not in self.struct_fields and element not in self.enum_variants:
                raise CompileError(token, f'unsupported list element type {element!r}')
            self.list_elements.add(element)
            return self.c_type(name)
        if name not in C_TYPES and name not in self.struct_fields and name not in self.enum_variants:
            raise CompileError(token, f'unsupported type {name!r}')
        if name == 'void' and not allow_void:
            raise CompileError(token, f'unsupported type {name!r}')
        return self.c_type(name)

    def c_type(self, name):
        if self.is_borrowed_list(name):
            return f'const {self.c_type(name[1:])} *'
        if self.is_list(name):
            return f'EshList_{self.list_suffix(self.list_element(name))}'
        if name in self.enum_variants:
            return f'esh_e_{name}'
        return C_TYPES.get(name, f'esh_s_{name}')

    @staticmethod
    def is_list(name):
        return name.startswith('List<') and name.endswith('>')

    @staticmethod
    def list_element(name):
        return name[5:-1]

    @staticmethod
    def list_suffix(element):
        return element

    def is_owned(self, name):
        return self.is_list(name)

    def is_borrowed_list(self, name):
        return name.startswith('&') and self.is_list(name[1:])

    def list_function(self, element, method):
        return f'esh_list_{self.list_suffix(element)}_{method}'

    def list_runtime(self, element):
        if element == 'i64':
            return ''
        suffix = self.list_suffix(element)
        ctype = self.c_type(element)
        list_type = self.c_type(f'List<{element}>')
        return f'''typedef struct {{
    {ctype} *data;
    int64_t length;
    int64_t capacity;
}} {list_type};
static {list_type} esh_list_{suffix}_new(void) {{
    return ({list_type}){{ .data = NULL, .length = 0, .capacity = 0 }};
}}
static void esh_list_{suffix}_drop({list_type} *list) {{
    free(list->data);
    list->data = NULL;
    list->length = 0;
    list->capacity = 0;
}}
static void esh_list_{suffix}_grow({list_type} *list) {{
    int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);
    if ((uint64_t)capacity > SIZE_MAX / sizeof({ctype})) esh_fail("list capacity overflow");
    {ctype} *data = realloc(list->data, (size_t)capacity * sizeof({ctype}));
    if (!data) esh_fail("list allocation failed");
    list->data = data;
    list->capacity = capacity;
}}
static void esh_list_{suffix}_add({list_type} *list, {ctype} value) {{
    if (list->length == list->capacity) esh_list_{suffix}_grow(list);
    list->data[list->length++] = value;
}}
static {ctype} esh_list_{suffix}_get(const {list_type} *list, int64_t index) {{
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    return list->data[index];
}}
static void esh_list_{suffix}_set({list_type} *list, int64_t index, {ctype} value) {{
    if (index < 0 || index >= list->length) esh_fail("list index out of bounds");
    list->data[index] = value;
}}
static {ctype} esh_list_{suffix}_pop({list_type} *list) {{
    if (list->length == 0) esh_fail("cannot pop an empty list");
    return list->data[--list->length];
}}
static void esh_list_{suffix}_clear({list_type} *list) {{ list->length = 0; }}
'''

    def variable(self, token):
        for scope in reversed(self.scopes):
            if token.text in scope:
                value = scope[token.text]
                if value[2] in self.moved:
                    raise CompileError(token, f'owned value {token.text!r} was already moved')
                return value
        raise CompileError(token, f'unknown variable {token.text!r}')

    def bind(self, token, typ, mutable):
        if token.text in KEYWORDS or token.text == 'File' or token.text in self.scopes[-1]:
            raise CompileError(token, f'duplicate or reserved name {token.text!r}')
        self.counter += 1
        cname = f'esh_v{self.counter}'
        self.scopes[-1][token.text] = (typ, mutable, cname)
        return cname

    def expression(self, node):
        typ, code = self.expression_code(node)
        if node.kind in ('call', 'method', 'field', 'construct', 'binary', 'unary') and typ != 'void':
            self.counter += 1
            name = f'esh_t{self.counter}'
            self.prelude.append(f'{self.c_type(typ)} {name} = {code};')
            return typ, name
        return typ, code

    def expression_code(self, node):
        token, kind = node.token, node.kind
        if kind == 'int':
            if len(token.text.lstrip('0')) > 19:
                raise CompileError(token, 'integer literal exceeds i64 range')
            value = int(token.text.lstrip('0') or '0')
            if value > 2**63 - 1:
                raise CompileError(token, 'integer literal exceeds i64 range')
            return 'i64', f'INT64_C({value})'
        if kind == 'string':
            try:
                value = json.loads(token.text)
            except ValueError:
                raise CompileError(token, 'invalid string escape') from None
            if '\0' in value or any(0xD800 <= ord(c) <= 0xDFFF for c in value):
                raise CompileError(token, 'NUL and surrogate characters are unsupported in strings')
            # Octal escapes encode exact UTF-8 bytes without C escape ambiguities.
            return 'str', '"' + ''.join(f'\\{b:03o}' for b in value.encode('utf-8')) + '"'
        if kind in ('true', 'false'):
            return 'bool', kind
        if kind == 'name':
            typ, _, name = self.variable(token)
            if self.is_owned(typ):
                raise CompileError(token, 'owned values cannot be copied; use move to transfer ownership')
            return typ, name
        if kind == 'move':
            if not self.moves_allowed:
                raise CompileError(token, 'moves inside control flow are not implemented yet')
            child = node.items[0]
            if child.kind != 'name':
                raise CompileError(token, 'move requires a named owned value')
            typ, _, name = self.variable(child.token)
            if not self.is_owned(typ):
                raise CompileError(token, f'type {typ} does not own resources and does not need move')
            self.moved.add(name)
            return typ, name
        if kind == 'borrow':
            child = node.items[0]
            if child.kind != 'name':
                raise CompileError(token, 'borrow requires a named owned list')
            typ, _, name = self.variable(child.token)
            if not self.is_list(typ):
                raise CompileError(token, f'type {typ} cannot be borrowed as a list')
            return f'&{typ}', f'&{name}'
        if kind == 'enum_variant':
            if token.text not in self.enum_variants:
                raise CompileError(token, f'unknown enum {token.text!r}')
            variant = node.items[0]
            if variant.text not in self.enum_variants[token.text]:
                raise CompileError(variant, f'enum {token.text} has no variant {variant.text!r}')
            return token.text, f'esh_enum_{token.text}_{variant.text}'
        if kind == 'list_new':
            element_type = node.items[0]
            list_type = f'List<{element_type}>'
            self.type_name(token, list_type)
            return list_type, f'{self.list_function(element_type, "new")}()'
        if kind == 'construct':
            if token.text not in self.struct_fields:
                raise CompileError(token, f'unknown struct {token.text!r}')
            declared = self.struct_fields[token.text]
            supplied = {}
            for field, value in node.items:
                if field.text in supplied:
                    raise CompileError(field, f'duplicate field {field.text!r}')
                if field.text not in declared:
                    raise CompileError(field, f'struct {token.text} has no field {field.text!r}')
                actual, code = self.expression(value)
                self.require(value.token, actual, declared[field.text])
                supplied[field.text] = code
            missing = [name for name in declared if name not in supplied]
            if missing:
                raise CompileError(token, f'missing field {missing[0]!r} for struct {token.text}')
            values = ', '.join(f'.esh_field_{name} = {supplied[name]}' for name in declared)
            return token.text, f'({self.c_type(token.text)}){{ {values} }}'
        if kind == 'field':
            receiver_type, receiver_code = self.expression(node.items[0])
            if receiver_type not in self.struct_fields:
                raise CompileError(token, f'type {receiver_type} has no field {token.text!r}')
            fields = self.struct_fields[receiver_type]
            if token.text not in fields:
                raise CompileError(token, f'struct {receiver_type} has no field {token.text!r}')
            return fields[token.text], f'({receiver_code}.esh_field_{token.text})'
        if kind == 'unary':
            child = node.items[0]
            if token.kind == '-' and child.kind == 'int' and child.token.text.lstrip('0') == str(2**63):
                return 'i64', 'INT64_MIN'
            typ, code = self.expression(child)
            self.require(token, typ, 'bool' if token.kind == '!' else 'i64')
            return typ, f'(!{code})' if token.kind == '!' else f'esh_neg({code})'
        if kind == 'binary':
            lt, lc = self.expression(node.items[0])
            op = token.kind
            if op in ('&&', '||'):
                self.require(token, lt, 'bool')
                saved = self.prelude
                self.prelude = []
                rt, rc = self.expression(node.items[1])
                self.require(token, rt, 'bool')
                right_steps = self.prelude
                self.prelude = saved
                self.counter += 1
                name = f'esh_t{self.counter}'
                self.prelude.append(f'bool {name} = {lc};')
                guard = name if op == '&&' else f'!{name}'
                self.prelude.append(f'if ({guard}) {{\n' + '\n'.join(right_steps) + f'\n{name} = {rc};\n}}')
                return 'bool', name
            rt, rc = self.expression(node.items[1])
            self.require(token, rt, lt)
            if op in ('==', '!='):
                if lt == 'void':
                    raise CompileError(token, 'cannot compare void values')
                if lt == 'str':
                    return 'bool', f'(strcmp({lc}, {rc}) {op} 0)'
                if lt not in ('i64', 'bool') and lt not in self.enum_variants:
                    raise CompileError(token, f'type {lt} cannot be compared directly')
            else:
                self.require(token, lt, 'i64')
            helpers = {'+': 'add', '-': 'sub', '*': 'mul', '/': 'div', '%': 'rem'}
            if op in helpers:
                return 'i64', f'esh_{helpers[op]}({lc}, {rc})'
            return 'bool', f'({lc} {op} {rc})'
        if kind == 'call':
            if token.text == 'print':
                raise CompileError(token, 'print is only valid as a statement')
            if token.text not in self.signatures:
                raise CompileError(token, f'unknown function {token.text!r}')
            params, result = self.signatures[token.text]
            if len(params) != len(node.items):
                raise CompileError(token, f'{token.text} expects {len(params)} arguments, found {len(node.items)}')
            borrowed_names = {
                arg.items[0].token.text for arg in node.items
                if arg.kind == 'borrow' and arg.items[0].kind == 'name'
            }
            moved_names = {
                arg.items[0].token.text for arg in node.items
                if arg.kind == 'move' and arg.items[0].kind == 'name'
            }
            shared = borrowed_names & moved_names
            if shared:
                raise CompileError(token, f'cannot borrow and move {sorted(shared)[0]!r} in the same call')
            args = []
            for arg, (_, expected) in zip(node.items, params):
                actual, code = self.expression(arg)
                self.require(arg.token, actual, expected)
                args.append(code)
            return result, f'esh_f_{token.text}({", ".join(args)})'
        if kind == 'method':
            receiver, arguments = node.items
            if receiver.kind == 'name' and receiver.token.text == 'File':
                if token.text != 'read_bytes':
                    raise CompileError(token, f'File has no method {token.text!r}')
                if len(arguments) != 1:
                    raise CompileError(token, f'read_bytes expects 1 argument, found {len(arguments)}')
                path_type, path_code = self.expression(arguments[0])
                self.require(arguments[0].token, path_type, 'str')
                return 'List<i64>', f'esh_file_read_bytes({path_code})'
            if receiver.kind == 'name':
                receiver_type, receiver_mutable, receiver_code = self.variable(receiver.token)
            else:
                receiver_type, receiver_code = self.expression(receiver)
                receiver_mutable = False
            if self.is_list(receiver_type) or self.is_borrowed_list(receiver_type):
                borrowed = self.is_borrowed_list(receiver_type)
                list_type = receiver_type[1:] if borrowed else receiver_type
                if not borrowed and receiver.kind != 'name':
                    raise CompileError(token, 'an owned list must be stored before calling methods')
                element_type = self.list_element(list_type)
                method = token.text
                arity = {'len': 0, 'add': 1, 'get': 1, 'set': 2, 'pop': 0, 'clear': 0}
                if element_type == 'i64':
                    arity['slice_eq'] = 3
                if method not in arity:
                    raise CompileError(token, f'type {receiver_type} has no method {method!r}')
                if len(arguments) != arity[method]:
                    raise CompileError(token, f'{method} expects {arity[method]} arguments, found {len(arguments)}')
                if method in ('add', 'set', 'pop', 'clear') and (borrowed or not receiver_mutable):
                    raise CompileError(token, f'{method} requires a mutable list')
                compiled = []
                expected = {'add': [element_type], 'get': ['i64'],
                            'set': ['i64', element_type], 'len': [],
                            'pop': [], 'clear': [],
                            'slice_eq': ['i64', 'i64', 'str']}[method]
                for argument, argument_expected in zip(arguments, expected):
                    argument_type, argument_code = self.expression(argument)
                    self.require(argument.token, argument_type, argument_expected)
                    compiled.append(argument_code)
                if method == 'len':
                    access = '->' if borrowed else '.'
                    return 'i64', f'({receiver_code}{access}length)'
                pointer = receiver_code if borrowed else f'&{receiver_code}'
                if method == 'slice_eq':
                    return 'bool', f'esh_list_i64_slice_eq({pointer}, {compiled[0]}, {compiled[1]}, {compiled[2]})'
                if method == 'add':
                    return 'void', f'{self.list_function(element_type, "add")}({pointer}, {compiled[0]})'
                if method == 'get':
                    return element_type, f'{self.list_function(element_type, "get")}({pointer}, {compiled[0]})'
                if method == 'set':
                    return 'void', f'{self.list_function(element_type, "set")}({pointer}, {compiled[0]}, {compiled[1]})'
                if method == 'pop':
                    return element_type, f'{self.list_function(element_type, "pop")}({pointer})'
                return 'void', f'{self.list_function(element_type, "clear")}({pointer})'
            if receiver_type != 'str':
                raise CompileError(token, f'type {receiver_type} has no method {token.text!r}')
            if token.text == 'len':
                if arguments:
                    raise CompileError(token, f'len expects 0 arguments, found {len(arguments)}')
                return 'i64', f'esh_str_len({receiver_code})'
            if token.text == 'byte_at':
                if len(arguments) != 1:
                    raise CompileError(token, f'byte_at expects 1 argument, found {len(arguments)}')
                index_type, index_code = self.expression(arguments[0])
                self.require(arguments[0].token, index_type, 'i64')
                return 'i64', f'esh_str_byte_at({receiver_code}, {index_code})'
            if token.text == 'slice_eq':
                if len(arguments) != 3:
                    raise CompileError(token, f'slice_eq expects 3 arguments, found {len(arguments)}')
                start_type, start_code = self.expression(arguments[0])
                length_type, length_code = self.expression(arguments[1])
                expected_type, expected_code = self.expression(arguments[2])
                self.require(arguments[0].token, start_type, 'i64')
                self.require(arguments[1].token, length_type, 'i64')
                self.require(arguments[2].token, expected_type, 'str')
                return 'bool', f'esh_str_slice_eq({receiver_code}, {start_code}, {length_code}, {expected_code})'
            raise CompileError(token, f'type str has no method {token.text!r}')
        raise AssertionError(kind)

    def block(self, nodes, result, parameters=None):
        self.scopes.append({})
        if parameters:
            for token, typ in parameters:
                self.bind(token, typ, False)
        lines, returns = [], False
        for node in nodes:
            if returns:
                raise CompileError(node.token, 'unreachable statement after return')
            kind, token = node.kind, node.token
            self.prelude = []
            start = len(lines)
            if kind == 'let':
                name, mutable, annotation, value = node.items
                typ, code = self.expression(value)
                if self.is_borrowed_list(typ):
                    raise CompileError(name, 'borrowed lists cannot be stored yet')
                self.type_name(name, typ)
                if annotation:
                    self.type_name(name, annotation)
                    self.require(name, typ, annotation)
                cname = self.bind(name, typ, mutable)
                lines.append(f'{self.c_type(typ)} {cname} = {code};')
            elif kind == 'assign':
                typ, mutable, cname = self.variable(token)
                if not mutable:
                    raise CompileError(token, f'{token.text!r} is immutable; declare it with let mut')
                if self.is_owned(typ):
                    raise CompileError(token, 'owned values cannot be reassigned yet; use list methods')
                actual, code = self.expression(node.items[0])
                self.require(token, actual, typ)
                lines.append(f'{cname} = {code};')
            elif kind == 'return':
                value = node.items[0]
                actual, code = self.expression(value) if value else ('void', '')
                if value is not None and actual == 'void':
                    raise CompileError(token, 'void return must not have a value')
                self.require(token, actual, result)
                for scope in reversed(self.scopes):
                    for typ, _, cname in reversed(list(scope.values())):
                        if self.is_list(typ) and cname not in self.moved:
                            element = self.list_element(typ)
                            lines.append(f'{self.list_function(element, "drop")}(&{cname});')
                lines.append(f'return {code};')
                returns = True
            elif kind in ('if', 'while'):
                typ, condition = self.expression(node.items[0])
                self.require(token, typ, 'bool')
                condition_steps = self.prelude
                moves_allowed = self.moves_allowed
                self.moves_allowed = False
                yes, yes_returns = self.block(node.items[1], result)
                self.moves_allowed = moves_allowed
                self.prelude = condition_steps
                if kind == 'while':
                    lines.append('while (true) {\n' + '\n'.join(condition_steps) + f'\nif (!{condition}) break;\n{yes}\n}}')
                    self.prelude = []
                else:
                    lines.append(f'if ({condition}) {{\n{yes}\n}}')
                if kind == 'if' and node.items[2]:
                    saved = self.prelude
                    self.moves_allowed = False
                    no, no_returns = self.block(node.items[2], result)
                    self.moves_allowed = moves_allowed
                    self.prelude = saved
                    lines.append(f'else {{\n{no}\n}}')
                    returns = yes_returns and no_returns
            elif kind == 'match':
                value, arms = node.items
                value_type, value_code = self.expression(value)
                if value_type not in self.enum_variants:
                    raise CompileError(token, f'match requires an enum value, found {value_type}')
                condition_steps = self.prelude
                seen = set()
                compiled_arms = []
                arm_returns = []
                for enum_name, variant, body in arms:
                    if enum_name.text != value_type:
                        raise CompileError(enum_name, f'expected enum {value_type}, found {enum_name.text}')
                    if variant.text not in self.enum_variants[value_type]:
                        raise CompileError(variant, f'enum {value_type} has no variant {variant.text!r}')
                    if variant.text in seen:
                        raise CompileError(variant, f'duplicate match arm {value_type}.{variant.text}')
                    seen.add(variant.text)
                    self.prelude = condition_steps
                    moves_allowed = self.moves_allowed
                    self.moves_allowed = False
                    arm_code, arm_does_return = self.block(body, result)
                    self.moves_allowed = moves_allowed
                    compiled_arms.append((variant.text, arm_code))
                    arm_returns.append(arm_does_return)
                missing = [variant for variant in self.enum_variants[value_type] if variant not in seen]
                if missing:
                    raise CompileError(token, f'non-exhaustive match; missing {value_type}.{missing[0]}')
                self.prelude = condition_steps
                branches = []
                for index, (variant, arm_code) in enumerate(compiled_arms):
                    prefix = 'if' if index == 0 else 'else if'
                    branches.append(
                        f'{prefix} ({value_code} == esh_enum_{value_type}_{variant}) {{\n{arm_code}\n}}'
                    )
                branches.append('else { esh_fail("invalid enum value"); }')
                lines.append('\n'.join(branches))
                returns = all(arm_returns)
            elif kind == 'expr':
                expr = node.items[0]
                if expr.kind == 'call' and expr.token.text == 'print':
                    if len(expr.items) != 1:
                        raise CompileError(token, 'print expects exactly one argument')
                    typ, code = self.expression(expr.items[0])
                    if typ == 'i64':
                        lines.append(f'printf("%" PRId64 "\\n", {code});')
                    elif typ == 'bool':
                        lines.append(f'puts({code} ? "true" : "false");')
                    elif typ == 'str':
                        lines.append(f'puts({code});')
                    else:
                        raise CompileError(token, 'cannot print void')
                else:
                    if expr.kind == 'list_new':
                        raise CompileError(token, 'a new list must be stored in a variable')
                    expr_type, code = self.expression(expr)
                    if self.is_borrowed_list(expr_type):
                        raise CompileError(token, 'a borrow must be passed directly to a function')
                    if self.is_owned(expr_type):
                        raise CompileError(token, 'an owned result must be stored, returned, or moved')
                    lines.append(f'{code};')
            lines[start:start] = self.prelude
        if not returns:
            for typ, _, cname in reversed(list(self.scopes[-1].values())):
                if self.is_list(typ) and cname not in self.moved:
                    element = self.list_element(typ)
                    lines.append(f'{self.list_function(element, "drop")}(&{cname});')
        self.scopes.pop()
        return '\n'.join(lines), returns

    def compile(self):
        enum_definitions = []
        for enum in self.enums:
            name = enum.token
            if name.text in C_TYPES or name.text == 'List' or name.text in self.enum_variants:
                raise CompileError(name, f'duplicate or reserved enum {name.text!r}')
            variants = []
            for variant in enum.items:
                if variant.text in variants:
                    raise CompileError(variant, f'duplicate enum variant {variant.text!r}')
                variants.append(variant.text)
            if not variants:
                raise CompileError(name, 'enum requires at least one variant')
            self.enum_variants[name.text] = tuple(variants)
            members = ',\n'.join(
                f'    esh_enum_{name.text}_{variant} = {index}'
                for index, variant in enumerate(variants)
            )
            enum_definitions.append(f'typedef enum {{\n{members}\n}} {self.c_type(name.text)};')
        struct_definitions = []
        for struct in self.structs:
            name = struct.token
            if (name.text in C_TYPES or name.text == 'List' or
                    name.text in self.struct_fields or name.text in self.enum_variants):
                raise CompileError(name, f'duplicate or reserved struct {name.text!r}')
            fields = {}
            for field, typ in struct.items:
                if field.text in fields:
                    raise CompileError(field, f'duplicate field {field.text!r}')
                if typ not in ('i64', 'bool', 'str') and typ not in self.enum_variants:
                    raise CompileError(field, 'struct fields currently support only i64, bool, str, and enums')
                fields[field.text] = typ
            if not fields:
                raise CompileError(name, 'struct requires at least one field')
            self.struct_fields[name.text] = fields
            members = '\n'.join(
                f'    {self.c_type(typ)} esh_field_{field};'
                for field, typ in fields.items()
            )
            struct_definitions.append(f'typedef struct {{\n{members}\n}} {self.c_type(name.text)};')
        for function in self.functions:
            name, params, result, _ = function.items
            if name.text in self.signatures or name.text == 'print':
                raise CompileError(name, f'duplicate or reserved function {name.text!r}')
            self.type_name(name, result, allow_void=True)
            if self.is_borrowed_list(result):
                raise CompileError(name, 'functions cannot return borrowed lists yet')
            for param, typ in params:
                self.type_name(param, typ)
            self.signatures[name.text] = (params, result)
        if 'main' not in self.signatures:
            raise CompileError(Token('eof', '', 1, 1), 'program requires func main()')
        if self.signatures['main'] != ([], 'void'):
            raise CompileError(Token('name', 'main', 1, 1), 'main must have no parameters and no return type')
        declarations, definitions = [], []
        for function in self.functions:
            name, params, result, body = function.items
            # Parameter names use the same monotonically allocated IDs as block bindings.
            names = [f'{self.c_type(typ)} esh_v{self.counter + i + 1}' for i, (_, typ) in enumerate(params)]
            signature = f'{self.c_type(result)} esh_f_{name.text}({", ".join(names) or "void"})'
            declarations.append(signature + ';')
            code, returns = self.block(body, result, params)
            if result != 'void' and not returns:
                raise CompileError(name, 'function must return a value on every path')
            definitions.append(signature + ' {\n' + code + '\n}')
        list_definitions = [self.list_runtime(element) for element in sorted(self.list_elements)]
        return RUNTIME + '\n'.join(enum_definitions + struct_definitions + list_definitions + declarations + definitions) + '\nint main(void) { esh_f_main(); return 0; }\n'


def compile_source(source: str) -> str:
    return Compiler(Parser(lex(source)).program()).compile()


def main(argv=None):
    parser = argparse.ArgumentParser(description='ESH stage-zero native compiler')
    parser.add_argument('command', choices=['check', 'emit-c', 'build', 'run'])
    parser.add_argument('source', type=Path)
    parser.add_argument('-o', '--output', type=Path)
    parser.add_argument('--cc', default='cc', help='C compiler executable (default: cc)')
    args = parser.parse_args(argv)
    try:
        source = args.source.read_text(encoding='utf-8')
        if args.output and args.output.resolve() == args.source.resolve():
            raise OSError('output would overwrite the source file')
        code = compile_source(source)
        if args.command == 'check':
            return 0
        if args.command == 'emit-c':
            if args.output:
                args.output.write_text(code, encoding='utf-8')
            else:
                print(code, end='')
            return 0
        with tempfile.TemporaryDirectory(prefix='esh-') as temp:
            cfile = Path(temp) / 'program.c'
            cfile.write_text(code, encoding='utf-8')
            output = args.output.absolute() if args.output else (
                Path(temp) / 'program' if args.command == 'run' else Path(args.source.stem).absolute())
            if output == args.source.resolve():
                raise OSError('output would overwrite the source file')
            process = subprocess.run([args.cc, '-std=c11', '-O2', str(cfile), '-o', str(output)], check=False)
            if process.returncode:
                return process.returncode
            if args.command == 'run':
                return subprocess.run([str(output)], check=False).returncode
        return 0
    except CompileError as error:
        token = error.token
        print(f'{args.source}:{token.line}:{token.column}: error: {error}', file=sys.stderr)
        lines = source.splitlines()
        if 0 < token.line <= len(lines):
            print(lines[token.line - 1], file=sys.stderr)
            print(' ' * (token.column - 1) + '^', file=sys.stderr)
        return 1
    except (OSError, UnicodeError) as error:
        print(f'esh: error: {error}', file=sys.stderr)
        return 1
    except RecursionError:
        print('esh: error: source nesting exceeds stage-zero limit', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
