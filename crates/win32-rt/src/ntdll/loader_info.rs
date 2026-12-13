//! Guest loader snapshots and direct PE export lookup.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{loader,unwind}.c,
//! dlls/ntdll/tests/{rtl,unwind}.c and include/{winternl,winnt}.h.
//! Copyright the Wine project
//! Copyright 1995, 1996, 1999, 2003, 2005, 2009, 2019, 2024 Alexandre Julliard
//! Copyright 2020, 2021 Martin Storsjö
//! Copyright 2002 Dmitry Timoshkov for CodeWeavers
//! Copyright 2003 Thomas Mertes
//! Copyright 2025 Zhiyi Zhang for CodeWeavers
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    STATUS_ACCESS_VIOLATION, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_PARAMETER,
    STATUS_NOT_SUPPORTED, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::kernel32::memory::inaccessible;
use crate::types::{HMODULE, LPCSTR, NTSTATUS};
use crate::{crash::safe_read, strings::DEFAULT_MAX_STR_LEN, teb};
use pe_image::RuntimeFunction;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{self, null_mut};

pub(super) const STATUS_INVALID_IMAGE_FORMAT: NTSTATUS = 0xc000_007bu32 as i32;
const STATUS_DLL_NOT_FOUND: NTSTATUS = 0xc000_0135u32 as i32;

pub unsafe extern "win64" fn LdrDisableThreadCalloutsForDll(module: HMODULE) -> NTSTATUS {
    let base = module as usize;
    if base == 0 || base & 3 != 0 {
        return STATUS_DLL_NOT_FOUND;
    }
    let Some(loader) = crate::try_loader() else {
        return STATUS_NOT_SUPPORTED;
    };
    if !loader.is_module_live(base) {
        return STATUS_DLL_NOT_FOUND;
    }
    // The shared Win32 operation rejects static TLS and sets LastError.
    let saved = teb::last_error();
    let disabled = loader.disable_thread_library_calls(base);
    teb::set_last_error(saved);
    if disabled {
        STATUS_SUCCESS
    } else {
        STATUS_DLL_NOT_FOUND
    }
}

unsafe fn enumerate(
    entries: &[(usize, usize, u16)],
    live: impl Fn(usize) -> bool,
    callback: usize,
    context: *mut c_void,
) {
    let mut stop = 0u8;
    for &(base, entry, _) in entries {
        // A previous callback can unload another image in the snapshot.
        if !live(base) {
            continue;
        }
        crate::call_guest8(
            callback,
            entry as u64,
            context as u64,
            ptr::addr_of_mut!(stop) as u64,
            0,
            0,
            0,
            0,
            0,
        );
        if stop != 0 {
            break;
        }
    }
}

pub unsafe extern "win64" fn LdrEnumerateLoadedModules(
    reserved: *mut c_void,
    callback: usize,
    context: *mut c_void,
) -> NTSTATUS {
    if !reserved.is_null()
        || callback == 0
        || crate::is_unregistered_host_text(callback)
        || inaccessible(callback, 1, false).is_some()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(loader) = crate::try_loader() else {
        return STATUS_NOT_SUPPORTED;
    };
    // Use the same LDR_DATA_TABLE_ENTRY addresses as both guest PEB lists.
    // The loader retains the entries and drops its locks before dispatch.
    let entries = loader.loaded_module_entries();
    if entries.is_empty() {
        return STATUS_NOT_SUPPORTED;
    }
    enumerate(
        &entries,
        |base| loader.is_module_live(base),
        callback,
        context,
    );
    STATUS_SUCCESS
}

// RTL_PROCESS_MODULE_INFORMATION, Win64. The array in RTL_PROCESS_MODULES
// starts on an 8-byte boundary following the 4-byte count.
#[repr(C)]
pub(super) struct ProcessModule {
    section: usize,
    mapped_base: usize,
    image_base: usize,
    image_size: u32,
    flags: u32,
    load_index: u16,
    init_index: u16,
    load_count: u16,
    name_offset: u16,
    name: [u8; 256],
}

