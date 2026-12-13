//! Import binding and status order based on Wine 12.0-rc2
//! dlls/imagehlp/modify.c, copyright 1998 Patrik Stridvall, and
//! dlls/imagehlp/tests/image.c, copyright 2008 Juan Lang, 2010 Andrey
//! Turkin. LGPL-2.1-or-later. File-based VA resolution and binding use
//! Microsoft's PE/COFF import and export tables, including ordinal bases.

use super::disk::{
    callback_ok, checksum, dword, finish, set_dword, word, Import, Layout, Result, Snapshot,
    BAD_IMAGE, MAX_BYTES, TOO_LARGE,
};
use super::mapped::find_image;
use super::separate::{companion_edit, companion_path};
use crate::misc::dbghelp::paths_local::Unit;
use crate::types::*;
use crate::ProcName;
use pe_image::consts::{
    IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR, IMAGE_DIRECTORY_ENTRY_DEBUG,
    IMAGE_DIRECTORY_ENTRY_EXPORT, IMAGE_DIRECTORY_ENTRY_IAT, IMAGE_DIRECTORY_ENTRY_IMPORT,
    IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE,
};
use std::collections::HashMap;
use std::rc::Rc;

#[path = "bound_imports.rs"]
mod bound_imports;
use bound_imports::Binding;

const NO_BOUND_IMPORTS: u32 = 1;
const NO_UPDATE: u32 = 2;
const ALL_IMAGES: u32 = 4;
const CACHE_IMPORT_DLLS: u32 = 8;
const REPORT_64BIT_VA: u32 = 16;
const BOUND_IMPORT: usize = 11;

const MODULE_FAILED: u32 = 3;
const PROCEDURE_FAILED: u32 = 4;
const IMPORT_MODULE: u32 = 5;
const IMPORT_PROCEDURE: u32 = 6;
const FORWARDER: u32 = 7;
const FORWARDER_FAILED: u32 = 8;
const IMAGE_COMPLETE: u32 = 11;
const MISMATCHED_SYMBOLS: u32 = 12;
const SYMBOLS_NOT_UPDATED: u32 = 13;
const MAX_FORWARD_DEPTH: usize = 32;
const MAX_MODULES: usize = 256;
const MAX_IMPORTS: usize = 1_000_000;

// The strings handed to a guest callback are independent of the snapshot
// and search path. Do not hold file locks while guest code is executing.
fn notify(
    callback: LPCVOID,
    reason: u32,
    image: &str,
    module: &str,
    address: u64,
    procedure: Option<&str>,
) -> Result<()> {
    if callback.is_null() {
        return Ok(());
    }
    if !callback_ok(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut image = u8::encode(image);
    let mut module = u8::encode(module);
    let mut argument = procedure.map(u8::encode);
    let status = unsafe {
        crate::call_guest8(
            callback as usize,
            u64::from(reason),
            image.as_mut_ptr() as u64,
            module.as_mut_ptr() as u64,
            address,
            argument.as_mut().map_or(0, |name| name.as_mut_ptr() as u64),
            0,
            0,
            0,
        ) as BOOL
    };
    if status == FALSE {
        let error = crate::teb::last_error();
        return Err(if error == 0 { 1223 } else { error });
    }
    Ok(())
}

fn string<'a>(layout: &Layout, bytes: &'a [u8], rva: u32, limit: usize) -> Result<&'a str> {
    let range = layout.tail(rva)?;
    if range.start < layout.headers {
        return Err(BAD_IMAGE);
    }
    let name = &bytes[range.start..range.start + limit.min(range.len())];
    let n = name
        .iter()
        .position(|&b| b == 0)
        .filter(|&n| n != 0)
        .ok_or(BAD_IMAGE)?;
    std::str::from_utf8(&name[..n]).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

fn symbol<'a>(layout: &Layout, bytes: &'a [u8], raw: u64) -> Result<ProcName<'a>> {
    let flag = 1u64 << (layout.width() * 8 - 1);
    if raw & flag != 0 {
        if raw & !(flag | 0xffff) != 0 {
            return Err(BAD_IMAGE);
        }
        Ok(ProcName::Ordinal(raw as u16))
    } else {
        let rva = u32::try_from(raw).map_err(|_| BAD_IMAGE)?;
        layout.offset(rva, 3)?;
        Ok(ProcName::Name(string(
            layout,
            bytes,
            rva.checked_add(2).ok_or(BAD_IMAGE)?,
            4096,
        )?))
    }
}

enum Export<'a> {
    Address(u64),
    Forward(&'a str),
}

fn target(text: &str) -> Result<(String, ProcName<'_>)> {
    // PE/COFF represents a forwarder as MODULE.Name or MODULE.#ordinal.
    let (module, symbol) = text.split_once('.').ok_or(BAD_IMAGE)?;
    if module.is_empty()
        || module.len() + 4 >= 260
        || module.contains(['/', '\\', ':', ';', '*', '?'])
        || symbol.is_empty()
    {
        return Err(BAD_IMAGE);
    }
    let key = if let Some(number) = symbol.strip_prefix('#') {
        if !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BAD_IMAGE);
        }
        ProcName::Ordinal(number.parse::<u16>().map_err(|_| BAD_IMAGE)?)
    } else {
        ProcName::Name(symbol)
    };
    Ok((format!("{module}.dll"), key))
}

