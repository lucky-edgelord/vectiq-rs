//! MicroQiskit (lucky-edgelord/quantum-web-lab, MIT): circuits, a statevector simulator, OpenQASM in and out, and
//! the text diagram. Like Qiskit, qubit 0 is the right-most digit of a result.

use std::collections::BTreeMap;
use std::f64::consts::PI;

pub type C = (f64, f64);

pub const ONE: [&str; 11] = ["id", "h", "x", "y", "z", "s", "sdg", "t", "tdg", "sx", "sxdg"];
pub const ROT: [&str; 4] = ["rx", "ry", "rz", "p"];

/// (base gate, controls) of a controlled gate.
pub fn ctrl(name: &str) -> Option<(&'static str, usize)> {
    Some(match name {
        "cx" => ("x", 1),
        "cy" => ("y", 1),
        "cz" => ("z", 1),
        "ch" => ("h", 1),
        "cp" => ("p", 1),
        "ccx" => ("x", 2),
        "ccz" => ("z", 2),
        _ => return None,
    })
}

pub fn arity(name: &str) -> Option<usize> {
    Some(match name {
        "swap" | "cx" | "cy" | "cz" | "ch" | "cp" => 2,
        "ccx" | "ccz" => 3,
        _ => return None,
    })
}

fn sym(name: &str) -> &'static str {
    match name {
        "id" => "I",
        "h" => "H",
        "x" => "X",
        "y" => "Y",
        "z" => "Z",
        "s" => "S",
        "sdg" => "SD",
        "t" => "T",
        "tdg" => "TD",
        "sx" => "SX",
        "sxdg" => "SXD",
        "rx" => "RX",
        "ry" => "RY",
        "rz" => "RZ",
        "p" => "P",
        _ => "?",
    }
}

pub fn alias(name: &str) -> String {
    match name {
        "u1" => "p",
        "cu1" => "cp",
        "cnot" => "cx",
        "ccnot" | "toffoli" => "ccx",
        "sdag" => "sdg",
        "tdag" => "tdg",
        other => other,
    }
    .to_string()
}

/// One operation: a gate's name, its angle (rotations, cp), and its qubits; a measurement's qubit and bit.
#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub name: String,
    pub angle: f64,
    pub qubits: Vec<usize>,
    pub bit: usize,
}

