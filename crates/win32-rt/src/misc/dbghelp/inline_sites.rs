//! Offline C13 inline traces. Adapted from Wine 12.0-rc2
//! dlls/dbghelp/{pdb.c,symbol.c,dbghelp_private.h}, include/{dbghelp.h,
//! wine/mscvpdb.h}. Copyright 1993, 1996-1997 Eric Youngdale, 1999-2000
//! Ulrich Weigand, 2004-2009 Eric Pouech and 2004-2025 Eric Pouech for
//! CodeWeavers. LGPL-2.1-or-later.
//!
//! Decode procedure-relative CodeView binary annotations once, keeping
//! half-open line ranges and explicit scope parents. No stack or executable
//! memory is consulted to infer a missing frame.

use super::{
    read_le_u16 as word, read_le_u32 as dword,
    source_lines::{with_session, Maps},
    symbols::Local,
    type_info::{IdTable, TypeTable},
    MsfFile, PdbLineCache, SymModule,
};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::sync::OnceLock;

const DEBUG_S_INLINEELINES: u32 = 0xf6;
const S_END: u16 = 0x0006;
const S_BLOCK32: u16 = 0x1103;
const S_LPROC32: u16 = 0x110f;
const S_GPROC32: u16 = 0x1110;
const S_SEPCODE: u16 = 0x1132;
const S_LOCAL: u16 = 0x113e;
const S_LPROC32_ID: u16 = 0x1146;
const S_GPROC32_ID: u16 = 0x1147;
const S_INLINESITE: u16 = 0x114d;
const S_INLINESITE_END: u16 = 0x114e;
const S_PROC_ID_END: u16 = 0x114f;
const S_INLINESITE2: u16 = 0x115d;
pub(super) const INLINE: DWORD = 0x4000_0000;
pub(super) const REGULAR: DWORD = 0x8000_0000;
pub(super) const DEPTH_MASK: DWORD = 0x3fff_ffff;
const COMP_ERROR: DWORD = 0;
const COMP_IDENTICAL: DWORD = 1;
const COMP_STEPIN: DWORD = 2;
const COMP_STEPOUT: DWORD = 3;
type Result<T> = std::result::Result<T, DWORD>;

#[derive(Clone, Copy)]
struct Origin {
    file: u32,
    line: u32,
}

#[derive(Default)]
struct Sources {
    origins: Vec<(u32, Origin)>,
}

impl Sources {
    fn parse(mut c13: &[u8]) -> Option<Self> {
        let mut result = Self::default();
        while !c13.is_empty() {
            let (kind, body) = super::source_lines::subsection(&mut c13)?;
            if kind != DEBUG_S_INLINEELINES {
                continue;
            }
            let format = dword(body, 0)?;
            if format > 1 {
                return None;
            }
            let mut pos = 4;
            while pos < body.len() {
                let inlinee = dword(body, pos)?;
                let origin = Origin {
                    file: dword(body, pos + 4)?,
                    line: dword(body, pos + 8)?,
                };
                result.origins.try_reserve(1).ok()?;
                result.origins.push((inlinee, origin));
                pos += 12;
                if format == 1 {
                    let extra = dword(body, pos)? as usize;
                    pos = pos.checked_add(4 + 4 * extra)?;
                    if pos > body.len() {
                        return None;
                    }
                }
            }
        }
        result.origins.sort_unstable_by_key(|r| r.0);
        if result.origins.windows(2).any(|w| w[0].0 == w[1].0) {
            return None;
        }
        Some(result)
    }

    fn origin(&self, id: u32) -> Option<Origin> {
        let i = self.origins.binary_search_by_key(&id, |r| r.0).ok()?;
        Some(self.origins[i].1)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Line {
    pub(super) rva: u32,
    end: u32,
    pub(super) file_idx: usize,
    pub(super) line: DWORD,
}

struct Site {
    inlinee: u32,
    parent: Option<usize>,
    ranges: Vec<Line>,
    locals: Option<Vec<Local>>,
    index: OnceLock<DWORD>,
}

// Keep type validation shared across the module streams of one PDB. Drop
// this lookup cache when parsing ends, before publishing any inline sites.
pub(super) struct LocalReader<'a> {
    types: Option<&'a TypeTable>,
    sizes: std::collections::HashMap<DWORD, Option<DWORD>>,
    remaining: usize,
}

impl<'a> LocalReader<'a> {
    pub(super) fn new(types: Option<&'a TypeTable>, bytes: usize) -> Self {
        Self {
            types,
            sizes: Default::default(),
            remaining: bytes.min(64 << 20),
        }
    }

    fn read(&mut self, body: &[u8], locals: &mut Vec<Local>) -> Option<()> {
        let types = self.types?;
        let type_index = dword(body, 0)?;
        let flags = word(body, 4)?;
        // CV_LVARFLAGS: only fIsParam and fAddrTaken are supported.
        // S_DEFRANGE records do not establish a stable value or address.
        if flags & !3 != 0 {
            return Some(());
        }
        let bytes = body.get(6..)?;
        let end = bytes.iter().position(|&b| b == 0)?;
        if end == 0 || end > 2000 {
            return Some(());
        }
        let name = std::str::from_utf8(&bytes[..end]).ok()?;
        if !self.sizes.contains_key(&type_index) {
            if self.sizes.len() >= 1 << 20 {
                return None;
            }
            self.sizes.try_reserve(1).ok()?;
        }
        let Some(size) = *self.sizes.entry(type_index).or_insert_with(|| {
            let (_, length) = types.reference(type_index)?;
            DWORD::try_from(length?).ok().filter(|&n| n != 0)
        }) else {
            return Some(());
        };
        self.remaining = self.remaining.checked_sub(name.len())?;
        push(
            locals,
            Local {
                name: name.to_owned(),
                size,
                type_index,
                parameter: flags & 1 != 0,
            },
            &mut self.remaining,
        )
    }
}

struct Procedure {
    start: u32,
    end: u32,
    // None means that some scopes or annotations could not be decoded.
    // It is different from a validated function with no active inline site.
    sites: Option<Vec<Site>>,
}

struct Frame<'a> {
    site: &'a Site,
    line: Line,
}

