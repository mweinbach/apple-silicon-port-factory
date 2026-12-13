//! Offline CodeView type queries over the validated PDB's TPI stream.
//! Adapted from Wine 12.0-rc2 dlls/dbghelp/{pdb.c,type.c} and
//! include/{wine/mscvpdb.h,cvconst.h,dbghelp.h}. Copyright 1996-1997
//! Eric Youngdale, 1999-2000 Ulrich Weigand, 2004-2009 Eric Pouech and
//! 2004-2025 Eric Pouech for CodeWeavers. LGPL-2.1-or-later.
//!
//! Only MSF 7 with modern 32-bit type indices is supported. TPI records
//! remain in one owned byte buffer and are addressed by their PDB indices.
//! Global S_UDT aliases and children receive separate module-local IDs.

use super::{
    matching,
    paths_local::Unit,
    read_le_u16, read_le_u32,
    source_lines::{module_match, with_session},
    symbols::insensitive,
    MsfFile, PdbLineCache,
};
use crate::kernel32::memory::inaccessible;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use std::sync::Arc;

pub(super) struct TypeTable {
    bytes: Vec<u8>,
    first: u32,
    offsets: Vec<u32>,
    names: std::sync::OnceLock<Vec<DWORD>>,
    aliases: Vec<(String, DWORD)>,
    children: std::sync::Mutex<ChildIndex>,
}

pub(super) fn parse_tpi(msf: &MsfFile<'_>) -> Option<TypeTable> {
    // Stream 2 is TPI. Bound a possibly repeated block list before reading.
    let size = msf.streams.get(2)?.0;
    if !(56..=msf.data.len()).contains(&size) {
        return None;
    }
    TypeTable::parse(msf.read_stream(2)?)
}

impl TypeTable {
    fn framed(bytes: Vec<u8>) -> Option<Self> {
        let version = read_le_u32(&bytes, 0)?;
        let start = read_le_u32(&bytes, 4)?;
        let first = read_le_u32(&bytes, 8)?;
        let limit = read_le_u32(&bytes, 12)?;
        let length = read_le_u32(&bytes, 16)?;
        let count = limit.checked_sub(first)?;
        let end = start.checked_add(length)?;
        if version < 19960000
            || start < 56
            || first < 0x1000
            || limit > 0x8000_0000
            || count == 0
            || count > length / 4
            || end as usize > bytes.len()
        {
            return None;
        }
        let mut offsets = Vec::new();
        offsets.try_reserve_exact(count as usize + 1).ok()?;
        let mut at = start;
        for _ in 0..count {
            // RecordLen excludes its own WORD, and includes the leaf kind.
            let size = u32::from(read_le_u16(&bytes, at as usize)?);
            if size < 2 || size.checked_add(2)? % 4 != 0 {
                return None;
            }
            offsets.push(at);
            at = at.checked_add(size + 2)?;
            if at > end {
                return None;
            }
        }
        if at != end {
            return None;
        }
        offsets.push(end);
        Some(Self {
            bytes,
            first,
            offsets,
            names: Default::default(),
            aliases: Vec::new(),
            children: Default::default(),
        })
    }

    fn parse(bytes: Vec<u8>) -> Option<Self> {
        let table = Self::framed(bytes)?;
        // Framed records alone do not establish that type queries work.
        // A type-server-only stream or an unsupported leaf must not cause
        // IMAGEHLP_MODULE64::TypeInfo to be advertised on its own.
        let supported = (table.first..table.limit()).any(|id| {
            let Some((leaf, data)) = table.record(id) else {
                return false;
            };
            match table.decode(id, leaf, data) {
                Some(View::Named(d)) => d.properties & PROP_FWDREF == 0,
                Some(_) => true,
                None => false,
            }
        });
        supported.then_some(table)
    }
}

// IPI and TPI share a record format but have separate index spaces.
// The wrapper exposes only named function IDs, never TPI queries on IPI.
pub(super) struct IdTable(TypeTable);

impl IdTable {
    pub(super) fn parse(msf: &MsfFile<'_>) -> Option<Self> {
        let size = msf.streams.get(4)?.0;
        if !(56..=msf.data.len()).contains(&size) {
            return None;
        }
        Some(Self(TypeTable::framed(msf.read_stream(4)?)?))
    }

    // LF_STRING_ID stores a suffix. Its optional LF_SUBSTR_LIST prefixes
    // must be expanded in order before appending that suffix. Operate on
    // bytes until the final string because a fragment may split UTF-8.
    fn scope(&self, root: DWORD) -> Option<String> {
        const LF_SUBSTR_LIST: u16 = 0x1604;
        const LF_STRING_ID: u16 = 0x1605;
        struct Fragment<'a> {
            id: DWORD,
            parts: Cursor<'a>,
            suffix: &'a [u8],
        }
        let fragment = |id| {
            let (LF_STRING_ID, mut text) = self.0.record(id)? else {
                return None;
            };
            let prefix = text.dword()?;
            let suffix = text.string_bytes()?;
            let parts = if prefix == 0 {
                Cursor(&[])
            } else {
                let (LF_SUBSTR_LIST, mut parts) = self.0.record(prefix)? else {
                    return None;
                };
                if parts.dword()? as usize != parts.0.len() / 4 {
                    return None;
                }
                parts
            };
            Some(Fragment { id, parts, suffix })
        };
        let first = fragment(root)?;
        if first.parts.0.is_empty() {
            return Some(std::str::from_utf8(first.suffix).ok()?.to_owned());
        }

        // Shared children are valid. Reject cycles along the current path
        // and bound total work even for a DAG expanding to empty strings.
        let mut stack = vec![first];
        let mut active = std::collections::HashSet::from([root]);
        let mut remaining = DEFAULT_MAX_STR_LEN;
        let mut out = Vec::new();
        while let Some(part) = stack.last_mut() {
            if !part.parts.0.is_empty() {
                let id = part.parts.dword()?;
                remaining = remaining.checked_sub(1)?;
                if stack.len() >= DEFAULT_MAX_STR_LEN / std::mem::size_of::<Fragment>() {
                    return None;
                }
                active.try_reserve(1).ok()?;
                if !active.insert(id) {
                    return None;
                }
                stack.try_reserve(1).ok()?;
                stack.push(fragment(id)?);
            } else {
                let part = stack.pop()?;
                active.remove(&part.id);
                if part.suffix.len() > DEFAULT_MAX_STR_LEN - out.len() {
                    return None;
                }
                out.try_reserve(part.suffix.len()).ok()?;
                out.extend_from_slice(part.suffix);
            }
        }
        String::from_utf8(out).ok()
    }

    const LF_FUNC_ID: u16 = 0x1601;
    const LF_MFUNC_ID: u16 = 0x1602;

    fn function_record(&self, id: DWORD) -> Option<(u16, DWORD, DWORD, &str)> {
        let (kind, mut body) = self.0.record(id)?;
        let parent = body.dword()?;
        let signature = body.dword()?;
        let name = body.string()?;
        if name.is_empty() {
            return None;
        }
        Some((kind, parent, signature, name))
    }

    // S_PROCREF may point to an IPI function ID. The indexed symbol
    // reader verifies and caches the TPI signature separately. Only
    // borrow unqualified names here, without expanding a string DAG.
    pub(super) fn direct_function(&self, id: DWORD) -> Option<(DWORD, &str)> {
        let (Self::LF_FUNC_ID, 0, signature, name) = self.function_record(id)? else {
            return None;
        };
        Some((signature, name))
    }

    pub(super) fn function(&self, types: &TypeTable, id: DWORD) -> Option<(DWORD, String)> {
        let (kind, parent, signature, name) = self.function_record(id)?;
        let View::Function(sig) = types.direct(signature).ok()? else {
            return None;
        };
        types.arguments(sig).ok()?;
        let mut qualified = match kind {
            Self::LF_MFUNC_ID => {
                if types.resolve(sig.class?)? != types.resolve(parent)? {
                    return None;
                }
                let View::Named(class) = types.direct(parent).ok()? else {
                    return None;
                };
                class.name.to_owned()
            }
            Self::LF_FUNC_ID if parent == 0 => String::new(),
            Self::LF_FUNC_ID => self.scope(parent)?,
            _ => return None,
        };
        qualified.try_reserve(2 + name.len()).ok()?;
        if !qualified.is_empty() {
            qualified.push_str("::");
        }
        qualified.push_str(name);
        Some((signature, qualified))
    }
}

type Result<T> = std::result::Result<T, DWORD>;

const LF_CLASS: u16 = 0x1504;
const LF_STRUCTURE: u16 = 0x1505;
const LF_UNION: u16 = 0x1506;
const LF_ENUM: u16 = 0x1507;
const LF_ALIAS: u16 = 0x150a;
const LF_INTERFACE: u16 = 0x1519;
const PROP_FWDREF: u16 = 0x0080;
const PROP_UNIQUE_NAME: u16 = 0x0200;
const TAG_UDT: DWORD = 11;
const TAG_ENUM: DWORD = 12;
const TAG_TYPEDEF: DWORD = 17;
const SYMBOL_INFO_SIZE: usize = 88;
const SYMBOL_NAME: usize = 84;
const ERROR_ARITHMETIC_OVERFLOW: DWORD = 534;
// Global records can reference every suffix of a single type chain.
// Bound one walk, including both typedefs and transparent modifiers.
const MAX_TYPE_DEPTH: usize = 256;

#[derive(Clone, Copy)]
struct Number {
    vt: u16,
    bits: u64,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let head = self.0.get(..N)?.try_into().ok()?;
        self.0 = &self.0[N..];
        Some(head)
    }

    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take()?))
    }

    fn dword(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take()?))
    }

    fn string_bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.0.iter().position(|&b| b == 0)?;
        let value = &self.0[..len];
        self.0 = &self.0[len + 1..];
        Some(value)
    }

    fn string(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.string_bytes()?).ok()
    }

    // Integer CodeView numeric leaves, retaining VARIANT type and payload.
    fn number(&mut self) -> Option<Number> {
        let (vt, bits) = match self.word()? {
            v @ 0..=0x7fff => (2, u64::from(v)),
            0x8000 => (16, i8::from_le_bytes(self.take()?) as u64),
            0x8001 => (2, i16::from_le_bytes(self.take()?) as u64),
            0x8002 => (18, u64::from(self.word()?)),
            0x8003 => (3, i32::from_le_bytes(self.take()?) as u64),
            0x8004 => (19, u64::from(self.dword()?)),
            0x8009 => (20, u64::from_le_bytes(self.take()?)),
            0x800a => (21, u64::from_le_bytes(self.take()?)),
            _ => return None,
        };
        Some(Number { vt, bits })
    }

    fn numeric_dword(&mut self) -> Result<DWORD> {
        DWORD::try_from(self.unsigned().ok_or(err::ERROR_INVALID_DATA)?)
            .map_err(|_| ERROR_ARITHMETIC_OVERFLOW)
    }

    fn unsigned(&mut self) -> Option<u64> {
        let n = self.number()?;
        (!matches!(n.vt, 2 | 3 | 16 | 20) || (n.bits as i64) >= 0).then_some(n.bits)
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Udt {
        kind: DWORD,
        bytes: u64,
        vshape: DWORD,
    },
    Enum(DWORD),
    Alias(DWORD),
}

#[derive(Clone, Copy)]
struct Decl<'a> {
    name: &'a str,
    unique: Option<&'a str>,
    properties: u16,
    count: u16,
    field_list: DWORD,
    shape: Shape,
}

impl Decl<'_> {
    fn tag(self) -> DWORD {
        match self.shape {
            Shape::Udt { .. } => TAG_UDT,
            Shape::Enum(_) => TAG_ENUM,
            Shape::Alias(_) => TAG_TYPEDEF,
        }
    }
}

// (BasicType, byte size). CodeView distinguishes long, int, signed
// char and the various Unicode character types even on Win64.
fn primitive(id: DWORD) -> Option<(DWORD, u64)> {
    Some(match id {
        0x03 => (1, 0),
        0x04 => (25, 8),
        0x08 => (7, 4),
        0x10 | 0x68 => (6, 1),
        0x11 | 0x72 => (6, 2),
        0x12 => (13, 4),
        0x13 | 0x76 => (6, 8),
        0x14 | 0x78 => (6, 16),
        0x20 | 0x69 => (7, 1),
        0x21 | 0x73 => (7, 2),
        0x22 => (14, 4),
        0x23 | 0x77 => (7, 8),
        0x24 | 0x79 => (7, 16),
        0x30..=0x34 => (10, 1 << (id - 0x30)),
        0x40 | 0x45 => (8, 4),
        0x41 => (8, 8),
        0x42 => (8, 10),
        0x43 => (8, 16),
        0x44 => (8, 6),
        0x46 => (8, 2),
        0x50 => (28, 8),
        0x51 => (28, 16),
        0x53 => (28, 32),
        0x70 => (2, 1),
        0x71 => (3, 2),
        0x74 => (6, 4),
        0x75 => (7, 4),
        0x7a => (32, 2),
        0x7b => (33, 4),
        0x7c => (34, 1),
        _ => return None,
    })
}

impl TypeTable {
    fn limit(&self) -> u32 {
        self.first + (self.offsets.len() - 1) as u32
    }

    fn first_child(&self) -> DWORD {
        self.limit() + self.aliases.len() as DWORD
    }

    /// Attach indexed DBI S_UDT names before publishing this module. Keep
    /// real TPI indices unchanged. A reference read from a PDB cannot name
    /// an alias or child allocated at or above limit().
    pub(super) fn add_aliases(&mut self, mut aliases: Vec<(String, DWORD)>) -> Result<()> {
        if !self.aliases.is_empty()
            || !self.children.get_mut().unwrap().entries.is_empty()
            || aliases.len() > 1 << 20
        {
            return Err(err::ERROR_INVALID_DATA);
        }
        // Resolve a repeated target just once. Only advertise aliases for
        // which we can return the underlying type and its SYMBOL_INFO size.
        aliases.sort_unstable_by_key(|a| a.1);
        for same in aliases.chunk_by_mut(|a, b| a.1 == b.1) {
            let id = same[0].1;
            let target = self.resolve(id).filter(|&resolved| {
                resolved < self.limit()
                    && self
                        .length(resolved)
                        .is_some_and(|n| n <= u64::from(DWORD::MAX))
            });
            for (_, ty) in same {
                *ty = target.unwrap_or(0);
            }
        }
        aliases.sort_unstable();
        aliases.dedup();
        let mut selected = Vec::new();
        for same in aliases.chunk_by_mut(|a, b| a.0 == b.0) {
            let (name, target) = &same[0];
            // Clang also emits a self-name for a structure. Keep its real
            // SymTagUDT. Conflicting definitions are not a usable typedef.
            if same.len() != 1
                || *target == 0
                || name.is_empty()
                || self.named(name).next().is_some()
            {
                continue;
            }
            selected
                .try_reserve(1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            selected.push(std::mem::take(&mut same[0]));
        }
        self.aliases = selected;
        Ok(())
    }

    fn alias(&self, offset: usize) -> Option<(DWORD, Decl<'_>)> {
        let (name, ty) = self.aliases.get(offset)?;
        Some((
            self.limit() + offset as DWORD,
            Decl {
                name,
                unique: None,
                properties: 0,
                count: 0,
                field_list: 0,
                shape: Shape::Alias(*ty),
            },
        ))
    }

    fn find<'a>(&'a self, name: &'a str) -> Option<(DWORD, Decl<'a>)> {
        self.named(name).next().or_else(|| {
            let at = self
                .aliases
                .binary_search_by(|a| a.0.as_str().cmp(name))
                .ok()?;
            self.alias(at)
        })
    }