fn export<'a>(layout: &Layout, bytes: &'a [u8], entry: ProcName<'_>) -> Result<Export<'a>> {
    let missing = err::ERROR_PROC_NOT_FOUND;
    let (rva, len) = layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_EXPORT)?;
    if (rva, len) == (0, 0) {
        return Err(missing);
    }
    let at = layout.offset(rva, len as usize)?;
    if len < 40 || at < layout.headers {
        return Err(BAD_IMAGE);
    }
    let first_ordinal = dword(bytes, at + 16)?;
    let count = dword(bytes, at + 20)? as usize;
    if count == 0 {
        return Err(missing);
    }
    let table = layout.offset(dword(bytes, at + 28)?, count * 4)?;
    if table < layout.headers {
        return Err(BAD_IMAGE);
    }
    let index = match entry {
        ProcName::Ordinal(n) => u32::from(n).checked_sub(first_ordinal).ok_or(missing)? as usize,
        ProcName::Name(name) => {
            let names = dword(bytes, at + 24)? as usize;
            if names == 0 {
                return Err(missing);
            }
            let list = layout.offset(dword(bytes, at + 32)?, names * 4)?;
            let indices = layout.offset(dword(bytes, at + 36)?, names * 2)?;
            if list < layout.headers || indices < layout.headers {
                return Err(BAD_IMAGE);
            }
            // AddressOfNames is sorted. Several names may alias one EAT entry.
            let (mut lo, mut hi) = (0, names);
            let found = loop {
                if lo == hi {
                    return Err(missing);
                }
                let mid = lo + (hi - lo) / 2;
                let candidate = string(layout, bytes, dword(bytes, list + mid * 4)?, 4096)?;
                match candidate.cmp(name) {
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                    std::cmp::Ordering::Equal => break mid,
                }
            };
            word(bytes, indices + found * 2)? as usize
        }
    };
    if index >= count {
        return Err(missing);
    }
    let target = dword(bytes, table + 4 * index)?;
    if target == 0 {
        return Err(missing);
    }
    if target >= rva && target - rva < len {
        // A forwarder must terminate inside the export directory.
        let left = (len - (target - rva)) as usize;
        return string(layout, bytes, target, left.min(4096)).map(Export::Forward);
    }
    if target < layout.headers as u32 || target >= dword(bytes, layout.nt + 80)? {
        return Err(BAD_IMAGE);
    }
    layout
        .value(bytes, layout.base_field())?
        .checked_add(u64::from(target))
        .map(Export::Address)
        .ok_or(BAD_IMAGE)
}

enum Peer {
    File {
        name: String,
        snapshot: Snapshot,
        layout: Layout,
    },
    // For read-only reports only. These have no disk image or timestamp.
    Builtin {
        name: String,
        base: usize,
    },
}

impl Peer {
    fn name(&self) -> &str {
        match self {
            Self::File { name, .. } | Self::Builtin { name, .. } => name,
        }
    }