impl Procedure {
    fn trace(&self, rva: u32) -> Result<Vec<Frame<'_>>> {
        let mut active = Vec::new();
        let mut parent = None;
        for (id, site) in self
            .sites
            .as_ref()
            .ok_or(err::ERROR_NOT_SUPPORTED)?
            .iter()
            .enumerate()
        {
            let stop = site.ranges.partition_point(|r| r.rva <= rva);
            if let Some(&line) = site.ranges[..stop].last().filter(|r| rva < r.end) {
                if parent != site.parent {
                    // Ambiguous sibling ranges or a missing enclosing site.
                    return Err(err::ERROR_INVALID_DATA);
                }
                active
                    .try_reserve(1)
                    .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                active.push(Frame { site, line });
                parent = Some(id);
            }
        }
        Ok(active)
    }

    // Microsoft models each PC as a conceptual stack of inline calls.
    // Compare the actual scope identities, outermost first. Two distinct
    // invocations may have the same function ID and even the same lines.
    fn compare(&self, before: u32, context: DWORD, after: u32) -> Result<DWORD> {
        let first = self.trace(before)?;
        match context {
            0 => {} // INLINE_FRAME_CONTEXT_INIT
            INLINE if !first.is_empty() => {}
            REGULAR if first.is_empty() => {}
            _ if context & !DEPTH_MASK == INLINE
                && (context & DEPTH_MASK) as usize >= first.len() =>
            {
                return Err(err::ERROR_NOT_FOUND);
            }
            // A selected outer frame or ignored trace needs debugger state.
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
        let second = self.trace(after)?;
        if !first
            .iter()
            .zip(&second)
            .all(|(a, b)| std::ptr::eq(a.site, b.site))
        {
            // A lateral change cannot distinguish step-over from a
            // different trace using this pair of locations alone.
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        match (first.len(), second.len()) {
            (a, b) if a == b => Ok(COMP_IDENTICAL),
            (a, b) if b == a + 1 => Ok(COMP_STEPIN),
            (a, b) if a == b + 1 => Ok(COMP_STEPOUT),
            _ => Err(err::ERROR_NOT_SUPPORTED),
        }
    }
}

struct Annotations<'a>(&'a [u8]);

impl Annotations<'_> {
    // CVUncompressData, not LEB128. Large values are stored big-endian.
    fn value(&mut self) -> Option<u32> {
        let (&first, tail) = self.0.split_first()?;
        let (mut value, remaining) = match first {
            0..=0x7f => (first as u32, 0),
            0x80..=0xbf => (u32::from(first & 0x3f), 1),
            0xc0..=0xdf => (u32::from(first & 0x1f), 3),
            _ => return None,
        };
        for &b in tail.get(..remaining)? {
            value = (value << 8) | u32::from(b);
        }
        self.0 = &tail[remaining..];
        Some(value)
    }

    fn delta(encoded: u32) -> i32 {
        let n = (encoded >> 1) as i32;
        if encoded & 1 == 0 {
            n
        } else {
            -n
        }
    }

    fn ranges(
        mut self,
        proc: &Procedure,
        mut src: Origin,
        resolve: &mut impl FnMut(u32) -> Option<usize>,
        budget: &mut usize,
    ) -> Option<Vec<Line>> {
        let mut result: Vec<Line> = Vec::new();
        let mut current = proc.start;
        let mut file = resolve(src.file)?;
        let mut pending = false;
        while !self.0.is_empty() {
            let op = self.value()?;
            if op == 0 {
                // Linker alignment padding.
                if self.0.iter().any(|&byte| byte != 0) {
                    return None;
                }
                break;
            }
            let arg = self.value()?;
            let mut explicit_end = None;
            let delta = match op {
                1 => {
                    // CodeOffset, relative to the containing procedure.
                    current = proc.start.checked_add(arg)?;
                    if current > proc.end || pending {
                        return None;
                    }
                    continue;
                }
                2 if arg == 0 => continue, // main code chunk only
                3 => arg,                  // ChangeCodeOffset
                4 => {
                    // ChangeCodeLength closes the current line.
                    current = current.checked_add(arg)?;
                    let row = result.last_mut()?;
                    if !pending || current < row.rva || current > proc.end {
                        return None;
                    }
                    row.end = current;
                    pending = false;
                    continue;
                }
                5 => {
                    file = resolve(arg)?;
                    continue;
                } // ChangeFile
                6 => {
                    src.line = src.line.checked_add_signed(Self::delta(arg))?;
                    continue;
                }
                // Range kind, columns and line-end deltas do not change
                // the start line, file or code extent requested by DbgHelp.
                7 | 9 | 10 | 13 => continue,
                8 if arg <= 1 => continue,
                11 => {
                    // ChangeCodeOffsetAndLineOffset
                    src.line = src.line.checked_add_signed(Self::delta(arg >> 4))?;
                    arg & 0xf
                }
                12 => {
                    // ChangeCodeLengthAndCodeOffset
                    explicit_end = Some(arg);
                    self.value()?
                }
                _ => return None,
            };
            current = current.checked_add(delta)?;
            if current >= proc.end || src.line == 0 {
                return None;
            }
            if let Some(last) = result.last_mut() {
                if pending {
                    if current < last.rva {
                        return None;
                    }
                    last.end = current;
                } else if current < last.end {
                    return None;
                }
            }
            let end = match explicit_end {
                Some(length) => current.checked_add(length)?,
                None => current,
            };
            if end > proc.end {
                return None;
            }
            pending = explicit_end.is_none();
            push(
                &mut result,
                Line {
                    rva: current,
                    end,
                    file_idx: file,
                    line: src.line,
                },
                budget,
            )?;
        }
        if pending || result.is_empty() {
            return None;
        }
        // Optimizers emit zero-byte markers for operations that disappeared.
        // Keep their line/file state without giving them an address.
        result.retain(|row| row.rva < row.end);
        Some(result)
    }
}

struct Record<'a> {
    kind: u16,
    body: &'a [u8],
    next: usize,
}

fn record(symbols: &[u8], pos: usize) -> Option<Record<'_>> {
    let size = word(symbols, pos)? as usize + 2;
    if size < 4 || size % 4 != 0 {
        return None;
    }
    let next = pos.checked_add(size)?;
    Some(Record {
        kind: word(symbols, pos + 2)?,
        body: symbols.get(pos + 4..next)?,
        next,
    })
}

#[derive(Clone, Copy)]
struct Scope {
    begin: usize,
    end: usize,
    site: Option<usize>,
    closer: u16,
}

