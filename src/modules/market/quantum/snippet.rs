//! Run MicroQiskit snippets from chat without running Python: a small interpreter for the part of Python circuit
//! code needs (assignments, for over range or a list, if, arithmetic, f-strings, print, MicroQiskit and a few math
//! functions). Anything else is refused with a plain message. Steps, gates, loops and output are capped.

use std::cell::RefCell;
use std::rc::Rc;

use super::sim::{self, py_float, Circuit};

type R<T> = Result<T, String>;

// -- values ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum V {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Complex(f64, f64),
    Str(Rc<str>),
    List(Rc<RefCell<Vec<V>>>),
    Tuple(Rc<Vec<V>>),
    Dict(Rc<RefCell<Vec<(V, V)>>>),
    Range(i64, i64, i64),
    Circuit(Rc<RefCell<Circuit>>),
    Func(&'static str),
}

fn s(x: impl Into<Rc<str>>) -> V {
    V::Str(x.into())
}

fn list(v: Vec<V>) -> V {
    V::List(Rc::new(RefCell::new(v)))
}

impl V {
    fn type_name(&self) -> &'static str {
        match self {
            V::None => "NoneType",
            V::Bool(_) => "bool",
            V::Int(_) => "int",
            V::Float(_) => "float",
            V::Complex(..) => "complex",
            V::Str(_) => "str",
            V::List(_) => "list",
            V::Tuple(_) => "tuple",
            V::Dict(_) => "dict",
            V::Range(..) => "range",
            V::Circuit(_) => "QuantumCircuit",
            V::Func(_) => "function",
        }
    }
    fn truthy(&self) -> bool {
        match self {
            V::None => false,
            V::Bool(b) => *b,
            V::Int(i) => *i != 0,
            V::Float(f) => *f != 0.0,
            V::Complex(a, b) => *a != 0.0 || *b != 0.0,
            V::Str(x) => !x.is_empty(),
            V::List(l) => !l.borrow().is_empty(),
            V::Tuple(t) => !t.is_empty(),
            V::Dict(d) => !d.borrow().is_empty(),
            V::Range(..) => !range_items(self).is_empty(),
            _ => true,
        }
    }
    fn num(&self) -> Option<f64> {
        match self {
            V::Bool(b) => Some(*b as i64 as f64),
            V::Int(i) => Some(*i as f64),
            V::Float(f) => Some(*f),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        match self {
            V::Bool(b) => Some(*b as i64),
            V::Int(i) => Some(*i),
            _ => None,
        }
    }
}

fn short_float(x: f64) -> String {
    let t = py_float(x);
    t.strip_suffix(".0").map(String::from).unwrap_or(t)
}

pub fn repr(v: &V) -> String {
    match v {
        V::Str(x) => {
            if x.contains('\'') && !x.contains('"') {
                format!("\"{x}\"")
            } else {
                format!("'{}'", x.replace('\\', "\\\\").replace('\'', "\\'").replace('\n', "\\n"))
            }
        }
        other => text(other),
    }
}

pub fn text(v: &V) -> String {
    match v {
        V::None => "None".into(),
        V::Bool(b) => if *b { "True" } else { "False" }.into(),
        V::Int(i) => i.to_string(),
        V::Float(f) => py_float(*f),
        V::Complex(a, b) => {
            let im = format!("{}j", short_float(*b));
            if *a == 0.0 && a.is_sign_positive() {
                im
            } else {
                let sign = if *b < 0.0 || (*b == 0.0 && b.is_sign_negative()) { "-" } else { "+" };
                format!("({}{sign}{}j)", short_float(*a), short_float(b.abs()))
            }
        }
        V::Str(x) => x.to_string(),
        V::List(l) => format!("[{}]", l.borrow().iter().map(repr).collect::<Vec<_>>().join(", ")),
        V::Tuple(t) => {
            if t.len() == 1 {
                format!("({},)", repr(&t[0]))
            } else {
                format!("({})", t.iter().map(repr).collect::<Vec<_>>().join(", "))
            }
        }
        V::Dict(d) => format!(
            "{{{}}}",
            d.borrow().iter().map(|(k, v)| format!("{}: {}", repr(k), repr(v))).collect::<Vec<_>>().join(", ")
        ),
        V::Range(a, b, st) => {
            if *st == 1 {
                format!("range({a}, {b})")
            } else {
                format!("range({a}, {b}, {st})")
            }
        }
        V::Circuit(c) => {
            let c = c.borrow();
            format!("<QuantumCircuit {} qubits, {} operations>", c.num_qubits, c.data.len())
        }
        V::Func(n) => format!("<built-in function {n}>"),
    }
}

fn eq(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::None, V::None) => true,
        (V::Str(x), V::Str(y)) => x == y,
        (V::List(x), V::List(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| eq(a, b))
        }
        (V::Tuple(x), V::Tuple(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|(a, b)| eq(a, b)),
        (V::Complex(a, b), V::Complex(c, d)) => a == c && b == d,
        (V::Complex(a, b), o) | (o, V::Complex(a, b)) => o.num().is_some_and(|x| x == *a && *b == 0.0),
        (V::Circuit(x), V::Circuit(y)) => Rc::ptr_eq(x, y),
        (V::Dict(x), V::Dict(y)) => {
            let (x, y) = (x.borrow(), y.borrow());
            x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(k2, v2)| eq(k, k2) && eq(v, v2)))
        }
        _ => match (a.num(), b.num()) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

fn cmp(a: &V, b: &V) -> R<std::cmp::Ordering> {
    use std::cmp::Ordering;
    match (a, b) {
        (V::Str(x), V::Str(y)) => Ok(x.cmp(y)),
        (V::List(_) | V::Tuple(_), V::List(_) | V::Tuple(_)) => {
            let (x, y) = (items(a)?, items(b)?);
            for (p, q) in x.iter().zip(y.iter()) {
                let o = cmp(p, q)?;
                if o != Ordering::Equal {
                    return Ok(o);
                }
            }
            Ok(x.len().cmp(&y.len()))
        }
        _ => match (a.num(), b.num()) {
            (Some(x), Some(y)) => x.partial_cmp(&y).ok_or_else(|| "can't compare nan".to_string()),
            _ => Err(format!("'<' not supported between instances of '{}' and '{}'", a.type_name(), b.type_name())),
        },
    }
}

fn range_items(v: &V) -> Vec<V> {
    let V::Range(a, b, st) = v else { return vec![] };
    let mut out = vec![];
    let mut i = *a;
    while (*st > 0 && i < *b) || (*st < 0 && i > *b) {
        out.push(V::Int(i));
        i += st;
    }
    out
}

fn items(v: &V) -> R<Vec<V>> {
    Ok(match v {
        V::List(l) => l.borrow().clone(),
        V::Tuple(t) => t.to_vec(),
        V::Str(x) => x.chars().map(|c| s(c.to_string())).collect(),
        V::Dict(d) => d.borrow().iter().map(|(k, _)| k.clone()).collect(),
        V::Range(..) => range_items(v),
        other => return Err(format!("'{}' object is not iterable", other.type_name())),
    })
}

// -- tokens ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum T {
    Name(String),
    Int(i64),
    Float(f64),
    Imag(f64),
    Str(String, bool),
    Op(String),
    Newline,
    Indent,
    Dedent,
    End,
}