    fn resolve(&self, item: ProcName<'_>) -> Result<Export<'_>> {
        match self {
            Self::File {
                snapshot, layout, ..
            } => export(layout, &snapshot.bytes, item),
            Self::Builtin { base, .. } => {
                let loader = crate::try_loader().ok_or(err::ERROR_MOD_NOT_FOUND)?;
                if !loader.is_builtin_module(*base) {
                    return Err(err::ERROR_MOD_NOT_FOUND);
                }
                let va = loader
                    .get_proc_address(*base, item)
                    .ok_or(err::ERROR_PROC_NOT_FOUND)?;
                if va == 0 || crate::is_unregistered_host_text(va) {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                Ok(Export::Address(va as u64))
            }
        }
    }

    fn stamp(&self) -> Result<u32> {
        let Self::File {
            snapshot, layout, ..
        } = self
        else {
            return Err(err::ERROR_NOT_SUPPORTED);
        };
        let stamp = dword(&snapshot.bytes, layout.nt + 8)?;
        if stamp == 0 || stamp == u32::MAX {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(stamp)
    }
}

struct Forward {
    module: String,
    symbol: String,
    file: Rc<Peer>,
}

struct Walk {
    flags: u32,
    callback: LPCVOID,
    search: String,
    cache: HashMap<String, Rc<Peer>>,
    images: Vec<Rc<Peer>>,
    remaining: usize,
    thunks: usize,
}

impl Walk {
    fn peer(&mut self, importer: &str, dll: &str, machine: u16) -> Result<Rc<Peer>> {
        if dll.contains(['/', '\\', ':', ';']) || dll == "." || dll == ".." {
            return Err(err::ERROR_INVALID_NAME);
        }
        let folder = importer.rsplit_once('\\').ok_or(BAD_IMAGE)?.0;
        let key = format!("{folder}\\{dll}").to_ascii_lowercase();
        if let Some(existing) = self.cache.get(&key) {
            return Ok(Rc::clone(existing));
        }
        if self.cache.len() >= MAX_MODULES {
            return Err(TOO_LARGE);
        }
        let names = u8::encode(dll);
        let paths = u8::encode(&self.search);
        let resolved = unsafe {
            find_image(names.as_ptr(), paths.as_ptr(), true).or_else(|error| {
                if error == err::ERROR_FILE_NOT_FOUND && self.search.is_empty() {
                    find_image(names.as_ptr(), u8::encode(folder).as_ptr(), true)
                } else {
                    Err(error)
                }
            })
        };
        let peer = match resolved {
            Ok(name) => {
                // Several importers can resolve to the same DLL, including
                // a cycle back to the top-level image. Bind each only once.
                if let Some(existing) = self
                    .images
                    .iter()
                    .find(|image| image.name().eq_ignore_ascii_case(&name))
                {
                    self.cache.insert(key, Rc::clone(existing));
                    return Ok(Rc::clone(existing));
                }
                let mut snapshot = Snapshot::open(&name, false)?;
                self.remaining = self
                    .remaining
                    .checked_sub(snapshot.bytes.len())
                    .ok_or(TOO_LARGE)?;
                let layout = Layout::parse(&snapshot.bytes)?;
                layout.image_size(&snapshot.bytes)?;
                if layout.machine(&snapshot.bytes)? != machine {
                    return Err(BAD_IMAGE);
                }
                if self.flags & (ALL_IMAGES | NO_UPDATE) == ALL_IMAGES
                    && !layout.imports(&snapshot.bytes)?.is_empty()
                {
                    // Leaves with no imports need only read permission.
                    let writable = Snapshot::open(&name, true)?;
                    if snapshot.bytes != writable.bytes {
                        return Err(err::ERROR_SHARING_VIOLATION);
                    }
                    snapshot = writable;
                }
                Peer::File {
                    name,
                    snapshot,
                    layout,
                }
            }
            Err(err::ERROR_FILE_NOT_FOUND)
                if self.flags & NO_UPDATE != 0 && self.search.is_empty() =>
            {
                let loader = crate::try_loader().ok_or(err::ERROR_MOD_NOT_FOUND)?;
                let base = loader
                    .get_module_handle(Some(dll))
                    .filter(|&base| loader.is_builtin_module(base))
                    .ok_or(err::ERROR_MOD_NOT_FOUND)?;
                let name = loader
                    .module_path(Some(base))
                    .ok_or(err::ERROR_MOD_NOT_FOUND)?;
                Peer::Builtin { name, base }
            }
            Err(err::ERROR_FILE_NOT_FOUND) => return Err(err::ERROR_MOD_NOT_FOUND),
            Err(error) => return Err(error),
        };
        let peer = Rc::new(peer);
        self.images.push(Rc::clone(&peer));
        self.cache.insert(key, Rc::clone(&peer));
        Ok(peer)
    }

    fn procedure_reason(&self, reason: u32, width: usize) -> u32 {
        if self.flags & REPORT_64BIT_VA == 0 {
            return reason;
        }
        // IMAGEHLP_STATUS_REASON in imagehlp.h defines consecutive
        // 32-bit and 64-bit variants for each procedure/forwarder pair.
        let narrow = match reason {
            IMPORT_PROCEDURE => 14,
            FORWARDER => 16,
            FORWARDER_FAILED => 18,
            _ => return reason,
        };
        narrow + u32::from(width == 8)
    }

    fn resolve(
        &mut self,
        peer: &Peer,
        key: ProcName<'_>,
        machine: u16,
        chain: &mut Vec<Forward>,
    ) -> Result<u64> {
        let text = match peer.resolve(key)? {
            Export::Address(va) => return Ok(va),
            Export::Forward(text) => text,
        };
        if chain.len() >= MAX_FORWARD_DEPTH {
            return Err(BAD_IMAGE);
        }
        self.thunks = self
            .thunks
            .checked_add(1)
            .filter(|&n| n <= MAX_IMPORTS)
            .ok_or(TOO_LARGE)?;
        let (module, symbol) = target(text)?;
        let label = match symbol {
            ProcName::Name(name) => name.to_owned(),
            ProcName::Ordinal(ordinal) => format!("Ordinal{ordinal}"),
        };
        let file = self.peer(peer.name(), &module, machine)?;
        if chain
            .iter()
            .any(|hop| hop.file.name().eq_ignore_ascii_case(file.name()) && hop.symbol == label)
        {
            return Err(BAD_IMAGE);
        }
        chain.push(Forward {
            module,
            symbol: label,
            file: Rc::clone(&file),
        });
        self.resolve(&file, symbol, machine, chain)
    }

    fn visit(
        &mut self,
        original: &str,
        full: &str,
        bytes: &[u8],
        layout: &Layout,
        mut stage: Option<&mut [u8]>,
    ) -> Result<()> {
        let machine = layout.machine(bytes)?;
        let imports = layout.imports(bytes)?;
        if let Some(output) = stage.as_deref_mut() {
            prepare(layout, bytes, &imports, output)?;
        }
        let modern = stage.is_some() && self.flags & NO_BOUND_IMPORTS == 0;
        let mut records = Vec::new();
        for item in &imports {
            let name_rva = dword(bytes, item.descriptor + 12)?;
            let name = string(layout, bytes, name_rva, 260)?;
            notify(self.callback, IMPORT_MODULE, original, name, 0, None)?;
            let peer = match self.peer(full, name, machine) {
                Ok(peer) => peer,
                Err(error) => {
                    notify(self.callback, MODULE_FAILED, original, name, 0, None)?;
                    return Err(error);
                }
            };
            let mut forwarders = Vec::<(String, u32)>::new();
            let width = layout.width();
            let count = (item.lookup.len() / width) - 1;
            self.thunks = self
                .thunks
                .checked_add(count)
                .filter(|&n| n <= MAX_IMPORTS)
                .ok_or(TOO_LARGE)?;
            for n in 0..count {
                let raw = layout.value(bytes, item.lookup.start + width * n)?;
                let key = symbol(layout, bytes, raw)?;
                let formatted;
                let label = match key {
                    ProcName::Name(text) => text,
                    ProcName::Ordinal(ordinal) => {
                        formatted = format!("Ordinal{ordinal}");
                        &formatted
                    }
                };
                let mut chain = Vec::new();
                let address = match self.resolve(&peer, key, machine, &mut chain) {
                    Ok(value) => value,
                    Err(error) => {
                        if let Some(hop) = chain.last() {
                            notify(
                                self.callback,
                                self.procedure_reason(FORWARDER_FAILED, width),
                                original,
                                hop.file.name(),
                                0,
                                Some(&hop.symbol),
                            )?;
                        }
                        notify(
                            self.callback,
                            PROCEDURE_FAILED,
                            original,
                            peer.name(),
                            0,
                            Some(label),
                        )?;
                        return Err(error);
                    }
                };
                notify(
                    self.callback,
                    self.procedure_reason(IMPORT_PROCEDURE, width),
                    original,
                    peer.name(),
                    address,
                    Some(label),
                )?;
                if !chain.is_empty() && stage.is_some() && !modern {
                    // The legacy format uses an IAT-linked forwarder
                    // chain instead of bound forwarder references.
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                for hop in chain {
                    notify(
                        self.callback,
                        self.procedure_reason(FORWARDER, width),
                        original,
                        hop.file.name(),
                        address,
                        Some(&hop.symbol),
                    )?;
                    if modern
                        && !forwarders
                            .iter()
                            .any(|(name, _)| name.eq_ignore_ascii_case(&hop.module))
                    {
                        forwarders.push((hop.module, hop.file.stamp()?));
                    }
                }
                if let Some(output) = stage.as_deref_mut() {
                    layout.set_value(output, item.iat.start + width * n, address)?;
                }
            }
            if let Some(output) = stage.as_deref_mut() {
                let stamp = peer.stamp()?;
                if modern {
                    records.push(Binding {
                        name,
                        stamp,
                        forwarders,
                    });
                    set_dword(output, item.descriptor + 4, u32::MAX)?;
                    set_dword(output, item.descriptor + 8, 0)?;
                } else {
                    // Old binding stores the timestamp in the descriptor
                    // itself and terminates the empty forwarder chain.
                    set_dword(output, item.descriptor + 4, stamp)?;
                    set_dword(output, item.descriptor + 8, u32::MAX)?;
                }
            }
        }
        if let Some(output) = stage {
            if !records.is_empty() {
                // IMAGEHLP_STATUS_ROUTINE receives a temporary bound
                // directory through Va. Keep edits to it out of the file.
                let mut directory = bound_imports::install(layout, output, &records)?;
                notify(
                    self.callback,
                    IMAGE_COMPLETE,
                    original,
                    "",
                    directory.as_mut_ptr() as u64,
                    None,
                )?;
            }
            checksum(output, layout.nt)?;
        }
        Ok(())
    }
}

// A PE import directory may include the names and thunks following its
// descriptor array. Protect the actual records and all source spans against
// overlap with a proposed IAT or descriptor write.
fn prepare(layout: &Layout, bytes: &[u8], imports: &[Import], output: &mut [u8]) -> Result<()> {
    layout.require_unsigned(bytes)?;
    if word(bytes, layout.nt + 94)? & IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE != 0
        || word(bytes, layout.nt + 22)? & 0x1000 != 0 // SYSTEM
        || (word(bytes, layout.nt + 22)? & 0x200 == 0
            && layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_DEBUG)? != (0, 0))
        || layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR)? != (0, 0)
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let modern = layout.directory(bytes, BOUND_IMPORT)? != (0, 0);
    let (rva, len) = layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_IMPORT)?;
    let start = layout.offset(rva, len as usize)?;
    let end = start + (imports.len() + 1) * 20;
    if end > start + len as usize || bytes[end - 20..end].iter().any(|b| *b != 0) {
        return Err(BAD_IMAGE);
    }
    let mut spans = Vec::with_capacity(1 + 2 * imports.len());
    spans.push(start..end);
    let (iat_rva, iat_len) = layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_IAT)?;
    let mut count = 0;
    for item in imports {
        let stamp = dword(bytes, item.descriptor + 4)?;
        let chain = dword(bytes, item.descriptor + 8)?;
        let valid = match (modern, stamp) {
            (true, u32::MAX) => chain == 0,
            (false, 0) => chain == 0 && bytes[item.lookup.clone()] == bytes[item.iat.clone()],
            (false, 1..=0xffff_fffe) => chain == u32::MAX,
            _ => false,
        };
        if dword(bytes, item.descriptor)? == 0 || !valid {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let width = layout.width();
        count += item.lookup.len() / width - 1;
        if count > MAX_IMPORTS {
            return Err(TOO_LARGE);
        }
        if bytes[item.iat.end - width..item.iat.end]
            .iter()
            .any(|b| *b != 0)
        {
            return Err(BAD_IMAGE);
        }
        if (iat_rva, iat_len) != (0, 0) {
            let base = layout.offset(iat_rva, iat_len as usize)?;
            if item.iat.start < base || item.iat.end > base + iat_len as usize {
                return Err(BAD_IMAGE);
            }
        }
        spans.push(item.lookup.clone());
        spans.push(item.iat.clone());
    }
    spans.sort_unstable_by_key(|range| range.start);
    if spans[0].start < layout.headers || spans.windows(2).any(|pair| pair[0].end > pair[1].start) {
        return Err(BAD_IMAGE);
    }
    let disjoint = |rva: u32, length: usize| -> Result<()> {
        let first = layout.offset(rva, length)?;
        let i = spans.partition_point(|s| s.end <= first);
        if spans.get(i).is_some_and(|s| s.start < first + length) {
            return Err(BAD_IMAGE);
        }
        Ok(())
    };
    let mut names = Vec::with_capacity(imports.len());
    for item in imports {
        let rva = dword(bytes, item.descriptor + 12)?;
        let name = string(layout, bytes, rva, 260)?;
        disjoint(rva, name.len() + 1)?;
        names.push(name);
        for at in (item.lookup.start..item.lookup.end - layout.width()).step_by(layout.width()) {
            let value = layout.value(bytes, at)?;
            if let ProcName::Name(name) = symbol(layout, bytes, value)? {
                disjoint(value as u32, name.len() + 3)?;
            }
        }
    }
    for index in 0.. {
        if layout.field(index).is_err() {
            break;
        }
        if matches!(
            index,
            IMAGE_DIRECTORY_ENTRY_IMPORT | IMAGE_DIRECTORY_ENTRY_IAT | BOUND_IMPORT
        ) {
            continue;
        }
        let (rva, len) = layout.directory(bytes, index)?;
        if rva != 0 && len != 0 {
            disjoint(rva, len as usize)?;
        }
    }
    if modern {
        bound_imports::clear_prior(layout, output, &names)?;
    }
    Ok(())
}

unsafe fn bind(
    flags: u32,
    image: LPCSTR,
    paths: LPCSTR,
    symbols: LPCSTR,
    callback: LPCVOID,
) -> Result<()> {
    if flags & !(NO_BOUND_IMPORTS | NO_UPDATE | ALL_IMAGES | CACHE_IMPORT_DLLS | REPORT_64BIT_VA)
        != 0
    {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if !callback.is_null() && !callback_ok(callback) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let original = u8::input(image)?;
    let search = u8::read(paths, 32768)?;
    let full = find_image(image, paths, true)?;
    let updating = flags & NO_UPDATE == 0;
    let symbols = if updating {
        u8::read(symbols, 32768)?
    } else {
        String::new()
    };
    let snapshot = Snapshot::open(&full, updating)?;
    let bytes = &snapshot.bytes;
    let layout = Layout::parse(bytes)?;
    if layout.imports(bytes)?.is_empty() {
        return Ok(());
    }
    layout.image_size(bytes)?;
    let mut walk = Walk {
        flags,
        callback,
        search,
        cache: HashMap::new(),
        remaining: MAX_BYTES - bytes.len(),
        thunks: 0,
        images: vec![Rc::new(Peer::File {
            name: full,
            snapshot,
            layout,
        })],
    };
    let mut stages = Vec::new();
    let mut companions = Vec::new();
    let mut index = 0;
    while index < walk.images.len() {
        let peer = Rc::clone(&walk.images[index]);
        let mut stage = None;
        if let Peer::File {
            name,
            snapshot,
            layout,
        } = peer.as_ref()
        {
            let bytes = &snapshot.bytes;
            if !layout.imports(bytes)?.is_empty() {
                if updating {
                    stage = Some(snapshot.stage()?);
                }
                let label = if index == 0 { &original } else { name };
                walk.visit(label, name, bytes, layout, stage.as_deref_mut())?;
                if let Some(output) = stage.as_deref() {
                    if let Some(path) = companion_path(name, &symbols, layout, bytes, output)? {
                        match companion_edit(&path, layout, bytes, output, walk.remaining) {
                            Ok((file, updated)) => {
                                walk.remaining -= file.bytes.len();
                                companions.push((file, updated));
                            }
                            Err(error) => {
                                let reason = if error == err::ERROR_INVALID_DATA {
                                    MISMATCHED_SYMBOLS
                                } else {
                                    SYMBOLS_NOT_UPDATED
                                };
                                notify(callback, reason, label, "", 0, Some(&path))?;
                                return Err(error);
                            }
                        }
                    }
                }
            }
        }
        stages.push(stage);
        index += 1;
        if flags & ALL_IMAGES == 0 {
            break;
        }
    }
    if updating {
        let mut files = walk
            .images
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(i, peer)| {
                let Peer::File { snapshot, .. } = peer.as_ref() else {
                    return None;
                };
                Some((snapshot, stages.get(i).and_then(Option::as_deref)))
            })
            .collect::<Vec<_>>();
        files.extend(
            companions
                .iter()
                .map(|(file, data)| (file, Some(data.as_slice()))),
        );
        Snapshot::commit_set(&files)?;
    }
    Ok(())
}

pub unsafe extern "win64" fn BindImageEx(
    flags: u32,
    image: LPCSTR,
    paths: LPCSTR,
    symbols: LPCSTR,
    callback: LPCVOID,
) -> BOOL {
    finish(bind(flags, image, paths, symbols, callback))
}

pub unsafe extern "win64" fn BindImage(image: LPCSTR, paths: LPCSTR, symbols: LPCSTR) -> BOOL {
    BindImageEx(0, image, paths, symbols, std::ptr::null())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::imagehlp::disk::tests::{image, imported, put, Fixture, IMAGE, NAME, ROOT};
    use crate::{strings, teb};
    use std::{cell::RefCell, fs, ptr::null};

    type Report = (u32, String, String, u64, String);
    thread_local! {
        static REPORT: RefCell<Vec<Report>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "win64" fn status(
        reason: u32,
        image: LPCSTR,
        dll: LPCSTR,
        address: u64,
        argument: LPCSTR,
    ) -> BOOL {
        let item = (
            reason,
            strings::from_ansi(image),
            strings::from_ansi(dll),
            address,
            strings::from_ansi(argument),
        );
        REPORT.with(|rows| rows.borrow_mut().push(item));
        TRUE
    }

    unsafe extern "win64" fn cancel(reason: u32, _: LPCSTR, _: LPCSTR, _: u64, _: LPCSTR) -> BOOL {
        if reason == IMPORT_PROCEDURE {
            teb::set_last_error(1223);
            return FALSE;
        }
        TRUE
    }

    fn exporting(pe64: bool) -> Vec<u8> {
        let mut data = image(pe64);
        let layout = Layout::parse(&data).unwrap();
        let export = layout.field(IMAGE_DIRECTORY_ENTRY_EXPORT).unwrap();
        put(&mut data, export, 0x2000);
        put(&mut data, export + 4, 0x100);
        put(&mut data, 0x410, 117);
        put(&mut data, 0x414, 2);
        put(&mut data, 0x418, 1);
        put(&mut data, 0x41c, 0x2040);
        put(&mut data, 0x420, 0x2050);
        put(&mut data, 0x424, 0x2060);
        put(&mut data, 0x440, 0x1040);
        put(&mut data, 0x444, 0x1060);
        put(&mut data, 0x450, 0x2070);
        put(&mut data, 0x460, 1);
        data[0x470..0x475].copy_from_slice(b"Test\0");
        data
    }

    #[test]
    fn bind_synchronizes_a_matching_dbg_and_reports_a_checksum_conflict() {
        use crate::misc::imagehlp::{
            disk::tests::{with_fpo, OPT},
            SplitSymbols,
        };
        let f = Fixture::new();
        let callback = status as LPCVOID;
        crate::register_native_va(callback as u64, callback as usize);
        f.put(&with_fpo(imported(true)));
        fs::write(f.dir.join("peer.dll"), exporting(true)).unwrap();
        let mut out = [0u8; 260];
        let root = u8::encode(ROOT);
        unsafe {
            assert_eq!(
                SplitSymbols(IMAGE.cast_mut(), root.as_ptr(), out.as_mut_ptr(), 0),
                TRUE
            );
        }
        let path = f.dir.join("dll").join("sample.dbg");
        let before = f.get();
        let old = fs::read(&path).unwrap();
        let mut stale = old.clone();
        stale[12] ^= 0x80;
        fs::write(&path, &stale).unwrap();
        unsafe {
            assert_eq!(
                BindImageEx(0, IMAGE, root.as_ptr(), root.as_ptr(), callback),
                FALSE
            );
        }
        assert_eq!(teb::last_error(), err::ERROR_INVALID_DATA);
        let report = REPORT.with(|rows| rows.take());
        let last = report.last().unwrap();
        assert_eq!(last.0, MISMATCHED_SYMBOLS);
        assert_eq!(last.4, format!(r"{ROOT}\dll\sample.dbg"));
        assert_eq!(f.get(), before);
        assert_eq!(fs::read(&path).unwrap(), stale);
        fs::write(&path, &old).unwrap();
        unsafe {
            assert_eq!(BindImage(IMAGE, root.as_ptr(), root.as_ptr()), TRUE);
        }
        let after = f.get();
        let dbg = fs::read(&path).unwrap();
        assert_ne!(dword(&before, OPT + 64), dword(&after, OPT + 64));
        assert_eq!(dword(&dbg, 12), dword(&after, OPT + 64));
        assert_eq!(&dbg[16..], &old[16..]);
    }

    #[test]
    fn report_and_bind_names_or_non_one_based_ordinals_in_both_widths() {
        let f = Fixture::new();
        let directory = u8::encode(ROOT);
        let callback = status as LPCVOID;
        crate::register_native_va(callback as u64, callback as usize);
        for pe64 in [true, false] {
            fs::write(f.dir.join("peer.dll"), exporting(pe64)).unwrap();
            for ordinal in [true, false] {
                let mut bytes = imported(pe64);
                let layout = Layout::parse(&bytes).unwrap();
                let import = layout.imports(&bytes).unwrap().pop().unwrap();
                if ordinal {
                    let value = (1u64 << (layout.width() * 8 - 1)) | 117;
                    layout
                        .set_value(&mut bytes, import.lookup.start, value)
                        .unwrap();
                    layout
                        .set_value(&mut bytes, import.iat.start, value)
                        .unwrap();
                }
                let va = if ordinal { 0x401040 } else { 0x401060 };
                let label = if ordinal { "Ordinal117" } else { "Test" };
                f.put(&bytes);
                unsafe {
                    assert_eq!(
                        BindImageEx(
                            ALL_IMAGES | NO_BOUND_IMPORTS | NO_UPDATE,
                            IMAGE,
                            directory.as_ptr(),
                            null(),
                            callback
                        ),
                        TRUE
                    );
                    let rows = REPORT.with(|rows| rows.take());
                    assert_eq!(
                        rows,
                        [
                            (IMPORT_MODULE, NAME.into(), "peer.dll".into(), 0, "".into()),
                            (
                                IMPORT_PROCEDURE,
                                NAME.into(),
                                format!("{ROOT}\\peer.dll"),
                                va,
                                label.into()
                            )
                        ]
                    );
                    assert_eq!(f.get(), bytes);
                    assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), TRUE);
                    let modern = f.get();
                    assert_eq!(layout.value(&modern, import.iat.start), Ok(va));
                    assert_eq!(dword(&modern, import.descriptor + 4), Ok(u32::MAX));
                    let (rva, size) = layout.directory(&modern, BOUND_IMPORT).unwrap();
                    assert_eq!((rva as usize, size), (layout.table.end, 28));
                    assert_eq!(dword(&modern, rva as usize), Ok(0x12345678));
                    assert_eq!(&modern[rva as usize + 16..rva as usize + 25], b"peer.dll\0");
                    f.put(&bytes);
                    assert_eq!(
                        BindImageEx(NO_BOUND_IMPORTS, IMAGE, directory.as_ptr(), null(), null()),
                        TRUE
                    );
                    let old = f.get();
                    assert_eq!(layout.value(&old, import.iat.start), Ok(va));
                    assert_eq!(dword(&old, import.descriptor + 4), Ok(0x12345678));
                    assert_eq!(dword(&old, import.descriptor + 8), Ok(u32::MAX));
                    assert_eq!(layout.directory(&old, BOUND_IMPORT), Ok((0, 0)));
                }
            }
        }
    }

