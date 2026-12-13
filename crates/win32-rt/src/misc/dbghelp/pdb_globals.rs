//! Typed global data and procedure references in local MSF 7.0 PDBs.
//! DBI, GSI and CodeView layouts adapted from Wine 12.0-rc2
//! dlls/dbghelp/{pdb.c,msc.c} and include/wine/mscvpdb.h.
//! Copyright 1996-1997 Eric Youngdale, 1999-2000 Ulrich Weigand,
//! 2004-2009 Eric Pouech and 2004-2025 Eric Pouech for CodeWeavers.
//! LGPL-2.1-or-later.
//!
//! A procedure reference identifies a DBI module and a *record offset*
//! within its symbol stream. It is not an address. Resolve it only after
//! walking actual record boundaries and validating the TPI type and scope.

use super::super::type_info::{IdTable, TypeTable};
use super::pdb_publics::{dword, name, stream, word, Index, BAD_PDB, MAX_NAMES};
use super::{Local, MsfFile, Typed};
use crate::types::err;
use std::cell::OnceCell;
use std::collections::HashMap;

const S_END: u16 = 0x0006;
const S_FRAMEPROC: u16 = 0x1012;
const S_BLOCK32: u16 = 0x1103;
const S_UDT: u16 = 0x1108;
const S_LDATA32: u16 = 0x110c;
const S_GDATA32: u16 = 0x110d;
const S_LPROC32: u16 = 0x110f;
const S_GPROC32: u16 = 0x1110;
const S_PROCREF: u16 = 0x1125;
const S_LPROCREF: u16 = 0x1127;
const S_FRAMECOOKIE: u16 = 0x113a;
const S_LOCAL: u16 = 0x113e;
const S_DEFRANGE: u16 = 0x113f;
const S_DEFRANGE_REGISTER_REL: u16 = 0x1145;
const S_LPROC32_ID: u16 = 0x1146;
const S_GPROC32_ID: u16 = 0x1147;
const S_INLINESITE: u16 = 0x114d;
const S_INLINESITE_END: u16 = 0x114e;
const S_PROC_ID_END: u16 = 0x114f;
const S_INLINESITE2: u16 = 0x115d;
const MAX_LOCAL_RECORDS: usize = 1 << 20;
const MAX_NESTED_SCOPES: usize = 128;
const TAG_FUNCTION: u32 = 5;
const TAG_DATA: u32 = 7;
const TAG_FUNCTION_TYPE: u32 = 13;
const SYMFLAG_FUNCTION: u32 = 0x0800;
const SYMFLAG_FUNC_NO_RETURN: u32 = 0x0010_0000;
const SYMFLAG_GLOBAL: u32 = 0x0200_0000;

type Result<T> = std::result::Result<T, u32>;
type Type = Option<(u32, Option<u64>)>;

struct Reference<'a> {
    module: u16,
    offset: u32,
    kind: u16,
    name: &'a str,
}

struct Scope {
    start: usize,
    end: usize,
    terminator: u16,
}

struct Procedure {
    start: usize,
    end: usize,
    terminator: u16,
    symbol: Option<usize>,
    nested: Vec<Scope>,
}

impl Procedure {
    // Follow actual record boundaries into and out of nested blocks and
    // inlines. A local in a child scope is never a function-wide local.
    fn local_owner(&mut self, pos: usize, kind: u16, record: &[u8]) -> Result<Option<usize>> {
        let Some(symbol) = self.symbol else { return Ok(None) };
        let (parent, limit) = match self.nested.last() {
            Some(scope) if pos > scope.end => return Err(BAD_PDB),
            Some(scope) if pos == scope.end => {
                if kind != scope.terminator || record.len() != 4 {
                    return Err(BAD_PDB);
                }
                self.nested.pop();
                return Ok(None);
            }
            Some(scope) => (scope.start, scope.end),
            None => (self.start, self.end),
        };
        match kind {
            S_LOCAL if self.nested.is_empty() => return Ok(Some(symbol)),
            S_BLOCK32 | S_INLINESITE | S_INLINESITE2 => {
                let min = match kind {
                    S_BLOCK32 => 24,
                    S_INLINESITE => 16,
                    _ => 20,
                };
                let end = dword(record, 8)? as usize;
                if record.len() < min
                    || dword(record, 4)? as usize != parent
                    || end < pos + record.len()
                    || end >= limit
                    || end % 4 != 0
                    || self.nested.len() >= MAX_NESTED_SCOPES
                {
                    return Err(BAD_PDB);
                }
                let terminator = if kind == S_BLOCK32 { S_END } else { S_INLINESITE_END };
                self.nested.push(Scope { start: pos, end, terminator });
            }
            S_END | S_PROC_ID_END | S_INLINESITE_END | S_LPROC32 | S_GPROC32 | S_LPROC32_ID
            | S_GPROC32_ID => return Err(BAD_PDB),
            S_LOCAL
            | S_FRAMEPROC
            | S_FRAMECOOKIE
            | S_LDATA32
            | S_GDATA32
            | S_DEFRANGE..=S_DEFRANGE_REGISTER_REL => {}
            _ => {
                // An unknown record may introduce a scope of its own.
                // Only the outer procedure can still be resolved safely.
                self.symbol = None;
                self.nested.clear();
            }
        }
        Ok(None)
    }
}