fn tokenize(src: &str) -> R<Vec<(T, usize)>> {
    let mut out: Vec<(T, usize)> = vec![];
    let mut indents = vec![0usize];
    let chars: Vec<char> = src.replace("\r\n", "\n").replace('\t', "    ").chars().collect();
    let (mut i, mut line, mut depth, mut at_start) = (0usize, 1usize, 0i32, true);
    while i < chars.len() {
        if at_start && depth == 0 {
            let mut col = 0;
            while i < chars.len() && chars[i] == ' ' {
                col += 1;
                i += 1;
            }
            if i >= chars.len() || chars[i] == '\n' || chars[i] == '#' {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                if i < chars.len() {
                    i += 1;
                    line += 1;
                }
                continue;
            }
            at_start = false;
            if col > *indents.last().unwrap() {
                indents.push(col);
                out.push((T::Indent, line));
            } else {
                while col < *indents.last().unwrap() {
                    indents.pop();
                    out.push((T::Dedent, line));
                }
                if col != *indents.last().unwrap() {
                    return Err(format!(
                        "Python syntax error on line {line}: unindent does not match any outer indentation level"
                    ));
                }
            }
        }
        let c = chars[i];
        match c {
            '\n' => {
                if depth == 0 {
                    out.push((T::Newline, line));
                    at_start = true;
                }
                line += 1;
                i += 1;
            }
            ' ' => i += 1,
            '#' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\\' if chars.get(i + 1) == Some(&'\n') => {
                i += 2;
                line += 1;
            }
            c if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_alphanumeric()
                        || chars[i] == '.'
                        || chars[i] == '_'
                        || ((chars[i] == '+' || chars[i] == '-') && matches!(chars[i - 1], 'e' | 'E')))
                {
                    i += 1;
                }
                let t: String = chars[start..i].iter().filter(|c| **c != '_').collect();
                let bad = || format!("Python syntax error on line {line}: invalid number {t}");
                if let Some(im) = t.strip_suffix(['j', 'J']) {
                    out.push((T::Imag(im.parse().map_err(|_| bad())?), line));
                } else if t.contains(['.', 'e', 'E']) && !t.starts_with("0x") {
                    out.push((T::Float(t.parse().map_err(|_| bad())?), line));
                } else if let Some(h) = t.strip_prefix("0x") {
                    out.push((T::Int(i64::from_str_radix(h, 16).map_err(|_| bad())?), line));
                } else {
                    out.push((T::Int(t.parse().map_err(|_| bad())?), line));
                }
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let lower = word.to_lowercase();
                if i < chars.len()
                    && (chars[i] == '\'' || chars[i] == '"')
                    && ["f", "r", "b", "rf", "fr", "u"].contains(&lower.as_str())
                {
                    let (st, j, l) = string(&chars, i, line)?;
                    i = j;
                    line = l;
                    out.push((T::Str(st, lower.contains('f')), line));
                } else {
                    out.push((T::Name(word), line));
                }
            }
            '\'' | '"' => {
                let (st, j, l) = string(&chars, i, line)?;
                i = j;
                line = l;
                out.push((T::Str(st, false), line));
            }
            _ => {
                let three: String = chars[i..(i + 3).min(chars.len())].iter().collect();
                let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
                let op = if ["**=", "//=", "...", "->", "<<=", ">>="].contains(&three.as_str()) {
                    three
                } else if ["**", "//", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "->", "<<", ">>", ":="]
                    .contains(&two.as_str())
                {
                    two
                } else {
                    c.to_string()
                };
                if !"()[]{},:.;+-*/%<>=!@&|^~".contains(c) {
                    return Err(format!("Python syntax error on line {line}: invalid character '{c}'"));
                }
                match op.as_str() {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth -= 1,
                    _ => {}
                }
                i += op.chars().count();
                out.push((T::Op(op), line));
            }
        }
    }
    out.push((T::Newline, line));
    while indents.len() > 1 {
        indents.pop();
        out.push((T::Dedent, line));
    }
    out.push((T::End, line));
    Ok(out)
}

fn string(chars: &[char], mut i: usize, mut line: usize) -> R<(String, usize, usize)> {
    let q = chars[i];
    let triple = chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q);
    i += if triple { 3 } else { 1 };
    let mut out = String::new();
    loop {
        let Some(&c) = chars.get(i) else {
            return Err(format!("Python syntax error on line {line}: unterminated string literal"));
        };
        if c == q && (!triple || (chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q))) {
            i += if triple { 3 } else { 1 };
            return Ok((out, i, line));
        }
        if c == '\n' {
            if !triple {
                return Err(format!("Python syntax error on line {line}: unterminated string literal"));
            }
            line += 1;
        }
        if c == '\\' {
            let n = chars.get(i + 1).copied().unwrap_or('\\');
            match n {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                '\\' | '\'' | '"' => out.push(n),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            i += 2;
            continue;
        }
        out.push(c);
        i += 1;
    }
}

// -- syntax ------------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum E {
    Const(V),
    Name(String),
    Bin(String, Box<E>, Box<E>),
    Unary(String, Box<E>),
    And(Vec<E>),
    Or(Vec<E>),
    Compare(Box<E>, Vec<(String, E)>),
    IfExp(Box<E>, Box<E>, Box<E>),
    List(Vec<E>),
    Tuple(Vec<E>),
    Dict(Vec<(E, E)>),
    Index(Box<E>, Box<E>),
    Slice(Box<E>, Option<Box<E>>, Option<Box<E>>, Option<Box<E>>),
    FStr(Vec<(String, Option<(E, String)>)>),
    Attr(Box<E>, String),
    Call(Box<E>, Vec<E>, Vec<(String, E)>),
    Bad(&'static str),
}