    fn symbols(&self) -> impl Iterator<Item = (DWORD, Decl<'_>)> {
        self.declarations()
            .chain((0..self.aliases.len()).filter_map(|i| self.alias(i)))
    }

    fn record(&self, id: DWORD) -> Option<(u16, Cursor<'_>)> {
        let i = id.checked_sub(self.first)? as usize;
        let start = *self.offsets.get(i)? as usize + 2;
        let end = *self.offsets.get(i + 1)? as usize;
        let mut data = Cursor(self.bytes.get(start..end)?);
        Some((data.word()?, data))
    }

    fn declaration(&self, id: DWORD) -> Option<Decl<'_>> {
        let (leaf, mut data) = self.record(id)?;
        let (properties, count, field_list, shape) = match leaf {
            LF_CLASS | LF_STRUCTURE | LF_UNION | LF_INTERFACE => {
                let count = data.word()?;
                let props = data.word()?;
                let fields = data.dword()?;
                let kind = match leaf {
                    LF_CLASS => 1,
                    LF_UNION => 2,
                    LF_INTERFACE => 3, // UdtInterface
                    _ => 0,
                };
                let vshape = if leaf != LF_UNION {
                    let _derived = data.dword()?;
                    data.dword()?
                } else {
                    0
                };
                (
                    props,
                    count,
                    fields,
                    Shape::Udt {
                        kind,
                        bytes: data.unsigned()?,
                        vshape,
                    },
                )
            }
            LF_ENUM => {
                let count = data.word()?;
                let props = data.word()?;
                let ty = data.dword()?;
                (props, count, data.dword()?, Shape::Enum(ty))
            }
            LF_ALIAS => (0, 0, 0, Shape::Alias(data.dword()?)),
            _ => return None,
        };
        let name = data.string()?;
        let unique = if properties & PROP_UNIQUE_NAME != 0 {
            Some(data.string()?)
        } else {
            None
        };
        (!name.is_empty()).then_some(Decl {
            name,
            unique,
            properties,
            count,
            field_list,
            shape,
        })
    }

    fn declarations(&self) -> impl Iterator<Item = (DWORD, Decl<'_>)> {
        (self.first..self.limit()).filter_map(|id| {
            let decl = self.declaration(id)?;
            (decl.properties & PROP_FWDREF == 0).then_some((id, decl))
        })
    }

    // Keep only indices, lazily. Repeated forward references in member and
    // batch queries must not search the entire TPI stream for every field.
    fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = (DWORD, Decl<'a>)> + 'a {
        let ids = self.names.get_or_init(|| {
            let mut ids = self.declarations().map(|(id, _)| id).collect::<Vec<_>>();
            ids.sort_by_cached_key(|&id| self.declaration(id).map(|d| d.name));
            ids
        });
        let start = ids.partition_point(|&id| self.declaration(id).is_some_and(|d| d.name < name));
        ids[start..]
            .iter()
            .filter_map(|&id| Some((id, self.declaration(id)?)))
            .take_while(move |(_, decl)| decl.name == name)
    }

    fn resolve(&self, id: DWORD) -> Option<DWORD> {
        let Some(fwd) = self
            .declaration(id)
            .filter(|d| d.properties & PROP_FWDREF != 0)
        else {
            return Some(id);
        };
        let mut candidates = self.named(fwd.name).filter(|(_, decl)| {
            let same_kind = match (fwd.shape, decl.shape) {
                (Shape::Enum(_), Shape::Enum(_)) => true,
                (Shape::Udt { kind: a, .. }, Shape::Udt { kind: b, .. }) => a == b,
                _ => false,
            };
            same_kind && (fwd.unique.is_none() || decl.unique == fwd.unique)
        });
        let (id, _) = candidates.next()?;
        // Two unrelated records with the same spelling are not sufficient
        // evidence for guessing the target of an unqualified forward ref.
        candidates.next().is_none().then_some(id)
    }
}

const LF_VTSHAPE: u16 = 0x000a;
const LF_MODIFIER: u16 = 0x1001;
const LF_POINTER: u16 = 0x1002;
const LF_PROCEDURE: u16 = 0x1008;
const LF_MFUNCTION: u16 = 0x1009;
const LF_ARGLIST: u16 = 0x1201;
const LF_FIELDLIST: u16 = 0x1203;
const LF_BITFIELD: u16 = 0x1205;
const LF_METHODLIST: u16 = 0x1206;
const LF_BCLASS: u16 = 0x1400;
const LF_VBCLASS: u16 = 0x1401;
const LF_IVBCLASS: u16 = 0x1402;
const LF_INDEX: u16 = 0x1404;
const LF_VFUNCTAB: u16 = 0x1409;
const LF_VFUNCOFF: u16 = 0x140c;
const LF_ENUMERATE: u16 = 0x1502;
const LF_ARRAY: u16 = 0x1503;
const LF_MEMBER: u16 = 0x150d;
const LF_STMEMBER: u16 = 0x150e;
const LF_METHOD: u16 = 0x150f;
const LF_NESTTYPE: u16 = 0x1510;
const LF_ONEMETHOD: u16 = 0x1511;
const LF_NESTTYPEEX: u16 = 0x1512;
const LF_BINTERFACE: u16 = 0x151a;

#[derive(Clone, Copy)]
struct Function {
    result: DWORD,
    convention: DWORD,
    count: DWORD,
    args: DWORD,
    class: Option<DWORD>,
    this_type: Option<DWORD>,
    adjust: Option<DWORD>,
}

#[derive(Clone, Copy)]
enum BaseLayout {
    Direct(DWORD),
    Interface(DWORD),
    Virtual {
        indirect: bool,
        pointer: DWORD,
        pointer_offset: DWORD,
        displacement_index: DWORD,
    },
}

#[derive(Clone, Copy)]
enum Field<'a> {
    Member {
        ty: DWORD,
        offset: Option<DWORD>,
        name: &'a str,
    },
    Constant {
        value: Number,
        name: &'a str,
    },
    Base {
        ty: DWORD,
        layout: BaseLayout,
    },
    VTable(DWORD),
    Nested {
        ty: DWORD,
        name: &'a str,
    },
    Method {
        ty: DWORD,
        name: &'a str,
        vtable_offset: Option<DWORD>,
    },
    Argument(DWORD),
}

impl<'a> Field<'a> {
    // LF_METHOD points to one LF_METHODLIST for all overloads. Unlike a
    // field list, the list contains no leaf codes or names per signature.
    fn overloads(data: &mut Cursor<'a>) -> Result<(u16, DWORD, &'a str)> {
        if data.word() != Some(LF_METHOD) {
            return Err(err::ERROR_INVALID_DATA);
        }
        let count = data.word().ok_or(err::ERROR_INVALID_DATA)?;
        let list = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
        let name = data.string().ok_or(err::ERROR_INVALID_DATA)?;
        Ok((count, list, name))
    }

    fn method(data: &mut Cursor<'a>, attr: u16, group: Option<&'a str>) -> Result<Self> {
        let ty = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
        // CV_MTintro and CV_MTpureintro specify an explicit byte offset.
        // An override alone does not reveal its vtable slot.
        let vtable_offset = if matches!((attr >> 2) & 7, 4 | 6) {
            Some(data.dword().ok_or(err::ERROR_INVALID_DATA)?)
        } else {
            None
        };
        let name = match group {
            Some(name) => name,
            None => data.string().ok_or(err::ERROR_INVALID_DATA)?,
        };
        Ok(Self::Method {
            ty,
            name,
            vtable_offset,
        })
    }

    fn overload(data: &mut Cursor<'a>, group: &'a str) -> Result<Self> {
        let attr = data.word().ok_or(err::ERROR_INVALID_DATA)?;
        if data.word() != Some(0) {
            return Err(err::ERROR_INVALID_DATA);
        }
        Self::method(data, attr, Some(group))
    }

    fn parse(data: &mut Cursor<'a>) -> Result<Self> {
        let leaf = data.word().ok_or(err::ERROR_INVALID_DATA)?;
        let attr = data.word().ok_or(err::ERROR_INVALID_DATA)?;
        let field = match leaf {
            LF_MEMBER | LF_STMEMBER => {
                let ty = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
                let offset = if leaf == LF_MEMBER {
                    Some(data.numeric_dword()?)
                } else {
                    None
                };
                Self::Member {
                    ty,
                    offset,
                    name: data.string().ok_or(err::ERROR_INVALID_DATA)?,
                }
            }
            LF_ENUMERATE => Self::Constant {
                value: data.number().ok_or(err::ERROR_NOT_SUPPORTED)?,
                name: data.string().ok_or(err::ERROR_INVALID_DATA)?,
            },
            LF_BCLASS | LF_BINTERFACE => Self::Base {
                ty: data.dword().ok_or(err::ERROR_INVALID_DATA)?,
                layout: if leaf == LF_BINTERFACE {
                    BaseLayout::Interface(data.numeric_dword()?)
                } else {
                    BaseLayout::Direct(data.numeric_dword()?)
                },
            },
            LF_VBCLASS | LF_IVBCLASS => Self::Base {
                ty: data.dword().ok_or(err::ERROR_INVALID_DATA)?,
                layout: BaseLayout::Virtual {
                    indirect: leaf == LF_IVBCLASS,
                    pointer: data.dword().ok_or(err::ERROR_INVALID_DATA)?,
                    pointer_offset: data.numeric_dword()?,
                    displacement_index: data.numeric_dword()?,
                },
            },
            LF_VFUNCTAB | LF_VFUNCOFF | LF_NESTTYPE if attr != 0 => {
                return Err(err::ERROR_INVALID_DATA)
            }
            LF_VFUNCTAB | LF_VFUNCOFF => {
                let pointer = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
                if leaf == LF_VFUNCOFF {
                    // DbgHelp exposes the vtable shape through TI_GET_TYPEID.
                    let _vfptr_offset = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
                }
                Self::VTable(pointer)
            }
            LF_NESTTYPE | LF_NESTTYPEEX => Self::Nested {
                ty: data.dword().ok_or(err::ERROR_INVALID_DATA)?,
                name: data.string().ok_or(err::ERROR_INVALID_DATA)?,
            },
            LF_ONEMETHOD => Self::method(data, attr, None)?,
            // A field-list member has no length prefix. Never step past an
            // unrecognized layout by guessing its size.
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        };
        Ok(field)
    }
}

#[derive(Clone, Copy)]
enum View<'a> {
    Named(Decl<'a>),
    // A named nested definition has its own TPI index. The child identity
    // additionally records which outer type supplied this declaration.
    Nested {
        parent: DWORD,
        ty: DWORD,
        tag: DWORD,
    },
    VShape(DWORD),
    Basic {
        kind: DWORD,
        bytes: u64,
    },
    Pointer {
        target: DWORD,
        bytes: u64,
        reference: bool,
    },
    Array {
        element: DWORD,
        index: DWORD,
        bytes: u64,
    },
    Bitfield {
        ty: DWORD,
        bits: u8,
        position: u8,
    },
    Function(Function),
    Child {
        parent: DWORD,
        field: Field<'a>,
    },
}

impl View<'_> {
    fn tag(self) -> Result<DWORD> {
        Ok(match self {
            Self::Named(decl) => decl.tag(),
            Self::Nested { tag, .. } => tag,
            Self::VShape(_) => 24,    // SymTagVTableShape
            Self::Basic { .. } => 16, // SymTagBaseType
            Self::Pointer { .. } => 14,
            Self::Array { .. } => 15,
            Self::Function(_) => 13,
            Self::Child { field, .. } => match field {
                Field::Member { .. } | Field::Constant { .. } => 7,
                Field::Nested { .. } => TAG_TYPEDEF,
                Field::Base {
                    layout: BaseLayout::Interface(_),
                    ..
                } => 33, // SymTagBaseInterface
                Field::Base { .. } => 18,
                Field::VTable(_) => 25, // SymTagVTable
                Field::Method { .. } => 5,
                Field::Argument(_) => 20,
            },
            Self::Bitfield { .. } => return Err(err::ERROR_NOT_SUPPORTED),
        })
    }
}

// LF_FIELDLIST subrecords and individual function arguments have no
// separate CV type index. Assign stable opaque identifiers after the TPI
// range. Store offsets only. A guest-supplied ID is never a raw pointer.
#[derive(Clone, Copy)]
struct ChildRef {
    parent: DWORD,
    list: DWORD,
    offset: DWORD,
    method_offset: Option<u16>,
}

#[derive(Default)]
struct ChildIndex {
    ranges: std::collections::HashMap<DWORD, std::ops::Range<DWORD>>,
    entries: Vec<ChildRef>,
}

impl TypeTable {
    fn decode<'a>(&'a self, id: DWORD, leaf: u16, mut data: Cursor<'a>) -> Option<View<'a>> {
        Some(match leaf {
            LF_VTSHAPE => {
                let count = data.word()?;
                // Each entry is a four-bit CV_VTS_desc_e.
                let needed = usize::from(count).div_ceil(2);
                let rest = data.0.get(needed..)?;
                if rest.len() > 3
                    || !rest
                        .iter()
                        .rev()
                        .enumerate()
                        .all(|(i, &b)| b == 0xf1 + i as u8)
                {
                    return None;
                }
                View::VShape(DWORD::from(count))
            }
            LF_POINTER => {
                let target = data.dword()?;
                let attrs = data.dword()?;
                let mode = (attrs >> 5) & 7;
                let bytes = (attrs >> 13) & 0x3f;
                if bytes == 0 || mode > 4 {
                    return None;
                }
                View::Pointer {
                    target,
                    bytes: u64::from(bytes),
                    reference: matches!(mode, 1 | 4),
                }
            }
            LF_ARRAY => {
                let element = data.dword()?;
                let index = data.dword()?;
                let bytes = data.unsigned()?;
                let _name = data.string()?;
                View::Array {
                    element,
                    index,
                    bytes,
                }
            }
            LF_BITFIELD => {
                let ty = data.dword()?;
                let [bits, position] = data.take()?;
                View::Bitfield { ty, bits, position }
            }
            LF_PROCEDURE | LF_MFUNCTION => {
                let result = data.dword()?;
                let (class, this_type) = if leaf == LF_MFUNCTION {
                    (Some(data.dword()?), Some(data.dword()?))
                } else {
                    (None, None)
                };
                let [calling, _attributes] = data.take()?;
                let count = DWORD::from(data.word()?);
                let args = data.dword()?;
                let adjust = if leaf == LF_MFUNCTION {
                    Some(data.dword()?)
                } else {
                    None
                };
                View::Function(Function {
                    result,
                    convention: calling.into(),
                    count,
                    args,
                    class,
                    this_type,
                    adjust,
                })
            }
            LF_CLASS | LF_STRUCTURE | LF_INTERFACE | LF_UNION | LF_ENUM | LF_ALIAS => {
                View::Named(self.declaration(id)?)
            }
            _ => return None,
        })
    }

