//! vkd3d-shader 2.2 scan chains. Adapted from Wine 12
//! libs/vkd3d/libs/vkd3d-shader/{tpf,vkd3d_shader_main,ir}.c,
//! LGPL-2.1-or-later. Validate the whole declaration stream before
//! inspecting typed declarations and computing UAV flags.
use super::*;
use crate::d3d11::sm5::{Operand, RegIndex};
use dxil_metal::{
    dxbc::{Container, ProgramKind},
    native_dxil, CompileOptions, CompileRequest, StageInfo,
};
use std::collections::HashMap;

type Descriptors = Vec<[u32; 7]>;
#[derive(Default)]
struct Scan {
    descriptors: Descriptors,
    groups: [u32; 3],
    hull: [u32; 2],
    flags: u32,
    denorm: [u32; 3],
}

impl Scan {
    fn tpf(req: &Request, c: &Container<'_>) -> Result<Self, i32> {
        let declarations = c.legacy_declarations().map_err(|_| BAD_SHADER)?;
        let mut scan = Self {
            groups: declarations.threadgroup_size.unwrap_or_default(),
            ..Default::default()
        };
        let api = req.option(4, 2);
        let code = c
            .part(*b"SHDR")
            .or_else(|| c.part(*b"SHEX"))
            .ok_or(BAD_SHADER)?;
        let sm51 = c.program().is_some_and(|p| p.major == 5 && p.minor == 1);
        let mut offset = 8;
        let mut uavs = HashMap::new();
        while offset < code.len() {
            let word = |p: usize| u32::from_le_bytes(code[p..p + 4].try_into().unwrap());
            let token = word(offset);
            let op = token & 0x7ff;
            let count = if op == 0x35 {
                word(offset + 4)
            } else {
                (token >> 24) & 0x7f
            };
            let end = offset + count as usize * 4;
            if count == 0 || end > code.len() {
                return Err(BAD_SHADER);
            }
            match op {
                0x58..=0x5a | 0x9c..=0x9e | 0xa1..=0xa2 => {
                    let id = word(offset + 8);
                    let (space, first, n) = if sm51 {
                        let (first, last) = (word(offset + 12), word(offset + 16));
                        (
                            word(end - 4),
                            first,
                            if last == u32::MAX {
                                last
                            } else {
                                last - first + 1
                            },
                        )
                    } else {
                        (0, id, 1)
                    };
                    let class = match op {
                        0x59 => 2,
                        0x5a => 3,
                        0x9c..=0x9e => 1,
                        _ => 0,
                    };
                    let (resource, data_type, flags) = match op {
                        0x58 | 0x9c => {
                            let ty = word(end - if sm51 { 8 } else { 4 }) & 15;
                            let ty = if api < 3 && ty >= 6 { 5 } else { ty };
                            ((token >> 11) & 31, ty, 0)
                        }
                        0x5a => (
                            0,
                            if api <= 15 { 4 } else { 0 },
                            if (token >> 11) & 15 == 1 { 4 } else { 0 },
                        ),
                        0x9d | 0xa1 => (1, 4, 16),
                        _ => (1, 4, 0),
                    };
                    if class == 1 {
                        uavs.insert(id, scan.descriptors.len());
                    }
                    scan.descriptors
                        .push([class, space, first, resource, data_type, flags, n]);
                }
                0x6a => scan.flags = (token >> 11) & 0x1ff,
                0x96 => scan.hull[1] = (token >> 11) & 7,
                0x97 => scan.hull[0] = (token >> 11) & 7,
                0xa3 | 0xa5 | 0xa7 | 0xa9..=0xbd => {
                    let words = (offset..end).step_by(4).map(word).collect::<Vec<_>>();
                    let mut pos = 1;
                    while words[pos - 1] >> 31 != 0 {
                        if pos >= words.len() {
                            return Err(BAD_SHADER);
                        }
                        pos += 1;
                    }
                    while pos < words.len() {
                        let opnd = Operand::decode(&words, &mut pos).map_err(|_| BAD_SHADER)?;
                        if opnd.reg_type != 30 {
                            continue;
                        }
                        let Some(RegIndex::Imm(id)) = opnd.indices.first() else {
                            return Err(UNSUPPORTED);
                        };
                        let idx = *uavs.get(id).ok_or(BAD_SHADER)?;
                        scan.descriptors[idx][5] |= match op {
                            0xb2 | 0xb3 => 1,
                            0xa9..=0xbd => 10,
                            _ => 2,
                        };
                    }
                }
                _ => {}
            }
            offset = end;
        }
        if scan.descriptors.len() != declarations.resources.len() {
            return Err(BAD_SHADER);
        }
        let default_denormal = if api <= 19 {
            [0; 3]
        } else {
            [0, 2, u32::from(scan.flags & 0x42 != 0)]
        };
        scan.denorm = std::array::from_fn(|i| req.option(14 + i as u32, default_denormal[i]));
        scan.flags = if api <= 21 {
            1
        } else {
            (scan.flags & !req.option(17, 0) | req.option(18, 0) & req.option(17, 0)) & 1
        };
        Ok(scan)
    }
    fn dxil(req: &Request, bytes: &[u8], c: &Container<'_>) -> Result<Self, i32> {
        if c.part(*b"DXIL").is_none() {
            return Err(BAD_SHADER);
        }
        if [13, 16, 17].iter().any(|&tag| req.find(tag).is_some()) {
            return Err(UNSUPPORTED);
        }
        let opts = CompileOptions::default();
        let translation = native_dxil::translate_strict(&CompileRequest::new(bytes, None, &opts))
            .map_err(|e| {
            if e.is_unsupported() {
                UNSUPPORTED
            } else {
                BAD_SHADER
            }
        })?;
        let mut scan = Self::default();
        if let StageInfo::Compute { threadgroup_size } = translation.reflection.info {
            scan.groups = threadgroup_size;
        }
        if req.find(2).is_some() {
            for r in c.declared_resources().ok_or(UNSUPPORTED)? {
                let count = if r.upper_bound == u32::MAX {
                    u32::MAX
                } else {
                    r.upper_bound - r.lower_bound + 1
                };
                let (class, dimension, scalar, flags) = match r.res_type {
                    2 => (2, 1, 4, 0),
                    4 => (0, 1, 4, 16),
                    5 => (0, 1, 4, 0),
                    // A PSV record alone cannot prove typed component
                    // format, comparison sampling, or UAV reads/atomics.
                    _ => return Err(UNSUPPORTED),
                };
                scan.descriptors.push([
                    class,
                    r.space,
                    r.lower_bound,
                    dimension,
                    scalar,
                    flags,
                    count,
                ]);
            }
        }
        Ok(scan)
    }
}