#[derive(Clone, Debug)]
enum S {
    Expr(E),
    Assign(Vec<E>, E),
    Aug(String, String, E),
    For(E, E, Vec<(S, usize)>),
    If(E, Vec<(S, usize)>, Vec<(S, usize)>),
    Pass,
    Import(String),
    Bad(&'static str),
}

struct P {
    t: Vec<(T, usize)>,
    i: usize,
}

impl P {
    fn peek(&self) -> &T {
        &self.t[self.i].0
    }
    fn line(&self) -> usize {
        self.t[self.i.min(self.t.len() - 1)].1
    }
    fn next(&mut self) -> T {
        let t = self.t[self.i].0.clone();
        self.i = (self.i + 1).min(self.t.len() - 1);
        t
    }
    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), T::Op(o) if o == op)
    }
    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), T::Name(n) if n == w)
    }
    fn eat(&mut self, op: &str) -> bool {
        if self.is(op) {
            self.next();
            true
        } else {
            false
        }
    }
    fn err<X>(&self, msg: &str) -> R<X> {
        Err(format!("Python syntax error on line {}: {msg}", self.line()))
    }
    fn expect(&mut self, op: &str) -> R<()> {
        if self.eat(op) {
            Ok(())
        } else {
            self.err("invalid syntax")
        }
    }

    fn block(&mut self) -> R<Vec<(S, usize)>> {
        self.expect(":")?;
        if !matches!(self.peek(), T::Newline) {
            // one-line body: `for i in range(3): qc.h(i)`
            let line = self.line();
            let st = self.simple()?;
            return Ok(vec![(st, line)]);
        }
        self.next();
        if !matches!(self.peek(), T::Indent) {
            return self.err("expected an indented block");
        }
        self.next();
        let mut out = vec![];
        while !matches!(self.peek(), T::Dedent | T::End) {
            if matches!(self.peek(), T::Newline) {
                self.next();
                continue;
            }
            out.push(self.stmt()?);
        }
        if matches!(self.peek(), T::Dedent) {
            self.next();
        }
        Ok(out)
    }

    fn program(&mut self) -> R<Vec<(S, usize)>> {
        let mut out = vec![];
        while !matches!(self.peek(), T::End) {
            if matches!(self.peek(), T::Newline | T::Dedent | T::Indent) {
                if matches!(self.peek(), T::Indent) {
                    return self.err("unexpected indent");
                }
                self.next();
                continue;
            }
            out.push(self.stmt()?);
        }
        Ok(out)
    }

    fn stmt(&mut self) -> R<(S, usize)> {
        let line = self.line();
        if let T::Name(w) = self.peek().clone() {
            match w.as_str() {
                "for" => {
                    self.next();
                    let target = self.targets()?;
                    if !self.is_word("in") {
                        return self.err("invalid syntax");
                    }
                    self.next();
                    let iter = self.tuple_expr()?;
                    let body = self.block()?;
                    return Ok((S::For(target, iter, body), line));
                }
                "if" => {
                    self.next();
                    return Ok((self.if_rest()?, line));
                }
                "while" | "def" | "class" | "try" | "with" | "async" => {
                    let bad = match w.as_str() {
                        "while" => "While",
                        "def" => "FunctionDef",
                        "class" => "ClassDef",
                        "try" => "Try",
                        "with" => "With",
                        _ => "AsyncFunctionDef",
                    };
                    // skip the whole statement and its block
                    while !matches!(self.peek(), T::Newline | T::End) {
                        self.next();
                    }
                    return Ok((S::Bad(bad), line));
                }
                _ => {}
            }
        }
        let st = self.simple()?;
        Ok((st, line))
    }

    fn if_rest(&mut self) -> R<S> {
        let test = self.expr()?;
        let body = self.block()?;
        while matches!(self.peek(), T::Newline) {
            self.next();
        }
        let orelse = if self.is_word("elif") {
            self.next();
            let line = self.line();
            vec![(self.if_rest()?, line)]
        } else if self.is_word("else") {
            self.next();
            self.block()?
        } else {
            vec![]
        };
        Ok(S::If(test, body, orelse))
    }

    /// A simple statement, then the end of the line (`;` separated ones become one block).
    fn simple(&mut self) -> R<S> {
        let st = self.small()?;
        if self.eat(";") && !matches!(self.peek(), T::Newline | T::End) {
            let line = self.line();
            let rest = self.simple()?;
            return Ok(S::If(E::Const(V::Bool(true)), vec![(st, line), (rest, line)], vec![]));
        }
        if !matches!(self.peek(), T::Newline | T::End | T::Dedent) {
            return self.err("invalid syntax");
        }
        Ok(st)
    }

    fn small(&mut self) -> R<S> {
        if let T::Name(w) = self.peek().clone() {
            let bad = match w.as_str() {
                "pass" => {
                    self.next();
                    return Ok(S::Pass);
                }
                "import" | "from" => {
                    self.next();
                    let module = match self.next() {
                        T::Name(n) => n,
                        _ => return self.err("invalid syntax"),
                    };
                    let mut module = module;
                    while self.eat(".") {
                        if let T::Name(n) = self.next() {
                            module = format!("{module}.{n}");
                        }
                    }
                    while !matches!(self.peek(), T::Newline | T::End) && !self.is(";") {
                        self.next();
                    }
                    return Ok(S::Import(module));
                }
                "return" => Some("Return"),
                "del" => Some("Delete"),
                "global" => Some("Global"),
                "nonlocal" => Some("Nonlocal"),
                "break" => Some("Break"),
                "continue" => Some("Continue"),
                "raise" => Some("Raise"),
                "assert" => Some("Assert"),
                "yield" => Some("Expr"),
                _ => None,
            };
            if let Some(b) = bad {
                while !matches!(self.peek(), T::Newline | T::End) {
                    self.next();
                }
                return Ok(S::Bad(b));
            }
        }
        let first = self.tuple_expr()?;
        for (op, name) in
            [("+=", "+"), ("-=", "-"), ("*=", "*"), ("/=", "/"), ("//=", "//"), ("%=", "%"), ("**=", "**")]
        {
            if self.eat(op) {
                let E::Name(n) = first else { return self.err("only names can be changed with an operator here") };
                let v = self.tuple_expr()?;
                return Ok(S::Aug(n, name.into(), v));
            }
        }
        if self.is("=") {
            let mut targets = vec![first];
            let mut value;
            loop {
                self.expect("=")?;
                value = self.tuple_expr()?;
                if self.is("=") {
                    targets.push(value);
                } else {
                    break;
                }
            }
            return Ok(S::Assign(targets, value));
        }
        Ok(S::Expr(first))
    }

    fn targets(&mut self) -> R<E> {
        let mut v = vec![self.arith()?];
        while self.eat(",") {
            if self.is_word("in") {
                break;
            }
            v.push(self.arith()?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { E::Tuple(v) })
    }

    fn tuple_expr(&mut self) -> R<E> {
        let first = self.expr()?;
        if !self.is(",") {
            return Ok(first);
        }
        let mut v = vec![first];
        while self.eat(",") {
            if matches!(self.peek(), T::Newline | T::End) || self.is("=") || self.is(")") || self.is(":") {
                break;
            }
            v.push(self.expr()?);
        }
        Ok(E::Tuple(v))
    }

    fn expr(&mut self) -> R<E> {
        if self.is_word("lambda") {
            while !matches!(self.peek(), T::Newline | T::End) && !self.is(")") && !self.is(",") {
                self.next();
            }
            return Ok(E::Bad("Lambda"));
        }
        let body = self.or()?;
        if self.is_word("if") {
            self.next();
            let test = self.or()?;
            if !self.is_word("else") {
                return self.err("expected 'else' after 'if' expression");
            }
            self.next();
            let other = self.expr()?;
            return Ok(E::IfExp(Box::new(test), Box::new(body), Box::new(other)));
        }
        Ok(body)
    }

    fn or(&mut self) -> R<E> {
        let mut v = vec![self.and()?];
        while self.is_word("or") {
            self.next();
            v.push(self.and()?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { E::Or(v) })
    }

    fn and(&mut self) -> R<E> {
        let mut v = vec![self.not()?];
        while self.is_word("and") {
            self.next();
            v.push(self.not()?);
        }
        Ok(if v.len() == 1 { v.remove(0) } else { E::And(v) })
    }

    fn not(&mut self) -> R<E> {
        if self.is_word("not") {
            self.next();
            return Ok(E::Unary("not".into(), Box::new(self.not()?)));
        }
        self.compare()
    }

    fn compare(&mut self) -> R<E> {
        let left = self.arith()?;
        let mut ops = vec![];
        loop {
            let op = match self.peek() {
                T::Op(o) if ["==", "!=", "<", "<=", ">", ">="].contains(&o.as_str()) => o.clone(),
                T::Name(n) if n == "in" => "in".into(),
                T::Name(n) if n == "not" => {
                    if matches!(&self.t[self.i + 1].0, T::Name(m) if m == "in") {
                        self.next();
                        "not in".into()
                    } else {
                        break;
                    }
                }
                T::Name(n) if n == "is" => {
                    self.next();
                    if self.is_word("not") {
                        self.next();
                        ops.push(("!=".to_string(), self.arith()?));
                    } else {
                        ops.push(("==".to_string(), self.arith()?));
                    }
                    continue;
                }
                _ => break,
            };
            self.next();
            ops.push((op, self.arith()?));
        }
        Ok(if ops.is_empty() { left } else { E::Compare(Box::new(left), ops) })
    }

    fn arith(&mut self) -> R<E> {
        let mut v = self.term()?;
        while let T::Op(o) = self.peek().clone() {
            if o != "+" && o != "-" {
                if ["|", "&", "^", "<<", ">>"].contains(&o.as_str()) {
                    self.next();
                    let _ = self.term()?;
                    return Ok(E::Bad("BinOp"));
                }
                break;
            }
            self.next();
            v = E::Bin(o, Box::new(v), Box::new(self.term()?));
        }
        Ok(v)
    }

    fn term(&mut self) -> R<E> {
        let mut v = self.unary()?;
        while let T::Op(o) = self.peek().clone() {
            if !["*", "/", "//", "%", "@"].contains(&o.as_str()) {
                break;
            }
            self.next();
            v = E::Bin(o, Box::new(v), Box::new(self.unary()?));
        }
        Ok(v)
    }

    fn unary(&mut self) -> R<E> {
        if let T::Op(o) = self.peek().clone() {
            if o == "-" || o == "+" || o == "~" {
                self.next();
                return Ok(E::Unary(o, Box::new(self.unary()?)));
            }
        }
        self.power()
    }

    fn power(&mut self) -> R<E> {
        let base = self.postfix()?;
        if self.eat("**") {
            return Ok(E::Bin("**".into(), Box::new(base), Box::new(self.unary()?)));
        }
        Ok(base)
    }

    fn postfix(&mut self) -> R<E> {
        let mut v = self.atom()?;
        loop {
            if self.eat(".") {
                match self.next() {
                    T::Name(n) => v = E::Attr(Box::new(v), n),
                    _ => return self.err("invalid syntax"),
                }
            } else if self.eat("(") {
                let (mut args, mut kwargs) = (vec![], vec![]);
                while !self.is(")") {
                    if self.is("*") || self.is("**") {
                        let star = self.is("*");
                        self.next();
                        let _ = self.expr()?;
                        args.push(E::Bad(if star { "*args" } else { "**kwargs" }));
                    } else if matches!(self.peek(), T::Name(_)) && matches!(&self.t[self.i + 1].0, T::Op(o) if o == "=")
                    {
                        let T::Name(k) = self.next() else { unreachable!() };
                        self.next();
                        kwargs.push((k, self.expr()?));
                    } else {
                        args.push(self.expr()?);
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect(")")?;
                v = E::Call(Box::new(v), args, kwargs);
            } else if self.eat("[") {
                let idx = self.subscript()?;
                self.expect("]")?;
                v = match idx {
                    E::Slice(_, a, b, c) => E::Slice(Box::new(v), a, b, c),
                    other => E::Index(Box::new(v), Box::new(other)),
                };
            } else {
                return Ok(v);
            }
        }
    }

    fn subscript(&mut self) -> R<E> {
        let part = |p: &mut P| -> R<Option<Box<E>>> {
            if p.is(":") || p.is("]") {
                Ok(None)
            } else {
                Ok(Some(Box::new(p.expr()?)))
            }
        };
        let a = part(self)?;
        if !self.is(":") {
            return Ok(*a.ok_or_else(|| "Python syntax error: invalid syntax".to_string())?);
        }
        self.next();
        let b = part(self)?;
        let c = if self.eat(":") { part(self)? } else { None };
        Ok(E::Slice(Box::new(E::Const(V::None)), a, b, c))
    }

    fn atom(&mut self) -> R<E> {
        let line = self.line();
        match self.next() {
            T::Int(i) => Ok(E::Const(V::Int(i))),
            T::Float(f) => Ok(E::Const(V::Float(f))),
            T::Imag(f) => Ok(E::Const(V::Complex(0.0, f))),
            T::Str(mut st, mut f) => {
                // adjacent strings join
                let mut parts = vec![(st.clone(), f)];
                while let T::Str(more, g) = self.peek().clone() {
                    self.next();
                    parts.push((more, g));
                }
                if parts.len() > 1 {
                    if parts.iter().any(|p| p.1) {
                        let mut all = vec![];
                        for (text, isf) in parts {
                            if isf {
                                if let E::FStr(ps) = fstring(&text, line)? {
                                    all.extend(ps);
                                }
                            } else {
                                all.push((text, None));
                            }
                        }
                        return Ok(E::FStr(all));
                    }
                    st = parts.iter().map(|p| p.0.as_str()).collect();
                    f = false;
                }
                if f {
                    fstring(&st, line)
                } else {
                    Ok(E::Const(s(st)))
                }
            }
            T::Name(n) => Ok(match n.as_str() {
                "True" => E::Const(V::Bool(true)),
                "False" => E::Const(V::Bool(false)),
                "None" => E::Const(V::None),
                _ => E::Name(n),
            }),
            T::Op(o) if o == "(" => {
                if self.eat(")") {
                    return Ok(E::Tuple(vec![]));
                }
                let first = self.expr()?;
                if self.is_word("for") {
                    while !self.is(")") {
                        self.next();
                    }
                    self.next();
                    return Ok(E::Bad("GeneratorExp"));
                }
                if self.eat(")") {
                    return Ok(first);
                }
                let mut v = vec![first];
                while self.eat(",") {
                    if self.is(")") {
                        break;
                    }
                    v.push(self.expr()?);
                }
                self.expect(")")?;
                Ok(E::Tuple(v))
            }
            T::Op(o) if o == "[" => {
                let mut v = vec![];
                while !self.is("]") {
                    v.push(self.expr()?);
                    if self.is_word("for") {
                        while !self.is("]") {
                            self.next();
                        }
                        self.next();
                        return Ok(E::Bad("ListComp"));
                    }
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect("]")?;
                Ok(E::List(v))
            }
            T::Op(o) if o == "{" => {
                let mut v = vec![];
                while !self.is("}") {
                    let k = self.expr()?;
                    if !self.eat(":") {
                        return self.err("sets aren't supported here");
                    }
                    v.push((k, self.expr()?));
                    if !self.eat(",") {
                        break;
                    }
                }
                self.expect("}")?;
                Ok(E::Dict(v))
            }
            _ => Err(format!("Python syntax error on line {line}: invalid syntax")),
        }
    }
}

fn fstring(text: &str, line: usize) -> R<E> {
    let chars: Vec<char> = text.chars().collect();
    let (mut parts, mut lit, mut i) = (vec![], String::new(), 0);
    while i < chars.len() {
        let c = chars[i];
        if c == '{' && chars.get(i + 1) == Some(&'{') {
            lit.push('{');
            i += 2;
            continue;
        }
        if c == '}' && chars.get(i + 1) == Some(&'}') {
            lit.push('}');
            i += 2;
            continue;
        }
        if c == '{' {
            let mut depth = 1;
            let start = i + 1;
            i += 1;
            while i < chars.len() && depth > 0 {
                match chars[i] {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => depth -= 1,
                    _ => {}
                }
                if depth > 0 {
                    i += 1;
                }
            }
            let inner: String = chars[start..i.min(chars.len())].iter().collect();
            i += 1;
            // the format spec is after the last top-level ':'
            let (mut code, mut spec) = (inner.clone(), String::new());
            let mut d = 0;
            for (k, ch) in inner.char_indices() {
                match ch {
                    '(' | '[' | '{' => d += 1,
                    ')' | ']' | '}' => d -= 1,
                    ':' if d == 0 => {
                        code = inner[..k].to_string();
                        spec = inner[k + 1..].to_string();
                        break;
                    }
                    _ => {}
                }
            }
            let code = code.trim_end_matches('=').trim_end_matches("!r").trim_end_matches("!s").to_string();
            let mut p = P {
                t: tokenize(&code)
                    .map_err(|_| format!("Python syntax error on line {line}: f-string: invalid syntax"))?,
                i: 0,
            };
            let e = p.expr().map_err(|_| format!("Python syntax error on line {line}: f-string: invalid syntax"))?;
            parts.push((std::mem::take(&mut lit), Some((e, spec))));
            continue;
        }
        lit.push(c);
        i += 1;
    }
    parts.push((lit, None));
    Ok(E::FStr(parts))
}

/// Python's format() mini-language for numbers and text: [[fill]align][sign][0][width][,][.precision][type].
pub fn format_spec(v: &V, spec: &str) -> R<String> {
    if spec.is_empty() {
        return Ok(text(v));
    }
    let c: Vec<char> = spec.chars().collect();
    let mut i = 0;
    let (mut fill, mut align) = (' ', None);
    if c.len() >= 2 && "<>^=".contains(c[1]) {
        fill = c[0];
        align = Some(c[1]);
        i = 2;
    } else if !c.is_empty() && "<>^=".contains(c[0]) {
        align = Some(c[0]);
        i = 1;
    }
    let mut sign = '-';
    if i < c.len() && "+- ".contains(c[i]) {
        sign = c[i];
        i += 1;
    }
    if i < c.len() && c[i] == '0' {
        fill = '0';
        if align.is_none() {
            align = Some('=');
        }
        i += 1;
    }
    let mut width = 0usize;
    while i < c.len() && c[i].is_ascii_digit() {
        width = width * 10 + c[i].to_digit(10).unwrap_or(0) as usize;
        i += 1;
    }
    let mut comma = false;
    if i < c.len() && (c[i] == ',' || c[i] == '_') {
        comma = true;
        i += 1;
    }
    let mut prec = None;
    if i < c.len() && c[i] == '.' {
        i += 1;
        let mut p = 0usize;
        while i < c.len() && c[i].is_ascii_digit() {
            p = p * 10 + c[i].to_digit(10).unwrap_or(0) as usize;
            i += 1;
        }
        prec = Some(p);
    }
    let ty = c.get(i).copied();
    let group = |digits: &str| -> String {
        if !comma {
            return digits.to_string();
        }
        let (int, frac) = digits
            .split_once('.')
            .map(|(a, b)| (a.to_string(), format!(".{b}")))
            .unwrap_or((digits.to_string(), String::new()));
        let mut out = String::new();
        for (k, ch) in int.chars().enumerate() {
            if k > 0 && (int.len() - k) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out + &frac
    };
    let (neg, body) = match (v, ty) {
        (V::Str(x), None | Some('s')) => {
            (false, prec.map(|p| x.chars().take(p).collect()).unwrap_or_else(|| x.to_string()))
        }
        (_, Some('d')) => {
            let n = v.int().ok_or("Unknown format code 'd' for that value")?;
            (n < 0, group(&n.abs().to_string()))
        }
        (_, Some('f' | 'F')) => {
            let x = v.num().ok_or("That format needs a number")?;
            (x < 0.0, group(&format!("{:.*}", prec.unwrap_or(6), x.abs())))
        }
        (_, Some('%')) => {
            let x = v.num().ok_or("That format needs a number")?;
            (x < 0.0, format!("{:.*}%", prec.unwrap_or(6), x.abs() * 100.0))
        }
        (_, Some('e' | 'E')) => {
            let x = v.num().ok_or("That format needs a number")?;
            let t = format!("{:.*e}", prec.unwrap_or(6), x.abs());
            let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
            let e: i32 = e.parse().unwrap_or(0);
            (x < 0.0, format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()))
        }
        (_, Some('g') | None) if v.num().is_some() && !matches!(v, V::Bool(_)) => {
            let x = v.num().unwrap_or(0.0);
            let t = match (prec, v) {
                (Some(p), _) => {
                    let p = p.max(1);
                    let t = format!("{:.*e}", p - 1, x.abs());
                    let exp: i32 = t.split_once('e').map(|(_, e)| e.parse().unwrap_or(0)).unwrap_or(0);
                    if exp < -4 || exp >= p as i32 {
                        let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
                        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
                        format!("{m}e{}{:02}", if exp < 0 { '-' } else { '+' }, e.parse::<i32>().unwrap_or(0).abs())
                    } else {
                        let t = format!("{:.*}", (p as i32 - 1 - exp).max(0) as usize, x.abs());
                        if t.contains('.') {
                            t.trim_end_matches('0').trim_end_matches('.').to_string()
                        } else {
                            t
                        }
                    }
                }
                (None, V::Int(n)) => n.abs().to_string(),
                _ => text(&V::Float(x.abs())),
            };
            (x < 0.0, group(&t))
        }
        (_, None) => (false, text(v)),
        (_, Some(t)) => return Err(format!("Unknown format code '{t}' for object of type '{}'", v.type_name())),
    };
    let signed = match (neg, sign) {
        (true, _) => format!("-{body}"),
        (false, '+') => format!("+{body}"),
        (false, ' ') => format!(" {body}"),
        _ => body.clone(),
    };
    let len = signed.chars().count();
    if len >= width {
        return Ok(signed);
    }
    let pad = width - len;
    let default = if matches!(v, V::Str(_)) { '<' } else { '>' };
    let f = fill.to_string();
    Ok(match align.unwrap_or(default) {
        '<' => format!("{signed}{}", f.repeat(pad)),
        '^' => format!("{}{signed}{}", f.repeat(pad / 2), f.repeat(pad - pad / 2)),
        '=' => {
            let (s0, rest) =
                if signed.starts_with(['-', '+', ' ']) { signed.split_at(1) } else { ("", signed.as_str()) };
            format!("{s0}{}{rest}", f.repeat(pad))
        }
        _ => format!("{}{signed}", f.repeat(pad)),
    })
}

// -- running -----------------------------------------------------------------------------------------------

const FUNCS: [&str; 33] = [
    "QuantumCircuit",
    "simulate",
    "from_qasm",
    "print",
    "range",
    "len",
    "abs",
    "round",
    "min",
    "max",
    "int",
    "float",
    "str",
    "bool",
    "sum",
    "sorted",
    "list",
    "dict",
    "enumerate",
    "zip",
    "sqrt",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
    "exp",
    "log",
    "radians",
    "degrees",
    "complex",
];
const GATE_METHODS: [&str; 28] = [
    "id",
    "h",
    "x",
    "y",
    "z",
    "s",
    "sdg",
    "t",
    "tdg",
    "sx",
    "sxdg",
    "rx",
    "ry",
    "rz",
    "p",
    "cx",
    "cy",
    "cz",
    "ch",
    "swap",
    "cp",
    "ccx",
    "ccz",
    "measure",
    "barrier",
    "measure_all",
    "draw",
    "qasm",
];

pub struct Runner {
    pub max_qubits: usize,
    pub max_gates: usize,
    pub max_steps: usize,
    pub max_output: usize,
    steps: usize,
    sims: usize,
    out: String,
    circuits: Vec<Rc<RefCell<Circuit>>>,
    env: std::collections::HashMap<String, V>,
}

/// What a snippet left behind: its circuit (qc, or the last one made) and what it printed.
pub struct Ran {
    pub circuit: Option<Circuit>,
    pub printed: String,
}

impl Runner {
    pub fn new(max_qubits: usize, max_gates: usize) -> Runner {
        Runner {
            max_qubits,
            max_gates,
            max_steps: 20000,
            max_output: 3000,
            steps: 0,
            sims: 0,
            out: String::new(),
            circuits: vec![],
            env: Default::default(),
        }
    }

    pub fn run(mut self, source: &str) -> R<Ran> {
        let mut p = P { t: tokenize(source)?, i: 0 };
        let prog = p.program()?;
        self.block(&prog)?;
        let qc = match self.env.get("qc") {
            Some(V::Circuit(c)) => Some(c.borrow().clone()),
            _ => self.circuits.last().map(|c| c.borrow().clone()),
        };
        Ok(Ran { circuit: qc, printed: self.out })
    }

    fn tick(&mut self) -> R<()> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err("That ran too long.".into());
        }
        let gates: usize = self.circuits.iter().map(|c| c.borrow().data.len()).sum();
        if gates > self.max_gates {
            return Err(format!("That's more than {} gates.", self.max_gates));
        }
        Ok(())
    }

    fn block(&mut self, body: &[(S, usize)]) -> R<()> {
        for (st, line) in body {
            self.stmt(st, *line)?;
        }
        Ok(())
    }

    fn stmt(&mut self, st: &S, line: usize) -> R<()> {
        self.tick()?;
        let at = format!(" (line {line})");
        match st {
            S::Import(m) => {
                if !["microqiskit", "math", "qiskit"].contains(&m.split('.').next().unwrap_or("")) {
                    return Err(format!("Only microqiskit and math can be imported{at}."));
                }
                Ok(())
            }
            S::Expr(e) => self.expr(e, line).map(|_| ()),
            S::Assign(targets, e) => {
                let v = self.expr(e, line)?;
                for t in targets {
                    self.assign(t, v.clone(), &at)?;
                }
                Ok(())
            }
            S::Aug(name, op, e) => {
                let cur = self.name(name, &at)?;
                let r = self.expr(e, line)?;
                let v = self.binop(op, cur, r, &at)?;
                self.env.insert(name.clone(), v);
                Ok(())
            }
            S::For(target, iter, body) => {
                let it = self.expr(iter, line)?;
                if !matches!(it, V::Range(..) | V::List(_) | V::Tuple(_) | V::Str(_) | V::Dict(_)) {
                    return Err(format!("for can loop over range(), a list or a string{at}."));
                }
                for (count, item) in items(&it)?.into_iter().enumerate() {
                    if count >= 2000 {
                        return Err("Loops are limited to 2000 turns here.".into());
                    }
                    self.assign(target, item, &at)?;
                    self.block(body)?;
                }
                Ok(())
            }
            S::If(test, body, orelse) => {
                let t = self.expr(test, line)?.truthy();
                self.block(if t { body } else { orelse })
            }
            S::Pass => Ok(()),
            S::Bad(kind) => Err(format!("{kind} isn't supported here{at}. Circuits only need assignments, for, if, print and MicroQiskit calls.")),
        }
    }

    fn assign(&mut self, t: &E, v: V, at: &str) -> R<()> {
        match t {
            E::Name(n) => {
                if FUNCS.contains(&n.as_str()) || n == "pi" {
                    return Err(format!("Please don't rename {n}{at}."));
                }
                self.env.insert(n.clone(), v);
                Ok(())
            }
            E::Tuple(es) | E::List(es) => {
                let vals = items(&v)?;
                if vals.len() != es.len() {
                    return Err(format!("Can't unpack {} values into {} names{at}.", vals.len(), es.len()));
                }
                for (e, x) in es.iter().zip(vals) {
                    self.assign(e, x, at)?;
                }
                Ok(())
            }
            _ => Err(format!("Only names can be assigned here{at}.")),
        }
    }

    fn name(&self, n: &str, at: &str) -> R<V> {
        if let Some(v) = self.env.get(n) {
            return Ok(v.clone());
        }
        match n {
            "pi" => return Ok(V::Float(std::f64::consts::PI)),
            "tau" => return Ok(V::Float(std::f64::consts::TAU)),
            "e" => return Ok(V::Float(std::f64::consts::E)),
            _ => {}
        }
        if let Some(f) = FUNCS.iter().find(|f| **f == n) {
            return Ok(V::Func(f));
        }
        Err(format!("{n} isn't defined{at}."))
    }

    fn binop(&self, op: &str, a: V, b: V, at: &str) -> R<V> {
        if op == "**" && b.num().is_some_and(|x| x.abs() > 64.0) {
            return Err(format!("That power is too big{at}."));
        }
        let too_long = |n: usize| -> R<()> {
            if n > 10000 {
                Err(format!("That's too long{at}."))
            } else {
                Ok(())
            }
        };
        let out = match (op, &a, &b) {
            ("+", V::Str(x), V::Str(y)) => s(format!("{x}{y}")),
            ("+", V::List(x), V::List(y)) => list(x.borrow().iter().chain(y.borrow().iter()).cloned().collect()),
            ("+", V::Tuple(x), V::Tuple(y)) => V::Tuple(Rc::new(x.iter().chain(y.iter()).cloned().collect())),
            ("*", V::Str(x), n) | ("*", n, V::Str(x)) if n.int().is_some() => {
                let k = n.int().unwrap_or(0).max(0) as usize;
                too_long(x.chars().count() * k)?;
                s(x.repeat(k))
            }
            ("*", V::List(x), n) | ("*", n, V::List(x)) if n.int().is_some() => {
                let k = n.int().unwrap_or(0).max(0) as usize;
                too_long(x.borrow().len() * k)?;
                list(x.borrow().iter().cloned().cycle().take(x.borrow().len() * k).collect())
            }
            ("%", V::Str(_), _) => return Err(format!("Use f-strings instead of %-formatting{at}.")),
            (_, V::Complex(..), _) | (_, _, V::Complex(..)) => {
                let c = |v: &V| match v {
                    V::Complex(x, y) => Some((*x, *y)),
                    o => o.num().map(|x| (x, 0.0)),
                };
                let (Some((p, q)), Some((r, t))) = (c(&a), c(&b)) else { return Err(type_err(op, &a, &b)) };
                match op {
                    "+" => V::Complex(p + r, q + t),
                    "-" => V::Complex(p - r, q - t),
                    "*" => V::Complex(p * r - q * t, p * t + q * r),
                    "/" => {
                        let d = r * r + t * t;
                        if d == 0.0 {
                            return Err("complex division by zero".into());
                        }
                        V::Complex((p * r + q * t) / d, (q * r - p * t) / d)
                    }
                    _ => return Err(type_err(op, &a, &b)),
                }
            }
            _ => {
                let (Some(x), Some(y)) = (a.num(), b.num()) else { return Err(type_err(op, &a, &b)) };
                let ints = a.int().is_some() && b.int().is_some();
                let (i, j) = (a.int().unwrap_or(0), b.int().unwrap_or(0));
                match op {
                    "+" if ints => V::Int(i.checked_add(j).ok_or("integer overflow")?),
                    "-" if ints => V::Int(i.checked_sub(j).ok_or("integer overflow")?),
                    "*" if ints => V::Int(i.checked_mul(j).ok_or("integer overflow")?),
                    "+" => V::Float(x + y),
                    "-" => V::Float(x - y),
                    "*" => V::Float(x * y),
                    "/" => {
                        if y == 0.0 {
                            return Err("division by zero".into());
                        }
                        V::Float(x / y)
                    }
                    "//" => {
                        if y == 0.0 {
                            return Err("integer division or modulo by zero".into());
                        }
                        if ints {
                            let q = i / j;
                            V::Int(if i % j != 0 && ((i < 0) != (j < 0)) { q - 1 } else { q })
                        } else {
                            V::Float((x / y).floor())
                        }
                    }
                    "%" => {
                        if y == 0.0 {
                            return Err("integer division or modulo by zero".into());
                        }
                        if ints {
                            V::Int(((i % j) + j) % j)
                        } else {
                            V::Float(((x % y) + y) % y)
                        }
                    }
                    "**" => {
                        if ints && j >= 0 {
                            V::Int(i.checked_pow(j as u32).ok_or("integer overflow")?)
                        } else {
                            V::Float(x.powf(y))
                        }
                    }
                    _ => return Err(format!("That operator isn't supported{at}.")),
                }
            }
        };
        if let V::Str(x) = &out {
            too_long(x.chars().count())?;
        }
        if let V::List(x) = &out {
            too_long(x.borrow().len())?;
        }
        Ok(out)
    }

    fn expr(&mut self, e: &E, line: usize) -> R<V> {
        self.tick()?;
        let at = format!(" (line {line})");
        match e {
            E::Const(v) => Ok(v.clone()),
            E::Name(n) => self.name(n, &at),
            E::Bad(kind) => Err(format!("{kind} isn't supported here{at}.")),
            E::Bin(op, a, b) => {
                let (a, b) = (self.expr(a, line)?, self.expr(b, line)?);
                self.binop(op, a, b, &at)
            }
            E::Unary(op, x) => {
                let v = self.expr(x, line)?;
                Ok(match (op.as_str(), &v) {
                    ("not", _) => V::Bool(!v.truthy()),
                    ("-", V::Int(i)) => V::Int(-i),
                    ("-", V::Bool(b)) => V::Int(-(*b as i64)),
                    ("-", V::Float(f)) => V::Float(-f),
                    ("-", V::Complex(a, b)) => V::Complex(-a, -b),
                    ("+", V::Int(_) | V::Float(_) | V::Complex(..)) => v.clone(),
                    _ => return Err(format!("That operator isn't supported{at}.")),
                })
            }
            E::And(xs) => {
                let mut v = V::Bool(true);
                for x in xs {
                    v = self.expr(x, line)?;
                    if !v.truthy() {
                        return Ok(v);
                    }
                }
                Ok(v)
            }
            E::Or(xs) => {
                let mut v = V::Bool(false);
                for x in xs {
                    v = self.expr(x, line)?;
                    if v.truthy() {
                        return Ok(v);
                    }
                }
                Ok(v)
            }
            E::Compare(l, ops) => {
                let mut left = self.expr(l, line)?;
                for (op, r) in ops {
                    let right = self.expr(r, line)?;
                    let ok = match op.as_str() {
                        "==" => eq(&left, &right),
                        "!=" => !eq(&left, &right),
                        "<" => cmp(&left, &right)?.is_lt(),
                        "<=" => cmp(&left, &right)?.is_le(),
                        ">" => cmp(&left, &right)?.is_gt(),
                        ">=" => cmp(&left, &right)?.is_ge(),
                        "in" | "not in" => {
                            let found = match &right {
                                V::Str(h) => match &left {
                                    V::Str(n) => h.contains(&**n),
                                    _ => return Err("'in <string>' requires string as left operand".into()),
                                },
                                V::Dict(d) => d.borrow().iter().any(|(k, _)| eq(k, &left)),
                                other => items(other)?.iter().any(|x| eq(x, &left)),
                            };
                            found == (op == "in")
                        }
                        _ => return Err(format!("That comparison isn't supported{at}.")),
                    };
                    if !ok {
                        return Ok(V::Bool(false));
                    }
                    left = right;
                }
                Ok(V::Bool(true))
            }
            E::IfExp(t, a, b) => {
                if self.expr(t, line)?.truthy() {
                    self.expr(a, line)
                } else {
                    self.expr(b, line)
                }
            }
            E::List(xs) => Ok(list(xs.iter().map(|x| self.expr(x, line)).collect::<R<Vec<_>>>()?)),
            E::Tuple(xs) => Ok(V::Tuple(Rc::new(xs.iter().map(|x| self.expr(x, line)).collect::<R<Vec<_>>>()?))),
            E::Dict(kv) => {
                let mut out: Vec<(V, V)> = vec![];
                for (k, v) in kv {
                    let (k, v) = (self.expr(k, line)?, self.expr(v, line)?);
                    match out.iter_mut().find(|(k2, _)| eq(k2, &k)) {
                        Some(slot) => slot.1 = v,
                        None => out.push((k, v)),
                    }
                }
                Ok(V::Dict(Rc::new(RefCell::new(out))))
            }
            E::Index(t, i) => {
                let target = self.expr(t, line)?;
                let idx = self.expr(i, line)?;
                index(&target, &idx, &at)
            }
            E::Slice(t, a, b, c) => {
                let target = self.expr(t, line)?;
                let get = |r: &mut Self, x: &Option<Box<E>>| -> R<Option<i64>> {
                    match x {
                        None => Ok(None),
                        Some(e) => match r.expr(e, line)? {
                            V::None => Ok(None),
                            v => v.int().map(Some).ok_or_else(|| "slice indices must be integers".to_string()),
                        },
                    }
                };
                let (a, b, c) = (get(self, a)?, get(self, b)?, get(self, c)?);
                slice(&target, a, b, c, &at)
            }
            E::FStr(parts) => {
                let mut out = String::new();
                for (lit, e) in parts {
                    out += lit;
                    if let Some((e, spec)) = e {
                        let v = self.expr(e, line)?;
                        if spec.split(|c: char| !c.is_ascii_digit()).any(|d| d.len() > 2) {
                            return Err(format!("That format is too wide{at}."));
                        }
                        out += &format_spec(&v, spec)?;
                    }
                }
                Ok(s(out))
            }
            E::Attr(o, name) => {
                let obj = self.expr(o, line)?;
                match (&obj, name.as_str()) {
                    (V::Circuit(c), "num_qubits") => Ok(V::Int(c.borrow().num_qubits as i64)),
                    (V::Circuit(c), "num_clbits") => Ok(V::Int(c.borrow().num_clbits as i64)),
                    (V::Circuit(c), "data") => Ok(list(c.borrow().data.iter().map(op_tuple).collect())),
                    _ => Err(format!("{name} isn't available here{at}.")),
                }
            }
            E::Call(f, args, kwargs) => {
                let mut vals = vec![];
                for a in args {
                    vals.push(self.expr(a, line)?);
                }
                let mut kw = vec![];
                for (k, v) in kwargs {
                    kw.push((k.clone(), self.expr(v, line)?));
                }
                match &**f {
                    E::Name(n) => match self.name(n, &at)? {
                        V::Func(name) => self.call(name, vals, kw, &at),
                        _ => Err(format!("{n} can't be called{at}.")),
                    },
                    E::Attr(o, m) => {
                        let obj = self.expr(o, line)?;
                        self.method(obj, m, vals, kw, &at)
                    }
                    _ => Err(format!("That call isn't supported{at}.")),
                }
            }
        }
    }

    fn call(&mut self, name: &str, a: Vec<V>, kw: Vec<(String, V)>, at: &str) -> R<V> {
        let kwarg = |k: &str| kw.iter().find(|x| x.0 == k).map(|x| x.1.clone());
        let num =
            |i: usize| -> R<f64> { a.get(i).and_then(V::num).ok_or_else(|| format!("{name}() needs a number{at}")) };
        let f1 = |f: fn(f64) -> f64| -> R<V> { Ok(V::Float(f(num(0)?))) };
        match name {
            "QuantumCircuit" => {
                let n = a.first().and_then(V::int).ok_or("QuantumCircuit takes whole numbers: QuantumCircuit(2, 2)")?;
                let c = match a.get(1) {
                    Some(v) => v.int().ok_or("QuantumCircuit takes whole numbers: QuantumCircuit(2, 2)")?,
                    None => 0,
                };
                if n > self.max_qubits as i64 {
                    return Err(format!("{n} qubits is too many here; the limit is {}.", self.max_qubits));
                }
                if c > 64 {
                    return Err("That's a lot of classical bits; 64 at most.".into());
                }
                if n < 1 || c < 0 {
                    return Err("a circuit needs at least 1 qubit".into());
                }
                let qc = Rc::new(RefCell::new(Circuit::new(n as usize, c as usize)?));
                self.circuits.push(qc.clone());
                Ok(V::Circuit(qc))
            }
            "from_qasm" => {
                let qc = sim::from_qasm(&text(a.first().unwrap_or(&V::None)))?;
                if qc.num_qubits > self.max_qubits {
                    return Err(format!(
                        "{} qubits is too many here; the limit is {}.",
                        qc.num_qubits, self.max_qubits
                    ));
                }
                let qc = Rc::new(RefCell::new(qc));
                self.circuits.push(qc.clone());
                Ok(V::Circuit(qc))
            }
            "simulate" => {
                let Some(V::Circuit(qc)) = a.first() else { return Err("simulate() needs a QuantumCircuit.".into()) };
                let shots = a.get(1).cloned().or_else(|| kwarg("shots")).unwrap_or(V::Int(1024));
                let get =
                    a.get(2).cloned().or_else(|| kwarg("get")).map(|v| text(&v)).unwrap_or_else(|| "counts".into());
                let seed = a.get(3).cloned().or_else(|| kwarg("seed")).and_then(|v| v.int()).map(|x| x as u64);
                let shots = match shots.int() {
                    Some(n) if (1..=100000).contains(&n) => n as usize,
                    _ => return Err("shots must be a whole number from 1 to 100000.".into()),
                };
                self.sims += 1;
                if self.sims > 10 {
                    return Err("simulate() can be called 10 times at most here.".into());
                }
                let qc = qc.borrow();
                match get.as_str() {
                    "counts" => Ok(V::Dict(Rc::new(RefCell::new(
                        sim::counts(&qc, shots, seed)?.into_iter().map(|(k, v)| (s(k), V::Int(v as i64))).collect(),
                    )))),
                    "memory" => {
                        if shots > 2000 {
                            return Err("get='memory' is limited to 2000 shots here.".into());
                        }
                        Ok(list(sim::memory(&qc, shots, seed)?.into_iter().map(s).collect()))
                    }
                    "statevector" => {
                        Ok(list(sim::statevector(&qc)?.into_iter().map(|(x, y)| V::Complex(x, y)).collect()))
                    }
                    "probabilities" => Ok(V::Dict(Rc::new(RefCell::new(
                        sim::probabilities(&qc)?.into_iter().map(|(k, v)| (s(k), V::Float(v))).collect(),
                    )))),
                    _ => Err("get must be 'counts', 'memory', 'statevector' or 'probabilities'".into()),
                }
            }
            "print" => {
                let sep = kwarg("sep").map(|v| text(&v)).unwrap_or_else(|| " ".into());
                let end = kwarg("end").map(|v| text(&v)).unwrap_or_else(|| "\n".into());
                self.out += &(a.iter().map(text).collect::<Vec<_>>().join(&sep) + &end);
                if self.out.chars().count() > self.max_output {
                    return Err("That printed too much.".into());
                }
                Ok(V::None)
            }
            "range" => {
                let ints: Vec<i64> = a
                    .iter()
                    .map(|v| v.int().ok_or_else(|| "range() takes whole numbers".to_string()))
                    .collect::<R<_>>()?;
                let r = match ints.as_slice() {
                    [b] => V::Range(0, *b, 1),
                    [x, b] => V::Range(*x, *b, 1),
                    [x, b, st] if *st != 0 => V::Range(*x, *b, *st),
                    _ => return Err("range() takes 1 to 3 whole numbers".into()),
                };
                if range_items(&r).len() > 2000 {
                    return Err("Loops are limited to 2000 turns here.".into());
                }
                Ok(r)
            }
            "len" => Ok(V::Int(match a.first() {
                Some(V::Dict(d)) => d.borrow().len(),
                Some(V::Str(x)) => x.chars().count(),
                Some(v) => items(v)?.len(),
                None => return Err("len() takes exactly one argument".into()),
            } as i64)),
            "abs" => Ok(match a.first() {
                Some(V::Int(i)) => V::Int(i.abs()),
                Some(V::Complex(x, y)) => V::Float((x * x + y * y).sqrt()),
                _ => V::Float(num(0)?.abs()),
            }),
            "round" => {
                let x = num(0)?;
                match a.get(1).and_then(V::int) {
                    Some(d) => {
                        let m = 10f64.powi(d as i32);
                        Ok(V::Float(round_half_even(x * m) / m))
                    }
                    None => Ok(V::Int(round_half_even(x) as i64)),
                }
            }
            "min" | "max" => {
                let pool = if a.len() == 1 { items(&a[0])? } else { a.clone() };
                let mut best = pool.first().cloned().ok_or_else(|| format!("{name}() arg is an empty sequence"))?;
                for v in pool.iter().skip(1) {
                    let o = cmp(v, &best)?;
                    if (name == "min" && o.is_lt()) || (name == "max" && o.is_gt()) {
                        best = v.clone();
                    }
                }
                Ok(best)
            }
            "int" => Ok(V::Int(match a.first() {
                Some(V::Str(x)) => {
                    x.trim().parse().map_err(|_| format!("invalid literal for int() with base 10: '{x}'"))?
                }
                Some(v) => v.num().ok_or("int() needs a number")?.trunc() as i64,
                None => 0,
            })),
            "float" => Ok(V::Float(match a.first() {
                Some(V::Str(x)) => x.trim().parse().map_err(|_| format!("could not convert string to float: '{x}'"))?,
                Some(v) => v.num().ok_or("float() needs a number")?,
                None => 0.0,
            })),
            "complex" => {
                Ok(V::Complex(a.first().and_then(V::num).unwrap_or(0.0), a.get(1).and_then(V::num).unwrap_or(0.0)))
            }
            "str" => Ok(s(a.first().map(text).unwrap_or_default())),
            "bool" => Ok(V::Bool(a.first().is_some_and(V::truthy))),
            "sum" => {
                let mut acc = V::Int(0);
                for v in items(a.first().unwrap_or(&V::None))? {
                    acc = self.binop("+", acc, v, at)?;
                }
                Ok(acc)
            }
            "sorted" => {
                let mut v = items(a.first().unwrap_or(&V::None))?;
                let mut err = None;
                v.sort_by(|x, y| {
                    cmp(x, y).unwrap_or_else(|e| {
                        err = Some(e);
                        std::cmp::Ordering::Equal
                    })
                });
                if let Some(e) = err {
                    return Err(e);
                }
                if kwarg("reverse").is_some_and(|r| r.truthy()) {
                    v.reverse();
                }
                Ok(list(v))
            }
            "list" => Ok(list(match a.first() {
                Some(v) => items(v)?,
                None => vec![],
            })),
            "dict" => match a.first() {
                Some(V::Dict(d)) => Ok(V::Dict(Rc::new(RefCell::new(d.borrow().clone())))),
                None => Ok(V::Dict(Rc::new(RefCell::new(vec![])))),
                Some(v) => {
                    let mut out = vec![];
                    for pair in items(v)? {
                        let kv = items(&pair)?;
                        if kv.len() != 2 {
                            return Err("dict() needs pairs".into());
                        }
                        out.push((kv[0].clone(), kv[1].clone()));
                    }
                    Ok(V::Dict(Rc::new(RefCell::new(out))))
                }
            },
            "enumerate" => {
                let start = a.get(1).and_then(V::int).unwrap_or(0);
                Ok(list(
                    items(a.first().unwrap_or(&V::None))?
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| V::Tuple(Rc::new(vec![V::Int(i as i64 + start), v])))
                        .collect(),
                ))
            }
            "zip" => {
                let lists: Vec<Vec<V>> = a.iter().map(items).collect::<R<_>>()?;
                let n = lists.iter().map(Vec::len).min().unwrap_or(0);
                Ok(list((0..n).map(|i| V::Tuple(Rc::new(lists.iter().map(|l| l[i].clone()).collect()))).collect()))
            }
            "sqrt" => {
                let x = num(0)?;
                if x < 0.0 {
                    return Err("math domain error".into());
                }
                Ok(V::Float(x.sqrt()))
            }
            "sin" => f1(f64::sin),
            "cos" => f1(f64::cos),
            "tan" => f1(f64::tan),
            "asin" => f1(f64::asin),
            "acos" => f1(f64::acos),
            "atan" => f1(f64::atan),
            "atan2" => Ok(V::Float(num(0)?.atan2(num(1)?))),
            "exp" => f1(f64::exp),
            "log" => {
                let x = num(0)?;
                if x <= 0.0 {
                    return Err("math domain error".into());
                }
                Ok(V::Float(match a.get(1).and_then(V::num) {
                    Some(b) => x.ln() / b.ln(),
                    None => x.ln(),
                }))
            }
            "radians" => f1(f64::to_radians),
            "degrees" => f1(f64::to_degrees),
            _ => Err(format!("{name} can't be called{at}.")),
        }
    }

    fn method(&mut self, obj: V, m: &str, a: Vec<V>, kw: Vec<(String, V)>, at: &str) -> R<V> {
        match &obj {
            V::Circuit(c) if GATE_METHODS.contains(&m) => {
                let ints = |vs: &[V]| -> R<Vec<i64>> {
                    vs.iter()
                        .map(|v| {
                            v.int().ok_or_else(|| {
                                format!("qubit {} does not exist, this circuit has {}", text(v), c.borrow().num_qubits)
                            })
                        })
                        .collect()
                };
                let mut qc = c.borrow_mut();
                match m {
                    "barrier" => qc.data.push(sim::Op::barrier()),
                    "measure_all" => qc.measure_all(),
                    "draw" => return Ok(s(qc.draw())),
                    "qasm" => return Ok(s(qc.qasm())),
                    "measure" => {
                        let q = ints(&a)?;
                        if q.len() != 2 {
                            return Err("measure() takes a qubit and a bit: qc.measure(0, 0)".into());
                        }
                        qc.measure(q[0], q[1])?;
                    }
                    g => {
                        let rot = sim::ROT.contains(&g) || g == "cp";
                        let need = sim::arity(g).unwrap_or(1) + rot as usize;
                        if a.len() != need {
                            return Err(format!(
                                "{g}() takes {need} argument{} ({} given)",
                                if need == 1 { "" } else { "s" },
                                a.len()
                            ));
                        }
                        if rot {
                            let theta = a[0].num().ok_or_else(|| format!("{g}() needs an angle first"))?;
                            qc.add(g, Some(theta), &ints(&a[1..])?)?;
                        } else {
                            qc.add(g, None, &ints(&a)?)?;
                        }
                    }
                }
                Ok(V::None)
            }
            V::Dict(d) if ["get", "items", "keys", "values"].contains(&m) => {
                let d = d.borrow();
                Ok(match m {
                    "get" => {
                        let k = a.first().cloned().unwrap_or(V::None);
                        d.iter()
                            .find(|(k2, _)| eq(k2, &k))
                            .map(|x| x.1.clone())
                            .unwrap_or_else(|| a.get(1).cloned().unwrap_or(V::None))
                    }
                    "items" => list(d.iter().map(|(k, v)| V::Tuple(Rc::new(vec![k.clone(), v.clone()]))).collect()),
                    "keys" => list(d.iter().map(|x| x.0.clone()).collect()),
                    _ => list(d.iter().map(|x| x.1.clone()).collect()),
                })
            }
            V::List(l) if ["append", "index", "count"].contains(&m) => {
                let x = a.first().cloned().unwrap_or(V::None);
                match m {
                    "append" => {
                        if l.borrow().len() >= 10000 {
                            return Err(format!("That's too long{at}."));
                        }
                        l.borrow_mut().push(x);
                        Ok(V::None)
                    }
                    "index" => l
                        .borrow()
                        .iter()
                        .position(|v| eq(v, &x))
                        .map(|i| V::Int(i as i64))
                        .ok_or_else(|| format!("{} is not in list", repr(&x))),
                    _ => Ok(V::Int(l.borrow().iter().filter(|v| eq(v, &x)).count() as i64)),
                }
            }
            V::Str(st) if ["join", "upper", "lower", "format", "replace", "split"].contains(&m) => Ok(match m {
                "upper" => s(st.to_uppercase()),
                "lower" => s(st.to_lowercase()),
                "join" => {
                    let parts = items(a.first().unwrap_or(&V::None))?;
                    let mut out = vec![];
                    for p in parts {
                        match p {
                            V::Str(x) => out.push(x.to_string()),
                            other => {
                                return Err(format!(
                                    "sequence item: expected str instance, {} found",
                                    other.type_name()
                                ))
                            }
                        }
                    }
                    s(out.join(st))
                }
                "replace" => s(st.replace(&*text(a.first().unwrap_or(&V::None)), &text(a.get(1).unwrap_or(&V::None)))),
                "split" => list(match a.first() {
                    Some(V::Str(sep)) => st.split(&**sep).map(|x| s(x.to_string())).collect(),
                    _ => st.split_whitespace().map(|x| s(x.to_string())).collect(),
                }),
                _ => s(str_format(st, &a, &kw)?),
            }),
            _ => Err(format!(".{m}() isn't available here{at}.")),
        }
    }
}

fn round_half_even(x: f64) -> f64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        2.0 * (x / 2.0).round()
    } else {
        r
    }
}

