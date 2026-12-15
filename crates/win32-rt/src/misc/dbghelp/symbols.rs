//! Symbol lookup and enumeration over caller-added symbols and the public
//! exports of offline PE files. No process inspection or symbol server.
//! Adapted from Wine 12.0-rc2 dlls/dbghelp/{symbol.c,module.c,dbghelp.c} and
//! include/{dbghelp.h,cvconst.h}. Copyright 1993 Eric Youngdale and
//! 2000-2007 Eric Pouech. LGPL-2.1-or-later.

use super::{
    matching, proc_key, sym_table, PdbLineCache, SymModule, SymState, ERROR_MOD_NOT_FOUND, OPTIONS,
};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::ffi::c_void;
use std::sync::{atomic::Ordering, Arc};

const MAX_NAME: usize = 2000;
const CASE_INSENSITIVE: u32 = 0x0001;
const DEFERRED_LOADS: u32 = 0x0004;
const SYM_DEFERRED: u32 = 5;
const TAG_FUNCTION: u32 = 5;
const TAG_DATA: u32 = 7;
const TAG_PUBLIC: u32 = 10;
const TAG_CUSTOM: u32 = 26;
const FLAG_EXPORT: u32 = 0x0200;
const FLAG_VIRTUAL: u32 = 0x1000;

type Result<T> = std::result::Result<T, u32>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Local {
    pub(super) name: String,
    pub(super) size: u32,
    pub(super) type_index: u32,
    pub(super) parameter: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Typed {
    pub(super) locals: Vec<Local>,
    pub(super) name: String,
    pub(super) rva: u32,
    pub(super) size: u32,
    pub(super) type_index: u32,
    pub(super) tag: u32,
    pub(super) flags: u32,
}

#[derive(Default)]
pub(super) struct ModuleInfo {
    pub(super) sym_type: u32,
    pub(super) alias: Option<String>,
    pub(super) loaded_image: String,
    pub(super) timestamp: u32,
    pub(super) checksum: u32,
    pub(super) pdb: String,
    pub(super) pdb_sig: u32,
    pub(super) pdb_guid: [u8; 16],
    pub(super) pdb_age: u32,
    pub(super) pdb_unmatched: bool,
    /// Validated CodeView public names, RVAs and PUBSYMFLAGS.
    pub(super) publics: Vec<(String, u32, u32)>,
    pub(super) typed: Vec<Typed>,
    pub(super) methods: Vec<(u32, Typed)>,
    pub(super) unwind: super::unwind_info::Catalog,
}

// A Store can also be attached to an existing manually registered module
// by SymAddSymbol. Only SymLoadModuleEx stores have offline file metadata.
#[derive(Default)]
pub(super) struct Store {
    pub(super) source_index: Option<Arc<super::source_tokens::SourceIndex>>,
    info: Option<ModuleInfo>,
    deferred: bool,
    entries: Vec<Arc<Entry>>,
    tokens: std::collections::HashMap<u32, Arc<Entry>>,
    // Indexed separately from globals so a lexical symbol has no address
    // coverage and does not contribute to the module's count of exports.
    locals: std::collections::HashMap<u32, Vec<Arc<Entry>>>,
}

#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub(super) base: u64,
    index: u32,
    frame: Option<[u64; 4]>,
}

struct Entry {
    base: u64,
    scope: u32,
    type_index: u32,
    address: u64,
    index: u32,
    name: String,
    size: u32,
    tag: u32,
    flags: u32,
}

impl From<super::inline_sites::Symbol> for Entry {
    fn from(site: super::inline_sites::Symbol) -> Self {
        Self {
            base: site.base,
            scope: 0,
            address: site.address,
            index: site.index,
            name: site.name,
            type_index: site.type_index,
            tag: 32, // SymTagInlineSite
            size: 0,
            flags: 0,
        }
    }
}

impl Entry {
    fn covers(&self, address: u64) -> bool {
        address
            .checked_sub(self.address)
            .is_some_and(|offset| offset < self.size.max(1) as u64)
    }
}

impl Store {
    pub(super) fn is_virtual(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|info| info.sym_type == super::module_file::SYM_VIRTUAL)
    }

    pub(super) fn offline(&self) -> bool {
        self.info.is_some()
    }

    pub(super) fn unwind(&self, rva: u32) -> Option<Result<Vec<u8>>> {
        self.info.as_ref().map(|info| info.unwind.get(rva))
    }

    pub(super) fn resolve(&mut self) {
        self.deferred = false;
    }
}

/// Assign each record a nonzero index. It is stable across insertions and
/// deletions, and never reused for another symbol within this session.
fn next_index(index: &mut u32) -> Result<u32> {
    *index = index.checked_add(1).ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    Ok(*index)
}

// Register only lexical metadata provided by a validated CodeView record.
// No variable's machine address, value, or live interval can be inferred
// from S_LOCAL. Do not synthesize REGISTER, FRAMEREL, or VALUEPRESENT.
fn register_locals(
    groups: &mut std::collections::HashMap<u32, Vec<Arc<Entry>>>,
    base: u64,
    scope: u32,
    locals: &[Local],
    last_index: &mut u32,
) -> Result<()> {
    if locals.is_empty() || groups.contains_key(&scope) {
        return Ok(());
    }
    groups
        .try_reserve(1)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(locals.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut next = *last_index;
    for local in locals {
        if local.name.is_empty()
            || local.name.len() > MAX_NAME
            || local.name.contains('\0')
            || local.size == 0
            || local.type_index == 0
        {
            return Err(err::ERROR_INVALID_DATA);
        }
        entries.push(Arc::new(Entry {
            base,
            scope,
            type_index: local.type_index,
            address: 0,
            index: next_index(&mut next)?,
            name: local.name.clone(),
            size: local.size,
            tag: TAG_DATA,
            flags: if local.parameter { 0x00c0 } else { 0x0080 },
        }));
    }
    groups.insert(scope, entries);
    *last_index = next;
    Ok(())
}

pub(super) fn install_module(
    process: HANDLE,
    module: SymModule,
    mut info: ModuleInfo,
    exports: Vec<(String, u32)>,
    lines: Option<PdbLineCache>,
) -> Result<u64> {
    let base = module.base;
    if base == 0 || module.size == 0 || base.checked_add(u64::from(module.size) - 1).is_none() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut sessions = sym_table().lock().unwrap();
    let state = sessions
        .get_mut(&proc_key(process))
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    if state.modules.iter().any(|m| m.base == base) {
        crate::teb::set_last_error(err::ERROR_SUCCESS);
        return Ok(0);
    }
    let mut last_index = state.last_index;
    let mut entries = Vec::new();
    let count = exports
        .len()
        .checked_add(info.publics.len())
        .and_then(|n| n.checked_add(info.typed.len()))
        .and_then(|n| n.checked_add(info.methods.len()))
        .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
    entries
        .try_reserve_exact(count)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let publics = std::mem::take(&mut info.publics);
    let records = exports
        .into_iter()
        .map(|(name, rva)| (name, rva, FLAG_EXPORT))
        .chain(publics.into_iter().map(|(name, rva, raw)| {
            // CV_PUBSYMFLAGS marks code and functions in the low two bits.
            let flags = if raw & 3 != 0 { 0x0040_0000 } else { 0 };
            (name, rva, flags)
        }));
    let typed = std::mem::take(&mut info.typed);
    let records = records
        .map(|(name, rva, flags)| Typed {
            name,
            rva,
            size: 0,
            type_index: 0,
            tag: TAG_PUBLIC,
            flags,
            locals: Vec::new(),
        })
        .chain(typed)
        .map(|record| (None, record))
        .chain(std::mem::take(&mut info.methods).into_iter().map(|(token, record)| (Some(token), record)));
    let mut groups = std::collections::HashMap::new();
    let mut tokens = std::collections::HashMap::new();
    for (token, Typed {
        name,
        rva,
        size,
        type_index,
        tag,
        flags,
        locals,
    }) in records
    {
        if rva >= module.size
            || size > module.size - rva
            || name.is_empty()
            || name.len() > MAX_NAME
            || name.contains('\0')
        {
            return Err(err::ERROR_INVALID_DATA);
        }
        if !locals.is_empty() && tag != TAG_FUNCTION {
            return Err(err::ERROR_INVALID_DATA);
        }
        let index = next_index(&mut last_index)?;
        register_locals(&mut groups, base, index, &locals, &mut last_index)?;
        let record = Arc::new(Entry {
            base,
            scope: 0,
            address: base + u64::from(rva),
            index,
            name,
            size,
            type_index,
            tag,
            flags,
        });
        if let Some(token) = token {
            tokens.insert(token, Arc::clone(&record));
        }
        entries.push(record);
    }
    entries.sort_unstable_by_key(|s| (s.address, s.index));
    // A file can be validated and its metadata parsed up front while the
    // symbol table remains deferred until the first symbol or line request.
    let deferred = OPTIONS.load(Ordering::Relaxed) & DEFERRED_LOADS != 0;
    // Wine module.c removes an older module that hides the new base. If
    // the new module surrounds a higher base, keep that older module.
    state.modules.retain(|m| {
        if m.contains(base) {
            if state.scope.is_some_and(|scope| scope.base == m.base) {
                state.scope = None;
            }
            state.records.remove(&m.base);
            state.pdb_lines.remove(m);
            return false;
        }
        true
    });
    state.last_index = last_index;
    state.records.insert(
        base,
        Store {
            source_index: None,
            info: Some(info),
            deferred,
            entries,
            tokens,
            locals: groups,
        },
    );
    if let Some(cache) = lines {
        state
            .pdb_lines
            .insert(module.clone(), Some(Arc::new(cache)));
    }
    state.modules.push(module);
    Ok(base)
}

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn finish(result: Result<()>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(code) => fail(code),
    }
}