    fn dependency(base: u64, next: &str) -> Vec<u8> {
        let mut bytes = exporting(true);
        let layout = Layout::parse(&bytes).unwrap();
        layout
            .set_value(&mut bytes, layout.base_field(), base)
            .unwrap();
        let directory = layout.field(IMAGE_DIRECTORY_ENTRY_IMPORT).unwrap();
        put(&mut bytes, directory, 0x2100);
        put(&mut bytes, directory + 4, 40);
        put(&mut bytes, 0x500, 0x2128);
        put(&mut bytes, 0x50c, 0x2190);
        put(&mut bytes, 0x510, 0x2138);
        put(&mut bytes, 0x528, 0x2160);
        put(&mut bytes, 0x538, 0x2160);
        bytes[0x562..0x567].copy_from_slice(b"Test\0");
        bytes[0x590..0x590 + next.len()].copy_from_slice(next.as_bytes());
        bytes
    }

    #[test]
    fn recursive_bind_checks_the_entire_import_graph_before_publishing() {
        let f = Fixture::new();
        let search = u8::encode(ROOT);
        let bytes = imported(true);
        let peer = dependency(0x500000, "x.dll");
        let terminal = dependency(0x600000, "peer.dll"); // a normal dependency cycle
        let mut invalid = terminal.clone();
        invalid[0x562..0x567].copy_from_slice(b"Oops\0");
        let peer_path = f.dir.join("peer.dll");
        let last_path = f.dir.join("x.dll");
        fs::write(&peer_path, &peer).unwrap();
        fs::write(&last_path, &invalid).unwrap();
        f.put(&bytes);
        unsafe {
            assert_eq!(
                BindImageEx(ALL_IMAGES, IMAGE, search.as_ptr(), null(), null()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_PROC_NOT_FOUND);
            assert_eq!(f.get(), bytes);
            assert_eq!(fs::read(&peer_path).unwrap(), peer);
            assert_eq!(fs::read(&last_path).unwrap(), invalid);
            fs::write(&last_path, &terminal).unwrap();
            assert_eq!(
                BindImageEx(ALL_IMAGES, IMAGE, search.as_ptr(), null(), null()),
                TRUE
            );
            let layout = Layout::parse(&bytes).unwrap();
            assert_eq!(layout.value(&f.get(), 0x438), Ok(0x501060));
            assert_eq!(
                layout.value(&fs::read(&peer_path).unwrap(), 0x538),
                Ok(0x601060)
            );
            assert_eq!(
                layout.value(&fs::read(&last_path).unwrap(), 0x538),
                Ok(0x501060)
            );
        }
    }

    fn forwarding(pe64: bool, text: &[u8]) -> Vec<u8> {
        let mut peer = exporting(pe64);
        put(&mut peer, 0x444, 0x2080);
        peer[0x480..0x480 + text.len()].copy_from_slice(text);
        peer
    }

    #[test]
    fn bound_forwarders_and_timestamp_refresh_use_the_ultimate_dll() {
        let f = Fixture::new();
        let directory = u8::encode(ROOT);
        let callback = status as LPCVOID;
        crate::register_native_va(callback as u64, callback as usize);
        for pe64 in [false, true] {
            let mut bytes = imported(pe64);
            let layout = Layout::parse(&bytes).unwrap();
            // An import directory can include trailing lookup tables.
            let field = layout.field(IMAGE_DIRECTORY_ENTRY_IMPORT).unwrap();
            put(&mut bytes, field + 4, 0x100);
            let import = layout.imports(&bytes).unwrap().remove(0);
            let mut terminal = exporting(pe64);
            layout
                .set_value(&mut terminal, layout.base_field(), 0x780000)
                .unwrap();
            put(&mut terminal, layout.nt + 8, 0x72615);
            fs::write(f.dir.join("x.dll"), &terminal).unwrap();
            fs::write(f.dir.join("peer.dll"), forwarding(pe64, b"x.#117\0")).unwrap();
            f.put(&bytes);
            unsafe {
                assert_eq!(
                    BindImageEx(REPORT_64BIT_VA, IMAGE, directory.as_ptr(), null(), callback),
                    TRUE
                );
                let rows = REPORT.with(|rows| rows.take());
                let wide = u32::from(pe64);
                assert_eq!(
                    rows.iter().map(|r| r.0).collect::<Vec<_>>(),
                    [IMPORT_MODULE, 14 + wide, 16 + wide, IMAGE_COMPLETE]
                );
                assert_eq!((rows[1].3, rows[1].4.as_str()), (0x781040, "Test"));
                assert_eq!((rows[2].3, rows[2].4.as_str()), (0x781040, "Ordinal117"));
                assert!(rows[2].2.ends_with("x.dll"));
                let output = f.get();
                assert_eq!(layout.value(&output, import.iat.start), Ok(0x781040));
                let (rva, len) = layout.directory(&output, BOUND_IMPORT).unwrap();
                let at = rva as usize;
                assert_eq!(len, 40);
                assert_eq!(dword(&output, at + 4), Ok(24 | (1 << 16)));
                assert_eq!(dword(&output, at + 8), Ok(0x72615));
                assert_eq!(dword(&output, at + 12), Ok(33));
                assert_eq!(&output[at + 24..at + 39], b"peer.dll\0x.dll\0");
                // Repeated binding is idempotent. A changed endpoint
                // refreshes both the reference timestamp and the IAT.
                assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), TRUE);
                assert_eq!(f.get(), output);
                put(&mut terminal, layout.nt + 8, 0x72616);
                put(&mut terminal, 0x440, 0x10b0);
                fs::write(f.dir.join("x.dll"), &terminal).unwrap();
                assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), TRUE);
                let refreshed = f.get();
                assert_eq!(dword(&refreshed, at + 8), Ok(0x72616));
                assert_eq!(layout.value(&refreshed, import.iat.start), Ok(0x7810b0));
                // Legacy forwarder chains must not be synthesized from an IAT VA.
                assert_eq!(
                    BindImageEx(NO_BOUND_IMPORTS, IMAGE, directory.as_ptr(), null(), null()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(f.get(), refreshed);
                let mut corrupt = refreshed;
                put(&mut corrupt, at + 12, 0xffff);
                f.put(&corrupt);
                assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), FALSE);
                assert_eq!(teb::last_error(), BAD_IMAGE);
                assert_eq!(f.get(), corrupt);
            }
        }
    }

    #[test]
    fn forwarder_cycles_and_directory_or_name_aliases_preserve_the_file() {
        let f = Fixture::new();
        let directory = u8::encode(ROOT);
        let bytes = imported(true);
        let layout = Layout::parse(&bytes).unwrap();
        f.put(&bytes);
        fs::write(f.dir.join("x.dll"), forwarding(true, b"peer.Test\0")).unwrap();
        for text in [
            &b"x.Test\0"[..],
            b"x.#65536\0",
            b"x.#-3\0",
            b"no_separator\0",
            b"dir\\x.Test\0",
        ] {
            fs::write(f.dir.join("peer.dll"), forwarding(true, text)).unwrap();
            unsafe {
                assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), FALSE);
            }
            assert_eq!(teb::last_error(), BAD_IMAGE);
            assert_eq!(f.get(), bytes);
        }
        fs::write(f.dir.join("peer.dll"), exporting(true)).unwrap();
        let mut alias = bytes.clone();
        let dir = layout.field(IMAGE_DIRECTORY_ENTRY_EXPORT).unwrap();
        put(&mut alias, dir, 0x2038);
        put(&mut alias, dir + 4, 8);
        let mut name = bytes;
        put(&mut name, 0x40c, 0x2038);
        for data in [alias, name] {
            f.put(&data);
            unsafe {
                assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), FALSE);
            }
            assert_eq!(teb::last_error(), BAD_IMAGE);
            assert_eq!(f.get(), data);
        }
    }

    #[test]
    fn missing_procedure_forwarder_and_cancellation_never_write_an_address() {
        let f = Fixture::new();
        let directory = u8::encode(ROOT);
        let callback = cancel as LPCVOID;
        crate::register_native_va(callback as u64, callback as usize);
        let bytes = imported(true);
        f.put(&bytes);
        unsafe {
            let mut peer = exporting(true);
            fs::write(f.dir.join("peer.dll"), &peer).unwrap();
            assert_eq!(
                BindImageEx(0, IMAGE, directory.as_ptr(), null(), callback),
                FALSE
            );
            assert_eq!(teb::last_error(), 1223);
            assert_eq!(f.get(), bytes);
            put(&mut peer, 0x444, 0x2070);
            fs::write(f.dir.join("peer.dll"), &peer).unwrap();
            assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), BAD_IMAGE);
            assert_eq!(f.get(), bytes);
            peer[0x470] = b'_';
            fs::write(f.dir.join("peer.dll"), &peer).unwrap();
            assert_eq!(BindImage(IMAGE, directory.as_ptr(), null()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_PROC_NOT_FOUND);
            assert_eq!(f.get(), bytes);
            let no_imports = image(true);
            f.put(&no_imports);
            assert_eq!(BindImage(IMAGE, null(), null()), TRUE);
            assert_eq!(f.get(), no_imports);
        }
    }
}