fn op_tuple(o: &sim::Op) -> V {
    let mut v = vec![s(o.name.clone())];
    if o.has_angle() {
        v.push(V::Float(o.angle));
    }
    v.extend(o.qubits.iter().map(|q| V::Int(*q as i64)));
    if o.name == "measure" {
        v.push(V::Int(o.bit as i64));
    }
    V::Tuple(Rc::new(v))
}

fn type_err(op: &str, a: &V, b: &V) -> String {
    format!("unsupported operand type(s) for {op}: '{}' and '{}'", a.type_name(), b.type_name())
}

fn index(target: &V, idx: &V, at: &str) -> R<V> {
    match target {
        V::Dict(d) => d.borrow().iter().find(|(k, _)| eq(k, idx)).map(|x| x.1.clone()).ok_or_else(|| repr(idx)),
        V::List(_) | V::Tuple(_) | V::Str(_) => {
            let all = items(target)?;
            let i = idx.int().ok_or("indices must be integers")?;
            let k = if i < 0 { all.len() as i64 + i } else { i };
            all.get(k as usize)
                .filter(|_| k >= 0)
                .cloned()
                .ok_or_else(|| format!("{} index out of range", target.type_name()))
        }
        _ => Err(format!("Only lists, dicts and strings can be indexed{at}.")),
    }
}