struct Symbols<'a> {
    table: &'a TypeTable,
    index: &'a Index,
    unique_scope: &'a dyn Fn(u16, u32, u32) -> bool,
    checked: HashMap<u32, Type>,
    ids: OnceCell<Option<IdTable>>,
    signatures: HashMap<u32, Option<(u32, String)>>,
    symbols: Vec<Typed>,
    remaining: usize,
    local_budget: usize,
}

impl Symbols<'_> {
    fn reference(&mut self, id: u32) -> Type {
        // A module commonly uses the same TPI record for many symbols.
        *self.checked.entry(id).or_insert_with(|| self.table.reference(id))
    }

    fn add(
        &mut self,
        name: &str,
        segment: u16,
        offset: u32,
        size: u32,
        type_index: u32,
        tag: u32,
        flags: u32,
    ) -> Result<()> {
        // Optimized-out COMDATs may leave a tombstone in the symbol stream.
        if segment == 0 || size == 0 {
            return Ok(());
        }
        let Some(rva) = self.index.address(segment, offset, size)? else { return Ok(()) };
        if tag == TAG_FUNCTION && !(self.unique_scope)(segment, offset, size) {
            return Ok(());
        }
        self.remaining = self.remaining.checked_sub(name.len()).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        self.symbols.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        self.symbols.push(Typed {
            name: name.to_owned(),
            rva,
            size,
            type_index,
            tag,
            flags,
            locals: Vec::new(),
        });
        Ok(())
    }

    fn local(&mut self, owner: usize, record: &[u8]) -> Result<()> {
        self.local_budget = self.local_budget.checked_sub(1).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        let type_index = dword(record, 4)?;
        let flags = word(record, 8)?;
        // Microsoft cvinfo.h CV_LVARFLAGS. Keep only fIsParam and
        // fAddrTaken. Exclude compiler-generated, split, optimized-out,
        // aliased and enregistered global/static data. S_DEFRANGE records
        // are never used to infer a register, address, lifetime or value.
        if flags & !3 != 0 || *record.get(10).ok_or(BAD_PDB)? == 0 {
            return Ok(());
        }
        let Some(name) = name(record, 10)? else { return Ok(()) };
        let Some((_, Some(bytes))) = self.reference(type_index) else { return Ok(()) };
        let Ok(size) = u32::try_from(bytes) else { return Ok(()) };
        if size == 0 {
            return Ok(());
        }
        self.remaining = self
            .remaining
            .checked_sub(name.len() + size_of::<Local>())
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        let list = &mut self.symbols[owner].locals;
        list.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        list.push(Local { name: name.to_owned(), type_index, size, parameter: flags & 1 != 0 });
        Ok(())
    }

    fn data(&mut self, record: &[u8], kind: u16) -> Result<()> {
        let id = dword(record, 4)?;
        let displacement = dword(record, 8)?;
        let segment = word(record, 12)?;
        let Some(name) = name(record, 14)? else { return Ok(()) };
        let Some((_, Some(bytes))) = self.reference(id) else { return Ok(()) };
        let Ok(size) = u32::try_from(bytes) else { return Ok(()) };
        // File-static S_LDATA32 records in the GSI have absolute section
        // addresses without SYMFLAG_LOCAL. Do not publish unindexed locals
        // from a module's lexical scopes as file-static data.
        let flags = if kind == S_GDATA32 { SYMFLAG_GLOBAL } else { 0 };
        self.add(name, segment, displacement, size, id, TAG_DATA, flags)
    }

    // Unlike ordinary PROC32 records, *_ID names a function in the
    // separate IPI stream. Only unscoped LF_FUNC_ID records with the
    // same full name as both the module and the GSI are unambiguous.
    // Cache failures too: many references can reuse one long IPI record.
    fn signature(&mut self, msf: &MsfFile<'_>, id: u32, expected: &str) -> Result<Option<u32>> {
        if !self.signatures.contains_key(&id) {
            if self.index.reserved(4)? {
                return Ok(None);
            }
            let ids = self.ids.get_or_init(|| IdTable::parse(msf));
            let value = if let Some((signature, name)) = ids.as_ref().and_then(|t| t.direct_function(id)) {
                self.remaining =
                    self.remaining.checked_sub(name.len()).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
                Some((signature, name.to_owned()))
            } else {
                None
            };
            self.signatures.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            self.signatures.insert(id, value);
        }
        Ok(self
            .signatures
            .get(&id)
            .and_then(Option::as_ref)
            .and_then(|(signature, name)| (name == expected).then_some(*signature)))
    }

    fn procedure(
        &mut self,
        msf: &MsfFile<'_>,
        record: &[u8],
        reference: &Reference<'_>,
        indexed_id: bool,
    ) -> Result<()> {
        let length = dword(record, 16)?;
        let mut id = dword(record, 28)?;
        let displacement = dword(record, 32)?;
        let segment = word(record, 36)?;
        let Some(name) = name(record, 39)? else { return Ok(()) };
        if name != reference.name {
            return Ok(());
        }
        if indexed_id {
            let Some(type_index) = self.signature(msf, id, name)? else { return Ok(()) };
            id = type_index;
        }
        if self.reference(id) != Some((TAG_FUNCTION_TYPE, None)) {
            return Ok(());
        }
        let mut flags = SYMFLAG_FUNCTION;
        // Bit 3 in CV_PROCFLAGS is CV_PFLAG_NEVER (Microsoft cvinfo.h).
        if record[38] & 8 != 0 {
            flags |= SYMFLAG_FUNC_NO_RETURN;
        }
        self.add(name, segment, displacement, length, id, TAG_FUNCTION, flags)
    }

    fn module(&mut self, msf: &MsfFile<'_>, symbols: &[u8], mut refs: &[Reference<'_>]) -> Result<()> {
        if dword(symbols, 0)? != 4 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let mut pos = 4usize;
        let mut active: Option<Procedure> = None;
        while !refs.is_empty() || active.is_some() {
            let len = word(symbols, pos)? as usize + 2;
            if len < 4 || len % 4 != 0 {
                return Err(BAD_PDB);
            }
            let record = symbols.get(pos..pos + len).ok_or(BAD_PDB)?;
            let kind = word(record, 2)?;
            if let Some(procedure) = &mut active {
                if pos > procedure.end {
                    return Err(BAD_PDB);
                }
                if procedure.end == pos {
                    if kind != procedure.terminator || len != 4 || !procedure.nested.is_empty() {
                        return Err(BAD_PDB);
                    }
                    active = None;
                } else if let Some(owner) = procedure.local_owner(pos, kind, record)? {
                    self.local(owner, record)?;
                }
            }
            if let Some(reference) = refs.first() {
                let target = reference.offset as usize;
                if target < pos {
                    return Err(BAD_PDB);
                }
                if target == pos {
                    refs = &refs[1..];
                    if active.is_some() {
                        return Err(BAD_PDB);
                    }
                    let indexed_id = matches!(
                        (kind, reference.kind),
                        (S_LPROC32_ID, S_LPROC32) | (S_GPROC32_ID, S_GPROC32)
                    );
                    if (!indexed_id && kind != reference.kind) || dword(record, 4)? != 0 {
                        return Err(BAD_PDB);
                    }
                    let finish = dword(record, 8)? as usize;
                    if finish < pos + len || finish + 4 > symbols.len() {
                        return Err(BAD_PDB);
                    }
                    let next = self.symbols.len();
                    self.procedure(msf, record, reference, indexed_id)?;
                    active = Some(Procedure {
                        start: pos,
                        end: finish,
                        terminator: if indexed_id { S_PROC_ID_END } else { S_END },
                        symbol: (next < self.symbols.len()).then_some(next),
                        nested: Vec::new(),
                    });
                }
            }
            pos += len;
        }
        Ok(())
    }

    fn modules(&mut self, msf: &MsfFile<'_>, mut refs: &[Reference<'_>]) -> Result<()> {
        let dbi = &self.index.dbi;
        let len = dword(dbi, 24)? as usize;
        let modules = dbi.get(64..64 + len).ok_or(BAD_PDB)?;
        let mut pos = 0usize;
        let mut number = 0usize;
        let mut budget = msf.data.len();
        let mut seen = vec![false; msf.streams.len()];
        while let Some(first) = refs.first() {
            // Module numbers in S_PROCREF and S_LPROCREF are one-based.
            let entry = modules.get(pos..pos + 64).ok_or(BAD_PDB)?;
            pos += 64;
            for _ in 0..2 {
                let names = modules.get(pos..).ok_or(BAD_PDB)?;
                pos += names.iter().position(|&b| b == 0).ok_or(BAD_PDB)? + 1;
            }
            pos = (pos + 3) & !3;
            number += 1;
            if pos > modules.len() || number > first.module as usize {
                return Err(BAD_PDB);
            }
            if number != first.module as usize {
                continue;
            }
            let index = word(entry, 34)?;
            if index < 4
                || index == u16::MAX
                || self.index.reserved(index)?
                || std::mem::replace(seen.get_mut(index as usize).ok_or(BAD_PDB)?, true)
            {
                return Err(BAD_PDB);
            }
            let bytes = stream(msf, index, budget.min(128 << 20))?;
            budget -= bytes.len();
            let count = refs.partition_point(|r| r.module == first.module);
            let length = dword(entry, 36)? as usize;
            self.module(msf, bytes.get(..length).ok_or(BAD_PDB)?, &refs[..count])?;
            refs = &refs[count..];
        }
        Ok(())
    }
}

