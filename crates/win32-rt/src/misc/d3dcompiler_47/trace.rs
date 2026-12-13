//! Regional and recorded-trace disassembly. ABI from the Windows SDK's
//! d3dcompiler.h and d3d11shadertracing.h. Instruction offsets are relative
//! to the first SHDR/SHEX payload token, including the two header words.

use super::{blob, dxbc::ParsedDxbc, guest_bytes, shader_arg, writable_blob};
use crate::misc::d3dx9_43::{checked_method, checked_range};
use crate::types::*;
use std::ffi::c_void;
use std::fmt::Write;
mod tokens;
use tokens::{Frame, Program};

type Object = *mut c_void;
type Out = *mut Object;
type Result<T> = std::result::Result<T, HRESULT>;
const NUMBER: u32 = 4;
const OFFSET: u32 = 32;
const COLOR: u32 = 1;
const LIMIT: usize = 16 * 1024 * 1024;

unsafe fn source<'a>(data: *const c_void, size: usize) -> Result<(&'a [u8], Program)> {
    if !(32..=64 * 1024 * 1024).contains(&size) {
        return Err(E_INVALIDARG);
    }
    let bytes = guest_bytes(data, size).ok_or(E_INVALIDARG)?;
    let parsed = ParsedDxbc::parse_signed(bytes).ok_or(E_FAIL)?;
    let mut chunks = parsed
        .parts
        .iter()
        .filter(|(tag, _)| matches!(tag, b"SHDR" | b"SHEX"));
    let code = chunks.next().ok_or(E_FAIL)?.1;
    if chunks.next().is_some() || parsed.part(b"DXIL").is_some() {
        return Err(E_FAIL);
    }
    Ok((bytes, Program::parse(code).ok_or(E_FAIL)?))
}
unsafe fn offsets(
    data: *const c_void,
    size: usize,
    flags: u32,
    start: usize,
    count: usize,
    out: *mut usize,
    total: *mut usize,
) -> Result<()> {
    if flags & !1 != 0 || (!total.is_null() && checked_range(total, 1, true).is_err()) {
        return Err(E_INVALIDARG);
    }
    let (_, program) = source(data, size)?;
    let length = if flags == 0 {
        program.executable.len()
    } else {
        program.frames.len()
    };
    let n = length.checked_sub(start).ok_or(E_INVALIDARG)?.min(count);
    if !out.is_null() && n != 0 {
        checked_range(out, n, true).map_err(|_| E_INVALIDARG)?;
        for i in 0..n {
            let frame = if flags == 0 {
                program.executable[start + i]
            } else {
                start + i
            };
            out.add(i).write_unaligned(program.frames[frame].offset);
        }
    }
    if !total.is_null() {
        total.write_unaligned(length);
    }
    Ok(())
}