impl Op {
    pub fn gate(name: &str, qubits: Vec<usize>) -> Op {
        Op { name: name.into(), angle: 0.0, qubits, bit: 0 }
    }
    pub fn rot(name: &str, angle: f64, qubits: Vec<usize>) -> Op {
        Op { name: name.into(), angle, qubits, bit: 0 }
    }
    pub fn measure(q: usize, c: usize) -> Op {
        Op { name: "measure".into(), angle: 0.0, qubits: vec![q], bit: c }
    }
    pub fn barrier() -> Op {
        Op { name: "barrier".into(), angle: 0.0, qubits: vec![], bit: 0 }
    }
    pub fn has_angle(&self) -> bool {
        ROT.contains(&self.name.as_str()) || self.name == "cp"
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Circuit {
    pub num_qubits: usize,
    pub num_clbits: usize,
    pub data: Vec<Op>,
}

impl Circuit {
    pub fn new(n: usize, c: usize) -> Result<Circuit, String> {
        if n < 1 {
            return Err("a circuit needs at least 1 qubit".into());
        }
        Ok(Circuit { num_qubits: n, num_clbits: c, data: vec![] })
    }

    fn check(&self, qs: &[i64]) -> Result<Vec<usize>, String> {
        for q in qs {
            if *q < 0 || *q as usize >= self.num_qubits {
                return Err(format!("qubit {q} does not exist, this circuit has {}", self.num_qubits));
            }
        }
        let mut seen = qs.to_vec();
        seen.sort();
        seen.dedup();
        if seen.len() != qs.len() {
            return Err("a gate cannot use the same qubit twice".into());
        }
        Ok(qs.iter().map(|q| *q as usize).collect())
    }

    /// Add a gate by name: one-qubit, rotation (angle first), controlled, swap.
    pub fn add(&mut self, name: &str, angle: Option<f64>, qs: &[i64]) -> Result<(), String> {
        let qs = self.check(qs)?;
        if ROT.contains(&name) || name == "cp" {
            self.data.push(Op::rot(name, angle.unwrap_or(0.0), qs));
        } else {
            self.data.push(Op::gate(name, qs));
        }
        Ok(())
    }

    pub fn measure(&mut self, q: i64, c: i64) -> Result<(), String> {
        let qs = self.check(&[q])?;
        if c < 0 || c as usize >= self.num_clbits {
            return Err(format!(
                "bit {c} does not exist. Make the circuit with QuantumCircuit({}, {})",
                self.num_qubits,
                self.num_clbits.max(c.max(0) as usize + 1)
            ));
        }
        self.data.push(Op::measure(qs[0], c as usize));
        Ok(())
    }

    pub fn measure_all(&mut self) {
        self.num_clbits = self.num_clbits.max(self.num_qubits);
        for q in 0..self.num_qubits {
            self.data.push(Op::measure(q, q));
        }
    }

    pub fn qasm(&self) -> String {
        let n = self.num_qubits;
        let measured = self.data.iter().any(|o| o.name == "measure");
        let mut out = vec!["OPENQASM 3.0;".to_string(), "include \"stdgates.inc\";".into(), format!("qubit[{n}] q;")];
        if measured && self.num_clbits > 0 {
            out.push(format!("bit[{}] c;", self.num_clbits));
        }
        for op in &self.data {
            let q = &op.qubits;
            let line = match op.name.as_str() {
                "barrier" => "barrier q;".to_string(),
                "measure" => format!("c[{}] = measure q[{}];", op.bit, q[0]),
                "cp" => format!("cp({}) q[{}], q[{}];", angle_text(op.angle), q[0], q[1]),
                "ccz" => {
                    out.push(format!("h q[{}];", q[2]));
                    out.push(format!("ccx q[{}], q[{}], q[{}];", q[0], q[1], q[2]));
                    format!("h q[{}];", q[2])
                }
                n if ROT.contains(&n) => format!("{n}({}) q[{}];", angle_text(op.angle), q[0]),
                n if ONE.contains(&n) => format!("{n} q[{}];", q[0]),
                n => format!("{n} {};", q.iter().map(|x| format!("q[{x}]")).collect::<Vec<_>>().join(", ")),
            };
            out.push(line);
        }
        out.join("\n")
    }

    /// A text picture of the circuit. Qubit 0 is the top row.
    pub fn draw(&self) -> String {
        let n = self.num_qubits;
        let (h, v, x, ct, sw) = ("─", "│", "┼", "●", "×");
        let mut free = vec![0usize; n];
        let mut cols: Vec<Vec<&Op>> = vec![];
        for op in &self.data {
            if op.qubits.is_empty() {
                let top = *free.iter().max().unwrap_or(&0);
                free = vec![top; n];
                continue;
            }
            let (lo, hi) = (*op.qubits.iter().min().unwrap(), *op.qubits.iter().max().unwrap());
            let c = *free[lo..=hi].iter().max().unwrap_or(&0);
            for f in free.iter_mut().take(hi + 1).skip(lo) {
                *f = c + 1;
            }
            while cols.len() <= c {
                cols.push(vec![]);
            }
            cols[c].push(op);
        }
        let len = |s: &str| s.chars().count();
        let mut rows: Vec<String> = (0..n).map(|q| format!("q{q} |0⟩{h}")).collect();
        let mut head = " ".repeat(len(&rows[0]));
        let mut conns: Vec<String> = (0..n.saturating_sub(1)).map(|_| " ".repeat(len(&rows[0]))).collect();
        for (ci, col) in cols.iter().enumerate() {
            let mut cells: Vec<Option<String>> = vec![None; n];
            let mut spans = vec![false; n];
            let mut inside = vec![false; n];
            for op in col {
                let qs = &op.qubits;
                match op.name.as_str() {
                    "measure" => cells[qs[0]] = Some("[M]".into()),
                    "swap" => {
                        cells[qs[0]] = Some(sw.into());
                        cells[qs[1]] = Some(sw.into());
                    }
                    name => match ctrl(name) {
                        Some((base, nc)) => {
                            for q in &qs[..nc] {
                                cells[*q] = Some(ct.into());
                            }
                            let par = if name == "cp" { format!("({})", angle_text(op.angle)) } else { String::new() };
                            cells[qs[qs.len() - 1]] = Some(match base {
                                "x" => "(+)".into(),
                                "z" => ct.into(),
                                b => format!("[{}{par}]", sym(b)),
                            });
                        }
                        None => {
                            let par =
                                if op.has_angle() { format!("({})", angle_text(op.angle)) } else { String::new() };
                            cells[qs[0]] = Some(format!("[{}{par}]", sym(name)));
                        }
                    },
                }
                if qs.len() > 1 {
                    let (lo, hi) = (*qs.iter().min().unwrap(), *qs.iter().max().unwrap());
                    for s in spans.iter_mut().take(hi).skip(lo) {
                        *s = true;
                    }
                    for s in inside.iter_mut().take(hi).skip(lo + 1) {
                        *s = true;
                    }
                }
            }
            let w = cells.iter().flatten().map(|s| len(s) + 2).max().unwrap_or(0).max(5);
            let mid = w / 2;
            for q in 0..n {
                match &cells[q] {
                    None if inside[q] => rows[q] += &format!("{}{x}{}", h.repeat(mid), h.repeat(w - mid - 1)),
                    None => rows[q] += &h.repeat(w),
                    Some(s) => {
                        let left = (w - len(s)) / 2;
                        rows[q] += &format!("{}{s}{}", h.repeat(left), h.repeat(w - len(s) - left));
                    }
                }
            }
            for (q, c) in conns.iter_mut().enumerate() {
                *c += &if spans[q] {
                    format!("{}{v}{}", " ".repeat(mid), " ".repeat(w - mid - 1))
                } else {
                    " ".repeat(w)
                };
            }
            let lab = (ci + 1).to_string();
            let pre = mid.saturating_sub(lab.len() / 2);
            head += &format!("{}{lab}{}", " ".repeat(pre), " ".repeat(w.saturating_sub(pre + lab.len())));
        }
        let mut out = vec![head.trim_end().to_string()];
        for q in 0..n {
            out.push(rows[q].clone());
            if q + 1 < n {
                out.push(conns[q].trim_end().to_string());
            }
        }
        out.join("\n")
    }
}

/// pi/2 style text for an angle.
pub fn angle_text(a: f64) -> String {
    if a.abs() < 1e-12 {
        return "0".into();
    }
    let sign = if a < 0.0 { "-" } else { "" };
    let x = a.abs() / PI;
    for m in 1..=12i64 {
        let k = (x * m as f64).round() as i64;
        if 0 < k && k <= 4 * m && (x * m as f64 - k as f64).abs() < 1e-9 {
            let g = gcd(k, m);
            let (kk, mm) = (k / g, m / g);
            let top = if kk == 1 { "pi".to_string() } else { format!("{kk}*pi") };
            return format!("{sign}{top}{}", if mm == 1 { String::new() } else { format!("/{mm}") });
        }
    }
    format!("{sign}{}", py_float((a.abs() * 1e6).round() / 1e6))
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// A float the way Python's repr writes it.
pub fn py_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let a = x.abs();
    if a != 0.0 && !(1e-4..1e16).contains(&a) {
        let s = format!("{x:e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}e{}{:02}", if e < 0 { "-" } else { "+" }, e.abs());
    }
    let s = format!("{x}");
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

fn mat(name: &str, t: f64) -> Result<[C; 4], String> {
    let r = std::f64::consts::FRAC_1_SQRT_2;
    let (c, s) = ((t / 2.0).cos(), (t / 2.0).sin());
    Ok(match name {
        "id" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (1.0, 0.0)],
        "h" => [(r, 0.0), (r, 0.0), (r, 0.0), (-r, 0.0)],
        "x" => [(0.0, 0.0), (1.0, 0.0), (1.0, 0.0), (0.0, 0.0)],
        "y" => [(0.0, 0.0), (0.0, -1.0), (0.0, 1.0), (0.0, 0.0)],
        "z" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (-1.0, 0.0)],
        "s" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (0.0, 1.0)],
        "sdg" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (0.0, -1.0)],
        "t" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (r, r)],
        "tdg" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (r, -r)],
        "sx" => [(0.5, 0.5), (0.5, -0.5), (0.5, -0.5), (0.5, 0.5)],
        "sxdg" => [(0.5, -0.5), (0.5, 0.5), (0.5, 0.5), (0.5, -0.5)],
        "rx" => [(c, 0.0), (0.0, -s), (0.0, -s), (c, 0.0)],
        "ry" => [(c, 0.0), (-s, 0.0), (s, 0.0), (c, 0.0)],
        "rz" => [(c, -s), (0.0, 0.0), (0.0, 0.0), (c, s)],
        "p" => [(1.0, 0.0), (0.0, 0.0), (0.0, 0.0), (t.cos(), t.sin())],
        _ => return Err(format!("no gate called {name}")),
    })
}

