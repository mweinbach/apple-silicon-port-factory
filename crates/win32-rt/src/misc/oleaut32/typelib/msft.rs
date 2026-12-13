//! Checked MSFT type-library reader.
//! Adapted to Rust from Wine 12.0-rc2, dlls/oleaut32/{hash.c,typelib.c,typelib.h}
//! and include/{oaidl.idl,oleauto.h}. Copyright 1999 Corel Corporation,
//! 2001-2003 Jon Griffiths, 1997 Marcus Meissner, 1999 Rein Klazes,
//! 2000 Francois Jacques, 2001 Huw D M Davies for CodeWeavers,
//! 2004 Alastair Bridgewater, 2005 Robert Shearman for CodeWeavers,
//! 2013 Andrew Eikum for CodeWeavers, and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::metadata::Subject;
use super::*;
use std::collections::HashSet;

type Strings = HashMap<u32, Arc<str>>;

struct Msft<'a> {
    file: &'a [u8],
    segments: [&'a [u8]; 15],
    names: Strings,
    strings: Strings,
    // Bound expansion even if many type records alias the same member blocks.
    remaining_members: usize,
    remaining_params: usize,
    remaining_impls: usize,
    remaining_custom: usize,
    metadata: Metadata,
}

fn get_text(values: &Strings, offset: u32) -> Option<Text> {
    if offset == u32::MAX {
        Some(None)
    } else {
        Some(Some(values.get(&offset)?.clone()))
    }
}

fn string_table(bytes: &[u8], names: bool) -> Option<Strings> {
    let mut result = Strings::new();
    let mut offset = 0;
    while offset < bytes.len() {
        if result.len() >= 1 << 20 {
            return None;
        }
        let (header, count) = if names {
            (12, *bytes.get(offset + 8)? as usize)
        } else {
            (2, word(bytes, offset)? as usize)
        };
        let raw = slice(bytes, offset + header, count)?;
        let text = unsafe { string::mb_to_wide(string::CP_ACP, 0, raw).ok()? };
        let text = String::from_utf16_lossy(&text);
        result.insert(offset as u32, Arc::from(text.as_str()));
        offset += ((header + count + 3) & !3).max(8);
    }
    Some(result)
}

pub(super) const INFO_SIZE: usize = 100;

pub(super) fn parse_msft(bytes: &[u8]) -> Option<Library> {
    if !bytes.starts_with(b"MSFT") || dword(bytes, 4)? != 0x0001_0002 {
        return None;
    }
    let flags = dword(bytes, 0x14)?;
    let count = dword(bytes, 0x20)? as usize;
    let syskind = flags & 0xf;
    if syskind > SYS_WIN64 || count > u16::MAX as usize {
        return None;
    }
    let directory = 0x54 + count * 4 + if flags & 0x100 != 0 { 4 } else { 0 };
    let data_start = directory + 15 * 16;
    let dir = slice(bytes, directory, 15 * 16)?;
    let mut segments: [&[u8]; 15] = [&[]; 15];
    let mut populated = 0usize;
    for (i, item) in dir.chunks_exact(16).enumerate() {
        if i < 2 && dword(item, 12)? != 0xf {
            return None;
        }
        let start = dword(item, 0)? as usize;
        let length = dword(item, 4)? as usize;
        if length != 0 {
            populated = populated.checked_add(length)?;
            if start < data_start || populated > bytes.len() - data_start {
                return None;
            }
            segments[i] = slice(bytes, start, length)?;
        }
    }
    if segments[0].len() < count * INFO_SIZE {
        return None;
    }
    let mut file = Msft {
        file: bytes,
        segments,
        names: string_table(segments[7], true)?,
        strings: string_table(segments[8], false)?,
        remaining_members: (bytes.len() / 20).min(1 << 19),
        remaining_params: (bytes.len() / 12).min(1 << 20),
        remaining_impls: (bytes.len() / 16).min(1 << 19),
        remaining_custom: (bytes.len() / 12).min(1 << 19),
        metadata: Metadata::default(),
    };
    {
        let names = file.names.values().collect::<HashSet<_>>();
        file.metadata.statistics = Some((
            names.len() as u32,
            names.iter().map(|s| s.encode_utf16().count() as u32).sum(),
        ));
    }
    if flags & 0x100 != 0 {
        file.metadata.help_dll = get_text(&file.strings, dword(bytes, 0x54)?)?;
    }
    file.metadata
        .set_context(Subject::Library, dword(bytes, 0x28)?);
    file.custom(Subject::Library, dword(bytes, 0x40)?)?;
    let attr = LibAttr {
        guid: file.guid(dword(bytes, 8)?)?,
        lcid: dword(bytes, 0x10)?,
        syskind,
        major: word(bytes, 0x18)?,
        minor: word(bytes, 0x1a)?,
        flags: word(bytes, 0x1c)? | 8, // LIBFLAG_FHASDISKIMAGE
    };
    let mut types = Vec::with_capacity(count);
    for i in 0..count {
        types.push(file.read_info(i, &attr)?);
    }
    let doc = Documentation {
        name: get_text(&file.names, dword(bytes, 0x38)?)?,
        description: get_text(&file.strings, dword(bytes, 0x24)?)?,
        // Wine reads the help-string context for both fields. Prefer
        // the explicit file context when the two are present independently.
        context: match dword(bytes, 0x2c)? {
            0 => dword(bytes, 0x28)?,
            context => context,
        },
    };
    let mut lib = Library::new(attr, doc, types);
    lib.help_file = get_text(&file.strings, dword(bytes, 0x3c)?)?;
    lib.dispatch_ref = dword(bytes, 0x4c)?;
    lib.imports = imports::parse(segments[1], segments[2], |offset| file.guid(offset))?;
    lib.metadata = file.metadata;
    lib.descriptors = segments[9].to_vec();
    lib.arrays = segments[10].to_vec();
    lib.values = segments[11].to_vec();
    Some(lib)
}

