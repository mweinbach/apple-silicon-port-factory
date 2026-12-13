//! D3DCompiler 43/46/47 shader archives. ABI from the Windows SDK's
//! d3dcompiler.h (D3D_SHADER_DATA, D3D_COMPRESS_SHADER_KEEP_ALL_PARTS).
//! BSCD 1.1 layout verified against the June 2010, Windows 8 and 8.1 SDKs.
//! In the 8.1 x64 DLL, RVA 0x142260 selects DXBC parts, 0x1420b0 encodes
//! their member names and 0x38e16c validates the 32-byte header. The SDK
//! writes LZX. We write CAB MSZIP and read both, entirely in memory.

use super::{
    blob,
    dxbc::{build_dxbc_container, ParsedDxbc},
    guest_bytes, writable_blob,
};
use crate::misc::d3dx9_43::checked_range;
use crate::strings::le_u32;
use crate::types::{E_FAIL, HRESULT, S_OK};
use std::collections::BTreeMap;
use std::ffi::c_void;

mod cab;
mod lzx;

const MAX_OUTPUT: usize = 256 * 1024 * 1024;
const EMPTY: &[u8] = &[0, 0, 0, 0, 8, 0, 0, 0];
const RAW: [u8; 4] = *b"0000";

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShaderData {
    data: *const c_void,
    size: usize,
}
struct Entry<'a> {
    tag: [u8; 4],
    index: u32,
    data: &'a [u8],
}
fn optional(tag: &[u8; 4], bytes: &[u8]) -> bool {
    match tag {
        b"SDTL" | b"SMID" | b"RDEF" | b"PERF" | b"SDBG" | b"STAT" => true,
        b"ISGN" | b"OSGN" => bytes == EMPTY,
        _ => false,
    }
}
fn pack(shaders: &[&[u8]], keep: bool) -> Option<Vec<u8>> {
    let mut groups: Vec<([u8; 4], Vec<Entry<'_>>)> = Vec::new();
    let mut count = 0;
    let mut budget = MAX_OUTPUT;
    for (index, &input) in shaders.iter().enumerate() {
        budget = budget.checked_sub(input.len())?;
        let parts = if input.starts_with(b"DXBC") {
            ParsedDxbc::parse_signed(input)?.parts
        } else {
            // DX9 token streams are represented as a single unwrapped member.
            let version = le_u32(input, 0)?;
            if !matches!(version >> 16, 0xfffe | 0xffff)
                || !(1..=3).contains(&((version >> 8) & 255))
                || input.len() % 4 != 0
                || !input.ends_with(&0x0000ffffu32.to_le_bytes())
            {
                return None;
            }
            vec![(RAW, input)]
        };
        let before = count;
        for (tag, data) in parts {
            if !keep && optional(&tag, data) {
                continue;
            }
            if !tag.iter().all(|v| (1..128).contains(v))
                || (tag == RAW && input.starts_with(b"DXBC"))
                || count >= 65535
            {
                return None;
            }
            let group = match groups.iter().position(|(k, _)| *k == tag) {
                Some(n) => n,
                None if groups.len() < 20 => {
                    groups.push((tag, Vec::new()));
                    groups.len() - 1
                }
                _ => return None,
            };
            groups[group].1.push(Entry {
                tag,
                index: index as u32,
                data,
            });
            count += 1;
        }
        if count == before {
            return None;
        }
    }
    let mut entries = Vec::with_capacity(count);
    for (_, mut members) in groups {
        members.sort_by_key(|part| (part.data.len(), std::cmp::Reverse(part.index)));
        entries.append(&mut members);
    }
    let mut archive = vec![0; 32];
    archive[..4].copy_from_slice(b"BSCD");
    archive[4..8].copy_from_slice(&0x10001u32.to_le_bytes());
    archive[12..16].copy_from_slice(&(shaders.len() as u32).to_le_bytes());
    archive.extend_from_slice(&cab::encode(&entries)?);
    Some(archive)
}

pub unsafe extern "win64" fn D3DCompressShaders(
    count: u32,
    data: *const ShaderData,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !writable_blob(out) {
        return E_FAIL;
    }
    out.write_unaligned(std::ptr::null_mut());
    if flags > 1 || count > u16::MAX as u32 || checked_range(data, count as usize, false).is_err() {
        return E_FAIL;
    }
    let mut inputs = Vec::with_capacity(count as usize);
    let mut budget = MAX_OUTPUT;
    for i in 0..count as usize {
        let shader = data.add(i).read_unaligned();
        if shader.size > budget {
            return E_FAIL;
        }
        budget -= shader.size;
        let Some(bytes) = guest_bytes(shader.data, shader.size) else {
            return E_FAIL;
        };
        inputs.push(bytes);
    }
    match pack(&inputs, flags == 1) {
        Some(bytes) => {
            out.write_unaligned(blob::new(bytes));
            S_OK
        }
        None => E_FAIL,
    }
}

fn unpack(data: &[u8], selection: &BTreeMap<u32, usize>) -> Option<(u32, Vec<(usize, Vec<u8>)>)> {
    if data.get(..4)? != b"BSCD"
        || le_u32(data, 4)? != 0x10001
        || le_u32(data, 8)? != 0
        || data.get(16..32)? != [0u8; 16]
    {
        return None;
    }
    let folders = cab::decode(&data[32..])?;
    let mut total = 0;
    let mut shaders = BTreeMap::<usize, Vec<([u8; 4], &[u8])>>::new();
    for folder in &folders {
        for (tag, index, range) in &folder.parts {
            total = total.max(index.checked_add(1)?);
            if let Some(&slot) = selection.get(index) {
                let parts = shaders.entry(slot).or_default();
                if parts.len() >= 4096 {
                    return None;
                }
                parts.push((*tag, folder.bytes.get(range.clone())?));
            }
        }
    }
    let mut out = Vec::with_capacity(shaders.len());
    for (slot, mut parts) in shaders {
        let bytes = if parts.iter().any(|(tag, _)| *tag == RAW) {
            if parts.len() != 1 {
                return None;
            }
            parts[0].1.to_vec()
        } else {
            // FinalizeEntry restores empty signature chunks for SHDR/SHEX.
            if parts.iter().any(|(t, _)| matches!(t, b"SHDR" | b"SHEX")) {
                if !parts.iter().any(|(t, _)| t == b"ISGN") {
                    parts.push((*b"ISGN", EMPTY));
                }
                if !parts.iter().any(|(t, _)| matches!(t, b"OSGN" | b"OSG5")) {
                    parts.push((*b"OSGN", EMPTY));
                }
            }
            build_dxbc_container(1u32.to_le_bytes(), &parts)?
        };
        out.push((slot, bytes));
    }
    Some((total, out))
}
pub unsafe extern "win64" fn D3DDecompressShaders(
    data: *const c_void,
    size: usize,
    count: u32,
    start: u32,
    indices: *const u32,
    flags: u32,
    out: *mut *mut c_void,
    total: *mut u32,
) -> HRESULT {
    if flags != 0
        || size > i32::MAX as usize
        || count > u16::MAX as u32
        || out.is_null()
        || checked_range(out, count as usize, true).is_err()
        || (!indices.is_null() && checked_range(indices, count as usize, false).is_err())
        || (!total.is_null() && checked_range(total, 1, true).is_err())
    {
        return E_FAIL;
    }
    let Some(data) = guest_bytes(data, size) else {
        return E_FAIL;
    };
    let mut selection = BTreeMap::new();
    for i in 0..count {
        let index = if indices.is_null() {
            let Some(n) = start.checked_add(i) else {
                return E_FAIL;
            };
            n
        } else {
            indices.add(i as usize).read_unaligned()
        };
        // The native reader uses the first matching explicit index. Entries
        // absent from the cabinet leave the caller's corresponding slot alone.
        selection.entry(index).or_insert(i as usize);
    }
    let Some((found, results)) = unpack(data, &selection) else {
        return E_FAIL;
    };
    for (slot, bytes) in results {
        out.add(slot).write_unaligned(blob::new(bytes));
    }
    if !total.is_null() {
        total.write_unaligned(found);
    }
    S_OK
}

#[cfg(test)]
mod tests;