pub(super) fn insensitive() -> bool {
    OPTIONS.load(Ordering::Relaxed) & CASE_INSENSITIVE != 0
}

fn same(a: &str, b: &str, ignore_case: bool) -> bool {
    a == b
        || (ignore_case
            && (a.eq_ignore_ascii_case(b)
                || a.encode_utf16()
                    .map(crate::strings::wupper)
                    .eq(b.encode_utf16().map(crate::strings::wupper))))
}

fn glob(text: &str, pattern: &str, ignore_case: bool) -> bool {
    pattern == "*"
        || matching::matches(
            text.encode_utf16().collect(),
            pattern.encode_utf16().collect(),
            (!ignore_case) as BOOL,
        )
}

pub(super) fn matches_module(
    module: &SymModule,
    store: &Store,
    wanted: &str,
    pattern: bool,
) -> bool {
    let check = |name: &str| {
        if pattern {
            glob(name, wanted, true)
        } else {
            same(name, wanted, true)
        }
    };
    if check(&module.module_name)
        || store
            .info
            .as_ref()
            .and_then(|i| i.alias.as_deref())
            .is_some_and(check)
    {
        return true;
    }
    let leaf = module
        .image_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default();
    let stem = leaf.rsplit_once('.').map_or(leaf, |(s, _)| s);
    !leaf.is_empty() && (check(leaf) || check(stem))
}

fn with_state<T>(process: HANDLE, op: impl FnOnce(&mut SymState) -> Result<T>) -> Result<T> {
    let mut sessions = sym_table().lock().unwrap();
    let state = sessions
        .get_mut(&proc_key(process))
        .ok_or(err::ERROR_INVALID_HANDLE)?;
    op(state)
}

fn check_address(state: &SymState, base: u64, address: u64) -> Result<()> {
    let module = state
        .modules
        .iter()
        .find(|m| m.base == base)
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    if !module.contains(address) {
        return Err(err::ERROR_INVALID_ADDRESS);
    }
    Ok(())
}

fn add(
    process: HANDLE,
    base: u64,
    name: Option<String>,
    address: u64,
    size: u32,
    wide: bool,
) -> Result<()> {
    with_state(process, |state| {
        insert_user_symbol(state, base, name, address, size, wide, |_| Ok(()))
    })
}

fn insert_user_symbol(
    state: &mut SymState,
    base: u64,
    name: Option<String>,
    address: u64,
    size: u32,
    wide: bool,
    before_publish: impl FnOnce(&Entry) -> Result<()>,
) -> Result<()> {
    let name = name
        .filter(|s| !s.is_empty())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if (if wide {
        name.encode_utf16().count()
    } else {
        name.len()
    }) > MAX_NAME
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    check_address(state, base, address)?;
    let store = state.records.entry(base).or_default();
    store.resolve();
    let pos = store.entries.partition_point(|s| s.address <= address);
    let mut index = state.last_index;
    next_index(&mut index)?;
    store.entries.try_reserve(1).map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let entry = Arc::new(Entry {
        base, scope: 0, address, index, name, size,
        type_index: 0, tag: TAG_CUSTOM, flags: FLAG_VIRTUAL,
    });
    before_publish(&entry)?;
    store.entries.insert(pos, entry);
    state.last_index = index;
    Ok(())
}

// Keep conflict detection, copyout and insertion in the same session. A
// failed copy must never delete another caller's identically named symbol.
pub(super) unsafe fn set_legacy_symbol(
    process: HANDLE,
    address: u64,
    name: LPCSTR,
    out: *mut u8,
) -> BOOL {
    if name.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(with_state(process, |state| {
        let module = state.modules.iter().find(|m| m.contains(address)).ok_or(ERROR_MOD_NOT_FOUND)?;
        let base = module.base;
        if let Some(store) = state.records.get_mut(&base) {
            store.resolve();
            let end = store.entries.partition_point(|s| s.address <= address);
            if store.entries[..end].iter().rev().any(|s| s.covers(address)) {
                return Err(err::ERROR_ALREADY_EXISTS);
            }
        }
        let name = text(name).map_err(|code| match code {
            206 => err::ERROR_INVALID_PARAMETER, // ERROR_FILENAME_EXCED_RANGE
            _ => code,
        })?;
        insert_user_symbol(state, base, name, address, 0, false, |entry| Layout::Legacy.write(out, entry))
    }))
}

// A bad mask or name must not become an unfiltered search or deletion.
unsafe fn text<T: super::paths_local::Unit>(ptr: *const T) -> Result<Option<String>> {
    if ptr.is_null() {
        Ok(None)
    } else {
        T::read(ptr, 32768).map(Some)
    }
}

pub unsafe extern "win64" fn SymAddSymbol(
    process: HANDLE,
    base: u64,
    name: LPCSTR,
    address: u64,
    size: u32,
    _flags: u32,
) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    finish(add(process, base, name, address, size, false))
}

pub unsafe extern "win64" fn SymAddSymbolW(
    process: HANDLE,
    base: u64,
    name: LPCWSTR,
    address: u64,
    size: u32,
    _flags: u32,
) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    finish(add(process, base, name, address, size, true))
}

fn delete(process: HANDLE, base: u64, name: Option<String>, address: u64) -> Result<()> {
    with_state(process, |state| {
        check_address(state, base, address)?;
        let store = state.records.get_mut(&base).ok_or(err::ERROR_NOT_FOUND)?;
        store.resolve();
        let index = store
            .entries
            .iter()
            .position(|s| {
                s.tag == TAG_CUSTOM
                    && s.address == address
                    && name
                        .as_deref()
                        .is_none_or(|n| same(&s.name, n, insensitive()))
            })
            .ok_or(err::ERROR_NOT_FOUND)?;
        store.entries.remove(index);
        Ok(())
    })
}

pub unsafe extern "win64" fn SymDeleteSymbol(
    process: HANDLE,
    base: u64,
    name: LPCSTR,
    address: u64,
    _flags: u32,
) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    finish(delete(process, base, name, address))
}

pub unsafe extern "win64" fn SymDeleteSymbolW(
    process: HANDLE,
    base: u64,
    name: LPCWSTR,
    address: u64,
    _flags: u32,
) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    finish(delete(process, base, name, address))
}

#[derive(Clone, Copy)]
pub(super) enum Layout {
    Ansi,
    Wide,
    Legacy,
}

impl Layout {
    fn size(self) -> usize {
        if matches!(self, Self::Legacy) {
            32
        } else {
            88
        }
    }