fn mul(a: C, b: C) -> C {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

fn add(a: C, b: C) -> C {
    (a.0 + b.0, a.1 + b.1)
}

fn apply(st: &mut [C], q: usize, m: &[C; 4], cmask: usize) {
    let bit = 1 << q;
    for i in 0..st.len() {
        if i & bit != 0 || i & cmask != cmask {
            continue;
        }
        let j = i | bit;
        let (a, b) = (st[i], st[j]);
        st[i] = add(mul(m[0], a), mul(m[1], b));
        st[j] = add(mul(m[2], a), mul(m[3], b));
    }
}

/// The state after every gate (measurements are skipped).
pub fn statevector(qc: &Circuit) -> Result<Vec<C>, String> {
    let n = 1usize << qc.num_qubits;
    let mut st = vec![(0.0, 0.0); n];
    st[0] = (1.0, 0.0);
    for op in &qc.data {
        let qs = &op.qubits;
        match op.name.as_str() {
            "barrier" | "measure" => {}
            "swap" => {
                let (a, b) = (1 << qs[0], 1 << qs[1]);
                for i in 0..n {
                    if i & a != 0 && i & b == 0 {
                        st.swap(i, (i ^ a) | b);
                    }
                }
            }
            name => match ctrl(name) {
                Some((base, nc)) => {
                    let cmask = qs[..nc].iter().fold(0, |m, q| m | (1 << q));
                    apply(&mut st, qs[qs.len() - 1], &mat(base, op.angle)?, cmask);
                }
                None => apply(&mut st, qs[0], &mat(name, op.angle)?, 0),
            },
        }
    }
    Ok(st)
}

fn key(i: usize, qc: &Circuit, meas: &[(usize, usize)]) -> String {
    if meas.is_empty() {
        return (0..qc.num_qubits).rev().map(|q| if (i >> q) & 1 == 1 { '1' } else { '0' }).collect();
    }
    let mut bits = vec![0; qc.num_clbits];
    for (q, c) in meas {
        bits[*c] = (i >> q) & 1;
    }
    (0..qc.num_clbits).rev().map(|c| if bits[c] == 1 { '1' } else { '0' }).collect()
}

fn measured(qc: &Circuit) -> Vec<(usize, usize)> {
    qc.data.iter().filter(|o| o.name == "measure").map(|o| (o.qubits[0], o.bit)).collect()
}

/// Exact chances of each result.
pub fn probabilities(qc: &Circuit) -> Result<BTreeMap<String, f64>, String> {
    let st = statevector(qc)?;
    let meas = measured(qc);
    let mut out = BTreeMap::new();
    for (i, a) in st.iter().enumerate() {
        let p = a.0 * a.0 + a.1 * a.1;
        if p > 1e-12 {
            *out.entry(key(i, qc, &meas)).or_insert(0.0) += p;
        }
    }
    Ok(out.into_iter().map(|(k, v)| (k, (v * 1e10).round() / 1e10)).collect())
}

/// `shots` results, in order.
pub fn memory(qc: &Circuit, shots: usize, seed: Option<u64>) -> Result<Vec<String>, String> {
    use rand::{Rng, SeedableRng};
    let st = statevector(qc)?;
    let meas = measured(qc);
    let mut cum = Vec::with_capacity(st.len());
    let mut acc = 0.0;
    for a in &st {
        acc += a.0 * a.0 + a.1 * a.1;
        cum.push(acc);
    }
    let mut rng: rand::rngs::StdRng = match seed {
        Some(s) => rand::rngs::StdRng::seed_from_u64(s),
        None => rand::rngs::StdRng::from_entropy(),
    };
    Ok((0..shots)
        .map(|_| {
            let x = rng.gen::<f64>() * acc;
            let i = cum.partition_point(|c| *c < x).min(st.len() - 1);
            key(i, qc, &meas)
        })
        .collect())
}

pub fn counts(qc: &Circuit, shots: usize, seed: Option<u64>) -> Result<BTreeMap<String, usize>, String> {
    let mut out = BTreeMap::new();
    for k in memory(qc, shots, seed)? {
        *out.entry(k).or_insert(0) += 1;
    }
    Ok(out)
}

// -- micro QASM ----------------------------------------------------------------------------------------

/// An angle like `pi/2`, `-3*pi/4`, `0.5`, `90deg`.
pub fn parse_angle(text: &str) -> Result<f64, String> {
    let s: Vec<char> = text.replace(' ', "").to_lowercase().replace('π', "pi").chars().collect();
    let bad = || format!("I could not read the angle {text}");
    struct P<'a> {
        s: &'a [char],
        i: usize,
    }
    impl P<'_> {
        fn peek(&self) -> Option<char> {
            self.s.get(self.i).copied()
        }
        fn starts(&self, w: &str) -> bool {
            w.chars().enumerate().all(|(k, c)| self.s.get(self.i + k) == Some(&c))
        }
    }
    fn factor(p: &mut P, bad: &dyn Fn() -> String) -> Result<f64, String> {
        match p.peek() {
            Some('-') => {
                p.i += 1;
                Ok(-factor(p, bad)?)
            }
            Some('(') => {
                p.i += 1;
                let v = expr(p, bad)?;
                if p.peek() != Some(')') {
                    return Err(bad());
                }
                p.i += 1;
                Ok(v)
            }
            _ if p.starts("pi") => {
                p.i += 2;
                Ok(PI)
            }
            _ => {
                let start = p.i;
                while let Some(c) = p.peek() {
                    let exp_sign = (c == '+' || c == '-') && p.i > start && p.s[p.i - 1] == 'e';
                    if c.is_ascii_digit() || c == '.' || c == 'e' || exp_sign {
                        p.i += 1;
                    } else {
                        break;
                    }
                }
                if p.i == start {
                    return Err(bad());
                }
                let mut v: f64 = p.s[start..p.i].iter().collect::<String>().parse().map_err(|_| bad())?;
                if p.starts("deg") {
                    p.i += 3;
                    v = v * PI / 180.0;
                }
                Ok(v)
            }
        }
    }
    fn term(p: &mut P, bad: &dyn Fn() -> String) -> Result<f64, String> {
        let mut v = factor(p, bad)?;
        while let Some(o @ ('*' | '/')) = p.peek() {
            p.i += 1;
            let r = factor(p, bad)?;
            v = if o == '*' { v * r } else { v / r };
        }
        Ok(v)
    }
    fn expr(p: &mut P, bad: &dyn Fn() -> String) -> Result<f64, String> {
        let mut v = term(p, bad)?;
        while let Some(o @ ('+' | '-')) = p.peek() {
            p.i += 1;
            let r = term(p, bad)?;
            v = if o == '+' { v + r } else { v - r };
        }
        Ok(v)
    }
    let mut p = P { s: &s, i: 0 };
    let v = expr(&mut p, &bad)?;
    if p.i < s.len() {
        return Err(bad());
    }
    Ok(v)
}