pub unsafe extern "win64" fn D3DGetTraceInstructionOffsets(
    data: *const c_void,
    size: usize,
    flags: u32,
    start: usize,
    count: usize,
    out: *mut usize,
    total: *mut usize,
) -> HRESULT {
    offsets(data, size, flags, start, count, out, total).map_or_else(|hr| hr, |()| S_OK)
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn line(out: &mut String, program: &Program, frame: &Frame, flags: u32) -> Result<()> {
    if flags & NUMBER != 0 {
        if let Some(id) = frame.index {
            write!(out, "{id:04}: ").unwrap();
        }
    }
    if flags & OFFSET != 0 {
        write!(out, "/* 0x{:08x} */ ", frame.offset).unwrap();
    }
    let text = program.disassemble(frame, flags).ok_or(E_FAIL)?;
    if flags & COLOR != 0 {
        let (op, args) = text.split_once(' ').unwrap_or((&text, ""));
        write!(out, "<font color=\"#0000ff\">{op}</font>").unwrap();
        if !args.is_empty() {
            out.push(' ');
            out.push_str(&escaped(args));
        }
    } else {
        out.push_str(&text);
    }
    out.push('\n');
    if out.len() > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    Ok(())
}

fn header(bytes: &[u8], program: &Program, flags: u32, comment: Option<&str>) -> Result<String> {
    let mut out = super::reflect::disassembly_preamble(bytes, flags, comment)
        .ok_or(E_FAIL)?
        .2;
    if !out.ends_with(&format!("{}\n", program.profile())) {
        return Err(E_FAIL);
    }
    if flags & COLOR != 0 {
        out = format!("<pre><font color=\"#008000\">{}</font>", escaped(&out));
    }
    if out.len() > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    Ok(out)
}
fn finish(mut text: String, flags: u32) -> Vec<u8> {
    if flags & COLOR != 0 {
        text.push_str("</pre>\n");
    }
    text.push('\0');
    text.into_bytes()
}

pub(super) fn instructions(bytes: &[u8], flags: u32) -> Option<String> {
    let dxbc = ParsedDxbc::parse(bytes)?;
    let (_, code) = dxbc.first_of(&[b"SHDR", b"SHEX"])?;
    let program = Program::parse(code)?;
    let mut out = String::new();
    for frame in &program.frames {
        line(&mut out, &program, frame, flags).ok()?;
    }
    Some(out)
}

unsafe fn region(
    data: *const c_void,
    size: usize,
    flags: u32,
    comment: LPCSTR,
    start: usize,
    count: usize,
    end: *mut usize,
    output: Out,
) -> Result<()> {
    if !writable_blob(output)
        || flags & !0xff != 0
        || (!end.is_null()
            && (checked_range(end, 1, true).is_err()
                || (end as usize).abs_diff(output as usize) < std::mem::size_of::<usize>()))
    {
        return Err(E_INVALIDARG);
    }
    let (bytes, program) = source(data, size)?;
    let index = if start == 0 {
        0
    } else if start == program.end() {
        program.frames.len()
    } else {
        program
            .frames
            .binary_search_by_key(&start, |f| f.offset)
            .map_err(|_| E_INVALIDARG)?
    };
    let selected = &program.frames[index..index + count.min(program.frames.len() - index)];
    let comments = shader_arg(comment, "").ok_or(E_INVALIDARG)?;
    let mut out = header(bytes, &program, flags, Some(&comments))?;
    for frame in selected {
        line(&mut out, &program, frame, flags)?;
    }
    if !end.is_null() {
        end.write_unaligned(selected.last().map_or(start, |f| f.end));
    }
    output.write_unaligned(blob::new(finish(out, flags)));
    Ok(())
}

pub unsafe extern "win64" fn D3DDisassembleRegion(
    data: *const c_void,
    size: usize,
    flags: u32,
    comment: LPCSTR,
    start: usize,
    count: usize,
    end: *mut usize,
    output: Out,
) -> HRESULT {
    region(data, size, flags, comment, start, count, end, output).map_or_else(|hr| hr, |()| S_OK)
}

// D3D11_TRACE_STATS contains a 4096-word indexable-temp table followed
// by coverage masks. Retain its full extent for foreign implementations.
#[repr(C)]
struct TraceStats {
    shader_kind: u32,
    options: u32,
    invocation: [u64; 4],
    stamps: [u8; 4],
    steps: u32,
    masks_and_data: [u64; 1071],
}
#[repr(C)]
#[derive(Default)]
struct Step {
    id: u32,
    active: BOOL,
    written: u8,
    read: u8,
    misc: u16,
    opcode: u32,
    cycle: u64,
}
#[repr(C)]
#[derive(Default)]
struct Register {
    kind: u32,
    indices: [u16; 2],
    operand: u8,
    flags: u8,
}
#[repr(C)]
#[derive(Default)]
struct Value {
    bits: [u32; 4],
    mask: u8,
}
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<TraceStats>() == 8616 && offset_of!(TraceStats, steps) == 44);
    assert!(size_of::<Step>() == 24 && size_of::<Register>() == 12 && size_of::<Value>() == 20);
};

unsafe fn invoke(trace: Object, slot: usize, args: [u64; 4]) -> Result<()> {
    let method = checked_method(trace, slot).map_err(|_| E_INVALIDARG)?;
    let hr = crate::call_guest8(
        method,
        trace as u64,
        args[0],
        args[1],
        args[2],
        args[3],
        0,
        0,
        0,
    ) as HRESULT;
    if hr == S_OK {
        Ok(())
    } else {
        Err(if hr < 0 { hr } else { E_FAIL })
    }
}