#[repr(C)]
struct ProcessModules {
    count: u32,
    modules: [ProcessModule; 0],
}

const ARRAY_OFFSET: usize = offset_of!(ProcessModules, modules);
const RECORD_SIZE: usize = size_of::<ProcessModule>();
const _: () =
    assert!(ARRAY_OFFSET == 8 && RECORD_SIZE == 0x128 && offset_of!(ProcessModule, name) == 0x28);

impl ProcessModule {
    pub(super) fn new(
        base: usize,
        size: u32,
        flags: u32,
        index: u16,
        count: u16,
        path: &str,
    ) -> Self {
        // The runtime ACP is UTF-8. Always terminate the fixed byte buffer
        // and keep the basename offset inside the resulting string.
        let mut name = [0u8; 256];
        let mut end = path.len().min(name.len() - 1);
        while !path.is_char_boundary(end) {
            end -= 1;
        }
        name[..end].copy_from_slice(&path.as_bytes()[..end]);
        let offset = path[..end].rfind(['\\', '/']).map_or(0, |i| i + 1);
        Self {
            section: 0,
            mapped_base: base,
            image_base: base,
            image_size: size,
            flags,
            load_index: index,
            init_index: 0, // As in Wine, no section handle or init index is published.
            load_count: count,
            name_offset: offset as u16,
            name,
        }
    }
}

pub(super) fn module_bytes(modules: &[ProcessModule]) -> Option<u32> {
    (ARRAY_OFFSET + std::mem::size_of_val(modules))
        .try_into()
        .ok()
}

/// The caller validates the count and the complete output extent before
/// copying. Keeping this operation free of VM calls also permits a snapshot
/// owner to hold its private reservation throughout publication.
pub(super) unsafe fn copy_module_rows(modules: &[ProcessModule], output: *mut c_void) {
    output.cast::<u32>().write_unaligned(modules.len() as u32);
    if !modules.is_empty() {
        ptr::copy_nonoverlapping(
            modules.as_ptr().cast::<u8>(),
            output.cast::<u8>().add(ARRAY_OFFSET),
            std::mem::size_of_val(modules),
        );
    }
}

unsafe fn write_modules(
    modules: &[ProcessModule],
    output: *mut c_void,
    bytes: u32,
    required: *mut u32,
) -> NTSTATUS {
    let Some(total) = module_bytes(modules) else {
        return STATUS_INFO_LENGTH_MISMATCH;
    };
    if !required.is_null() {
        if inaccessible(required as usize, size_of::<u32>(), true).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        required.write_unaligned(total);
    }
    if output.is_null() && bytes != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if bytes >= 4 {
        let capacity = (bytes as usize).saturating_sub(ARRAY_OFFSET) / RECORD_SIZE;
        let count = capacity.min(modules.len());
        let written = if count == 0 {
            size_of::<u32>()
        } else {
            ARRAY_OFFSET + count * RECORD_SIZE
        };
        if inaccessible(output as usize, written, true).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        copy_module_rows(&modules[..count], output);
    }
    if bytes < total {
        STATUS_INFO_LENGTH_MISMATCH
    } else {
        STATUS_SUCCESS
    }
}