    fn capacity_offset(self) -> usize {
        if matches!(self, Self::Legacy) {
            24
        } else {
            80
        }
    }

    unsafe fn validate(self, out: *mut u8) -> Result<usize> {
        if out.is_null()
            || inaccessible(out as usize, self.size(), false).is_some()
            || (out.cast::<u32>().read_unaligned() as usize) < self.size()
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        Ok(out
            .add(self.capacity_offset())
            .cast::<u32>()
            .read_unaligned() as usize)
    }

    unsafe fn write(self, out: *mut u8, entry: &Entry) -> Result<()> {
        let capacity = self.validate(out)?;
        let wide = matches!(self, Self::Wide);
        let name_offset = self.capacity_offset() + 4;
        let full_len = if wide {
            entry.name.encode_utf16().count()
        } else {
            entry.name.len()
        };
        let count = full_len.min(capacity.saturating_sub(1));
        let bytes = (count + usize::from(capacity != 0)) * if wide { 2 } else { 1 };
        if inaccessible(out as usize, self.size().max(name_offset + bytes), true).is_some() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }

        // IMAGEHLP_SYMBOL64 and SYMBOL_INFO(W) have different fields even
        // though their fixed portions are shared by their Win64 aliases.
        if matches!(self, Self::Legacy) {
            out.add(8).cast::<u64>().write_unaligned(entry.address);
            out.add(16).cast::<u32>().write_unaligned(entry.size);
            out.add(20).cast::<u32>().write_unaligned(entry.flags);
        } else {
            // Clear reserved fields, value and register.
            std::ptr::write_bytes(out.add(4), 0, 76);
            out.add(4).cast::<u32>().write_unaligned(entry.type_index);
            out.add(24).cast::<u32>().write_unaligned(entry.index);
            out.add(28).cast::<u32>().write_unaligned(entry.size);
            out.add(32).cast::<u64>().write_unaligned(entry.base);
            out.add(40).cast::<u32>().write_unaligned(entry.flags);
            out.add(56).cast::<u64>().write_unaligned(entry.address);
            out.add(68).cast::<u32>().write_unaligned(entry.scope);
            out.add(72).cast::<u32>().write_unaligned(entry.tag);
            out.add(76).cast::<u32>().write_unaligned(full_len as u32);
        }
        if capacity != 0 {
            let dst = out.add(name_offset);
            if wide {
                for (i, ch) in entry.name.encode_utf16().take(count).enumerate() {
                    dst.cast::<u16>().add(i).write_unaligned(ch);
                }
                dst.cast::<u16>().add(count).write_unaligned(0);
            } else {
                std::ptr::copy_nonoverlapping(entry.name.as_ptr(), dst, count);
                dst.add(count).write(0);
            }
        }
        Ok(())
    }
}

/// Complete the already registered address APIs for virtual and file-backed
/// symbols. An unrecognized legacy module retains its loader fallback.
pub(super) unsafe fn by_address(
    process: HANDLE,
    addr: u64,
    displacement: *mut u64,
    out: *mut u8,
    layout: Layout,
) -> Option<BOOL> {
    let record = {
        let mut sessions = sym_table().lock().unwrap();
        let state = sessions.get_mut(&proc_key(process))?;
        let module = state.modules.iter().find(|m| m.contains(addr))?;
        let store = state.records.get_mut(&module.base)?;
        store.resolve();
        let end = store.entries.partition_point(|s| s.address <= addr);
        let found = store.entries[..end]
            .iter()
            .rev()
            .find(|s| s.covers(addr))
            .cloned();
        if found.is_none() && !store.offline() {
            return None;
        }
        found
    };
    let Some(record) = record else {
        return Some(fail(err::ERROR_INVALID_ADDRESS));
    };
    Some(finish(write_address(
        layout,
        out,
        displacement,
        addr,
        &record,
    )))
}

unsafe fn write_address(
    layout: Layout,
    out: *mut u8,
    displacement: *mut u64,
    addr: u64,
    record: &Entry,
) -> Result<()> {
    if !displacement.is_null() && inaccessible(displacement as usize, 8, true).is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let delta = addr
        .checked_sub(record.address)
        .ok_or(err::ERROR_INVALID_ADDRESS)?;
    layout.write(out, record)?;
    if !displacement.is_null() {
        displacement.write_unaligned(delta);
    }
    Ok(())
}

fn current_locals(state: &SymState) -> Result<&[Arc<Entry>]> {
    let selected = state.scope.ok_or(err::ERROR_NOT_SUPPORTED)?;
    let store = state
        .records
        .get(&selected.base)
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    Ok(store
        .locals
        .get(&selected.index)
        .map(Vec::as_slice)
        .unwrap_or_default())
}

fn lookup_name(process: HANDLE, qualified: Option<String>) -> Result<Arc<Entry>> {
    let qualified = qualified
        .filter(|s| !s.is_empty())
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    let (scope, name) = match qualified.split_once('!') {
        Some(("", _)) | Some((_, "")) => return Err(err::ERROR_INVALID_PARAMETER),
        Some((scope, name)) => (Some(scope), name),
        None => (None, qualified.as_str()),
    };
    with_state(process, |state| {
        if scope.is_none() && state.scope.is_some() {
            if let Some(record) = current_locals(state)?
                .iter()
                .find(|s| same(&s.name, name, insensitive()))
            {
                return Ok(record.clone());
            }
        }
        for module in &state.modules {
            let Some(store) = state.records.get_mut(&module.base) else {
                continue;
            };
            if scope.is_some_and(|s| !matches_module(module, store, s, false)) {
                continue;
            }
            store.resolve();
            if let Some(record) = store
                .entries
                .iter()
                .find(|s| same(&s.name, name, insensitive()))
            {
                return Ok(record.clone());
            }
        }
        Err(ERROR_MOD_NOT_FOUND)
    })
}

unsafe fn emit(record: Result<Arc<Entry>>, out: *mut u8, layout: Layout) -> BOOL {
    finish(record.and_then(|s| layout.write(out, &s)))
}

pub unsafe extern "win64" fn SymFromName(process: HANDLE, name: LPCSTR, out: *mut u8) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    emit(lookup_name(process, name), out, Layout::Ansi)
}

pub unsafe extern "win64" fn SymFromNameW(process: HANDLE, name: LPCWSTR, out: *mut u8) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    emit(lookup_name(process, name), out, Layout::Wide)
}

pub unsafe extern "win64" fn SymGetSymFromName64(
    process: HANDLE,
    name: LPCSTR,
    out: *mut u8,
) -> BOOL {
    let name = match text(name) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    emit(lookup_name(process, name), out, Layout::Legacy)
}

fn lookup_index(process: HANDLE, base: u64, index: u32) -> Result<Arc<Entry>> {
    with_state(process, |state| {
        let store = state.records.get_mut(&base).ok_or(ERROR_MOD_NOT_FOUND)?;
        store.resolve();
        store
            .entries
            .iter()
            .chain(store.locals.values().flatten())
            .find(|s| s.index == index)
            .cloned()
            .ok_or(err::ERROR_NOT_FOUND)
    })
    .or_else(|error| {
        // symbol_index obtains a fresh session lock. It only exposes
        // indexes previously returned from an inline context.
        if !matches!(error, err::ERROR_NOT_FOUND | ERROR_MOD_NOT_FOUND) {
            return Err(error);
        }
        match super::inline_sites::symbol_index(process, base, index) {
            Ok(site) if site.base == base => Ok(Arc::new(site.into())),
            _ => Err(error),
        }
    })
}

// A CLR token is scoped to the image and includes the metadata table
// number. It is unrelated to a session's sequential DbgHelp symbol index.
fn lookup_token(process: HANDLE, base: u64, token: u32) -> Result<Arc<Entry>> {
    with_state(process, |state| {
        let store = state.records.get_mut(&base).ok_or(ERROR_MOD_NOT_FOUND)?;
        store.resolve();
        store.tokens.get(&token).cloned().ok_or(err::ERROR_NOT_FOUND)
    })
}

pub unsafe extern "win64" fn SymFromToken(process: HANDLE, base: u64, token: u32, out: *mut u8) -> BOOL {
    emit(lookup_token(process, base, token), out, Layout::Ansi)
}

