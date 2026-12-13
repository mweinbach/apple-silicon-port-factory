//! Emit MSFT type libraries and write them through the Windows VFS.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h}, include/oaidl.idl
//! and tools/widl/write_msft.c (2004 Alastair Bridgewater, 2004-05 Huw Davies).
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const NIL: u32 = u32::MAX;
const HEADER_SIZE: usize = 0x54;
const DIRECTORY_SIZE: usize = 15 * 16;
const ORDER: [usize; 15] = [0, 4, 5, 3, 1, 2, 6, 7, 8, 9, 10, 11, 12, 13, 14];

pub(super) fn append(buf: &mut Vec<u8>, bytes: &[u8]) -> Hr<u32> {
    if buf
        .len()
        .checked_add(bytes.len())
        .is_none_or(|n| n > MAX_IMAGE)
    {
        return Err(TYPE_E_SIZETOOBIG);
    }
    buf.try_reserve(bytes.len()).map_err(|_| E_OUTOFMEMORY)?;
    let offset = buf.len() as u32;
    buf.extend_from_slice(bytes);
    Ok(offset)
}

fn words(buf: &mut Vec<u8>, values: &[u32]) -> Hr<u32> {
    let offset = buf.len() as u32;
    for value in values {
        append(buf, &value.to_le_bytes())?;
    }
    Ok(offset)
}

fn set(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn pair(lo: u16, hi: u16) -> u32 {
    lo as u32 | (hi as u32) << 16
}

pub(super) fn encoded(value: &str) -> Hr<Vec<u8>> {
    encode::bytes(&value.encode_utf16().collect::<Vec<_>>())
}

struct Writer<'a> {
    lib: &'a Library,
    segments: [Vec<u8>; 15],
    auxiliary: Vec<u8>,
    names: HashMap<Arc<str>, u32>,
    strings: HashMap<Arc<str>, u32>,
    guids: HashMap<Guid, u32>,
    name_size: u32,
}