pub unsafe extern "win64" fn vkd3d_shader_free_scan_descriptor_info(info: usize) {
    if let Some(addr) = info.checked_add(16).and_then(|p| read::<usize>(p)) {
        dispose::<Descriptors>(addr);
    }
}
pub unsafe extern "win64" fn vkd3d_shader_scan(info: usize, messages: usize) -> i32 {
    if !messages_start(messages) {
        return BAD_ARGUMENT;
    }
    let Some(req) = Request::read(info) else {
        return BAD_ARGUMENT;
    };
    for &(kind, addr) in &req.extensions {
        let size = match kind {
            2 | 14 | 16 => 28,
            9 => 64,
            11 => {
                return req.error(
                    messages,
                    UNSUPPORTED,
                    "Combined sampler reflection requires a linked stage.",
                )
            }
            13 | 17 => 24,
            _ => continue,
        };
        if !valid(addr, size, true) {
            return BAD_ARGUMENT;
        }
    }
    if !matches!(req.info.source_type, 1 | 4) {
        return req.error(
            messages,
            UNSUPPORTED,
            "Scanning requires tokenized DXBC or DXIL.",
        );
    }
    let Some(bytes) = req.info.source.bytes() else {
        return BAD_ARGUMENT;
    };
    let c = match container(bytes, 0) {
        Ok(c) => c,
        Err(e) => return req.error(messages, BAD_ARGUMENT, e),
    };
    let scan = if req.info.source_type == 1 {
        Scan::tpf(&req, &c)
    } else {
        Scan::dxil(&req, bytes, &c)
    };
    let scan = match scan {
        Ok(s) => s,
        Err(e) => {
            return req.error(
                messages,
                e,
                "Cannot reflect the supplied program and requested metadata.",
            )
        }
    };
    if let Some(dst) = req.find(9) {
        let hull = c.program().is_some_and(|p| p.kind == ProgramKind::Hull);
        let mut values = vec![];
        for i in 0..3 {
            match SignatureData::parse(&c, i, i == 1 || (i == 2 && hull)) {
                Ok(s) => values.push(s),
                Err(e) => return req.error(messages, BAD_SHADER, e),
            }
        }
        for (i, sig) in values.into_iter().enumerate() {
            sig.publish(dst + 16 * (i + 1));
        }
    }
    if let Some(dst) = req.find(2) {
        let count = scan.descriptors.len() as u32;
        let addr = if count == 0 {
            0
        } else {
            scan.descriptors.as_ptr() as usize
        };
        keep(addr, scan.descriptors);
        write(dst + 16, addr);
        write(dst + 24, count);
    }
    if let Some(dst) = req.find(13) {
        write(dst + 16, scan.hull);
    }
    if let Some(dst) = req.find(14) {
        write(dst + 16, scan.groups);
    }
    if let Some(dst) = req.find(16) {
        write(dst + 16, scan.denorm);
    }
    if let Some(dst) = req.find(17) {
        write(dst + 16, [scan.flags, 0]);
    }
    S_OK
}
