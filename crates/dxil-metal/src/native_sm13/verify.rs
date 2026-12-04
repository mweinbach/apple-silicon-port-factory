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
    let mut before_write = None;
    for ins in &p.code {
        let at = ins.at;
        let op = ins.op;
        for (n, s) in ins.src.iter().enumerate() {
            let valid = match op {
                Op::If => matches!(s.reg, Bool(_)),
                Op::Rep => matches!(s.reg, Int(_)),
                Op::Sample(_) if n == 1 => matches!(s.reg, Sampler(_)),
                Op::IfCompare(_) if s.reg == VFace => true,
                _ => matches!(
                    s.reg,
                    Temp(_) | Input(_) | Float(_) | Texture(_) | Coord(_) | VPos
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
            } else if let Some((_, mask)) = before_write.filter(|&(r, _)| ins.coissued && r == reg)
            {
                mask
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
            before_write = Some((d.reg, defined.get(&d.reg).copied().unwrap_or(0)));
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
            // SM2 SINCOS invalidates unwritten xyz. SM1.4 TEXCRD leaves
            // alpha (and z on divide) undefined even if rN was written before.
            let mask = defined.entry(d.reg).or_default();
            if op == Op::SinCos && p.version.major == 2 {
                *mask &= 8;
            } else if op == Op::TexCoord && !p.version.early_pixel() {
                *mask = 0;
            }
            *mask |= d.mask;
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

// Fold only exact, shader-local control values. Do this *after* validation
// so malformed instructions cannot hide behind a constant condition.
fn prune_static_flow(p: &mut Program, removed: &mut Vec<usize>) {
    let mut stack = Vec::new();
    let mut active = true;
    p.code.retain(|ins| {
        let keep = match ins.op {
            Op::If | Op::IfCompare(_) | Op::Rep => {
                let source = ins.src[0];
                let value = p.definitions.get(&source.reg).and_then(|v| match ins.op {
                    Op::If => Some((v[0] != 0) ^ (source.modifier == 13)),
                    Op::Rep if v[0] as i32 <= 0 => Some(false),
                    _ => None,
                });
                stack.push((active, value));
                let keep = active && value.is_none();
                active &= value.unwrap_or(true);
                keep
            }
            Op::Else => {
                let &(outer, value) = stack.last().unwrap();
                active = outer && value != Some(true);
                outer && value.is_none()
            }
            Op::EndIf | Op::EndRep => {
                let (outer, value) = stack.pop().unwrap();
                active = outer;
                outer && value.is_none()
            }
            _ => active,
        };
        if !keep {
            removed.push(ins.at);
        }
        keep
    });
}

// FXC copies constants to temporaries to meet register read-port limits.
// Within a basic block, redirect uses of an unchanged copy to its immutable
// source. Preserve consumer modifiers and swizzles. The liveness pass below
// removes the MOV only if every remaining use was covered by the copied lanes.
fn propagate_copies(p: &mut Program) {
    if p.version.major == 1 {
        return; // mutable tN, co-issue and legacy range rules
    }
    let mut copies = [None; 32]; // SM2/3 temporary register file
    for i in 0..p.code.len() {
        if p.code[i].op.flow() {
            copies.fill(None);
            continue;
        }
        let reads = p.code[i].reads(p);
        let ins = &mut p.code[i];
        for s in &mut ins.src {
            let Temp(n) = s.reg else { continue };
            if let Some((reg, mask)) = copies[n as usize] {
                if reads.iter().all(|&(r, m)| r != s.reg || m & mask == m) {
                    s.reg = reg;
                }
            }
        }
        if let Some(d) = ins.dst {
            if let Temp(n) = d.reg {
                let copy = ins.op == Op::Mov && !d.saturate && d.shift == 0;
                copies[n as usize] = ins.src.first().and_then(|s| {
                    (copy
                        && matches!(s.reg, Float(_) | Input(_) | Texture(_))
                        && s.swizzle == 0xe4
                        && s.modifier == 0
                        && s.relative.is_none())
                    .then_some((s.reg, d.mask))
                });
            }
        }
    }
}

// FXC frequently ends a pixel shader with "op rN, ...; mov oC0, rN".
// Forward only the final whole-register store. The temporary has no later
// users, the producer still reads its old sources, and no math is reordered.
fn forward_final_store(p: &mut Program, removed: &mut Vec<usize>) {
    let [.., producer, store] = p.code.as_slice() else {
        return;
    };
    if p.version.major == 1 || store.op != Op::Mov {
        return;
    }
    let (Some(from), Some(to)) = (producer.dst, store.dst) else {
        return;
    };
    let src = store.src[0];
    if !matches!(from.reg, Temp(_))
        || !p.is_output(to.reg)
        || from.reg != src.reg
        || from.mask != 15
        || to.mask != 15
        || to.saturate
        || src.swizzle != 0xe4
        || src.modifier != 0
    {
        return;
    }
    removed.insert(removed.partition_point(|&at| at < store.at), store.at);
    p.code.pop();
    p.code.last_mut().unwrap().dst = Some(Dest {
        reg: to.reg,
        ..from
    });
}

fn eliminate(p: &mut Program, mut live: Masks) -> Vec<usize> {
    let mut removed = Vec::new();
    prune_static_flow(p, &mut removed);
    propagate_copies(p);

    // Walk each arm backwards from the same join. At the condition take
    // the union, including the bypass path of an IF without ELSE.
    let mut branches = Vec::new();
    let mut repeating = false;
    for (index, ins) in p.code.iter().enumerate().rev() {
        if p.code.get(index + 1).is_some_and(|i| i.coissued) {
            continue; // already processed with the second half
        }
        if ins.coissued {
            let pair = [&p.code[index - 1], ins];
            let writes = pair.map(|i| i.dst.unwrap());
            if writes
                .iter()
                .all(|d| live.get(&d.reg).copied().unwrap_or(0) & d.mask == 0)
            {
                removed.extend(pair.map(|i| i.at));
                continue;
            }
            for d in writes {
                *live.entry(d.reg).or_default() &= !d.mask;
            }
            for (r, mask) in pair.into_iter().flat_map(|i| i.reads(p)) {
                *live.entry(r).or_default() |= mask;
            }
            continue;
        }
        match ins.op {
            Op::EndIf => branches.push((live.clone(), None)),
            Op::Else => {
                let (after, other) = branches.last_mut().unwrap();
                *other = Some(std::mem::replace(&mut live, after.clone()));
            }
            Op::If | Op::IfCompare(_) => {
                let (after, other) = branches.pop().unwrap();
                for (r, mask) in other.unwrap_or(after) {
                    *live.entry(r).or_default() |= mask;
                }
            }
            // A dynamic REP can run zero times or carry any read into the
            // next iteration. Keep its body and propagate every read out.
            Op::EndRep => repeating = true,
            Op::Rep => repeating = false,
            _ => (),
        }
        if let Some(d) = ins.dst.filter(|_| !repeating) {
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
    removed.sort_unstable();
    p.code.retain(|i| removed.binary_search(&i.at).is_err());
    forward_final_store(p, &mut removed);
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