// Capture once so a length check and write use the same set of modules
// even when another guest thread changes the loader lists.
pub(super) fn capture_modules() -> Result<Vec<ProcessModule>, NTSTATUS> {
    let Some(loader) = crate::try_loader() else {
        return Err(STATUS_NOT_SUPPORTED);
    };
    let entries = loader.loaded_module_entries();
    if entries.is_empty() {
        return Err(STATUS_NOT_SUPPORTED);
    }
    // Take paths, sizes and bases directly from the guest loader. Following
    // mutable list links and string pointers here could cross image boundaries.
    let images: HashMap<_, _> = loader
        .loaded_modules()
        .into_iter()
        .map(|(base, size, path)| (base, (size, path)))
        .collect();
    let mut modules = Vec::with_capacity(entries.len());
    for (base, entry, count) in entries {
        let Some((size, path)) = images.get(&base) else {
            return Err(STATUS_UNSUCCESSFUL);
        };
        let Some(address) = entry.checked_add(offset_of!(teb::LdrEntry, flags)) else {
            return Err(STATUS_UNSUCCESSFUL);
        };
        let mut flags = [0; 4];
        if !safe_read(address as u64, &mut flags) {
            return Err(STATUS_UNSUCCESSFUL);
        }
        modules.push(ProcessModule::new(
            base,
            *size,
            u32::from_le_bytes(flags),
            modules.len() as u16,
            count,
            path,
        ));
    }
    Ok(modules)
}

pub unsafe extern "win64" fn LdrQueryProcessModuleInformation(
    output: *mut c_void,
    bytes: u32,
    required: *mut u32,
) -> NTSTATUS {
    let modules = match capture_modules() {
        Ok(modules) => modules,
        Err(status) => return status,
    };
    write_modules(&modules, output, bytes, required)
}

/// The PE readers use byte limits. The shared guest string reader takes
/// code units including the terminator and handles mixed page protections.
pub(crate) fn nul_terminated<const WIDTH: usize>(address: usize, limit: usize) -> Option<Vec<u8>> {
    if !matches!(WIDTH, 1 | 2) {
        return None;
    }
    crate::kernel32::memory::read_terminated_bytes::<WIDTH>(
        address,
        limit.min(DEFAULT_MAX_STR_LEN) / WIDTH,
    )
    .ok()
}

pub(super) struct GuestImage {
    pub(super) base: usize,
    pub(super) size: usize,
}

/// The loader rounds mappings up to a host page boundary. All PE reads
/// and results must stay within the narrower, declared SizeOfImage.
pub(super) struct PeHeaders {
    pub(super) image: GuestImage,
    directories: usize,
    count: u32,
}

impl PeHeaders {
    /// A valid image with no resource slot is an ordinary file for
    /// GetFileMUIInfo. Distinguish it from a malformed slot or payload.
    pub(super) fn directory(&self, index: u16) -> Result<Option<GuestImage>, NTSTATUS> {
        if u32::from(index) >= self.count {
            return Ok(None);
        }
        let slot = self
            .image
            .header_bytes::<8>(self.directories + usize::from(index) * 8)?;
        let rva = u32::from_le_bytes(slot[..4].try_into().unwrap()) as usize;
        if rva == 0 {
            return Ok(None);
        }
        let size = u32::from_le_bytes(slot[4..].try_into().unwrap()) as usize;
        let base = self
            .image
            .range(rva, size)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        Ok(Some(GuestImage { base, size }))
    }
}

impl GuestImage {
    pub(super) fn range(&self, offset: usize, bytes: usize) -> Option<usize> {
        if bytes == 0 || offset.checked_add(bytes)? > self.size {
            return None;
        }
        let start = self.base.checked_add(offset)?;
        start.checked_add(bytes)?;
        Some(start)
    }

    fn address(&self, rva: usize, bytes: usize) -> Option<usize> {
        if rva == 0 {
            return None;
        }
        self.range(rva, bytes)
    }

    fn header_bytes<const N: usize>(&self, offset: usize) -> Result<[u8; N], NTSTATUS> {
        let start = self.range(offset, N).ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        let mut data = [0; N];
        if inaccessible(start, N, false).is_none() && safe_read(start as u64, &mut data) {
            Ok(data)
        } else {
            Err(STATUS_ACCESS_VIOLATION)
        }
    }