fn sites(
    symbols: &[u8],
    procedure: &Procedure,
    outer: Scope,
    mut pos: usize,
    sources: &Sources,
    locals: &mut LocalReader<'_>,
    file_index: &mut impl FnMut(usize) -> Option<usize>,
    budget: &mut usize,
) -> Option<Vec<Site>> {
    let mut stack = vec![outer];
    let mut sites = Vec::new();
    while pos < outer.end {
        let scope = *stack.last()?;
        let rec = record(symbols, pos)?;
        if pos == scope.end {
            if rec.kind != scope.closer || !rec.body.is_empty() {
                return None;
            }
            stack.pop()?;
        } else {
            if rec.next > scope.end {
                return None;
            }
            match rec.kind {
                S_INLINESITE | S_INLINESITE2 | S_BLOCK32 => {
                    let parent = dword(rec.body, 0)? as usize;
                    let end = dword(rec.body, 4)? as usize;
                    if parent != scope.begin || end < rec.next || end >= scope.end {
                        return None;
                    }
                    let (site, closer) = if rec.kind == S_BLOCK32 {
                        (scope.site, S_END)
                    } else {
                        let inlinee = dword(rec.body, 8)?;
                        let offset = if rec.kind == S_INLINESITE { 12 } else { 16 };
                        let ranges = Annotations(rec.body.get(offset..)?).ranges(
                            procedure,
                            sources.origin(inlinee)?,
                            &mut |id| file_index(id as usize),
                            budget,
                        )?;
                        let index = sites.len();
                        push(
                            &mut sites,
                            Site {
                                inlinee,
                                parent: scope.site,
                                ranges,
                                locals: Some(Vec::new()),
                                index: OnceLock::new(),
                            },
                            budget,
                        )?;
                        (Some(index), S_INLINESITE_END)
                    };
                    stack.try_reserve(1).ok()?;
                    stack.push(Scope {
                        begin: pos,
                        end,
                        site,
                        closer,
                    });
                }
                // A block inherits its enclosing inlinee for nested sites,
                // but its own locals do not belong to that inlinee's scope.
                S_LOCAL if scope.closer == S_INLINESITE_END => {
                    let site = sites.get_mut(scope.site?)?;
                    if let Some(entries) = site.locals.as_mut() {
                        if locals.read(rec.body, entries).is_none() {
                            // Invalid metadata must not publish a partial
                            // scope or hide a separately verified line.
                            site.locals = None;
                        }
                    }
                }
                // Separated code requires mapping named fragments to
                // addresses. Do not treat their offsets as main-line code.
                S_SEPCODE | S_END | S_INLINESITE_END | S_PROC_ID_END | S_GPROC32 | S_LPROC32
                | S_GPROC32_ID | S_LPROC32_ID => return None,
                _ => {}
            }
        }
        pos = rec.next;
    }
    (pos == outer.end && stack.len() == 1).then_some(sites)
}

// Limit decoded persistent records to the size of the input PDB. In
// particular, every two-byte annotation must not allocate a full row
// indefinitely. No allocation is based on an unvalidated count.
fn push<T>(out: &mut Vec<T>, item: T, budget: &mut usize) -> Option<()> {
    *budget = budget.checked_sub(std::mem::size_of::<T>())?;
    out.try_reserve(1).ok()?;
    out.push(item);
    Some(())
}

#[derive(Default)]
pub(super) struct Table {
    procedures: Vec<Procedure>,
    ids: Option<IdTable>,
    remaining: usize,
}

impl Table {
    pub(super) fn new(size: usize) -> Self {
        Self {
            remaining: size,
            ..Default::default()
        }
    }

    pub(super) fn add_module(
        &mut self,
        symbols: &[u8],
        c13: &[u8],
        sections: &[u32],
        locals: &mut LocalReader<'_>,
        file_index: &mut impl FnMut(usize) -> Option<usize>,
    ) {
        if dword(symbols, 0) != Some(4) {
            return;
        }
        let old_len = self.procedures.len();
        let old_budget = self.remaining;
        if self
            .parse(symbols, c13, sections, locals, file_index)
            .is_none()
        {
            self.procedures.truncate(old_len);
            self.remaining = old_budget;
        }
    }

    fn parse(
        &mut self,
        symbols: &[u8],
        c13: &[u8],
        sections: &[u32],
        locals: &mut LocalReader<'_>,
        file_index: &mut impl FnMut(usize) -> Option<usize>,
    ) -> Option<()> {
        let sources = Sources::parse(c13)?;
        let mut pos = 4;
        while pos < symbols.len() {
            let rec = record(symbols, pos)?;
            if !matches!(
                rec.kind,
                S_GPROC32 | S_LPROC32 | S_GPROC32_ID | S_LPROC32_ID
            ) {
                pos = rec.next;
                continue;
            }
            let finish = dword(rec.body, 4)? as usize;
            if finish < rec.next || dword(rec.body, 0)? != 0 {
                return None;
            }
            let end_record = record(symbols, finish)?;
            if !matches!(end_record.kind, S_END | S_PROC_ID_END) || !end_record.body.is_empty() {
                return None;
            }
            let frame = Scope {
                begin: pos,
                end: finish,
                site: None,
                closer: end_record.kind,
            };
            pos = end_record.next;
            let section = word(rec.body, 32)?;
            let length = dword(rec.body, 12)?;
            // Discarded COMDATs can retain a tombstoned symbol.
            if section == 0 || length == 0 {
                continue;
            }
            if !rec.body.get(35..)?.contains(&0) {
                return None;
            }
            let start = sections
                .get(section as usize - 1)?
                .checked_add(dword(rec.body, 28)?)?;
            let mut proc = Procedure {
                start,
                end: start.checked_add(length)?,
                sites: None,
            };
            let mut budget = self.remaining;
            proc.sites = sites(
                symbols,
                &proc,
                frame,
                rec.next,
                &sources,
                locals,
                file_index,
                &mut budget,
            );
            if proc.sites.is_some() {
                self.remaining = budget;
            }
            push(&mut self.procedures, proc, &mut self.remaining)?;
        }
        Some(())
    }

    fn reject_overlaps(&mut self) {
        // Fold overlapping COMDATs into an unavailable interval. Their
        // caller-specific annotations cannot be chosen just from the PC.
        self.procedures.sort_unstable_by_key(|p| p.start);
        self.procedures.dedup_by(|next, prev| {
            if next.start >= prev.end {
                return false;
            }
            prev.end = prev.end.max(next.end);
            prev.sites = None;
            true
        });
    }

    // Binary annotations are relative to their source procedure. Only
    // shift them if that whole procedure maps by one unambiguous delta.
    // No site from a split or folded procedure can be safely selected.
    pub(super) fn remap(&mut self, maps: &Maps) {
        if self.procedures.is_empty() {
            return;
        }
        self.reject_overlaps();
        let Some(translate) = maps.inline_mapper(self.remaining) else {
            self.procedures.clear();
            return;
        };
        self.procedures.retain_mut(|proc| {
            let Some(image) = translate(proc.start..proc.end) else {
                return false;
            };
            for site in proc.sites.iter_mut().flatten() {
                for line in &mut site.ranges {
                    if line.rva < proc.start || line.rva >= line.end || line.end > proc.end {
                        return false;
                    }
                    // translate_range checked both endpoints of this
                    // containing interval and preserved its exact length.
                    line.rva = image.start + (line.rva - proc.start);
                    line.end = image.start + (line.end - proc.start);
                }
            }
            proc.start = image.start;
            proc.end = image.end;
            true
        });
    }