impl Msft<'_> {
    fn guid(&self, offset: u32) -> Option<Guid> {
        if offset == u32::MAX {
            return Some(Guid::ZERO);
        }
        if offset % 24 != 0 {
            return None;
        }
        Some(Guid::from_bytes(
            slice(self.segments[5], offset as usize, 16)?
                .try_into()
                .ok()?,
        ))
    }

    fn custom(&mut self, owner: Subject, mut offset: u32) -> Option<()> {
        if offset == u32::MAX || (offset == 0 && self.segments[12].is_empty()) {
            return Some(());
        }
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        while offset != u32::MAX {
            self.remaining_custom = self.remaining_custom.checked_sub(1)?;
            if offset % 12 != 0 || !seen.insert(offset) {
                return None;
            }
            let current = slice(self.segments[12], offset as usize, 12)?;
            let id = self.guid(dword(current, 0)?)?;
            entries.push((id, dword(current, 4)?));
            offset = dword(current, 8)?;
        }
        // Wine prepends each item when reconstructing the in-memory list.
        entries.reverse();
        self.metadata.custom.insert(owner, entries);
        Some(())
    }

    fn read_info(&mut self, index: usize, lib: &LibAttr) -> Option<TypeInfo> {
        let info = slice(self.segments[0], index * INFO_SIZE, INFO_SIZE)?;
        let kind = dword(info, 0)? & 0xf;
        if kind > 7 {
            return None;
        }
        let mut attr = TypeAttr {
            kind,
            guid: self.guid(dword(info, 0x2c)?)?,
            lcid: lib.lcid,
            instance_size: dword(info, 0x50)?,
            funcs: word(info, 0x18)?,
            vars: word(info, 0x1a)?,
            impl_types: word(info, 0x4c)?,
            vtable_size: word(info, 0x4e)?,
            alignment: (word(info, 0)? >> 11) & 0x1f,
            flags: word(info, 0x30)?,
            major: word(info, 0x38)?,
            minor: word(info, 0x3a)?,
            ..TypeAttr::default()
        };
        if lib.syskind != SYS_WIN64
            && matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS)
        {
            attr.instance_size = 8;
            attr.alignment = 8;
        }
        self.metadata
            .set_context(Subject::Type(index), dword(info, 0x40)?);
        self.custom(Subject::Type(index), dword(info, 0x48)?)?;
        let name = dword(info, 0x34)?;
        let data = dword(info, 0x54)?;
        let count = attr.impl_types as usize;
        self.remaining_impls = self.remaining_impls.checked_sub(count)?;
        let mut implemented = Vec::with_capacity(count);
        if kind == TKIND_COCLASS {
            let mut next = data;
            for i in 0..count {
                let record = slice(self.segments[3], next as usize, 16)?;
                self.custom(Subject::Implemented(index, i), dword(record, 8)?)?;
                implemented.push((dword(record, 0)?, dword(record, 4)? as i32));
                next = dword(record, 12)?;
            }
        } else if count == 1 {
            if kind != TKIND_DISPATCH || data != u32::MAX {
                implemented.push((data, 0));
            }
        } else if count != 0 {
            return None;
        }
        let members = self.read_members(index, dword(info, 4)? as usize, &attr, lib)?;
        Some(TypeInfo {
            attr,
            doc: Documentation {
                name: get_text(&self.names, name)?,
                description: get_text(&self.strings, dword(info, 0x3c)?)?,
                context: dword(info, 0x44)?,
            },
            href: dword(self.segments[7], name as usize)?,
            data,
            dll: if kind == 2 {
                get_text(&self.strings, data)?
            } else {
                None
            },
            implemented,
            members,
        })
    }

    fn read_members(
        &mut self,
        index: usize,
        offset: usize,
        attr: &TypeAttr,
        lib: &LibAttr,
    ) -> Option<Vec<Member>> {
        let count = attr.funcs as usize + attr.vars as usize;
        if count == 0 {
            return Some(Vec::new());
        }
        self.remaining_members = self.remaining_members.checked_sub(count)?;
        // MSFT records are followed by three parallel arrays of MEMBERID,
        // name offsets, and offsets into the records section.
        let length = dword(self.file, offset)? as usize;
        let records = slice(self.file, offset + 4, length)?;
        let metadata = slice(self.file, offset + 4 + length, count * 12)?;
        let mut members: Vec<Member> = Vec::with_capacity(count);
        for i in 0..count {
            let id = dword(metadata, i * 4)? as i32;
            let mut name = get_text(&self.names, dword(metadata, (count + i) * 4)?)?;
            let off = dword(metadata, (2 * count + i) * 4)? as usize;
            let function = i < attr.funcs as usize;
            let len = if function {
                word(records, off)? as usize
            } else {
                *records.get(off)? as usize
            };
            let record = slice(records, off, len)?;
            let (detail, extra) = if function {
                let bits = dword(record, 16)?;
                let invoke = (bits >> 3) & 15;
                let kind = bits & 7;
                let n = word(record, 20)? as usize;
                self.remaining_params = self.remaining_params.checked_sub(n)?;
                let arguments = len.checked_sub(12 * n)?;
                let header = if bits & 0x1000 != 0 {
                    arguments.checked_sub(4 * n)?
                } else {
                    arguments
                };
                if header < 24 || n > i16::MAX as usize {
                    return None;
                }
                if name.is_none() && matches!(invoke, 2 | 4 | 8) {
                    if let Some(prev) = members.last() {
                        if matches!(
                            prev.detail,
                            Detail::Function {
                                invoke: 2 | 4 | 8,
                                ..
                            }
                        ) {
                            name = prev.doc.name.clone();
                        }
                    }
                }
                let (entry, ordinal) = if header < 36 {
                    (None, u16::MAX)
                } else if bits & 0x2000 != 0 {
                    (None, word(record, 32)?)
                } else {
                    (get_text(&self.strings, dword(record, 32)?)?, u16::MAX)
                };
                let subject = Subject::Function(index, i);
                if header >= 48 {
                    self.metadata.set_context(subject, dword(record, 44)?);
                }
                if header >= 52 && bits & 0x80 != 0 {
                    self.custom(subject, dword(record, 48)?)?;
                }
                let mut params = Vec::with_capacity(n);
                for j in 0..n {
                    if bits & 0x80 != 0 && header >= 56 + 4 * j {
                        self.custom(Subject::Parameter(index, i, j), dword(record, 52 + 4 * j)?)?;
                    }
                    let pos = arguments + 12 * j;
                    let flags = word(record, pos + 8)?;
                    let default = if flags & 0x20 != 0 && bits & 0x1000 != 0 {
                        Some(dword(record, header + 4 * j)?)
                    } else {
                        None
                    };
                    params.push(Parameter {
                        name: get_text(&self.names, dword(record, pos + 4)?)?,
                        ty: dword(record, pos)?,
                        flags,
                        default,
                    });
                }
                let raw_offset = word(record, 12)? & !1;
                let vtable_offset = if kind == 4 {
                    0
                } else if lib.syskind == SYS_WIN64 {
                    raw_offset
                } else {
                    raw_offset.checked_mul(2)?
                };
                (
                    Detail::Function {
                        kind,
                        invoke,
                        convention: (bits >> 8) & 15,
                        vtable_offset,
                        optional: word(record, 22)? as i16,
                        params,
                        entry,
                        ordinal,
                    },
                    record.get(24..header)?,
                )
            } else {
                let subject = Subject::Variable(index, i - attr.funcs as usize);
                if len >= 36 {
                    self.custom(subject, dword(record, 32)?)?;
                }
                if len >= 40 {
                    self.metadata.set_context(subject, dword(record, 36)?);
                }
                (
                    Detail::Variable {
                        kind: word(record, 12)? as u32,
                        value: dword(record, 16)?,
                    },
                    record.get(20..)?,
                )
            };
            members.push(Member {
                id,
                doc: Documentation {
                    name,
                    description: get_text(&self.strings, dword(extra, 4).unwrap_or(u32::MAX))?,
                    context: dword(extra, 0).unwrap_or(0),
                },
                ty: dword(record, 4)?,
                flags: word(record, 8)?,
                detail,
            });
        }
        Some(members)
    }
}
