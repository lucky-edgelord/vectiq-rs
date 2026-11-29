//! Q text (the Q.js-style notation from quantum-web-lab) to and from circuits, plus the console language.
//!
//! ```text
//! H-X#0-RZ(pi/2)-M          rows are qubits, steps are separated by - or spaces,
//! I-X#1-I-------M           X#0 X#1 is a CNOT (the last # is the target)
//! ```

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::sim::{angle_text, parse_angle, Circuit, Op, ROT};

fn sym_gate(sym: &str) -> Option<&'static str> {
    Some(match sym {
        "I" => "id",
        "H" => "h",
        "X" => "x",
        "Y" => "y",
        "Z" => "z",
        "S" => "s",
        "SD" => "sdg",
        "T" => "t",
        "TD" => "tdg",
        "SX" => "sx",
        "SXD" => "sxdg",
        "RX" => "rx",
        "RY" => "ry",
        "RZ" => "rz",
        "P" => "p",
        "M" => "measure",
        "SWAP" => "swap",
        _ => return None,
    })
}

fn gate_sym(name: &str) -> String {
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
        "measure" => "M",
        "swap" => "SWAP",
        other => return other.to_uppercase(),
    }
    .into()
}

fn ctrl_names(sym: &str) -> &'static [&'static str] {
    match sym {
        "X" => &["cx", "ccx"],
        "Z" => &["cz", "ccz"],
        "Y" => &["cy"],
        "H" => &["ch"],
        "P" => &["cp"],
        _ => &[],
    }
}

pub const INFO: [(&str, &str); 24] = [
    ("id", "Does nothing."),
    ("h", "Hadamard: makes a fair blend of 0 and 1."),
    ("x", "X: flips 0 and 1 (a NOT)."),
    ("y", "Y: a flip with a twist of phase."),
    ("z", "Z: flips the sign of the 1 part (phase)."),
    ("s", "S: a quarter turn of phase (90 degrees)."),
    ("sdg", "S dagger: undoes S."),
    ("t", "T: an eighth turn of phase (45 degrees)."),
    ("tdg", "T dagger: undoes T."),
    ("sx", "Square root of X: half a flip."),
    ("sxdg", "Undoes SX."),
    ("rx", "Rotate around X by an angle."),
    ("ry", "Rotate around Y by an angle."),
    ("rz", "Rotate around Z by an angle (turns phase)."),
    ("p", "Phase gate: turns the phase of 1 by an angle."),
    ("cx", "CNOT: flips the target when the control is 1."),
    ("cy", "Controlled Y."),
    ("cz", "Controlled Z: flips the sign when both are 1."),
    ("ch", "Controlled H."),
    ("cp", "Controlled phase."),
    ("ccx", "Toffoli: flips the target when both controls are 1."),
    ("ccz", "Controlled-controlled Z."),
    ("swap", "Swaps two qubits."),
    ("measure", "Measure: read the qubit as a plain 0 or 1."),
];

pub fn info(gate: &str) -> Option<&'static str> {
    INFO.iter().find(|i| i.0 == gate).map(|i| i.1)
}

fn strip_comment(s: &str) -> &str {
    s.split("//").next().unwrap_or("")
}