unsafe fn registers(
    out: &mut String,
    trace: Object,
    step: u32,
    slot: usize,
    count: u8,
) -> Result<()> {
    const PREFIX: [&str; 36] = [
        "null",
        "v",
        "vPrim",
        "icb",
        "r",
        "x",
        "o",
        "oDepth",
        "cb",
        "l",
        "s",
        "t",
        "rasterizer",
        "oMask",
        "m",
        "this",
        "vOutputControlPointID",
        "vForkInstanceID",
        "vJoinInstanceID",
        "vicp",
        "vocp",
        "vpc",
        "vDomain",
        "u",
        "g",
        "vThreadID",
        "vThreadGroupID",
        "vThreadIDInGroup",
        "vCoverage",
        "vThreadIDInGroupFlattened",
        "vGSInstanceID",
        "oDepthGE",
        "oDepthLE",
        "d",
        "vCycleCounter",
        "fp",
    ];
    for n in 0..count {
        let mut register = Register::default();
        let mut value = Value::default();
        invoke(
            trace,
            slot,
            [
                step as u64,
                n as u64,
                std::ptr::addr_of_mut!(register) as u64,
                std::ptr::addr_of_mut!(value) as u64,
            ],
        )?;
        if value.mask & !15 != 0 || register.flags & !1 != 0 {
            return Err(E_FAIL);
        }
        let name = PREFIX.get(register.kind as usize).ok_or(E_FAIL)?;
        let operation = if slot == 9 { "write" } else { "read" };
        write!(out, "// {operation} operand {}: {name}", register.operand).unwrap();
        if matches!(register.kind,1|3..=6|8|10|11|14|19..=21|23|24|35) {
            write!(out, "{}", register.indices[0]).unwrap();
        }
        if matches!(register.kind, 5 | 8 | 19 | 20 | 35) {
            write!(out, "[{}]", register.indices[1]).unwrap();
        }
        if register.flags & 1 != 0 {
            out.push_str(" (relative)");
        }
        for i in 0..4 {
            if value.mask & (1 << i) != 0 {
                write!(out, " {}=0x{:08x}", b"xyzw"[i] as char, value.bits[i]).unwrap();
            }
        }
        out.push('\n');
        if out.len() > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
    }
    Ok(())
}

unsafe fn steps(
    data: *const c_void,
    size: usize,
    trace: Object,
    start: u32,
    count: u32,
    flags: u32,
    out: Out,
) -> Result<()> {
    if !writable_blob(out) || flags & !0xff != 0 || trace.is_null() {
        return Err(E_INVALIDARG);
    }
    let (bytes, program) = source(data, size)?;
    // The program owns its instruction words. Do not keep references into
    // guest shader memory alive across any of the trace callbacks.
    let mut text = header(bytes, &program, flags, None)?;
    let mut stats: Box<TraceStats> = Box::new(std::mem::zeroed());
    invoke(
        trace,
        5,
        [std::ptr::from_mut(stats.as_mut()) as u64, 0, 0, 0],
    )?;
    if stats.shader_kind != [5, 1, 4, 2, 3, 6][program.stage] || start > stats.steps {
        return Err(E_INVALIDARG);
    }
    let end = start.saturating_add(count).min(stats.steps);
    if end - start > 1 << 20 {
        return Err(E_OUTOFMEMORY);
    }
    for step in start..end {
        let mut info = Step::default();
        invoke(
            trace,
            8,
            [step as u64, std::ptr::addr_of_mut!(info) as u64, 0, 0],
        )?;
        let &index = program.executable.get(info.id as usize).ok_or(E_FAIL)?;
        let frame = &program.frames[index];
        if info.opcode != frame.opcode {
            return Err(E_FAIL);
        }
        write!(text, "// step {step}").unwrap();
        if flags & (8 | 64) != 0 {
            write!(text, ", cycle {}", info.cycle).unwrap();
        }
        if info.active == FALSE {
            text.push_str(", inactive");
        }
        if info.misc != 0 {
            write!(text, ", operations 0x{:x}", info.misc).unwrap();
        }
        text.push('\n');
        line(&mut text, &program, frame, flags)?;
        if info.active != FALSE {
            registers(&mut text, trace, step, 10, info.read)?;
            registers(&mut text, trace, step, 9, info.written)?;
        }
    }
    if !writable_blob(out) {
        return Err(E_INVALIDARG);
    }
    out.write_unaligned(blob::new(finish(text, flags)));
    Ok(())
}

pub unsafe extern "win64" fn D3DDisassemble11Trace(
    data: *const c_void,
    size: usize,
    trace: Object,
    start: u32,
    count: u32,
    flags: u32,
    out: Out,
) -> HRESULT {
    steps(data, size, trace, start, count, flags, out).map_or_else(|hr| hr, |()| S_OK)
}

#[cfg(test)]
mod tests;