pub unsafe extern "win64" fn SymFromTokenW(process: HANDLE, base: u64, token: u32, out: *mut u8) -> BOOL {
    emit(lookup_token(process, base, token), out, Layout::Wide)
}

pub unsafe extern "win64" fn SymFromIndex(
    process: HANDLE,
    base: u64,
    index: u32,
    out: *mut u8,
) -> BOOL {
    emit(lookup_index(process, base, index), out, Layout::Ansi)
}

pub unsafe extern "win64" fn SymFromIndexW(
    process: HANDLE,
    base: u64,
    index: u32,
    out: *mut u8,
) -> BOOL {
    emit(lookup_index(process, base, index), out, Layout::Wide)
}

fn select_procedure(
    state: &mut SymState,
    address: u64,
    index: Option<u32>,
    frame: Option<[u64; 4]>,
) -> Result<()> {
    let module = state
        .modules
        .iter()
        .find(|m| m.contains(address))
        .ok_or(ERROR_MOD_NOT_FOUND)?;
    let store = state
        .records
        .get_mut(&module.base)
        .ok_or(err::ERROR_NOT_FOUND)?;
    store.resolve();
    let entry = if let Some(index) = index {
        store
            .entries
            .iter()
            .find(|s| s.index == index && s.tag == TAG_FUNCTION)
    } else {
        let end = store.entries.partition_point(|s| s.address <= address);
        store.entries[..end]
            .iter()
            .rev()
            .find(|s| s.tag == TAG_FUNCTION && s.covers(address))
    }
    .ok_or(err::ERROR_NOT_FOUND)?;
    state.scope = Some(Scope {
        base: module.base,
        index: entry.index,
        frame,
    });
    Ok(())
}

pub unsafe extern "win64" fn SymSetContext(
    process: HANDLE,
    stack_frame: *const c_void,
    _context: *const c_void,
) -> BOOL {
    // Win64 IMAGEHLP_STACK_FRAME is 15 ULONG64s followed by BOOL and
    // ULONG. Only these first four numeric offsets identify the frame.
    // Never dereference a stack address or inspect a real process.
    if stack_frame.is_null() || inaccessible(stack_frame as usize, 128, false).is_some() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let frame = stack_frame.cast::<[u64; 4]>().read_unaligned();
    finish(with_state(process, |state| {
        if state.scope.and_then(|s| s.frame) == Some(frame) {
            return Err(err::ERROR_SUCCESS);
        }
        select_procedure(state, frame[0], None, Some(frame))
    }))
}

pub unsafe extern "win64" fn SymSetScopeFromAddr(process: HANDLE, address: u64) -> BOOL {
    finish(with_state(process, |state| {
        select_procedure(state, address, None, None)
    }))
}

pub unsafe extern "win64" fn SymSetScopeFromIndex(process: HANDLE, base: u64, index: u32) -> BOOL {
    finish(with_state(process, |state| {
        select_procedure(state, base, Some(index), None)
    }))
}

pub unsafe extern "win64" fn SymSetScopeFromInlineContext(
    process: HANDLE,
    address: u64,
    context: u32,
) -> BOOL {
    match context & 0xc000_0000 {
        0x8000_0000 | 0xc000_0000 => SymSetScopeFromAddr(process, address),
        0x4000_0000 => finish(with_state(process, |state| {
            let module = state
                .modules
                .iter()
                .find(|m| m.contains(address))
                .cloned()
                .ok_or(ERROR_MOD_NOT_FOUND)?;
            let cache = state.line_cache(&module).ok_or(err::ERROR_NOT_SUPPORTED)?;
            let rva =
                u32::try_from(address - module.base).map_err(|_| err::ERROR_INVALID_ADDRESS)?;
            let (index, locals) =
                cache
                    .inline
                    .local_scope(&module, &cache, rva, context, &mut state.last_index)?;
            let store = state.records.entry(module.base).or_default();
            register_locals(
                &mut store.locals,
                module.base,
                index,
                locals,
                &mut state.last_index,
            )?;
            state.scope = Some(Scope {
                base: module.base,
                index,
                frame: None,
            });
            Ok(())
        })),
        _ => fail(err::ERROR_INVALID_PARAMETER),
    }
}

// The documented Scope member identifies the lexical scope in DIA.
// We only have a verified parent for direct locals and parameters.
fn local_record(process: HANDLE, base: u64, index: u32) -> Result<Arc<Entry>> {
    let entry = lookup_index(process, base, index)?;
    if entry.scope == 0 {
        return Err(err::ERROR_NOT_FOUND);
    }
    Ok(entry)
}

pub unsafe extern "win64" fn SymGetScope(
    process: HANDLE,
    base: u64,
    index: u32,
    out: *mut u8,
) -> BOOL {
    emit(local_record(process, base, index), out, Layout::Ansi)
}

pub unsafe extern "win64" fn SymGetScopeW(
    process: HANDLE,
    base: u64,
    index: u32,
    out: *mut u8,
) -> BOOL {
    emit(local_record(process, base, index), out, Layout::Wide)
}

// Per Wine IFC_MODE, only regular frames and IGNORE can be resolved from
// a plain symbol. Never claim to have located a missing inline annotation.
unsafe fn from_inline(
    process: HANDLE,
    address: u64,
    context: u32,
    displacement: *mut u64,
    out: *mut u8,
    layout: Layout,
) -> BOOL {
    match context & 0xc000_0000 {
        0x8000_0000 | 0xc000_0000 => by_address(process, address, displacement, out, layout)
            .unwrap_or_else(|| fail(err::ERROR_INVALID_ADDRESS)),
        0x4000_0000 => finish(
            super::inline_sites::symbol(process, address, context)
                .and_then(|site| write_address(layout, out, displacement, address, &site.into())),
        ),
        _ => fail(err::ERROR_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn SymFromInlineContext(
    process: HANDLE,
    address: u64,
    context: u32,
    displacement: *mut u64,
    out: *mut u8,
) -> BOOL {
    from_inline(process, address, context, displacement, out, Layout::Ansi)
}

pub unsafe extern "win64" fn SymFromInlineContextW(
    process: HANDLE,
    address: u64,
    context: u32,
    displacement: *mut u64,
    out: *mut u8,
) -> BOOL {
    from_inline(process, address, context, displacement, out, Layout::Wide)
}

unsafe fn neighbor(process: HANDLE, out: *mut u8, layout: Layout, forward: bool) -> Result<()> {
    layout.validate(out)?;
    let legacy = matches!(layout, Layout::Legacy);
    let offset = if legacy { 8 } else { 56 };
    let address = out.add(offset).cast::<u64>().read_unaligned();
    let record = with_state(process, |state| {
        let module = state
            .modules
            .iter()
            .find(|m| m.contains(address))
            .ok_or(ERROR_MOD_NOT_FOUND)?;
        let store = state
            .records
            .get_mut(&module.base)
            .ok_or(err::ERROR_NOT_FOUND)?;
        store.resolve();
        let start = store.entries.partition_point(|s| s.address < address);
        let end = store.entries.partition_point(|s| s.address <= address);
        if start == end {
            return Err(err::ERROR_NOT_FOUND);
        }
        if !legacy {
            let base = out.add(32).cast::<u64>().read_unaligned();
            let id = out.add(24).cast::<u32>().read_unaligned();
            if base != module.base || !store.entries[start..end].iter().any(|s| s.index == id) {
                return Err(err::ERROR_NOT_FOUND);
            }
        }
        // Win32 specifies the next distinct virtual address, not the next
        // insertion index. Aliases at the same address are a single step.
        let next = if forward {
            store.entries.get(end)
        } else {
            store.entries[..start].last()
        };
        next.cloned().ok_or(err::ERROR_NO_MORE_ITEMS)
    })?;
    layout.write(out, &record)
}

pub unsafe extern "win64" fn SymNext(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Ansi, true))
}
pub unsafe extern "win64" fn SymNextW(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Wide, true))
}
pub unsafe extern "win64" fn SymPrev(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Ansi, false))
}
pub unsafe extern "win64" fn SymPrevW(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Wide, false))
}
pub unsafe extern "win64" fn SymGetSymNext64(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Legacy, true))
}
pub unsafe extern "win64" fn SymGetSymPrev64(process: HANDLE, symbol: *mut u8) -> BOOL {
    finish(neighbor(process, symbol, Layout::Legacy, false))
}