    pub(super) fn finish(&mut self, msf: &MsfFile<'_>) {
        self.reject_overlaps();
        if self
            .procedures
            .iter()
            .any(|p| p.sites.as_ref().is_some_and(|v| !v.is_empty()))
        {
            self.ids = IdTable::parse(msf);
        }
    }

    fn procedure(&self, rva: u32) -> Result<&Procedure> {
        if self.procedures.is_empty() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let stop = self.procedures.partition_point(|p| p.start <= rva);
        self.procedures[..stop]
            .last()
            .filter(|p| rva < p.end)
            .ok_or(err::ERROR_INVALID_ADDRESS)
    }

    fn frame(&self, rva: u32, context: DWORD) -> Result<Frame<'_>> {
        if context & !DEPTH_MASK != INLINE {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let trace = self.procedure(rva)?.trace(rva)?;
        trace
            .into_iter()
            .rev()
            .nth((context & DEPTH_MASK) as usize)
            .ok_or(err::ERROR_NOT_FOUND)
    }

    pub(super) fn line(&self, rva: u32, context: DWORD) -> Result<Line> {
        Ok(self.frame(rva, context)?.line)
    }

    // The caller holds the DbgHelp session lock. Reuse the index assigned
    // by SymFromInlineContext, including across discontiguous code ranges.
    pub(super) fn local_scope(
        &self,
        module: &SymModule,
        cache: &PdbLineCache,
        rva: u32,
        context: DWORD,
        last_index: &mut DWORD,
    ) -> Result<(DWORD, &[Local])> {
        let site = self.frame(rva, context)?.site;
        let locals = site.locals.as_deref().ok_or(err::ERROR_NOT_SUPPORTED)?;
        let symbol = site.symbol(module, cache, last_index)?;
        Ok((symbol.index, locals))
    }
}

fn at_pc<T>(
    process: HANDLE,
    address: u64,
    action: impl FnOnce(&SymModule, &PdbLineCache, u32, &mut DWORD) -> Result<T>,
) -> Result<T> {
    with_session(process, |state| {
        let module = state
            .modules
            .iter()
            .find(|m| m.contains(address))
            .cloned()
            .ok_or(err::ERROR_MOD_NOT_FOUND)?;
        let cache = state.line_cache(&module).ok_or(err::ERROR_NOT_SUPPORTED)?;
        let rva = u32::try_from(address - module.base).map_err(|_| err::ERROR_INVALID_ADDRESS)?;
        action(&module, &cache, rva, &mut state.last_index)
    })
}

pub(super) struct Symbol {
    pub(super) base: u64,
    pub(super) address: u64,
    pub(super) index: DWORD,
    pub(super) type_index: DWORD,
    pub(super) name: String,
}

impl Site {
    fn symbol(
        &self,
        module: &SymModule,
        cache: &PdbLineCache,
        last_index: &mut DWORD,
    ) -> Result<Symbol> {
        let ids = cache.inline.ids.as_ref().ok_or(err::ERROR_NOT_SUPPORTED)?;
        let types = cache.types.as_ref().ok_or(err::ERROR_NOT_SUPPORTED)?;
        let (type_index, name) = ids
            .function(types, self.inlinee)
            .ok_or(err::ERROR_NOT_SUPPORTED)?;
        // Wine defines displacement from the first range, including for
        // an inline function with discontiguous address ranges.
        let first = self.ranges.first().ok_or(err::ERROR_INVALID_DATA)?;
        let address = module
            .base
            .checked_add(u64::from(first.rva))
            .filter(|&a| module.contains(a))
            .ok_or(err::ERROR_INVALID_ADDRESS)?;
        // All access runs under the session lock. Never register an inline
        // record in the ordinary symbol list or shadow its enclosing code.
        let index = if let Some(index) = self.index.get() {
            *index
        } else {
            *last_index = last_index
                .checked_add(1)
                .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
            *self.index.get_or_init(|| *last_index)
        };
        Ok(Symbol {
            base: module.base,
            address,
            index,
            type_index,
            name,
        })
    }
}

pub(super) fn symbol(process: HANDLE, address: u64, context: DWORD) -> Result<Symbol> {
    at_pc(process, address, |module, cache, rva, last_index| {
        cache
            .inline
            .frame(rva, context)?
            .site
            .symbol(module, cache, last_index)
    })
}

pub(super) fn symbol_index(process: HANDLE, base: u64, index: DWORD) -> Result<Symbol> {
    with_session(process, |state| {
        let module = state
            .modules
            .iter()
            .find(|m| m.contains(base))
            .ok_or(err::ERROR_MOD_NOT_FOUND)?;
        let cache = state
            .pdb_lines
            .get(module)
            .and_then(Option::as_ref)
            .ok_or(err::ERROR_NOT_FOUND)?;
        let site = cache
            .inline
            .procedures
            .iter()
            .filter_map(|p| p.sites.as_deref())
            .flatten()
            .find(|s| s.index.get() == Some(&index))
            .ok_or(err::ERROR_NOT_FOUND)?;
        site.symbol(module, cache, &mut state.last_index)
    })
}

pub(super) fn inline_depth(process: HANDLE, address: u64) -> Result<DWORD> {
    at_pc(process, address, |_, cache, rva, _| {
        Ok(cache.inline.procedure(rva)?.trace(rva)?.len() as DWORD)
    })
}

pub unsafe extern "win64" fn SymAddrIncludeInlineTrace(process: HANDLE, address: u64) -> DWORD {
    // The native return value is the number of inline sites, with zero
    // indicating a non-inline address.
    match inline_depth(process, address) {
        Ok(depth) => depth,
        Err(error) => {
            crate::teb::set_last_error(error);
            0
        }
    }
}

pub unsafe extern "win64" fn SymCompareInlineTrace(
    process: HANDLE,
    address1: u64,
    context1: DWORD,
    return1: u64,
    address2: u64,
    return2: u64,
) -> DWORD {
    let comparison = at_pc(process, address1, |module, cache, first, _| {
        if return1 != return2 || !module.contains(address2) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let second =
            u32::try_from(address2 - module.base).map_err(|_| err::ERROR_INVALID_ADDRESS)?;
        let procedure = cache.inline.procedure(first)?;
        if !std::ptr::eq(procedure, cache.inline.procedure(second)?) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        procedure.compare(first, context1, second)
    });
    match comparison {
        Ok(result) => result,
        Err(error) => {
            if error == err::ERROR_NOT_SUPPORTED {
                log::warn!("SymCompareInlineTrace: unsupported transition from {address1:#x} context {context1:#x} to {address2:#x}");
            }
            crate::teb::set_last_error(error);
            COMP_ERROR
        }
    }
}

