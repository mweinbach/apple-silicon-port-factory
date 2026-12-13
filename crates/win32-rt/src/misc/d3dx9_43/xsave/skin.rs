//! Snapshot the indexed influence lists and offset matrices through the
//! ID3DXSkinInfo vtable before serializing the XSkinMeshHeader.

use super::*;

struct Bone {
    name: Vec<u8>,
    matrix: Matrix,
    vertices: Vec<u32>,
    weights: Vec<f32>,
}

pub(super) unsafe fn write(w: &mut Writer, ptr: Object, vertices: usize, faces: &[[u32; 3]]) -> Hr {
    let input = Interface::retain(ptr)?;
    let invoke = |slot, i| -> Hr<u64> {
        let method = checked_method(ptr, slot)?;
        Ok(crate::call_guest8(method, ptr as u64, i, 0, 0, 0, 0, 0, 0))
    };
    let n = invoke(9, 0)? as u32 as usize;
    if n == 0 || n > u16::MAX as usize || vertices > LIMIT / size_of::<Vec<u32>>() {
        return Err(INVALID);
    }
    let mut bones = Vec::with_capacity(n);
    let mut per_vertex = vec![Vec::new(); vertices];
    let mut total = 0;
    for i in 0..n {
        let name = name(invoke(15, i as u64)? as *const u8)?;
        if name.is_empty() {
            return Err(INVALID);
        }
        let offset = invoke(17, i as u64)? as *const Matrix;
        checked_range(offset, 1, false)?;
        let matrix = offset.read_unaligned();
        let count = invoke(5, i as u64)? as u32 as usize;
        total += count;
        if count > vertices || total > LIMIT / 16 {
            return Err(INVALID);
        }
        let mut ids = vec![0u32; count];
        let mut weights = vec![0f32; count];
        if count != 0 {
            input.request(
                6,
                [
                    i as u64,
                    ids.as_mut_ptr() as u64,
                    weights.as_mut_ptr() as u64,
                ],
            )?;
            for &vertex in &ids {
                let list = per_vertex.get_mut(vertex as usize).ok_or(INVALID)?;
                if list.last() == Some(&(i as u32)) {
                    return Err(INVALID);
                }
                list.push(i as u32);
            }
        }
        bones.push(Bone {
            name,
            matrix,
            vertices: ids,
            weights,
        });
    }
    let max_vertex = per_vertex.iter().map(Vec::len).max().unwrap_or(0);
    let mut max_face = 0;
    let mut seen = vec![usize::MAX; n];
    for (i, face) in faces.iter().enumerate() {
        let mut count = 0;
        for &v in face {
            for &bone in &per_vertex[v as usize] {
                if seen[bone as usize] != i {
                    seen[bone as usize] = i;
                    count += 1;
                }
            }
        }
        max_face = max_face.max(count);
    }
    w.block(b"XSkinMeshHeader", b"")?;
    w.value(max_vertex as u32)?;
    w.value(max_face)?;
    w.value(n as u32)?;
    w.end()?;
    for bone in bones {
        w.block(b"SkinWeights", b"")?;
        w.string(&bone.name)?;
        w.value(bone.vertices.len() as u32)?;
        w.integers(&bone.vertices, b";")?;
        w.floats(&bone.weights, b',', b";")?;
        w.floats(bone.matrix.m.as_flattened(), b',', b";;")?;
        w.end()?;
    }
    Ok(())
}