    fn direct(&self, id: DWORD) -> Result<View<'_>> {
        let mut budget = MAX_TYPE_DEPTH;
        self.direct_bounded(id, &mut budget)
    }

    fn direct_bounded(&self, mut id: DWORD, budget: &mut usize) -> Result<View<'_>> {
        let mut modifiers = std::collections::HashSet::new();
        loop {
            *budget = budget.checked_sub(1).ok_or(err::ERROR_INVALID_DATA)?;
            if id < 0x1000 {
                let base = id & 0xff;
                let (kind, bytes) = primitive(base).ok_or(err::ERROR_NOT_SUPPORTED)?;
                return Ok(match id >> 8 {
                    0 => View::Basic { kind, bytes },
                    4 | 6 => View::Pointer {
                        target: base,
                        bytes: if id >> 8 == 4 { 4 } else { 8 },
                        reference: false,
                    },
                    _ => return Err(err::ERROR_NOT_SUPPORTED),
                });
            }
            id = self.resolve(id).ok_or(err::ERROR_NOT_FOUND)?;
            let (leaf, mut data) = self.record(id).ok_or(err::ERROR_NOT_FOUND)?;
            if leaf != LF_MODIFIER {
                return self.decode(id, leaf, data).ok_or(err::ERROR_NOT_SUPPORTED);
            }
            if !modifiers.insert(id) {
                return Err(err::ERROR_INVALID_DATA);
            }
            id = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
            let _attributes = data.word().ok_or(err::ERROR_INVALID_DATA)?;
        }
    }

    fn view(&self, id: DWORD) -> Result<View<'_>> {
        if id < self.limit() {
            return self.direct(id);
        }
        if let Some((_, alias)) = self.alias((id - self.limit()) as usize) {
            return Ok(View::Named(alias));
        }
        let key = *self
            .children
            .lock()
            .unwrap()
            .entries
            .get((id - self.first_child()) as usize)
            .ok_or(err::ERROR_NOT_FOUND)?;
        let field = if key.list == 0 {
            Field::Argument(key.offset)
        } else {
            let (LF_FIELDLIST, body) = self.record(key.list).ok_or(err::ERROR_INVALID_DATA)? else {
                return Err(err::ERROR_INVALID_DATA);
            };
            let mut data = Cursor(
                body.0
                    .get(key.offset as usize..)
                    .ok_or(err::ERROR_INVALID_DATA)?,
            );
            if let Some(at) = key.method_offset {
                let (_, list, name) = Field::overloads(&mut data)?;
                let mut methods = self.method_list(list)?;
                methods.0 = methods
                    .0
                    .get(usize::from(at)..)
                    .ok_or(err::ERROR_INVALID_DATA)?;
                Field::overload(&mut methods, name)?
            } else {
                Field::parse(&mut data)?
            }
        };
        if let Field::Nested { ty, name } = field {
            // LF_NESTTYPE describes both nested definitions and local type
            // aliases. Preserve a nested class/enum's real tag and members
            // only when the target is marked nested in this exact scope.
            let target = self.direct(ty)?;
            if let View::Named(nested) = target {
                let View::Named(outer) = self.direct(key.parent)? else {
                    return Err(err::ERROR_INVALID_DATA);
                };
                if nested.properties & 8 != 0
                    && nested
                        .name
                        .strip_prefix(outer.name)
                        .and_then(|s| s.strip_prefix("::"))
                        == Some(name)
                {
                    return Ok(View::Nested {
                        parent: key.parent,
                        ty: self.resolve(ty).ok_or(err::ERROR_NOT_FOUND)?,
                        tag: nested.tag(),
                    });
                }
            }
        }
        Ok(View::Child {
            parent: key.parent,
            field,
        })
    }

    fn underlying(&self, ty: DWORD) -> Result<DWORD> {
        if ty >= self.limit() {
            return Err(err::ERROR_INVALID_DATA);
        }
        self.direct(ty)?;
        self.resolve(ty).ok_or(err::ERROR_NOT_FOUND)
    }

    fn target(&self, view: View<'_>) -> Result<DWORD> {
        let raw = match view {
            View::Named(Decl {
                shape: Shape::Enum(t) | Shape::Alias(t),
                ..
            }) => t,
            View::Pointer { target, .. } => target,
            View::Array { element, .. } => element,
            View::Function(sig) => sig.result,
            View::Bitfield { ty, .. } => ty,
            View::Child { parent, field } => match field {
                Field::Member { ty, .. } => {
                    if let View::Bitfield { ty: underlying, .. } = self.direct(ty)? {
                        underlying
                    } else {
                        ty
                    }
                }
                Field::Base { ty, .. }
                | Field::Nested { ty, .. }
                | Field::Method { ty, .. }
                | Field::Argument(ty) => ty,
                Field::VTable(pointer) => {
                    let View::Pointer { target, .. } = self.direct(pointer)? else {
                        return Err(err::ERROR_INVALID_DATA);
                    };
                    if !matches!(self.direct(target)?, View::VShape(_)) {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    target
                }
                Field::Constant { .. } => match self.direct(parent)? {
                    View::Named(Decl {
                        shape: Shape::Enum(base),
                        ..
                    }) => base,
                    _ => return Err(err::ERROR_INVALID_DATA),
                },
            },
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        };
        self.underlying(raw)
    }

    /// Validate the CV type attached to a global symbol. A PDB reference
    /// must never resolve to one of the runtime-assigned child IDs.
    pub(super) fn reference(&self, id: DWORD) -> Option<(DWORD, Option<u64>)> {
        if id >= self.limit() {
            return None;
        }
        let view = self.direct(id).ok()?;
        let tag = view.tag().ok()?;
        if let View::Function(sig) = view {
            self.arguments(sig).ok()?;
            Some((tag, None))
        } else {
            Some((tag, Some(self.length(id)?)))
        }
    }

    fn length(&self, mut id: DWORD) -> Option<u64> {
        let mut seen = std::collections::HashSet::new();
        let mut budget = MAX_TYPE_DEPTH;
        loop {
            let view = if id < self.limit() {
                self.direct_bounded(id, &mut budget).ok()?
            } else {
                self.view(id).ok()?
            };
            let target = match view {
                View::Basic { bytes, .. }
                | View::Pointer { bytes, .. }
                | View::Array { bytes, .. }
                | View::Named(Decl {
                    shape: Shape::Udt { bytes, .. },
                    ..
                }) => return Some(bytes),
                View::Bitfield { bits, .. } => return Some(u64::from(bits)),
                View::Named(Decl {
                    shape: Shape::Alias(ty) | Shape::Enum(ty),
                    ..
                }) => ty,
                View::Child {
                    field: Field::Member { ty, .. },
                    ..
                } => ty,
                View::Function(_) | View::VShape(_) => return None,
                View::Nested { ty, .. } => ty,
                _ => self.target(view).ok()?,
            };
            if target >= self.limit() || !seen.insert(id) {
                return None;
            }
            id = target;
        }
    }

    fn method_list(&self, list: DWORD) -> Result<Cursor<'_>> {
        let (LF_METHODLIST, methods) = self.record(list).ok_or(err::ERROR_INVALID_DATA)? else {
            return Err(err::ERROR_INVALID_DATA);
        };
        Ok(methods)
    }

    fn read_fields(&self, parent: DWORD, decl: Decl<'_>) -> Result<Vec<ChildRef>> {
        let mut list = decl.field_list;
        let mut fields = Vec::new();
        let mut visited = std::collections::HashSet::new();
        while list != 0 {
            if visited.len() > usize::from(decl.count) || !visited.insert(list) {
                return Err(err::ERROR_INVALID_DATA);
            }
            let (LF_FIELDLIST, mut data) = self.record(list).ok_or(err::ERROR_INVALID_DATA)? else {
                return Err(err::ERROR_INVALID_DATA);
            };
            let size = data.0.len();
            let mut next = 0;
            while !data.0.is_empty() {
                let offset = (size - data.0.len()) as DWORD;
                if read_le_u16(data.0, 0) == Some(LF_INDEX) {
                    if data.dword() != Some(DWORD::from(LF_INDEX)) {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    next = data.dword().ok_or(err::ERROR_INVALID_DATA)?;
                    if next == 0 || !data.0.is_empty() {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    break;
                }
                let is_enum = matches!(decl.shape, Shape::Enum(_));
                let key = ChildRef {
                    parent,
                    list,
                    offset,
                    method_offset: None,
                };
                if read_le_u16(data.0, 0) == Some(LF_METHOD) {
                    let (count, group, name) = Field::overloads(&mut data)?;
                    if is_enum
                        || count == 0
                        || fields.len() + usize::from(count) > usize::from(decl.count)
                    {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    let mut methods = self.method_list(group)?;
                    let length = methods.0.len();
                    for _ in 0..count {
                        // RecordLen is a WORD. This byte offset always fits.
                        let at = (length - methods.0.len()) as u16;
                        Field::overload(&mut methods, name)?;
                        fields.push(ChildRef {
                            method_offset: Some(at),
                            ..key
                        });
                    }
                    if !methods.0.is_empty() {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                } else {
                    let field = Field::parse(&mut data)?;
                    if matches!(field, Field::Constant { .. }) != is_enum {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                    fields.push(key);
                }
                // Member records end with LF_PAD3..LF_PAD1 in descending order.
                let pad = data.0.len() % 4;
                for n in (1..=pad).rev() {
                    if data.take() != Some([0xf0 + n as u8]) {
                        return Err(err::ERROR_INVALID_DATA);
                    }
                }
                if fields.len() > decl.count as usize {
                    return Err(err::ERROR_INVALID_DATA);
                }
            }
            list = next;
        }
        if fields.len() != decl.count as usize {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(fields)
    }

    fn arguments(&self, sig: Function) -> Result<Cursor<'_>> {
        if sig.args == 0 && sig.count == 0 {
            return Ok(Cursor(&[]));
        }
        let (LF_ARGLIST, mut data) = self.record(sig.args).ok_or(err::ERROR_INVALID_DATA)? else {
            return Err(err::ERROR_INVALID_DATA);
        };
        if data.dword() != Some(sig.count) || data.0.len() != sig.count as usize * 4 {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(data)
    }

    fn read_arguments(&self, parent: DWORD, sig: Function) -> Result<Vec<ChildRef>> {
        let mut data = self.arguments(sig)?;
        (0..sig.count)
            .map(|_| {
                Ok(ChildRef {
                    parent,
                    list: 0,
                    offset: data.dword().ok_or(err::ERROR_INVALID_DATA)?,
                    method_offset: None,
                })
            })
            .collect()
    }

    fn child_ids(&self, id: DWORD) -> Result<std::ops::Range<DWORD>> {
        let view = self.view(id)?;
        match view {
            // Underlying TPI indices are below limit(), never another child.
            View::Nested { ty, .. } => return self.child_ids(ty),
            View::Child { .. } => return Ok(0..0),
            _ => {}
        }
        let parent = self.resolve(id).ok_or(err::ERROR_NOT_FOUND)?;
        let mut children = self.children.lock().unwrap();
        if let Some(range) = children.ranges.get(&parent) {
            return Ok(range.clone());
        }
        let items = match view {
            View::Named(decl) => self.read_fields(parent, decl)?,
            View::Function(sig) => self.read_arguments(parent, sig)?,
            _ => return Ok(0..0),
        };
        if items.is_empty() {
            return Ok(0..0);
        }
        // Shared/cyclic lists in malformed input must not amplify a small
        // type stream into an unbounded number of cached child identities.
        let new_len = children
            .entries
            .len()
            .checked_add(items.len())
            .ok_or(err::ERROR_INVALID_DATA)?;
        if new_len > self.bytes.len() / 4 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let start = self
            .first_child()
            .checked_add(children.entries.len() as DWORD)
            .ok_or(err::ERROR_INVALID_DATA)?;
        let end = start
            .checked_add(items.len() as DWORD)
            .ok_or(err::ERROR_INVALID_DATA)?;
        children
            .entries
            .try_reserve(items.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        children
            .ranges
            .try_reserve(1)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        children.entries.extend(items);
        children.ranges.insert(parent, start..end);
        Ok(start..end)
    }
}

fn finish(result: Result<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

fn snapshot(
    process: HANDLE,
    base: u64,
    filter: Option<&str>,
) -> Result<Vec<(u64, Arc<PdbLineCache>)>> {
    with_session(process, |state| {
        let mut found = false;
        let mut caches = Vec::new();
        for i in 0..state.modules.len() {
            let module = &state.modules[i];
            let matched = match filter {
                Some(mask) => module_match(state, module, mask, true),
                None => module.contains(base),
            };
            if !matched {
                continue;
            }
            found = true;
            let module = module.clone();
            if let Some(cache) = state
                .line_cache(&module)
                .filter(|cache| cache.types.is_some())
            {
                caches.push((module.base, cache));
            }
            if filter.is_none() {
                break;
            }
        }
        if caches.is_empty() {
            Err(if found {
                err::ERROR_NOT_FOUND
            } else {
                err::ERROR_MOD_NOT_FOUND
            })
        } else {
            Ok(caches)
        }
    })
}

unsafe fn read_name<C: Unit>(ptr: *const C) -> Result<String> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    C::read(ptr, DEFAULT_MAX_STR_LEN)
}

struct TypeSymbol<C> {
    id: DWORD,
    base: u64,
    tag: DWORD,
    size: DWORD,
    name: Vec<C>,
}

impl<C: Unit> TypeSymbol<C> {
    fn new(table: &TypeTable, base: u64, id: DWORD, decl: Decl<'_>) -> Result<Self> {
        let size = table.length(id).ok_or(err::ERROR_NOT_SUPPORTED)?;
        let size = DWORD::try_from(size).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)?;
        Ok(Self {
            id,
            base,
            tag: decl.tag(),
            size,
            name: C::encode(decl.name),
        })
    }

    unsafe fn write(&self, out: *mut u8, cap: usize, enumerating: bool) {
        // Win64 SYMBOL_INFO[A/W]. The caller owns MaxNameLen and supplies
        // room for its flexible trailing name, including the terminator.
        let count = (self.name.len() - 1).min(cap.saturating_sub(1));
        std::ptr::write_bytes(out.add(4), 0, 76);
        out.add(4).cast::<DWORD>().write_unaligned(self.id);
        if !enumerating {
            out.add(24).cast::<DWORD>().write_unaligned(self.id);
        }
        out.add(28).cast::<DWORD>().write_unaligned(self.size);
        out.add(32).cast::<u64>().write_unaligned(self.base);
        out.add(72).cast::<DWORD>().write_unaligned(self.tag);
        out.add(76)
            .cast::<DWORD>()
            .write_unaligned((self.name.len() - 1) as DWORD);
        if cap != 0 {
            let dst = out.add(SYMBOL_NAME).cast::<C>();
            for (i, &unit) in self.name[..count].iter().enumerate() {
                dst.add(i).write_unaligned(unit);
            }
            dst.add(count)
                .write_unaligned(self.name[self.name.len() - 1]);
        }
    }
}

unsafe fn lookup<C: Unit>(process: HANDLE, base: u64, name: *const C, out: *mut u8) -> Result<()> {
    if out.is_null()
        || inaccessible(out as usize, SYMBOL_INFO_SIZE, false).is_some()
        || out.cast::<DWORD>().read_unaligned() < SYMBOL_INFO_SIZE as DWORD
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let name = read_name(name)?;
    let cap = out.add(80).cast::<DWORD>().read_unaligned() as usize;
    let ignore_case = insensitive();
    for (base, cache) in snapshot(process, base, None)? {
        let table = cache.types.as_ref().ok_or(err::ERROR_NOT_FOUND)?;
        // SYMOPT_CASE_INSENSITIVE applies to public symbol searches.
        // Internal CodeView identities, including forward references,
        // remain exact. Prefer an exact match when both spellings exist.
        let found = table.find(&name).or_else(|| {
            if !ignore_case {
                return None;
            }
            table.symbols().find(|(_, decl)| {
                decl.name
                    .encode_utf16()
                    .map(crate::strings::wupper)
                    .eq(name.encode_utf16().map(crate::strings::wupper))
            })
        });
        if let Some((id, decl)) = found {
            let symbol = TypeSymbol::<C>::new(table, base, id, decl)?;
            let bytes = SYMBOL_NAME + cap.min(symbol.name.len()) * std::mem::size_of::<C>();
            if inaccessible(out as usize, bytes.max(SYMBOL_INFO_SIZE), true).is_some() {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            symbol.write(out, cap, false);
            return Ok(());
        }
    }
    Err(err::ERROR_NOT_FOUND)
}

pub unsafe extern "win64" fn SymGetTypeFromName(
    process: HANDLE,
    base: u64,
    name: LPCSTR,
    out: *mut u8,
) -> BOOL {
    finish(lookup(process, base, name, out))
}

pub unsafe extern "win64" fn SymGetTypeFromNameW(
    process: HANDLE,
    base: u64,
    name: LPCWSTR,
    out: *mut u8,
) -> BOOL {
    finish(lookup(process, base, name, out))
}

unsafe fn enumerate<C: Unit>(
    process: HANDLE,
    base: u64,
    name: *const C,
    callback: LPCVOID,
    context: LPVOID,
) -> Result<()> {
    if !super::callbacks::callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let pattern = if name.is_null() {
        String::from("*")
    } else {
        read_name(name)?
    };
    let (module, mask) = match pattern.split_once('!') {
        // The SDK documents !module. Wine also accepts module!pattern.
        Some(("", "")) => return Err(err::ERROR_INVALID_PARAMETER),
        Some(("", module)) => (Some(module), "*"),
        Some((module, mask)) => (Some(module), mask),
        None => (None, pattern.as_str()),
    };
    let pattern = mask.encode_utf16().collect::<Vec<_>>();
    let sensitive = (!insensitive()) as BOOL;
    // Keep the backing PDB alive across reentrant unload/cleanup. All
    // callbacks run outside session locks and receive their own record.
    let mut buffer = Vec::<u64>::new();
    for (base, cache) in snapshot(process, base, module)? {
        let table = cache.types.as_ref().ok_or(err::ERROR_NOT_FOUND)?;
        for (id, decl) in table.symbols() {
            if mask != "*"
                && !matching::matches(
                    decl.name.encode_utf16().collect(),
                    pattern.clone(),
                    sensitive,
                )
            {
                continue;
            }
            let symbol = TypeSymbol::<C>::new(table, base, id, decl)?;
            let bytes = SYMBOL_NAME + symbol.name.len() * std::mem::size_of::<C>();
            buffer.resize(bytes.max(SYMBOL_INFO_SIZE).div_ceil(8), 0);
            let out = buffer.as_mut_ptr().cast::<u8>();
            out.cast::<DWORD>()
                .write_unaligned(SYMBOL_INFO_SIZE as DWORD);
            out.add(80)
                .cast::<DWORD>()
                .write_unaligned(symbol.name.len() as DWORD);
            symbol.write(out, symbol.name.len(), true);
            if crate::call_guest8(
                callback as usize,
                out as u64,
                symbol.size as u64,
                context as u64,
                0,
                0,
                0,
                0,
                0,
            ) as BOOL
                == FALSE
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SymEnumTypes(
    process: HANDLE,
    base: u64,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(enumerate::<u8>(
        process,
        base,
        std::ptr::null(),
        callback,
        context,
    ))
}
pub unsafe extern "win64" fn SymEnumTypesW(
    process: HANDLE,
    base: u64,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(enumerate::<u16>(
        process,
        base,
        std::ptr::null(),
        callback,
        context,
    ))
}
pub unsafe extern "win64" fn SymEnumTypesByName(
    process: HANDLE,
    base: u64,
    name: LPCSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(enumerate(process, base, name, callback, context))
}
pub unsafe extern "win64" fn SymEnumTypesByNameW(
    process: HANDLE,
    base: u64,
    name: LPCWSTR,
    callback: LPCVOID,
    context: LPVOID,
) -> BOOL {
    finish(enumerate(process, base, name, callback, context))
}

const TI_GET_SYMTAG: DWORD = 0;
const TI_GET_SYMNAME: DWORD = 1;
const TI_GET_LENGTH: DWORD = 2;
const TI_GET_TYPE: DWORD = 3;
const TI_GET_TYPEID: DWORD = 4;
const TI_GET_BASETYPE: DWORD = 5;
const TI_GET_ARRAYINDEXTYPEID: DWORD = 6;
const TI_FINDCHILDREN: DWORD = 7;
const TI_GET_DATAKIND: DWORD = 8;
const TI_GET_OFFSET: DWORD = 10;
const TI_GET_VALUE: DWORD = 11;
const TI_GET_COUNT: DWORD = 12;
const TI_GET_CHILDRENCOUNT: DWORD = 13;
const TI_GET_BITPOSITION: DWORD = 14;
const TI_GET_VIRTUALBASECLASS: DWORD = 15;
const TI_GET_VIRTUALTABLESHAPEID: DWORD = 16;
const TI_GET_VIRTUALBASEPOINTEROFFSET: DWORD = 17;
const TI_GET_CLASSPARENTID: DWORD = 18;
const TI_GET_NESTED: DWORD = 19;
const TI_GET_SYMINDEX: DWORD = 20;
const TI_GET_LEXICALPARENT: DWORD = 21;
const TI_GET_THISADJUST: DWORD = 23;
const TI_GET_UDTKIND: DWORD = 24;
const TI_GET_CALLING_CONVENTION: DWORD = 26;
const TI_GET_VIRTUALBASEOFFSET: DWORD = 29;
const TI_GET_VIRTUALBASEDISPINDEX: DWORD = 30;
const TI_GET_IS_REFERENCE: DWORD = 31;
const TI_GET_INDIRECTVIRTUALBASECLASS: DWORD = 32;
const TI_GET_VIRTUALBASETABLETYPE: DWORD = 33;
const TI_GET_OBJECTPOINTERTYPE: DWORD = 34;

// A returned TI_GET_SYMNAME string must outlive its PDB session. Keep
// ownership until we commit the result, including on failed batch queries.
struct LocalName {
    ptr: LPWSTR,
    bytes: usize,
}

impl LocalName {
    fn new(name: &str) -> Result<Self> {
        unsafe {
            let units = crate::strings::to_wide_z(name);
            let ptr = crate::kernel32::memory::LocalAlloc(0, units.len() * 2).cast::<u16>();
            if ptr.is_null() {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            for (i, &unit) in units.iter().enumerate() {
                ptr.add(i).write_unaligned(unit);
            }
            Ok(Self {
                ptr,
                bytes: units.len() * 2,
            })
        }
    }
}

impl Drop for LocalName {
    fn drop(&mut self) {
        unsafe {
            crate::kernel32::memory::LocalFree(self.ptr.cast());
        }
    }
}

enum Answer {
    Dword(DWORD),
    Qword(u64),
    Name(LocalName),
    Variant(Number),
}

impl Answer {
    fn size(&self) -> usize {
        match self {
            Self::Dword(_) => 4,
            Self::Qword(_) | Self::Name(_) => 8,
            Self::Variant(_) => 24,
        }
    }

    unsafe fn write(self, out: *mut u8) {
        match self {
            Self::Dword(v) => out.cast::<DWORD>().write_unaligned(v),
            Self::Qword(v) => out.cast::<u64>().write_unaligned(v),
            Self::Name(name) => {
                out.cast::<LPWSTR>().write_unaligned(name.ptr);
                std::mem::forget(name);
            }
            Self::Variant(number) => {
                // Win64 VARIANT is 24 bytes. Numeric data begins at +8.
                std::ptr::write_bytes(out, 0, 24);
                out.cast::<u16>().write_unaligned(number.vt);
                out.add(8).cast::<u64>().write_unaligned(number.bits);
            }
        }
    }
}

impl TypeTable {
    fn query(&self, id: DWORD, request: DWORD) -> Result<Answer> {
        use Answer::{Dword, Name, Qword, Variant};
        let view = self.view(id)?;
        if let View::Nested { parent, ty, .. } = view {
            return match request {
                TI_GET_CLASSPARENTID | TI_GET_LEXICALPARENT => Ok(Dword(parent)),
                TI_GET_SYMINDEX => Ok(Dword(id)),
                _ => self.query(ty, request),
            };
        }
        Ok(match (request, view) {
            (TI_GET_SYMTAG, _) => Dword(view.tag()?),
            (TI_GET_SYMNAME, View::Named(d)) => Name(LocalName::new(d.name)?),
            (
                TI_GET_SYMNAME,
                View::Child {
                    field:
                        Field::Member { name, .. }
                        | Field::Constant { name, .. }
                        | Field::Nested { name, .. }
                        | Field::Method { name, .. },
                    ..
                },
            ) => Name(LocalName::new(name)?),
            (
                TI_GET_SYMNAME,
                View::Child {
                    field: Field::Base { ty, .. },
                    ..
                },
            ) => {
                let View::Named(d) = self.direct(ty)? else {
                    return Err(err::ERROR_INVALID_DATA);
                };
                Name(LocalName::new(d.name)?)
            }
            (TI_GET_LENGTH, _) => Qword(self.length(id).ok_or(err::ERROR_NOT_SUPPORTED)?),
            (TI_GET_TYPE | TI_GET_TYPEID, _) => Dword(self.target(view)?),
            (TI_GET_BASETYPE, View::Basic { kind, .. }) => Dword(kind),
            (
                TI_GET_BASETYPE,
                View::Named(Decl {
                    shape: Shape::Enum(ty),
                    ..
                }),
            ) => {
                let View::Basic { kind, .. } = self.direct(ty)? else {
                    return Err(err::ERROR_NOT_SUPPORTED);
                };
                Dword(kind)
            }
            (TI_GET_ARRAYINDEXTYPEID, View::Array { index, .. }) => Dword(self.underlying(index)?),
            (TI_GET_DATAKIND, View::Child { field, .. }) => Dword(match field {
                Field::Member {
                    offset: Some(_), ..
                } => 7, // DataIsMember
                Field::Member { offset: None, .. } => 8,
                Field::Constant { .. } => 9,
                _ => return Err(err::ERROR_NOT_SUPPORTED),
            }),
            (
                TI_GET_OFFSET,
                View::Child {
                    field:
                        Field::Member {
                            offset: Some(off), ..
                        }
                        | Field::Base {
                            layout: BaseLayout::Direct(off) | BaseLayout::Interface(off),
                            ..
                        },
                    ..
                },
            ) => Dword(off),
            (
                TI_GET_VALUE,
                View::Child {
                    field: Field::Constant { value, .. },
                    ..
                },
            ) => Variant(value),
            (TI_GET_COUNT, View::Array { element, bytes, .. }) => {
                let size = self
                    .length(self.underlying(element)?)
                    .ok_or(err::ERROR_NOT_SUPPORTED)?;
                if size == 0 || bytes % size != 0 {
                    return Err(err::ERROR_INVALID_DATA);
                }
                Dword(u32::try_from(bytes / size).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)?)
            }
            (TI_GET_COUNT, View::Function(sig)) => Dword(sig.count),
            (TI_GET_COUNT, View::VShape(count)) => Dword(count),
            (TI_GET_CHILDRENCOUNT, _) => Dword(self.child_ids(id)?.len() as DWORD),
            (TI_GET_BITPOSITION, View::Bitfield { position, .. }) => Dword(position.into()),
            (
                TI_GET_BITPOSITION,
                View::Child {
                    field: Field::Member { ty, .. },
                    ..
                },
            ) => {
                let View::Bitfield { position, .. } = self.direct(ty)? else {
                    return Err(err::ERROR_NOT_SUPPORTED);
                };
                Dword(position.into())
            }
            (
                TI_GET_VIRTUALTABLESHAPEID,
                View::Named(Decl {
                    shape: Shape::Udt { vshape, .. },
                    ..
                }),
            ) if vshape != 0 => {
                if !matches!(self.direct(vshape)?, View::VShape(_)) {
                    return Err(err::ERROR_INVALID_DATA);
                }
                Dword(vshape)
            }
            (
                TI_GET_VIRTUALBASEOFFSET,
                View::Child {
                    field:
                        Field::Method {
                            vtable_offset: Some(offset),
                            ..
                        },
                    ..
                },
            ) => Dword(offset),
            (
                TI_GET_VIRTUALBASECLASS,
                View::Child {
                    field: Field::Base { layout, .. },
                    ..
                },
            ) => Dword(u32::from(matches!(layout, BaseLayout::Virtual { .. }))),
            (
                TI_GET_INDIRECTVIRTUALBASECLASS,
                View::Child {
                    field: Field::Base { layout, .. },
                    ..
                },
            ) => Dword(u32::from(matches!(
                layout,
                BaseLayout::Virtual { indirect: true, .. }
            ))),
            (
                TI_GET_VIRTUALBASEPOINTEROFFSET
                | TI_GET_VIRTUALBASEDISPINDEX
                | TI_GET_VIRTUALBASETABLETYPE,
                View::Child {
                    field:
                        Field::Base {
                            layout:
                                BaseLayout::Virtual {
                                    pointer,
                                    pointer_offset,
                                    displacement_index,
                                    ..
                                },
                            ..
                        },
                    ..
                },
            ) => Dword(match request {
                TI_GET_VIRTUALBASEPOINTEROFFSET => pointer_offset,
                TI_GET_VIRTUALBASEDISPINDEX => displacement_index,
                _ => self.underlying(pointer)?,
            }),
            (
                TI_GET_NESTED | TI_GET_UDTKIND | TI_GET_VIRTUALTABLESHAPEID,
                View::Child {
                    field: Field::Base { ty, .. },
                    ..
                },
            ) => return self.query(self.underlying(ty)?, request),
            (TI_GET_CLASSPARENTID, View::Function(sig)) => {
                Dword(self.underlying(sig.class.ok_or(err::ERROR_NOT_SUPPORTED)?)?)
            }
            (
                TI_GET_CLASSPARENTID,
                View::Child {
                    parent,
                    field:
                        Field::Member { .. }
                        | Field::Method { .. }
                        | Field::Nested { .. }
                        | Field::Base { .. }
                        | Field::VTable(_),
                    ..
                },
            ) => Dword(parent),
            (TI_GET_NESTED, View::Named(d)) => Dword(u32::from(d.properties & 8 != 0)),
            (
                TI_GET_NESTED,
                View::Child {
                    field: Field::Nested { .. },
                    ..
                },
            ) => Dword(1),
            (TI_GET_SYMINDEX, _) => Dword(id),
            (TI_GET_LEXICALPARENT, View::Child { parent, .. }) => Dword(parent),
            (TI_GET_THISADJUST, View::Function(sig)) => {
                Dword(sig.adjust.ok_or(err::ERROR_NOT_SUPPORTED)?)
            }
            (
                TI_GET_UDTKIND,
                View::Named(Decl {
                    shape: Shape::Udt { kind, .. },
                    ..
                }),
            ) => Dword(kind),
            (TI_GET_CALLING_CONVENTION, View::Function(sig)) => Dword(sig.convention),
            (TI_GET_IS_REFERENCE, View::Pointer { reference, .. }) => Dword(u32::from(reference)),
            (TI_GET_OBJECTPOINTERTYPE, View::Function(sig)) => {
                Dword(self.underlying(sig.this_type.ok_or(err::ERROR_NOT_SUPPORTED)?)?)
            }
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        })
    }

    unsafe fn find_children(&self, id: DWORD, out: *mut u8) -> Result<()> {
        if inaccessible(out as usize, 8, false).is_some() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let count = out.cast::<DWORD>().read_unaligned();
        let start = out.add(4).cast::<DWORD>().read_unaligned();
        let children = self.child_ids(id)?;
        let end = start
            .checked_add(count)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        if end as usize > children.len()
            || inaccessible(out as usize, 8 + 4 * count as usize, true).is_some()
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        for (i, child) in (start..end).enumerate() {
            out.add(8 + 4 * i)
                .cast::<DWORD>()
                .write_unaligned(children.start + child);
        }
        Ok(())
    }
}

unsafe fn get_type_info(
    process: HANDLE,
    base: u64,
    id: DWORD,
    request: DWORD,
    out: *mut u8,
) -> Result<()> {
    if out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let (_, cache) = snapshot(process, base, None)?
        .pop()
        .ok_or(err::ERROR_NOT_FOUND)?;
    let table = cache.types.as_ref().ok_or(err::ERROR_NOT_FOUND)?;
    if request == TI_FINDCHILDREN {
        return table.find_children(id, out);
    }
    if request == TI_GTIEX_REQS_VALID || request_size(request).is_err() {
        // A known property absent from one particular type is a normal
        // debugger probe. Diagnose only unimplemented request kinds here.
        log::warn!("SymGetTypeInfo: unsupported type property {request}");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let result = table.query(id, request)?;
    if inaccessible(out as usize, result.size(), true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    result.write(out);
    Ok(())
}

pub unsafe extern "win64" fn SymGetTypeInfo(
    process: HANDLE,
    base: u64,
    id: ULONG,
    request: DWORD,
    out: LPVOID,
) -> BOOL {
    finish(get_type_info(process, base, id, request, out.cast()))
}

const TI_GTIEX_REQS_VALID: DWORD = 28;
const INFO_UNCACHED: DWORD = 1;
const INFO_CHILDREN: DWORD = 2;

// IMAGEHLP_GET_TYPE_INFO_PARAMS has an output-only region at +88. Keep
// those bytes uninitialized on input and publish the summary only on success.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Summary {
    matched: DWORD,
    filled: DWORD,
    tags: u64,
    valid: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    size: DWORD,
    flags: DWORD,
    num_ids: DWORD,
    ids: *const DWORD,
    filter: u64,
    num_reqs: DWORD,
    kinds: *const DWORD,
    offsets: *const usize,
    sizes: *const DWORD,
    stride: usize,
    buffer_size: usize,
    buffer: *mut u8,
    summary: std::mem::MaybeUninit<Summary>,
    num_valid: DWORD,
    valid: *mut u64,
}

const _: () = {
    assert!(std::mem::size_of::<Params>() == 128);
    assert!(std::mem::offset_of!(Params, summary) == 88);
    assert!(std::mem::offset_of!(Params, valid) == 120);
};

// A caller can repeat the same parent or long type name arbitrarily
// often, independently of the PDB's size. Bound the expanded ID work
// and the storage retained until a whole batch can be published.
const MAX_BATCH_BYTES: usize = 64 << 20;
const MAX_BATCH_IDS: usize = MAX_BATCH_BYTES / std::mem::size_of::<DWORD>();
type BatchCell = (*mut u8, Answer);

struct Request {
    kind: DWORD,
    offset: usize,
    size: usize,
}

fn request_size(kind: DWORD) -> Result<usize> {
    Ok(match kind {
        TI_GET_LENGTH | TI_GET_SYMNAME | TI_GTIEX_REQS_VALID => 8,
        TI_GET_VALUE => 24,
        TI_GET_SYMTAG
        | TI_GET_TYPE
        | TI_GET_TYPEID
        | TI_GET_BASETYPE
        | TI_GET_ARRAYINDEXTYPEID
        | TI_GET_DATAKIND
        | TI_GET_OFFSET
        | TI_GET_COUNT
        | TI_GET_CHILDRENCOUNT
        | TI_GET_BITPOSITION
        | TI_GET_VIRTUALBASECLASS
        | TI_GET_VIRTUALTABLESHAPEID
        | TI_GET_VIRTUALBASEPOINTEROFFSET
        | TI_GET_VIRTUALBASEOFFSET
        | TI_GET_VIRTUALBASEDISPINDEX
        | TI_GET_VIRTUALBASETABLETYPE
        | TI_GET_CLASSPARENTID
        | TI_GET_NESTED
        | TI_GET_SYMINDEX
        | TI_GET_LEXICALPARENT
        | TI_GET_THISADJUST
        | TI_GET_UDTKIND
        | TI_GET_CALLING_CONVENTION
        | TI_GET_IS_REFERENCE
        | TI_GET_INDIRECTVIRTUALBASECLASS
        | TI_GET_OBJECTPOINTERTYPE => 4,
        // Variable-size TI_FINDCHILDREN has a separate API. A batch selects
        // children with IMAGEHLP_GET_TYPE_INFO_CHILDREN.
        _ => return Err(err::ERROR_NOT_SUPPORTED),
    })
}

fn check_span<T>(ptr: *const T, count: usize, write: bool) -> Result<usize> {
    let bytes = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if bytes != 0
        && (ptr.is_null()
            || bytes > isize::MAX as usize
            || (ptr as usize).checked_add(bytes).is_none()
            || inaccessible(ptr as usize, bytes, write).is_some())
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(bytes)
}

fn overlap(a: usize, alen: usize, b: usize, blen: usize) -> bool {
    alen != 0 && blen != 0 && a < b.saturating_add(blen) && b < a.saturating_add(alen)
}

impl Params {
    unsafe fn requests(&self) -> Result<Vec<Request>> {
        if self.flags & !(INFO_UNCACHED | INFO_CHILDREN) != 0 {
            return Err(err::ERROR_INVALID_FLAGS);
        }
        let n = self.num_reqs as usize;
        if self.num_ids == 0 || !(1..=64).contains(&n) || self.stride == 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if self.num_ids as usize > MAX_BATCH_IDS {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        check_span(self.ids, self.num_ids as usize, false)?;
        check_span(self.kinds, n, false)?;
        check_span(self.offsets, n, false)?;
        check_span(self.sizes, n, false)?;
        let mut requests = Vec::<Request>::with_capacity(n);
        for i in 0..n {
            let kind = self.kinds.add(i).read_unaligned();
            let offset = self.offsets.add(i).read_unaligned();
            let size = self.sizes.add(i).read_unaligned() as usize;
            let Ok(required) = request_size(kind) else {
                log::warn!("SymGetTypeInfoEx: unsupported batch property {kind}");
                return Err(err::ERROR_NOT_SUPPORTED);
            };
            if size != required
                || offset.checked_add(size).is_none_or(|end| end > self.stride)
                || requests
                    .iter()
                    .any(|other| overlap(offset, size, other.offset, other.size))
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            requests.push(Request { kind, offset, size });
        }
        Ok(requests)
    }

    unsafe fn select(&self, table: &TypeTable) -> Result<(Summary, Vec<DWORD>)> {
        let mut summary = Summary::default();
        let mut ids = Vec::new();
        let capacity = self.buffer_size / self.stride;
        let max_rows =
            MAX_BATCH_BYTES / (self.num_reqs as usize * std::mem::size_of::<BatchCell>());
        let mut visits = MAX_BATCH_IDS;
        let mut consider = |id| -> Result<()> {
            visits = visits.checked_sub(1).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            let bit = 1u64 << table.view(id)?.tag()?;
            summary.tags |= bit;
            if self.filter == 0 || self.filter & bit != 0 {
                summary.matched = summary
                    .matched
                    .checked_add(1)
                    .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
                if ids.len() < capacity {
                    if ids.len() >= max_rows {
                        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
                    }
                    ids.try_reserve(1)
                        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                    ids.push(id);
                }
            }
            Ok(())
        };
        for i in 0..self.num_ids as usize {
            let id = self.ids.add(i).read_unaligned();
            if self.flags & INFO_CHILDREN != 0 {
                for child in table.child_ids(id)? {
                    consider(child)?;
                }
            } else {
                consider(id)?;
            }
        }
        summary.filled = ids.len() as DWORD;
        Ok((summary, ids))
    }

    fn validate_outputs(&self, params: usize, count: usize) -> Result<()> {
        let bytes = check_span(self.buffer, count * self.stride, true)?;
        let valid_bytes = if self.valid.is_null() {
            0
        } else {
            check_span(self.valid, count.min(self.num_valid as usize), true)?
        };
        let buf = self.buffer as usize;
        let valid = self.valid as usize;
        let len = std::mem::size_of::<Params>();
        if overlap(params, len, buf, bytes)
            || overlap(params, len, valid, valid_bytes)
            || overlap(buf, bytes, valid, valid_bytes)
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(())
    }
}

unsafe fn get_type_info_ex(
    process: HANDLE,
    base: u64,
    raw: *mut u8,
    stage_limit: usize,
) -> Result<()> {
    check_span(raw, 4, false)?;
    if raw.cast::<DWORD>().read_unaligned() < std::mem::size_of::<Params>() as DWORD {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    check_span(raw.cast::<Params>(), 1, false)?;
    check_span(
        raw.add(std::mem::offset_of!(Params, summary))
            .cast::<Summary>(),
        1,
        true,
    )?;
    let params = raw.cast::<Params>().read_unaligned();
    let requests = params.requests()?;
    let (_, cache) = snapshot(process, base, None)?
        .pop()
        .ok_or(err::ERROR_NOT_FOUND)?;
    let table = cache.types.as_ref().ok_or(err::ERROR_NOT_FOUND)?;
    let (mut summary, ids) = params.select(table)?;
    params.validate_outputs(raw as usize, ids.len())?;
    // No query results are cached, including with INFO_UNCACHED. Stage
    // all cells first, so malformed metadata and allocation failures
    // cannot publish a partial set of allocated names.
    let mask_count = if params.valid.is_null() {
        0
    } else {
        ids.len().min(params.num_valid as usize)
    };
    let capacity = ids
        .len()
        .checked_mul(requests.len())
        .and_then(|n| n.checked_add(mask_count))
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut name_budget = stage_limit
        .checked_sub(capacity.saturating_mul(std::mem::size_of::<BatchCell>()))
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut writes = Vec::<BatchCell>::new();
    writes
        .try_reserve_exact(capacity)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for (row, id) in ids.into_iter().enumerate() {
        let out = params.buffer.add(row * params.stride);
        let mut valid = 0u64;
        for (column, request) in requests.iter().enumerate() {
            if request.kind != TI_GTIEX_REQS_VALID {
                match table.query(id, request.kind) {
                    Ok(value) => {
                        if let Answer::Name(name) = &value {
                            name_budget = name_budget
                                .checked_sub(name.bytes)
                                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
                        }
                        writes.push((out.add(request.offset), value));
                    }
                    Err(err::ERROR_NOT_SUPPORTED) => continue,
                    Err(error) => return Err(error),
                }
            }
            valid |= 1u64 << column;
        }
        for request in &requests {
            if request.kind == TI_GTIEX_REQS_VALID {
                writes.push((out.add(request.offset), Answer::Qword(valid)));
            }
        }
        if row < mask_count {
            writes.push((params.valid.add(row).cast(), Answer::Qword(valid)));
        }
        summary.valid = if row == 0 {
            valid
        } else {
            summary.valid & valid
        };
    }
    for (out, value) in writes {
        value.write(out);
    }
    raw.add(std::mem::offset_of!(Params, summary))
        .cast::<Summary>()
        .write_unaligned(summary);
    Ok(())
}

pub unsafe extern "win64" fn SymGetTypeInfoEx(process: HANDLE, base: u64, params: *mut u8) -> BOOL {
    finish(get_type_info_ex(process, base, params, MAX_BATCH_BYTES))
}

#[cfg(test)]
mod tests {
    use super::super::{
        parse_pdb_line_cache, proc_key, sym_table,
        symbols::{install_module, ModuleInfo},
        tests::build_minimal_pdb_with_id,
        SymCleanup, SymInitialize, SymModule, SymUnloadModule64,
    };
    use super::*;
    use std::ptr::{addr_of_mut, null, null_mut};

    const BASE: u64 = 0x1_4567_0000;
    const RECORD: u32 = 0x1006;
    const MODE: u32 = 0x1008;

    fn pad(record: &mut Vec<u8>) {
        for n in (1..=(4 - record.len() % 4) % 4).rev() {
            record.push(0xf0 + n as u8);
        }
    }

    fn push_record(data: &mut Vec<u8>, leaf: u16, body: &[u8]) {
        let offset = data.len();
        data.extend_from_slice(&[0; 2]);
        data.extend_from_slice(&leaf.to_le_bytes());
        data.extend_from_slice(body);
        pad(data);
        let len = (data.len() - offset - 2) as u16;
        data[offset..offset + 2].copy_from_slice(&len.to_le_bytes());
    }

    fn member(body: &mut Vec<u8>, ty: u32, offset: u16, name: &str) {
        body.extend_from_slice(&LF_MEMBER.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&ty.to_le_bytes());
        body.extend_from_slice(&offset.to_le_bytes());
        body.extend_from_slice(name.as_bytes());
        body.push(0);
        pad(body);
    }

    fn tpi() -> Vec<u8> {
        let mut stream = vec![0; 56];
        for (off, value) in [
            (0, 20040203u32),
            (4, 56),
            (8, 0x1000),
            (12, MODE + 1),
            (20, u32::MAX),
        ] {
            stream[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        // A self-referential structure with a split field list.
        let mut decl = vec![0; 18];
        decl[2] = 0x80;
        decl.extend_from_slice(b"Record\0");
        push_record(&mut stream, LF_STRUCTURE, &decl);
        push_record(&mut stream, LF_POINTER, &[0, 16, 0, 0, 12, 0, 1, 0]);
        push_record(
            &mut stream,
            LF_ARRAY,
            &[0x74, 0, 0, 0, 0x23, 0, 0, 0, 12, 0, 0],
        );
        push_record(&mut stream, LF_BITFIELD, &[0x75, 0, 0, 0, 5, 3]);
        let mut fields = Vec::new();
        member(&mut fields, 0x1002, 8, "values");
        member(&mut fields, 0x1001, 24, "next");
        push_record(&mut stream, LF_FIELDLIST, &fields);
        fields.clear();
        member(&mut fields, 0x74, 0, "value");
        member(&mut fields, 0x1003, 4, "flags");
        fields.extend_from_slice(&LF_INDEX.to_le_bytes());
        fields.extend_from_slice(&[0, 0, 4, 16, 0, 0]);
        push_record(&mut stream, LF_FIELDLIST, &fields);
        decl[0] = 4;
        decl[2] = 0;
        decl[4..8].copy_from_slice(&0x1005u32.to_le_bytes());
        decl[16] = 32;
        push_record(&mut stream, LF_STRUCTURE, &decl);
        fields.clear();
        for (name, value) in [("On", 1i32), ("Off", -7)] {
            fields.extend_from_slice(&LF_ENUMERATE.to_le_bytes());
            fields.extend_from_slice(&[3, 0, 3, 0x80]); // public, LF_LONG
            fields.extend_from_slice(&value.to_le_bytes());
            fields.extend_from_slice(name.as_bytes());
            fields.push(0);
            pad(&mut fields);
        }
        push_record(&mut stream, LF_FIELDLIST, &fields);
        let mut mode = vec![2, 0, 8, 0, 0x74, 0, 0, 0, 7, 16, 0, 0];
        mode.extend_from_slice("Modeπ\0".as_bytes());
        push_record(&mut stream, LF_ENUM, &mode);
        let length = (stream.len() - 56) as DWORD;
        stream[16..20].copy_from_slice(&length.to_le_bytes());
        stream
    }

    #[test]
    fn ipi_scope_expands_ordered_shared_fragments_and_rejects_cycles() {
        fn records(rows: &[(u16, &[u8])]) -> TypeTable {
            let mut bytes = tpi()[..56].to_vec();
            for (kind, body) in rows {
                push_record(&mut bytes, *kind, body);
            }
            let limit = 0x1000 + rows.len() as DWORD;
            let length = (bytes.len() - 56) as DWORD;
            bytes[12..16].copy_from_slice(&limit.to_le_bytes());
            bytes[16..20].copy_from_slice(&length.to_le_bytes());
            TypeTable::framed(bytes).unwrap()
        }
        let types = records(&[
            (LF_ARGLIST, &[0; 4]),
            (LF_PROCEDURE, &[3, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0]),
        ]);
        let ids = IdTable(records(&[
            (0x1605, b"\0\0\0\0alpha::\0"),
            (0x1605, b"\0\0\0\0\xcf\0"),
            (0x1604, &[2, 0, 0, 0, 0, 16, 0, 0, 1, 16, 0, 0]),
            (0x1605, b"\x02\x10\0\0\x80::\0"),
            (0x1604, &[2, 0, 0, 0, 3, 16, 0, 0, 0, 16, 0, 0]),
            (0x1605, b"\x04\x10\0\0beta\0"),
            (0x1601, b"\x05\x10\0\0\x01\x10\0\0read\0"),
            (0x1604, &[1, 0, 0, 0, 8, 16, 0, 0]),
            (0x1605, b"\x07\x10\0\0cycle\0"),
            (0x1604, &[2, 0, 0, 0, 0, 16, 0, 0]),
            (0x1605, b"\x09\x10\0\0bad-count\0"),
            (0x1605, b"\x00\x10\0\0wrong-leaf\0"),
        ]));
        assert_eq!(
            ids.function(&types, 0x1006),
            Some((0x1001, "alpha::π::alpha::beta::read".to_owned()))
        );
        assert_eq!(ids.direct_function(0x1006), None);
        let flat = IdTable(records(&[
            (0x1601, b"\0\0\0\0\x01\x10\0\0direct\0"),
            (0x1602, b"\0\0\0\0\x01\x10\0\0method\0"),
            (0x1601, b"\0\0\0\0\x01\x10\0\0\0"),
            (0x1601, b"\0\0\0\0"),
        ]));
        assert_eq!(flat.direct_function(0x1000), Some((0x1001, "direct")));
        for id in 0x1001..=0x1004 {
            assert_eq!(flat.direct_function(id), None);
        }
        for id in [0x1001, 0x1008, 0x100a, 0x100b, 0x100c] {
            assert!(ids.scope(id).is_none());
        }
    }

    fn type_only_pdb() -> Vec<u8> {
        let mut pdb = build_minimal_pdb_with_id("demo.c", 0x200, 10, [7; 16], 2);
        let msf = MsfFile::parse(&pdb).unwrap();
        let block = msf.block_size;
        let dbi = msf.streams[3].1[0] as usize * block;
        let dir = 2 * block;
        let new_page = (pdb.len() / block) as DWORD;
        let stream = tpi();
        assert!(stream.len() <= block);
        // Supply stream #2 and leave stream #6 unreferenced by DBI.
        pdb[dbi + 108..dbi + 112].copy_from_slice(&0u32.to_le_bytes());
        pdb[40..44].copy_from_slice(&(new_page + 1).to_le_bytes());
        pdb[44..48].copy_from_slice(&56u32.to_le_bytes());
        pdb[dir + 12..dir + 16].copy_from_slice(&(stream.len() as DWORD).to_le_bytes());
        pdb.copy_within(dir + 36..dir + 52, dir + 40);
        pdb[dir + 36..dir + 40].copy_from_slice(&new_page.to_le_bytes());
        pdb.extend_from_slice(&stream);
        pdb.resize((new_page as usize + 1) * block, 0);
        pdb
    }

    #[test]
    fn omap_disables_untranslated_addresses_without_discarding_types() {
        let mut pdb = type_only_pdb();
        let msf = MsfFile::parse(&pdb).unwrap();
        let dbi = msf.streams[3].1[0] as usize * msf.block_size;
        let debug = dbi + msf.streams[3].0 - 12;
        let size = msf.streams[6].0 as DWORD;
        pdb[dbi + 108..dbi + 112].copy_from_slice(&size.to_le_bytes());
        let intact = parse_pdb_line_cache(&pdb, &[], None).unwrap();
        assert_eq!(intact.lines.len(), 1);
        pdb[debug + 8..debug + 10].copy_from_slice(&5u16.to_le_bytes());
        let remapped = parse_pdb_line_cache(&pdb, &[], None).unwrap();
        assert!(remapped.lines.is_empty());
        assert_eq!(remapped.types.unwrap().length(RECORD), Some(32));
    }

    struct Fixture(HANDLE);

    impl Fixture {
        fn new(process: usize) -> Self {
            let fixture = Self(process as HANDLE);
            let pdb = type_only_pdb();
            assert!(parse_pdb_line_cache(&pdb, &[], Some(([7; 16], 3))).is_none());
            let cache = parse_pdb_line_cache(&pdb, &[], Some(([7; 16], 2))).unwrap();
            assert!(cache.lines.is_empty());
            let module = SymModule {
                base: BASE,
                size: 0x4000,
                module_name: "demo".into(),
                image_name: "demo.pdb".into(),
            };
            let info = ModuleInfo {
                alias: Some("example".into()),
                ..Default::default()
            };
            unsafe {
                assert_eq!(SymInitialize(fixture.0, c"".as_ptr().cast(), FALSE), TRUE);
            }
            assert_eq!(
                install_module(fixture.0, module, info, Vec::new(), Some(cache)),
                Ok(BASE)
            );
            fixture
        }

        unsafe fn dword(&self, id: DWORD, request: DWORD) -> DWORD {
            let mut buf = [0xabu8; 6];
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(
                SymGetTypeInfo(self.0, BASE, id, request, out.cast()),
                TRUE,
                "{id:x} {request}"
            );
            assert_eq!((buf[0], buf[5]), (0xab, 0xab));
            out.cast::<u32>().read_unaligned()
        }

        unsafe fn children(&self, id: DWORD) -> Vec<DWORD> {
            let count = self.dword(id, TI_GET_CHILDRENCOUNT);
            let mut params = vec![0; 2 + count as usize];
            params[0] = count;
            assert_eq!(
                SymGetTypeInfo(
                    self.0,
                    BASE,
                    id,
                    TI_FINDCHILDREN,
                    params.as_mut_ptr().cast()
                ),
                TRUE
            );
            params.split_off(2)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            sym_table().lock().unwrap().remove(&proc_key(self.0));
        }
    }

    #[test]
    fn unaligned_tpi_lookup_has_real_indexes_sizes_and_localalloc_names() {
        use crate::kernel32::memory::LocalFree;
        let state = Fixture::new(0x711001);
        let mut bytes = [0xccccccccccccccccu64; 16];
        unsafe {
            let out = bytes.as_mut_ptr().cast::<u8>().add(1);
            let u32_at = |n: usize| out.add(n).cast::<u32>().read_unaligned();
            out.cast::<DWORD>().write_unaligned(88);
            out.add(80).cast::<DWORD>().write_unaligned(8);
            assert_eq!(
                SymGetTypeFromName(state.0, BASE, c"Record".as_ptr().cast(), out),
                TRUE
            );
            assert_eq!(
                (u32_at(4), u32_at(24), u32_at(28), u32_at(72)),
                (RECORD, RECORD, 32, TAG_UDT)
            );
            assert_eq!(out.add(32).cast::<u64>().read_unaligned(), BASE);
            assert_eq!(crate::strings::from_ansi(out.add(84)), "Record");
            assert_eq!((u32_at(76), u32_at(80), out.add(91).read()), (6, 8, 0xcc));
            let mut input = [0u16; 10];
            let name = input.as_mut_ptr().cast::<u8>().add(1).cast();
            crate::strings::write_wide_z(name, 9, "Modeπ");
            assert_eq!(SymGetTypeFromNameW(state.0, BASE, name, out), TRUE);
            assert_eq!(
                (u32_at(4), u32_at(28), u32_at(72), u32_at(76)),
                (MODE, 4, TAG_ENUM, 5)
            );
            assert_eq!(crate::strings::from_wide(out.add(84).cast()), "Modeπ");
            assert_eq!((out.sub(1).read(), out.add(96).read()), (0xcc, 0xcc));
            assert_eq!(state.dword(MODE, TI_GET_NESTED), 1);
            assert_eq!(state.dword(RECORD, TI_GET_UDTKIND), 0);
            let mut result = null_mut::<u16>();
            assert_eq!(
                SymGetTypeInfo(
                    state.0,
                    BASE,
                    MODE,
                    TI_GET_SYMNAME,
                    addr_of_mut!(result).cast()
                ),
                TRUE
            );
            assert_eq!(SymCleanup(state.0), TRUE);
            assert_eq!(crate::strings::from_wide(result), "Modeπ");
            assert!(LocalFree(result.cast()).is_null());
            assert_eq!(
                SymGetTypeFromName(state.0, BASE, c"Record".as_ptr().cast(), out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn child_slices_resolve_fields_bit_offsets_arrays_and_signed_constants() {
        let state = Fixture::new(0x711002);
        unsafe {
            let fields = state.children(RECORD);
            assert_eq!(fields.len(), 4);
            assert_eq!(state.dword(fields[0], TI_GET_DATAKIND), 7);
            assert_eq!(state.dword(fields[0], TI_GET_TYPEID), 0x74);
            assert_eq!(state.dword(0x74, TI_GET_BASETYPE), 6);
            assert_eq!(state.dword(fields[1], TI_GET_OFFSET), 4);
            assert_eq!(state.dword(fields[1], TI_GET_BITPOSITION), 3);
            assert_eq!(state.dword(fields[1], TI_GET_TYPE), 0x75);
            let mut length = 0u64;
            assert_eq!(
                SymGetTypeInfo(
                    state.0,
                    BASE,
                    fields[1],
                    TI_GET_LENGTH,
                    addr_of_mut!(length).cast()
                ),
                TRUE
            );
            assert_eq!(length, 5);
            let array = state.dword(fields[2], TI_GET_TYPEID);
            assert_eq!(state.dword(array, TI_GET_ARRAYINDEXTYPEID), 0x23);
            assert_eq!(state.dword(array, TI_GET_COUNT), 3);
            let pointer = state.dword(fields[3], TI_GET_TYPEID);
            assert_eq!(state.dword(pointer, TI_GET_TYPEID), RECORD);
            assert_eq!(state.dword(pointer, TI_GET_IS_REFERENCE), 0);
            let mut slice = [2u32, 1, 0, 0, 0xcccccccc];
            assert_eq!(
                SymGetTypeInfo(
                    state.0,
                    BASE,
                    RECORD,
                    TI_FINDCHILDREN,
                    slice.as_mut_ptr().cast()
                ),
                TRUE
            );
            assert_eq!(slice, [2, 1, fields[1], fields[2], 0xcccccccc]);
            let values = state.children(MODE);
            assert_eq!(values.len(), 2);
            let mut value = [0xccccccccccccccccu64; 4];
            assert_eq!(
                SymGetTypeInfo(
                    state.0,
                    BASE,
                    values[1],
                    TI_GET_VALUE,
                    value.as_mut_ptr().cast()
                ),
                TRUE
            );
            assert_eq!(value[0], 3); // VT_I4
            assert_eq!(value[1] as i32, -7);
            assert_eq!(value[3], 0xcccccccccccccccc);
        }
    }

    #[derive(Default)]
    struct Capture {
        process: Option<HANDLE>,
        unloaded: BOOL,
        wide: bool,
        stop: bool,
        rows: Vec<(DWORD, String, DWORD)>,
    }

    unsafe extern "win64" fn capture(out: *mut u8, size: DWORD, context: LPVOID) -> BOOL {
        let log = &mut *context.cast::<Capture>();
        let index = out.add(4).cast::<DWORD>().read_unaligned();
        let name = if log.wide {
            crate::strings::from_wide(out.add(84).cast())
        } else {
            crate::strings::from_ansi(out.add(84))
        };
        log.rows.push((index, name, size));
        if let Some(process) = log.process.take() {
            log.unloaded = SymUnloadModule64(process, BASE);
        }
        (!log.stop) as BOOL
    }

    #[test]
    fn inaccessible_type_callbacks_fail_before_dispatch() {
        let state = Fixture::new(0x711088);
        let bad = 1usize as LPCVOID;
        unsafe {
            assert_eq!(SymEnumTypes(state.0, BASE, bad, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mask = crate::strings::to_wide_z("Rec*");
            assert_eq!(
                SymEnumTypesByNameW(state.0, BASE, mask.as_ptr(), bad, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn public_type_search_respects_case_options_and_preserves_original_spelling() {
        use super::super::OPTIONS;
        use std::sync::atomic::Ordering::Relaxed;

        struct Restore(DWORD);
        impl Drop for Restore {
            fn drop(&mut self) {
                OPTIONS.store(self.0, Relaxed);
            }
        }
        let _restore = Restore(OPTIONS.fetch_and(!1, Relaxed));
        let state = Fixture::new(0x711089);
        let mut raw = [0xccu8; 154];
        let mut log = Capture {
            wide: true,
            ..Default::default()
        };
        let query = crate::strings::to_wide_z("mODEΠ");
        let mask = crate::strings::to_wide_z("demo!m*Π");
        let ctx = addr_of_mut!(log).cast();
        unsafe {
            let out = raw.as_mut_ptr().add(1);
            out.cast::<DWORD>().write_unaligned(88);
            out.add(80).cast::<DWORD>().write_unaligned(32);
            let before = raw;
            assert_eq!(
                SymGetTypeFromNameW(state.0, BASE, query.as_ptr(), out),
                FALSE
            );
            assert_eq!(
                SymGetTypeFromName(state.0, BASE, c"RECORD".as_ptr().cast(), out),
                FALSE
            );
            assert_eq!(raw, before);
            assert_eq!(
                SymEnumTypesByNameW(state.0, 0, mask.as_ptr(), capture as LPCVOID, ctx),
                TRUE
            );
            assert!(log.rows.is_empty());

            OPTIONS.fetch_or(1, Relaxed);
            assert_eq!(
                SymGetTypeFromNameW(state.0, BASE, query.as_ptr(), out),
                TRUE
            );
            assert_eq!(out.add(4).cast::<DWORD>().read_unaligned(), MODE);
            assert_eq!(crate::strings::from_wide(out.add(84).cast()), "Modeπ");
            assert_eq!(
                SymGetTypeFromName(state.0, BASE, c"RECORD".as_ptr().cast(), out),
                TRUE
            );
            assert_eq!(out.add(4).cast::<DWORD>().read_unaligned(), RECORD);
            assert_eq!(crate::strings::from_ansi(out.add(84)), "Record");
            assert_eq!(
                SymEnumTypesByNameW(state.0, 0, mask.as_ptr(), capture as LPCVOID, ctx),
                TRUE
            );
            assert_eq!(log.rows, [(MODE, "Modeπ".into(), 4)]);
            assert_eq!((raw[0], raw[153]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn enum_types_masks_stop_and_reentrant_unload_hold_a_stable_snapshot() {
        let state = Fixture::new(0x711003);
        let mut log = Capture {
            stop: true,
            ..Default::default()
        };
        let cb = capture as LPCVOID;
        let ctx = addr_of_mut!(log).cast();
        unsafe {
            assert_eq!(SymEnumTypes(state.0, BASE, cb, ctx), TRUE);
            assert_eq!(log.rows, [(RECORD, "Record".into(), 32)]);
            log.rows.clear();
            assert_eq!(
                SymEnumTypesByName(state.0, 0, c"EXAMPLE!Mo*".as_ptr().cast(), cb, ctx),
                TRUE
            );
            assert_eq!(log.rows, [(MODE, "Modeπ".into(), 4)]);
            log.rows.clear();
            assert_eq!(
                SymEnumTypesByName(state.0, 0, c"!demo".as_ptr().cast(), cb, ctx),
                TRUE
            );
            assert_eq!(log.rows, [(RECORD, "Record".into(), 32)]);
            log.rows.clear();
            log.wide = true;
            let mask = crate::strings::to_wide_z("Rec?rd");
            assert_eq!(
                SymEnumTypesByNameW(state.0, BASE, mask.as_ptr(), cb, ctx),
                TRUE
            );
            assert_eq!(log.rows, [(RECORD, "Record".into(), 32)]);
            log.rows.clear();
            log.stop = false;
            log.process = Some(state.0);
            assert_eq!(SymEnumTypesW(state.0, BASE, cb, ctx), TRUE);
            assert_eq!(log.unloaded, TRUE);
            assert_eq!(
                log.rows,
                [(RECORD, "Record".into(), 32), (MODE, "Modeπ".into(), 4)]
            );
            assert_eq!(SymEnumTypesW(state.0, BASE, cb, ctx), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
        }
    }

    // A class with a vtable, a virtual base, overloaded methods, an alias
    // and a nested enum. Each overload counts as a separate child.
    fn class_stream() -> Vec<u8> {
        let mut stream = tpi();
        push_record(&mut stream, LF_VTSHAPE, &[2, 0, 0x55]); // 1009
        push_record(&mut stream, LF_POINTER, &[9, 16, 0, 0, 12, 0, 1, 0]);
        let mut decl = vec![0; 18];
        decl[2] = 0x80;
        decl.extend_from_slice(b"Derived\0");
        push_record(&mut stream, LF_STRUCTURE, &decl); // 100b
        push_record(&mut stream, LF_POINTER, &[11, 16, 0, 0, 12, 0, 1, 0]);
        push_record(&mut stream, LF_ARGLIST, &[1, 0, 0, 0, 0x74, 0, 0, 0]);
        let mut method = [0u8; 24];
        method[0] = 0x74;
        method[4..8].copy_from_slice(&0x100bu32.to_le_bytes());
        method[8..12].copy_from_slice(&0x100cu32.to_le_bytes());
        push_record(&mut stream, LF_MFUNCTION, &method); // 100e
        method[14] = 1;
        method[16..20].copy_from_slice(&0x100du32.to_le_bytes());
        push_record(&mut stream, LF_MFUNCTION, &method);
        push_record(
            &mut stream,
            LF_METHODLIST,
            &[
                0x13, 0, 0, 0, 14, 16, 0, 0, 0, 0, 0, 0, 0x1b, 0, 0, 0, 15, 16, 0, 0, 8, 0, 0, 0,
            ],
        );
        push_record(&mut stream, LF_POINTER, &[0x74, 0, 0, 0, 12, 0, 1, 0]);
        let mut mode = vec![2, 0, 8, 0, 0x74, 0, 0, 0, 7, 16, 0, 0];
        mode.extend_from_slice(b"Derived::Mode\0");
        push_record(&mut stream, LF_ENUM, &mode); // 1012

        let mut fields = Vec::new();
        fields.extend_from_slice(&LF_VFUNCTAB.to_le_bytes());
        fields.extend_from_slice(&[0, 0, 10, 16, 0, 0]);
        fields.extend_from_slice(&LF_VBCLASS.to_le_bytes());
        fields.extend_from_slice(&[3, 0, 0, 16, 0, 0, 17, 16, 0, 0, 8, 0, 2, 0]);
        fields.extend_from_slice(&LF_METHOD.to_le_bytes());
        fields.extend_from_slice(&[2, 0, 16, 16, 0, 0]);
        fields.extend_from_slice(b"load\0");
        pad(&mut fields);
        for (id, name) in [(0x21u32, "Short"), (0x1012, "Mode")] {
            fields.extend_from_slice(&LF_NESTTYPE.to_le_bytes());
            fields.extend_from_slice(&[0, 0]);
            fields.extend_from_slice(&id.to_le_bytes());
            fields.extend_from_slice(name.as_bytes());
            fields.push(0);
            pad(&mut fields);
        }
        push_record(&mut stream, LF_FIELDLIST, &fields);
        decl[0] = 6;
        decl[2] = 0x10;
        decl[4..8].copy_from_slice(&0x1013u32.to_le_bytes());
        decl[12..16].copy_from_slice(&0x1009u32.to_le_bytes());
        decl[16] = 64;
        push_record(&mut stream, LF_STRUCTURE, &decl);
        let length = (stream.len() - 56) as DWORD;
        stream[12..16].copy_from_slice(&0x1015u32.to_le_bytes());
        stream[16..20].copy_from_slice(&length.to_le_bytes());
        stream
    }

    #[test]
    fn interface_bases_vfptr_offsets_and_attributed_aliases_keep_their_layout() {
        let mut stream = class_stream();
        let mut decl = vec![0; 18];
        decl[16] = 8;
        decl.extend_from_slice(b"Reader\0");
        push_record(&mut stream, LF_INTERFACE, &decl); // 1015
        let mut fields = LF_BINTERFACE.to_le_bytes().to_vec();
        fields.extend_from_slice(&[3, 0, 0x15, 16, 0, 0, 8, 0]);
        pad(&mut fields);
        fields.extend_from_slice(&LF_VFUNCOFF.to_le_bytes());
        fields.extend_from_slice(&[0, 0, 10, 16, 0, 0, 4, 0, 0, 0]);
        fields.extend_from_slice(&LF_NESTTYPEEX.to_le_bytes());
        fields.extend_from_slice(&[3, 0, 0x79, 0, 0, 0]);
        fields.extend_from_slice(b"Big\0");
        push_record(&mut stream, LF_FIELDLIST, &fields);
        decl.truncate(18);
        decl[0] = 3;
        decl[4..8].copy_from_slice(&0x1016u32.to_le_bytes());
        decl[16] = 16;
        decl.extend_from_slice(b"Duplex\0");
        push_record(&mut stream, LF_INTERFACE, &decl); // 1017
        let length = (stream.len() - 56) as DWORD;
        stream[12..16].copy_from_slice(&0x1018u32.to_le_bytes());
        stream[16..20].copy_from_slice(&length.to_le_bytes());
        let table = TypeTable::parse(stream).unwrap();
        let value = |id, req| match table.query(id, req).unwrap() {
            Answer::Dword(v) => v,
            _ => panic!("unexpected result layout"),
        };
        let children = table.child_ids(0x1017).unwrap();
        assert_eq!(children.len(), 3);
        let base = children.start;
        assert_eq!(value(0x1017, TI_GET_UDTKIND), 3);
        assert_eq!(value(base, TI_GET_SYMTAG), 33);
        assert_eq!(value(base, TI_GET_TYPEID), 0x1015);
        assert_eq!(value(base, TI_GET_OFFSET), 8);
        assert_eq!(value(base, TI_GET_UDTKIND), 3);
        assert_eq!(value(base + 1, TI_GET_SYMTAG), 25);
        assert_eq!(value(base + 1, TI_GET_TYPEID), 0x1009);
        assert_eq!(value(base + 2, TI_GET_SYMTAG), TAG_TYPEDEF);
        assert_eq!(value(base + 2, TI_GET_TYPEID), 0x79);
        assert_eq!(table.length(base + 2), Some(16));
        for (ty, kind, bytes) in [
            (0x68, 6, 1),
            (0x69, 7, 1),
            (0x78, 6, 16),
            (0x79, 7, 16),
            (0x34, 10, 16),
            (0x44, 8, 6),
            (0x45, 8, 4),
        ] {
            assert_eq!(value(ty, TI_GET_BASETYPE), kind);
            assert_eq!(table.length(ty), Some(bytes));
        }
        let mut truncated = Cursor(&fields[12..20]);
        assert!(matches!(
            Field::parse(&mut truncated),
            Err(err::ERROR_INVALID_DATA)
        ));
    }

    #[test]
    fn virtual_bases_vtables_overloads_and_nested_types_follow_their_own_records() {
        let stream = class_stream();
        let table = TypeTable::parse(stream.clone()).unwrap();
        let derived = 0x1014;
        let value = |id, req| match table.query(id, req).unwrap() {
            Answer::Dword(value) => value,
            _ => panic!("wrong property type"),
        };
        let range = table.child_ids(derived).unwrap();
        assert_eq!(range.len(), 6);
        let first = range.start;
        assert_eq!(value(derived, TI_GET_VIRTUALTABLESHAPEID), 0x1009);
        assert_eq!(value(0x1009, TI_GET_COUNT), 2);
        assert_eq!(value(first, TI_GET_SYMTAG), 25);
        assert_eq!(value(first, TI_GET_TYPEID), 0x1009);
        let base = first + 1;
        assert_eq!(value(base, TI_GET_TYPEID), RECORD);
        assert_eq!(value(base, TI_GET_VIRTUALBASECLASS), 1);
        assert_eq!(value(base, TI_GET_INDIRECTVIRTUALBASECLASS), 0);
        assert_eq!(value(base, TI_GET_VIRTUALBASEPOINTEROFFSET), 8);
        assert_eq!(value(base, TI_GET_VIRTUALBASETABLETYPE), 0x1011);
        assert_eq!(value(base, TI_GET_VIRTUALBASEDISPINDEX), 2);
        assert!(matches!(
            table.query(base, TI_GET_OFFSET),
            Err(err::ERROR_NOT_SUPPORTED)
        ));
        for slot in 0..2 {
            let method = first + 2 + slot;
            let ty = value(method, TI_GET_TYPEID);
            assert_eq!(ty, 0x100e + slot);
            assert_eq!(value(ty, TI_GET_COUNT), slot);
            assert_eq!(value(ty, TI_GET_CLASSPARENTID), derived);
            assert_eq!(value(method, TI_GET_VIRTUALBASEOFFSET), 8 * slot);
        }
        let alias = first + 4;
        assert_eq!(value(alias, TI_GET_SYMTAG), TAG_TYPEDEF);
        assert_eq!(value(alias, TI_GET_TYPEID), 0x21);
        let nested = first + 5;
        assert_eq!(value(nested, TI_GET_SYMTAG), TAG_ENUM);
        assert_eq!(value(nested, TI_GET_CLASSPARENTID), derived);
        assert_eq!(table.child_ids(nested), table.child_ids(0x1012));
        assert_eq!(value(nested, TI_GET_CHILDRENCOUNT), 2);

        // Reject invalid method padding and both mismatched group counts.
        // Neither case may leave partially registered child identities.
        for (position, byte) in [
            (table.offsets[16] + 6, 1),
            (table.offsets[19] + 4 + 8 + 16 + 2, 1),
            (table.offsets[19] + 4 + 8 + 16 + 2, 3),
        ] {
            let mut data = stream.clone();
            data[position as usize] = byte;
            let broken = TypeTable::parse(data).unwrap();
            assert_eq!(broken.child_ids(derived), Err(err::ERROR_INVALID_DATA));
            assert!(broken.children.lock().unwrap().entries.is_empty());
        }
    }

    #[test]
    fn global_alias_and_modifier_walks_have_one_shared_depth_limit() {
        for leaf in [LF_ALIAS, LF_MODIFIER, 0] {
            let mut stream = tpi();
            let mut target = 0x74u32;
            for i in 0..MAX_TYPE_DEPTH {
                let mut data = target.to_le_bytes().to_vec();
                if leaf == LF_ALIAS || (leaf == 0 && i % 2 == 0) {
                    data.extend_from_slice(b"T\0");
                    push_record(&mut stream, LF_ALIAS, &data);
                } else {
                    data.extend_from_slice(&1u16.to_le_bytes());
                    push_record(&mut stream, LF_MODIFIER, &data);
                }
                target = MODE + 1 + i as DWORD;
            }
            let length = (stream.len() - 56) as DWORD;
            stream[12..16].copy_from_slice(&(target + 1).to_le_bytes());
            stream[16..20].copy_from_slice(&length.to_le_bytes());
            let table = TypeTable::parse(stream).unwrap();
            assert_eq!(table.length(target - 1), Some(4));
            assert_eq!(table.length(target), None);
            assert_eq!(table.reference(target), None);
            if leaf == LF_MODIFIER {
                assert!(matches!(table.direct(target), Err(err::ERROR_INVALID_DATA)));
            }
        }
    }

    #[test]
    fn global_references_validate_storage_and_function_argument_lists() {
        let mut stream = class_stream();
        let table = TypeTable::parse(stream.clone()).unwrap();
        assert_eq!(table.reference(0x74), Some((16, Some(4))));
        assert_eq!(table.reference(0x1000), Some((TAG_UDT, Some(32))));
        assert_eq!(table.reference(0x1001), Some((14, Some(8))));
        assert_eq!(table.reference(0x1002), Some((15, Some(12))));
        assert_eq!(table.reference(0x100f), Some((13, None)));
        assert_eq!(table.reference(0x100d), None); // LF_ARGLIST
        assert_eq!(table.reference(u32::MAX), None);
        let child = table.child_ids(RECORD).unwrap().start;
        assert_eq!(table.reference(child), None);
        let count = table.offsets[13] as usize + 4;
        stream[count..count + 4].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(TypeTable::parse(stream).unwrap().reference(0x100f), None);
    }

    #[test]
    fn global_typedefs_keep_real_types_distinct_from_alias_and_child_ids() {
        let mut table = TypeTable::parse(tpi()).unwrap();
        let first = table.limit();
        table
            .add_aliases(vec![
                ("Entry".into(), 0x1000),
                ("Count".into(), 0x22),
                ("Entry".into(), RECORD),
                ("Record".into(), RECORD),
                ("Modeπ".into(), 0x22),
                ("Outer".into(), first),
                ("Broken".into(), DWORD::MAX),
                ("Ambiguous".into(), 0x21),
                ("Ambiguous".into(), 0x22),
            ])
            .unwrap();
        assert_eq!(table.aliases.len(), 2);
        assert_eq!(table.find("Record").unwrap().0, RECORD);
        assert_eq!(table.find("Modeπ").unwrap().0, MODE);
        assert_eq!(table.find("Count").unwrap().0, first);
        assert_eq!(table.length(first), Some(4));
        let (entry, decl) = table.find("Entry").unwrap();
        assert_eq!(entry, first + 1);
        assert_eq!(decl.tag(), TAG_TYPEDEF);
        assert!(matches!(
            table.query(entry, TI_GET_TYPEID),
            Ok(Answer::Dword(RECORD))
        ));
        assert!(matches!(
            table.query(entry, TI_GET_CHILDRENCOUNT),
            Ok(Answer::Dword(0))
        ));
        assert!(matches!(
            table.query(entry, TI_GET_LENGTH),
            Ok(Answer::Qword(32))
        ));
        assert_eq!(table.reference(entry), None);
        let child = table.child_ids(RECORD).unwrap().start;
        assert_eq!(child, first + 2);
        assert!(matches!(
            table.query(child, TI_GET_SYMTAG),
            Ok(Answer::Dword(7))
        ));
        assert_eq!(
            table.add_aliases(vec![("Late".into(), 0x74)]),
            Err(err::ERROR_INVALID_DATA)
        );
        assert_eq!(table.child_ids(RECORD).unwrap().start, child);
    }

    #[test]
    fn type_index_rejects_empty_placeholders_and_ambiguous_forward_refs() {
        let mut stream = tpi();
        stream.truncate(56);
        push_record(&mut stream, LF_STRUCTURE, &[]);
        stream[12..16].copy_from_slice(&0x1001u32.to_le_bytes());
        stream[16..20].copy_from_slice(&4u32.to_le_bytes());
        assert!(TypeTable::parse(stream).is_none());

        let mut stream = tpi();
        let table = TypeTable::parse(stream.clone()).unwrap();
        assert_eq!(table.resolve(0x1000), Some(RECORD));
        let start = table.offsets[6] as usize;
        let end = table.offsets[7] as usize;
        stream.extend_from_within(start..end);
        let length = (stream.len() - 56) as DWORD;
        stream[12..16].copy_from_slice(&(MODE + 2).to_le_bytes());
        stream[16..20].copy_from_slice(&length.to_le_bytes());
        let duplicate = TypeTable::parse(stream).unwrap();
        let ids = duplicate
            .named("Record")
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        assert_eq!(ids, [RECORD, MODE + 1]);
        assert_eq!(duplicate.resolve(0x1000), None);
    }

    #[test]
    fn invalid_records_requests_and_slices_do_not_write_results() {
        let mut stream = tpi();
        assert!(TypeTable::parse(stream[..stream.len() - 1].to_vec()).is_none());
        let table = TypeTable::parse(stream.clone()).unwrap();
        let end = table.offsets[6] as usize;
        stream[end - 4..end].copy_from_slice(&0x1005u32.to_le_bytes());
        let cycle = TypeTable::parse(stream.clone()).unwrap();
        assert_eq!(cycle.child_ids(RECORD), Err(err::ERROR_INVALID_DATA));
        stream[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(TypeTable::parse(stream).is_none());
        let state = Fixture::new(0x711004);
        let mut out = [u32::MAX, 1, 0xabcd, 0xabcd];
        let before = out;
        unsafe {
            for (id, request, error) in [
                (RECORD, TI_FINDCHILDREN, err::ERROR_INVALID_PARAMETER),
                (u32::MAX, TI_GET_SYMTAG, err::ERROR_NOT_FOUND),
                (RECORD, TI_GET_VALUE, err::ERROR_NOT_SUPPORTED),
                (RECORD, TI_GTIEX_REQS_VALID, err::ERROR_NOT_SUPPORTED),
                (RECORD, u32::MAX, err::ERROR_NOT_SUPPORTED),
            ] {
                assert_eq!(
                    SymGetTypeInfo(state.0, BASE, id, request, out.as_mut_ptr().cast()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(out, before);
            }
            let mut buf = [0xccu8; 100];
            let ptr = buf.as_mut_ptr();
            ptr.cast::<DWORD>().write_unaligned(88);
            ptr.add(80).cast::<DWORD>().write_unaligned(12);
            let saved = buf;
            assert_eq!(
                SymGetTypeFromName(state.0, BASE, c"Missing".as_ptr().cast(), ptr),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(SymGetTypeFromNameW(state.0, BASE, null(), ptr), FALSE);
            assert_eq!(SymEnumTypes(state.0, BASE, null(), null_mut()), FALSE);
            assert_eq!(buf, saved);
        }
    }

    #[test]
    fn batch_query_preserves_unavailable_fields_and_reports_each_validity_mask() {
        use crate::kernel32::memory::LocalFree;
        let state = Fixture::new(0x711005);
        let ids = [RECORD, MODE];
        let kinds = [
            TI_GET_SYMTAG,
            TI_GET_LENGTH,
            TI_GET_UDTKIND,
            TI_GET_SYMNAME,
            TI_GTIEX_REQS_VALID,
        ];
        let offsets = [0usize, 4, 12, 16, 24];
        let sizes = [4u32, 8, 4, 8, 8];
        let mut results = [0xccu8; 66];
        let mut valid = [u64::MAX; 3];
        let mut storage = [0xabu8; 130];
        unsafe {
            let buffer = results.as_mut_ptr().add(1);
            let ptr = storage.as_mut_ptr().add(1).cast::<Params>();
            ptr.write_unaligned(Params {
                size: 128,
                flags: INFO_UNCACHED,
                num_ids: 2,
                ids: ids.as_ptr(),
                filter: u64::MAX,
                num_reqs: 5,
                kinds: kinds.as_ptr(),
                offsets: offsets.as_ptr(),
                sizes: sizes.as_ptr(),
                stride: 32,
                buffer_size: 64,
                buffer,
                summary: std::mem::MaybeUninit::uninit(),
                num_valid: 2,
                valid: valid.as_mut_ptr(),
            });
            // Force the staging bound to fail before allocation and
            // again after the first name. Neither path can publish data.
            let cells = 12 * std::mem::size_of::<BatchCell>();
            for budget in [cells - 1, cells + 14] {
                assert_eq!(
                    get_type_info_ex(state.0, BASE, ptr.cast(), budget),
                    Err(err::ERROR_NOT_ENOUGH_MEMORY)
                );
                assert_eq!(results, [0xcc; 66]);
                assert_eq!(valid, [u64::MAX; 3]);
            }
            assert_eq!(SymGetTypeInfoEx(state.0, BASE, ptr.cast()), TRUE);
            let summary = ptr.read_unaligned().summary.assume_init();
            assert_eq!((summary.matched, summary.filled), (2, 2));
            assert_eq!(summary.tags, (1 << TAG_UDT) | (1 << TAG_ENUM));
            assert_eq!(valid, [31, 27, u64::MAX]);
            assert_eq!(summary.valid, 27);
            for (i, (tag, length, udt, name)) in [
                (TAG_UDT, 32, 0, "Record"),
                (TAG_ENUM, 4, 0xcccccccc, "Modeπ"),
            ]
            .into_iter()
            .enumerate()
            {
                let row = buffer.add(i * 32);
                assert_eq!(row.cast::<DWORD>().read_unaligned(), tag);
                assert_eq!(row.add(4).cast::<u64>().read_unaligned(), length);
                assert_eq!(row.add(12).cast::<DWORD>().read_unaligned(), udt);
                let allocated = row.add(16).cast::<LPWSTR>().read_unaligned();
                assert_eq!(crate::strings::from_wide(allocated), name);
                assert!(LocalFree(allocated.cast()).is_null());
                assert_eq!(row.add(24).cast::<u64>().read_unaligned(), valid[i]);
            }
            assert_eq!((results[0], results[65]), (0xcc, 0xcc));
            assert_eq!((storage[0], storage[129]), (0xab, 0xab));
        }
    }

    #[test]
    fn batch_children_use_bounded_strides_and_reject_invalid_layouts() {
        let state = Fixture::new(0x711006);
        let ids = [RECORD];
        let kinds = [TI_GET_OFFSET, TI_GET_TYPEID];
        let offsets = [0usize, 4];
        let sizes = [4u32; 2];
        let mut buffer = [u32::MAX; 5];
        let mut params = Params {
            size: 128,
            flags: INFO_CHILDREN,
            num_ids: 1,
            ids: ids.as_ptr(),
            filter: 1 << 7,
            num_reqs: 2,
            kinds: kinds.as_ptr(),
            offsets: offsets.as_ptr(),
            sizes: sizes.as_ptr(),
            stride: 8,
            buffer_size: 16,
            buffer: buffer.as_mut_ptr().cast(),
            summary: std::mem::MaybeUninit::new(Summary::default()),
            num_valid: 0,
            valid: null_mut(),
        };
        unsafe {
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                TRUE
            );
            let summary = params.summary.assume_init();
            assert_eq!((summary.matched, summary.filled), (4, 2));
            assert_eq!((summary.tags, summary.valid), (1 << 7, 3));
            assert_eq!(buffer, [0, 0x74, 4, 0x75, u32::MAX]);
            params.filter = 1 << TAG_UDT;
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                TRUE
            );
            let summary = params.summary.assume_init();
            assert_eq!(
                (summary.matched, summary.filled, summary.tags),
                (0, 0, 1 << 7)
            );

            let before = buffer;
            params.filter = u64::MAX;
            for invalid in [[0usize, usize::MAX], [0, 2], [0, 8]] {
                params.offsets = invalid.as_ptr();
                assert_eq!(
                    SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(buffer, before);
            }
            params.offsets = offsets.as_ptr();
            let unsupported = [TI_GET_SYMTAG, TI_FINDCHILDREN];
            params.kinds = unsupported.as_ptr();
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(buffer, before);
            params.kinds = kinds.as_ptr();
            params.num_reqs = 65;
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                FALSE
            );
            params.num_reqs = 2;
            params.flags = 4;
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FLAGS);
            params.flags = INFO_CHILDREN;
            params.num_ids = DWORD::MAX;
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(buffer, before);
            params.num_ids = ids.len() as DWORD;
            params.buffer = null_mut();
            assert_eq!(
                SymGetTypeInfoEx(state.0, BASE, addr_of_mut!(params).cast()),
                FALSE
            );
            assert_eq!(buffer, before);
        }
    }

    #[test]
    fn type_info_exports_match_the_win64_signatures() {
        let a: unsafe extern "win64" fn(HANDLE, u64, LPCSTR, *mut u8) -> BOOL = SymGetTypeFromName;
        let w: unsafe extern "win64" fn(HANDLE, u64, LPCWSTR, *mut u8) -> BOOL =
            SymGetTypeFromNameW;
        let ea: unsafe extern "win64" fn(HANDLE, u64, LPCVOID, LPVOID) -> BOOL = SymEnumTypes;
        let ew: unsafe extern "win64" fn(HANDLE, u64, LPCVOID, LPVOID) -> BOOL = SymEnumTypesW;
        let na: unsafe extern "win64" fn(HANDLE, u64, LPCSTR, LPCVOID, LPVOID) -> BOOL =
            SymEnumTypesByName;
        let nw: unsafe extern "win64" fn(HANDLE, u64, LPCWSTR, LPCVOID, LPVOID) -> BOOL =
            SymEnumTypesByNameW;
        let ex: unsafe extern "win64" fn(HANDLE, u64, *mut u8) -> BOOL = SymGetTypeInfoEx;
        let info: unsafe extern "win64" fn(HANDLE, u64, ULONG, DWORD, LPVOID) -> BOOL =
            SymGetTypeInfo;
        for (name, entry) in [
            ("SymGetTypeFromName", a as *const ()),
            ("SymGetTypeFromNameW", w as *const ()),
            ("SymEnumTypes", ea as *const ()),
            ("SymEnumTypesW", ew as *const ()),
            ("SymEnumTypesByName", na as *const ()),
            ("SymEnumTypesByNameW", nw as *const ()),
            ("SymGetTypeInfo", info as *const ()),
            ("SymGetTypeInfoEx", ex as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(entry), "{name}");
        }
    }
}