fn reg_ref(tok: &str, regs: &[(String, usize, usize)], what: &str) -> Result<Vec<usize>, String> {
    let tok = tok.trim();
    let find = |name: &str| {
        regs.iter()
            .find(|r| r.0 == name)
            .cloned()
            .ok_or_else(|| format!("there is no {what} called {name} (declare it first)"))
    };
    if let Some((name, rest)) = tok.split_once('[') {
        let idx: usize =
            rest.split(']').next().unwrap_or("").trim().parse().map_err(|_| format!("I could not read {tok}"))?;
        let (_, off, size) = find(name.trim())?;
        if idx >= size {
            return Err(format!("{tok} is out of range, {} has {size}", name.trim()));
        }
        return Ok(vec![off + idx]);
    }
    let (_, off, size) = find(tok)?;
    Ok((off..off + size).collect())
}

/// A circuit from OpenQASM 2 or 3 text (the subset the lab reads).
pub fn from_qasm(text: &str) -> Result<Circuit, String> {
    let mut lines = vec![];
    let mut in_block = false;
    for ln in text.split('\n') {
        let mut ln = ln.to_string();
        if in_block {
            match ln.split_once("*/") {
                Some((_, rest)) => {
                    in_block = false;
                    ln = rest.to_string();
                }
                None => continue,
            }
        }
        if let Some((before, _)) = ln.clone().split_once("/*") {
            ln = before.to_string();
            in_block = true;
        }
        lines.push(ln.split("//").next().unwrap_or("").to_string());
    }
    let joined = lines.join(" ");
    let (mut qregs, mut cregs, mut nq, mut nc) = (vec![], vec![], 0usize, 0usize);
    let mut ops = vec![];
    for s in joined.split(';').map(str::trim) {
        if s.is_empty() {
            continue;
        }
        let low = s.to_lowercase();
        let word: String = low.chars().take_while(|c| !matches!(c, '(' | ' ' | '[')).collect();
        if word == "openqasm" || word == "include" {
            continue;
        }
        if ["qubit", "qreg", "bit", "creg"].contains(&word.as_str()) {
            let rest = s[word.len()..].trim();
            let (name, size) = if word == "qubit" || word == "bit" {
                if let Some(r) = rest.strip_prefix('[') {
                    let close = r.find(']').ok_or("missing ]")?;
                    (
                        r[close + 1..].trim().to_string(),
                        r[..close].trim().parse::<usize>().map_err(|_| "I could not read the register size")?,
                    )
                } else {
                    (rest.to_string(), 1)
                }
            } else {
                let (n, r) = rest.split_once('[').ok_or("missing [ in the register")?;
                (
                    n.trim().to_string(),
                    r.split(']')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| "I could not read the register size")?,
                )
            };
            if word == "qubit" || word == "qreg" {
                qregs.push((name, nq, size));
                nq += size;
            } else {
                cregs.push((name, nc, size));
                nc += size;
            }
            continue;
        }
        if word == "barrier" {
            ops.push(Op::barrier());
            continue;
        }
        if [
            "gate", "def", "for", "while", "if", "reset", "opaque", "let", "const", "int", "float", "bool", "input",
            "output",
        ]
        .contains(&word.as_str())
        {
            return Err(format!("microQASM does not support \"{word}\" yet"));
        }
        if word == "measure" || low.contains("= measure") || low.contains("=measure") {
            let (qs, cs) = if s.contains("->") {
                let (a, b) = s["measure".len()..].split_once("->").unwrap_or(("", ""));
                (reg_ref(a, &qregs, "qubit")?, reg_ref(b, &cregs, "bit")?)
            } else if s.contains('=') {
                let (b, a) = s.split_once('=').unwrap_or(("", ""));
                let a = a.trim();
                (reg_ref(a.strip_prefix("measure").unwrap_or(a), &qregs, "qubit")?, reg_ref(b, &cregs, "bit")?)
            } else {
                let qs = reg_ref(&s["measure".len()..], &qregs, "qubit")?;
                let cs = (0..qs.len()).collect();
                (qs, cs)
            };
            for (q, c) in qs.into_iter().zip(cs) {
                ops.push(Op::measure(q, c));
            }
            continue;
        }
        let (mut head, mut rest) =
            s.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((s.to_string(), String::new()));
        let mut params = vec![];
        if head.contains('(') {
            let close = s.find(')').ok_or("missing ) in the gate")?;
            let open = s.find('(').unwrap_or(0);
            head = s[..open].to_string();
            params = s[open + 1..close]
                .split(',')
                .filter(|a| !a.trim().is_empty())
                .map(parse_angle)
                .collect::<Result<Vec<_>, _>>()?;
            rest = s[close + 1..].to_string();
        }
        let name = alias(&head.to_lowercase());
        let args = rest.split(',').map(|a| reg_ref(a, &qregs, "qubit")).collect::<Result<Vec<_>, _>>()?;
        if !ONE.contains(&name.as_str()) && !ROT.contains(&name.as_str()) && arity(&name).is_none() {
            return Err(format!("microQASM does not know the gate {head}"));
        }
        let longest = args.iter().map(Vec::len).max().unwrap_or(0);
        for i in 0..longest {
            let qq: Vec<usize> =
                args.iter().map(|a| if a.len() == 1 { a[0] } else { a.get(i).copied().unwrap_or(a[0]) }).collect();
            if ROT.contains(&name.as_str()) || name == "cp" {
                let a = *params.first().ok_or_else(|| format!("{name} needs an angle"))?;
                ops.push(Op::rot(&name, a, qq));
            } else {
                ops.push(Op::gate(&name, qq));
            }
        }
    }
    if nq == 0 {
        return Err("no qubits declared. Start with: OPENQASM 3.0; then qubit[2] q;".into());
    }
    let mut qc = Circuit::new(nq, nc)?;
    qc.data = ops;
    Ok(qc)
}

