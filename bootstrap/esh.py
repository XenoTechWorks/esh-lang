#!/usr/bin/env python3
"""Stage-zero ESH compiler. Python 3.10+, no third-party dependencies.

ESH never uses a garbage collector: owned values are freed deterministically at
scope exit, and manual memory is available inside `unsafe` blocks.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

__version__ = '0.1.0'

# The directory that contains `std/`; package std.math lives in LIBRARY_ROOT/std/math.
LIBRARY_ROOT = Path(__file__).resolve().parent.parent


@dataclass(frozen=True)
class Token:
    kind: str
    text: str
    line: int
    column: int
    source: str | None = None


class CompileError(Exception):
    def __init__(self, token: Token, message: str):
        self.token = token
        super().__init__(message)


KEYWORDS = set(
    'func struct enum interface let mut move if else while for in break continue match '
    'return true false import package unsafe extern export const priv static packed'.split())
# Builtins that cannot be redefined as user functions, structs, or enums.
RESERVED_FUNCTIONS = {'print', 'panic', 'alloc', 'realloc', 'free', 'null', 'Box', 'asm',
                      'from_address', 'size_of', 'align_of'}
RESERVED_TYPES = {'List', 'Ptr', 'Box', 'File', 'self'}
GENERIC_BUILTINS = {'alloc', 'null', 'from_address', 'size_of', 'align_of'}

INT_TYPES = ('i8', 'i16', 'i32', 'i64', 'isize', 'u8', 'u16', 'u32', 'u64', 'usize')
SIGNED_TYPES = {'i8', 'i16', 'i32', 'i64', 'isize'}
FLOAT_TYPES = ('f32', 'f64')
NUMERIC_TYPES = INT_TYPES + FLOAT_TYPES
INT_BITS = {'i8': 8, 'u8': 8, 'i16': 16, 'u16': 16, 'i32': 32, 'u32': 32,
            'i64': 64, 'u64': 64, 'isize': 64, 'usize': 64}
C_LIMITS = {
    'i8': ('INT8_MIN', 'INT8_MAX'), 'i16': ('INT16_MIN', 'INT16_MAX'),
    'i32': ('INT32_MIN', 'INT32_MAX'), 'i64': ('INT64_MIN', 'INT64_MAX'),
    'isize': ('INTPTR_MIN', 'INTPTR_MAX'),
    'u8': ('0', 'UINT8_MAX'), 'u16': ('0', 'UINT16_MAX'), 'u32': ('0', 'UINT32_MAX'),
    'u64': ('0', 'UINT64_MAX'), 'usize': ('0', 'UINTPTR_MAX'),
}
SCALAR_C = {
    'i8': 'int8_t', 'i16': 'int16_t', 'i32': 'int32_t', 'i64': 'int64_t', 'isize': 'intptr_t',
    'u8': 'uint8_t', 'u16': 'uint16_t', 'u32': 'uint32_t', 'u64': 'uint64_t', 'usize': 'uintptr_t',
    'f32': 'float', 'f64': 'double', 'bool': 'bool', 'str': 'const char *', 'void': 'void',
}


def int_limits(typ):
    bits = INT_BITS[typ]
    if typ in SIGNED_TYPES:
        return -(2 ** (bits - 1)), 2 ** (bits - 1) - 1
    return 0, 2 ** bits - 1


def qualify(package, name):
    return f'{package}.{name}' if package else name


def mangle(qualified):
    return ''.join(f'{len(part)}{part}' for part in qualified.split('.'))


PATTERN = re.compile(
    r'(?P<space>[ \t\r]+)|(?P<newline>\n)|(?P<comment>//[^\n]*|\#[^\n]*)'
    r'|(?P<fstring>f"(?:[^"\\\n]|\\[^\n])*")|(?P<string>"(?:[^"\\\n]|\\[^\n])*")'
    r'|(?P<float>[0-9][0-9_]*\.[0-9][0-9_]*(?:[eE][+-]?[0-9]+)?|[0-9][0-9_]*[eE][+-]?[0-9]+)'
    r'|(?P<int>0[xX][0-9A-Fa-f_]+|0[bB][01_]+|[0-9][0-9_]*)'
    r'|(?P<name>[A-Za-z_][A-Za-z_0-9]*)'
    r'|(?P<symbol>->|=>|==|!=|<=|>=|&&|\|\||<<|>>|\.\.|[(){}\[\]:.,;+*/%!=<>&|^~-])'
)


def lex(source: str, filename: str | None = None) -> list[Token]:
    tokens = []
    pos, line, column = 0, 1, 1
    while pos < len(source):
        match = PATTERN.match(source, pos)
        if not match:
            raise CompileError(Token('error', source[pos], line, column, filename),
                               'unexpected character or unterminated string')
        kind, value = match.lastgroup, match.group()
        if kind not in ('space', 'comment'):
            tokens.append(Token(value if kind == 'symbol' or value in KEYWORDS else kind,
                                value, line, column, filename))
        if kind == 'newline':
            line, column = line + 1, 1
        else:
            column += len(value)
        pos = match.end()
    tokens.append(Token('eof', '', line, column, filename))
    return tokens


def parse_int(token):
    text = token.text.replace('_', '')
    if len(text) > 40 or not text:
        raise CompileError(token, 'integer literal exceeds i64 range')
    if text[:2].lower() in ('0x', '0b'):
        return int(text, 0)
    return int(text, 10)


@dataclass
class Node:
    kind: str
    token: Token
    items: tuple = ()
    type_args: tuple | None = None


@dataclass
class FuncDecl:
    name: Token
    params: list
    result: str
    body: list | None
    export: bool = False
    extern: str | None = None
    is_static: bool = False
    is_mut: bool = False
    private: bool = False
    type_params: list = field(default_factory=list)


@dataclass
class StructDecl:
    name: Token
    fields: list
    methods: list
    implements: list
    packed: bool = False
    type_params: list = field(default_factory=list)


@dataclass
class ModuleAst:
    path: Path | None = None
    package: str = ''
    package_token: Token | None = None
    imports: list = field(default_factory=list)
    structs: list = field(default_factory=list)
    enums: list = field(default_factory=list)
    interfaces: list = field(default_factory=list)
    functions: list = field(default_factory=list)
    consts: list = field(default_factory=list)
    links: list = field(default_factory=list)
    vis_types: dict = field(default_factory=dict)
    vis_values: dict = field(default_factory=dict)


class Parser:
    PRECEDENCE = {'||': 1, '&&': 2, '==': 3, '!=': 3, '<': 4, '>': 4, '<=': 4, '>=': 4,
                  '|': 5, '^': 6, '&': 7, '<<': 8, '>>': 8,
                  '+': 9, '-': 9, '*': 10, '/': 10, '%': 10}
    UNARY = 11

    def __init__(self, tokens):
        self.tokens, self.pos = tokens, 0
        self.undo = []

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

    def close_angle(self):
        # `List<Ptr<i64>>` lexes its closing brackets as one `>>` token.
        token = self.current
        if token.kind == '>>':
            self.undo.append((self.pos, token))
            self.tokens[self.pos] = Token('>', '>', token.line, token.column + 1, token.source)
            return
        self.take('>')

    def type_ref(self):
        borrowed = bool(self.accept('&'))
        if self.accept('['):
            inner = self.type_ref()
            self.take(';')
            count = parse_int(self.take('int'))
            self.take(']')
            result = f'[{inner};{count}]'
        else:
            result = self.take('name').text
            if self.accept('<'):
                arguments = [self.type_ref()]
                while self.accept(','):
                    arguments.append(self.type_ref())
                self.close_angle()
                result = f'{result}<{",".join(arguments)}>'
        return f'&{result}' if borrowed else result

    def type_params(self):
        params = []
        if self.accept('<'):
            while True:
                name = self.take('name')
                bound = self.take('name') if self.accept(':') else None
                params.append((name, bound))
                if not self.accept(','):
                    break
            self.close_angle()
        return params

    def try_type_args(self):
        """Speculatively parse `<T, U>` before `(` or `.`; restore on failure."""
        start, undo_length = self.pos, len(self.undo)
        try:
            self.take('<')
            arguments = [self.type_ref()]
            while self.accept(','):
                arguments.append(self.type_ref())
            self.close_angle()
            if self.current.kind not in ('(', '.'):
                raise CompileError(self.current, 'not type arguments')
            return tuple(arguments)
        except CompileError:
            while len(self.undo) > undo_length:
                position, token = self.undo.pop()
                self.tokens[position] = token
            self.pos = start
            return None

    def dotted(self):
        parts = [self.take('name').text]
        while self.accept('.'):
            parts.append(self.take('name').text)
        return '.'.join(parts)

    def program(self):
        module = ModuleAst()
        self.newlines()
        if self.current.kind == 'package':
            module.package_token = self.take()
            module.package = self.dotted()
            self.end()
        while self.current.kind == 'import' or self.at_link():
            if self.at_link():
                self.link(module)
                continue
            token = self.take()
            if self.current.kind == 'string':
                text = self.take()
                try:
                    module.imports.append(('file', token, json.loads(text.text)))
                except ValueError:
                    raise CompileError(text, 'invalid import path') from None
            else:
                parts = [self.take('name').text]
                wildcard = False
                while self.accept('.'):
                    if self.accept('*'):
                        wildcard = True
                        break
                    parts.append(self.take('name').text)
                module.imports.append(('wildcard' if wildcard else 'single', token, '.'.join(parts)))
            self.end()
        while self.current.kind != 'eof':
            token = self.current
            if token.kind in ('package', 'import'):
                raise CompileError(token, f'{token.text} must appear at the top of the file')
            if self.accept('const'):
                name = self.take('name')
                self.take(':')
                typ = self.type_ref()
                self.take('=')
                value = self.expression()
                self.end()
                module.consts.append(Node('const', name, (typ, value)))
            elif token.kind in ('struct', 'packed'):
                packed = bool(self.accept('packed'))
                self.take('struct')
                module.structs.append(self.struct_decl(packed))
            elif self.accept('enum'):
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
                module.enums.append(Node('enum', name, tuple(variants)))
            elif self.accept('interface'):
                name = self.take('name')
                self.newlines()
                self.take('{')
                self.newlines()
                methods = []
                while self.current.kind != '}':
                    self.take('func')
                    method, params, result = self.signature()
                    methods.append(FuncDecl(method, params, result, None))
                    self.end()
                self.take('}')
                module.interfaces.append(StructDecl(name, [], methods, []))
            elif self.at_link():
                self.link(module)
            elif self.accept('extern'):
                symbol = None
                if self.current.kind == 'string':
                    symbol_token = self.take()
                    symbol = json.loads(symbol_token.text)
                    if not re.fullmatch(r'[A-Za-z_][A-Za-z_0-9]*', symbol):
                        raise CompileError(symbol_token, 'extern symbol must be a C identifier')
                self.take('func')
                name, params, result = self.signature()
                self.end()
                module.functions.append(FuncDecl(name, params, result, None, extern=symbol or name.text))
            else:
                export = bool(self.accept('export'))
                self.take('func')
                name, params, result = self.signature(generic=True)
                module.functions.append(FuncDecl(name, params, result, self.block(), export=export,
                                                 type_params=self.last_type_params))
            self.newlines()
        return module

    def at_link(self):
        return (self.current.kind == 'name' and self.current.text == 'link'
                and self.tokens[self.pos + 1].kind == 'string')

    def link(self, module):
        self.take()
        library_token = self.take()
        library = json.loads(library_token.text)
        if not re.fullmatch(r'[A-Za-z0-9_.+-]+', library):
            raise CompileError(library_token, 'link expects a library name like "SDL2"')
        module.links.append(library)
        self.end()

    def signature(self, generic=False):
        name = self.take('name')
        type_params = self.type_params()
        if type_params and not generic:
            raise CompileError(name, 'generic methods are not supported yet; make the struct generic instead')
        self.last_type_params = type_params
        self.take('(')
        self.newlines()
        params = []
        if self.current.kind != ')':
            while True:
                param = self.take('name')
                self.take(':')
                params.append((param, self.type_ref()))
                self.newlines()
                if not self.accept(','):
                    break
                self.newlines()
        self.take(')')
        result = self.type_ref() if self.accept('->') else 'void'
        return name, params, result

    def struct_decl(self, packed):
        name = self.take('name')
        type_params = self.type_params()
        implements = []
        if self.accept(':'):
            while True:
                implements.append(self.take('name'))
                if not self.accept(','):
                    break
        self.newlines()
        self.take('{')
        self.newlines()
        fields, methods = [], []
        while self.current.kind != '}':
            private = bool(self.accept('priv'))
            if self.current.kind in ('func', 'static', 'mut'):
                is_static = bool(self.accept('static'))
                is_mut = bool(self.accept('mut'))
                self.take('func')
                method, params, result = self.signature()
                methods.append(FuncDecl(method, params, result, self.block(),
                                        is_static=is_static, is_mut=is_mut, private=private))
                self.newlines()
                continue
            field_name = self.take('name')
            self.take(':')
            fields.append((field_name, self.type_ref(), private))
            if self.accept(','):
                self.newlines()
            else:
                self.end()
        self.take('}')
        return StructDecl(name, fields, methods, implements, packed, type_params)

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
        if self.accept('unsafe'):
            return Node('unsafe', token, (self.block(),))
        if self.accept('while'):
            condition = self.expression()
            return Node('while', token, (condition, self.block()))
        if self.accept('for'):
            name = self.take('name')
            self.take('in')
            start = self.expression()
            self.take('..')
            stop = self.expression()
            return Node('for', token, (name, start, stop, self.block()))
        if token.kind in ('break', 'continue'):
            self.take()
            self.end()
            return Node(token.kind, token)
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
        value = self.expression()
        if self.accept('='):
            assigned = self.expression()
            self.end()
            return Node('assign', token, (value, assigned))
        self.end()
        return Node('expr', token, (value,))

    def arguments(self, close=')'):
        self.newlines()
        items = []
        if self.current.kind != close:
            while True:
                items.append(self.expression())
                self.newlines()
                if not self.accept(','):
                    break
                self.newlines()
        self.take(close)
        return tuple(items)

    def call_or_construct(self, token, type_args):
        self.newlines()
        if self.current.kind == 'name' and self.tokens[self.pos + 1].kind == ':':
            fields = []
            while True:
                field_name = self.take('name')
                self.take(':')
                fields.append((field_name, self.expression()))
                self.newlines()
                if not self.accept(','):
                    break
                self.newlines()
            self.take(')')
            return Node('construct', token, tuple(fields), type_args)
        return Node('call', token, self.arguments(), type_args)

    def expression(self, minimum=0):
        token = self.take()
        if token.kind in ('int', 'float', 'string', 'fstring', 'true', 'false'):
            left = Node(token.kind, token)
        elif token.kind in ('-', '!', '~'):
            left = Node('unary', token, (self.expression(self.UNARY),))
        elif token.kind == 'move':
            left = Node('move', token, (self.expression(self.UNARY),))
        elif token.kind == '&':
            left = Node('borrow', token, (self.expression(self.UNARY),))
        elif token.kind == '(':
            self.newlines()
            left = self.expression()
            self.newlines()
            self.take(')')
        elif token.kind == '[':
            self.newlines()
            first = self.expression()
            self.newlines()
            if self.accept(';'):
                count = self.take('int')
                self.newlines()
                self.take(']')
                left = Node('array_repeat', token, (first, count))
            else:
                items = [first]
                while self.accept(','):
                    self.newlines()
                    if self.current.kind == ']':
                        break
                    items.append(self.expression())
                    self.newlines()
                self.take(']')
                left = Node('array_literal', token, tuple(items))
        elif token.kind == 'name':
            if token.text in GENERIC_BUILTINS and self.current.kind == '<':
                self.take('<')
                type_argument = self.type_ref()
                self.close_angle()
                self.take('(')
                left = Node('generic_call', token, (type_argument, self.arguments()))
            elif token.text == 'List' and self.accept('<'):
                element_type = self.type_ref()
                self.close_angle()
                self.take('(')
                self.take(')')
                left = Node('list_new', token, (element_type,))
            elif self.current.kind == '<' and (type_args := self.try_type_args()) is not None:
                if self.accept('('):
                    left = self.call_or_construct(token, type_args)
                else:
                    left = Node('type_ref', token, (f'{token.text}<{",".join(type_args)}>',))
            elif self.accept('('):
                left = self.call_or_construct(token, None)
            else:
                left = Node('name', token)
        else:
            raise CompileError(token, 'expected expression')
        while True:
            if self.accept('.'):
                member = self.take('name')
                if self.accept('('):
                    left = Node('method', member, (left, self.arguments()))
                else:
                    left = Node('field', member, (left,))
            elif self.current.kind == '[':
                bracket = self.take()
                self.newlines()
                index = self.expression()
                self.newlines()
                self.take(']')
                left = Node('index', bracket, (left, index))
            else:
                break
        while self.PRECEDENCE.get(self.current.kind, -1) >= minimum:
            operator = self.take()
            right = self.expression(self.PRECEDENCE[operator.kind] + 1)
            left = Node('binary', operator, (left, right))
        return left


RUNTIME_HEADERS_HOSTED = '''#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
'''
RUNTIME_HEADERS_FREESTANDING = '''#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
'''
RUNTIME_HOSTED = r'''
static void esh_fail(const char *message) { fprintf(stderr, "ESH runtime error: %s\n", message); exit(1); }
static void *esh_heap_alloc(size_t size) { return calloc(1, size); }
static void *esh_heap_realloc(void *memory, size_t size) { return realloc(memory, size); }
static void esh_heap_free(void *memory) { free(memory); }
/* Command-line arguments, read by std.env through extern bindings. */
static int esh_argc;
static char **esh_argv;
__attribute__((weak)) int64_t esh_rt_arg_count(void) { return esh_argc; }
__attribute__((weak)) const char *esh_rt_arg(int64_t index) {
    if (index < 0 || index >= esh_argc) esh_fail("argument index out of range");
    return esh_argv[index];
}
/* Process helpers for std.process and std.env (platform differences live here). */
#ifdef _WIN32
#define ESH_POPEN _popen
#define ESH_PCLOSE _pclose
#else
FILE *popen(const char *command, const char *mode);
int pclose(FILE *stream);
#define ESH_POPEN popen
#define ESH_PCLOSE pclose
#endif
static int64_t esh_exit_status(int status) {
#ifdef _WIN32
    return status;
#else
    if (status == -1) return -1;
    if ((status & 0x7f) == 0) return (status >> 8) & 0xff;
    return 128 + (status & 0x7f);
#endif
}
__attribute__((weak)) int64_t esh_rt_system(const char *command) {
    fflush(NULL);
    return esh_exit_status(system(command));
}
__attribute__((weak)) uint8_t *esh_rt_popen(const char *command) {
    fflush(NULL);
    return (uint8_t *)ESH_POPEN(command, "r");
}
__attribute__((weak)) int64_t esh_rt_pclose(uint8_t *stream) {
    return esh_exit_status(ESH_PCLOSE((FILE *)stream));
}
__attribute__((weak)) const char *esh_rt_os(void) {
#if defined(_WIN32)
    return "windows";
#elif defined(__APPLE__)
    return "macos";
#elif defined(__linux__)
    return "linux";
#elif defined(__FreeBSD__)
    return "freebsd";
#else
    return "unknown";
#endif
}
'''
RUNTIME_FREESTANDING = r'''
/* Freestanding builds call these hooks; define them with `export func`. */
void esh_panic(const char *message);
uint8_t *esh_alloc_bytes(uintptr_t size);
uint8_t *esh_realloc_bytes(uint8_t *memory, uintptr_t size);
void esh_free_bytes(uint8_t *memory);
@@WEAK_PANIC@@
static void esh_fail(const char *message) { esh_panic(message); __builtin_trap(); }
static void *esh_heap_alloc(size_t size) {
    uint8_t *memory = esh_alloc_bytes((uintptr_t)size);
    if (memory) for (size_t i = 0; i < size; i++) memory[i] = 0;
    return memory;
}
static void *esh_heap_realloc(void *memory, size_t size) { return esh_realloc_bytes((uint8_t *)memory, (uintptr_t)size); }
static void esh_heap_free(void *memory) { if (memory) esh_free_bytes((uint8_t *)memory); }
'''
RUNTIME_COMMON = r'''
#define ESH_STRINGIFY2(x) #x
#define ESH_STRINGIFY(x) ESH_STRINGIFY2(x)
#define ESH_SYMBOL(name) ESH_STRINGIFY(__USER_LABEL_PREFIX__) name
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
static size_t esh_strlen(const char *value) { size_t n = 0; while (value[n]) n++; return n; }
static int esh_str_cmp(const char *a, const char *b) {
    while (*a && *a == *b) { a++; b++; }
    return (int)(unsigned char)*a - (int)(unsigned char)*b;
}
static bool esh_bytes_eq(const char *a, const char *b, size_t length) {
    for (size_t i = 0; i < length; i++) if (a[i] != b[i]) return false;
    return true;
}
static int64_t esh_str_len(const char *value) {
    size_t length = esh_strlen(value);
    if (length > INT64_MAX) esh_fail("string length exceeds i64 range");
    return (int64_t)length;
}
static int64_t esh_str_byte_at(const char *value, int64_t index) {
    size_t length = esh_strlen(value);
    if (index < 0 || (uint64_t)index >= (uint64_t)length) esh_fail("string byte index out of bounds");
    return (int64_t)(unsigned char)value[index];
}
static bool esh_str_slice_eq(const char *value, int64_t start, int64_t length, const char *expected) {
    size_t value_length = esh_strlen(value);
    size_t expected_length = esh_strlen(expected);
    if (start < 0 || length < 0 || (uint64_t)start > (uint64_t)value_length ||
        (uint64_t)length > (uint64_t)value_length - (uint64_t)start)
        esh_fail("string slice out of bounds");
    if ((uint64_t)length != (uint64_t)expected_length) return false;
    return esh_bytes_eq(value + start, expected, (size_t)length);
}
static bool esh_str_starts_with(const char *value, const char *prefix) {
    size_t value_length = esh_strlen(value), prefix_length = esh_strlen(prefix);
    return prefix_length <= value_length && esh_bytes_eq(value, prefix, prefix_length);
}
static bool esh_str_ends_with(const char *value, const char *suffix) {
    size_t value_length = esh_strlen(value), suffix_length = esh_strlen(suffix);
    return suffix_length <= value_length &&
        esh_bytes_eq(value + value_length - suffix_length, suffix, suffix_length);
}
static bool esh_str_contains(const char *value, const char *needle) {
    size_t value_length = esh_strlen(value), needle_length = esh_strlen(needle);
    if (needle_length > value_length) return false;
    for (size_t i = 0; i + needle_length <= value_length; i++)
        if (esh_bytes_eq(value + i, needle, needle_length)) return true;
    return false;
}
static int64_t esh_index(int64_t index, int64_t length) {
    if (index < 0 || index >= length) esh_fail("array index out of bounds");
    return index;
}
static void *esh_alloc(int64_t count, size_t size) {
    if (count <= 0) esh_fail("allocation count must be positive");
    if ((uint64_t)count > SIZE_MAX / size) esh_fail("allocation size overflow");
    void *memory = esh_heap_alloc((size_t)count * size);
    if (!memory) esh_fail("allocation failed");
    return memory;
}
static void *esh_realloc(void *memory, int64_t count, size_t size) {
    if (count <= 0) esh_fail("allocation count must be positive");
    if ((uint64_t)count > SIZE_MAX / size) esh_fail("allocation size overflow");
    void *resized = esh_heap_realloc(memory, (size_t)count * size);
    if (!resized) esh_fail("allocation failed");
    return resized;
}
static uint64_t esh_hash_u64(uint64_t x) {
    x += UINT64_C(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)) * UINT64_C(0x94D049BB133111EB);
    return x ^ (x >> 31);
}
static uint64_t esh_hash_f64(double value) {
    union { double f; uint64_t u; } bits;
    bits.f = value == 0.0 ? 0.0 : value;
    return esh_hash_u64(bits.u);
}
static uint64_t esh_hash_str(const char *text) {
    uint64_t hash = UINT64_C(0xCBF29CE484222325);
    while (*text) { hash ^= (unsigned char)*text++; hash *= UINT64_C(0x100000001B3); }
    return esh_hash_u64(hash);
}
static void esh_ptr_check(const void *pointer) {
    if (!pointer) esh_fail("null pointer dereference");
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
    esh_heap_free(list->data);
    list->data = NULL;
    list->length = 0;
    list->capacity = 0;
}
static void esh_list_i64_grow(EshList_i64 *list) {
    int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);
    if ((uint64_t)capacity > SIZE_MAX / sizeof(int64_t)) esh_fail("list capacity overflow");
    int64_t *data = esh_heap_realloc(list->data, (size_t)capacity * sizeof(int64_t));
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
    size_t expected_length = esh_strlen(expected);
    if (start < 0 || length < 0 || start > list->length || length > list->length - start)
        esh_fail("byte-list slice out of bounds");
    if ((uint64_t)length != (uint64_t)expected_length) return false;
    for (int64_t index = 0; index < length; index++) {
        int64_t byte = list->data[start + index];
        if (byte < 0 || byte > 255 || byte != (int64_t)(unsigned char)expected[index]) return false;
    }
    return true;
}
'''
RUNTIME_FILE = r'''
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


@dataclass
class StructInfo:
    name: str
    decl: StructDecl
    module: ModuleAst
    fields: dict = field(default_factory=dict)   # name -> (type, private)
    methods: dict = field(default_factory=dict)  # name -> FuncInfo
    implements: list = field(default_factory=list)
    cname: str = ''
    subst: dict = field(default_factory=dict)


@dataclass
class InterfaceInfo:
    name: str
    decl: StructDecl
    module: ModuleAst
    methods: dict = field(default_factory=dict)  # name -> (params, result)


@dataclass
class FuncInfo:
    qname: str
    decl: FuncDecl
    module: ModuleAst
    cname: str
    params: list = field(default_factory=list)
    result: str = 'void'
    owner: str | None = None
    subst: dict = field(default_factory=dict)


@dataclass
class ConstInfo:
    qname: str
    node: Node
    module: ModuleAst
    typ: str = ''


class Compiler:
    def __init__(self, modules, root, freestanding=False, library=False):
        self.modules = modules
        self.root = root
        self.freestanding = freestanding
        # Libraries are checked without requiring func main().
        self.library = library
        self.types = {}            # qualified name -> ('struct'|'enum'|'interface', info)
        self.values = {}           # qualified name -> ('func'|'const', info)
        self.package_types = {}    # package -> {simple name: qualified name}
        self.package_values = {}
        self.list_elements = {'i64'}
        self.array_types = []
        self.type_ids = {}
        self.helpers = {}
        self.scopes = []
        self.loops = []
        self.counter = 0
        self.prelude = []
        self.moved = set()
        self.moves_allowed = True
        self.unsafe_depth = 0
        self.module = root
        self.current_struct = None
        self.type_subst = {}
        self.pending = []
        self.deferred = []
        self.instances = {}
        self.drop_functions = {}
        self.links = []
        self.phase = 'declare'
        self.generic_ids = 0

    # ----- names and types -------------------------------------------------

    def require(self, token, actual, expected):
        if actual != expected:
            raise CompileError(token, f'expected {expected}, found {actual}')

    def require_unsafe(self, token, what):
        if not self.unsafe_depth:
            raise CompileError(token, f'{what} requires an unsafe block')

    def kind_of(self, typ):
        return self.types.get(typ, (None,))[0]

    def is_struct(self, typ):
        return self.kind_of(typ) == 'struct'

    def is_enum(self, typ):
        return self.kind_of(typ) == 'enum'

    def is_interface(self, typ):
        return self.kind_of(typ) == 'interface'

    @staticmethod
    def is_list(name):
        return name.startswith('List<') and name.endswith('>')

    @staticmethod
    def list_element(name):
        return name[5:-1]

    @staticmethod
    def is_ptr(name):
        return name.startswith('Ptr<') and name.endswith('>')

    @staticmethod
    def is_box(name):
        return name.startswith('Box<') and name.endswith('>')

    @staticmethod
    def inner_type(name):
        return name[4:-1]

    @staticmethod
    def is_array(name):
        return name.startswith('[') and name.endswith(']')

    @staticmethod
    def array_parts(name):
        inner, count = name[1:-1].rsplit(';', 1)
        return inner, int(count)

    def is_borrowed_list(self, name):
        return name.startswith('&') and self.is_list(name[1:])

    def is_owned(self, name):
        return self.is_list(name) or self.is_box(name) or (self.is_struct(name) and self.struct_owned(name))

    def struct_owned(self, name, seen=None):
        """A struct owns resources if it defines drop() or has an owned field."""
        info = self.types[name][1]
        if any(method.name.text == 'drop' for method in info.decl.methods):
            return True
        seen = seen or set()
        if name in seen:
            return False
        seen.add(name)
        return any(self.is_list(t) or self.is_box(t) or (self.is_struct(t) and self.struct_owned(t, seen))
                   for t, _ in info.fields.values())

    def is_copyable(self, typ):
        if typ in SCALAR_C:
            return typ != 'void'
        if self.is_array(typ):
            return self.is_copyable(self.array_parts(typ)[0])
        if self.is_struct(typ):
            return not self.struct_owned(typ)
        return self.is_enum(typ) or self.is_ptr(typ)

    @staticmethod
    def split_generic(typ):
        match = re.fullmatch(r'([^<>\[\]]+)<(.*)>', typ)
        if not match:
            return None
        base, inner = match.groups()
        arguments, depth, start = [], 0, 0
        for index, char in enumerate(inner):
            if char in '<[':
                depth += 1
            elif char in '>]':
                depth -= 1
            elif char == ',' and depth == 0:
                arguments.append(inner[start:index])
                start = index + 1
        arguments.append(inner[start:])
        return base, arguments

    def next_generic_id(self):
        self.generic_ids += 1
        return self.generic_ids

    def find(self, table, token, name, module=None):
        module = module or self.module
        found = getattr(module, table).get(name)
        if not found:
            return None
        if len(found) > 1:
            raise CompileError(token, f'{name!r} is ambiguous: ' + ', '.join(found))
        return found[0]

    def find_type(self, token, name, module=None):
        return self.find('vis_types', token, name, module)

    def find_value(self, token, name, module=None):
        return self.find('vis_values', token, name, module)

    def resolve_type(self, token, raw, module=None):
        module = module or self.module
        if raw in self.type_subst:
            return self.type_subst[raw]
        if raw.startswith('&'):
            return '&' + self.resolve_type(token, raw[1:], module)
        if raw.startswith('['):
            inner, count = raw[1:-1].rsplit(';', 1)
            return f'[{self.resolve_type(token, inner, module)};{count}]'
        parts = self.split_generic(raw)
        if parts and parts[0] not in ('List', 'Box', 'Ptr'):
            base, raw_arguments = parts
            template = self.find_type(token, base, module)
            if template is None or self.kind_of(template) != 'generic_struct':
                raise CompileError(token, f'unsupported type {raw!r}')
            arguments = [self.resolve_type(token, argument, module) for argument in raw_arguments]
            return self.instantiate_struct(token, template, arguments)
        generic = re.fullmatch(r'(List|Box|Ptr)<(.*)>', raw)
        if generic:
            try:
                inner = self.resolve_type(token, generic.group(2), module)
            except CompileError:
                label = 'list' if generic.group(1) == 'List' else generic.group(1)
                raise CompileError(token, f'unsupported {label} element type {generic.group(2)!r}') from None
            return f'{generic.group(1)}<{inner}>'
        if raw in SCALAR_C:
            return raw
        resolved = self.find_type(token, raw, module)
        if resolved is None:
            raise CompileError(token, f'unsupported type {raw!r}')
        if self.kind_of(resolved) == 'generic_struct':
            raise CompileError(token, f'generic struct {raw} needs type arguments, like {raw}<...>')
        return resolved

    def check_type(self, token, typ, allow_void=False):
        if typ.startswith('&'):
            inner = typ[1:]
            if not (self.is_list(inner) or self.is_struct(inner) or self.is_array(inner)
                    or self.is_interface(inner)):
                raise CompileError(token, f'type {inner} cannot be borrowed')
            if not self.is_interface(inner):
                self.check_type(token, inner)
            return
        if self.is_ptr(typ) or self.is_box(typ):
            inner = self.inner_type(typ)
            if not self.is_copyable(inner):
                kind = 'Ptr' if self.is_ptr(typ) else 'Box'
                raise CompileError(token, f'unsupported {kind} element type {inner!r}')
            self.check_type(token, inner)
            return
        if self.is_list(typ):
            element = self.list_element(typ)
            if not self.is_copyable(element):
                raise CompileError(token, f'unsupported list element type {element!r}')
            self.check_type(token, element)
            self.list_elements.add(element)
            return
        if self.is_array(typ):
            inner, count = self.array_parts(typ)
            if count <= 0:
                raise CompileError(token, 'array length must be positive')
            if not self.is_copyable(inner):
                raise CompileError(token, f'unsupported array element type {inner!r}')
            self.check_type(token, inner)
            if typ not in self.array_types:
                self.array_types.append(typ)
            return
        if self.is_interface(typ):
            raise CompileError(token, f'interface {typ} can only be used through a borrow (&{typ})')
        if typ == 'void' and not allow_void:
            raise CompileError(token, f'unsupported type {typ!r}')
        if typ in SCALAR_C or self.is_struct(typ) or self.is_enum(typ):
            return
        raise CompileError(token, f'unsupported type {typ!r}')

    def type_suffix(self, typ):
        if typ == 'i64':
            return 'i64'
        if typ not in self.type_ids:
            self.type_ids[typ] = len(self.type_ids) + 1
        return f't{self.type_ids[typ]}'

    def c_type(self, typ):
        if typ.startswith('&'):
            inner = typ[1:]
            if self.is_interface(inner):
                return f'EshDyn_{mangle(inner)}'
            return f'const {self.c_type(inner)} *'
        if self.is_ptr(typ) or self.is_box(typ):
            return f'{self.c_type(self.inner_type(typ))} *'
        if self.is_list(typ):
            return f'EshList_{self.type_suffix(self.list_element(typ))}'
        if self.is_array(typ):
            return f'EshArr_{self.type_suffix(typ)}'
        if self.is_struct(typ):
            return self.types[typ][1].cname
        if self.is_enum(typ):
            return f'esh_e_{mangle(typ)}'
        return SCALAR_C[typ]

    def list_function(self, element, method):
        return f'esh_list_{self.type_suffix(element)}_{method}'

    def drop_code(self, typ, cname):
        if self.is_list(typ):
            return f'{self.list_function(self.list_element(typ), "drop")}(&{cname});'
        if self.is_box(typ):
            return f'esh_heap_free({cname});'
        if self.is_struct(typ) and self.struct_owned(typ):
            return f'{self.struct_drop(typ)}(&{cname});'
        return None

    def struct_drop(self, struct):
        info = self.types[struct][1]
        name = f'esh_drop_{info.cname[6:]}'
        if name not in self.drop_functions:
            self.drop_functions[name] = None
            lines = []
            if 'drop' in info.methods:
                lines.append(f'{info.methods["drop"].cname}(value);')
            for field_name, (typ, _) in reversed(list(info.fields.items())):
                drop = self.drop_code(typ, f'value->esh_field_{field_name}')
                if drop:
                    lines.append(drop)
            signature = f'static void {name}({info.cname} *value)'
            self.drop_functions[name] = (signature + ';', signature + ' {\n' + '\n'.join(lines) + '\n}')
        return name

    def list_typedef(self, element):
        if element == 'i64':
            return ''
        list_type = self.c_type(f'List<{element}>')
        return f'typedef struct {{ {self.c_type(element)} *data; int64_t length; int64_t capacity; }} {list_type};'

    def list_runtime(self, element):
        if element == 'i64':
            return ''
        suffix = self.type_suffix(element)
        ctype = self.c_type(element)
        list_type = self.c_type(f'List<{element}>')
        return f'''static {list_type} esh_list_{suffix}_new(void) {{
    return ({list_type}){{ .data = NULL, .length = 0, .capacity = 0 }};
}}
static void esh_list_{suffix}_drop({list_type} *list) {{
    esh_heap_free(list->data);
    list->data = NULL;
    list->length = 0;
    list->capacity = 0;
}}
static void esh_list_{suffix}_grow({list_type} *list) {{
    int64_t capacity = list->capacity == 0 ? 4 : esh_mul(list->capacity, 2);
    if ((uint64_t)capacity > SIZE_MAX / sizeof({ctype})) esh_fail("list capacity overflow");
    {ctype} *data = esh_heap_realloc(list->data, (size_t)capacity * sizeof({ctype}));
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

    # ----- generated numeric helpers ---------------------------------------

    def int_helper(self, op, typ):
        if typ == 'i64' and op in ('add', 'sub', 'mul', 'div', 'rem', 'neg'):
            return f'esh_{op}'
        name = f'esh_{op}_{typ}'
        if name in self.helpers:
            return name
        ctype = SCALAR_C[typ]
        low = C_LIMITS[typ][0]
        signed = typ in SIGNED_TYPES
        bits = INT_BITS[typ]
        if op in ('add', 'sub', 'mul'):
            body = f'{ctype} r; if (__builtin_{op}_overflow(a, b, &r)) esh_fail("integer overflow"); return r;'
        elif op == 'div':
            body = 'if (!b) esh_fail("division by zero");'
            if signed:
                body += f' if (a == {low} && b == -1) esh_fail("integer overflow");'
            body += f' return ({ctype})(a / b);'
        elif op == 'rem':
            body = 'if (!b) esh_fail("division by zero");'
            if signed:
                body += f' if (a == {low} && b == -1) return 0;'
            body += f' return ({ctype})(a % b);'
        elif op == 'neg':
            body = f'if (a == {low}) esh_fail("integer overflow"); return ({ctype})-a;'
        elif op == 'abs':
            body = f'if (a == {low}) esh_fail("integer overflow"); return a < 0 ? ({ctype})-a : a;'
        elif op in ('shl', 'shr'):
            check = f'if (b < 0 || b >= {bits})' if signed else f'if (b >= {bits})'
            shifted = f'(uint64_t)a << b' if op == 'shl' else 'a >> b'
            body = f'{check} esh_fail("shift amount out of range"); return ({ctype})({shifted});'
        else:
            operator = {'wrapping_add': '+', 'wrapping_sub': '-', 'wrapping_mul': '*'}[op]
            body = f'return ({ctype})((uint64_t)a {operator} (uint64_t)b);'
        params = f'{ctype} a' if op in ('neg', 'abs') else f'{ctype} a, {ctype} b'
        self.helpers[name] = f'static {ctype} {name}({params}) {{ {body} }}'
        return name

    def convert(self, source, target, code):
        target_c = SCALAR_C[target]
        if source in INT_TYPES and target in INT_TYPES:
            source_low, source_high = int_limits(source)
            target_low, target_high = int_limits(target)
            if target_low <= source_low and source_high <= target_high:
                return f'(({target_c}){code})'
            name = f'esh_to_{source}_{target}'
            low, high = C_LIMITS[target]
            if source in SIGNED_TYPES:
                declaration = 'int64_t v = a;'
                if target in SIGNED_TYPES:
                    condition = f'v < {low} || v > {high}'
                else:
                    condition = f'v < 0 || (uint64_t)v > (uint64_t){high}'
            else:
                declaration = 'uint64_t v = a;'
                condition = f'v > (uint64_t){high}'
            self.helpers[name] = (
                f'static {target_c} {name}({SCALAR_C[source]} a) {{ {declaration} if ({condition}) '
                f'esh_fail("integer value cannot be represented as {target}"); return ({target_c})v; }}')
            return f'{name}({code})'
        if source in FLOAT_TYPES and target in INT_TYPES:
            name = f'esh_to_{source}_{target}'
            bits = INT_BITS[target]
            if target in SIGNED_TYPES:
                low, high = float(-(2 ** (bits - 1))), float(2 ** (bits - 1))
                condition = f'!__builtin_isfinite(v) || v < {low!r} || v >= {high!r}'
            else:
                high = float(2 ** bits)
                condition = f'!__builtin_isfinite(v) || v <= -1.0 || v >= {high!r}'
            self.helpers[name] = (
                f'static {target_c} {name}({SCALAR_C[source]} a) {{ double v = a; if ({condition}) '
                f'esh_fail("{source} value cannot be represented as {target}"); return ({target_c})v; }}')
            return f'{name}({code})'
        return f'(({target_c}){code})'

    # ----- variables -------------------------------------------------------

    def lookup_local(self, name):
        for scope in reversed(self.scopes):
            if name in scope:
                return scope[name]
        return None

    def variable(self, token):
        value = self.lookup_local(token.text)
        if value is None:
            raise CompileError(token, f'unknown variable {token.text!r}')
        if value[2] in self.moved:
            raise CompileError(token, f'owned value {token.text!r} was already moved')
        return value

    def bind(self, token, typ, mutable):
        if (token.text in KEYWORDS or token.text in RESERVED_TYPES or
                token.text in RESERVED_FUNCTIONS or token.text in self.scopes[-1]):
            raise CompileError(token, f'duplicate or reserved name {token.text!r}')
        self.counter += 1
        cname = f'esh_v{self.counter}'
        self.scopes[-1][token.text] = (typ, mutable, cname)
        return cname

    def temp(self, typ, code):
        self.counter += 1
        name = f'esh_t{self.counter}'
        self.prelude.append(f'{self.c_type(typ)} {name} = {code};')
        return name

    def field_type(self, token, struct):
        info = self.types[struct][1]
        if token.text not in info.fields:
            raise CompileError(token, f'struct {struct} has no field {token.text!r}')
        typ, private = info.fields[token.text]
        if private and self.current_struct != struct:
            raise CompileError(token, f'field {token.text!r} of {struct} is private')
        return typ

    # ----- literals and expected types -------------------------------------

    @staticmethod
    def c_string(value):
        return '"' + ''.join(f'\\{byte:03o}' for byte in value.encode('utf-8')) + '"'

    @staticmethod
    def int_literal(node):
        if node.kind == 'int':
            return parse_int(node.token)
        if node.kind == 'unary' and node.token.kind == '-' and node.items[0].kind == 'int':
            return -parse_int(node.items[0].token)
        return None

    def literal_code(self, value, typ, token):
        low, high = int_limits(typ)
        if not low <= value <= high:
            raise CompileError(token, f'integer literal exceeds {typ} range')
        if typ == 'i64':
            return 'INT64_MIN' if value == low else f'INT64_C({value})'
        ctype = SCALAR_C[typ]
        if typ in SIGNED_TYPES:
            if value == low:
                return f'({C_LIMITS[typ][0]})'
            return f'(({ctype})INT64_C({value}))'
        return f'(({ctype})UINT64_C({value}))'

    def float_literal(self, token, typ='f64'):
        text = token.text.replace('_', '')
        try:
            value = float(text)
        except ValueError:
            raise CompileError(token, f'invalid {typ} literal') from None
        limit = 3.4028234663852886e38 if typ == 'f32' else float('inf')
        if not value < limit:
            raise CompileError(token, f'{typ} literal is out of range')
        return text + ('f' if typ == 'f32' else '')

    def expect(self, node, expected):
        """Compile `node` where a value of type `expected` is required."""
        value = self.int_literal(node)
        if value is not None and expected in INT_TYPES:
            return expected, self.literal_code(value, expected, node.token)
        if expected == 'f32':
            if node.kind == 'float':
                return 'f32', self.float_literal(node.token, 'f32')
            if node.kind == 'unary' and node.token.kind == '-' and node.items[0].kind == 'float':
                return 'f32', f'(-{self.float_literal(node.items[0].token, "f32")})'
        if node.kind in ('array_literal', 'array_repeat') and self.is_array(expected):
            return self.array_value(node, self.array_parts(expected)[0])
        if node.kind == 'call' and node.token.text == 'Box' and self.is_box(expected):
            return self.box_value(node, self.inner_type(expected))
        typ, code = self.expression(node)
        return expected, self.coerce(node.token, typ, code, expected)

    def coerce(self, token, actual, code, expected):
        if actual == expected:
            return code
        if (expected.startswith('&') and actual.startswith('&') and
                self.is_interface(expected[1:]) and self.is_struct(actual[1:])):
            interface, struct = expected[1:], actual[1:]
            if interface in self.types[struct][1].implements:
                return (f'(({self.c_type(expected)}){{ .self = {code}, '
                        f'.vt = &{self.vtable_name(struct, interface)} }})')
            raise CompileError(token, f'{struct} does not implement {interface}')
        raise CompileError(token, f'expected {expected}, found {actual}')

    def index_code(self, node):
        typ, code = self.expression(node)
        if typ not in INT_TYPES:
            raise CompileError(node.token, f'expected i64 (or another integer type), found {typ}')
        return code if typ == 'i64' else f'(int64_t)({code})'

    def array_value(self, node, element=None):
        if node.kind == 'array_repeat':
            value, count_token = node.items
            count = parse_int(count_token)
            typ, code = self.expect(value, element) if element else self.expression(value)
            array_type = f'[{typ};{count}]'
            self.check_type(node.token, array_type)
            value_name = self.temp(typ, code)
            self.counter += 1
            name = f'esh_t{self.counter}'
            self.prelude.append(f'{self.c_type(array_type)} {name};')
            self.prelude.append(f'for (int64_t esh_i = 0; esh_i < {count}; esh_i++) {name}.data[esh_i] = {value_name};')
            return array_type, name
        items = node.items
        if element:
            typ = element
            codes = [self.expect(item, element)[1] for item in items]
        else:
            typ, first = self.expression(items[0])
            codes = [first] + [self.expect(item, typ)[1] for item in items[1:]]
        array_type = f'[{typ};{len(items)}]'
        self.check_type(node.token, array_type)
        return array_type, f'(({self.c_type(array_type)}){{ .data = {{ {", ".join(codes)} }} }})'

    def box_value(self, node, element=None):
        if len(node.items) != 1:
            raise CompileError(node.token, f'Box expects 1 argument, found {len(node.items)}')
        if element:
            value_type, value_code = self.expect(node.items[0], element)
        else:
            value_type, value_code = self.expression(node.items[0])
        box_type = f'Box<{value_type}>'
        self.check_type(node.items[0].token, box_type)
        ctype = self.c_type(value_type)
        self.counter += 1
        name = f'esh_t{self.counter}'
        self.prelude.append(f'{ctype} *{name} = esh_alloc(1, sizeof({ctype}));')
        self.prelude.append(f'*{name} = {value_code};')
        return box_type, name

    # ----- places: locals, fields, and indexes ------------------------------

    def try_place(self, node):
        """Resolve a chain rooted at a local variable without copying it.

        Returns (type, code, mutable, root token, lvalue) or None when the
        expression is not rooted at a local.  `lvalue` is True for C lvalues,
        or a ('list', ...) tuple for list elements, which need `set`.
        """
        if node.kind == 'name':
            if self.lookup_local(node.token.text) is None:
                return None
            typ, mutable, cname = self.variable(node.token)
            return typ, cname, mutable, node.token, True
        if node.kind not in ('field', 'index'):
            return None
        base = self.try_place(node.items[0])
        if base is None:
            return None
        return self.project(node, base)

    def project(self, node, base):
        typ, code, mutable, root, lvalue = base
        if typ.startswith('&') and (self.is_struct(typ[1:]) or self.is_array(typ[1:])):
            typ, code, mutable = typ[1:], f'(*{code})', False
        if node.kind == 'field':
            if not self.is_struct(typ):
                raise CompileError(node.token, f'type {typ} has no field {node.token.text!r}')
            field_type = self.field_type(node.token, typ)
            return field_type, f'{code}.esh_field_{node.token.text}', mutable, root, lvalue
        index_node = node.items[1]
        if self.is_array(typ):
            element, count = self.array_parts(typ)
            index = self.index_code(index_node)
            return element, f'{code}.data[esh_index({index}, INT64_C({count}))]', mutable, root, lvalue
        if self.is_list(typ) or self.is_borrowed_list(typ):
            borrowed = self.is_borrowed_list(typ)
            if not borrowed and root is None:
                raise CompileError(node.token, 'an owned list must be stored before indexing')
            element = self.list_element(typ[1:] if borrowed else typ)
            index = self.index_code(index_node)
            pointer = code if borrowed else f'&{code}'
            getter = f'{self.list_function(element, "get")}({pointer}, {index})'
            return element, getter, mutable and not borrowed, root, ('list', element, pointer, index)
        if self.is_ptr(typ):
            self.require_unsafe(node.token, 'pointer indexing')
            index = self.index_code(index_node)
            return self.inner_type(typ), f'(*(esh_ptr_check({code}), &{code}[{index}]))', True, root, True
        if typ == 'str':
            index = self.index_code(index_node)
            return 'i64', f'esh_str_byte_at({code}, {index})', False, root, False
        raise CompileError(node.token, f'type {typ} cannot be indexed')

    def receiver(self, node):
        place = self.try_place(node)
        if place is not None:
            return place
        typ, code = self.expression(node)
        return typ, code, False, None, False

    # ----- printing --------------------------------------------------------

    def print_code(self, typ, code, newline):
        end = '\\n' if newline else ''
        if typ in SIGNED_TYPES:
            return f'printf("%" PRId64 "{end}", (int64_t)({code}));'
        if typ in INT_TYPES:
            return f'printf("%" PRIu64 "{end}", (uint64_t)({code}));'
        if typ == 'f64':
            return f'printf("%.17g{end}", {code});'
        if typ == 'f32':
            return f'printf("%.9g{end}", (double)({code}));'
        if typ == 'bool':
            return f'puts({code} ? "true" : "false");' if newline else f'fputs({code} ? "true" : "false", stdout);'
        if typ == 'str':
            return f'puts({code});' if newline else f'fputs({code}, stdout);'
        return None

    def interpolated_print(self, token):
        try:
            value = json.loads(token.text[1:])
        except ValueError:
            raise CompileError(token, 'invalid interpolated string escape') from None
        if '\0' in value or any(0xD800 <= ord(char) <= 0xDFFF for char in value):
            raise CompileError(token, 'NUL and surrogate characters are unsupported in strings')
        parts, literal, index = [], [], 0
        while index < len(value):
            if value.startswith('{{', index):
                literal.append('{')
                index += 2
                continue
            if value.startswith('}}', index):
                literal.append('}')
                index += 2
                continue
            if value[index] == '{':
                end = value.find('}', index + 1)
                if end < 0:
                    raise CompileError(token, 'unclosed interpolation placeholder')
                expression_source = value[index + 1:end].strip()
                if not expression_source:
                    raise CompileError(token, 'interpolation placeholder cannot be empty')
                if literal:
                    parts.append(f'fputs({self.c_string("".join(literal))}, stdout);')
                    literal = []
                parser = Parser(lex(expression_source, token.source))
                expression = parser.expression()
                if parser.current.kind != 'eof':
                    raise CompileError(token, 'invalid interpolation expression')
                typ, code = self.expression(expression)
                line = self.print_code(typ, code, False)
                if line is None:
                    raise CompileError(token, f'type {typ} cannot be interpolated')
                parts.append(line)
                index = end + 1
                continue
            if value[index] == '}':
                raise CompileError(token, 'unmatched closing brace in interpolated string')
            literal.append(value[index])
            index += 1
        if literal:
            parts.append(f'fputs({self.c_string("".join(literal))}, stdout);')
        parts.append("putchar('\\n');")
        return parts

    # ----- expressions -----------------------------------------------------

    def expression(self, node):
        typ, code = self.expression_code(node)
        if (node.kind in ('call', 'method', 'field', 'construct', 'binary', 'unary', 'index')
                and typ != 'void' and not typ.startswith('&')):
            return typ, self.temp(typ, code)
        return typ, code

    def expression_code(self, node):
        token, kind = node.token, node.kind
        if kind == 'int':
            return 'i64', self.literal_code(parse_int(token), 'i64', token)
        if kind == 'float':
            return 'f64', self.float_literal(token)
        if kind == 'string':
            try:
                value = json.loads(token.text)
            except ValueError:
                raise CompileError(token, 'invalid string escape') from None
            if '\0' in value or any(0xD800 <= ord(c) <= 0xDFFF for c in value):
                raise CompileError(token, 'NUL and surrogate characters are unsupported in strings')
            # Octal escapes encode exact UTF-8 bytes without C escape ambiguities.
            return 'str', self.c_string(value)
        if kind == 'fstring':
            raise CompileError(token, 'interpolated strings are currently valid only in print')
        if kind in ('true', 'false'):
            return 'bool', kind
        if kind == 'name':
            if self.lookup_local(token.text) is not None:
                typ, _, name = self.variable(token)
                if self.is_owned(typ):
                    raise CompileError(token, 'owned values cannot be copied; use move to transfer ownership')
                return typ, name
            qualified = self.find_value(token, token.text)
            if qualified and self.values[qualified][0] == 'const':
                info = self.values[qualified][1]
                return self.expect(info.node.items[1], info.typ)
            raise CompileError(token, f'unknown variable {token.text!r}')
        if kind == 'move':
            if not self.moves_allowed:
                raise CompileError(token, 'moves inside control flow are not implemented yet')
            child = node.items[0]
            if child.kind != 'name':
                raise CompileError(token, 'move requires a named owned value')
            typ, _, name = self.variable(child.token)
            if name == '(*esh_self)':
                raise CompileError(token, 'methods borrow self and cannot move it')
            if not self.is_owned(typ):
                raise CompileError(token, f'type {typ} does not own resources and does not need move')
            self.moved.add(name)
            return typ, name
        if kind == 'borrow':
            place = self.try_place(node.items[0])
            if place is None or place[4] is not True:
                raise CompileError(token, 'borrow requires a named value, field, or array element')
            typ, code = place[0], place[1]
            if typ.startswith('&'):
                return typ, code
            if not (self.is_list(typ) or self.is_struct(typ) or self.is_array(typ)):
                raise CompileError(token, f'type {typ} cannot be borrowed')
            return f'&{typ}', f'&{code}' if node.items[0].kind == 'name' else f'&({code})'
        if kind == 'list_new':
            list_type = self.resolve_type(token, f'List<{node.items[0]}>')
            self.check_type(token, list_type)
            return list_type, f'{self.list_function(self.list_element(list_type), "new")}()'
        if kind in ('array_literal', 'array_repeat'):
            return self.array_value(node)
        if kind == 'generic_call':
            return self.generic_call(node)
        if kind == 'construct':
            struct = self.find_type(token, token.text)
            if struct is not None and self.kind_of(struct) == 'generic_struct':
                return self.generic_construct(node, struct)
            if struct is None or not self.is_struct(struct):
                raise CompileError(token, f'unknown struct {token.text!r}')
            if node.type_args is not None:
                raise CompileError(token, f'struct {struct} is not generic')
            return self.construct(token, struct, node.items)
        if kind == 'type_ref':
            raise CompileError(token, 'a type is not a value; call a static method like Type<...>.new()')
        if kind in ('field', 'index'):
            receiver = node.items[0]
            if (kind == 'field' and receiver.kind == 'name' and
                    self.lookup_local(receiver.token.text) is None):
                enum = self.find_type(receiver.token, receiver.token.text)
                if enum is not None and self.is_enum(enum):
                    if token.text not in self.types[enum][1]:
                        raise CompileError(token, f'enum {enum} has no variant {token.text!r}')
                    return enum, f'esh_enum_{mangle(enum)}_{token.text}'
            place = self.try_place(node)
            if place is None:
                typ, code = self.expression(receiver)
                if self.is_owned(typ):
                    raise CompileError(token, 'an owned value must be stored before reading its fields')
                place = self.project(node, (typ, code, False, None, False))
            if self.is_owned(place[0]):
                raise CompileError(token, 'owned fields cannot be copied out; call methods on them instead')
            return place[0], place[1]
        if kind == 'unary':
            return self.unary(node)
        if kind == 'binary':
            return self.binary(node)
        if kind == 'call':
            return self.call(node)
        if kind == 'method':
            return self.method(node)
        raise AssertionError(kind)

    def unary(self, node):
        token = node.token
        value = self.int_literal(node)
        if value is not None:
            return 'i64', self.literal_code(value, 'i64', token)
        child = node.items[0]
        if token.kind == '-' and child.kind == 'float':
            return 'f64', f'(-{self.float_literal(child.token)})'
        typ, code = self.expression(child)
        if token.kind == '!':
            self.require(token, typ, 'bool')
            return typ, f'(!{code})'
        if token.kind == '~':
            if typ not in INT_TYPES:
                self.require(token, typ, 'i64')
            return typ, f'(({SCALAR_C[typ]})~{code})'
        if typ in FLOAT_TYPES:
            return typ, f'(-{code})'
        if typ in SIGNED_TYPES:
            return typ, f'{self.int_helper("neg", typ)}({code})'
        if typ in INT_TYPES:
            raise CompileError(token, f'cannot negate unsigned type {typ}')
        self.require(token, typ, 'i64')

    def binary(self, node):
        token = node.token
        op = token.kind
        left, right = node.items
        if op in ('&&', '||'):
            lt, lc = self.expression(left)
            self.require(token, lt, 'bool')
            saved = self.prelude
            self.prelude = []
            rt, rc = self.expression(right)
            self.require(token, rt, 'bool')
            right_steps = self.prelude
            self.prelude = saved
            self.counter += 1
            name = f'esh_t{self.counter}'
            self.prelude.append(f'bool {name} = {lc};')
            guard = name if op == '&&' else f'!{name}'
            self.prelude.append(f'if ({guard}) {{\n' + '\n'.join(right_steps) + f'\n{name} = {rc};\n}}')
            return 'bool', name
        literal_left = self.int_literal(left) is not None or left.kind == 'float'
        literal_right = self.int_literal(right) is not None or right.kind == 'float'
        if literal_left and not literal_right:
            # Let a literal take the type of the other operand: `1 + small_u8`.
            rt, rc = self.expression(right)
            if rt in NUMERIC_TYPES:
                lt, lc = self.expect(left, rt)
            else:
                lt, lc = self.expression(left)
        else:
            lt, lc = self.expression(left)
            if lt in NUMERIC_TYPES:
                rt, rc = self.expect(right, lt)
            else:
                rt, rc = self.expression(right)
        self.require(token, rt, lt)
        if op in ('==', '!='):
            if lt == 'void':
                raise CompileError(token, 'cannot compare void values')
            if lt == 'str':
                return 'bool', f'(esh_str_cmp({lc}, {rc}) {op} 0)'
            if (lt not in NUMERIC_TYPES and lt != 'bool' and not self.is_enum(lt)
                    and not self.is_ptr(lt)):
                raise CompileError(token, f'type {lt} cannot be compared directly')
            return 'bool', f'({lc} {op} {rc})'
        if lt not in NUMERIC_TYPES:
            self.require(token, lt, 'i64')
        if op in ('<', '>', '<=', '>='):
            return 'bool', f'({lc} {op} {rc})'
        if op in ('&', '|', '^', '<<', '>>'):
            if lt not in INT_TYPES:
                raise CompileError(token, f'bitwise operators require integers, found {lt}')
            if op in ('<<', '>>'):
                return lt, f'{self.int_helper("shl" if op == "<<" else "shr", lt)}({lc}, {rc})'
            return lt, f'(({SCALAR_C[lt]})({lc} {op} {rc}))'
        if lt in FLOAT_TYPES:
            if op == '%':
                raise CompileError(token, f'remainder is not supported for {lt}')
            return lt, f'({lc} {op} {rc})'
        helper = {'+': 'add', '-': 'sub', '*': 'mul', '/': 'div', '%': 'rem'}[op]
        return lt, f'{self.int_helper(helper, lt)}({lc}, {rc})'

    def is_literal(self, node):
        return (self.int_literal(node) is not None or node.kind == 'float' or
                (node.kind == 'unary' and node.token.kind == '-' and node.items[0].kind == 'float'))

    def literal_default(self, node):
        return 'i64' if self.int_literal(node) is not None else 'f64'

    def unify(self, token, raw, actual, params, binding):
        """Infer type parameters by matching a declared type against an actual one."""
        if raw in params:
            if raw in binding and binding[raw] != actual:
                raise CompileError(token, f'type parameter {raw} would be both {binding[raw]} and {actual}')
            binding[raw] = actual
            return
        if raw.startswith('&'):
            if actual.startswith('&'):
                self.unify(token, raw[1:], actual[1:], params, binding)
            return
        if raw.startswith('[') and self.is_array(actual):
            raw_inner = raw[1:-1].rsplit(';', 1)[0]
            self.unify(token, raw_inner, self.array_parts(actual)[0], params, binding)
            return
        raw_parts, actual_parts = self.split_generic(raw), self.split_generic(actual)
        if raw_parts and actual_parts and len(raw_parts[1]) == len(actual_parts[1]):
            for raw_argument, actual_argument in zip(raw_parts[1], actual_parts[1]):
                self.unify(token, raw_argument, actual_argument, params, binding)

    def infer(self, token, name, type_params, pairs, explicit):
        """Return (type arguments, precompiled values) for generic call/construct."""
        params = [param.text for param, _ in type_params]
        if explicit is not None:
            arguments = [self.resolve_type(token, raw) for raw in explicit]
            if len(arguments) != len(params):
                raise CompileError(token, f'{name} expects {len(params)} type arguments, found {len(arguments)}')
            return arguments, [None] * len(pairs)
        binding, compiled = {}, []
        for raw, value in pairs:
            if self.is_literal(value):
                compiled.append(None)
                continue
            typ, code = self.expression(value)
            compiled.append((typ, code))
            self.unify(value.token, raw, typ, params, binding)
        for (raw, value), done in zip(pairs, compiled):
            if done is None and raw in params and raw not in binding:
                binding[raw] = self.literal_default(value)
        missing = [param for param in params if param not in binding]
        if missing:
            raise CompileError(token, f'cannot infer type parameter {missing[0]} of {name}; '
                                      f'write {name}<...>(...)')
        return [binding[param] for param in params], compiled

    def check_bounds(self, token, type_params, arguments, module):
        groups = {'Number': NUMERIC_TYPES, 'Integer': INT_TYPES, 'Float': FLOAT_TYPES}
        for (param, bound), argument in zip(type_params, arguments):
            if bound is None:
                continue
            interface = self.find_type(bound, bound.text, module)
            if interface is None and bound.text in groups:
                satisfied = argument in groups[bound.text]
            elif interface is not None and self.is_interface(interface):
                satisfied = self.is_struct(argument) and interface in self.types[argument][1].implements
            else:
                raise CompileError(bound, f'{bound.text!r} is not an interface or Number/Integer/Float')
            if not satisfied:
                raise CompileError(token, f'{argument} does not satisfy {param.text}: {bound.text}')

    def instantiate_struct(self, token, template, arguments):
        key = f'{template}<{",".join(arguments)}>'
        if key in self.types:
            return key
        template_info = self.types[template][1]
        params = template_info.decl.type_params
        if len(arguments) != len(params):
            raise CompileError(token, f'{template} expects {len(params)} type arguments, found {len(arguments)}')
        info = StructInfo(key, template_info.decl, template_info.module)
        info.subst = {param.text: argument for (param, _), argument in zip(params, arguments)}
        info.cname = f'esh_s_{mangle(template)}_g{self.next_generic_id()}'
        self.types[key] = ('struct', info)
        saved = self.module, self.type_subst
        self.module, self.type_subst = info.module, info.subst
        try:
            self.check_bounds(token, params, arguments, info.module)
            self.resolve_struct_fields(info)
            if self.phase == 'declare':
                self.deferred.append(info)
            else:
                self.finish_struct(info)
                self.pending.extend(info.methods.values())
        finally:
            self.module, self.type_subst = saved
        return key

    def instantiate_func(self, token, qualified, arguments):
        key = f'{qualified}<{",".join(arguments)}>'
        if key in self.instances:
            return self.instances[key]
        template = self.values[qualified][1]
        params = template.decl.type_params
        if len(arguments) != len(params):
            raise CompileError(token, f'{qualified} expects {len(params)} type arguments, found {len(arguments)}')
        info = FuncInfo(key, template.decl, template.module,
                        f'esh_f_{mangle(qualified)}_g{self.next_generic_id()}')
        info.subst = {param.text: argument for (param, _), argument in zip(params, arguments)}
        self.instances[key] = info
        saved = self.module, self.type_subst
        self.module, self.type_subst = info.module, info.subst
        try:
            self.check_bounds(token, params, arguments, info.module)
            info.params, info.result = self.signature_types(template.decl, info.module)
        finally:
            self.module, self.type_subst = saved
        self.pending.append(info)
        return info

    def generic_construct(self, node, template):
        info = self.types[template][1]
        raw_fields = {field_token.text: raw for field_token, raw, _ in info.decl.fields}
        pairs = []
        for field_token, value in node.items:
            if field_token.text not in raw_fields:
                raise CompileError(field_token, f'struct {template} has no field {field_token.text!r}')
            pairs.append((raw_fields[field_token.text], value))
        arguments, compiled = self.infer(node.token, template, info.decl.type_params, pairs, node.type_args)
        struct = self.instantiate_struct(node.token, template, arguments)
        precompiled = {field_token.text: done for (field_token, _), done in zip(node.items, compiled) if done}
        return self.construct(node.token, struct, node.items, precompiled)

    def construct(self, token, struct, fields, precompiled=None):
        info = self.types[struct][1]
        if any(private for _, private in info.fields.values()) and self.current_struct != struct:
            raise CompileError(token, f'struct {struct} has private fields; construct it inside its own methods')
        supplied = {}
        for field_token, value in fields:
            if field_token.text in supplied:
                raise CompileError(field_token, f'duplicate field {field_token.text!r}')
            if field_token.text not in info.fields:
                raise CompileError(field_token, f'struct {struct} has no field {field_token.text!r}')
            expected = info.fields[field_token.text][0]
            if precompiled and field_token.text in precompiled:
                actual, code = precompiled[field_token.text]
                code = self.coerce(value.token, actual, code, expected)
            else:
                _, code = self.expect(value, expected)
            supplied[field_token.text] = code
        missing = [name for name in info.fields if name not in supplied]
        if missing:
            raise CompileError(token, f'missing field {missing[0]!r} for struct {struct}')
        values = ', '.join(f'.esh_field_{name} = {supplied[name]}' for name in info.fields)
        return struct, f'(({self.c_type(struct)}){{ {values} }})'

    def generic_call(self, node):
        token = node.token
        type_argument, arguments = node.items
        typ = self.resolve_type(token, type_argument)
        name = token.text
        if name in ('size_of', 'align_of'):
            if arguments:
                raise CompileError(token, f'{name} expects 0 arguments, found {len(arguments)}')
            self.check_type(token, typ)
            operator = 'sizeof' if name == 'size_of' else '_Alignof'
            return 'usize', f'((uintptr_t){operator}({self.c_type(typ)}))'
        pointer_type = f'Ptr<{typ}>'
        self.check_type(token, pointer_type)
        ctype = self.c_type(typ)
        if name == 'null':
            if arguments:
                raise CompileError(token, f'null expects 0 arguments, found {len(arguments)}')
            return pointer_type, f'(({ctype} *)NULL)'
        self.require_unsafe(token, name)
        if len(arguments) != 1:
            raise CompileError(token, f'{name} expects 1 argument, found {len(arguments)}')
        if name == 'from_address':
            _, address = self.expect(arguments[0], 'usize')
            return pointer_type, f'(({ctype} *)(uintptr_t)({address}))'
        count = self.index_code(arguments[0])
        return pointer_type, f'(({ctype} *)esh_alloc({count}, sizeof({ctype})))'

    def call(self, node):
        token = node.token
        name = token.text
        if name == 'print':
            raise CompileError(token, 'print is only valid as a statement')
        if name == 'Box':
            return self.box_value(node)
        if name == 'panic':
            if len(node.items) != 1:
                raise CompileError(token, f'panic expects 1 argument, found {len(node.items)}')
            return 'void', f'esh_fail({self.expect(node.items[0], "str")[1]})'
        if name == 'asm':
            self.require_unsafe(token, 'asm')
            if len(node.items) != 1 or node.items[0].kind != 'string':
                raise CompileError(token, 'asm expects one string literal')
            return 'void', f'__asm__ volatile ({self.expression(node.items[0])[1]})'
        if name in ('free', 'realloc'):
            self.require_unsafe(token, name)
            expected_count = 1 if name == 'free' else 2
            if len(node.items) != expected_count:
                raise CompileError(token, f'{name} expects {expected_count} arguments, found {len(node.items)}')
            target = node.items[0]
            named = target.items[0] if target.kind == 'move' else target
            if named.kind == 'name' and self.lookup_local(named.token.text) is not None:
                if self.is_box(self.variable(named.token)[0]):
                    raise CompileError(target.token, 'Box values are freed automatically; free accepts Ptr<T>')
            pointer_type, pointer_code = self.expression(target)
            if not self.is_ptr(pointer_type):
                raise CompileError(target.token, f'expected Ptr<T>, found {pointer_type}')
            if name == 'free':
                return 'void', f'esh_heap_free({pointer_code})'
            count = self.index_code(node.items[1])
            ctype = self.c_type(self.inner_type(pointer_type))
            return pointer_type, f'(({ctype} *)esh_realloc({pointer_code}, {count}, sizeof({ctype})))'
        qualified = self.find_value(token, name)
        if qualified is None:
            struct = self.find_type(token, name)
            if struct is not None and self.is_struct(struct):
                if node.items:
                    raise CompileError(token, f'struct {struct} is constructed with named fields, like {name}(field: value)')
                return self.construct(token, struct, ())
            raise CompileError(token, f'unknown function {name!r}')
        kind, info = self.values[qualified]
        if kind == 'generic_func':
            decl = info.decl
            if len(decl.params) != len(node.items):
                raise CompileError(token, f'{name} expects {len(decl.params)} arguments, found {len(node.items)}')
            self.check_borrow_move(token, node.items)
            pairs = [(raw, value) for (_, raw), value in zip(decl.params, node.items)]
            arguments, compiled = self.infer(token, name, decl.type_params, pairs, node.type_args)
            instance = self.instantiate_func(token, qualified, arguments)
            codes = []
            for value, done, (_, expected) in zip(node.items, compiled, instance.params):
                if done is None:
                    codes.append(self.expect(value, expected)[1])
                else:
                    codes.append(self.coerce(value.token, done[0], done[1], expected))
            return instance.result, f'{instance.cname}({", ".join(codes)})'
        if kind != 'func':
            raise CompileError(token, f'{name!r} is not a function')
        if node.type_args is not None:
            raise CompileError(token, f'function {name!r} is not generic')
        if info.decl.extern:
            self.require_unsafe(token, f'calling extern function {name!r}')
        return self.call_args(token, info, node.items)

    def check_borrow_move(self, token, arguments):
        borrowed_names = {
            arg.items[0].token.text for arg in arguments
            if arg.kind == 'borrow' and arg.items[0].kind == 'name'
        }
        moved_names = {
            arg.items[0].token.text for arg in arguments
            if arg.kind == 'move' and arg.items[0].kind == 'name'
        }
        shared = borrowed_names & moved_names
        if shared:
            raise CompileError(token, f'cannot borrow and move {sorted(shared)[0]!r} in the same call')

    def call_args(self, token, info, arguments, prefix=()):
        if len(info.params) != len(arguments):
            raise CompileError(token, f'{token.text} expects {len(info.params)} arguments, found {len(arguments)}')
        self.check_borrow_move(token, arguments)
        codes = list(prefix)
        for argument, (_, expected) in zip(arguments, info.params):
            codes.append(self.expect(argument, expected)[1])
        return info.result, f'{info.cname}({", ".join(codes)})'

    def method(self, node):
        token = node.token
        receiver, arguments = node.items
        name = token.text

        def arity(count):
            if len(arguments) != count:
                raise CompileError(token, f'{name} expects {count} argument{"s" if count != 1 else ""}, found {len(arguments)}'
                                   if count == 1 else f'{name} expects {count} arguments, found {len(arguments)}')

        static_struct = None
        if receiver.kind == 'type_ref':
            static_struct = self.resolve_type(receiver.token, receiver.items[0])
            if not self.is_struct(static_struct):
                raise CompileError(receiver.token, f'type {static_struct} has no static methods')
        if receiver.kind == 'name' and self.lookup_local(receiver.token.text) is None:
            if receiver.token.text == 'File':
                if self.freestanding:
                    raise CompileError(token, 'File requires a hosted build (not --freestanding)')
                if name != 'read_bytes':
                    raise CompileError(token, f'File has no method {name!r}')
                arity(1)
                _, path_code = self.expect(arguments[0], 'str')
                return 'List<i64>', f'esh_file_read_bytes({path_code})'
            struct = self.find_type(receiver.token, receiver.token.text)
            if struct is not None and self.kind_of(struct) == 'generic_struct':
                raise CompileError(receiver.token, f'generic struct {struct} needs type arguments, '
                                                   f'like {receiver.token.text}<...>.{name}()')
            if struct is not None and self.is_struct(struct):
                static_struct = struct
        if static_struct is not None:
            struct = static_struct
            info = self.types[struct][1].methods.get(name)
            if info is None:
                raise CompileError(token, f'type {struct} has no method {name!r}')
            if not info.decl.is_static:
                raise CompileError(token, f'{name} is an instance method; call it on a {struct} value')
            self.check_private(token, struct, info)
            return self.call_args(token, info, arguments)

        typ, code, mutable, root, lvalue = self.receiver(receiver)

        if name == 'hash' and (typ in NUMERIC_TYPES or typ in ('bool', 'str') or self.is_enum(typ)):
            arity(0)
            if typ == 'str':
                return 'u64', f'esh_hash_str({code})'
            if typ in FLOAT_TYPES:
                return 'u64', f'esh_hash_f64((double)({code}))'
            return 'u64', f'esh_hash_u64((uint64_t)({code}))'
        if typ in NUMERIC_TYPES:
            return self.numeric_method(token, typ, code, arguments)
        if self.is_box(typ):
            if root is None:
                raise CompileError(token, 'an owned Box must be stored before calling methods')
            inner = self.inner_type(typ)
            if name == 'get':
                arity(0)
                return inner, f'(*{code})'
            if name == 'set':
                arity(1)
                if not mutable:
                    raise CompileError(token, 'set requires a mutable Box')
                _, value = self.expect(arguments[0], inner)
                return 'void', f'(*{code} = {value})'
            raise CompileError(token, f'type {typ} has no method {name!r}')
        if self.is_ptr(typ):
            inner = self.inner_type(typ)
            counts = {'is_null': 0, 'address': 0, 'get': 1, 'set': 2, 'offset': 1,
                      'read_volatile': 1, 'write_volatile': 2}
            if inner == 'u8':
                counts['as_str'] = 0
            if name not in counts:
                raise CompileError(token, f'type {typ} has no method {name!r}')
            arity(counts[name])
            if name == 'as_str':
                # A borrowed view: the bytes must stay alive and NUL-terminated.
                self.require_unsafe(token, 'pointer as_str')
                return 'str', f'((const char *)(esh_ptr_check({code}), {code}))'
            if name == 'is_null':
                return 'bool', f'({code} == NULL)'
            if name == 'address':
                return 'usize', f'((uintptr_t){code})'
            self.require_unsafe(token, f'pointer {name}')
            index = self.index_code(arguments[0])
            if name == 'offset':
                return typ, f'({code} + {index})'
            ctype = self.c_type(inner)
            if name in ('read_volatile', 'write_volatile'):
                element = f'(*(esh_ptr_check({code}), ({ctype} volatile *)&{code}[{index}]))'
            else:
                element = f'(*(esh_ptr_check({code}), &{code}[{index}]))'
            if name in ('get', 'read_volatile'):
                return inner, element
            _, value = self.expect(arguments[1], inner)
            return 'void', f'({element} = {value})'
        if self.is_list(typ) or self.is_borrowed_list(typ):
            borrowed = self.is_borrowed_list(typ)
            list_type = typ[1:] if borrowed else typ
            if not borrowed and root is None:
                raise CompileError(token, 'an owned list must be stored before calling methods')
            element = self.list_element(list_type)
            counts = {'len': 0, 'add': 1, 'get': 1, 'set': 2, 'pop': 0, 'clear': 0}
            if element == 'i64':
                counts['slice_eq'] = 3
            if name not in counts:
                raise CompileError(token, f'type {typ} has no method {name!r}')
            if len(arguments) != counts[name]:
                raise CompileError(token, f'{name} expects {counts[name]} arguments, found {len(arguments)}')
            if name in ('add', 'set', 'pop', 'clear') and (borrowed or not mutable):
                raise CompileError(token, f'{name} requires a mutable list')
            expected = {'add': [element], 'get': ['i64'], 'set': ['i64', element], 'len': [],
                        'pop': [], 'clear': [], 'slice_eq': ['i64', 'i64', 'str']}[name]
            compiled = [self.expect(argument, wanted)[1] for argument, wanted in zip(arguments, expected)]
            if name == 'len':
                return 'i64', f'({code}{"->" if borrowed else "."}length)'
            pointer = code if borrowed else f'&{code}'
            if name == 'slice_eq':
                return 'bool', f'esh_list_i64_slice_eq({pointer}, {", ".join(compiled)})'
            result = {'add': 'void', 'get': element, 'set': 'void', 'pop': element, 'clear': 'void'}[name]
            return result, f'{self.list_function(element, name)}({", ".join([pointer] + compiled)})'
        if self.is_array(typ) or (typ.startswith('&') and self.is_array(typ[1:])):
            if name != 'len':
                raise CompileError(token, f'type {typ} has no method {name!r}')
            arity(0)
            return 'i64', f'INT64_C({self.array_parts(typ.lstrip("&"))[1]})'
        if typ.startswith('&') and self.is_interface(typ[1:]):
            interface = typ[1:]
            signature = self.types[interface][1].methods.get(name)
            if signature is None:
                raise CompileError(token, f'interface {interface} has no method {name!r}')
            params, result = signature
            if len(params) != len(arguments):
                raise CompileError(token, f'{name} expects {len(params)} arguments, found {len(arguments)}')
            codes = [f'{code}.self'] + [self.expect(argument, wanted)[1]
                                        for argument, (_, wanted) in zip(arguments, params)]
            return result, f'{code}.vt->m_{name}({", ".join(codes)})'
        if self.is_struct(typ) or (typ.startswith('&') and self.is_struct(typ[1:])):
            borrowed = typ.startswith('&')
            struct = typ[1:] if borrowed else typ
            info = self.types[struct][1].methods.get(name)
            if info is None:
                raise CompileError(token, f'type {struct} has no method {name!r}')
            if name == 'drop':
                raise CompileError(token, 'drop() runs automatically when the owner leaves scope')
            self.check_private(token, struct, info)
            if not borrowed and root is None and self.struct_owned(struct):
                raise CompileError(token, 'an owned value must be stored before calling methods')
            if info.decl.is_static:
                raise CompileError(token, f'{name} is a static method; call it as {struct}.{name}(...)')
            if info.decl.is_mut:
                if borrowed:
                    raise CompileError(token, 'cannot call a mut method through a read-only borrow')
                if root is None or lvalue is not True or not mutable:
                    raise CompileError(token, f'mut method {name!r} requires a mutable receiver (let mut)')
            self_pointer = code if borrowed else f'&({code})'
            return self.call_args(token, info, arguments, prefix=(self_pointer,))
        if typ == 'str':
            return self.string_method(token, code, arguments)
        raise CompileError(token, f'type {typ} has no method {name!r}')

    def returned_local(self, value):
        """(type, C name) when `value` is a plain owned local, else None."""
        if value.kind != 'name' or self.lookup_local(value.token.text) is None:
            return None
        typ, _, cname = self.variable(value.token)
        if not self.is_owned(typ) or cname == '(*esh_self)':
            return None
        return typ, cname

    def check_private(self, token, struct, info):
        if info.decl.private and self.current_struct != struct:
            raise CompileError(token, f'method {token.text!r} of {struct} is private')

    def numeric_method(self, token, typ, code, arguments):
        name = token.text

        def arity(count):
            if len(arguments) != count:
                raise CompileError(token, f'{name} expects {count} arguments, found {len(arguments)}')

        target = name[3:]
        if name.startswith('to_') and target in NUMERIC_TYPES and target != typ:
            arity(0)
            return target, self.convert(typ, target, code)
        if name.startswith('as_') and target in INT_TYPES and typ in INT_TYPES and target != typ:
            arity(0)
            return target, f'(({SCALAR_C[target]}){code})'
        if name == 'abs' and typ not in INT_TYPES or name == 'abs' and typ in SIGNED_TYPES:
            arity(0)
            if typ in FLOAT_TYPES:
                return typ, f'({code} < 0 ? -{code} : {code})'
            return typ, f'{self.int_helper("abs", typ)}({code})'
        if name in ('min', 'max'):
            arity(1)
            _, other = self.expect(arguments[0], typ)
            operator = '<' if name == 'min' else '>'
            return typ, f'({code} {operator} {other} ? {code} : {other})'
        if name == 'clamp':
            arity(2)
            _, low = self.expect(arguments[0], typ)
            _, high = self.expect(arguments[1], typ)
            return typ, f'({code} < {low} ? {low} : ({code} > {high} ? {high} : {code}))'
        if name in ('wrapping_add', 'wrapping_sub', 'wrapping_mul') and typ in INT_TYPES:
            arity(1)
            _, other = self.expect(arguments[0], typ)
            return typ, f'{self.int_helper(name, typ)}({code}, {other})'
        raise CompileError(token, f'type {typ} has no method {name!r}')

    def string_method(self, token, code, arguments):
        name = token.text
        counts = {'len': 0, 'byte_at': 1, 'slice_eq': 3, 'starts_with': 1, 'ends_with': 1, 'contains': 1,
                  'as_ptr': 0}
        if name not in counts:
            raise CompileError(token, f'type str has no method {name!r}')
        if len(arguments) != counts[name]:
            plural = '' if counts[name] == 1 else 's'
            raise CompileError(token, f'{name} expects {counts[name]} argument{plural}, found {len(arguments)}')
        if name == 'len':
            return 'i64', f'esh_str_len({code})'
        if name == 'as_ptr':
            return 'Ptr<u8>', f'((uint8_t *)({code}))'
        if name == 'byte_at':
            return 'i64', f'esh_str_byte_at({code}, {self.expect(arguments[0], "i64")[1]})'
        if name == 'slice_eq':
            start = self.expect(arguments[0], 'i64')[1]
            length = self.expect(arguments[1], 'i64')[1]
            expected = self.expect(arguments[2], 'str')[1]
            return 'bool', f'esh_str_slice_eq({code}, {start}, {length}, {expected})'
        other = self.expect(arguments[0], 'str')[1]
        return 'bool', f'esh_str_{name}({code}, {other})'

    # ----- statements ------------------------------------------------------

    def drop_scopes(self, scopes):
        lines = []
        for scope in reversed(scopes):
            for typ, _, cname in reversed(list(scope.values())):
                if cname == '(*esh_self)':
                    continue  # methods borrow self; the owner drops it
                drop = self.drop_code(typ, cname)
                if drop and cname not in self.moved:
                    lines.append(drop)
        return lines

    def nested(self, nodes, result, loop=False):
        moves_allowed = self.moves_allowed
        self.moves_allowed = False
        if loop:
            self.loops.append(len(self.scopes))
        try:
            return self.block(nodes, result)
        finally:
            if loop:
                self.loops.pop()
            self.moves_allowed = moves_allowed

    def immutable_message(self, root):
        if root is not None and root.text == 'self':
            return 'self is read-only here; declare the method with mut func'
        name = root.text if root is not None else 'value'
        return f'{name!r} is immutable; declare it with let mut'

    def block(self, nodes, result, parameters=None, self_binding=None):
        self.scopes.append({})
        if self_binding:
            owner, mutable = self_binding
            self.scopes[-1]['self'] = (owner, mutable, '(*esh_self)')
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
                if annotation:
                    annotated = self.resolve_type(name, annotation)
                    self.check_type(name, annotated)
                    typ, code = self.expect(value, annotated)
                else:
                    typ, code = self.expression(value)
                if typ.startswith('&'):
                    what = 'lists' if self.is_borrowed_list(typ) else 'values'
                    raise CompileError(name, f'borrowed {what} cannot be stored yet')
                self.check_type(name, typ)
                cname = self.bind(name, typ, mutable)
                lines.append(f'{self.c_type(typ)} {cname} = {code};')
            elif kind == 'assign':
                lines.append(self.assignment(node))
            elif kind == 'return':
                value = node.items[0]
                returned = None
                if value is None:
                    actual, code = 'void', ''
                elif result == 'void':
                    actual, code = self.expression(value)
                    if actual == 'void':
                        raise CompileError(token, 'void return must not have a value')
                else:
                    returned = self.returned_local(value)
                    if returned is not None:
                        # `return name` moves an owned local out: the function ends here,
                        # so this is safe even inside control flow.
                        typ, cname = returned
                        actual, code = typ, self.coerce(value.token, typ, cname, result)
                    else:
                        actual, code = self.expect(value, result)
                self.require(token, actual, result)
                if value is not None and returned is not None and cname not in self.moved:
                    self.moved.add(cname)
                    lines.extend(self.drop_scopes(self.scopes))
                    self.moved.discard(cname)
                else:
                    lines.extend(self.drop_scopes(self.scopes))
                lines.append(f'return {code};')
                returns = True
            elif kind in ('break', 'continue'):
                if not self.loops:
                    raise CompileError(token, f'{kind} outside of a loop')
                lines.extend(self.drop_scopes(self.scopes[self.loops[-1]:]))
                lines.append(f'{kind};')
            elif kind == 'unsafe':
                self.unsafe_depth += 1
                try:
                    body, returns = self.block(node.items[0], result)
                finally:
                    self.unsafe_depth -= 1
                self.prelude = []
                lines.append(f'{{\n{body}\n}}')
            elif kind in ('if', 'while'):
                typ, condition = self.expression(node.items[0])
                self.require(token, typ, 'bool')
                condition_steps = self.prelude
                yes, yes_returns = self.nested(node.items[1], result, loop=kind == 'while')
                self.prelude = condition_steps
                if kind == 'while':
                    lines.append('while (true) {\n' + '\n'.join(condition_steps) + f'\nif (!{condition}) break;\n{yes}\n}}')
                    self.prelude = []
                else:
                    lines.append(f'if ({condition}) {{\n{yes}\n}}')
                if kind == 'if' and node.items[2]:
                    saved = self.prelude
                    no, no_returns = self.nested(node.items[2], result)
                    self.prelude = saved
                    lines.append(f'else {{\n{no}\n}}')
                    returns = yes_returns and no_returns
            elif kind == 'for':
                lines.append(self.for_loop(node, result))
            elif kind == 'match':
                lines.append(self.match(node, result))
                returns = self.last_match_returns
            elif kind == 'expr':
                expr = node.items[0]
                if expr.kind == 'call' and expr.token.text == 'print':
                    if self.freestanding:
                        raise CompileError(token, 'print requires a hosted build (not --freestanding)')
                    if len(expr.items) != 1:
                        raise CompileError(token, 'print expects exactly one argument')
                    if expr.items[0].kind == 'fstring':
                        lines.extend(self.interpolated_print(expr.items[0].token))
                        lines[start:start] = self.prelude
                        continue
                    typ, code = self.expression(expr.items[0])
                    line = self.print_code(typ, code, True)
                    if line is None:
                        raise CompileError(token, 'cannot print void' if typ == 'void' else f'cannot print values of type {typ}')
                    lines.append(line)
                else:
                    if expr.kind == 'list_new':
                        raise CompileError(token, 'a new list must be stored in a variable')
                    expr_type, code = self.expression(expr)
                    if expr_type.startswith('&'):
                        raise CompileError(token, 'a borrow must be passed directly to a function')
                    if self.is_owned(expr_type):
                        raise CompileError(token, 'an owned result must be stored, returned, or moved')
                    lines.append(f'{code};')
            lines[start:start] = self.prelude
        if not returns:
            lines.extend(self.drop_scopes(self.scopes[-1:]))
        self.scopes.pop()
        return '\n'.join(lines), returns

    def assignment(self, node):
        target, value = node.items
        if target.kind == 'name':
            typ, mutable, cname = self.variable(target.token)
            if not mutable:
                raise CompileError(target.token, self.immutable_message(target.token))
            if self.is_owned(typ):
                raise CompileError(target.token, 'owned values cannot be reassigned yet; use list methods')
            if typ.startswith('&'):
                raise CompileError(target.token, 'borrowed parameters cannot be reassigned')
            _, code = self.expect(value, typ)
            return f'{cname} = {code};'
        place = self.try_place(target) if target.kind in ('field', 'index') else None
        if place is None and target.kind == 'index':
            typ, code = self.expression(target.items[0])
            place = self.project(target, (typ, code, False, None, False))
        if place is None:
            raise CompileError(target.token, 'cannot assign to this expression')
        typ, code, mutable, root, lvalue = place
        if not mutable:
            raise CompileError(target.token, self.immutable_message(root))
        if self.is_owned(typ):
            raise CompileError(target.token, 'owned values cannot be reassigned yet; use their methods')
        if isinstance(lvalue, tuple):
            _, element, pointer, index = lvalue
            _, value_code = self.expect(value, element)
            return f'{self.list_function(element, "set")}({pointer}, {index}, {value_code});'
        if lvalue is not True:
            raise CompileError(target.token, 'cannot assign to this expression')
        _, value_code = self.expect(value, typ)
        return f'{code} = {value_code};'

    def for_loop(self, node, result):
        name, start, stop, body = node.items
        token = node.token
        if self.int_literal(start) is not None and self.int_literal(stop) is None:
            stop_type, stop_code = self.expression(stop)
            start_type, start_code = (self.expect(start, stop_type) if stop_type in INT_TYPES
                                      else self.expression(start))
        else:
            start_type, start_code = self.expression(start)
            stop_type, stop_code = (self.expect(stop, start_type) if start_type in INT_TYPES
                                    else self.expression(stop))
        if start_type not in INT_TYPES:
            raise CompileError(token, f'for range bounds must be integers, found {start_type}')
        self.require(token, stop_type, start_type)
        ctype = SCALAR_C[start_type]
        end_name = self.temp(start_type, stop_code)
        outer_steps = self.prelude
        self.scopes.append({})
        cname = self.bind(name, start_type, False)
        try:
            code, _ = self.nested(body, result, loop=True)
        finally:
            self.scopes.pop()
            self.prelude = outer_steps
        return f'for ({ctype} {cname} = {start_code}; {cname} < {end_name}; {cname}++) {{\n{code}\n}}'

    def match(self, node, result):
        token = node.token
        value, arms = node.items
        value_type, value_code = self.expression(value)
        if not self.is_enum(value_type):
            raise CompileError(token, f'match requires an enum value, found {value_type}')
        condition_steps = self.prelude
        variants = self.types[value_type][1]
        seen, compiled_arms, arm_returns = set(), [], []
        for enum_name, variant, body in arms:
            resolved = self.find_type(enum_name, enum_name.text)
            if resolved != value_type:
                raise CompileError(enum_name, f'expected enum {value_type}, found {enum_name.text}')
            if variant.text not in variants:
                raise CompileError(variant, f'enum {value_type} has no variant {variant.text!r}')
            if variant.text in seen:
                raise CompileError(variant, f'duplicate match arm {value_type}.{variant.text}')
            seen.add(variant.text)
            self.prelude = condition_steps
            arm_code, arm_does_return = self.nested(body, result)
            compiled_arms.append((variant.text, arm_code))
            arm_returns.append(arm_does_return)
        missing = [variant for variant in variants if variant not in seen]
        if missing:
            raise CompileError(token, f'non-exhaustive match; missing {value_type}.{missing[0]}')
        self.prelude = condition_steps
        branches = []
        for index, (variant, arm_code) in enumerate(compiled_arms):
            prefix = 'if' if index == 0 else 'else if'
            branches.append(f'{prefix} ({value_code} == esh_enum_{mangle(value_type)}_{variant}) {{\n{arm_code}\n}}')
        branches.append('else { esh_fail("invalid enum value"); }')
        self.last_match_returns = all(arm_returns)
        return '\n'.join(branches)

    # ----- declarations ----------------------------------------------------

    def declare(self, table, package_table, token, package, kind, info):
        name = token.text
        reserved = (name in SCALAR_C or name in RESERVED_TYPES) if table is self.types else name in RESERVED_FUNCTIONS
        names = package_table.setdefault(package, {})
        if reserved or name in names or name in KEYWORDS:
            label = kind if kind != 'func' else 'function'
            raise CompileError(token, f'duplicate or reserved {label} {name!r}')
        qualified = qualify(package, name)
        names[name] = qualified
        table[qualified] = (kind, info)
        return qualified

    def build_visibility(self, module):
        types, values = {}, {}
        for kind, token, target in module.imports:
            if kind != 'wildcard':
                continue
            for table, package_table in ((types, self.package_types), (values, self.package_values)):
                for simple, qualified in package_table.get(target, {}).items():
                    table.setdefault(simple, [])
                    if qualified not in table[simple]:
                        table[simple].append(qualified)
        for table, package_table in ((types, self.package_types), (values, self.package_values)):
            for simple, qualified in package_table.get(module.package, {}).items():
                table[simple] = [qualified]
        for kind, token, target in module.imports:
            if kind != 'single':
                continue
            package, _, simple = target.rpartition('.')
            found = False
            for table, package_table in ((types, self.package_types), (values, self.package_values)):
                if simple in package_table.get(package, {}):
                    table[simple] = [package_table[package][simple]]
                    found = True
            if not found:
                raise CompileError(token, f'package {package} has no declaration {simple!r}')
        module.vis_types, module.vis_values = types, values

    def signature_types(self, decl, module, owner=None):
        params = []
        seen = set()
        for param, raw in decl.params:
            if param.text in seen:
                raise CompileError(param, f'duplicate or reserved name {param.text!r}')
            seen.add(param.text)
            typ = self.resolve_type(param, raw, module)
            self.check_type(param, typ)
            params.append((param, typ))
        result = self.resolve_type(decl.name, decl.result, module)
        self.check_type(decl.name, result, allow_void=True)
        if result.startswith('&'):
            what = 'lists' if self.is_borrowed_list(result) else 'values'
            raise CompileError(decl.name, f'functions cannot return borrowed {what} yet')
        return params, result

    def check_type_params(self, type_params):
        seen = set()
        for param, _ in type_params:
            if param.text in seen or param.text in SCALAR_C or param.text in RESERVED_TYPES:
                raise CompileError(param, f'duplicate or reserved type parameter {param.text!r}')
            seen.add(param.text)

    def resolve_struct_fields(self, info):
        decl = info.decl
        for field_token, raw, private in decl.fields:
            if field_token.text in info.fields:
                raise CompileError(field_token, f'duplicate field {field_token.text!r}')
            typ = self.resolve_type(field_token, raw)
            if typ.startswith('&') or typ == 'void' or self.is_interface(typ):
                raise CompileError(field_token, 'struct fields support only values, not borrows or interfaces')
            info.fields[field_token.text] = (typ, private)
        if not info.fields:
            raise CompileError(decl.name, 'struct requires at least one field')
        for interface_token in decl.implements:
            interface = self.find_type(interface_token, interface_token.text)
            if interface is None or not self.is_interface(interface):
                raise CompileError(interface_token, f'{interface_token.text!r} is not an interface')
            info.implements.append(interface)

    def finish_struct(self, info):
        """Validate fields and resolve method signatures (module/subst already set)."""
        for field_token, _, _ in info.decl.fields:
            self.check_type(field_token, info.fields[field_token.text][0])
        for method in info.decl.methods:
            if method.name.text in info.methods:
                raise CompileError(method.name, f'duplicate method {method.name.text!r}')
            params, result = self.signature_types(method, info.module)
            if method.name.text == 'drop' and (not method.is_mut or method.is_static or params or result != 'void'):
                raise CompileError(method.name, 'drop must be declared as mut func drop() with no parameters')
            cname = f'esh_m_{info.cname[6:]}_{len(method.name.text)}{method.name.text}'
            info.methods[method.name.text] = FuncInfo(f'{info.name}.{method.name.text}', method,
                                                      info.module, cname, params, result, info.name, info.subst)
        for interface in info.implements:
            for method_name, (params, result) in self.types[interface][1].methods.items():
                method = info.methods.get(method_name)
                if method is None or method.decl.is_static or method.decl.private:
                    raise CompileError(info.decl.name, f'{info.name} does not implement {interface}.{method_name}')
                if method.decl.is_mut:
                    raise CompileError(method.decl.name, 'interface methods cannot be mut yet')
                if [t for _, t in method.params] != [t for _, t in params] or method.result != result:
                    raise CompileError(method.decl.name, f'{info.name}.{method_name} does not match {interface}.{method_name}')

    def vtable_name(self, struct, interface):
        return f'esh_vt_{self.types[struct][1].cname[6:]}_{mangle(interface)}'

    def compile(self):
        structs, interfaces, functions, consts = [], [], [], []
        for module in self.modules:
            package = module.package
            self.package_types.setdefault(package, {})
            self.package_values.setdefault(package, {})
            for enum in module.enums:
                variants = []
                for variant in enum.items:
                    if variant.text in variants:
                        raise CompileError(variant, f'duplicate enum variant {variant.text!r}')
                    variants.append(variant.text)
                if not variants:
                    raise CompileError(enum.token, 'enum requires at least one variant')
                self.declare(self.types, self.package_types, enum.token, package, 'enum', tuple(variants))
            for decl in module.structs:
                info = StructInfo('', decl, module)
                kind = 'generic_struct' if decl.type_params else 'struct'
                info.name = self.declare(self.types, self.package_types, decl.name, package, kind, info)
                self.check_type_params(decl.type_params)
                if kind == 'struct':
                    info.cname = f'esh_s_{mangle(info.name)}'
                    structs.append(info)
            for decl in module.interfaces:
                info = InterfaceInfo('', decl, module)
                info.name = self.declare(self.types, self.package_types, decl.name, package, 'interface', info)
                interfaces.append(info)
            for decl in module.functions:
                info = FuncInfo('', decl, module, '')
                kind = 'generic_func' if decl.type_params else 'func'
                info.qname = self.declare(self.values, self.package_values, decl.name, package, kind, info)
                self.check_type_params(decl.type_params)
                if kind == 'func':
                    functions.append(info)
            for library in module.links:
                if library not in self.links:
                    self.links.append(library)
            for node in module.consts:
                info = ConstInfo('', node, module)
                info.qname = self.declare(self.values, self.package_values, node.token, package, 'const', info)
                consts.append(info)
        for module in self.modules:
            self.build_visibility(module)

        for info in structs:
            self.module, self.type_subst = info.module, {}
            self.resolve_struct_fields(info)
        self.phase = 'ready'
        for info in interfaces:
            self.module, self.type_subst = info.module, {}
            for method in info.decl.methods:
                if method.name.text in info.methods:
                    raise CompileError(method.name, f'duplicate method {method.name.text!r}')
                info.methods[method.name.text] = self.signature_types(method, info.module)
        for info in structs + self.deferred:
            self.module, self.type_subst = info.module, info.subst
            self.finish_struct(info)
        self.pending.extend(method for info in self.deferred for method in info.methods.values())
        self.type_subst = {}
        for info in functions:
            self.module = info.module
            decl = info.decl
            info.params, info.result = self.signature_types(decl, info.module)
            if decl.extern:
                def c_compatible(typ):
                    return typ in SCALAR_C or self.is_ptr(typ) or (self.is_struct(typ) and self.is_copyable(typ))
                for param, typ in info.params:
                    if not c_compatible(typ):
                        raise CompileError(param, 'extern parameters must be numbers, bool, str, Ptr<T>, or plain structs')
                if not c_compatible(info.result):
                    raise CompileError(decl.name, 'extern results must be void, numbers, bool, str, Ptr<T>, or plain structs')
                info.cname = f'esh_x_{mangle(info.qname)}'
            elif decl.export:
                if decl.name.text == 'main' and not self.freestanding:
                    raise CompileError(decl.name, 'main cannot be exported in a hosted build')
                info.cname = decl.name.text
            else:
                info.cname = f'esh_f_{mangle(info.qname)}'
        for info in consts:
            self.module = info.module
            raw, value = info.node.items
            info.typ = self.resolve_type(info.node.token, raw)
            if info.typ not in SCALAR_C or info.typ == 'void':
                raise CompileError(info.node.token, 'constants must be numbers, bool, or str')
            if not (value.kind in ('int', 'float', 'string', 'true', 'false') or
                    (value.kind == 'unary' and value.token.kind == '-' and value.items[0].kind in ('int', 'float'))):
                raise CompileError(value.token, 'constant values must be literals')
            self.prelude = []
            self.expect(value, info.typ)

        main_name = qualify(self.root.package, 'main')
        if not self.freestanding and not self.library:
            entry = self.values.get(main_name)
            if entry is None or entry[0] != 'func':
                raise CompileError(Token('eof', '', 1, 1), 'program requires func main()')
            if entry[1].params or entry[1].result != 'void':
                raise CompileError(entry[1].decl.name, 'main must have no parameters and no return type')

        declarations, definitions, externs = [], [], []
        exported = set()
        for info in functions:
            if info.decl.extern:
                params = ', '.join(self.c_type(t) for _, t in info.params) or 'void'
                externs.append(f'extern {self.c_type(info.result)} {info.cname}({params}) '
                               f'__asm__(ESH_SYMBOL("{info.decl.extern}"));')
                continue
            if info.decl.export:
                exported.add(info.cname)
            declaration, definition = self.compile_function(info)
            declarations.append(declaration)
            definitions.append(definition)
        for info in structs:
            for method in info.methods.values():
                declaration, definition = self.compile_function(method)
                declarations.append(declaration)
                definitions.append(definition)
        while self.pending:
            declaration, definition = self.compile_function(self.pending.pop(0))
            declarations.append(declaration)
            definitions.append(definition)
        structs = [info for kind, info in self.types.values() if kind == 'struct']
        drops = [entry for entry in self.drop_functions.values() if entry]
        declarations.extend(declaration for declaration, _ in drops)

        thunks = [definition for _, definition in drops]
        for info in structs:
            for interface in info.implements:
                entries = []
                for method_name, (params, result) in self.types[interface][1].methods.items():
                    method = info.methods[method_name]
                    thunk = f'esh_th_{info.cname[6:]}_{mangle(interface)}_{len(method_name)}{method_name}'
                    param_decls = ['const void *esh_self'] + [f'{self.c_type(t)} esh_a{i}' for i, (_, t) in enumerate(params)]
                    args = [f'(const {self.c_type(info.name)} *)esh_self'] + [f'esh_a{i}' for i in range(len(params))]
                    call = f'{method.cname}({", ".join(args)})'
                    body = f'{call};' if result == 'void' else f'return {call};'
                    thunks.append(f'static {self.c_type(result)} {thunk}({", ".join(param_decls)}) {{ {body} }}')
                    entries.append(f'.m_{method_name} = {thunk}')
                thunks.append(f'static const EshVt_{mangle(interface)} {self.vtable_name(info.name, interface)} = '
                              f'{{ {", ".join(entries)} }};')

        enum_definitions = []
        for qualified, (kind, variants) in self.types.items():
            if kind != 'enum':
                continue
            members = ',\n'.join(f'    esh_enum_{mangle(qualified)}_{variant} = {index}'
                                 for index, variant in enumerate(variants))
            enum_definitions.append(f'typedef enum {{\n{members}\n}} {self.c_type(qualified)};')

        list_typedefs = [self.list_typedef(element) for element in sorted(self.list_elements)]
        type_definitions = self.type_definitions(structs, list_typedefs)
        list_definitions = [self.list_runtime(element) for element in sorted(self.list_elements)]
        interface_definitions = []
        for info in interfaces:
            vt = f'EshVt_{mangle(info.name)}'
            interface_definitions.append(f'typedef struct {vt} {vt};')
            interface_definitions.append(f'typedef struct {{ const void *self; const {vt} *vt; }} {self.c_type("&" + info.name)};')
        for info in interfaces:
            vt = f'EshVt_{mangle(info.name)}'
            members = []
            for method_name, (params, result) in info.methods.items():
                param_types = ', '.join(['const void *'] + [self.c_type(t) for _, t in params])
                members.append(f'    {self.c_type(result)} (*m_{method_name})({param_types});')
            interface_definitions.append(f'struct {vt} {{\n' + '\n'.join(members) + '\n};')

        if self.freestanding:
            weak = '' if 'esh_panic' in exported else \
                '__attribute__((weak)) void esh_panic(const char *message) { (void)message; }'
            runtime = RUNTIME_HEADERS_FREESTANDING + RUNTIME_FREESTANDING.replace('@@WEAK_PANIC@@', weak) + RUNTIME_COMMON
        else:
            runtime = RUNTIME_HEADERS_HOSTED + RUNTIME_HOSTED + RUNTIME_COMMON + RUNTIME_FILE
        parts = ([runtime] + list(self.helpers.values()) + enum_definitions + type_definitions +
                 list_definitions + interface_definitions + externs + declarations + thunks + definitions)
        program = '\n'.join(part for part in parts if part)
        if not self.freestanding and not self.library:
            program += (f'\nint main(int argc, char **argv) {{ esh_argc = argc; esh_argv = argv; '
                        f'{self.values[main_name][1].cname}(); return 0; }}')
        return program + '\n'

    def compile_function(self, info):
        self.module = info.module
        self.type_subst = info.subst
        self.current_struct = info.owner
        self.moved = set()
        names = [f'{self.c_type(t)} esh_v{self.counter + i + 1}' for i, (_, t) in enumerate(info.params)]
        self_param = []
        self_binding = None
        if info.owner and not info.decl.is_static:
            qualifier = '' if info.decl.is_mut else 'const '
            self_param = [f'{qualifier}{self.c_type(info.owner)} *esh_self']
            self_binding = (info.owner, info.decl.is_mut)
        storage = '' if info.decl.export else 'static '
        signature = f'{storage}{self.c_type(info.result)} {info.cname}({", ".join(self_param + names) or "void"})'
        code, returns = self.block(info.decl.body, info.result, info.params, self_binding)
        if info.result != 'void' and not returns:
            raise CompileError(info.decl.name, 'function must return a value on every path')
        self.current_struct = None
        self.type_subst = {}
        return signature + ';', signature + ' {\n' + code + '\n}'

    def type_definitions(self, structs, list_typedefs):
        forward = []
        for info in structs:
            ctype = self.c_type(info.name)
            forward.append(f'typedef struct {ctype} {ctype};')
        for array in self.array_types:
            ctype = self.c_type(array)
            forward.append(f'typedef struct {ctype} {ctype};')
        tokens = {info.name: info.decl.name for info in structs}
        state, bodies = {}, []

        def dependencies(typ):
            if self.is_struct(typ):
                candidates = [t for t, _ in self.types[typ][1].fields.values()]
            else:
                candidates = [self.array_parts(typ)[0]]
            return [t for t in candidates if self.is_struct(t) or self.is_array(t)]

        def visit(typ, token):
            if state.get(typ) == 'done':
                return
            if state.get(typ) == 'active':
                raise CompileError(token, f'struct {typ} contains itself by value; use Ptr<{typ}>')
            state[typ] = 'active'
            for dependency in dependencies(typ):
                visit(dependency, tokens.get(dependency, token))
            state[typ] = 'done'
            ctype = self.c_type(typ)
            if self.is_struct(typ):
                info = self.types[typ][1]
                members = '\n'.join(f'    {self.c_type(t)} esh_field_{name};' for name, (t, _) in info.fields.items())
                packed = ' __attribute__((packed))' if info.decl.packed else ''
                bodies.append(f'struct{packed} {ctype} {{\n{members}\n}};')
            else:
                element, count = self.array_parts(typ)
                bodies.append(f'struct {ctype} {{ {self.c_type(element)} data[{count}]; }};')

        for info in structs:
            visit(info.name, info.decl.name)
        for array in list(self.array_types):
            visit(array, Token('eof', '', 1, 1))
        return forward + list_typedefs + bodies


class Loader:
    """Finds modules: Java-style packages map `a.b` to directory `a/b/`."""

    def __init__(self, roots=()):
        self.extra_roots = [Path(root) for root in roots]
        self.roots = list(self.extra_roots)
        self.modules = []
        self.files = {}
        self.packages = set()
        self.active = []

    def parse(self, source, path):
        module = Parser(lex(source, str(path) if path else None)).program()
        module.path = path
        return module

    def parse_file(self, path):
        return self.parse(path.read_text(encoding='utf-8'), path)

    def load_root(self, path):
        path = path.resolve()
        module = self.parse_file(path)
        parts = module.package.split('.') if module.package else []
        source_root = path.parent
        if parts and len(path.parents) > len(parts) and all(
                path.parents[i].name == parts[-1 - i] for i in range(len(parts))):
            source_root = path.parents[len(parts)]
        self.roots = [source_root] + self.extra_roots
        self.add(module, path)
        if parts:
            self.load_package(module.package, module.package_token)
        return module

    def load_source(self, source):
        module = self.parse(source, None)
        self.add(module, None)
        return module

    def add(self, module, path):
        if path is not None:
            self.files[path] = module
            self.active.append(path)
        for kind, token, target in module.imports:
            if kind == 'file':
                if path is None:
                    raise CompileError(token, 'file imports require compiling from a file')
                imported = (path.parent / target).resolve()
                if imported.suffix != '.esh':
                    raise OSError(f'import must name an .esh file: {target}')
                if imported in self.active:
                    cycle = ' -> '.join(item.name for item in self.active + [imported])
                    raise OSError(f'import cycle: {cycle}')
                if imported not in self.files:
                    self.add(self.parse_file(imported), imported)
                continue
            package = target if kind == 'wildcard' else target.rpartition('.')[0]
            if not package:
                raise CompileError(token, f'import {target} must name a package member, like package.Name')
            self.load_package(package, token)
        # Imported modules come first so their diagnostics are reported first.
        self.modules.append(module)
        if path is not None:
            self.active.pop()

    def load_package(self, package, token):
        if package in self.packages:
            return
        self.packages.add(package)
        files = []
        # Only `std` packages come from the bundled library.
        roots = self.roots + ([LIBRARY_ROOT] if package.split('.')[0] == 'std' else [])
        for root in roots:
            directory = root.joinpath(*package.split('.'))
            if directory.is_dir():
                files = sorted(directory.glob('*.esh'))
                if files:
                    break
        if not files:
            raise CompileError(token, f'unknown package {package!r}')
        for file in files:
            file = file.resolve()
            if file in self.files:
                continue
            module = self.parse_file(file)
            if module.package != package:
                where = module.package_token or Token('eof', '', 1, 1, str(file))
                raise CompileError(where, f'{file.name} is in package directory {package} '
                                          f'but declares package {module.package or "(none)"!r}')
            self.add(module, file)


def compile_source(source: str, freestanding: bool = False, roots=()) -> str:
    loader = Loader(roots)
    root = loader.load_source(source)
    return Compiler(loader.modules, root, freestanding).compile()


def build_program(path: Path, freestanding: bool = False, roots=(), library: bool = False):
    """Compile a root file plus its imports; return (C code, libraries to link)."""
    loader = Loader(roots)
    root = loader.load_root(path)
    compiler = Compiler(loader.modules, root, freestanding, library)
    return compiler.compile(), compiler.links


def compile_path(path: Path, freestanding: bool = False, roots=()) -> str:
    return build_program(path, freestanding, roots)[0]


def main(argv=None):
    parser = argparse.ArgumentParser(description='ESH stage-zero native compiler')
    parser.add_argument('--version', action='version', version=f'esh {__version__}')
    parser.add_argument('command', choices=['check', 'emit-c', 'build', 'run'])
    parser.add_argument('source', type=Path)
    parser.add_argument('-o', '--output', type=Path)
    parser.add_argument('--cc', default='cc', help='C compiler executable (default: cc)')
    parser.add_argument('-I', '--path', action='append', default=[], type=Path,
                        help='extra package root (repeatable)')
    parser.add_argument('--freestanding', action='store_true',
                        help='no libc: build an object file for kernels and bare metal')
    parser.add_argument('--cflag', action='append', default=[],
                        help='extra flag passed to the C compiler (repeatable)')
    args = parser.parse_args(argv)
    try:
        source = args.source.read_text(encoding='utf-8')
        if args.output and args.output.resolve() == args.source.resolve():
            raise OSError('output would overwrite the source file')
        if args.freestanding and args.command == 'run':
            raise OSError('freestanding programs cannot be run directly; use build to make an object file')
        code, links = build_program(args.source, args.freestanding, args.path)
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
            default_name = args.source.stem + ('.o' if args.freestanding else '')
            output = args.output.absolute() if args.output else (
                Path(temp) / 'program' if args.command == 'run' else Path(default_name).absolute())
            if output == args.source.resolve():
                raise OSError('output would overwrite the source file')
            if args.freestanding:
                command = [args.cc, '-std=c11', '-O2', '-ffreestanding', '-nostdlib', '-c',
                           str(cfile), '-o', str(output), *args.cflag]
            else:
                command = [args.cc, '-std=c11', '-O2', str(cfile), '-o', str(output), *args.cflag,
                           *[f'-l{library}' for library in links], '-lm']
            process = subprocess.run(command, check=False)
            if process.returncode:
                return process.returncode
            if args.command == 'run':
                return subprocess.run([str(output)], check=False).returncode
        return 0
    except CompileError as error:
        token = error.token
        error_source = Path(token.source) if token.source else args.source
        print(f'{error_source}:{token.line}:{token.column}: error: {error}', file=sys.stderr)
        try:
            lines = error_source.read_text(encoding='utf-8').splitlines()
        except (OSError, UnicodeError):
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
