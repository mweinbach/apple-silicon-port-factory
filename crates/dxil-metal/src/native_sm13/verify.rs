//! Check every instruction before optimization. A malformed dead write must
//! still fail. Branch merges intersect the definitely initialized components.
use super::ir::*;
use super::*;
use Register::*;

enum Block {
    If { before: Masks, yes: Option<Masks> },
    Repeat(Masks),
}

fn intersect(a: &mut Masks, b: &Masks) {
    a.retain(|r, mask| {
        *mask &= b.get(r).copied().unwrap_or(0);
        *mask != 0
    });
}

fn validate(p: &Program) -> Result<Masks> {
    let mut defined = Masks::new();
    let mut outputs = Masks::new();
    let mut stack = Vec::new();
    for ins in &p.code {
        let at = ins.at;
        let op = ins.op;
        for (n, s) in ins.src.iter().enumerate() {
            let valid = match op {
                Op::If => matches!(s.reg, Bool(_)),
                Op::Rep => matches!(s.reg, Int(_)),
                Op::Sample(_) if n == 1 => matches!(s.reg, Sampler(_)),
                _ => matches!(
                    s.reg,
                    Temp(_) | Input(_) | Float(_) | Texture(_) | Coord(_) | VPos | VFace
                ),
            };
            if !valid {
                return Err(Error::invalid(
                    at,
                    format!("illegal source {:?} for {op:?}", s.reg),
                ));
            }
        }
        for (reg, mask) in ins.reads(p) {
            let available = if p.is_input(reg) {
                match p.declarations.get(&reg) {
                    Some(d) => d.mask,
                    None if p.version.major == 1 => 15,
                    None => {
                        return Err(Error::invalid(at, format!("missing input DCL for {reg:?}")))
                    }
                }
            } else if matches!(reg, Float(_) | Int(_) | Bool(_) | Sampler(_)) {
                15
            } else {
                defined.get(&reg).copied().unwrap_or(0)
            };
            if mask & !available != 0 {
                return Err(Error::invalid(
                    at,
                    format!(
                        "read of undefined {reg:?} components {:#x}",
                        mask & !available
                    ),
                ));
            }
        }
        match op {
            Op::Phase => {
                for (r, m) in &mut defined {
                    if matches!(r, Temp(_)) {
                        *m &= 7;
                    }
                }
            }
            Op::If | Op::IfCompare(_) => stack.push(Block::If {
                before: defined.clone(),
                yes: None,
            }),
            Op::Else => {
                let Some(Block::If { before, yes }) = stack.last_mut() else {
                    return Err(Error::invalid(at, "ELSE without IF"));
                };
                if yes.is_some() {
                    return Err(Error::invalid(at, "duplicate ELSE"));
                }
                *yes = Some(std::mem::replace(&mut defined, before.clone()));
            }
            Op::EndIf => {
                let Some(Block::If { before, yes }) = stack.pop() else {
                    return Err(Error::invalid(at, "ENDIF without IF"));
                };
                intersect(&mut defined, yes.as_ref().unwrap_or(&before));
            }
            Op::Rep => {
                // Bound the amount of work even for arbitrary uploaded counts.
                if stack.iter().any(|s| matches!(s, Block::Repeat(_))) {
                    return Err(Error::unsupported(at, "nested REP"));
                }
                stack.push(Block::Repeat(defined.clone()));
            }
            Op::EndRep => {
                let Some(Block::Repeat(before)) = stack.pop() else {
                    return Err(Error::invalid(at, "ENDREP without REP"));
                };
                defined = before; // zero iterations are possible
            }
            _ if op.derivatives() && stack.iter().any(|s| matches!(s, Block::If { .. })) => {
                return Err(Error::unsupported(
                    at,
                    "derivative or implicit texture LOD inside conditional flow",
                ));
            }
            _ => {}
        }
        if stack.len() > 24 {
            return Err(Error::unsupported(at, "control nesting exceeds 24"));
        }
        if let Some(d) = ins.dst {
            if p.is_output(d.reg) {
                if matches!(d.reg, Output(_))
                    && p.version.major == 3
                    && !p
                        .declarations
                        .get(&d.reg)
                        .is_some_and(|decl| decl.mask & d.mask == d.mask)
                {
                    return Err(Error::invalid(
                        at,
                        format!("missing or incomplete output DCL for {:?}", d.reg),
                    ));
                }
                *outputs.entry(d.reg).or_default() |= d.mask;
            } else if !(matches!(d.reg, Temp(_) | Address)
                || p.version.early_pixel() && matches!(d.reg, Texture(_)))
            {
                return Err(Error::invalid(
                    at,
                    format!("illegal destination {:?}", d.reg),
                ));
            }
            *defined.entry(d.reg).or_default() |= d.mask;
        }
    }
    if !stack.is_empty() {
        return Err(Error::invalid(p.end, "unterminated IF or REP"));
    }
    for (&r, &mask) in &outputs {
        if defined.get(&r).copied().unwrap_or(0) & mask != mask {
            return Err(Error::unsupported(
                p.end,
                format!("output {r:?} is not defined on every path"),
            ));
        }
        if !p.version.vertex() && r != Depth && mask != 15 {
            return Err(Error::unsupported(
                p.end,
                format!("partial color result {r:?} mask {mask:#x}"),
            ));
        }
    }
    if p.version.vertex() {
        if !outputs
            .iter()
            .any(|(&r, &m)| p.io(r, m).semantic == Some(Semantic::POSITION) && m == 15)
        {
            return Err(Error::invalid(
                p.end,
                "vertex shader must write a complete POSITION0",
            ));
        }
    } else if !outputs.contains_key(&if p.version.major == 1 {
        Temp(0)
    } else {
        Target(0)
    }) {
        return Err(Error::unsupported(
            p.end,
            "pixel shader needs a color result in r0 (SM1) or oC0",
        ));
    }
    Ok(outputs)
}

