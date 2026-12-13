//! Capture mutable COM descriptors without retaining guest pointers.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// The mutable model stores type references as MSFT offsets. Roll back
// partially encoded data on any invalid nested descriptor or default value.
pub(super) fn capture<T>(
    lib: &mut Library,
    operation: impl FnOnce(&mut Encoder<'_>) -> Hr<T>,
) -> Hr<T> {
    let sizes = (lib.descriptors.len(), lib.arrays.len(), lib.values.len());
    let result = operation(&mut Encoder { lib });
    if result.is_err() {
        lib.descriptors.truncate(sizes.0);
        lib.arrays.truncate(sizes.1);
        lib.values.truncate(sizes.2);
    }
    result
}

pub(super) struct Encoder<'a> {
    lib: &'a mut Library,
}

pub(super) fn check<T>(p: *const T, n: usize) -> Hr<()> {
    let bytes = size_of::<T>().checked_mul(n).ok_or(E_INVALIDARG)?;
    if p.is_null() || inaccessible(p as usize, bytes, false).is_some() {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

pub(super) fn bytes(units: &[u16]) -> Hr<Vec<u8>> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let (bytes, replaced) = unsafe { string::wide_to_mb(string::CP_ACP, 0, units, None) }
        .map_err(|_| TYPE_E_TYPEMISMATCH)?;
    if replaced {
        return Err(TYPE_E_TYPEMISMATCH);
    }
    Ok(bytes)
}

fn reserve(data: &mut Vec<u8>, n: usize) -> Hr<u32> {
    let start = data.len();
    if start.checked_add(n).is_none_or(|len| len > MAX_IMAGE) {
        return Err(TYPE_E_SIZETOOBIG);
    }
    data.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
    Ok(start as u32)
}

impl Encoder<'_> {
    pub(super) unsafe fn descriptor(&mut self, desc: TypeDesc, depth: u32) -> Hr<u32> {
        if depth > 32 {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        let vt = desc.vt as u32;
        let (mix, data) = match vt {
            26 | 27 => {
                // VT_PTR / VT_SAFEARRAY
                let nested = desc.value as *const TypeDesc;
                check(nested, 1)?;
                let element = self.descriptor(nested.read_unaligned(), depth + 1)?;
                let mix = if element & 0x8000_0000 != 0 {
                    (element >> 16) & 0x7fff
                } else if word(&self.lib.descriptors, element as usize) == Some(28) {
                    0x7ffe
                } else {
                    0x7fff
                };
                (mix | 0x4000, element)
            }
            28 => {
                // VT_CARRAY, nonempty ARRAYDESC and SAFEARRAYBOUND array
                let array = desc.value as *const u8;
                check(array, 20)?;
                let dims = array.add(16).cast::<u16>().read_unaligned() as usize;
                if !(1..=8191).contains(&dims) {
                    return Err(E_INVALIDARG);
                }
                let len = dims * 8;
                check(array, 20 + len)?;
                let element =
                    self.descriptor(array.cast::<TypeDesc>().read_unaligned(), depth + 1)?;
                let buf = &mut self.lib.arrays;
                let position = reserve(buf, len + 8)?;
                buf.extend(element.to_le_bytes());
                buf.extend(((dims as u32) | (len as u32) << 16).to_le_bytes());
                buf.extend_from_slice(std::slice::from_raw_parts(array.add(20), len));
                (0x7ffe, position)
            }
            29 => {
                // VT_USERDEFINED
                let href = desc.value as u32;
                if !self.lib.known_reference(href) {
                    return Err(TYPE_E_ELEMENTNOTFOUND);
                }
                (0x7fff, href)
            }
            0..=14 | 16..=25 | 30 | 31 | 37 | 38 | 64..=73 => {
                let subtype = match vt {
                    22 => 3,  // VT_INT
                    23 => 19, // VT_UINT
                    24 => 0,  // VT_VOID
                    _ => vt,
                };
                return Ok(0x8000_0000 | subtype << 16 | vt);
            }
            // TYPEDESC describes indirection through VT_PTR and arrays
            // through VT_SAFEARRAY/VT_CARRAY. VARIANT modifier bits and
            // unassigned tags cannot form a standalone description.
            _ => return Err(TYPE_E_TYPEMISMATCH),
        };
        let buf = &mut self.lib.descriptors;
        let offset = reserve(buf, 8)?;
        buf.extend((vt | mix << 16).to_le_bytes());
        buf.extend(data.to_le_bytes());
        Ok(offset)
    }

    pub(super) unsafe fn variant(&mut self, value: *const u8) -> Hr<u32> {
        check(value, 24)?;
        let vt = value.cast::<u16>().read_unaligned();
        let payload = value.add(8);
        let mut data = Vec::new();
        data.extend(vt.to_le_bytes());
        match vt {
            0..=4 | 10 | 11 | 16..=19 | 22..=25 => {
                let bits = match vt {
                    0 | 1 => 0,
                    16 | 17 => payload.read() as u32,
                    2 | 11 | 18 => payload.cast::<u16>().read_unaligned() as u32,
                    _ => payload.cast::<u32>().read_unaligned(),
                };
                if bits < 1 << 26 {
                    return Ok(0x8000_0000 | (vt as u32) << 26 | bits);
                }
                data.extend(bits.to_le_bytes());
            }
            9 | 13 if payload.cast::<usize>().read_unaligned() == 0 => {
                return Ok(0x8000_0000 | (vt as u32) << 26);
            }
            5..=7 | 20 | 21 | 64 => {
                data.extend(payload.cast::<u64>().read_unaligned().to_le_bytes())
            }
            8 => {
                let bstr = payload.cast::<*const u16>().read_unaligned();
                if bstr.is_null() {
                    data.extend(u32::MAX.to_le_bytes());
                } else {
                    let prefix = bstr.cast::<u8>().wrapping_sub(4).cast::<u32>();
                    check(prefix, 1)?;
                    let len = prefix.read_unaligned() as usize;
                    if len > 16 * 1024 * 1024 || len & 1 != 0 {
                        return Err(E_INVALIDARG);
                    }
                    check(bstr, len / 2)?;
                    let units: Vec<_> =
                        (0..len / 2).map(|i| bstr.add(i).read_unaligned()).collect();
                    let encoded = bytes(&units)?;
                    data.extend((encoded.len() as u32).to_le_bytes());
                    data.extend(encoded);
                }
            }
            _ => {
                log::warn!("ICreateTypeInfo cannot encode default or custom VARTYPE {vt:#06x} in a type library");
                return Err(TYPE_E_UNSUPFORMAT);
            }
        }
        data.resize(data.len().next_multiple_of(4), 0x57);
        let offset = reserve(&mut self.lib.values, data.len())?;
        self.lib.values.extend(data);
        Ok(offset)
    }

    pub(super) unsafe fn function(
        &mut self,
        kind: u32,
        source: *const FuncDesc,
    ) -> Hr<(Member, Attached)> {
        check(source, 1)?;
        let desc = source.read_unaligned();
        let width = if self.lib.attr.syskind == SYS_WIN64 {
            8
        } else {
            4
        };
        if desc.offset % width != 0
            || desc.count < 0
            || desc.optional < -1
            || desc.optional > desc.count
        {
            return Err(E_INVALIDARG);
        }
        let expected = match kind {
            TKIND_MODULE => 3,
            TKIND_DISPATCH => 4,
            TKIND_INTERFACE => 1,
            _ => return Err(TYPE_E_BADMODULEKIND),
        };
        if desc.kind != expected {
            return Err(TYPE_E_BADMODULEKIND);
        }
        if !matches!(desc.invoke, 1 | 2 | 4 | 8) || desc.convention > 9 {
            return Err(E_INVALIDARG);
        }
        if desc.invoke & 12 != 0 && desc.count == 0 {
            return Err(TYPE_E_INCONSISTENTPROPFUNCS);
        }
        if desc.code_count < 0 || desc.result.flags & !0x0f != 0 || desc.result.default != 0 {
            return Err(E_INVALIDARG);
        }
        let mut attached = Attached {
            idl: desc.result.flags,
            ..Attached::default()
        };
        if desc.code_count > 0 && desc.scodes != 0 {
            let codes = desc.scodes as *const i32;
            let n = desc.code_count as usize;
            check(codes, n)?;
            attached.scodes = (0..n)
                .map(|i| codes.add(i).read_unaligned())
                .collect::<Vec<_>>()
                .into();
        }
        let ty = self.descriptor(desc.result.ty, 0)?;
        let count = desc.count as usize;
        let elements = desc.params as *const Element;
        if count > 0 {
            check(elements, count)?;
        }
        let mut params = Vec::with_capacity(count);
        for i in 0..count {
            let element = elements.add(i).read_unaligned();
            let default = if element.flags & 0x20 != 0 {
                // PARAMFLAG_FHASDEFAULT
                let extra = element.default as *const u8;
                check(extra, 32)?;
                if extra.cast::<u32>().read_unaligned() < 32 {
                    return Err(E_INVALIDARG);
                }
                let value = extra.add(8);
                if value.cast::<[u64; 3]>().read_unaligned() == [12, 0, 0]
                    && element.ty.is_variant_pointer()
                {
                    Some(MSFT_NULL_VARIANT_PTR)
                } else {
                    Some(self.variant(value)?)
                }
            } else {
                None
            };
            params.push(Parameter {
                name: None,
                ty: self.descriptor(element.ty, 0)?,
                flags: element.flags,
                default,
            });
        }
        Ok((
            Member {
                id: desc.id,
                doc: empty_doc(),
                ty,
                flags: desc.flags,
                detail: Detail::Function {
                    kind: desc.kind,
                    invoke: desc.invoke,
                    convention: desc.convention,
                    vtable_offset: desc.offset,
                    optional: desc.optional,
                    params,
                    entry: None,
                    ordinal: u16::MAX,
                },
            },
            attached,
        ))
    }

    pub(super) unsafe fn variable(
        &mut self,
        kind: u32,
        source: *const VarDesc,
    ) -> Hr<(Member, Attached)> {
        check(source, 1)?;
        let desc = source.read_unaligned();
        let value = match (kind, desc.kind) {
            (TKIND_RECORD | TKIND_UNION, 0) | (TKIND_DISPATCH, 3) => 0,
            (TKIND_MODULE | TKIND_ENUM, 2) => self.variant(desc.value as *const u8)?,
            _ => return Err(TYPE_E_BADMODULEKIND),
        };
        if desc.element.flags & !0x0f != 0 || desc.element.default != 0 {
            return Err(E_INVALIDARG);
        }
        let mut attached = Attached {
            idl: desc.element.flags,
            ..Attached::default()
        };
        if desc.schema != 0 {
            attached.schema = Some(edit::text(desc.schema as *const u16)?);
        }
        Ok((
            Member {
                id: desc.id,
                doc: empty_doc(),
                ty: self.descriptor(desc.element.ty, 0)?,
                flags: desc.flags,
                detail: Detail::Variable {
                    kind: desc.kind,
                    value,
                },
            },
            attached,
        ))
    }
}

fn empty_doc() -> Documentation {
    Documentation {
        name: None,
        description: None,
        context: 0,
    }
}
