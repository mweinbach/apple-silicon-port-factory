//! Win64 vkd3d shader signatures. The serialized read/write mask for an
//! output has inverted polarity. Wine 12 libs/vkd3d/libs/vkd3d-shader/
//! {dxbc,tpf,vkd3d_shader_main}.c (LGPL-2.1-or-later).
use super::*;
use crate::misc::d3dcompiler_47::shader_arg;
use dxil_metal::{dxbc::Container, signature};
use std::ffi::CString;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Signature {
    pub elements: usize,
    pub count: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Element {
    pub name: usize,
    pub index: u32,
    pub stream: u32,
    pub system: u32,
    pub component: u32,
    pub register: u32,
    pub mask: u32,
    pub used: u32,
    pub precision: u32,
}
const _: () =
    assert!(std::mem::size_of::<Element>() == 40 && std::mem::size_of::<Signature>() == 16);

#[derive(Default)]
pub(super) struct SignatureData {
    values: Vec<Element>,
    names: Vec<CString>,
}

impl SignatureData {
    pub fn parse(c: &Container<'_>, kind: usize, invert: bool) -> Result<Self, String> {
        let tags: &[[u8; 4]] = match kind {
            0 => &[*b"ISGN", *b"ISG1"],
            1 => &[*b"OSGN", *b"OSG1", *b"OSG5"],
            _ => &[*b"PCSG", *b"PSG1"],
        };
        let mut out = Self::default();
        let Some(part) = c.parts.iter().find(|p| tags.contains(&p.fourcc)) else {
            return Ok(out);
        };
        let rows =
            signature::parse_signature_chunk(part.fourcc, part.data).map_err(|e| e.to_string())?;
        for row in rows {
            if row.component_type > 3 {
                return Err("Invalid DXBC signature component type.".into());
            }
            let mut system = row.system_value_type;
            if kind == 1 && system == 0 {
                let names = [
                    "sv_target",
                    "sv_depth",
                    "sv_coverage",
                    "sv_depthgreaterequal",
                    "sv_depthlessequal",
                    "sv_stencilref",
                ];
                if let Some(i) = names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(row.semantic_name))
                {
                    system = 0x40 + i as u32;
                }
            }
            let name = CString::new(row.semantic_name).map_err(|e| e.to_string())?;
            out.values.push(Element {
                name: name.as_ptr() as usize,
                index: row.semantic_index,
                stream: row.stream,
                system,
                component: row.component_type,
                register: row.register,
                mask: row.mask as u32,
                used: if invert {
                    row.mask & !row.read_write_mask
                } else {
                    row.read_write_mask
                } as u32,
                precision: row.min_precision,
            });
            out.names.push(name);
        }
        Ok(out)
    }
    pub unsafe fn publish(self, dst: usize) {
        let elements = if self.values.is_empty() {
            0
        } else {
            self.values.as_ptr() as usize
        };
        let count = self.values.len() as u32;
        keep(elements, self);
        write(dst, elements);
        write(dst + 8, count);
    }
}
pub unsafe extern "win64" fn vkd3d_shader_parse_input_signature(
    code: usize,
    dst: usize,
    messages: usize,
) -> i32 {
    if !messages_start(messages) || !output::<Signature>(dst) {
        return BAD_ARGUMENT;
    }
    let Some(bytes) = read::<Code>(code).and_then(|v| v.bytes()) else {
        return BAD_ARGUMENT;
    };
    let c = match container(bytes, 0) {
        Ok(c) => c,
        Err(e) => return message(messages, BAD_ARGUMENT, e),
    };
    match SignatureData::parse(&c, 0, false) {
        Ok(sig) => {
            sig.publish(dst);
            S_OK
        }
        Err(e) => message(messages, BAD_ARGUMENT, e),
    }
}
pub unsafe extern "win64" fn vkd3d_shader_find_signature_element(
    sig: usize,
    name: usize,
    index: u32,
    stream: u32,
) -> usize {
    let Some(s) = read::<Signature>(sig) else {
        return 0;
    };
    let Some(key) = shader_arg(name as _, "").filter(|s| !s.is_empty()) else {
        return 0;
    };
    if s.count > 65536 || !valid(s.elements, 40 * s.count as usize, false) {
        return 0;
    }
    for i in 0..s.count as usize {
        let ptr = s.elements + i * 40;
        let e = (ptr as *const Element).read_unaligned();
        if e.index == index
            && e.stream == stream
            && shader_arg(e.name as _, "").is_some_and(|n| n.eq_ignore_ascii_case(&key))
        {
            return ptr;
        }
    }
    0
}
pub unsafe extern "win64" fn vkd3d_shader_free_shader_signature(sig: usize) {
    if let Some(s) = read::<Signature>(sig) {
        dispose::<SignatureData>(s.elements);
        write(sig, 0usize);
    }
}
pub unsafe extern "win64" fn vkd3d_shader_free_scan_signature_info(info: usize) {
    if !valid(info, 64, true) {
        return;
    }
    for i in 1..4 {
        vkd3d_shader_free_shader_signature(info + i * 16);
    }
}