    pub(super) fn headers(&self) -> Result<PeHeaders, NTSTATUS> {
        // Snapshot e_lfanew and each directory slot once. The unbounded
        // RtlImageDirectoryEntryToData interface cannot distinguish missing
        // data from malformed input or enforce a loader-supplied extent.
        let dos = self.header_bytes::<64>(0)?;
        let nt = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as usize;
        if &dos[..2] != b"MZ" || nt < 64 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let header = self.header_bytes::<84>(nt)?;
        let opt_size = u16::from_le_bytes([header[20], header[21]]) as usize;
        let table = match u16::from_le_bytes([header[24], header[25]]) {
            0x10b => 96,
            0x20b => 112,
            _ => return Err(STATUS_INVALID_IMAGE_FORMAT),
        };
        let size = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize;
        if &header[..4] != b"PE\0\0" || opt_size < table || size > self.size {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        let image = Self {
            base: self.base,
            size,
        };
        image
            .range(nt + 24, opt_size)
            .ok_or(STATUS_INVALID_IMAGE_FORMAT)?;
        let directories = nt + 24 + table;
        let count = u32::from_le_bytes(image.header_bytes(directories - 4)?);
        if count as usize > (opt_size - table) / 8 {
            return Err(STATUS_INVALID_IMAGE_FORMAT);
        }
        Ok(PeHeaders {
            image,
            directories,
            count,
        })
    }

    fn read<const N: usize>(&self, rva: usize) -> Option<[u8; N]> {
        let mut data = [0; N];
        let start = self.address(rva, N)?;
        (inaccessible(start, N, false).is_none() && safe_read(start as u64, &mut data))
            .then_some(data)
    }

    fn export(&self, directory: usize, length: usize, target: &[u8]) -> Option<usize> {
        if length < 40 || target.is_empty() {
            return None;
        }
        self.address(directory, length)?;
        let header = self.read::<40>(directory)?;
        let field = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap()) as usize;
        let functions = field(20);
        let names = field(24);
        let addresses = field(28);
        let name_rvas = field(32);
        let ordinals = field(36);
        self.address(addresses, functions.checked_mul(4)?)?;
        self.address(name_rvas, names.checked_mul(4)?)?;
        self.address(ordinals, names.checked_mul(2)?)?;

        let mut low = 0;
        let mut high = names;
        while low < high {
            let mid = low + (high - low) / 2;
            let rva = u32::from_le_bytes(self.read(name_rvas + mid * 4)?) as usize;
            let candidate = nul_terminated::<1>(self.address(rva, 1)?, self.size - rva)?;
            match candidate.as_slice().cmp(target) {
                Ordering::Less => low = mid + 1,
                Ordering::Greater => high = mid,
                Ordering::Equal => {
                    let index = u16::from_le_bytes(self.read(ordinals + mid * 2)?) as usize;
                    if index >= functions {
                        return None;
                    }
                    let result = u32::from_le_bytes(self.read(addresses + index * 4)?) as usize;
                    // Forwarders point into the export directory. The direct
                    // lookup must never load another DLL or return its target.
                    if (directory..directory + length).contains(&result) {
                        return None;
                    }
                    return self.address(result, 1);
                }
            }
        }
        None
    }
}

pub unsafe extern "win64" fn RtlFindExportedRoutineByName(
    module: HMODULE,
    name: LPCSTR,
) -> *mut c_void {
    let base = module as usize;
    if base == 0 || base & 3 != 0 || (name as usize) < 0x10000 {
        return null_mut();
    }
    let Some((size, _)) = crate::try_loader().and_then(|loader| loader.module_image_info(base))
    else {
        return null_mut();
    };
    let image = GuestImage {
        base,
        size: size as usize,
    };
    let Ok(headers) = image.headers() else {
        return null_mut();
    };
    let Ok(Some(directory)) = headers.directory(0) else {
        return null_mut();
    };
    let image = headers.image;
    let Some(target) = nul_terminated::<1>(name as usize, DEFAULT_MAX_STR_LEN) else {
        return null_mut();
    };
    image
        .export(directory.base - base, directory.size, &target)
        .map_or(null_mut(), |p| p as _)
}

