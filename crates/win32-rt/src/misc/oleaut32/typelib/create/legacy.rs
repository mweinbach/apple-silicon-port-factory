//! Original ICreateTypeLib format. All on-disk offsets and target-dependent
//! sizes are validated before opening the destination file.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.{c,h} and tools/widl/write_sltg.c.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers,
//! 2015, 2016 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::sltg::{NAME_HEADER, NONE, PREFIX, SIGNATURE, TYPE_HEADER, TYPE_TAIL};
use super::write::{append, encoded};
use super::*;

fn unsupported<T>(what: &str) -> Hr<T> {
    // Report a format limitation before any output handle is opened.
    log::warn!("ICreateTypeLib::SaveAllChanges cannot represent {what} in SLTG");
    Err(TYPE_E_UNSUPFORMAT)
}

fn offset(value: usize) -> Hr<u16> {
    if value >= NONE as usize {
        return Err(TYPE_E_SIZETOOBIG);
    }
    Ok(value as u16)
}

fn put(buf: &mut [u8], pos: usize, value: u16) {
    buf[pos..pos + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(buf: &mut [u8], pos: usize, value: u32) {
    buf[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
}

fn words(buf: &mut Vec<u8>, words: &[u16]) {
    buf.extend(words.iter().flat_map(|w| w.to_le_bytes()));
}

fn sized(buf: &mut Vec<u8>, data: Option<&[u8]>) -> Hr<()> {
    if let Some(data) = data {
        words(buf, &[offset(data.len())?]);
        buf.extend(data);
    } else {
        words(buf, &[NONE]);
    }
    Ok(())
}

fn label(buf: &mut Vec<u8>, value: &Text) -> Hr<()> {
    sized(buf, value.as_deref().map(encoded).transpose()?.as_deref())
}

// Use whole descriptions as leaves in a balanced SLTG dictionary. This
// preserves punctuation and spacing exactly without a language tokenizer.
struct Dictionary {
    table: Vec<u8>,
    max_len: u16,
    codes: HashMap<Arc<str>, Vec<u8>>,
}

impl Dictionary {
    fn new(lib: &Library) -> Hr<Self> {
        let mut result = Self {
            table: Vec::new(),
            max_len: 0,
            codes: HashMap::new(),
        };
        let mut labels = Vec::new();
        let mut leaves = Vec::new();
        let mut length = 0usize;
        for ty in &lib.types {
            for doc in std::iter::once(&ty.doc).chain(ty.members.iter().map(|m| &m.doc)) {
                let Some(name) = &doc.description else {
                    continue;
                };
                if result.codes.contains_key(name) {
                    continue;
                }
                if name.is_empty() || name.contains('\0') {
                    return unsupported("empty or embedded-NUL documentation");
                }
                let data = encoded(name)?;
                length += data.len() + 5;
                if length + 2 >= NONE as usize {
                    return Err(TYPE_E_SIZETOOBIG);
                }
                result.max_len = result.max_len.max(offset(data.len() + 1)?);
                labels.push(name.clone());
                result.codes.insert(name.clone(), Vec::new());
                leaves.push(data);
            }
        }
        if leaves.is_empty() {
            return Ok(result);
        }
        leaves.push(Vec::new()); // end-of-string marker
        let mut paths = Vec::new();
        Self::tree(&mut result.table, &leaves, &mut paths, 0, 0)?;
        let (end, width) = paths.pop().ok_or(TYPE_E_INVDATAREAD)?;
        for (label, (bits, size)) in labels.into_iter().zip(paths) {
            let count = size + width;
            if count > 32 {
                return Err(TYPE_E_SIZETOOBIG);
            }
            let code = (((bits << width) | end) << (32 - count)).to_be_bytes();
            result
                .codes
                .insert(label, code[..count.div_ceil(8)].to_vec());
        }
        Ok(result)
    }

    fn tree(
        table: &mut Vec<u8>,
        leaves: &[Vec<u8>],
        paths: &mut Vec<(u32, usize)>,
        prefix: u32,
        width: usize,
    ) -> Hr<()> {
        if leaves.len() == 1 {
            table.push(0);
            table.extend(&leaves[0]);
            table.push(0);
            paths.push((prefix, width));
        } else {
            let at = table.len();
            table.extend([0x80, 0, 0]);
            let (one, zero) = leaves.split_at(leaves.len() / 2);
            Self::tree(table, one, paths, prefix * 2 + 1, width + 1)?;
            let target = offset(table.len())?;
            table[at + 1..at + 3].copy_from_slice(&target.to_be_bytes());
            Self::tree(table, zero, paths, prefix * 2, width + 1)?;
        }
        Ok(())
    }

    fn code(&self, doc: &Documentation) -> Hr<&[u8]> {
        match &doc.description {
            None => Ok(&[]),
            Some(text) => self
                .codes
                .get(text)
                .map(Vec::as_slice)
                .ok_or(TYPE_E_INVDATAREAD),
        }
    }
}

struct Writer<'a> {
    lib: &'a Library,
    external: &'a [External],
    names: Vec<u8>,
    offsets: HashMap<Arc<str>, u16>,
    help: Dictionary,
}

impl Writer<'_> {
    fn name(&mut self, label: &Text) -> Hr<u16> {
        let Some(label) = label else {
            return Ok(NONE);
        };
        if let Some(at) = self.offsets.get(label) {
            return Ok(*at);
        }
        let at = offset(self.names.len())?;
        let value = encoded(label)?;
        if value.contains(&0) || value.is_empty() {
            return Err(TYPE_E_INVALIDSTATE);
        }
        let end = self.names.len() + 8 + value.len() + 1;
        let boundary = end.next_multiple_of(32);
        let size = if boundary - end < 4 {
            boundary
        } else {
            end.next_multiple_of(2)
        };
        offset(size)?;
        self.names.extend([0xff; 8]);
        self.names.extend(value);
        self.names.resize(size, 0);
        self.offsets.insert(label.clone(), at);
        Ok(at)
    }

    fn library(&mut self) -> Hr<Vec<u8>> {
        let mut dir = Vec::new();
        let attr = self.lib.attr;
        let name = self.name(&self.lib.doc.name)?;
        words(&mut dir, &[0x51cc, 3, name, NONE]);
        label(&mut dir, &self.lib.doc.description)?;
        label(&mut dir, &self.lib.help_file)?;
        dir.extend(self.lib.doc.context.to_le_bytes());
        words(
            &mut dir,
            &[
                attr.syskind as u16,
                u16::try_from(attr.lcid).map_err(|_| TYPE_E_SIZETOOBIG)?,
                0,
                0,
                attr.flags & !8,
                attr.major,
                attr.minor,
            ],
        );
        dir.extend(attr.guid.to_bytes());
        dir.extend([0xff; 0x40]);
        words(&mut dir, &[offset(self.lib.types.len())?]);
        Ok(dir)
    }

    fn type_entry(
        &mut self,
        dir: &mut Vec<u8>,
        ty: &TypeInfo,
        index: &[u8],
        other: &[u8],
    ) -> Hr<()> {
        sized(dir, Some(index))?;
        sized(dir, Some(other))?;
        let name = self.name(&ty.doc.name)?;
        let help = self.help.code(&ty.doc)?;
        words(dir, &[NONE, name, offset(help.len())?]);
        dir.extend(help);
        words(dir, &[NONE]);
        dir.extend(ty.doc.context.to_le_bytes());
        words(dir, &[NONE]);
        dir.extend(ty.attr.guid.to_bytes());
        words(dir, &[ty.attr.kind as u16]);
        Ok(())
    }

    fn finish(self, dir: &mut Vec<u8>) -> Hr<()> {
        let start = dir.len() + 10 + self.help.table.len();
        dir.extend((start as u32).to_le_bytes());
        words(dir, &[self.help.max_len]);
        dir.extend((self.help.table.len() as u32).to_le_bytes());
        dir.extend(self.help.table);
        words(dir, &[NONE, 1, 2, 0xff00, NONE, NONE]);
        dir.resize(start + NAME_HEADER - 4, 0xff);
        dir.extend((self.names.len() as u32).to_le_bytes());
        dir.extend(self.names);
        words(dir, &[0xff01, 0x01ff, 0, 0]);
        Ok(())
    }

    fn reference(&mut self, href: u32) -> Hr<String> {
        if let Some(index) = self.lib.local_ref(href) {
            return Ok(format!("*\\Rffff*#{index:x}"));
        }
        let at = (href & !3) as usize;
        if href & 1 == 0 || at % 12 != 0 {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let item = self.external.get(at / 12).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
        let attr = item.attr;
        let label = format!(
            "*\\G{:?}#{}.{}#{:x}#{}#",
            attr.guid.to_win_guid(),
            attr.major,
            attr.minor,
            attr.lcid,
            item.name
        );
        let name = self.name(&Some(label.into()))?;
        Ok(format!("*\\R{name:x}*#{:x}", item.index))
    }
}

#[derive(Default)]
struct Members {
    bytes: Vec<u8>,
    refs: Vec<String>,
    mapping: HashMap<u32, u16>,
}

impl Members {
    fn reference(&mut self, writer: &mut Writer<'_>, href: u32) -> Hr<u16> {
        if let Some(id) = self.mapping.get(&href) {
            return Ok(*id);
        }
        let id = offset(self.refs.len())?;
        self.refs.push(writer.reference(href)?);
        self.mapping.insert(href, id);
        Ok(id)
    }

    fn references(&self) -> Hr<Vec<u8>> {
        if self.refs.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = vec![0xdf, 0];
        out.resize(0x44, 0xff);
        out.extend(((self.refs.len() * 8) as u32).to_le_bytes());
        out.resize(0x48 + self.refs.len() * 8, 0xff);
        out.extend([0xff, 0xff, 1, 0, 0, 0, 0]);
        for label in &self.refs {
            sized(&mut out, Some(label.as_bytes()))?;
        }
        out.push(0xdf);
        Ok(out)
    }

    fn implementations(&mut self, writer: &mut Writer<'_>, ty: &TypeInfo) -> Hr<()> {
        for (i, &(href, flags)) in ty.implemented.iter().enumerate() {
            let id = self.reference(writer, href)?;
            let next = if i + 1 == ty.implemented.len() {
                NONE
            } else {
                offset(self.bytes.len() + 22)?
            };
            let flags = u8::try_from(flags).map_err(|_| TYPE_E_TYPEMISMATCH)?;
            words(
                &mut self.bytes,
                &[
                    0x4a,
                    next,
                    NONE,
                    0x8000 | flags as u16,
                    0x12,
                    id,
                    0x4001,
                    0xfffe,
                    NONE,
                    0x1d,
                    offset(i * 4)?,
                ],
            );
        }
        Ok(())
    }

    fn help(&mut self, writer: &Writer<'_>, doc: &Documentation, pos: usize) -> Hr<()> {
        let context = if doc.context == 0 {
            0xfffe
        } else if doc.context < 0xfffe {
            doc.context as u16
        } else {
            return Err(TYPE_E_SIZETOOBIG);
        };
        put(&mut self.bytes, pos, context);
        let help = writer.help.code(doc)?;
        let at = if help.is_empty() {
            NONE
        } else {
            offset(self.bytes.len())?
        };
        put(&mut self.bytes, pos + 2, at);
        self.bytes.extend(help);
        Ok(())
    }

    fn type_code(lib: &Library, code: u32) -> Hr<(u16, u32)> {
        if code & 0x8000_0000 != 0 {
            return Ok((code as u16, 0));
        }
        let bytes = &lib.descriptors;
        Ok((
            word(bytes, code as usize).ok_or(TYPE_E_INVDATAREAD)?,
            dword(bytes, code as usize + 4).ok_or(TYPE_E_INVDATAREAD)?,
        ))
    }

    fn element_width(writer: &Writer<'_>, code: u32) -> Hr<u32> {
        let (vt, payload) = Self::type_code(writer.lib, code)?;
        match vt {
            16 | 17 => Ok(1),
            2 | 11 | 18 => Ok(2),
            3 | 4 | 8 | 9 | 10 | 13 | 19 | 22 | 23 | 25 | 26 | 30 | 31 | 37 | 38 => Ok(4),
            5..=7 | 20 | 21 => Ok(8),
            12 | 14 => Ok(16),
            29 => {
                if let Some(i) = writer.lib.local_ref(payload) {
                    return Ok(writer.lib.types[i].attr.instance_size);
                }
                let reference = writer
                    .external
                    .get((payload & !3) as usize / 12)
                    .ok_or(TYPE_E_ELEMENTNOTFOUND)?;
                Ok(reference.ty.instance_size)
            }
            _ => unsupported("array element type"),
        }
    }

    // Compound types are emitted out of line. Their word offsets are always
    // relative to the beginning of the member data, including implementation
    // entries. An embedded SAFEARRAY header precedes a fixed-size array.
    fn descriptor(&mut self, writer: &mut Writer<'_>, code: u32, flags: u16) -> Hr<(u16, bool)> {
        let mut description = Vec::new();
        self.encode(writer, code, flags, 0, &mut description)?;
        if description.len() == 2 {
            Ok((word(&description, 0).ok_or(TYPE_E_INVDATAREAD)?, true))
        } else {
            let pos = offset(self.bytes.len())?;
            self.bytes.extend(description);
            Ok((pos, false))
        }
    }

    fn encode(
        &mut self,
        writer: &mut Writer<'_>,
        code: u32,
        flags: u16,
        depth: u32,
        out: &mut Vec<u8>,
    ) -> Hr<()> {
        if depth > 32 {
            return Err(TYPE_E_CIRCULARTYPE);
        }
        let (vt, data) = Self::type_code(writer.lib, code)?;
        match vt {
            26 => {
                let (child, _) = Self::type_code(writer.lib, data)?;
                if matches!(child, 26 | 28) {
                    words(out, &[vt | flags | 0x0400]);
                    self.encode(writer, data, 0, depth + 1, out)
                } else {
                    self.encode(writer, data, flags | 0x0e00, depth + 1, out)
                }
            }
            28 => {
                let array = writer
                    .lib
                    .arrays
                    .get(data as usize..)
                    .ok_or(TYPE_E_INVDATAREAD)?;
                let child = dword(array, 0).ok_or(TYPE_E_INVDATAREAD)?;
                let dims = word(array, 4).ok_or(TYPE_E_INVDATAREAD)?;
                let bounds = slice(array, 8, dims as usize * 8).ok_or(TYPE_E_INVDATAREAD)?;
                let width = Self::element_width(writer, child)?;
                let pos = offset(self.bytes.len())?;
                words(&mut self.bytes, &[dims, 4]);
                self.bytes.extend(width.to_le_bytes());
                self.bytes.extend([0; 8]);
                self.bytes.extend(bounds);
                words(out, &[vt | flags, pos]);
                self.encode(writer, child, 0, depth + 1, out)
            }
            29 => {
                let id = self
                    .reference(writer, data)?
                    .checked_mul(4)
                    .ok_or(TYPE_E_SIZETOOBIG)?;
                words(out, &[vt | flags, id]);
                Ok(())
            }
            0..=14 | 16..=25 | 30 | 31 | 36..=38 => {
                words(out, &[vt | flags]);
                Ok(())
            }
            _ => unsupported("descriptor VARTYPE"),
        }
    }

    fn constant(&mut self, lib: &Library, code: u32, ty: u32) -> Hr<u16> {
        let pos = offset(self.bytes.len())?;
        let (vt, _) = Self::type_code(lib, ty)?;
        let (tag, bits, extra) = if code & 0x8000_0000 != 0 {
            (((code >> 26) & 31) as u16, code & 0x03ff_ffff, &[][..])
        } else {
            let raw = lib.values.get(code as usize..).ok_or(TYPE_E_INVDATAREAD)?;
            (
                word(raw, 0).ok_or(TYPE_E_INVDATAREAD)?,
                dword(raw, 2).ok_or(TYPE_E_INVDATAREAD)?,
                raw.get(6..).ok_or(TYPE_E_INVDATAREAD)?,
            )
        };
        match (vt, tag) {
            (2 | 3 | 18 | 19 | 22 | 23, 2 | 3 | 18 | 19 | 22 | 23) => {
                let value = if tag == 2 {
                    bits as i16 as i32 as u32
                } else {
                    bits
                };
                self.bytes.extend(value.to_le_bytes());
            }
            (8 | 30 | 31, 8) => {
                if bits == u32::MAX {
                    sized(&mut self.bytes, None)?;
                } else {
                    let value = extra.get(..bits as usize).ok_or(TYPE_E_INVDATAREAD)?;
                    sized(&mut self.bytes, Some(value))?;
                }
            }
            _ => return unsupported("constant VARTYPE"),
        }
        Ok(pos)
    }

    fn variable(&mut self, writer: &mut Writer<'_>, member: &Member) -> Hr<()> {
        let Detail::Variable { kind, value } = member.detail else {
            return Err(TYPE_E_INVDATAREAD);
        };
        let at = self.bytes.len();
        self.bytes.resize(at + 20, 0);
        let name = writer.name(&member.doc.name)?;
        let (ty, inline) = self.descriptor(writer, member.ty, 0)?;
        let (var, value) = match kind {
            0 => (0, offset(value as usize)?),
            2 => (0x10, self.constant(writer.lib, value, member.ty)?),
            3 => (0x40, 0),
            _ => return unsupported("variable kind"),
        };
        self.bytes[at] = 0x2a;
        self.bytes[at + 1] = var | if inline { 2 } else { 0 };
        put(&mut self.bytes, at + 4, name);
        put(&mut self.bytes, at + 6, value);
        put(&mut self.bytes, at + 8, ty);
        put32(&mut self.bytes, at + 10, member.id as u32);
        put(&mut self.bytes, at + 18, member.flags);
        self.help(writer, &member.doc, at + 14)
    }

    fn function(&mut self, writer: &mut Writer<'_>, member: &Member) -> Hr<()> {
        let Detail::Function {
            kind,
            invoke,
            convention,
            vtable_offset,
            optional,
            params,
            entry,
            ordinal,
        } = &member.detail
        else {
            return Err(TYPE_E_INVDATAREAD);
        };
        let magic = match kind {
            1 => 0x6c,
            3 => 0xab,
            4 => 0xeb,
            _ => return unsupported("function kind"),
        };
        if entry.is_some() || *ordinal != NONE {
            return unsupported("DLL entry point");
        }
        if *optional < 0 || *convention > 7 || params.len() > 31 {
            return unsupported("function signature");
        }
        let at = self.bytes.len();
        self.bytes.resize(at + 24, 0);
        let name = writer.name(&member.doc.name)?;
        let (ret, inline) = self.descriptor(writer, member.ty, 0)?;
        let args = self.bytes.len();
        let args_off = if params.is_empty() {
            NONE
        } else {
            offset(args)?
        };
        self.bytes[at] = magic;
        self.bytes[at + 1] = (*invoke as u8) << 4 | 2;
        put(&mut self.bytes, at + 4, name);
        put32(&mut self.bytes, at + 6, member.id as u32);
        put(&mut self.bytes, at + 14, args_off);
        self.bytes[at + 16] = (params.len() as u8) << 3 | (*convention as u8);
        self.bytes[at + 17] = (*optional as u8) << 1 | if inline { 0x80 } else { 0 };
        put(&mut self.bytes, at + 18, ret);
        put(&mut self.bytes, at + 20, *vtable_offset);
        put(&mut self.bytes, at + 22, member.flags);
        self.bytes.resize(args + params.len() * 4, 0);
        for (i, param) in params.iter().enumerate() {
            if param.default.is_some()
                || param.flags & !0x1f != 0
                || (param.flags & 0x10 != 0 && params.len() - i > *optional as usize)
            {
                return unsupported("parameter flags or default");
            }
            let mut flags = match param.flags & 3 {
                1 => 0,
                2 => 0x4000,
                3 => 0x8000,
                _ => 0xc000,
            };
            if param.flags & 4 != 0 {
                flags |= 0x2000;
            }
            if param.flags & 8 != 0 {
                flags |= 0x80;
            }
            let name = writer.name(&param.name)? & !1;
            let (ty, inline) = self.descriptor(writer, param.ty, flags)?;
            put(&mut self.bytes, args + i * 4, name | u16::from(inline));
            put(&mut self.bytes, args + i * 4 + 2, ty);
        }
        self.help(writer, &member.doc, at + 10)
    }

    fn type_block(mut self, writer: &mut Writer<'_>, ty: &TypeInfo) -> Hr<Vec<u8>> {
        let attr = ty.attr;
        if attr.flags > 0x1fff || ty.dll.is_some() {
            return unsupported("type flags or module DLL");
        }
        if attr.funcs as usize + attr.vars as usize != ty.members.len()
            || attr.impl_types as usize != ty.implemented.len()
        {
            return Err(TYPE_E_INVALIDSTATE);
        }
        let mut tail = [0xff; TYPE_TAIL];
        put(&mut tail, 0, attr.funcs);
        put(&mut tail, 2, attr.vars);
        put(&mut tail, 4, attr.impl_types);
        put(&mut tail, 6, 0);
        tail[0x18..0x20].fill(0);
        if attr.impl_types > 0 {
            self.implementations(writer, ty)?;
            put(&mut tail, 12, 0);
            put(&mut tail, 18, offset(self.bytes.len())?);
        }
        if attr.kind == TKIND_ALIAS {
            if ty.data == u32::MAX {
                return Err(TYPE_E_INVALIDSTATE);
            }
            let (value, inline) = self.descriptor(writer, ty.data, 0)?;
            put(&mut tail, 0x14, value);
            put(&mut tail, 0x1c, u16::from(inline));
        }
        let (functions, variables) = ty.members.split_at(attr.funcs as usize);
        for (is_func, group, pos) in [(true, functions, 8), (false, variables, 10)] {
            if group.is_empty() {
                continue;
            }
            let start = self.bytes.len();
            put(&mut tail, pos, offset(start)?);
            for (i, member) in group.iter().enumerate() {
                let at = self.bytes.len();
                if is_func {
                    self.function(writer, member)?;
                } else {
                    self.variable(writer, member)?;
                }
                let next = if i + 1 == group.len() {
                    NONE
                } else {
                    offset(self.bytes.len())?
                };
                put(&mut self.bytes, at + 2, next);
            }
            put(&mut tail, pos + 6, offset(self.bytes.len() - start)?);
        }
        put(
            &mut tail,
            0x20,
            u16::try_from(attr.instance_size).map_err(|_| TYPE_E_SIZETOOBIG)?,
        );
        put(&mut tail, 0x22, attr.alignment);
        if matches!(attr.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
            put32(&mut tail, 0x24, 0);
        }
        put(&mut tail, 0x28, attr.vtable_size);
        put(&mut tail, 0x32, 0);
        put(&mut tail, 0x34, offset(self.bytes.len())?);
        let refs = self.references()?;
        let mut block = vec![0xff; TYPE_HEADER];
        put(&mut block, 0, 0x0501);
        if !refs.is_empty() {
            put32(&mut block, 2, TYPE_HEADER as u32);
        }
        put32(&mut block, 10, (TYPE_HEADER + refs.len()) as u32);
        put(&mut block, 18, attr.major);
        put(&mut block, 20, attr.minor);
        put32(&mut block, 22, 0xfffe_0000);
        put(&mut block, 26, (attr.flags << 3) | 2);
        block[28] = 2;
        block[29] = attr.kind as u8;
        put32(&mut block, 30, 0);
        block.extend(refs);
        block.extend([1, 0, 0xff, 0xff, 1]);
        block.extend((self.bytes.len() as u32).to_le_bytes());
        block.extend(self.bytes);
        block.extend(tail);
        Ok(block)
    }
}

// Each stream label occupies exactly eleven bytes, including its terminator.
fn index_name(mut n: usize) -> [u8; 10] {
    let mut name = [b'A'; 10];
    for letter in &mut name {
        *letter += (n % 26) as u8;
        n /= 26;
    }
    name
}

pub(super) fn serialize(lib: &Library, external: &[External]) -> Hr<Vec<u8>> {
    if lib.attr.syskind != SYS_WIN32 {
        return unsupported("target platform");
    }
    if !lib.metadata.help_context.is_empty()
        || !lib.metadata.custom.is_empty()
        || lib.metadata.help_dll.is_some()
    {
        return unsupported("extended metadata");
    }
    let count = lib.types.len();
    let index_size = offset(PREFIX.len() + 11 * count)?;
    let mut writer = Writer {
        lib,
        external,
        names: Vec::new(),
        offsets: HashMap::new(),
        help: Dictionary::new(lib)?,
    };
    let mut directory = writer.library()?;
    let mut file = b"SLTG".to_vec();
    words(&mut file, &[offset(count + 2)?, 9, index_size, 1]);
    file.extend(SIGNATURE.to_bytes());
    words(&mut file, &[0x44, 0, 0, NONE]);
    let table = file.len();
    file.resize(table + (count + 1) * 8, 0);
    file.extend(PREFIX);
    for i in 0..count {
        file.extend(index_name(1 + i * 2));
        file.push(0);
    }
    file.extend([0; 9]);
    for (i, ty) in lib.types.iter().enumerate() {
        writer.type_entry(
            &mut directory,
            ty,
            &index_name(1 + i * 2),
            &index_name(2 + i * 2),
        )?;
        let data = Members::default().type_block(&mut writer, ty)?;
        let entry = table + i * 8;
        put32(&mut file, entry, data.len() as u32);
        put(&mut file, entry + 4, offset(PREFIX.len() + i * 11)?);
        put(&mut file, entry + 6, offset(i + 2)?);
        append(&mut file, &data)?;
    }
    writer.finish(&mut directory)?;
    let last = table + count * 8;
    put32(&mut file, last, directory.len() as u32);
    put(&mut file, last + 4, 9);
    append(&mut file, &directory)?;
    // SLTG's trailing TYPELIB stream metadata follows the final block.
    let mut footer = Vec::new();
    words(&mut footer, &[1, 0xfffe, 0x0a03, 0, NONE, NONE]);
    footer.extend(SIGNATURE.to_bytes());
    footer.extend(8u32.to_le_bytes());
    footer.extend(*b"TYPELIB\0");
    words(&mut footer, &[NONE, NONE, 0x0200, 0, 0, 0]);
    footer.extend(0x71b2_39f4u32.to_le_bytes());
    footer.extend([0; 12]);
    append(&mut file, &footer)?;
    Ok(file)
}