impl Writer<'_> {
    fn name(&mut self, name: &Text, href: u32, flags: u32) -> Hr<u32> {
        let Some(name) = name else { return Ok(NIL) };
        if let Some(&offset) = self.names.get(name) {
            return Ok(offset);
        }
        let mut bytes = encoded(name)?;
        if bytes.is_empty() || bytes.len() > 255 {
            return Err(TYPE_E_SIZETOOBIG);
        }
        let len = bytes.len() as u32;
        let attr = self.lib.attr;
        self.name_size = self.name_size.checked_add(len).ok_or(TYPE_E_SIZETOOBIG)?;
        bytes.push(0);
        let hash = unsafe { LHashValOfNameSysA(attr.syskind, attr.lcid, bytes.as_ptr()) };
        bytes.pop();
        bytes.resize(bytes.len().next_multiple_of(4), 0x57);
        let bucket = (hash & 127) as usize * 4;
        let next = dword(&self.segments[6], bucket).ok_or(TYPE_E_INVDATAREAD)?;
        let offset = words(
            &mut self.segments[7],
            &[href, next, len | flags | hash << 16],
        )?;
        append(&mut self.segments[7], &bytes)?;
        set(&mut self.segments[6], bucket, offset);
        self.names.insert(name.clone(), offset);
        Ok(offset)
    }

    fn string(&mut self, text: &Text) -> Hr<u32> {
        let Some(text) = text else { return Ok(NIL) };
        if let Some(&offset) = self.strings.get(text) {
            return Ok(offset);
        }
        let mut bytes = encoded(text)?;
        let size = u16::try_from(bytes.len()).map_err(|_| TYPE_E_SIZETOOBIG)?;
        bytes.resize((bytes.len() + 2).next_multiple_of(4).max(8) - 2, 0x57);
        let offset = append(&mut self.segments[8], &size.to_le_bytes())?;
        append(&mut self.segments[8], &bytes)?;
        self.strings.insert(text.clone(), offset);
        Ok(offset)
    }

    fn guid(&mut self, guid: Guid, href: u32) -> Hr<u32> {
        if let Some(&offset) = self.guids.get(&guid) {
            return Ok(offset);
        }
        let bytes = guid.to_bytes();
        let hash = bytes.chunks_exact(2).fold(0u16, |hash, pair| {
            hash ^ u16::from_le_bytes([pair[0], pair[1]])
        });
        let bucket = (hash & 31) as usize * 4;
        let next = dword(&self.segments[4], bucket).ok_or(TYPE_E_INVDATAREAD)?;
        let offset = append(&mut self.segments[5], &bytes)?;
        words(&mut self.segments[5], &[href, next])?;
        set(&mut self.segments[4], bucket, offset);
        self.guids.insert(guid, offset);
        Ok(offset)
    }

    fn context(&self, owner: Subject) -> u32 {
        self.lib
            .metadata
            .help_context
            .get(&owner)
            .copied()
            .unwrap_or(0)
    }

    fn custom(&mut self, owner: Subject) -> Hr<u32> {
        let mut head = NIL;
        if let Some(values) = self.lib.metadata.custom.get(&owner) {
            for &(id, code) in values {
                let guid = self.guid(id, NIL)?;
                head = words(&mut self.segments[12], &[guid, code, head])?;
            }
        }
        Ok(head)
    }

    fn imported(&mut self, external: &[External]) -> Hr<()> {
        let mut files = HashMap::new();
        for (i, import) in external.iter().enumerate() {
            let attr = import.attr;
            let id = (attr.guid, attr.major, attr.minor, attr.lcid);
            let offset = if let Some(&prior) = files.get(&id) {
                prior
            } else {
                let mut bytes = encoded(&import.name)?;
                if bytes.len() > 0x3fff {
                    return Err(TYPE_E_SIZETOOBIG);
                }
                let len = (bytes.len() as u16) << 2 | 1;
                bytes.resize((bytes.len() + 2).next_multiple_of(4) - 2, 0x57);
                let offset = self.segments[2].len() as u32;
                let guid = self.guid(attr.guid, offset | 2)?;
                let segment = &mut self.segments[2];
                words(segment, &[guid, attr.lcid, pair(attr.major, attr.minor)])?;
                append(segment, &len.to_le_bytes())?;
                append(segment, &bytes)?;
                files.insert(id, offset);
                offset
            };
            let mut flags =
                (u16::try_from(i).map_err(|_| TYPE_E_SIZETOOBIG)? as u32) | (import.ty.kind << 24);
            let target = if import.ty.guid == Guid::ZERO {
                import.index
            } else {
                flags |= 0x10000;
                self.guid(import.ty.guid, (i as u32 * 12) | 1)?
            };
            words(&mut self.segments[1], &[flags, offset, target])?;
        }
        Ok(())
    }

    fn implemented(&mut self, index: usize, ty: &TypeInfo) -> Hr<u32> {
        if ty.implemented.is_empty() {
            return Ok(NIL);
        }
        let offset = self.segments[3].len() as u32;
        for (j, &(href, flags)) in ty.implemented.iter().enumerate() {
            let custom = self.custom(Subject::Implemented(index, j))?;
            let next = if j + 1 < ty.implemented.len() {
                offset + (j as u32 + 1) * 16
            } else {
                NIL
            };
            words(&mut self.segments[3], &[href, flags as u32, custom, next])?;
        }
        Ok(offset)
    }

    fn descriptor_size(&self, mut code: u32) -> Hr<usize> {
        let mut size = 0usize;
        while code & 0x8000_0000 == 0 {
            let segment = &self.lib.descriptors;
            match word(segment, code as usize).ok_or(TYPE_E_INVDATAREAD)? {
                26 | 27 => {
                    size += 8;
                    if size > 32 * 8 {
                        return Err(TYPE_E_INVDATAREAD);
                    }
                    code = dword(segment, code as usize + 4).ok_or(TYPE_E_INVDATAREAD)?;
                }
                _ => break,
            }
        }
        Ok(size)
    }

    fn member(&mut self, owner: Subject, member: &Member, data: &mut Vec<u8>) -> Hr<()> {
        let help = self.string(&member.doc.description)?;
        let context = self.context(owner);
        let custom = self.custom(owner)?;
        let start = data.len();
        words(data, &[0, member.ty, member.flags as u32])?;
        let index = match (&member.detail, owner) {
            (
                Detail::Function {
                    kind,
                    invoke,
                    convention,
                    vtable_offset,
                    optional,
                    params,
                    entry,
                    ordinal,
                },
                Subject::Function(ty, index),
            ) => {
                let count = params.len();
                let defaults = params.iter().filter(|p| p.default.is_some()).count();
                let mut descriptor = size_of::<FuncDesc>()
                    + size_of::<Element>() * count
                    + 32 * defaults
                    + self.descriptor_size(member.ty)?;
                for param in params {
                    descriptor += self.descriptor_size(param.ty)?;
                }
                let descriptor = u16::try_from(descriptor).map_err(|_| TYPE_E_SIZETOOBIG)?;
                let mut bits = *kind | *invoke << 3 | *convention << 8;
                // WIDL includes the number of hidden LCID and retval slots
                // in bits 14 and 15 of FKCCIC, as well as each PARAMFLAG.
                let hidden: u32 = params.iter().map(|p| (p.flags & 0x0c).count_ones()).sum();
                if matches!(hidden, 1 | 2) {
                    bits |= hidden << 14;
                }
                let entry = if *ordinal != u16::MAX {
                    bits |= 0x2000;
                    *ordinal as u32
                } else {
                    self.string(entry)?
                };
                let param_custom = (0..count).any(|p| {
                    self.lib
                        .metadata
                        .custom
                        .contains_key(&Subject::Parameter(ty, index, p))
                });
                if param_custom || custom != NIL {
                    bits |= 0x80;
                }
                if defaults != 0 {
                    bits |= 0x1000;
                }
                words(
                    data,
                    &[
                        pair(*vtable_offset, descriptor),
                        bits,
                        pair(count as u16, *optional as u16),
                    ],
                )?;
                // Optional fields are a prefix. Offsets must remain present
                // even for missing strings before a later field.
                if bits & 0x80 != 0
                    || context != 0
                    || entry != NIL
                    || help != NIL
                    || member.doc.context != 0
                {
                    words(data, &[member.doc.context, help, entry, NIL, NIL, context])?;
                }
                if bits & 0x80 != 0 {
                    words(data, &[custom])?;
                    if param_custom {
                        for i in 0..count {
                            let value = self.custom(Subject::Parameter(ty, index, i))?;
                            words(data, &[value])?;
                        }
                    }
                }
                if defaults != 0 {
                    for param in params {
                        words(data, &[param.default.unwrap_or(NIL)])?;
                    }
                }
                for param in params {
                    let name = self.name(&param.name, NIL, 0)?;
                    words(data, &[param.ty, name, param.flags as u32])?;
                }
                index
            }
            (Detail::Variable { kind, value }, Subject::Variable(_, index)) => {
                let size = size_of::<VarDesc>()
                    + self.descriptor_size(member.ty)?
                    + if *kind == 2 { 24 } else { 0 };
                let size = u16::try_from(size).map_err(|_| TYPE_E_SIZETOOBIG)?;
                words(data, &[pair(*kind as u16, size), *value])?;
                if context != 0 || custom != NIL || help != NIL || member.doc.context != 0 {
                    words(data, &[member.doc.context, help, NIL, custom, context])?;
                }
                index
            }
            _ => return Err(TYPE_E_INVDATAREAD),
        };
        let size = u16::try_from(data.len() - start).map_err(|_| TYPE_E_SIZETOOBIG)?;
        set(data, start, pair(size, index as u16));
        Ok(())
    }

    fn members(&mut self, index: usize, ty: &TypeInfo) -> Hr<u32> {
        if ty.members.is_empty() {
            return Ok(NIL);
        }
        let mut records = Vec::new();
        let mut names = Vec::with_capacity(ty.members.len());
        let mut offsets = Vec::with_capacity(ty.members.len());
        let functions = ty.attr.funcs as usize;
        let mut first = HashMap::new();
        for (j, member) in ty.members.iter().enumerate() {
            let owner = if j < functions {
                Subject::Function(index, j)
            } else {
                Subject::Variable(index, j - functions)
            };
            let flags = if j < functions {
                0
            } else if ty.attr.kind == TKIND_ENUM {
                0x2000
            } else {
                0x1000
            };
            names.push(self.name(&member.doc.name, ty.href, flags)?);
            let at = records.len();
            offsets.push(at as u32);
            self.member(owner, member, &mut records)?;
            if j < functions {
                // The high word of FKCCIC links accessors that share the
                // same MEMBERID in a circular list. A single method links
                // to itself. Insert later accessors after the first one.
                let head = *first.entry(member.id).or_insert(at);
                let next = if head == at {
                    j as u16
                } else {
                    word(&records, head + 18).ok_or(TYPE_E_INVDATAREAD)?
                };
                records[head + 18..head + 20].copy_from_slice(&(j as u16).to_le_bytes());
                records[at + 18..at + 20].copy_from_slice(&next.to_le_bytes());
            }
        }
        let offset = words(&mut self.auxiliary, &[records.len() as u32])?;
        append(&mut self.auxiliary, &records)?;
        for member in &ty.members {
            words(&mut self.auxiliary, &[member.id as u32])?;
        }
        words(&mut self.auxiliary, &names)?;
        words(&mut self.auxiliary, &offsets)?;
        Ok(offset)
    }

    fn inherited(&self, ty: &TypeInfo, external: &[External]) -> Hr<u32> {
        if !matches!(ty.attr.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
            return Ok(0);
        }
        let mut next = ty.implemented.first();
        let mut levels = 0u16;
        let mut slots = 0u16;
        while let Some(&(href, _)) = next {
            if levels >= 64 {
                return Err(TYPE_E_CIRCULARTYPE);
            }
            levels += 1;
            if let Some(index) = self.lib.local_ref(href) {
                let parent = &self.lib.types[index];
                slots = slots
                    .checked_add(parent.attr.funcs)
                    .ok_or(TYPE_E_SIZETOOBIG)?;
                next = parent.implemented.first();
            } else {
                let pos = (href & !3) as usize;
                if href & 1 == 0 || pos % 12 != 0 {
                    return Err(TYPE_E_ELEMENTNOTFOUND);
                }
                let parent = external.get(pos / 12).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
                levels = levels.checked_add(parent.levels).ok_or(TYPE_E_SIZETOOBIG)?;
                let width = if parent.attr.syskind == SYS_WIN64 {
                    8
                } else {
                    4
                };
                slots = slots
                    .checked_add(parent.ty.vtable_size / width)
                    .ok_or(TYPE_E_SIZETOOBIG)?;
                break;
            }
        }
        Ok(pair(levels, slots))
    }

    fn typeinfo(&mut self, index: usize, ty: &TypeInfo, external: &[External]) -> Hr<()> {
        let attr = ty.attr;
        let kind = if attr.flags & TYPEFLAG_FDUAL != 0 {
            TKIND_DISPATCH
        } else {
            attr.kind
        };
        let alignment = attr.alignment as u32;
        let mut base = [0u32; 25];
        base[0] = kind | alignment << 6 | alignment << 11 | (index as u32) << 16;
        base[1] = self.members(index, ty)?;
        base[4] = 3;
        base[6] = pair(attr.funcs, attr.vars);
        base[11] = if attr.guid == Guid::ZERO {
            NIL
        } else {
            self.guid(attr.guid, ty.href)?
        };
        base[12] = attr.flags as u32;
        base[13] = self.name(&ty.doc.name, ty.href, 0x3800)?;
        base[14] = pair(attr.major, attr.minor);
        base[15] = self.string(&ty.doc.description)?;
        base[16] = self.context(Subject::Type(index));
        base[17] = ty.doc.context;
        base[18] = self.custom(Subject::Type(index))?;
        base[19] = pair(attr.impl_types, attr.vtable_size);
        base[20] = attr.instance_size;
        base[21] = match attr.kind {
            TKIND_COCLASS => self.implemented(index, ty)?,
            TKIND_ALIAS if ty.data == NIL => return Err(TYPE_E_INVALIDSTATE),
            TKIND_ALIAS => ty.data,
            TKIND_MODULE => self.string(&ty.dll)?,
            _ => ty.implemented.first().map_or(NIL, |(href, _)| *href),
        };
        base[22] = self.inherited(ty, external)?;
        base[24] = NIL;
        words(&mut self.segments[0], &base)?;
        Ok(())
    }

    fn finish(mut self, header: [u32; 21], help_dll: u32) -> Hr<Vec<u8>> {
        let types = self.lib.types.len();
        let directory = HEADER_SIZE + 4 * (types + usize::from(help_dll != NIL));
        let start = directory + DIRECTORY_SIZE;
        let mut output = Vec::with_capacity(start);
        words(&mut output, &header)?;
        if help_dll != NIL {
            words(&mut output, &[help_dll])?;
        }
        for ty in &self.lib.types {
            words(&mut output, &[ty.href])?;
        }
        output.resize(start, 0);
        let mut position = start;
        for index in ORDER {
            let len = self.segments[index].len();
            let offset = if len == 0 { NIL } else { position as u32 };
            let item = directory + 16 * index;
            set(&mut output, item, offset);
            set(&mut output, item + 4, len as u32);
            set(&mut output, item + 8, NIL);
            set(&mut output, item + 12, 0xf);
            position = position.checked_add(len).ok_or(TYPE_E_SIZETOOBIG)?;
            if position > MAX_IMAGE {
                return Err(TYPE_E_SIZETOOBIG);
            }
        }
        // Member data is addressed from the start of the file, unlike
        // offsets in the name, string, descriptor and custom-data segments.
        for base in self.segments[0].chunks_exact_mut(INFO_SIZE) {
            let offset = dword(base, 4).ok_or(TYPE_E_INVDATAREAD)?;
            if offset != NIL {
                set(base, 4, position as u32 + offset);
            }
        }
        for index in ORDER {
            append(&mut output, &self.segments[index])?;
        }
        append(&mut output, &self.auxiliary)?;
        Ok(output)
    }
}