fn query(
    process: HANDLE,
    start: u64,
    start_context: DWORD,
    return_address: u64,
    current: u64,
) -> Result<(DWORD, DWORD)> {
    at_pc(process, current, |module, cache, rva, _| {
        let procedure = cache.inline.procedure(rva)?;
        let within = |address: u64| {
            module.contains(address)
                && address.checked_sub(module.base).is_some_and(|offset| {
                    (u64::from(procedure.start)..u64::from(procedure.end)).contains(&offset)
                })
        };
        if !within(start) && !within(return_address) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // Only a same-procedure initial query is determined by the
        // current address. A step from another frame needs caller state.
        if start_context != 0 || !within(start) {
            log::warn!("SymQueryInlineTrace: unsupported step from address {start:#x} with context {start_context:#x}");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let depth = procedure.trace(rva)?.len() as DWORD;
        Ok((if depth == 0 { REGULAR } else { INLINE }, depth))
    })
}

pub unsafe extern "win64" fn SymQueryInlineTrace(
    process: HANDLE,
    start: u64,
    start_context: DWORD,
    return_address: u64,
    current: u64,
    context: *mut DWORD,
    frame_index: *mut DWORD,
) -> BOOL {
    if context.is_null()
        || frame_index.is_null()
        || (context as usize).abs_diff(frame_index as usize) < 4
        || inaccessible(context as usize, 4, true).is_some()
        || inaccessible(frame_index as usize, 4, true).is_some()
    {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    match query(process, start, start_context, return_address, current) {
        Ok((mode, depth)) => {
            context.write_unaligned(mode);
            frame_index.write_unaligned(depth);
            TRUE
        }
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        parse_pdb_line_cache, proc_key,
        source_lines::{
            SymGetLineFromInlineContext, SymGetLineFromInlineContextW, SymGetLineNext64,
        },
        sym_table,
        symbols::{install_module, ModuleInfo},
        tests::build_minimal_pdb_with_id,
        SymInitialize, SymUnloadModule64, DEBUG_S_FILECHKSMS, DEBUG_S_LINES,
    };
    use super::*;

    const BASE: u64 = 0x1_32c0_0000;
    const PROC: u64 = BASE + 0x1200;

    fn put(dst: &mut [u8], pos: usize, value: u32) {
        dst[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn append(dst: &mut Vec<u8>, kind: u16, body: &[u8]) -> usize {
        let start = dst.len();
        dst.extend_from_slice(&[0, 0]);
        dst.extend_from_slice(&kind.to_le_bytes());
        dst.extend_from_slice(body);
        while dst.len() % 4 != 0 {
            dst.push(0);
        }
        let size = (dst.len() - start - 2) as u16;
        dst[start..start + 2].copy_from_slice(&size.to_le_bytes());
        start
    }

    fn types(ipi: bool) -> Vec<u8> {
        let mut bytes = vec![0; 56];
        put(&mut bytes, 0, 20040203);
        put(&mut bytes, 4, 56);
        put(&mut bytes, 8, 0x1000);
        put(&mut bytes, 12, if ipi { 0x1003 } else { 0x1002 });
        put(&mut bytes, 20, u32::MAX);
        if ipi {
            append(&mut bytes, 0x1605, b"\0\0\0\0demo\0");
            for name in [b"leaf\0".as_slice(), b"outer\0"] {
                let mut body = vec![0, 16, 0, 0, 1, 16, 0, 0];
                body.extend_from_slice(name);
                append(&mut bytes, 0x1601, &body);
            }
        } else {
            append(&mut bytes, 0x1201, &[0; 4]);
            append(
                &mut bytes,
                0x1008,
                &[0x74, 0, 0, 0, 0, 0, 0, 0, 0, 16, 0, 0],
            );
        }
        let length = bytes.len() - 56;
        put(&mut bytes, 16, length as u32);
        bytes
    }

    fn pdb() -> Vec<u8> {
        let mut symbols = 4u32.to_le_bytes().to_vec();
        let mut body = vec![0; 35];
        put(&mut body, 12, 64);
        put(&mut body, 24, 0x1001);
        put(&mut body, 28, 0x200);
        body[32] = 1;
        body.extend_from_slice(b"top\0");
        let top = append(&mut symbols, S_GPROC32, &body);
        let mut body = vec![0; 12];
        put(&mut body, 0, top as u32);
        put(&mut body, 8, 0x1002);
        body.extend_from_slice(&[11, 0x20, 11, 0x24, 11, 0x28, 4, 4]);
        let outer = append(&mut symbols, S_INLINESITE, &body);
        let mut body = vec![0; 16];
        put(&mut body, 0, outer as u32);
        put(&mut body, 8, 0x1001);
        put(&mut body, 12, 3);
        body.extend_from_slice(&[11, 0x24, 11, 0x24, 4, 4]);
        let inner = append(&mut symbols, S_INLINESITE2, &body);
        append(&mut symbols, S_LOCAL, b"\x74\0\0\0\0\0temp\0");
        append(&mut symbols, S_LOCAL, b"\x74\0\0\0\x04\0compiler\0");
        append(&mut symbols, S_LOCAL, b"\xff\xff\xff\xff\0\0broken\0");
        let mut body = vec![0; 20];
        put(&mut body, 0, inner as u32);
        let block = append(&mut symbols, S_BLOCK32, &body);
        append(&mut symbols, S_LOCAL, b"\x74\0\0\0\0\0nested\0");
        let block_end = append(&mut symbols, S_END, &[]);
        put(&mut symbols, block + 8, block_end as u32);
        let inner_end = append(&mut symbols, S_INLINESITE_END, &[]);
        put(&mut symbols, inner + 8, inner_end as u32);
        append(&mut symbols, S_LOCAL, b"\x23\0\0\0\x03\0input\0");
        for (at, kind) in [(outer, S_INLINESITE_END), (top, S_END)] {
            let end = append(&mut symbols, kind, &[]);
            put(&mut symbols, at + 8, end as u32);
        }
        let sym_size = symbols.len();
        let c13 = [
            DEBUG_S_FILECHKSMS,
            16,
            1,
            0,
            10,
            0,
            DEBUG_S_INLINEELINES,
            44,
            1,
            0x1001,
            8,
            10,
            1,
            0,
            0x1002,
            0,
            100,
            1,
            8,
            DEBUG_S_LINES,
            32,
            0x200,
            1,
            64,
            0,
            1,
            20,
            0,
            70,
        ];
        for word in c13 {
            symbols.extend_from_slice(&word.to_le_bytes());
        }
        let mut pdb = build_minimal_pdb_with_id("main.cpp\0header.hpp", 0x200, 70, [4; 16], 8);
        let tpi = types(false);
        let ipi = types(true);
        let msf = MsfFile::parse(&pdb).unwrap();
        let block = msf.block_size;
        let stream = |n: usize| msf.streams[n].1[0] as usize * block;
        let dbi = stream(3);
        let module = stream(6);
        let names = stream(1) + msf.streams[1].0 - 4;
        let tpi_page = (pdb.len() / block) as u32;
        let ipi_page = tpi_page + 1;
        // Move /names into stream 7 so the TPI and IPI streams occupy
        // their standard slots 2 and 4.
        let directory = [
            8,
            0,
            msf.streams[1].0 as u32,
            tpi.len() as u32,
            msf.streams[3].0 as u32,
            ipi.len() as u32,
            msf.streams[5].0 as u32,
            symbols.len() as u32,
            msf.streams[4].0 as u32,
            msf.streams[1].1[0],
            tpi_page,
            msf.streams[3].1[0],
            ipi_page,
            msf.streams[5].1[0],
            msf.streams[6].1[0],
            msf.streams[4].1[0],
        ];
        put(&mut pdb, names, 7);
        put(&mut pdb, dbi + 100, sym_size as u32);
        put(&mut pdb, dbi + 108, (4 * c13.len()) as u32);
        put(&mut pdb, 40, ipi_page + 1);
        put(&mut pdb, 44, (4 * directory.len()) as u32);
        for (i, word) in directory.into_iter().enumerate() {
            put(&mut pdb, 2 * block + i * 4, word);
        }
        pdb[module..module + symbols.len()].copy_from_slice(&symbols);
        for stream in [tpi, ipi] {
            let size = pdb.len() + block;
            pdb.extend_from_slice(&stream);
            pdb.resize(size, 0);
        }
        pdb
    }

    fn optimized(from: &[u32], to: &[u32]) -> PdbLineCache {
        let mut pdb = pdb();
        let msf = MsfFile::parse(&pdb).unwrap();
        let block = msf.block_size;
        let dir = block * 2;
        let stream = |i: usize| msf.streams[i].1[0] as usize * block;
        let dbi = stream(3);
        let section = stream(5);
        let old = msf.streams[3].0;
        let debug = dbi + old - 12;
        let original = msf.read_stream(5).unwrap();
        // Add SectionHdrOrig, OMAP_TO_SRC and OMAP_FROM_SRC. Stream 5
        // remains the relocated image's section header.
        put(&mut pdb, section + 12, 0x2000);
        put(&mut pdb, dbi + 48, 22);
        put(&mut pdb, dir + 16, old as u32 + 10);
        pdb[debug + 12..debug + 22].fill(0xff);
        for (offset, stream) in [(6, 9u16), (8, 10), (20, 8)] {
            pdb[debug + offset..debug + offset + 2].copy_from_slice(&stream.to_le_bytes());
        }
        put(&mut pdb, dir, 11);
        put(&mut pdb, 44, 88);
        pdb.copy_within(dir + 36..dir + 64, dir + 48);
        let encoded = |m: &[u32]| m.iter().flat_map(|word| word.to_le_bytes()).collect();
        for (i, payload) in [original, encoded(to), encoded(from)]
            .into_iter()
            .enumerate()
        {
            let index = pdb.len() / block;
            put(&mut pdb, dir + 36 + i * 4, payload.len() as u32);
            put(&mut pdb, dir + 76 + i * 4, index as u32);
            pdb.extend_from_slice(&payload);
            pdb.resize((index + 1) * block, 0);
        }
        let blocks = pdb.len() / block;
        put(&mut pdb, 40, blocks as u32);
        parse_pdb_line_cache(&pdb, &[], Some(([4; 16], 8))).unwrap()
    }

    #[test]
    fn optimized_inline_procedures_require_a_unique_reciprocal_mapping() {
        let from = &[0x1200, 0x2200, 0x1240, 0];
        let to = &[0x2200, 0x1200, 0x2240, 0];
        let cache = optimized(from, to);
        assert_eq!(cache.lines[0].rva, 0x2200);
        assert!(cache.inline.procedure(0x1209).is_err());
        let proc = cache.inline.procedure(0x2209).unwrap();
        assert_eq!((proc.start, proc.end), (0x2200, 0x2240));
        let inner = cache.inline.line(0x2209, INLINE).unwrap();
        let outer = cache.inline.line(0x2209, INLINE + 1).unwrap();
        assert_eq!((inner.rva, inner.line), (0x2208, 12));
        assert_eq!((outer.rva, outer.line), (0x2204, 102));
        let trace = proc.trace(0x2209).unwrap();
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[1].site.locals.as_ref().unwrap()[0].name, "temp");
        assert!(cache.inline.procedure(0x2240).is_err());
        let split = &[0x1200, 0x2200, 0x1210, 0x2210, 0x1240, 0];
        let deleted = &[0x1200, 0x2200, 0x1210, 0];
        let folded = &[0x1200, 0x2200, 0x1240, 0, 0x1300, 0x2210, 0x1310, 0];
        let duplicate = &[0x2200, 0x1200, 0x2240, 0, 0x2300, 0x1210, 0x2310, 0];
        for cache in [
            optimized(split, to),
            optimized(deleted, to),
            optimized(folded, to),
            optimized(from, duplicate),
        ] {
            assert!(cache.inline.procedure(0x2209).is_err());
            assert_eq!(cache.lines[0].rva, 0x2200);
            assert!(cache.types.is_some());
        }
    }

    struct Fixture(HANDLE);

    impl Fixture {
        fn new() -> Self {
            let state = Self(0x711111 as HANDLE);
            unsafe {
                assert_eq!(SymInitialize(state.0, c"".as_ptr().cast(), FALSE), TRUE);
            }
            state.install();
            state
        }

        fn install(&self) {
            let cache = parse_pdb_line_cache(&pdb(), &[], Some(([4; 16], 8))).unwrap();
            let module = SymModule {
                base: BASE,
                size: 0x4000,
                module_name: "inline".into(),
                image_name: "inline.pdb".into(),
            };
            assert_eq!(
                install_module(
                    self.0,
                    module,
                    ModuleInfo::default(),
                    Vec::new(),
                    Some(cache)
                ),
                Ok(BASE)
            );
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            sym_table().lock().unwrap().remove(&proc_key(self.0));
        }
    }

    #[test]
    fn stack_walk_ex_visits_innermost_site_first_and_only_pops_physical_frames() {
        use super::super::{flat_addr, StackFrame64, StackWalkEx, IMAGE_FILE_MACHINE_AMD64};
        use std::ptr::{null, null_mut};

        let state = Fixture::new();
        let stack = [PROC + 32, 0, 0, 0, 0, 0];
        let mut raw = [0u8; 272];
        let p = raw.as_mut_ptr();
        let mut frame = StackFrame64::default();
        frame.addr_pc = flat_addr(PROC + 4);
        frame.addr_stack = flat_addr(stack.as_ptr() as u64);
        unsafe {
            p.cast::<StackFrame64>().write_unaligned(frame);
            p.add(264).cast::<DWORD>().write_unaligned(272);
            for (expected, slot) in [(INLINE, 0), (INLINE + 1, 0), (REGULAR, 0), (REGULAR, 1)] {
                assert_eq!(
                    StackWalkEx(
                        IMAGE_FILE_MACHINE_AMD64,
                        state.0,
                        null_mut(),
                        p,
                        null_mut(),
                        null(),
                        null(),
                        null(),
                        null(),
                        0,
                    ),
                    TRUE
                );
                frame = p.cast::<StackFrame64>().read_unaligned();
                assert_eq!(p.add(268).cast::<DWORD>().read_unaligned(), expected);
                assert_eq!(frame.addr_pc.offset, if slot == 0 { PROC + 4 } else { PROC + 32 });
                assert_eq!(frame.addr_stack.offset, stack.as_ptr().add(slot) as u64);
            }
        }
    }

    #[test]
    fn nested_queries_use_real_scopes_source_files_and_session_local_indices() {
        let state = Fixture::new();
        let process = state.0;
        let mut bytes = [0xabu8; 10];
        let mut line = [0xccu8; 42];
        unsafe {
            let ctx = bytes.as_mut_ptr().add(1).cast::<DWORD>();
            let idx = ctx.add(1);
            for (offset, depth) in [
                (0, 1),
                (3, 1),
                (4, 2),
                (11, 2),
                (12, 1),
                (15, 1),
                (16, 0),
                (63, 0),
            ] {
                let addr = PROC + offset;
                assert_eq!(SymAddrIncludeInlineTrace(process, addr), depth);
                assert_eq!(
                    SymQueryInlineTrace(process, PROC, 0, 0, addr, ctx, idx),
                    TRUE
                );
                assert_eq!(idx.read_unaligned(), depth);
                assert_eq!(
                    ctx.read_unaligned(),
                    if depth == 0 { REGULAR } else { INLINE }
                );
            }
            assert_eq!((bytes[0], bytes[9]), (0xab, 0xab));
            let original = bytes;
            for (start, context, ret, error) in [
                (PROC, INLINE, 0, err::ERROR_NOT_SUPPORTED),
                (PROC - 1, 0, PROC, err::ERROR_NOT_SUPPORTED),
                (PROC - 1, 0, 0, err::ERROR_INVALID_PARAMETER),
            ] {
                assert_eq!(
                    SymQueryInlineTrace(process, start, context, ret, PROC + 5, ctx, idx),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(bytes, original);
            }
            assert_eq!(
                SymQueryInlineTrace(process, PROC, 0, 0, PROC, ctx, ctx),
                FALSE
            );
            assert_eq!(bytes, original);

            let out = line.as_mut_ptr().add(1);
            out.cast::<DWORD>().write_unaligned(40);
            let mut disp = 0xffffffff;
            assert_eq!(
                SymGetLineFromInlineContext(process, PROC + 9, INLINE, BASE, &mut disp, out),
                TRUE
            );
            assert_eq!(disp, 1);
            assert_eq!(out.add(16).cast::<DWORD>().read_unaligned(), 12);
            assert_eq!(out.add(32).cast::<u64>().read_unaligned(), PROC + 8);
            assert_eq!(
                crate::strings::from_ansi(out.add(24).cast::<LPCSTR>().read_unaligned()),
                "header.hpp"
            );
            assert_eq!(out.add(8).cast::<usize>().read_unaligned(), 0);
            assert_eq!(SymGetLineNext64(process, out), FALSE);
            assert_eq!(
                SymGetLineFromInlineContextW(process, PROC + 9, INLINE + 1, BASE, &mut disp, out),
                TRUE
            );
            assert_eq!(disp, 5);
            assert_eq!(out.add(16).cast::<DWORD>().read_unaligned(), 102);
            assert_eq!(
                crate::strings::from_wide(out.add(24).cast::<LPCWSTR>().read_unaligned()),
                "main.cpp"
            );
            assert_eq!((line[0], line[41]), (0xcc, 0xcc));
            let before = line;
            assert_eq!(
                SymGetLineFromInlineContext(process, PROC + 9, INLINE + 2, BASE, &mut disp, out),
                FALSE
            );
            assert_eq!(line, before);
            assert_eq!(disp, 5);

            let inner = symbol(process, PROC + 9, INLINE).unwrap();
            assert_eq!(inner.name, "demo::leaf");
            assert_eq!(
                (inner.type_index, inner.address, inner.base),
                (0x1001, PROC + 4, BASE)
            );
            assert_eq!(
                symbol(process, PROC + 5, INLINE).unwrap().index,
                inner.index
            );
            assert_eq!(
                symbol_index(process, BASE, inner.index).unwrap().name,
                inner.name
            );
            let outer = symbol(process, PROC + 5, INLINE + 1).unwrap();
            assert_eq!(outer.name, "demo::outer");
            assert_ne!(inner.index, outer.index);
            assert_eq!(SymUnloadModule64(process, BASE), TRUE);
            assert!(symbol_index(process, BASE, inner.index).is_err());
            state.install();
            assert_ne!(
                symbol(process, PROC + 5, INLINE).unwrap().index,
                inner.index
            );
            assert!(symbol_index(process, BASE, inner.index).is_err());
        }
    }

    #[test]
    fn inline_locals_belong_to_the_declaring_site_only() {
        let state = Fixture::new();
        let locals = |offset, context| {
            at_pc(state.0, PROC + offset, |module, cache, rva, last| {
                let (site, locals) = cache
                    .inline
                    .local_scope(module, cache, rva, context, last)?;
                Ok((site, locals.to_vec()))
            })
        };
        let (inner, inner_locals) = locals(5, INLINE).unwrap();
        assert_eq!(
            inner_locals,
            [Local {
                name: "temp".into(),
                size: 4,
                type_index: 0x74,
                parameter: false
            }]
        );
        let (outer, outer_locals) = locals(5, INLINE + 1).unwrap();
        assert_ne!(outer, inner);
        assert_eq!(
            outer_locals,
            [Local {
                name: "input".into(),
                size: 8,
                type_index: 0x23,
                parameter: true
            }]
        );
        assert_eq!(locals(0, INLINE).unwrap(), (outer, outer_locals));
        assert_eq!(symbol(state.0, PROC + 5, INLINE).unwrap().index, inner);
        assert_eq!(locals(5, INLINE + 2), Err(err::ERROR_NOT_FOUND));
        assert_eq!(locals(5, REGULAR), Err(err::ERROR_INVALID_PARAMETER));
        assert_eq!(locals(20, INLINE), Err(err::ERROR_NOT_FOUND));
    }

    #[test]
    fn unreadable_local_scope_preserves_the_line_and_neighboring_site() {
        let mut bytes = pdb();
        let name = bytes.windows(5).position(|w| w == b"temp\0").unwrap();
        bytes[name] = 0xff;
        let cache = parse_pdb_line_cache(&bytes, &[], None).unwrap();
        let frame = |depth| cache.inline.frame(0x1205, INLINE + depth).unwrap();
        assert!(frame(0).site.locals.is_none());
        assert_eq!(frame(0).line.line, 11);
        assert_eq!(frame(1).site.locals.as_ref().unwrap()[0].name, "input");
    }

    #[test]
    fn compare_uses_real_inline_scope_identity_and_single_level_steps() {
        let state = Fixture::new();
        let compare = |a, context, ret1, b, ret2| unsafe {
            SymCompareInlineTrace(state.0, PROC + a, context, ret1, PROC + b, ret2)
        };
        assert_eq!(compare(16, REGULAR, 0, 63, 0), COMP_IDENTICAL);
        assert_eq!(compare(0, 0, 0, 12, 0), COMP_IDENTICAL);
        assert_eq!(compare(4, INLINE, BASE, 11, BASE), COMP_IDENTICAL);
        assert_eq!(compare(16, REGULAR, 0, 0, 0), COMP_STEPIN);
        assert_eq!(compare(3, INLINE, BASE, 4, BASE), COMP_STEPIN);
        assert_eq!(compare(11, INLINE, BASE, 12, BASE), COMP_STEPOUT);
        assert_eq!(compare(15, 0, 0, 16, 0), COMP_STEPOUT);
        for (a, context, ret1, b, ret2, error) in [
            (16, INLINE, 0, 17, 0, err::ERROR_NOT_FOUND),
            (4, INLINE + 1, 0, 5, 0, err::ERROR_NOT_SUPPORTED),
            (4, INLINE + 2, 0, 5, 0, err::ERROR_NOT_FOUND),
            (4, INLINE, 0, 16, 0, err::ERROR_NOT_SUPPORTED),
            (0, INLINE, BASE, 4, BASE + 1, err::ERROR_NOT_SUPPORTED),
            (0, 0, 0, 64, 0, err::ERROR_INVALID_ADDRESS),
            (0, u32::MAX, 0, 4, 0, err::ERROR_NOT_SUPPORTED),
        ] {
            assert_eq!(compare(a, context, ret1, b, ret2), COMP_ERROR);
            assert_eq!(crate::teb::last_error(), error);
        }
        unsafe {
            assert_eq!(SymUnloadModule64(state.0, BASE), TRUE);
        }
        assert_eq!(compare(0, 0, 0, 12, 0), COMP_ERROR);
        assert_eq!(crate::teb::last_error(), err::ERROR_MOD_NOT_FOUND);
    }

    #[test]
    fn compare_distinguishes_repeated_invocations_from_split_ranges() {
        let row = |rva| Line {
            rva,
            end: rva + 2,
            file_idx: 0,
            line: 1,
        };
        let site = |ranges| Site {
            inlinee: 0x1000,
            parent: None,
            ranges,
            locals: Some(Vec::new()),
            index: OnceLock::new(),
        };
        let procedure = Procedure {
            start: 0,
            end: 6,
            sites: Some(vec![site(vec![row(0), row(4)]), site(vec![row(2)])]),
        };
        assert_eq!(procedure.compare(0, INLINE, 4), Ok(COMP_IDENTICAL));
        assert_eq!(
            procedure.compare(0, INLINE, 2),
            Err(err::ERROR_NOT_SUPPORTED)
        );
    }

    #[test]
    fn annotation_boundaries_reject_incomplete_ranges_and_bad_operands() {
        let mut values = Annotations(&[0x7f, 0x80, 0x80, 0xc0, 0x00, 0x40, 0x00, 0xe0]);
        assert_eq!(values.value(), Some(0x7f));
        assert_eq!(values.value(), Some(0x80));
        assert_eq!(values.value(), Some(0x4000));
        assert_eq!(values.value(), None);
        let parse = |bytes: &[u8]| {
            let procedure = Procedure {
                start: 0x100,
                end: 0x180,
                sites: None,
            };
            let origin = Origin { file: 0, line: 10 };
            let mut budget = 4096;
            Annotations(bytes).ranges(
                &procedure,
                origin,
                &mut |id| match id {
                    0 => Some(0),
                    8 => Some(1),
                    _ => None,
                },
                &mut budget,
            )
        };
        let rows = parse(&[3, 0, 4, 0, 6, 5, 5, 8, 12, 3, 4, 0, 0]).unwrap();
        assert_eq!(rows.len(), 1);
        let row = rows[0];
        assert_eq!(
            (row.rva, row.end, row.file_idx, row.line),
            (0x104, 0x107, 1, 8)
        );
        for malformed in [
            &[3, 4][..],
            &[4, 1],
            &[12, 3],
            &[2, 1, 3, 0, 4, 1],
            &[3, 0, 4, 0x80],
            &[3, 0, 4, 0x80, 0x81],
            &[3, 0, 4, 1, 0, 1],
            &[5, 2, 3, 0, 4, 1],
            &[6, 25, 3, 0, 4, 1],
            &[14, 0],
        ] {
            assert!(parse(malformed).is_none(), "{malformed:?}");
        }
    }

    #[test]
    fn malformed_scope_offsets_do_not_publish_a_partial_trace() {
        let mut bytes = pdb();
        let msf = MsfFile::parse(&bytes).unwrap();
        let offset = msf.streams[6].1[0] as usize * msf.block_size;
        let outer = record(&bytes[offset..], 4).unwrap().next;
        let inner = record(&bytes[offset..], outer).unwrap().next;
        put(&mut bytes, offset + inner + 4, 4); // bypass the enclosing site
        let cache = parse_pdb_line_cache(&bytes, &[], None).unwrap();
        assert_eq!(cache.lines.len(), 1);
        assert!(matches!(
            cache.inline.line(0x1205, INLINE),
            Err(err::ERROR_NOT_SUPPORTED)
        ));
    }

    #[test]
    fn inline_exports_use_the_win64_query_and_depth_signatures() {
        let depth: unsafe extern "win64" fn(HANDLE, u64) -> DWORD = SymAddrIncludeInlineTrace;
        let compare: unsafe extern "win64" fn(HANDLE, u64, DWORD, u64, u64, u64) -> DWORD =
            SymCompareInlineTrace;
        let query: unsafe extern "win64" fn(
            HANDLE,
            u64,
            DWORD,
            u64,
            u64,
            *mut DWORD,
            *mut DWORD,
        ) -> BOOL = SymQueryInlineTrace;
        assert_eq!(
            crate::lookup("dbghelp.dll", "SymAddrIncludeInlineTrace"),
            Some(depth as *const ())
        );
        assert_eq!(
            crate::lookup("dbghelp.dll", "SymCompareInlineTrace"),
            Some(compare as *const ())
        );
        assert_eq!(
            crate::lookup("dbghelp.dll", "SymQueryInlineTrace"),
            Some(query as *const ())
        );
    }
}