pub fn split_row(row: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth) = (vec![], String::new(), 0i32);
    for ch in row.chars() {
        if ch == '(' {
            depth += 1;
        }
        if ch == ')' {
            depth -= 1;
        }
        if depth == 0 && (ch == '-' || ch.is_whitespace()) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `SYM(args)#n`: (sym, args, link).
fn token(tok: &str) -> Option<(String, Option<String>, Option<usize>)> {
    let letters: String = tok.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if letters.is_empty() {
        return None;
    }
    let mut rest = &tok[letters.len()..];
    let mut args = None;
    if let Some(r) = rest.strip_prefix('(') {
        let close = r.find(')')?;
        args = Some(r[..close].to_string());
        rest = &r[close + 1..];
    }
    let mut link = None;
    if let Some(r) = rest.strip_prefix('#') {
        if r.is_empty() || !r.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        link = r.parse().ok();
        rest = "";
    }
    rest.is_empty().then_some((letters, args, link))
}

pub fn from_text(text: &str) -> Result<Circuit, String> {
    let mut rows: Vec<Vec<String>> =
        text.lines().map(|r| split_row(strip_comment(r).trim())).filter(|r| !r.is_empty()).collect();
    if rows.is_empty() {
        rows = vec![vec!["I".into()]];
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let has_m = rows.iter().flatten().any(|t| t.eq_ignore_ascii_case("M"));
    let mut qc = Circuit::new(rows.len(), if has_m { rows.len() } else { 0 })?;
    for col in 0..width {
        // linked gates in this step: key -> (sym, args, [(link, row)])
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        let mut order: Vec<String> = vec![];
        for (r, row) in rows.iter().enumerate() {
            let Some(tok) = row.get(col) else { continue };
            let Some((raw, args, link)) = token(tok) else {
                return Err(format!("I do not understand \"{tok}\" (row {}, step {})", r + 1, col + 1));
            };
            let s = raw.to_uppercase();
            let Some(g) = sym_gate(&s) else {
                return Err(format!("I do not know the gate \"{raw}\" (row {}, step {})", r + 1, col + 1));
            };
            let nums = match &args {
                Some(a) => a.split(',').map(parse_angle).collect::<Result<Vec<_>, _>>()?,
                None => vec![],
            };
            if let Some(l) = link {
                let key = format!("{s}({})", args.clone().unwrap_or_default());
                if !groups.contains_key(&key) {
                    order.push(key.clone());
                }
                groups.entry(key).or_insert((s.clone(), nums, vec![])).2.push((l, r));
                continue;
            }
            match g {
                "id" => {}
                "measure" => qc.measure(r as i64, r as i64)?,
                g if ROT.contains(&g) => {
                    if nums.len() != 1 {
                        return Err(format!("{raw} needs an angle, like {raw}(pi/2) (row {})", r + 1));
                    }
                    qc.add(g, Some(nums[0]), &[r as i64])?;
                }
                g => {
                    if !nums.is_empty() {
                        return Err(format!("{raw} takes no angle (row {})", r + 1));
                    }
                    qc.add(g, None, &[r as i64])?;
                }
            }
        }
        for key in order {
            let (s, p, mut items) = groups.remove(&key).unwrap_or_default();
            items.sort();
            let qs: Vec<i64> = items.iter().map(|(_, r)| *r as i64).collect();
            if s == "SWAP" {
                if qs.len() != 2 {
                    return Err(format!("SWAP#0 and SWAP#1 must be used together (step {})", col + 1));
                }
                qc.add("swap", None, &qs)?;
                continue;
            }
            let names = ctrl_names(&s);
            if names.is_empty() {
                return Err(format!("{s} cannot be linked with #"));
            }
            if qs.len() < 2 || qs.len() - 2 >= names.len() {
                return Err(format!("{s}#0 needs a partner like {s}#1 in the same step (step {})", col + 1));
            }
            let name = names[qs.len() - 2];
            qc.add(name, (name == "cp").then(|| p.first().copied().unwrap_or(0.0)), &qs)?;
        }
        qc.data.push(Op::barrier());
    }
    qc.data.retain(|o| o.name != "barrier");
    Ok(qc)
}

/// (step, op) for every gate, as early as it fits; a barrier starts a new step.
pub fn layout(qc: &Circuit) -> Vec<(usize, Op)> {
    let mut free = vec![0usize; qc.num_qubits];
    let mut out = vec![];
    for op in &qc.data {
        if op.qubits.is_empty() {
            let top = *free.iter().max().unwrap_or(&0);
            free = vec![top; qc.num_qubits];
            continue;
        }
        let (lo, hi) = (*op.qubits.iter().min().unwrap(), *op.qubits.iter().max().unwrap());
        let col = *free[lo..=hi].iter().max().unwrap_or(&0);
        for f in free.iter_mut().take(hi + 1).skip(lo) {
            *f = col + 1;
        }
        out.push((col, op.clone()));
    }
    out
}

pub fn to_text(qc: &Circuit) -> String {
    let placed = layout(qc);
    let width = placed.iter().map(|p| p.0 + 1).max().unwrap_or(0).max(1);
    let mut grid = vec![vec!["I".to_string(); width]; qc.num_qubits];
    for (col, op) in placed {
        let qs = &op.qubits;
        match op.name.as_str() {
            "measure" => grid[qs[0]][col] = "M".into(),
            "swap" => {
                for (i, q) in qs.iter().enumerate() {
                    grid[*q][col] = format!("SWAP#{i}");
                }
            }
            n if ROT.contains(&n) => grid[qs[0]][col] = format!("{}({})", n.to_uppercase(), angle_text(op.angle)),
            n @ ("cx" | "cy" | "cz" | "ch" | "cp" | "ccx" | "ccz") => {
                let base = match n {
                    "cx" | "ccx" => "X",
                    "cy" => "Y",
                    "cz" | "ccz" => "Z",
                    "ch" => "H",
                    _ => "P",
                };
                let par = if n == "cp" { format!("({})", angle_text(op.angle)) } else { String::new() };
                for (i, q) in qs.iter().enumerate() {
                    grid[*q][col] = format!("{base}{par}#{i}");
                }
            }
            n => grid[qs[0]][col] = gate_sym(n),
        }
    }
    grid.iter().map(|r| r.join("-")).collect::<Vec<_>>().join("\n")
}

/// MicroQiskit code that builds the same circuit.
pub fn to_python(qc: &Circuit) -> String {
    let (mut body, mut uses_pi) = (vec![], false);
    for op in &qc.data {
        let qs = op.qubits.iter().map(|q| q.to_string()).collect::<Vec<_>>().join(", ");
        match op.name.as_str() {
            "barrier" => body.push("qc.barrier()".to_string()),
            "measure" => body.push(format!("qc.measure({}, {})", op.qubits[0], op.bit)),
            "id" => {}
            n if op.has_angle() => {
                let a = angle_text(op.angle);
                uses_pi |= a.contains("pi");
                body.push(format!("qc.{n}({a}, {qs})"));
            }
            n => body.push(format!("qc.{n}({qs})")),
        }
    }
    let mut head = vec!["from microqiskit import QuantumCircuit, simulate".to_string()];
    if uses_pi {
        head.push("from math import pi".into());
    }
    let size =
        if qc.num_clbits > 0 { format!("{}, {}", qc.num_qubits, qc.num_clbits) } else { qc.num_qubits.to_string() };
    head.push(String::new());
    head.push(format!("qc = QuantumCircuit({size})"));
    head.extend(body);
    head.push(String::new());
    head.push("print(simulate(qc, 1000, 'counts'))".into());
    head.join("\n")
}

// -- the console -----------------------------------------------------------------------------------------

const GATE_WORDS: [&str; 30] = [
    "i", "id", "h", "x", "y", "z", "s", "sdg", "t", "tdg", "sx", "sxdg", "rx", "ry", "rz", "p", "cx", "cnot", "cy",
    "cz", "ch", "cp", "ccx", "toffoli", "ccz", "swap", "measure", "m", "qubits", "barrier",
];

fn console_lines(text: &str) -> Vec<String> {
    text.split([';', '\n']).map(|l| strip_comment(l).trim().to_string()).filter(|l| !l.is_empty()).collect()
}

pub fn looks_like_console(text: &str) -> bool {
    let lines: Vec<String> = text
        .split([';', '\n'])
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with("//"))
        .collect();
    !lines.is_empty()
        && lines.iter().all(|l| GATE_WORDS.contains(&l.split_whitespace().next().unwrap_or("").to_lowercase().as_str()))
}

/// Apply console lines like `h 0`, `cx 0 1`, `rz pi/2 0`, `measure` to a saved circuit (ops as JSON, qubits).
pub fn apply_console(ops: &[Value], n: usize, text: &str) -> Result<(Vec<Value>, usize), String> {
    let (mut ops, mut n) = (ops.to_vec(), n);
    for line in console_lines(text) {
        let words: Vec<String> = line.replace(',', " ").split_whitespace().map(String::from).collect();
        let word = match words[0].to_lowercase().as_str() {
            "cnot" => "cx".to_string(),
            "toffoli" => "ccx".into(),
            "i" => "id".into(),
            "m" => "measure".into(),
            w => w.to_string(),
        };
        let args = &words[1..];
        if word == "qubits" {
            n = args.first().and_then(|a| a.parse().ok()).ok_or("Use `qubits 3`.")?;
            continue;
        }
        if word == "barrier" {
            ops.push(json!(["barrier"]));
            continue;
        }
        if info(&word).is_none() {
            return Err(format!("I don't know \"{line}\". Try `h 0`, `cx 0 1`, `rz pi/2 0` or `measure`."));
        }
        if word == "measure" && args.is_empty() {
            ops.push(json!(["measure_all"]));
            continue;
        }
        let (angle, qs) = if ROT.contains(&word.as_str()) || word == "cp" {
            let a = args.first().ok_or_else(|| format!("`{word}` needs an angle first, like `{word} pi/2 0`."))?;
            (Some(parse_angle(a)?), &args[1..])
        } else {
            (None, args)
        };
        if qs.is_empty() || !qs.iter().all(|q| q.chars().all(|c| c.is_ascii_digit())) {
            return Err(format!("`{line}`: say which qubit(s), like `{word} 0`."));
        }
        let need = super::sim::arity(&word).unwrap_or(1);
        if qs.len() != need {
            return Err(format!("`{word}` needs {need} qubit{}.", if need > 1 { "s" } else { "" }));
        }
        let ints: Vec<usize> = qs.iter().map(|q| q.parse().unwrap_or(0)).collect();
        n = n.max(ints.iter().max().unwrap_or(&0) + 1);
        let mut op = vec![json!(word), angle.map(|a| json!(a)).unwrap_or(Value::Null)];
        op.extend(ints.iter().map(|i| json!(i)));
        ops.push(Value::Array(op));
    }
    Ok((ops, n))
}

pub fn build(ops: &[Value], n: usize) -> Result<Circuit, String> {
    let has_m = ops.iter().any(|o| matches!(o[0].as_str(), Some("measure" | "measure_all")));
    let mut qc = Circuit::new(n.max(1), if has_m { n.max(1) } else { 0 })?;
    for o in ops {
        let name = o[0].as_str().unwrap_or("");
        let qs: Vec<i64> =
            o.as_array().map(|a| a.iter().skip(2).filter_map(Value::as_i64).collect()).unwrap_or_default();
        match name {
            "barrier" => qc.data.push(Op::barrier()),
            "measure_all" => {
                for q in 0..qc.num_qubits {
                    qc.data.push(Op::measure(q, q));
                }
            }
            "measure" => qc.measure(qs[0], qs[0])?,
            _ => qc.add(name, o[1].as_f64(), &qs)?,
        }
    }
    Ok(qc)
}

/// Linked gates in one step: (symbol, angles, [(link, row)]).
type Group = (String, Vec<f64>, Vec<(usize, usize)>);