pub(super) fn serialize(lib: &Library, external: &[External]) -> Hr<Vec<u8>> {
    let mut writer = Writer {
        lib,
        segments: std::array::from_fn(|_| Vec::new()),
        auxiliary: Vec::new(),
        names: HashMap::new(),
        strings: HashMap::new(),
        guids: HashMap::new(),
        name_size: 0,
    };
    writer.segments[4] = vec![0xff; 0x80];
    writer.segments[6] = vec![0xff; 0x200];
    writer.segments[9].clone_from(&lib.descriptors);
    writer.segments[10].clone_from(&lib.arrays);
    writer.segments[11].clone_from(&lib.values);
    let attr = lib.attr;
    let mut header = [0u32; 21];
    header[0] = 0x5446_534d;
    header[1] = 0x0001_0002;
    header[2] = if attr.guid == Guid::ZERO {
        NIL
    } else {
        writer.guid(attr.guid, NIL - 1)?
    };
    header[3] = if attr.lcid == 0 { 0x409 } else { attr.lcid };
    header[4] = attr.lcid;
    header[5] = 0x40 | attr.syskind;
    if lib.help_file.is_some() {
        header[5] |= 0x10;
    }
    let help_dll = writer.string(&lib.metadata.help_dll)?;
    if help_dll != NIL {
        header[5] |= 0x100;
    }
    header[6] = pair(attr.major, attr.minor);
    header[7] = attr.flags as u32;
    header[8] = lib.types.len() as u32;
    header[9] = writer.string(&lib.doc.description)?;
    header[10] = writer.context(Subject::Library);
    header[11] = lib.doc.context;
    // Type names must retain their HREFTYPE if the same name later appears
    // in a parameter list or a member of another type.
    for ty in &lib.types {
        writer.name(&ty.doc.name, ty.href, 0x3800)?;
        if ty.attr.guid != Guid::ZERO {
            writer.guid(ty.attr.guid, ty.href)?;
        }
    }
    header[14] = writer.name(&lib.doc.name, NIL, 0)?;
    header[15] = writer.string(&lib.help_file)?;
    header[16] = writer.custom(Subject::Library)?;
    header[17] = 0x20;
    header[18] = 0x80;
    header[19] = lib.dispatch_ref;
    header[20] = external.len() as u32;
    writer.imported(external)?;
    for (index, ty) in lib.types.iter().enumerate() {
        writer.typeinfo(index, ty, external)?;
    }
    header[12] = writer.names.len() as u32;
    header[13] = writer.name_size;
    writer.finish(header, help_dll)
}

pub(super) fn save(path: &str, bytes: &[u8]) -> Hr<()> {
    if path.is_empty() || crate::path::device_name(path).is_some() {
        return Err(TYPE_E_IOERROR);
    }
    unsafe {
        let file = file::CreateFileW(
            to_wide_z(path).as_ptr(),
            0x4000_0000,
            0,
            null_mut(),
            2,
            file::FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if file == INVALID_HANDLE_VALUE {
            return Err(TYPE_E_IOERROR);
        }
        let mut written = 0usize;
        while written < bytes.len() {
            let mut n = 0;
            let chunk = &bytes[written..];
            let ok = file::WriteFile(
                file,
                chunk.as_ptr().cast(),
                chunk.len() as u32,
                &mut n,
                null_mut(),
            );
            if ok == 0 || n == 0 || n as usize > chunk.len() {
                break;
            }
            written += n as usize;
        }
        let flushed = written == bytes.len() && file::FlushFileBuffers(file) != 0;
        let closed = crate::kernel32::threads::CloseHandle(file) != 0;
        if flushed && closed {
            Ok(())
        } else {
            Err(TYPE_E_IOERROR)
        }
    }
}