#[derive(Default)]
struct Filter {
    base: u64,
    mask: Option<String>,
    index: u32,
    tag: u32,
    address: Option<u64>,
}

impl Filter {
    fn collect(&self, state: &mut SymState) -> Result<Vec<Arc<Entry>>> {
        let mask = self.mask.as_deref().unwrap_or("*");
        let (scope, mask) = match mask.split_once('!') {
            Some(("", _)) => return Err(err::ERROR_INVALID_PARAMETER),
            Some((module, name)) => (Some(module), name),
            None => (None, mask),
        };
        let mut selected = Vec::new();
        let mut found = false;
        let ignore_case = insensitive();
        let base = if self.base == 0 && scope.is_none() {
            // Without module!name, a zero base requests locals. A caller
            // supplying only an address selects the module containing it.
            if self.address.is_none() {
                for record in current_locals(state)? {
                    if (self.index == 0 || self.index == record.index)
                        && (self.tag == 0 || self.tag == record.tag)
                        && glob(&record.name, mask, ignore_case)
                    {
                        selected
                            .try_reserve(1)
                            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                        selected.push(record.clone());
                    }
                }
                return Ok(selected);
            }
            self.address.ok_or(err::ERROR_NOT_SUPPORTED)?
        } else {
            self.base
        };
        for module in &state.modules {
            if scope.is_none() && !module.contains(base) {
                continue;
            }
            let Some(store) = state.records.get_mut(&module.base) else {
                continue;
            };
            if scope.is_some_and(|wanted| !matches_module(module, store, wanted, true)) {
                continue;
            }
            found = true;
            store.resolve();
            for record in &store.entries {
                if (self.index == 0 || self.index == record.index)
                    && (self.tag == 0 || self.tag == record.tag)
                    && self.address.is_none_or(|a| record.covers(a))
                    && glob(&record.name, mask, ignore_case)
                {
                    selected
                        .try_reserve(1)
                        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
                    selected.push(record.clone());
                }
            }
            if scope.is_none() {
                break;
            }
        }
        if !found && scope.is_none() {
            return Err(ERROR_MOD_NOT_FOUND);
        }
        Ok(selected)
    }
}

#[derive(Clone, Copy)]
enum Callback {
    Info,
    Name,
}

unsafe fn enumerate(
    process: HANDLE,
    filter: Filter,
    callback: *const c_void,
    context: *mut c_void,
    wide: bool,
    kind: Callback,
) -> Result<()> {
    if !super::callbacks::callable(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Cloning the Arcs retains exactly the matching records until callback
    // completion, even on reentrant unload, cleanup or symbol deletion.
    let selected = with_state(process, |state| filter.collect(state))?;
    let layout = if wide { Layout::Wide } else { Layout::Ansi };
    // SYMBOL_INFO(W) is followed by a flexible name. Allocate a naturally
    // aligned buffer so native clients can also read its fixed fields.
    let mut storage = [0u64; (88 + (MAX_NAME + 1) * 2).div_ceil(8)];
    let buffer = storage.as_mut_ptr().cast::<u8>();
    for record in selected {
        let (first, second, third, fourth) = match kind {
            Callback::Info => {
                buffer.cast::<u32>().write_unaligned(88);
                buffer
                    .add(80)
                    .cast::<u32>()
                    .write_unaligned((MAX_NAME + 1) as u32);
                layout.write(buffer, &record)?;
                (buffer as u64, record.size as u64, context as u64, 0)
            }
            Callback::Name => {
                // The obsolete API receives a string, not a SYMBOL_INFO.
                let name = buffer.add(84);
                if wide {
                    let mut count = 0;
                    for unit in record.name.encode_utf16().take(MAX_NAME) {
                        name.cast::<u16>().add(count).write_unaligned(unit);
                        count += 1;
                    }
                    name.cast::<u16>().add(count).write_unaligned(0);
                } else {
                    let n = record.name.len().min(MAX_NAME);
                    std::ptr::copy_nonoverlapping(record.name.as_ptr(), name, n);
                    name.add(n).write(0);
                }
                (
                    name as u64,
                    record.address,
                    record.size as u64,
                    context as u64,
                )
            }
        };
        if !super::callbacks::callable(callback) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if crate::call_guest8(callback as usize, first, second, third, fourth, 0, 0, 0, 0) as BOOL
            == FALSE
        {
            break;
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SymEnumSymbols(
    process: HANDLE,
    base: u64,
    mask: LPCSTR,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let mask = match text(mask) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    let filter = Filter {
        base,
        mask,
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        false,
        Callback::Info,
    ))
}

pub unsafe extern "win64" fn SymEnumSymbolsW(
    process: HANDLE,
    base: u64,
    mask: LPCWSTR,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let mask = match text(mask) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    let filter = Filter {
        base,
        mask,
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        true,
        Callback::Info,
    ))
}

pub unsafe extern "win64" fn SymEnumerateSymbols64(
    process: HANDLE,
    base: u64,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let filter = Filter {
        base,
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        false,
        Callback::Name,
    ))
}

pub unsafe extern "win64" fn SymEnumerateSymbolsW64(
    process: HANDLE,
    base: u64,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let filter = Filter {
        base,
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        true,
        Callback::Name,
    ))
}

pub unsafe extern "win64" fn SymEnumSymbolsForAddr(
    process: HANDLE,
    address: u64,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let filter = Filter {
        address: Some(address),
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        false,
        Callback::Info,
    ))
}

pub unsafe extern "win64" fn SymEnumSymbolsForAddrW(
    process: HANDLE,
    address: u64,
    callback: *const c_void,
    context: *mut c_void,
) -> BOOL {
    let filter = Filter {
        address: Some(address),
        ..Filter::default()
    };
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        true,
        Callback::Info,
    ))
}

unsafe fn search(
    process: HANDLE,
    filter: Filter,
    callback: *const c_void,
    context: *mut c_void,
    options: u32,
    wide: bool,
) -> BOOL {
    // SYMSEARCH_GLOBALSONLY is the only mode used by Wine doSymSearch.
    if options != 4 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    finish(enumerate(
        process,
        filter,
        callback,
        context,
        wide,
        Callback::Info,
    ))
}

pub unsafe extern "win64" fn SymSearch(
    process: HANDLE,
    base: u64,
    index: u32,
    tag: u32,
    mask: LPCSTR,
    address: u64,
    callback: *const c_void,
    context: *mut c_void,
    options: u32,
) -> BOOL {
    let mask = match text(mask) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    let filter = Filter {
        base,
        mask,
        index,
        tag,
        address: (address != 0).then_some(address),
    };
    search(process, filter, callback, context, options, false)
}

pub unsafe extern "win64" fn SymSearchW(
    process: HANDLE,
    base: u64,
    index: u32,
    tag: u32,
    mask: LPCWSTR,
    address: u64,
    callback: *const c_void,
    context: *mut c_void,
    options: u32,
) -> BOOL {
    let mask = match text(mask) {
        Ok(value) => value,
        Err(error) => return fail(error),
    };
    let filter = Filter {
        base,
        mask,
        index,
        tag,
        address: (address != 0).then_some(address),
    };
    search(process, filter, callback, context, options, true)
}

