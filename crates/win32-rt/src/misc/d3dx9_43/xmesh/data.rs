// SPDX-License-Identifier: LGPL-2.1-or-later
//! Read-only snapshots of caller-provided ID3DXFileData trees.
//! The method slots and packed Lock payloads are defined by Wine 12.0-rc2
//! include/d3dx9xof.h and include/rmxftmpl.x.

use super::material;
use super::{
    check, checked_method, checked_size, copy_string, mesh_child, put_u64, storage, xfile, Guid,
    Hr, Interface, Node, Object, E_FAIL, E_OUTOFMEMORY, LIMIT,
};
use std::ptr::{addr_of_mut, null, null_mut};
use std::sync::Arc;

const MAX_NODES: usize = 65536;
const MAX_DEPTH: usize = 64;

pub(super) struct Snapshot {
    remaining: usize,
    nodes: usize,
    ancestors: Vec<usize>,
    strings: Vec<Vec<u8>>,
}

impl Snapshot {
    pub(super) fn new() -> Self {
        Self {
            remaining: LIMIT,
            nodes: MAX_NODES,
            ancestors: vec![],
            strings: vec![],
        }
    }

    fn claim(&mut self, n: usize) -> Hr<()> {
        self.remaining = self.remaining.checked_sub(n).ok_or(E_OUTOFMEMORY)?;
        Ok(())
    }

    unsafe fn payload(&mut self, src: &Interface, kind: Guid) -> Hr<Vec<u8>> {
        let mut length = 0usize;
        let mut pointer = null::<u8>();
        checked_method(src.ptr(), 7)?;
        src.request(
            6,
            [addr_of_mut!(length) as u64, addr_of_mut!(pointer) as u64],
        )?;
        let result: Hr<Vec<u8>> = (|| {
            self.claim(length)?;
            let mut data = storage(length)?;
            if length != 0 {
                check(pointer, length, false)?;
                data.extend_from_slice(std::slice::from_raw_parts(pointer, length));
            }
            // Every native STRING becomes invalid at Unlock. Pin all
            // fields, including both pointers in EffectParamString.
            for &offset in material::string_offsets(kind) {
                let value = copy_string(data.get(offset..).ok_or(E_FAIL)?)?;
                self.claim(value.len())?;
                put_u64(&mut data, offset, value.as_ptr() as u64);
                self.strings.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
                self.strings.push(value);
            }
            Ok(data)
        })();
        let unlock = src.request(7, []);
        let data = result?;
        unlock?;
        Ok(data)
    }

    unsafe fn read(
        &mut self,
        src: &Interface,
        parent: Option<Guid>,
        patch: bool,
    ) -> Hr<Option<Arc<Node>>> {
        self.nodes = self.nodes.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
        let address = src.ptr() as usize;
        if self.ancestors.len() >= MAX_DEPTH || self.ancestors.contains(&address) {
            return Err(E_FAIL);
        }
        let mut kind = Guid::default();
        src.request(8, [addr_of_mut!(kind) as u64])?;
        if patch && super::patch::unsupported(kind) {
            log::warn!("D3DXLoadPatchMeshFromXof: unsupported patch vertex template");
            return Err(super::D3DXERR_INVALIDDATA);
        }
        let accept = match parent {
            None if patch => super::patch::is_patch(kind),
            None => kind == xfile::MESH,
            Some(p) if p == xfile::MESH || super::patch::is_patch(p) => mesh_child(&kind),
            Some(p) if p == xfile::MESH_MATERIAL_LIST => kind == xfile::MATERIAL,
            Some(p) if p == xfile::MATERIAL => {
                kind == xfile::TEXTURE_FILENAME || kind == material::EFFECT
            }
            Some(p) if p == material::EFFECT => {
                if !material::effect_parameter(kind) {
                    log::warn!("D3DX: unsupported X effect parameter template");
                    return Err(super::D3DXERR_INVALIDDATA);
                }
                true
            }
            _ => false,
        };
        if !accept {
            return Ok(None);
        }
        let data = self.payload(src, kind)?;
        let mut children = Vec::new();
        if super::patch::is_patch(kind)
            || [
                xfile::MESH,
                xfile::MESH_MATERIAL_LIST,
                xfile::MATERIAL,
                material::EFFECT,
            ]
            .contains(&kind)
        {
            let mut count = 0usize;
            src.request(10, [addr_of_mut!(count) as u64])?;
            if count > self.nodes {
                return Err(E_OUTOFMEMORY);
            }
            self.claim(checked_size(count, std::mem::size_of::<Arc<Node>>())?)?;
            children = storage(count)?;
            self.ancestors.push(address);
            for i in 0..count {
                let mut child = null_mut();
                src.request(11, [i as u64, addr_of_mut!(child) as u64])?;
                let retained = Interface::adopt(child)?;
                if let Some(node) = self.read(&retained, Some(kind), patch)? {
                    children.push(node);
                }
            }
            self.ancestors.pop();
        }
        Ok(Some(Arc::new(Node::external(kind, data, children))))
    }