pub(super) fn parse(msf: &MsfFile<'_>, index: &Index, table: &mut TypeTable) -> Result<Vec<Typed>> {
    let unique_scope = index.scope_filter(msf.data.len().min(MAX_NAMES));
    let mut out = Symbols {
        table,
        index,
        unique_scope: &unique_scope,
        checked: HashMap::new(),
        ids: OnceCell::new(),
        signatures: HashMap::new(),
        symbols: Vec::new(),
        remaining: MAX_NAMES,
        local_budget: MAX_LOCAL_RECORDS,
    };
    let mut references = Vec::new();
    let mut aliases = Vec::new();
    index.globals(|record| {
        match word(record, 2)? {
            S_UDT => {
                // Wine pdb.c exposes indexed S_UDT through the type
                // queries as SymTagTypedef, never as an image address.
                let id = dword(record, 4)?;
                let Some(name) = name(record, 8)? else { return Ok(()) };
                out.remaining = out.remaining.checked_sub(name.len()).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
                aliases.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                aliases.push((name.to_owned(), id));
            }
            kind @ (S_GDATA32 | S_LDATA32) => out.data(record, kind)?,
            kind @ (S_PROCREF | S_LPROCREF) => {
                let Some(name) = name(record, 14)? else { return Ok(()) };
                references.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                references.push(Reference {
                    module: word(record, 12)?,
                    offset: dword(record, 8)?,
                    kind: if kind == S_PROCREF { S_GPROC32 } else { S_LPROC32 },
                    name,
                });
            }
            _ => {} // Do not manufacture data symbols for constants or types.
        }
        Ok(())
    })?;
    references.sort_unstable_by_key(|r| (r.module, r.offset));
    if !references.is_empty() {
        out.modules(msf, &references)?;
    }
    out.symbols.sort_unstable_by(|a, b| {
        (a.rva, &a.name, a.size, a.type_index, a.tag, a.flags).cmp(&(
            b.rva,
            &b.name,
            b.size,
            b.type_index,
            b.tag,
            b.flags,
        ))
    });
    out.symbols.dedup();
    let symbols = out.symbols;
    if !aliases.is_empty() {
        table.add_aliases(aliases)?;
    }
    Ok(symbols)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{
        pdb_info, pdb_publics, pdb_symbols, PdbSymbols, SYMOPT_NO_PUBLICS, SYMOPT_PUBLICS_ONLY,
    };
    use super::*;

    const BLOCK: usize = 1024;
    const DBI: usize = 4 * BLOCK;
    const HASH: usize = 5 * BLOCK + 28;
    const PROC_REF: usize = 6 * BLOCK + 48;
    const DATA: usize = PROC_REF + 20;
    const TPI: usize = 8 * BLOCK;
    const GSI: usize = 9 * BLOCK;
    const MOD: usize = 10 * BLOCK;
    const PROC: usize = MOD + 4;
    const TO_SRC: usize = 11 * BLOCK;
    const FROM_SRC: usize = 12 * BLOCK;
    const ORIGINAL: usize = 13 * BLOCK;

    fn put(buf: &mut [u8], at: usize, value: u32) {
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn short(buf: &mut [u8], at: usize, value: u16) {
        buf[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    // Add TPI and GSI to the public PDB fixture. Only the procedure
    // reference lives in the shared symbol stream. Its length and address
    // are in a separate module stream, indexed by a one-based module ID.
    pub fn fixture() -> Vec<u8> {
        let mut b = pdb_publics::tests::fixture();
        b.resize(11 * BLOCK, 0);
        let dir = [9, 0, 28, 80, 144, 592, 96, 40, 556, 52, 3, 8, 4, 5, 6, 7, 9, 10];
        put(&mut b, 40, 11);
        put(&mut b, 44, (dir.len() * 4) as u32);
        for (i, v) in dir.into_iter().enumerate() {
            put(&mut b, 2 * BLOCK + 4 * i, v);
        }
        b.copy_within(DBI + 64..DBI + 76, DBI + 132);
        b[DBI + 64..DBI + 132].fill(0);
        short(&mut b, DBI + 12, 7);
        put(&mut b, DBI + 24, 68);
        short(&mut b, DBI + 64 + 34, 8);
        put(&mut b, DBI + 64 + 36, 52);
        b[DBI + 128..DBI + 132].copy_from_slice(b"m\0m\0");

        // int Echo(void), with an empty LF_ARGLIST at index 0x1000.
        for (i, v) in [20040203, 56, 0x1000, 0x1002, 24].into_iter().enumerate() {
            put(&mut b, TPI + i * 4, v);
        }
        short(&mut b, TPI + 56, 6);
        short(&mut b, TPI + 58, 0x1201);
        short(&mut b, TPI + 64, 14);
        short(&mut b, TPI + 66, 0x1008);
        put(&mut b, TPI + 68, 0x74);
        put(&mut b, TPI + 76, 0x1000);

        b.copy_within(HASH..HASH + 556, GSI);
        put(&mut b, GSI + 16, 49);
        put(&mut b, GSI + 24, 69);
        short(&mut b, PROC_REF, 18);
        short(&mut b, PROC_REF + 2, S_PROCREF);
        put(&mut b, PROC_REF + 8, 4);
        short(&mut b, PROC_REF + 12, 1);
        b[PROC_REF + 14..PROC_REF + 18].copy_from_slice(b"Echo");
        short(&mut b, DATA, 26);
        short(&mut b, DATA + 2, S_GDATA32);
        put(&mut b, DATA + 4, 0x74);
        put(&mut b, DATA + 8, 0x258);
        short(&mut b, DATA + 12, 1);
        b[DATA + 14..DATA + 24].copy_from_slice(b"SharedData");

        put(&mut b, MOD, 4);
        short(&mut b, PROC, 42);
        short(&mut b, PROC + 2, S_GPROC32);
        put(&mut b, PROC + 8, 48);
        put(&mut b, PROC + 16, 0x10);
        put(&mut b, PROC + 28, 0x1001);
        put(&mut b, PROC + 32, 0x240);
        short(&mut b, PROC + 36, 1);
        b[PROC + 39..PROC + 43].copy_from_slice(b"Echo");
        short(&mut b, MOD + 48, 2);
        short(&mut b, MOD + 50, S_END);
        b
    }

    pub fn static_fixture() -> Vec<u8> {
        let mut b = fixture();
        short(&mut b, DATA + 2, S_LDATA32);
        b[PROC + 38] = 8;
        b
    }

    // Two reordered ranges. The original section's 0x6240 and 0x6258
    // land at 0x1140 and 0x1448 in the final image, with a gap between.
    pub fn omap_fixture() -> Vec<u8> {
        let mut b = fixture();
        b.resize(14 * BLOCK, 0);
        let dir = [12, 0, 28, 80, 154, 592, 96, 40, 556, 52, 32, 24, 40, 3, 8, 4, 5, 6, 7, 9, 10, 11, 12, 13];
        put(&mut b, 40, 14);
        put(&mut b, 44, (dir.len() * 4) as u32);
        for (i, n) in dir.into_iter().enumerate() {
            put(&mut b, 2 * BLOCK + i * 4, n);
        }
        put(&mut b, DBI + 48, 22);
        b[DBI + 132..DBI + 154].fill(0xff);
        for (slot, index) in [(3, 9), (4, 10), (5, 6), (10, 11)] {
            short(&mut b, DBI + 132 + 2 * slot, index);
        }
        b.copy_within(7 * BLOCK..7 * BLOCK + 40, ORIGINAL);
        put(&mut b, ORIGINAL + 12, 0x6000);
        for (i, n) in [0x1100, 0x6200, 0x1150, 0, 0x1440, 0x6250, 0x14f0, 0].into_iter().enumerate() {
            put(&mut b, TO_SRC + i * 4, n);
        }
        for (i, n) in [0x6200, 0x1100, 0x6250, 0x1440, 0x6300, 0].into_iter().enumerate() {
            put(&mut b, FROM_SRC + i * 4, n);
        }
        b
    }

    #[test]
    fn omap_public_and_typed_records_use_original_and_final_sections() {
        let b = omap_fixture();
        for opts in [0, SYMOPT_NO_PUBLICS] {
            let a = read(&b, 0x2000, opts).unwrap();
            assert_eq!(
                a.typed.iter().map(|s| (s.name.as_str(), s.rva, s.size)).collect::<Vec<_>>(),
                [("Echo", 0x1140, 16), ("SharedData", 0x1448, 4)]
            );
            assert!(a.publics.is_empty());
        }
        let p = read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap();
        assert_eq!(p.publics, [("SharedData".to_owned(), 0x1448, 0), ("Echo".to_owned(), 0x1140, 2)]);
        let short = read(&b, 0x1448, 0).unwrap();
        assert_eq!(short.typed.len(), 1);
        assert_eq!(short.typed[0].rva, 0x1140);
        assert!(short.publics.is_empty());
    }

    #[test]
    fn omap_drops_deleted_folded_split_and_out_of_section_addresses() {
        for (at, value) in
            [(FROM_SRC + 4, 0), (TO_SRC + 4, 0x6210), (TO_SRC + 4, 0), (FROM_SRC + 4, u32::MAX)]
        {
            let mut b = omap_fixture();
            put(&mut b, at, value);
            let a = read(&b, 0x2000, 0).unwrap();
            assert_eq!(a.typed.len(), 1);
            assert_eq!(a.typed[0].name, "SharedData");
            assert!(a.publics.is_empty());
        }
        let mut b = omap_fixture();
        // Single-byte public symbol is still valid, unlike the procedure
        // range straddling a hole in the inverse map.
        put(&mut b, TO_SRC + 8, 0x1148);
        let a = read(&b, 0x2000, 0).unwrap();
        assert_eq!(a.typed.len(), 1);
        assert_eq!(a.typed[0].name, "SharedData");
        assert_eq!(a.publics, [("Echo".to_owned(), 0x1140, 2)]);
        let mut b = omap_fixture();
        put(&mut b, FROM_SRC + 8, 0x6248);
        put(&mut b, FROM_SRC + 12, 0);
        let a = read(&b, 0x2000, 0).unwrap();
        assert!(a.typed.is_empty());
        assert_eq!(a.publics, [("Echo".to_owned(), 0x1140, 2)]);
        let mut b = omap_fixture();
        put(&mut b, 7 * BLOCK + 8, 0x448);
        put(&mut b, 7 * BLOCK + 16, 0x448);
        let a = read(&b, 0x2000, 0).unwrap();
        assert_eq!(a.typed.len(), 1);
        assert_eq!(a.typed[0].name, "Echo");
        assert!(a.publics.is_empty());
    }

    #[test]
    fn folded_procedures_keep_canonical_public_names_but_no_borrowed_scope() {
        let mut original = omap_fixture();
        // Add one direct S_LOCAL to Echo and move its S_END.
        put(&mut original, 2 * BLOCK + 9 * 4, 64);
        put(&mut original, DBI + 64 + 36, 64);
        put(&mut original, PROC + 8, 60);
        short(&mut original, MOD + 48, 10);
        short(&mut original, MOD + 50, S_LOCAL);
        put(&mut original, MOD + 52, 0x74);
        original[MOD + 58] = b'x';
        short(&mut original, MOD + 60, 2);
        short(&mut original, MOD + 62, S_END);
        let original_symbols = read(&original, 0x2000, 0).unwrap();
        assert_eq!(original_symbols.typed[0].locals[0].name, "x");
        for inverse in [false, true] {
            // The original two lookup directions still agree on every
            // address in Echo. An additional four-byte interval folds
            // into the middle of the procedure in one map only.
            let mut b = original.clone();
            let (at, dest) = if inverse {
                put(&mut b, 2 * BLOCK + 10 * 4, 48);
                put(&mut b, TO_SRC + 32, 0x1500);
                put(&mut b, TO_SRC + 40, 0x1504);
                (TO_SRC + 36, 0x6248)
            } else {
                put(&mut b, 2 * BLOCK + 11 * 4, 32);
                put(&mut b, FROM_SRC + 24, 0x6304);
                (FROM_SRC + 20, 0x1148)
            };
            put(&mut b, at, dest);
            let all = read(&b, 0x2000, 0).unwrap();
            assert_eq!(all.typed.len(), 1);
            assert_eq!(all.typed[0].name, "SharedData");
            assert_eq!(all.publics, [("Echo".to_owned(), 0x1140, 2)]);
            let private = read(&b, 0x2000, SYMOPT_NO_PUBLICS).unwrap();
            assert_eq!(private.typed, all.typed);
            assert!(private.publics.is_empty());
            // An adjacent interval ending or starting at the boundary
            // does not intersect the procedure.
            put(&mut b, at, dest + 8);
            assert_eq!(read(&b, 0x2000, 0).unwrap().typed, original_symbols.typed);
        }
    }

    #[test]
    fn ambiguous_or_partial_omap_never_falls_back_to_original_addresses() {
        for (slot, index) in [(3, 0), (4, 0xffff), (5, 0), (10, 0), (3, 10), (10, 6), (4, 7), (3, 5), (3, 1)]
        {
            let mut b = omap_fixture();
            short(&mut b, DBI + 132 + slot * 2, index);
            let a = read(&b, 0x2000, 0).unwrap();
            assert!(a.typed.is_empty() && a.publics.is_empty());
            assert!(a.cache.unwrap().types.is_some());
        }
        let mut b = omap_fixture();
        put(&mut b, FROM_SRC + 8, 0x6200); // duplicate map key
        let a = read(&b, 0x2000, 0).unwrap();
        assert!(a.typed.is_empty() && a.publics.is_empty());
        let mut b = omap_fixture();
        short(&mut b, DBI + 98, 9); // module cannot alias an OMAP stream
        assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
    }

    pub fn alias_fixture() -> Vec<u8> {
        let mut b = fixture();
        b[DATA + 2..DATA + 28].fill(0);
        short(&mut b, DATA + 2, S_UDT);
        put(&mut b, DATA + 4, 0x22);
        b[DATA + 8..DATA + 24].copy_from_slice(b"Cache::ItemCount");
        b
    }

    #[test]
    fn gsi_aliases_never_become_image_symbols_or_bypass_record_framing() {
        let mut b = alias_fixture();
        let all = read(&b, 0x2000, 0).unwrap();
        assert_eq!(all.typed.len(), 1);
        assert_eq!(all.typed[0].name, "Echo");
        assert_eq!(all.publics, [("SharedData".to_owned(), 0x1258, 0)]);
        b[DATA + 24..DATA + 28].fill(b'!');
        assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
        assert_eq!(read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap().publics.len(), 2);
    }

    fn read(data: &[u8], size: u32, flags: u32) -> Result<PdbSymbols> {
        pdb_symbols(&pdb_info(data)?.1, size, flags)
    }

    // int Echo(int x). y is inside a nested block (or inlined call),
    // while z lives directly in the procedure following that block.
    fn scoped_fixture(kind: u16) -> Vec<u8> {
        let mut b = fixture();
        put(&mut b, 2 * BLOCK + 3 * 4, 84);
        b.copy_within(TPI + 64..TPI + 80, TPI + 68);
        put(&mut b, TPI + 16, 28);
        short(&mut b, TPI + 56, 10);
        put(&mut b, TPI + 60, 1);
        put(&mut b, TPI + 64, 0x74);
        short(&mut b, TPI + 78, 1);
        put(&mut b, 2 * BLOCK + 9 * 4, 116);
        put(&mut b, DBI + 64 + 36, 116);
        put(&mut b, PROC + 8, 112);
        for (offset, name, flags) in [(48, b'x', 1), (84, b'y', 0), (100, b'z', 2)] {
            let at = MOD + offset;
            short(&mut b, at, 10);
            short(&mut b, at + 2, S_LOCAL);
            put(&mut b, at + 4, 0x74);
            short(&mut b, at + 8, flags);
            b[at + 10] = name;
        }
        short(&mut b, MOD + 60, 22);
        short(&mut b, MOD + 62, kind);
        put(&mut b, MOD + 64, 4);
        put(&mut b, MOD + 68, 96);
        put(&mut b, MOD + 72, 1);
        put(&mut b, MOD + 76, 0x245);
        short(&mut b, MOD + 80, 1);
        short(&mut b, MOD + 96, 2);
        short(&mut b, MOD + 98, if kind == S_BLOCK32 { S_END } else { S_INLINESITE_END });
        short(&mut b, MOD + 112, 2);
        short(&mut b, MOD + 114, S_END);
        b
    }

    // An unscoped ID procedure with local records. Move PSI from stream
    // 4 to 9 to make room for one LF_FUNC_ID. Its IPI index 0x1000 is
    // deliberately a different type (the argument list) in TPI.
    fn id_fixture() -> Vec<u8> {
        let mut b = scoped_fixture(S_BLOCK32);
        const IPI: usize = 11 * BLOCK;
        b.resize(12 * BLOCK, 0);
        let dir = [10, 0, 28, 84, 144, 76, 96, 40, 556, 116, 592, 3, 8, 4, 11, 6, 7, 9, 10, 5];
        put(&mut b, 40, 12);
        put(&mut b, 44, (dir.len() * 4) as u32);
        for (i, n) in dir.into_iter().enumerate() {
            put(&mut b, 2 * BLOCK + 4 * i, n);
        }
        short(&mut b, DBI + 16, 9);
        for (i, n) in [20040203, 56, 0x1000, 0x1001, 20].into_iter().enumerate() {
            put(&mut b, IPI + 4 * i, n);
        }
        short(&mut b, IPI + 56, 18);
        short(&mut b, IPI + 58, 0x1601);
        put(&mut b, IPI + 64, 0x1001);
        b[IPI + 68..IPI + 76].copy_from_slice(b"Echo\0\xf3\xf2\xf1");
        short(&mut b, PROC + 2, S_GPROC32_ID);
        put(&mut b, PROC + 28, 0x1000);
        short(&mut b, MOD + 114, S_PROC_ID_END);
        b
    }

    #[test]
    fn indexed_id_procedures_use_the_ipi_signature_including_local_scopes() {
        for (kind, reference) in [(S_GPROC32_ID, S_PROCREF), (S_LPROC32_ID, S_LPROCREF)] {
            let mut b = id_fixture();
            short(&mut b, PROC + 2, kind);
            short(&mut b, PROC_REF + 2, reference);
            let all = read(&b, 0x2000, 0).unwrap();
            assert_eq!(all.typed.len(), 2);
            assert!(all.publics.is_empty());
            let function = &all.typed[0];
            assert_eq!(
                (function.name.as_str(), function.type_index, function.rva, function.size),
                ("Echo", 0x1001, 0x1240, 16)
            );
            assert_eq!(
                function
                    .locals
                    .iter()
                    .map(|local| (local.name.as_str(), local.parameter))
                    .collect::<Vec<_>>(),
                [("x", true), ("z", false)]
            );
        }
    }

    #[test]
    fn bad_ipi_does_not_publish_a_tpi_lookalike_or_steal_a_public() {
        const IPI: usize = 11 * BLOCK;
        for (at, value) in [
            (IPI, 0),
            (IPI + 60, 0x1000),
            (IPI + 64, 0x1000),
            (IPI + 68, 0x6f686344),
            (PROC + 28, 0x1001),
            (PROC + 28, u32::MAX),
        ] {
            let mut b = id_fixture();
            put(&mut b, at, value);
            let all = read(&b, 0x2000, 0).unwrap();
            assert_eq!(all.typed.len(), 1);
            assert_eq!(all.typed[0].name, "SharedData");
            assert_eq!(all.publics, [("Echo".to_owned(), 0x1240, 2)]);
        }
        for (at, value) in [(MOD + 114, S_END), (PROC + 2, S_LPROC32_ID), (MOD + 98, S_PROC_ID_END)] {
            let mut b = id_fixture();
            short(&mut b, at, value);
            assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
        }
    }

    #[test]
    fn direct_local_metadata_stays_in_its_own_procedure() {
        for kind in [S_BLOCK32, S_INLINESITE, S_INLINESITE2] {
            let b = scoped_fixture(kind);
            let all = read(&b, 0x2000, 0).unwrap();
            assert_eq!(all.typed.len(), 2);
            assert_eq!(
                all.typed[0].locals,
                [
                    Local { name: "x".into(), type_index: 0x74, size: 4, parameter: true },
                    Local { name: "z".into(), type_index: 0x74, size: 4, parameter: false },
                ]
            );
            assert!(all.typed[1].locals.is_empty());
            assert!(read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap().typed.is_empty());
        }
        for flags in [4, 8, 16, 32, 64, 128, 256, 512, 1024, 0xffff] {
            let mut b = scoped_fixture(S_BLOCK32);
            short(&mut b, MOD + 56, flags);
            let all = read(&b, 0x2000, 0).unwrap();
            assert_eq!(all.typed[0].locals.len(), 1);
            assert_eq!(all.typed[0].locals[0].name, "z");
        }
        let mut b = scoped_fixture(S_BLOCK32);
        put(&mut b, MOD + 52, 0x1001); // not a data type
        put(&mut b, MOD + 104, u32::MAX);
        assert!(read(&b, 0x2000, 0).unwrap().typed[0].locals.is_empty());
        let mut b = scoped_fixture(S_BLOCK32);
        short(&mut b, MOD + 62, 0x1132); // S_SEPCODE, unsupported lexical scope
        let all = read(&b, 0x2000, 0).unwrap();
        assert_eq!(all.typed[0].locals.len(), 1);
        assert_eq!(all.typed[0].locals[0].name, "x");
    }

    #[test]
    fn bad_nested_links_and_missing_local_terminators_are_rejected() {
        for (offset, value) in [(64, 0), (68, 80), (68, 88), (68, 100), (68, 112)] {
            let mut b = scoped_fixture(S_BLOCK32);
            put(&mut b, MOD + offset, value);
            assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
        }
        let mut b = scoped_fixture(S_INLINESITE);
        short(&mut b, MOD + 98, S_END);
        assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
        let mut b = scoped_fixture(S_BLOCK32);
        b[MOD + 59] = b'!';
        assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)));
    }

    #[test]
    fn validated_types_and_complete_ranges_override_only_matching_publics() {
        let mut b = fixture();
        let all = read(&b, 0x2000, 0).unwrap();
        assert_eq!(
            all.typed,
            [
                Typed {
                    name: "Echo".into(),
                    rva: 0x1240,
                    size: 16,
                    type_index: 0x1001,
                    tag: TAG_FUNCTION,
                    flags: SYMFLAG_FUNCTION,
                    locals: Vec::new(),
                },
                Typed {
                    name: "SharedData".into(),
                    rva: 0x1258,
                    size: 4,
                    type_index: 0x74,
                    tag: TAG_DATA,
                    flags: SYMFLAG_GLOBAL,
                    locals: Vec::new(),
                },
            ]
        );
        assert!(all.publics.is_empty());
        let just_types = read(&b, 0x2000, SYMOPT_NO_PUBLICS).unwrap();
        assert_eq!(just_types.typed, all.typed);
        assert!(just_types.publics.is_empty());
        let just_publics = read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap();
        assert!(just_publics.typed.is_empty());
        assert_eq!(just_publics.publics.len(), 2);

        let shorter = read(&b, 0x1259, 0).unwrap();
        assert_eq!(shorter.typed.len(), 1);
        assert_eq!(shorter.publics, [("SharedData".to_owned(), 0x1258, 0)]);
        // A second definition with the same name at a different address
        // does not absorb its public namesake.
        put(&mut b, DATA + 8, 0x260);
        let moved = read(&b, 0x2000, 0).unwrap();
        assert_eq!(moved.publics, shorter.publics);
        assert_eq!(moved.typed[1].rva, 0x1260);
        short(&mut b, PROC_REF + 2, S_LPROCREF);
        short(&mut b, PROC + 2, S_LPROC32);
        assert_eq!(read(&b, 0x2000, 0).unwrap().typed, moved.typed);
    }

    #[test]
    fn bad_references_scopes_and_section_overruns_never_publish_typed_addresses() {
        for (at, value) in [
            (DBI + 64 + 34, 5),
            (PROC_REF + 12, 0),
            (PROC_REF + 12, 2),
            (PROC + 2, S_LPROC32),
            (PROC + 36, 2),
            (MOD + 50, 2),
            (DATA + 12, 2),
        ] {
            let mut b = fixture();
            short(&mut b, at, value);
            assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)), "accepted corrupt WORD at {at}");
            assert_eq!(read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap().publics.len(), 2);
        }
        for (at, value) in [
            (DBI + 64 + 36, 48),
            (GSI + 24, 53),
            (PROC_REF + 8, 8),
            (PROC + 4, 4),
            (PROC + 8, 44),
            (PROC + 16, u32::MAX),
            (PROC + 32, 0x5ff),
            (DATA + 8, 0x5fd),
        ] {
            let mut b = fixture();
            put(&mut b, at, value);
            assert!(matches!(read(&b, 0x2000, 0), Err(BAD_PDB)), "accepted corrupt field at {at}");
            assert_eq!(read(&b, 0x2000, SYMOPT_PUBLICS_ONLY).unwrap().publics.len(), 2);
        }
    }

    #[test]
    fn unsupported_types_preserve_publics_and_partial_omap_keeps_only_types() {
        let mut b = fixture();
        put(&mut b, PROC + 28, 0x74); // not a procedure
        put(&mut b, DATA + 4, 0x1001); // not data
        let a = read(&b, 0x2000, 0).unwrap();
        assert!(a.typed.is_empty());
        assert_eq!(a.publics.len(), 2);
        let mut b = fixture();
        short(&mut b, DBI + 132 + 6, 6);
        let a = read(&b, 0x2000, 0).unwrap();
        assert!(a.typed.is_empty() && a.publics.is_empty());
        assert!(a.cache.unwrap().types.is_some());
    }
}