fn eliminate(p: &mut Program, mut live: Masks) -> Vec<usize> {
    // For structured flow retain both branches and all loop-carried values.
    if p.code.iter().any(|i| i.op.flow()) {
        return Vec::new();
    }
    let mut removed = Vec::new();
    for ins in p.code.iter().rev() {
        if let Some(d) = ins.dst {
            let mask = live.entry(d.reg).or_default();
            if *mask & d.mask == 0 {
                removed.push(ins.at);
                continue;
            }
            *mask &= !d.mask;
        }
        // Discard is observable even when the following writes overwrite r0.
        for (reg, mask) in ins.reads(p) {
            *live.entry(reg).or_default() |= mask;
        }
    }
    removed.reverse();
    p.code.retain(|i| removed.binary_search(&i.at).is_err());
    removed
}

pub(super) fn analyze(p: &mut Program, optimize: bool) -> Result<Translation> {
    let outputs = validate(p)?;
    let instructions = p.code.len();
    let eliminated = if optimize {
        eliminate(p, outputs.clone())
    } else {
        vec![]
    };
    let mut reads = Masks::new();
    let mut bindings = Bindings::default();
    for ins in &p.code {
        bindings.relative_floats |= ins.src.iter().any(|s| s.relative.is_some());
        for (reg, mask) in ins.reads(p) {
            *reads.entry(reg).or_default() |= mask;
        }
    }
    let mut inputs = Vec::new();
    for (reg, mask) in reads {
        if p.is_input(reg) {
            let io = p.io(reg, mask);
            if !p.version.vertex() && io.semantic == Some(Semantic::POSITION) {
                return Err(Error::unsupported(
                    p.end,
                    "pixel POSITION0 varying (use vPos for window position)",
                ));
            }
            inputs.push(io);
        } else if !p.definitions.contains_key(&reg) {
            match reg {
                Float(n) => bindings.floats.push(n),
                Int(n) => bindings.ints.push(n),
                Bool(n) => bindings.bools.push(n),
                Sampler(register) => bindings.samplers.push(SamplerBinding {
                    register,
                    dimension: p.samplers[&register],
                }),
                _ => {}
            }
        }
    }
    Ok(Translation {
        version: p.version,
        entry_point: if p.version.vertex() {
            "sm13_vertex"
        } else {
            "sm13_pixel"
        },
        msl: String::new(),
        inputs,
        outputs: outputs.into_iter().map(|(r, m)| p.io(r, m)).collect(),
        bindings,
        discards: p.code.iter().any(|i| i.op == Op::Kill),
        uses_derivatives: p.code.iter().any(|i| i.op.derivatives()),
        instructions,
        eliminated,
    })
}