unsafe fn image_function_table(
    image: &GuestImage,
    pc: usize,
    base: *mut u64,
    length: *mut u32,
) -> *const RuntimeFunction {
    let Ok(headers) = image.headers() else {
        return ptr::null();
    };
    if !pc
        .checked_sub(image.base)
        .is_some_and(|rva| rva < headers.image.size)
        || base.is_null()
        || length.is_null()
        || inaccessible(base as usize, size_of::<u64>(), true).is_some()
        || inaccessible(length as usize, size_of::<u32>(), true).is_some()
    {
        return ptr::null();
    }
    // The two results can be unaligned, but cannot share any bytes.
    if (base as usize) < length as usize + size_of::<u32>()
        && (length as usize) < base as usize + size_of::<u64>()
    {
        return ptr::null();
    }
    // Even a module without an exception directory publishes its image base.
    base.write_unaligned(image.base as u64);
    let Ok(Some(table)) = headers.directory(3) else {
        return ptr::null();
    };
    if inaccessible(table.base, table.size, false).is_some() {
        return ptr::null();
    }
    // Wine dlls/ntdll/tests/unwind.c compares this to the PE directory size
    // in bytes. RtlLookupFunctionEntry divides by sizeof(RUNTIME_FUNCTION).
    length.write_unaligned(table.size as u32);
    table.base as *const RuntimeFunction
}

