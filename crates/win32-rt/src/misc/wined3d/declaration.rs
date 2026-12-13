//! FVF conversion and vertex layouts adapted from Wine 12
//! dlls/wined3d/vertexdeclaration.c (LGPL-2.1-or-later).
use super::*;

pub(super) type Element = [u32; 7];
pub(super) struct Declaration {
    pub device: usize,
    pub elements: Vec<Element>,
    parent: Parent,
}

pub(super) fn fvf_elements(fvf: u32) -> Option<Vec<Element>> {
    let pos = fvf & 0x400e;
    let tex = (fvf >> 8) & 15;
    if tex > 8 || (pos & 0x4000 != 0 && pos != 0x4002) {
        return None;
    }
    let mut elements = Vec::with_capacity(16);
    let mut offset = 0;
    let mut add = |format: u32, usage: u32, index: u32| {
        elements.push([format, 0, offset, u32::MAX, 0, 0, usage << 8 | index << 16]);
        offset += layout(format)?.bytes;
        Some(())
    };
    if pos != 0 {
        match pos {
            4 => add(30, 9, 0)?,
            0x4002 => add(30, 0, 0)?,
            _ => add(34, 0, 0)?,
        }
    }
    if (6..=14).contains(&pos) {
        let indices = pos == 14 || fvf & 0x9000 != 0;
        let weights = (pos - 4) / 2 - u32::from(indices);
        let color = pos == 8 && fvf & 0x8000 != 0;
        if weights != 0 {
            let fmt = if color {
                BGRA
            } else {
                [71, 44, 34, 30][weights as usize - 1]
            };
            add(fmt, 1, 0)?;
        }
        if indices {
            let fmt = if color || fvf & 0x1000 != 0 {
                60
            } else if fvf & 0x8000 != 0 {
                BGRA
            } else {
                71
            };
            add(fmt, 2, 0)?;
        }
    }
    for (flag, fmt, usage, idx) in [
        (16, 34, 3, 0),
        (32, 71, 4, 0),
        (64, BGRA, 10, 0),
        (128, BGRA, 10, 1),
    ] {
        if fvf & flag != 0 {
            add(fmt, usage, idx)?;
        }
    }
    for i in 0..tex {
        let n = (fvf >> (16 + i * 2)) & 3;
        add([44, 34, 30, 71][n as usize], 5, i)?;
    }
    Some(elements)
}

unsafe fn declaration(
    device: usize,
    mut elements: Vec<Element>,
    shader: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    if !is::<Device>(device) || !output::<usize>(dst) {
        return INVALID;
    }
    if shader != 0
        && access::<Shader, _>(shader, |s| {
            s.device == device
                && s.kind == 1
                && s.inputs
                    .iter()
                    .all(|&index| elements.iter().any(|e| e[3] == index))
        }) != Some(true)
    {
        return INVALID;
    }
    let mut offsets = [0u32; 16];
    for e in &mut elements {
        let Some(next) = offsets.get_mut(e[1] as usize) else {
            continue;
        };
        let Some(fmt) = layout(e[0]) else {
            return E_INVALIDARG;
        };
        if !matches!(e[0], 14..=20|28|30..=32|34..=36|38..=42|44..=46|52..=54|56|58..=62|64..=68|71..=73|79..=82|84|86..=89|91..=94|118|119)
            || e[4] > 1
        {
            return E_INVALIDARG;
        }
        let alignment = fmt.bytes.min(4);
        if e[2] == u32::MAX {
            let Some(aligned) = next.checked_add(alignment - 1) else {
                return E_INVALIDARG;
            };
            e[2] = aligned & !(alignment - 1);
        }
        if e[2] & (alignment - 1) != 0 {
            return E_INVALIDARG;
        }
        let Some(end) = e[2].checked_add(fmt.bytes) else {
            return E_INVALIDARG;
        };
        *next = end;
    }
    let Some(parent) = Parent::new(parent, ops) else {
        return INVALID;
    };
    write(
        dst,
        create(Declaration {
            device,
            elements,
            parent,
        }),
    );
    S_OK
}
pub unsafe extern "win64" fn wined3d_vertex_declaration_create(
    device: usize,
    elements: usize,
    count: u32,
    shader: usize,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    let Some(items) = array::<Element>(elements, count, 256) else {
        return E_INVALIDARG;
    };
    declaration(device, items, shader, parent, ops, dst)
}
pub unsafe extern "win64" fn wined3d_vertex_declaration_create_from_fvf(
    device: usize,
    fvf: u32,
    parent: usize,
    ops: usize,
    dst: usize,
) -> i32 {
    let Some(items) = fvf_elements(fvf) else {
        return E_INVALIDARG;
    };
    declaration(device, items, 0, parent, ops, dst)
}
// names: wined3d_vertex_declaration_incref wined3d_vertex_declaration_decref
ref_pair!(
    Declaration,
    wined3d_vertex_declaration_incref,
    wined3d_vertex_declaration_decref
);
pub unsafe extern "win64" fn wined3d_vertex_declaration_get_parent(object: usize) -> usize {
    access::<Declaration, _>(object, |d| d.parent.addr).unwrap_or(0)
}
