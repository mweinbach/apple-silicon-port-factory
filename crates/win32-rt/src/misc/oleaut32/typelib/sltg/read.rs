//! Decode packed type descriptions, members and references.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and tools/widl/write_sltg.c.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers,
//! 2015, 2016 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const IID_STDOLE: Guid = guid("00020430-0000-0000-c000-000000000046");

struct Data<'a> {
    items: &'a [u8],
    refs: Vec<u32>,
}

struct ElementType {
    code: u32,
    vt: u16,
    flags: u16,
    next: usize,
}

fn member_context(raw: u16) -> u32 {
    if raw >= 0xfffe {
        0
    } else {
        raw as u32
    }
}

impl Reader<'_> {
    // SLTG maps each type's local reference numbers to index strings. Normalize
    // these to the same opaque HREFTYPE space used by the MSFT library model.
    fn reference(&mut self, label: &[u8]) -> Option<u32> {
        let label = std::str::from_utf8(label).ok()?;
        let (lib, index) = label.strip_prefix("*\\R")?.split_once("*#")?;
        let lib = u16::from_str_radix(lib, 16).ok()?;
        let index = u32::from_str_radix(index, 16).ok()?;
        if lib == NONE {
            if (index as usize) >= self.count {
                return None;
            }
            return Some(index * INFO_SIZE as u32);
        }
        if let Some(href) = self.external.get(&(lib, index)) {
            return Some(*href);
        }
        let name = self.name(lib)??;
        let (id, rest) = name.strip_prefix("*\\G{")?.split_once("}#")?;
        if id.len() != 36
            || !id.as_bytes().iter().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return None;
        }
        let (version, rest) = rest.split_once('#')?;
        let (major, minor) = version.split_once('.')?;
        let (lcid, filename) = rest.split_once('#')?;
        let filename = filename.strip_suffix('#')?;
        let attr = LibAttr {
            guid: guid(id),
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
            lcid: u32::from_str_radix(lcid, 16).ok()?,
            syskind: self.lib.attr.syskind,
            flags: 0,
        };
        self.charge(256 + filename.len())?;
        let href = (self.lib.imports.len() * 12) as u32 | 1;
        if attr.guid == IID_STDOLE && index == 4 {
            self.lib.dispatch_ref = href;
        }
        let import = imports::authored(attr, filename.to_string(), Guid::ZERO, index, None);
        self.lib.imports.push(import);
        self.external.insert((lib, index), href);
        Some(href)
    }

    fn references(&mut self, bytes: &[u8]) -> Option<Vec<u32>> {
        if bytes.first() != Some(&0xdf) {
            return None;
        }
        let size = dword(bytes, 0x44)? as usize;
        if size % 8 != 0 || size / 8 > u16::MAX as usize {
            return None;
        }
        let mut cursor = Cursor(bytes.get(0x4f + size..)?);
        let mut refs = Vec::with_capacity(size / 8);
        for _ in 0..size / 8 {
            refs.push(self.reference(cursor.sized()??)?);
        }
        if cursor.take(1)? != [0xdf] {
            return None;
        }
        Some(refs)
    }

    fn descriptor(&mut self, vt: u16, payload: u32) -> Option<u32> {
        self.charge(8)?;
        let pos = self.lib.descriptors.len() as u32;
        self.lib.descriptors.extend((vt as u32).to_le_bytes());
        self.lib.descriptors.extend(payload.to_le_bytes());
        Some(pos)
    }

    fn element(&mut self, data: &Data<'_>, offset: usize, depth: u8) -> Option<ElementType> {
        if depth > 32 {
            return None;
        }
        let value = word(data.items, offset)?;
        let mut flags = match value >> 14 {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 0,
        };
        if value & 0x2000 != 0 {
            flags |= 4;
        }
        if value & 0x80 != 0 {
            flags |= 8;
        }
        let mut vt = value & 0x3f;
        let mut next = offset + 2;
        let mut code = match vt {
            26 | 27 => {
                // A SAFEARRAY carries an extra word before its element type.
                let child = self.element(data, next + if vt == 27 { 2 } else { 0 }, depth + 1)?;
                next = child.next;
                self.descriptor(vt, child.code)?
            }
            28 => {
                // SLTG serializes the Win32 SAFEARRAY header for an inline
                // C array, including a four-byte slot for the data pointer.
                let sa = word(data.items, next)? as usize;
                let dims = word(data.items, sa)? as usize;
                if !(1..=8191).contains(&dims) {
                    return None;
                }
                let bounds = slice(data.items, sa + 16, dims * 8)?;
                let child = self.element(data, next + 2, depth + 1)?;
                next = child.next;
                self.charge(8 + bounds.len())?;
                let offset = self.lib.arrays.len() as u32;
                self.lib.arrays.extend(child.code.to_le_bytes());
                self.lib.arrays.extend((dims as u16).to_le_bytes());
                self.lib.arrays.extend((bounds.len() as u16).to_le_bytes());
                self.lib.arrays.extend(bounds);
                self.descriptor(vt, offset)?
            }
            29 => {
                let id = word(data.items, next)? as usize;
                if id % 4 != 0 {
                    return None;
                }
                next += 2;
                self.descriptor(vt, *data.refs.get(id / 4)?)?
            }
            0..=14 | 16..=25 | 30 | 31 | 36..=38 => 0x8000_0000 | vt as u32,
            _ => return None,
        };
        // A short pointer description folds the first VT_PTR into the type.
        if value & 0xe00 == 0xe00 {
            vt = 26;
            code = self.descriptor(vt, code)?;
        }
        Some(ElementType {
            vt,
            code,
            flags,
            next,
        })
    }

    fn description(&mut self, items: &[u8], offset: u16) -> Option<Text> {
        if offset == NONE {
            return Some(None);
        }
        // WIDL uses a name-table offset for function documentation in files
        // with an empty compressed help dictionary.
        if self.dictionary.is_empty() {
            return self.name(offset);
        }
        self.help(items.get(offset as usize..)?)
    }

    fn constant(&mut self, data: &Data<'_>, ty: u16, offset: u16, immediate: bool) -> Option<u32> {
        if immediate {
            return Some(0x8000_0000 | (22 << 26) | offset as u32);
        }
        let raw = data.items.get(offset as usize..)?;
        let code = self.lib.values.len() as u32;
        match ty {
            2 | 3 | 18 | 19 | 22 | 23 => {
                self.charge(6)?;
                self.lib.values.extend(22u16.to_le_bytes());
                self.lib.values.extend(raw.get(..4)?);
            }
            8 | 30 | 31 => {
                let string = Cursor(raw).sized()?;
                let len = string.map_or(u32::MAX, |bytes| bytes.len() as u32);
                let bytes = string.unwrap_or_default();
                self.charge(6 + bytes.len())?;
                self.lib.values.extend(8u16.to_le_bytes());
                self.lib.values.extend(len.to_le_bytes());
                self.lib.values.extend(bytes);
            }
            _ => return None,
        }
        Some(code)
    }

    fn variable(&mut self, data: &Data<'_>, offset: usize, previous: &Text) -> Option<Member> {
        let record = data.items.get(offset..)?;
        let mut flags = match *record.first()? {
            0x0a => 0,
            0x2a => word(record, 18)?,
            _ => return None,
        };
        let attr = *record.get(1)?;
        if attr & 0x80 != 0 {
            flags |= 1;
        }
        let name = match word(record, 4)? {
            0xfffe => previous.clone(),
            name => self.name(name)?,
        };
        let pos = word(record, 6)?;
        let ty = if attr & 2 != 0 {
            offset + 8
        } else {
            word(record, 8)? as usize
        };
        let element = self.element(data, ty, 0)?;
        let (kind, value) = if attr & 0x40 != 0 {
            (3, 0)
        } else if attr & 0x10 != 0 {
            (2, self.constant(data, element.vt, pos, attr & 8 != 0)?)
        } else {
            (0, pos as u32)
        };
        Some(Member {
            id: dword(record, 10)? as i32,
            doc: Documentation {
                name,
                context: member_context(word(record, 14)?),
                description: self.description(data.items, word(record, 16)?)?,
            },
            flags,
            ty: element.code,
            detail: Detail::Variable { kind, value },
        })
    }

    fn function(&mut self, data: &Data<'_>, offset: usize) -> Option<Member> {
        let record = slice(data.items, offset, 22)?;
        let kind = match record[0] & !0x20 {
            0x4c => 1,
            0x8b => 3,
            0xcb => 4,
            _ => return None,
        };
        let flags = if record[0] & 0x20 != 0 {
            word(data.items, offset + 22)?
        } else {
            0
        };
        let name = self.name(word(record, 4)?)?;
        let n = (record[16] >> 3) as usize;
        let optional = ((record[17] & 0x7e) >> 1) as usize;
        if optional > n {
            return None;
        }
        let ret = if record[17] & 0x80 != 0 {
            offset + 18
        } else {
            word(record, 18)? as usize
        };
        let ty = self.element(data, ret, 0)?.code;
        let vtable_offset = if kind == 4 {
            0
        } else {
            let value = word(record, 20)? & !1;
            if self.lib.attr.syskind == SYS_WIN64 {
                value
            } else {
                value.checked_mul(2)?
            }
        };
        self.charge(n * size_of::<Parameter>())?;
        let mut params = Vec::with_capacity(n);
        let mut pos = word(record, 14)? as usize;
        for i in 0..n {
            let label = word(data.items, pos)?;
            pos += 2;
            let name = if label & !1 == 0xfffe {
                name.clone()
            } else {
                self.name(label & !1)?
            };
            let elem = if label & 1 == 0 {
                let at = word(data.items, pos)? as usize;
                pos += 2;
                self.element(data, at, 0)?
            } else {
                let elem = self.element(data, pos, 0)?;
                pos = elem.next;
                elem
            };
            let flags = elem.flags | if n - i <= optional { 0x10 } else { 0 };
            params.push(Parameter {
                name,
                flags,
                ty: elem.code,
                default: None,
            });
        }
        Some(Member {
            id: dword(record, 6)? as i32,
            doc: Documentation {
                name,
                context: member_context(word(record, 10)?),
                description: self.description(data.items, word(record, 12)?)?,
            },
            flags,
            ty,
            detail: Detail::Function {
                kind,
                invoke: u32::from(record[1] >> 4),
                convention: u32::from(record[16] & 7),
                vtable_offset,
                optional: optional as i16,
                params,
                entry: None,
                ordinal: 0,
            },
        })
    }

    fn implementations(data: &Data<'_>, start: u16, count: u16) -> Option<Vec<(u32, i32)>> {
        if count == 0 {
            return Some(Vec::new());
        }
        let list = data.items.get(start as usize..)?;
        if count as usize > list.len() / 22 {
            return None;
        }
        let mut result = Vec::with_capacity(count as usize);
        let mut next = 0usize;
        let mut seen = HashSet::new();
        for _ in 0..count {
            let item = slice(list, next, 22)?;
            if !seen.insert(next) || word(item, 0)? != 0x4a {
                return None;
            }
            let href = *data.refs.get(word(item, 10)? as usize)?;
            result.push((href, item[6] as i32));
            next = word(item, 2)? as usize;
        }
        if next != NONE as usize {
            return None;
        }
        Some(result)
    }

    pub(super) fn info(&mut self, block: TypeBlock<'_>) -> Option<TypeInfo> {
        let header = slice(block.data, 0, TYPE_HEADER)?;
        let kind = u32::from(header[0x1d]);
        if word(header, 0)? != 0x501 || kind > 7 || kind != u32::from(block.kind) {
            return None;
        }
        let flags = word(header, 0x1a)? >> 3;
        let start = dword(header, 10)? as usize;
        if start < TYPE_HEADER {
            return None;
        }
        let extra = dword(block.data, start + 5)? as usize;
        let items = slice(block.data, start + MEMBER_HEADER, extra)?;
        let tail = slice(block.data, start + MEMBER_HEADER + extra, TYPE_TAIL)?;
        let refs = match dword(header, 2)? {
            u32::MAX => Vec::new(),
            at if (at as usize) >= TYPE_HEADER => {
                self.references(block.data.get(at as usize..start)?)?
            }
            _ => return None,
        };
        let data = Data { items, refs };
        let mut attr = TypeAttr {
            guid: block.id,
            lcid: self.lib.attr.lcid,
            flags,
            major: word(header, 18)?,
            minor: word(header, 20)?,
            kind: if flags & TYPEFLAG_FDUAL != 0 {
                TKIND_DISPATCH
            } else {
                kind
            },
            funcs: word(tail, 0)?,
            vars: word(tail, 2)?,
            impl_types: word(tail, 4)?,
            instance_size: word(tail, 0x20)? as u32,
            alignment: word(tail, 0x22)?,
            vtable_size: word(tail, 0x28)?,
            ..TypeAttr::default()
        };
        if self.lib.attr.syskind != SYS_WIN64
            && matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS)
        {
            attr.instance_size = 8;
            attr.alignment = 8;
        }
        if kind == TKIND_DISPATCH {
            let ptr = if self.lib.attr.syskind == SYS_WIN64 {
                8
            } else {
                4
            };
            attr.vtable_size = attr.funcs.checked_mul(ptr)?;
        }
        let min_size =
            attr.funcs as usize * 22 + attr.vars as usize * 18 + attr.impl_types as usize * 22;
        if min_size > items.len() {
            return None;
        }
        let implemented = Self::implementations(&data, word(tail, 12)?, attr.impl_types)?;
        let payload = if kind == TKIND_ALIAS {
            let code = word(tail, 0x14)?;
            if word(tail, 0x1c)? != 0 {
                if !matches!(code,0..=14|16..=25|30|31|36..=38) {
                    return None;
                }
                0x8000_0000 | code as u32
            } else {
                self.element(&data, code as usize, 0)?.code
            }
        } else {
            implemented.first().map_or(u32::MAX, |&(href, _)| href)
        };
        let count = attr.funcs as usize + attr.vars as usize;
        self.charge(count * size_of::<Member>())?;
        let mut members = Vec::with_capacity(count);
        let mut seen = HashSet::new();
        for (n, start, is_func) in [
            (attr.funcs, word(tail, 8)?, true),
            (attr.vars, word(tail, 10)?, false),
        ] {
            let mut offset = start;
            let mut previous = None;
            for _ in 0..n {
                if offset == NONE || !seen.insert(offset) {
                    return None;
                }
                let member = if is_func {
                    self.function(&data, offset as usize)?
                } else {
                    self.variable(&data, offset as usize, &previous)?
                };
                previous = member.doc.name.clone();
                members.push(member);
                offset = word(items, offset as usize + 2)?;
            }
            if n > 0 && offset != NONE {
                return None;
            }
        }
        Some(TypeInfo {
            attr,
            href: (self.lib.types.len() * INFO_SIZE) as u32,
            doc: Documentation {
                name: self.name(block.name)?,
                description: self.help(block.help)?,
                context: block.context,
            },
            data: payload,
            dll: None,
            implemented,
            members,
        })
    }
}