pub unsafe extern "win64" fn RtlLookupFunctionTable(
    pc: u64,
    base: *mut u64,
    length: *mut u32,
) -> *const RuntimeFunction {
    // Only the static guest PE table is returned. Dynamic registrations
    // and callback resolution belong to RtlLookupFunctionEntry.
    let Some(loader) = crate::try_loader() else {
        return ptr::null();
    };
    let Some(module) = loader.module_from_address(pc as usize) else {
        return ptr::null();
    };
    let Some((size, _)) = loader.module_image_info(module) else {
        return ptr::null();
    };
    let image = GuestImage {
        base: module,
        size: size as usize,
    };
    image_function_table(&image, pc as usize, base, length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loader_info_exports_have_win64_signatures_and_addresses() {
        type P = *mut c_void;
        macro_rules! check {
            ($name:ident, ($($arg:ty),*), $ret:ty) => {{
                let entry: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
                assert_eq!(
                    crate::lookup("ntdll.dll", stringify!($name)),
                    Some(entry as *const ())
                );
            }};
        }
        check!(LdrDisableThreadCalloutsForDll, (HMODULE), NTSTATUS);
        check!(LdrEnumerateLoadedModules, (P, usize, P), NTSTATUS);
        check!(
            LdrQueryProcessModuleInformation,
            (P, u32, *mut u32),
            NTSTATUS
        );
        check!(RtlFindExportedRoutineByName, (HMODULE, LPCSTR), P);
        check!(
            RtlLookupFunctionTable,
            (u64, *mut u64, *mut u32),
            *const RuntimeFunction
        );
    }

    #[test]
    fn invalid_requests_do_not_need_a_loader_or_dispatcher() {
        unsafe {
            assert_eq!(
                LdrDisableThreadCalloutsForDll(null_mut()),
                STATUS_DLL_NOT_FOUND
            );
            assert_eq!(
                LdrDisableThreadCalloutsForDll(0x10001 as _),
                STATUS_DLL_NOT_FOUND
            );
            assert_eq!(
                LdrEnumerateLoadedModules(1 as _, 1, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LdrEnumerateLoadedModules(null_mut(), 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert!(RtlFindExportedRoutineByName(0x10001 as _, c"test".as_ptr().cast()).is_null());
            assert!(RtlFindExportedRoutineByName(0x10000 as _, 42 as _).is_null());
        }
    }

    #[test]
    fn module_information_fits_whole_entries_even_in_odd_buffers() {
        let entries = [
            ProcessModule::new(0x10000, 4096, 0x40000, 0, 0xffff, r"C:\bin\main.exe"),
            ProcessModule::new(0x20000, 8192, 4, 1, 2, r"C:\é\file.dll"),
        ];
        let total = (8 + 2 * 296) as u32;
        let mut bytes = [0x5au8; 602];
        let mut needed = [0x5au8; 6];
        unsafe {
            let p = bytes.as_mut_ptr().add(1);
            let n = needed.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                write_modules(&entries, 1 as _, total, n),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                write_modules(&entries, p.cast(), total, 1 as _),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                write_modules(&entries, null_mut(), 0, n),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(n.read_unaligned(), total);
            assert_eq!(needed[0], 0x5a);
            assert_eq!(needed[5], 0x5a);
            assert_eq!(
                write_modules(&entries, p.cast(), 3, n),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert!(bytes.iter().all(|&v| v == 0x5a));
            // Four bytes for the count alone would underestimate the ABI
            // header and overrun this buffer when copying the second entry.
            assert_eq!(
                write_modules(&entries, p.cast(), total - 4, n),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(n.read_unaligned(), total);
            assert_eq!(p.cast::<u32>().read_unaligned(), 1);
            assert!(bytes[305..].iter().all(|&v| v == 0x5a));
            assert_eq!(
                write_modules(&entries, p.cast(), total, null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 2);
            let first = p.add(8);
            assert_eq!(first.cast::<usize>().read_unaligned(), 0);
            assert_eq!(first.add(8).cast::<usize>().read_unaligned(), 0x10000);
            assert_eq!(first.add(16).cast::<usize>().read_unaligned(), 0x10000);
            assert_eq!(first.add(28).cast::<u32>().read_unaligned(), 0x40000);
            assert_eq!(first.add(36).cast::<u16>().read_unaligned(), 0xffff);
            let second = first.add(296);
            assert_eq!(second.add(24).cast::<u32>().read_unaligned(), 8192);
            assert_eq!(second.add(32).cast::<u16>().read_unaligned(), 1);
            assert_eq!(second.add(36).cast::<u16>().read_unaligned(), 2);
            let offset = second.add(38).cast::<u16>().read_unaligned() as usize;
            assert_eq!(offset, "C:\\é\\".len());
            assert_eq!(
                second.add(40 + offset).cast::<[u8; 9]>().read_unaligned(),
                *b"file.dll\0"
            );
            assert_eq!(bytes[0], 0x5a);
            assert_eq!(bytes[601], 0x5a);
        }
        let long_path = format!("{}é.dll", "x".repeat(254));
        let entry = ProcessModule::new(1, 2, 3, 4, 5, &long_path);
        assert_eq!(entry.name[253], b'x');
        assert_eq!(&entry.name[254..], &[0, 0]);
    }

    #[test]
    fn callbacks_get_entry_addresses_skip_unloaded_images_and_control_stop() {
        unsafe fn dispatch(
            addr: u64,
            entry: u64,
            context: u64,
            stop: u64,
            d: u64,
            e: u64,
            f: u64,
            g: u64,
            h: u64,
        ) -> u64 {
            assert_eq!(addr, 0x10000);
            assert_eq!([d, e, f, g, h], [0; 5]);
            assert_eq!((stop as *const u8).read_unaligned(), 0);
            let count = context as *mut u64;
            let i = count.read_unaligned() as usize;
            count.write_unaligned(i as u64 + 1);
            count.add(1 + i).write_unaligned(entry);
            if i == 1 {
                (stop as *mut u8).write_unaligned(2);
            }
            1 // Only the output BOOLEAN should affect enumeration.
        }
        let _dispatcher = crate::tests::install_test_guest_dispatcher(Some(dispatch));
        let entries = [(1, 101, 1), (2, 102, 1), (3, 103, 1), (4, 104, 1)];
        let mut output = [0u64; 5];
        let state = output.as_mut_ptr();
        unsafe {
            enumerate(
                &entries,
                |base| base != 2 || state.read_unaligned() == 0,
                0x10000,
                state.cast(),
            );
        }
        assert_eq!(output, [2, 101, 103, 0, 0]);
    }

    #[test]
    fn guest_names_stop_at_the_byte_limit_across_page_fragments() {
        let mut data = [0xccu8; 4100];
        let start = data.as_mut_ptr() as usize;
        let at = 4095 - (start & 4095);
        data[at..at + 4].copy_from_slice(&[0, 1, 0, 0]);
        assert_eq!(nul_terminated::<2>(start + at, 4), Some(vec![0, 1]));
        assert_eq!(nul_terminated::<2>(start + at, 3), None);
        assert_eq!(nul_terminated::<2>(usize::MAX, 2), None);
        assert_eq!(nul_terminated::<2>(start + at, 1), None);
        assert_eq!(nul_terminated::<0>(start + at, 4), None);
        assert_eq!(nul_terminated::<4>(start + at, 4), None);
        assert_eq!(nul_terminated::<1>(start + at, 1), Some(Vec::new()));
        assert_eq!(nul_terminated::<1>(start + at + 1, 2), Some(vec![1]));
        assert_eq!(nul_terminated::<1>(start + at + 1, 1), None);
    }

    #[test]
    fn directory_reader_checks_the_nt_header_against_the_loader_mapping() {
        let mut image = [0u32; 256];
        let base = image.as_mut_ptr().cast::<u8>();
        unsafe {
            base.cast::<u16>().write_unaligned(0x5a4d);
            base.add(0x3c).cast::<u32>().write_unaligned(0x80);
            let nt = base.add(0x80);
            nt.cast::<u32>().write_unaligned(0x4550);
            nt.add(20).cast::<u16>().write_unaligned(0xf0);
            let optional = nt.add(24);
            optional.cast::<u16>().write_unaligned(0x20b);
            optional.add(56).cast::<u32>().write_unaligned(0x380);
            optional.add(108).cast::<u32>().write_unaligned(1);
            optional.add(112).cast::<u32>().write_unaligned(0x40);
            optional.add(116).cast::<u32>().write_unaligned(0x28);
            // The backing bytes exist, but a shorter image cannot consult
            // these NT headers even though the resulting RVA is in bounds.
            let short = GuestImage {
                base: base as usize,
                size: 0x80,
            };
            assert!(short.headers().is_err());
            let full = GuestImage {
                base: base as usize,
                size: 0x400,
            };
            let headers = full.headers().unwrap();
            assert_eq!(headers.image.size, 0x380);
            let directory = headers.directory(0).unwrap().unwrap();
            assert_eq!(
                (directory.base, directory.size),
                (base as usize + 0x40, 0x28)
            );
            assert!(headers.directory(1).unwrap().is_none());
            optional.add(112).cast::<u32>().write_unaligned(0x370);
            assert!(headers.directory(0).is_err());
            optional.add(56).cast::<u32>().write_unaligned(0x401);
            assert!(full.headers().is_err());
        }
    }

    #[test]
    fn static_function_table_returns_bytes_and_no_dynamic_fallback() {
        let mut storage = [0u32; 256];
        let mut raw = [0xabu8; 14];
        unsafe {
            let image = GuestImage {
                base: storage.as_mut_ptr() as usize,
                size: 0x400,
            };
            let base = raw.as_mut_ptr().add(1).cast::<u64>();
            let size = raw.as_mut_ptr().add(9).cast::<u32>();
            assert!(RtlLookupFunctionTable(0, base, size).is_null());
            assert!(image_function_table(&image, image.base + 0x400, base, size).is_null());
            assert_eq!(raw, [0xab; 14]);

            let pc = image.base + 0x100;
            let start = image.base as *mut u8;
            start.cast::<u16>().write_unaligned(0x5a4d);
            start.add(0x3c).cast::<u32>().write_unaligned(0x80);
            let nt = start.add(0x80);
            nt.cast::<u32>().write_unaligned(0x4550);
            nt.add(20).cast::<u16>().write_unaligned(0xf0);
            let optional = nt.add(24);
            optional.cast::<u16>().write_unaligned(0x20b);
            optional.add(56).cast::<u32>().write_unaligned(0x380);
            optional.add(108).cast::<u32>().write_unaligned(4);
            assert!(image_function_table(&image, pc, base, base.byte_add(7).cast()).is_null());
            assert_eq!(raw, [0xab; 14]);
            assert!(image_function_table(&image, pc, base, size).is_null());
            assert_eq!(base.read_unaligned(), image.base as u64);
            assert_eq!(size.read_unaligned(), 0xabab_abab);

            let entry = optional.add(112 + 3 * 8);
            entry.cast::<u32>().write_unaligned(0x370);
            entry.add(4).cast::<u32>().write_unaligned(24);
            assert!(image_function_table(&image, pc, base, size).is_null());
            assert_eq!(size.read_unaligned(), 0xabab_abab);
            entry.cast::<u32>().write_unaligned(0x201);
            assert_eq!(
                image_function_table(&image, pc, base, size) as usize,
                image.base + 0x201
            );
            assert_eq!(size.read_unaligned(), 24);
            base.write_unaligned(42);
            assert!(image_function_table(&image, image.base + 0x380, base, size).is_null());
            assert_eq!(base.read_unaligned(), 42);
            assert_eq!((raw[0], raw[13]), (0xab, 0xab));
        }
    }

    #[test]
    fn direct_exports_use_name_ordinals_and_reject_forwarders_and_bad_rvas() {
        fn put(data: &mut [u8], offset: usize, value: u32) {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut storage = [0u8; 513];
        let data = &mut storage[1..];
        let image = GuestImage {
            base: data.as_mut_ptr() as usize,
            size: data.len(),
        };
        let base = image.base;
        let dir = 0x41;
        let length = 0xa0;
        for (i, value) in [3, 3, 0x73, 0x89, 0x99].into_iter().enumerate() {
            put(data, dir + 20 + 4 * i, value);
        }
        for (i, value) in [0xd1, 0xe1, 0x1ff].into_iter().enumerate() {
            put(data, 0x73 + 4 * i, value);
        }
        for (i, value) in [0xb1, 0xb8, 0xc2].into_iter().enumerate() {
            put(data, 0x89 + 4 * i, value);
        }
        data[0x99..0x9f].copy_from_slice(&[2, 0, 0, 0, 1, 0]);
        data[0xb1..0xb7].copy_from_slice(b"Alpha\0");
        data[0xb8..0xbe].copy_from_slice(b"Bravo\0");
        data[0xc2..0xc7].copy_from_slice(b"Zulu\0");
        data[0xd1..0xd9].copy_from_slice(b"mod.foo\0");
        let find = |name: &[u8]| image.export(dir, length, name);
        assert_eq!(find(b"Alpha"), Some(base + 0x1ff));
        assert_eq!(find(b"Zulu"), Some(base + dir + length));
        assert_eq!(find(b"Bravo"), None);
        assert_eq!(find(b"alpha"), None);
        assert_eq!(find(b"Zul"), None);
        assert_eq!(image.export(dir, 39, b"Alpha"), None);
        assert_eq!(image.export(dir, data.len(), b"Alpha"), None);
        for rva in [0, 0x41, 0xe0, 0x200, u32::MAX] {
            put(data, 0x73, rva);
            assert_eq!(find(b"Bravo"), None);
        }
        data[0x99] = 3;
        assert_eq!(find(b"Alpha"), None);
        put(data, 0x89 + 8, 0x1fc);
        data[0x1fc..].copy_from_slice(b"Zulu");
        assert_eq!(find(b"Zulu"), None);
        put(data, dir + 24, u32::MAX);
        assert_eq!(find(b"Bravo"), None);
        assert_eq!(nul_terminated::<1>(0, 10), None);
    }
}