/// OpenQASM 3 from [`Circuit::qasm`] as OpenQASM 2.
pub fn qasm2(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut l = line
                .replace("OPENQASM 3.0;", "OPENQASM 2.0;")
                .replace("include \"stdgates.inc\";", "include \"qelib1.inc\";");
            if let Some(r) = l.strip_prefix("qubit[") {
                if let Some((n, name)) = r.split_once("] ") {
                    l = format!("qreg {}[{n}];", name.trim_end_matches(';'));
                }
            } else if let Some(r) = l.strip_prefix("bit[") {
                if let Some((n, name)) = r.split_once("] ") {
                    l = format!("creg {}[{n}];", name.trim_end_matches(';'));
                }
            } else if let Some((c, q)) = l.split_once(" = measure ") {
                l = format!("measure {} -> {c};", q.trim_end_matches(';'));
            } else if let Some(r) = l.strip_prefix("p(") {
                l = format!("u1({r}");
            } else if let Some(r) = l.strip_prefix("cp(") {
                l = format!("cu1({r}");
            }
            l
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Each qubit's Bloch vector (x, y, z).
pub fn bloch_vectors(state: &[C], n: usize) -> Vec<(f64, f64, f64)> {
    (0..n)
        .map(|q| {
            let bit = 1 << q;
            let (mut p0, mut p1, mut r) = (0.0, 0.0, (0.0, 0.0));
            for (i, a) in state.iter().enumerate() {
                let m = a.0 * a.0 + a.1 * a.1;
                if i & bit != 0 {
                    p1 += m;
                } else {
                    p0 += m;
                    let b = state[i | bit];
                    r = add(r, mul(*a, (b.0, -b.1)));
                }
            }
            (2.0 * r.0, -2.0 * r.1, p0 - p1)
        })
        .collect()
}

/// Each qubit's chance of reading 1.
pub fn p_one(state: &[C], n: usize) -> Vec<f64> {
    (0..n)
        .map(|q| state.iter().enumerate().filter(|(i, _)| (i >> q) & 1 == 1).map(|(_, a)| a.0 * a.0 + a.1 * a.1).sum())
        .collect()
}