fn slice(target: &V, a: Option<i64>, b: Option<i64>, c: Option<i64>, at: &str) -> R<V> {
    if !matches!(target, V::List(_) | V::Tuple(_) | V::Str(_)) {
        return Err(format!("Only lists, dicts and strings can be indexed{at}."));
    }
    let all = items(target)?;
    let n = all.len() as i64;
    let step = c.unwrap_or(1);
    if step == 0 {
        return Err("slice step cannot be zero".into());
    }
    let norm = |x: i64| {
        if x < 0 {
            (x + n).max(if step > 0 { 0 } else { -1 })
        } else {
            x.min(if step > 0 { n } else { n - 1 })
        }
    };
    let (mut i, end) = if step > 0 {
        (a.map(norm).unwrap_or(0), b.map(norm).unwrap_or(n))
    } else {
        (a.map(norm).unwrap_or(n - 1), b.map(norm).unwrap_or(-1))
    };
    let mut out = vec![];
    while (step > 0 && i < end) || (step < 0 && i > end) {
        if i >= 0 && i < n {
            out.push(all[i as usize].clone());
        }
        i += step;
    }
    Ok(match target {
        V::Str(_) => s(out.iter().map(text).collect::<String>()),
        V::Tuple(_) => V::Tuple(Rc::new(out)),
        _ => list(out),
    })
}

fn str_format(fmt: &str, a: &[V], kw: &[(String, V)]) -> R<String> {
    let (mut out, mut auto) = (String::new(), 0usize);
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' if chars.get(i + 1) == Some(&'{') => {
                out.push('{');
                i += 2;
            }
            '}' if chars.get(i + 1) == Some(&'}') => {
                out.push('}');
                i += 2;
            }
            '{' => {
                let close =
                    chars[i..].iter().position(|c| *c == '}').ok_or("Single '{' encountered in format string")? + i;
                let inner: String = chars[i + 1..close].iter().collect();
                let (field, spec) = inner.split_once(':').unwrap_or((&inner, ""));
                let v = if field.is_empty() {
                    auto += 1;
                    a.get(auto - 1).cloned()
                } else if let Ok(k) = field.parse::<usize>() {
                    a.get(k).cloned()
                } else {
                    kw.iter().find(|x| x.0 == field).map(|x| x.1.clone())
                }
                .ok_or("Replacement index out of range for positional args tuple")?;
                out += &format_spec(&v, spec)?;
                i = close + 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}