// IMAGEHLP_MODULE{,W}64 is versioned by SizeOfStruct. Write only complete
// fields that the caller provided. Offsets include Win64 padding before
// BaseOfImage and the 780-character CVData field before PdbSig.
pub(super) unsafe fn module_fields(
    process: HANDLE,
    module: &SymModule,
    dst: *mut u8,
    cb: usize,
    wide: bool,
) {
    let sessions = sym_table().lock().unwrap();
    let Some(state) = sessions.get(&proc_key(process)) else {
        return;
    };
    let Some(store) = state.records.get(&module.base) else {
        return;
    };
    let write_u32 = |offset: usize, value: u32| {
        if offset + 4 <= cb {
            dst.add(offset).cast::<u32>().write_unaligned(value);
        }
    };
    write_u32(
        28,
        if store.deferred {
            0
        } else {
            store.entries.len() as u32
        },
    );
    let Some(info) = &store.info else {
        return;
    };
    write_u32(20, info.timestamp);
    write_u32(24, info.checksum);
    write_u32(
        32,
        if store.deferred {
            SYM_DEFERRED
        } else {
            info.sym_type
        },
    );
    let write_filename = |offset: usize, value: &str| {
        let width = if wide { 512 } else { 256 };
        if offset + width <= cb {
            let start = dst.add(offset);
            std::ptr::write_bytes(start, 0, width);
            if wide {
                crate::strings::write_wide_z(start.cast::<u16>(), 256, value);
            } else {
                std::ptr::copy_nonoverlapping(value.as_ptr(), start, value.len().min(255));
            }
        }
    };
    write_filename(
        if wide { 612 } else { 324 },
        if store.deferred {
            ""
        } else {
            &info.loaded_image
        },
    );
    if store.deferred {
        return;
    }
    write_filename(if wide { 1124 } else { 580 }, &info.pdb);
    let signature = if wide { 3200 } else { 1620 };
    write_u32(signature, info.pdb_sig);
    if signature + 20 <= cb {
        std::ptr::copy_nonoverlapping(info.pdb_guid.as_ptr(), dst.add(signature + 4), 16);
    }
    write_u32(signature + 20, info.pdb_age);
    write_u32(signature + 24, info.pdb_unmatched as u32);
    let cache = state.pdb_lines.get(module).and_then(Option::as_ref);
    write_u32(
        signature + 32,
        cache.is_some_and(|c| !c.lines.is_empty()) as u32,
    );
    write_u32(
        signature + 40,
        cache.is_some_and(|c| c.types.is_some()) as u32,
    );
    write_u32(signature + 36, (!store.entries.is_empty()) as u32);
    let public = store.entries.iter().any(|s| s.tag == TAG_PUBLIC);
    write_u32(signature + 48, public as u32);
}

#[cfg(test)]
mod tests {
    use super::super::{
        SymCleanup, SymFromAddr, SymFromAddrW, SymGetModuleInfo64, SymGetModuleInfoW64,
        SymGetSymFromAddr64, SymInitialize, SymSetOptions, SymUnloadModule64,
    };
    use super::*;
    use std::ptr::{addr_of_mut, null, null_mut};

    const BASE: u64 = 0x1234_5678_0000;

    fn module() -> SymModule {
        SymModule {
            base: BASE,
            size: 0x1000,
            module_name: "mesh".into(),
            image_name: "mesh.dll".into(),
        }
    }

    unsafe fn session(key: usize) -> HANDLE {
        let process = key as HANDLE;
        assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
        let info = ModuleInfo {
            sym_type: 8,
            alias: Some("alias".into()),
            ..ModuleInfo::default()
        };
        assert_eq!(
            install_module(process, module(), info, vec![], None),
            Ok(BASE)
        );
        process
    }

    unsafe fn prepare(out: *mut u8, layout: Layout, capacity: u32) {
        out.cast::<u32>().write_unaligned(layout.size() as u32);
        out.add(layout.capacity_offset())
            .cast::<u32>()
            .write_unaligned(capacity);
    }

    unsafe fn read_u32(out: *const u8, offset: usize) -> u32 {
        out.add(offset).cast::<u32>().read_unaligned()
    }

    unsafe fn read_u64(out: *const u8, offset: usize) -> u64 {
        out.add(offset).cast::<u64>().read_unaligned()
    }