    pub(super) unsafe fn mesh(&mut self, raw: Object) -> Hr<Arc<Node>> {
        let src = Interface::retain(raw)?;
        self.read(&src, None, false)?.ok_or(E_FAIL)
    }

    pub(super) unsafe fn patch(&mut self, raw: Object) -> Hr<Arc<Node>> {
        let src = Interface::retain(raw)?;
        self.read(&src, None, true)?
            .ok_or(super::D3DXERR_INVALIDDATA)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{guid, register_vtable_once};
    use crate::types::{HRESULT, S_OK};
    use std::sync::OnceLock;

    #[repr(C)]
    struct Source {
        table: *const usize,
        name: [u8; 4],
        value: [u8; 5],
        fields: [usize; 2],
        length: usize,
        unlocks: usize,
        releases: usize,
    }

    unsafe extern "win64" fn lock(
        src: *mut Source,
        len: *mut usize,
        payload: *mut *const usize,
    ) -> HRESULT {
        (*src).fields = [
            (*src).name.as_ptr() as usize,
            (*src).value.as_ptr() as usize,
        ];
        len.write_unaligned((*src).length);
        payload.write_unaligned((*src).fields.as_ptr());
        S_OK
    }
    unsafe extern "win64" fn unlock(src: *mut Source) -> HRESULT {
        (*src).name.fill(0);
        (*src).value.fill(0);
        (*src).fields.fill(0);
        (*src).unlocks += 1;
        S_OK
    }
    unsafe extern "win64" fn release(src: *mut Source) -> u32 {
        (*src).releases += 1;
        0
    }

    #[test]
    fn effect_string_copies_both_fields_before_unlock_even_on_error() {
        static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let table = register_vtable_once(&VTABLE, || {
            [
                0,
                0,
                release as *const () as usize,
                0,
                0,
                0,
                lock as *const () as usize,
                unlock as *const () as usize,
            ]
        });
        for length in [16, 15] {
            let mut src = Source {
                table,
                name: *b"key\0",
                value: *b"text\0",
                fields: [0; 2],
                length,
                unlocks: 0,
                releases: 0,
            };
            unsafe {
                let owner = Interface::adopt(addr_of_mut!(src).cast()).unwrap();
                let mut snapshot = Snapshot::new();
                let result = snapshot.payload(&owner, guid("1dbc4c88-94c1-46ee-9076-2c28818c9481"));
                drop(owner);
                assert_eq!((src.unlocks, src.releases), (1, 1));
                assert_eq!(src.fields, [0; 2]);
                if length == 16 {
                    let data = result.unwrap();
                    assert_eq!(copy_string(&data).unwrap(), b"key\0");
                    assert_eq!(copy_string(&data[8..]).unwrap(), b"text\0");
                } else {
                    assert!(result.is_err());
                }
            }
        }
    }
}