    #[test]
    fn user_symbols_round_trip_through_unaligned_ansi_wide_and_legacy_layouts() {
        unsafe {
            let process = session(0x7ea1001);
            let a = BASE + 0x40;
            let b = BASE + 0x80;
            let beta = crate::strings::to_wide_z("βeta");
            let mut odd = [0xa5u8; 32];
            std::ptr::copy_nonoverlapping(
                beta.as_ptr().cast::<u8>(),
                odd.as_mut_ptr().add(1),
                beta.len() * 2,
            );
            let name = odd.as_ptr().add(1).cast::<u16>();
            assert_eq!(SymAddSymbolW(process, BASE, name, b, 8, 0), TRUE);
            assert_eq!(
                SymAddSymbol(process, BASE, c"alpha".as_ptr().cast(), a, 12, 0),
                TRUE
            );
            assert_eq!(SymAddSymbol(process, BASE, null(), a, 12, 0), FALSE);
            assert_eq!(
                SymAddSymbol(process, BASE, c"bad".as_ptr().cast(), BASE + 0x1000, 0, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_ADDRESS);
            let mut bytes = [0xccu8; 140];
            let out = bytes.as_mut_ptr().add(1);
            prepare(out, Layout::Ansi, 4);
            assert_eq!(
                SymFromName(process, c"alias!alpha".as_ptr().cast(), out),
                TRUE
            );
            assert_eq!(read_u32(out, 76), 5);
            assert_eq!(&bytes[85..90], b"alp\0\xcc");
            let index = read_u32(out, 24);
            assert!(index != 0);
            assert_eq!(read_u64(out, 32), BASE);
            assert_eq!(read_u64(out, 56), a);
            assert_eq!(read_u32(out, 28), 12);
            assert_eq!(read_u32(out, 40), FLAG_VIRTUAL);
            assert_eq!(read_u32(out, 72), TAG_CUSTOM);
            assert_eq!(SymFromIndex(process, BASE, index, out), TRUE);
            let before = bytes;
            assert_eq!(SymFromAddr(process, a, 1usize as *mut u64, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SymFromNameW(process, 1usize as LPCWSTR, out), FALSE);
            assert_eq!(
                SymDeleteSymbol(process, BASE, 1usize as LPCSTR, a, 0),
                FALSE
            );
            assert_eq!(
                SymEnumSymbols(
                    process,
                    BASE,
                    null(),
                    1usize as *const c_void,
                    std::ptr::null_mut()
                ),
                FALSE
            );
            assert_eq!(bytes, before);
            let mut displacement = [0xddu8; 10];
            let disp = displacement.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(SymFromAddr(process, a + 11, disp, out), TRUE);
            assert_eq!(disp.read_unaligned(), 11);
            assert_eq!(read_u64(out, 56), a);
            assert_eq!(SymFromAddr(process, a + 12, disp, out), FALSE);
            assert_eq!(disp.read_unaligned(), 11);
            assert_eq!(SymNext(process, out), TRUE);
            assert_eq!(read_u64(out, 56), b);
            assert_eq!(SymNext(process, out), FALSE);
            assert_eq!(SymPrev(process, out), TRUE);
            prepare(out, Layout::Wide, 24);
            assert_eq!(SymFromNameW(process, name, out), TRUE);
            assert_eq!(read_u32(out, 76), 4);
            assert_eq!(crate::strings::from_wide(out.add(84).cast()), "βeta");
            assert_eq!(SymPrevW(process, out), TRUE);
            assert_eq!(SymNextW(process, out), TRUE);
            assert_eq!(SymFromIndexW(process, BASE, index, out), TRUE);
            assert_eq!(crate::strings::from_wide(out.add(84).cast()), "alpha");
            assert_eq!(SymFromAddrW(process, b + 1, disp, out), TRUE);
            assert_eq!(disp.read_unaligned(), 1);
            assert_eq!(
                SymFromInlineContextW(process, b + 1, u32::MAX, disp, out),
                TRUE
            );
            assert_eq!(
                SymFromInlineContext(process, a, 0x8000_0000, disp, out),
                TRUE
            );
            assert_eq!(
                SymFromInlineContext(process, a, 0x4000_0000, disp, out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            prepare(out, Layout::Legacy, 24);
            assert_eq!(
                SymGetSymFromName64(process, c"mesh!alpha".as_ptr().cast(), out),
                TRUE
            );
            assert_eq!(read_u64(out, 8), a);
            assert_eq!(read_u32(out, 16), 12);
            assert_eq!(read_u32(out, 20), FLAG_VIRTUAL);
            assert_eq!(crate::strings::from_ansi(out.add(28)), "alpha");
            assert_eq!(SymGetSymNext64(process, out), TRUE);
            assert_eq!(read_u64(out, 8), b);
            assert_eq!(SymGetSymPrev64(process, out), TRUE);
            assert_eq!(SymGetSymFromAddr64(process, b + 2, disp, out), TRUE);
            assert_eq!(read_u64(out, 8), b);
            assert_eq!(disp.read_unaligned(), 2);
            assert_eq!(SymDeleteSymbolW(process, BASE, name, a, 0), FALSE);
            assert_eq!(SymDeleteSymbolW(process, BASE, name, b, 0), TRUE);
            assert_eq!(SymDeleteSymbol(process, BASE, null(), a, 0), TRUE);
            assert_eq!(SymFromIndex(process, BASE, index, out), FALSE);
            assert_eq!(SymFromAddr(process, a, disp, out), FALSE);
            assert_eq!(SymCleanup(process), TRUE);
            assert_eq!(bytes[0], 0xcc);
            assert_eq!(bytes[139], 0xcc);
            assert_eq!(displacement[0], 0xdd);
            assert_eq!(displacement[9], 0xdd);
        }
    }

    #[test]
    fn symbol_snapshots_support_masks_address_search_early_stop_and_reentrant_unload() {
        #[derive(Default)]
        struct Visit {
            process: usize,
            names: Vec<String>,
            sizes: Vec<u32>,
            stop: bool,
            wide: bool,
            unload: bool,
        }

        unsafe extern "win64" fn info(record: *const u8, size: u32, ctx: *mut c_void) -> BOOL {
            let visit = &mut *ctx.cast::<Visit>();
            if visit.unload {
                visit.unload = false;
                SymUnloadModule64(visit.process as HANDLE, BASE);
            }
            let name = if visit.wide {
                crate::strings::from_wide(record.add(84).cast())
            } else {
                crate::strings::from_ansi(record.add(84))
            };
            visit.names.push(name);
            visit.sizes.push(size);
            (!visit.stop) as BOOL
        }

        unsafe extern "win64" fn name(
            value: *const u8,
            _address: u64,
            size: u32,
            ctx: *mut c_void,
        ) -> BOOL {
            let visit = &mut *ctx.cast::<Visit>();
            visit.names.push(if visit.wide {
                crate::strings::from_wide(value.cast())
            } else {
                crate::strings::from_ansi(value)
            });
            visit.sizes.push(size);
            (!visit.stop) as BOOL
        }

        unsafe {
            let process = session(0x7ea1002);
            let mut visit = Visit {
                process: process as usize,
                ..Visit::default()
            };
            let ctx = addr_of_mut!(visit).cast();
            let cb = info as *const c_void;
            let simple = name as *const c_void;
            for (s, rva, size) in [(c"other", 60, 7), (c"ax", 30, 4), (c"ab", 30, 9)] {
                assert_eq!(
                    SymAddSymbol(process, BASE, s.as_ptr().cast(), BASE + rva, size, 0),
                    TRUE
                );
            }
            assert_eq!(
                SymEnumSymbols(process, 0, c"al*!a?".as_ptr().cast(), cb, ctx),
                TRUE
            );
            assert_eq!(visit.names, ["ax", "ab"]);
            assert_eq!(visit.sizes, [4, 9]);
            visit.names.clear();
            assert_eq!(SymEnumSymbolsForAddr(process, BASE + 34, cb, ctx), TRUE);
            assert_eq!(visit.names, ["ab"]);
            let wide = crate::strings::to_wide_z("mesh!*");
            visit.wide = true;
            visit.stop = true;
            assert_eq!(SymEnumSymbolsW(process, 0, wide.as_ptr(), cb, ctx), TRUE);
            assert_eq!(SymEnumerateSymbolsW64(process, BASE, simple, ctx), TRUE);
            assert_eq!(SymEnumSymbolsForAddrW(process, BASE + 31, cb, ctx), TRUE);
            assert_eq!(visit.names, ["ab", "ax", "ax", "ax"]);
            let mut bytes = [0u8; 120];
            let out = bytes.as_mut_ptr();
            prepare(out, Layout::Ansi, 32);
            assert_eq!(SymFromName(process, c"other".as_ptr().cast(), out), TRUE);
            let id = read_u32(out, 24);
            assert_eq!(
                SymSearchW(process, BASE, id, TAG_CUSTOM, null(), BASE + 65, cb, ctx, 4),
                TRUE
            );
            assert_eq!(visit.names.last().unwrap(), "other");
            assert_eq!(SymSearch(process, BASE, 0, 0, null(), 0, cb, ctx, 2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            visit.wide = false;
            assert_eq!(
                SymSearch(
                    process,
                    BASE,
                    0,
                    TAG_CUSTOM,
                    c"a*".as_ptr().cast(),
                    BASE + 35,
                    cb,
                    ctx,
                    4
                ),
                TRUE
            );
            assert_eq!(visit.names.last().unwrap(), "ab");
            visit.names.clear();
            assert_eq!(SymEnumerateSymbols64(process, BASE, simple, ctx), TRUE);
            assert_eq!(visit.names, ["ax"]);
            visit.stop = false;
            visit.unload = true;
            assert_eq!(SymEnumSymbols(process, BASE, null(), cb, ctx), TRUE);
            assert_eq!(visit.names, ["ax", "ax", "ab", "other"]);
            assert_eq!(SymEnumSymbols(process, BASE, null(), cb, ctx), FALSE);
            assert_eq!(SymCleanup(process), TRUE);
        }
    }

    #[test]
    fn offline_metadata_has_stable_name_aliases_and_bounded_versioned_output() {
        unsafe {
            let process = 0x7ea1003usize as HANDLE;
            let old = OPTIONS.load(Ordering::Relaxed);
            SymSetOptions(DEFERRED_LOADS | CASE_INSENSITIVE);
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            let info = ModuleInfo {
                sym_type: 4,
                alias: Some("alt".into()),
                loaded_image: "sample.dll".into(),
                timestamp: 0x1234,
                checksum: 0x5678,
                pdb_guid: [9; 16],
                pdb_age: 17,
                pdb: "sample.pdb".into(),
                ..ModuleInfo::default()
            };
            assert_eq!(
                install_module(process, module(), info, vec![("Example".into(), 42)], None),
                Ok(BASE)
            );
            let mut data = [0xceu8; 3267];
            let out = data.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(584);
            assert_eq!(SymGetModuleInfo64(process, BASE, out), TRUE);
            assert_eq!(read_u32(out, 20), 0x1234);
            assert_eq!(read_u32(out, 24), 0x5678);
            assert_eq!(read_u32(out, 28), 0);
            assert_eq!(read_u32(out, 32), SYM_DEFERRED);
            assert_eq!(data[585], 0xce);
            assert_eq!(
                SymFromName(process, c"alt!example".as_ptr().cast(), null_mut()),
                FALSE
            );
            prepare(out, Layout::Ansi, 16);
            assert_eq!(
                SymFromName(process, c"alt!example".as_ptr().cast(), out),
                TRUE
            );
            assert_eq!(read_u32(out, 40), FLAG_EXPORT);
            assert_eq!(read_u32(out, 72), TAG_PUBLIC);
            assert_eq!(read_u64(out, 56), BASE + 42);
            assert_eq!(SymDeleteSymbol(process, BASE, null(), BASE + 42, 0), FALSE);
            out.cast::<u32>().write_unaligned(3264);
            assert_eq!(SymGetModuleInfoW64(process, BASE, out), TRUE);
            assert_eq!(read_u32(out, 28), 1);
            assert_eq!(read_u32(out, 32), 4);
            assert_eq!(crate::strings::from_wide(out.add(612).cast()), "sample.dll");
            assert_eq!(
                crate::strings::from_wide(out.add(1124).cast()),
                "sample.pdb"
            );
            assert_eq!(&data[3205..3221], &[9; 16]);
            assert_eq!(read_u32(out, 3220), 17);
            assert_eq!(read_u32(out, 3248), 1);
            assert_eq!(data[3265], 0xce);
            assert_eq!(data[0], 0xce);
            assert_eq!(SymCleanup(process), TRUE);
            SymSetOptions(old);
        }
    }

    #[test]
    fn procedure_scopes_expose_only_indexed_direct_local_metadata() {
        let context: unsafe extern "win64" fn(HANDLE, *const c_void, *const c_void) -> BOOL =
            SymSetContext;
        let get_scope: unsafe extern "win64" fn(HANDLE, u64, u32, *mut u8) -> BOOL = SymGetScope;
        unsafe {
            let process = 0x04c0_0031usize as HANDLE;
            assert_eq!(SymInitialize(process, null(), FALSE), TRUE);
            let function = |name: &str, rva: u32, parameter: bool| Typed {
                locals: vec![Local {
                    name: "value".into(),
                    size: if parameter { 4 } else { 8 },
                    type_index: if parameter { 0x74 } else { 0x76 },
                    parameter,
                }],
                name: name.into(),
                rva,
                size: 0x20,
                type_index: 0x1001,
                tag: TAG_FUNCTION,
                flags: 0x800,
            };
            let info = ModuleInfo {
                sym_type: 3,
                typed: vec![function("run", 0x20, true), function("join", 0x40, false)],
                ..Default::default()
            };
            assert_eq!(
                install_module(process, module(), info, vec![("value".into(), 0x88)], None),
                Ok(BASE)
            );
            let mut frame = [0xa5u8; 130];
            let pointer = frame.as_mut_ptr().add(1);
            pointer.cast::<u64>().write_unaligned(BASE + 0x3f);
            let mut data = [0xabu8; 120];
            let out = data.as_mut_ptr().add(1);
            prepare(out, Layout::Ansi, 15);
            assert_eq!(context(process, null(), null()), FALSE);
            assert_eq!(context(process, 1usize as *const c_void, null()), FALSE);
            assert_eq!(context(process, pointer.cast(), null()), TRUE);
            assert_eq!(context(process, pointer.cast(), null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_SUCCESS);
            pointer.add(24).cast::<u64>().write_unaligned(4);
            assert_eq!(context(process, pointer.cast(), null()), TRUE);
            assert_eq!([frame[0], frame[129]], [0xa5; 2]);
            let run = lookup_name(process, Some("run".into())).unwrap().index;
            let join = lookup_name(process, Some("join".into())).unwrap().index;
            let public = lookup_name(process, Some("mesh!value".into())).unwrap();
            assert_eq!(public.address, BASE + 0x88);
            let param = lookup_name(process, Some("value".into())).unwrap();
            assert_eq!((param.flags, param.type_index, param.size), (0xc0, 0x74, 4));
            assert_eq!(param.scope, run);
            assert_eq!(SymFromIndex(process, BASE, param.index, out), TRUE);
            assert_eq!(read_u32(out, 68), run);
            assert_eq!(read_u64(out, 56), 0);
            assert_eq!(read_u32(out, 72), TAG_DATA);
            assert_eq!(SymSetScopeFromIndex(process, BASE, param.index), FALSE);
            assert_eq!(SymSetScopeFromAddr(process, BASE + 0x60), FALSE);
            assert_eq!(SymSetScopeFromInlineContext(process, BASE + 0x40, 0), FALSE);
            assert_eq!(
                SymSetScopeFromInlineContext(process, BASE + 0x40, 0x4000_0000),
                FALSE
            );
            assert_eq!(
                lookup_name(process, Some("value".into())).unwrap().index,
                param.index
            );
            assert_eq!(SymSetScopeFromIndex(process, BASE, join), TRUE);
            let local = lookup_name(process, Some("value".into())).unwrap();
            assert_ne!(local.index, param.index);
            assert_eq!((local.scope, local.flags, local.size), (join, 0x80, 8));
            let selected = with_state(process, |state| {
                Filter {
                    tag: TAG_DATA,
                    mask: Some("v*".into()),
                    ..Default::default()
                }
                .collect(state)
            })
            .unwrap();
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].index, local.index);
            assert_eq!(get_scope(process, BASE, param.index, out), TRUE);
            assert_eq!(read_u32(out, 68), run);
            assert_eq!(SymGetScopeW(process, BASE, local.index, out), TRUE);
            assert_eq!(read_u32(out, 68), join);
            assert_eq!(out.add(84).cast::<u16>().read_unaligned(), b'v' as u16);
            assert_eq!(
                SymSetScopeFromInlineContext(process, BASE + 0x20, 0x8000_0000),
                TRUE
            );
            assert_eq!(
                SymSetScopeFromInlineContext(process, BASE + 0x40, 0xc000_0000),
                TRUE
            );
            let copy = data;
            assert_eq!(get_scope(process, BASE, public.index, out), FALSE);
            assert_eq!(SymUnloadModule64(process, BASE), TRUE);
            assert_eq!(get_scope(process, BASE, local.index, out), FALSE);
            assert!(with_state(process, |state| Filter::default().collect(state)).is_err());
            assert_eq!(SymCleanup(process), TRUE);
            assert_eq!(context(process, pointer.cast(), null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(copy, data);
        }
    }

    #[test]
    fn all_symbol_exports_resolve_to_the_expected_entries() {
        let add: unsafe extern "win64" fn(HANDLE, u64, LPCSTR, u64, u32, u32) -> BOOL =
            SymAddSymbol;
        let search: unsafe extern "win64" fn(
            HANDLE,
            u64,
            u32,
            u32,
            LPCWSTR,
            u64,
            *const c_void,
            *mut c_void,
            u32,
        ) -> BOOL = SymSearchW;
        for (name, entry) in [
            ("SymAddSymbol", add as *const ()),
            ("SymAddSymbolW", SymAddSymbolW as *const ()),
            ("SymDeleteSymbol", SymDeleteSymbol as *const ()),
            ("SymDeleteSymbolW", SymDeleteSymbolW as *const ()),
            ("SymEnumSymbols", SymEnumSymbols as *const ()),
            ("SymEnumSymbolsW", SymEnumSymbolsW as *const ()),
            ("SymEnumSymbolsForAddr", SymEnumSymbolsForAddr as *const ()),
            (
                "SymEnumSymbolsForAddrW",
                SymEnumSymbolsForAddrW as *const (),
            ),
            ("SymEnumerateSymbols", SymEnumerateSymbols64 as *const ()),
            ("SymEnumerateSymbols64", SymEnumerateSymbols64 as *const ()),
            ("SymEnumerateSymbolsW", SymEnumerateSymbolsW64 as *const ()),
            (
                "SymEnumerateSymbolsW64",
                SymEnumerateSymbolsW64 as *const (),
            ),
            ("SymFromName", SymFromName as *const ()),
            ("SymFromNameW", SymFromNameW as *const ()),
            ("SymFromIndex", SymFromIndex as *const ()),
            ("SymFromIndexW", SymFromIndexW as *const ()),
            ("SymFromInlineContext", SymFromInlineContext as *const ()),
            ("SymFromInlineContextW", SymFromInlineContextW as *const ()),
            ("SymGetSymFromName", SymGetSymFromName64 as *const ()),
            ("SymGetSymFromName64", SymGetSymFromName64 as *const ()),
            ("SymGetSymNext", SymGetSymNext64 as *const ()),
            ("SymGetSymNext64", SymGetSymNext64 as *const ()),
            ("SymGetSymPrev", SymGetSymPrev64 as *const ()),
            ("SymGetSymPrev64", SymGetSymPrev64 as *const ()),
            ("SymNext", SymNext as *const ()),
            ("SymNextW", SymNextW as *const ()),
            ("SymPrev", SymPrev as *const ()),
            ("SymPrevW", SymPrevW as *const ()),
            ("SymGetScope", SymGetScope as *const ()),
            ("SymGetScopeW", SymGetScopeW as *const ()),
            ("SymSetContext", SymSetContext as *const ()),
            ("SymSetScopeFromAddr", SymSetScopeFromAddr as *const ()),
            ("SymSetScopeFromIndex", SymSetScopeFromIndex as *const ()),
            (
                "SymSetScopeFromInlineContext",
                SymSetScopeFromInlineContext as *const (),
            ),
            ("SymSearch", SymSearch as *const ()),
            ("SymSearchW", search as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(entry), "{name}");
        }
    }
}
