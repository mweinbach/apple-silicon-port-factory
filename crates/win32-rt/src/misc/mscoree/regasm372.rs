//! Narrow, identity-pinned COM registration for loaded Win64 managed modules
//! (`EEDllRegisterServer`, `EEDllUnregisterServer`).
//!
//! Verified against retail x64 PEs, PDBs, and Microsoft .NET Reference Source:
//! - `mscoree.dll` (`EEDllRegisterServer` RVA `0x1c850`, `EEDllUnregisterServer`
//!   RVA `0x1c940`) and `mscoreei.dll` (RVAs `0x29810`/`0x29890`) bind the
//!   process CLR shim before forwarding `HMODULE` to the runtime export.
//! - `mscorwks.dll` (`EEDllRegisterServer` RVA `0x7a3cd0`, `EEDllUnregisterServer`
//!   RVA `0x7a38f0`) and `clr.dll` (RVAs `0x3e4e00`/`0x3e50f0`) enter
//!   `InvokeRegServicesMethod` (`mscorwks` RVA `0x7835f0`), call
//!   `AppDomain::LoadExplicitAssembly(hModule, 1)` (`mscorwks` RVA `0x783510`),
//!   and invoke `System.Runtime.InteropServices.RegistrationServices`
//!   `RegisterAssembly(asm, AssemblyRegistrationFlags.None)` (`flags = 0`, so no
//!   `CodeBase` value is written) or `UnregisterAssembly(asm)`.
//! - Registry layout matches Microsoft Reference Source
//!   `mscorlib/system/runtime/interopservices/registrationservices.cs`
//!   (`RegisterManagedType` lines 409-492, `UnregisterManagedType` lines 600-787,
//!   `EnsureManagedCategoryExists` lines 943-991, `TypeRequiresRegistrationHelper`
//!   lines 348-365) and `marshal.cs` (`GenerateProgIdForType` lines 2342-2378):
//!   - `HKCR\<ProgId>` `"" = <FullName>`, `HKCR\<ProgId>\CLSID` `"" = {<CLSID>}`
//!     (omitted when `[ProgId("")]` or `[ProgId(null)]` suppresses ProgId)
//!   - `HKCR\CLSID\{<CLSID>}` `"" = <FullName>`
//!   - `HKCR\CLSID\{<CLSID>}\InprocServer32`: `"" = "mscoree.dll"`,
//!     `"ThreadingModel" = "Both"`, `"Class" = <FullName>`,
//!     `"Assembly" = <AssemblyFullName>`, `"RuntimeVersion" = <ImageRuntimeVersion>`
//!   - `HKCR\CLSID\{<CLSID>}\InprocServer32\<AssemblyVersion>`:
//!     `"Class"`, `"Assembly"`, `"RuntimeVersion"`
//!   - `HKCR\CLSID\{<CLSID>}\ProgId` `"" = <ProgId>` (when ProgId is non-empty)
//!   - `HKCR\CLSID\{<CLSID>}\Implemented Categories\{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}`
//!   - `HKCR\Component Categories\{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}` `"0" = ".NET Category"`
//!
//! Safety boundaries:
//! - Accepts only a live, non-builtin, Win64 PE32+ guest module backed by a
//!   regular file whose `(dev, ino)` matches `LoaderOps::mapped_image_identity`
//!   and whose on-disk `IMAGE_COR20_HEADER` and BSJB metadata match the mapped
//!   image byte-for-byte. No file-based fallback for unknown modules.
//! - Supports only concrete, top-level, public, COM-visible classes extending
//!   `System.Object` with a public parameterless `.ctor()` and an explicit valid
//!   `[GuidAttribute]`. Rejects `[ComRegisterFunction]` / `[ComUnregisterFunction]`,
//!   missing `[GuidAttribute]`, value types/enums, `[ComImport]`, nested COM
//!   classes, non-`System.Object` bases, PIAs, and multi-file assemblies.
//! - Writes only to the process-local guest `HKEY_CLASSES_ROOT` (respecting
//!   `RegOverridePredefKey`). Pre-flight validation rejects collisions and
//!   foreign/tampered registrations before any write, and one registry lock protects the
//!   access checks, key ownership, and publication of the complete tree.

use crate::advapi32::registration::{self, Key, Owner};
use crate::com::Guid;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use crate::misc::bcrypt::Digest;
use crate::misc::clr::metadata::{parse_metadata_streams, read_compressed_uint, table};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HMODULE, HRESULT, S_OK};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const COR_E_BADIMAGEFORMAT: HRESULT = 0x8007_000Bu32 as i32;
const COR_E_INVALIDOPERATION: HRESULT = 0x8013_1509u32 as i32;
const COR_E_NOTSUPPORTED: HRESULT = 0x8013_1515u32 as i32;
const COR_E_FILELOAD: HRESULT = 0x8013_1621u32 as i32;

const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLASSES_PER_ASSEMBLY: usize = 4096;

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
const IMAGE_NT_OPTIONAL_HDR64_MAGIC: u16 = 0x020B;
const IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR: usize = 14;

// Microsoft Reference Source RegistrationServices.cs lines 79-88.
const MANAGED_CATEGORY_GUID: &str = "{62C8FE65-4EBB-45e7-B440-6E39B2CDBF29}";
const MANAGED_CATEGORY_DESCRIPTION: &str = ".NET Category";
const THREADING_MODEL_BOTH: &str = "Both";
const MSCOREE_FILE_NAME: &str = "mscoree.dll";
const COMPONENT_CATEGORIES_KEY: &str = "Component Categories";
const IMPLEMENTED_CATEGORIES_KEY: &str = "Implemented Categories";
const CLSID_ROOT_KEY: &str = "CLSID";

type Hr<T> = Result<T, HRESULT>;

fn win32_to_hr(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

// ---------------------------------------------------------------------------
// Module identity & planned class entries
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ModuleIdentity {
    file_id: (u64, u64),
    mvid: [u8; 16],
    metadata_sha256: [u8; 32],
    assembly_full_name: String,
    assembly_version: String,
    runtime_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClassEntry {
    clsid: String,           // "{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}" uppercase
    class_name: String,      // Type.FullName
    prog_id: Option<String>, // None when [ProgId("")] / [ProgId(null)]
}

#[derive(Clone, Debug)]
struct AssemblyPlan {
    identity: ModuleIdentity,
    classes: Vec<ClassEntry>,
}

// ---------------------------------------------------------------------------
// Loaded Win64 guest module verification (mapped image + backing file)
// ---------------------------------------------------------------------------

struct LoadedModuleGuard(&'static dyn crate::LoaderOps, usize);

impl Drop for LoadedModuleGuard {
    fn drop(&mut self) {
        self.0.free_library(self.1);
    }
}

struct Cor20Meta {
    metadata_rva: u32,
    metadata_size: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PeSection {
    rva: u32,
    virtual_size: u32,
    raw_offset: u32,
    raw_size: u32,
}

fn rd_u16_le(buf: &[u8], off: usize) -> Hr<u16> {
    let bytes = buf.get(off..off + 2).ok_or(COR_E_BADIMAGEFORMAT)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn rd_u32_le(buf: &[u8], off: usize) -> Hr<u32> {
    let bytes = buf.get(off..off + 4).ok_or(COR_E_BADIMAGEFORMAT)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn rd_u64_le(buf: &[u8], off: usize) -> Hr<u64> {
    let bytes = buf.get(off..off + 8).ok_or(COR_E_BADIMAGEFORMAT)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn parse_cor20_header(buf: &[u8], cli_dir_size: u32) -> Hr<Cor20Meta> {
    if buf.len() < 72 {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let cb = rd_u32_le(buf, 0)?;
    if cb < 72 || cb > cli_dir_size {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let metadata_rva = rd_u32_le(buf, 8)?;
    let metadata_size = rd_u32_le(buf, 12)?;
    if metadata_rva == 0 || metadata_size < 16 || (metadata_size as usize) > MAX_METADATA_BYTES {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    Ok(Cor20Meta {
        metadata_rva,
        metadata_size,
    })
}

#[derive(PartialEq, Eq)]
struct ParsedPe64Headers {
    size_of_headers: u32,
    size_of_image: u32,
    cli_rva: u32,
    cli_size: u32,
    sections: Vec<PeSection>,
}

fn parse_pe64_headers(headers: &[u8]) -> Hr<ParsedPe64Headers> {
    if headers.len() < 0x40 || &headers[0..2] != b"MZ" {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let pe_off = rd_u32_le(headers, 0x3C)? as usize;
    if headers.get(pe_off..pe_off + 4) != Some(b"PE\0\0") {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let coff_off = pe_off.checked_add(4).ok_or(COR_E_BADIMAGEFORMAT)?;
    let machine = rd_u16_le(headers, coff_off)?;
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let num_sections = rd_u16_le(headers, coff_off + 2)? as usize;
    let opt_size = rd_u16_le(headers, coff_off + 16)? as usize;
    let characteristics = rd_u16_le(headers, coff_off + 18)?;
    if (characteristics & IMAGE_FILE_EXECUTABLE_IMAGE) == 0 {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let opt_off = coff_off.checked_add(20).ok_or(COR_E_BADIMAGEFORMAT)?;
    let opt_end = opt_off.checked_add(opt_size).ok_or(COR_E_BADIMAGEFORMAT)?;
    if opt_size < 112 + (IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR + 1) * 8 || opt_end > headers.len() {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let magic = rd_u16_le(headers, opt_off)?;
    if magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let size_of_image = rd_u32_le(headers, opt_off + 56)?;
    let size_of_headers = rd_u32_le(headers, opt_off + 60)?;
    let num_rva = rd_u32_le(headers, opt_off + 108)? as usize;
    if num_rva <= IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let cli_dd_off = opt_off + 112 + IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR * 8;
    let cli_rva = rd_u32_le(headers, cli_dd_off)?;
    let cli_size = rd_u32_le(headers, cli_dd_off + 4)?;
    if cli_rva == 0 || cli_size < 72 {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let sec_end = opt_end
        .checked_add(num_sections.checked_mul(40).ok_or(COR_E_BADIMAGEFORMAT)?)
        .ok_or(COR_E_BADIMAGEFORMAT)?;
    if sec_end > headers.len()
        || sec_end > size_of_headers as usize
        || size_of_headers > size_of_image
    {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let so = opt_end + i * 40;
        sections.push(PeSection {
            virtual_size: rd_u32_le(headers, so + 8)?,
            rva: rd_u32_le(headers, so + 12)?,
            raw_size: rd_u32_le(headers, so + 16)?,
            raw_offset: rd_u32_le(headers, so + 20)?,
        });
    }
    Ok(ParsedPe64Headers {
        size_of_headers,
        size_of_image,
        cli_rva,
        cli_size,
        sections,
    })
}

fn rva_span_in_section(sections: &[PeSection], rva: u32, len: usize) -> Hr<&PeSection> {
    let end = (rva as usize)
        .checked_add(len)
        .ok_or(COR_E_BADIMAGEFORMAT)?;
    for sec in sections {
        let span = sec.raw_size.max(sec.virtual_size) as usize;
        let sec_start = sec.rva as usize;
        let sec_end = sec_start.checked_add(span).ok_or(COR_E_BADIMAGEFORMAT)?;
        if (rva as usize) >= sec_start && end <= sec_end {
            return Ok(sec);
        }
    }
    Err(COR_E_BADIMAGEFORMAT)
}

unsafe fn read_mapped_range(base: usize, image_size: usize, rva: usize, len: usize) -> Hr<Vec<u8>> {
    let end = rva.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)?;
    if end > image_size {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let addr = base.checked_add(rva).ok_or(COR_E_BADIMAGEFORMAT)?;
    if !guest_io_accessible(addr, len, false) {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let mut buf = vec![0u8; len];
    read_guest_io_bytes(addr as *const u8, &mut buf).map_err(|_| COR_E_BADIMAGEFORMAT)?;
    Ok(buf)
}

unsafe fn verified_clr_metadata(base: usize, image_size: usize, file: &[u8]) -> Hr<Vec<u8>> {
    let pe = parse_pe64_headers(file)?;
    let size_of_headers = pe.size_of_headers as usize;
    if !(64..=1024 * 1024).contains(&size_of_headers) {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let headers = read_mapped_range(base, image_size, 0, size_of_headers)?;
    // Compare the section layout and COM descriptor, not loader-adjusted
    // fields such as ImageBase. The backing file bounds both mapped reads.
    if parse_pe64_headers(&headers)? != pe || (pe.size_of_image as usize) > image_size {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    rva_span_in_section(&pe.sections, pe.cli_rva, 72)?;
    let cor_bytes = read_mapped_range(base, image_size, pe.cli_rva as usize, 72)?;
    if cor_bytes != file_slice_at_rva(file, &pe, pe.cli_rva, 72)? {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let cor20 = parse_cor20_header(&cor_bytes, pe.cli_size)?;
    rva_span_in_section(
        &pe.sections,
        cor20.metadata_rva,
        cor20.metadata_size as usize,
    )?;
    let md = read_mapped_range(
        base,
        image_size,
        cor20.metadata_rva as usize,
        cor20.metadata_size as usize,
    )?;
    if md != file_slice_at_rva(file, &pe, cor20.metadata_rva, md.len())? {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    Ok(md)
}

fn file_slice_at_rva<'a>(
    file: &'a [u8],
    pe: &ParsedPe64Headers,
    rva: u32,
    len: usize,
) -> Hr<&'a [u8]> {
    let rva_usize = rva as usize;
    if rva_usize.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)? <= pe.size_of_headers as usize {
        return file
            .get(rva_usize..rva_usize + len)
            .ok_or(COR_E_BADIMAGEFORMAT);
    }
    let sec = rva_span_in_section(&pe.sections, rva, len)?;
    let delta = (rva - sec.rva) as usize;
    let end_in_sec = delta.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)?;
    if end_in_sec > sec.raw_size as usize {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let off = (sec.raw_offset as usize)
        .checked_add(delta)
        .ok_or(COR_E_BADIMAGEFORMAT)?;
    let end = off.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)?;
    file.get(off..end).ok_or(COR_E_BADIMAGEFORMAT)
}

unsafe fn load_verified_module_metadata(
    hmod: HMODULE,
) -> Hr<(LoadedModuleGuard, (u64, u64), Vec<u8>)> {
    let base = hmod as usize;
    // Reject NULL and tagged datafile/image-resource handles (LOAD_LIBRARY_AS_DATAFILE*).
    if base == 0 || (base & 3) != 0 {
        return Err(E_HANDLE);
    }
    let Some(loader) = crate::try_loader() else {
        return Err(E_HANDLE);
    };
    if !loader.add_ref_module(base, false) {
        return Err(E_HANDLE);
    }
    let module_guard = LoadedModuleGuard(loader, base);
    if !loader.is_module_live(base) || loader.is_builtin_module(base) {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let Some((image_size, _entry)) = loader.module_image_info(base) else {
        return Err(E_HANDLE);
    };
    let Some(win_path) = loader.module_path(Some(base)) else {
        return Err(E_HANDLE);
    };
    let Some(expected_file_id) = loader.mapped_image_identity(base) else {
        return Err(COR_E_BADIMAGEFORMAT);
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return Err(COR_E_FILELOAD);
    };
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&host_path)
        .map_err(|_| COR_E_FILELOAD)?;
    let meta = file.metadata().map_err(|_| COR_E_FILELOAD)?;
    if !meta.is_file() {
        return Err(COR_E_FILELOAD);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != expected_file_id {
            return Err(COR_E_FILELOAD);
        }
    }
    let file_len = usize::try_from(meta.len()).map_err(|_| COR_E_BADIMAGEFORMAT)?;
    if file_len == 0 || file_len > MAX_IMAGE_BYTES {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let mut file_bytes = Vec::new();
    file_bytes
        .try_reserve_exact(file_len)
        .map_err(|_| E_OUTOFMEMORY)?;
    file_bytes.resize(file_len, 0);
    file.read_exact(&mut file_bytes)
        .map_err(|_| COR_E_FILELOAD)?;

    let mapped_md = verified_clr_metadata(base, image_size as usize, &file_bytes)?;
    Ok((module_guard, expected_file_id, mapped_md))
}

// ---------------------------------------------------------------------------
// ECMA-335 metadata & CustomAttribute validation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct TableSizes {
    counts: [u32; 64],
    str_wide: bool,
    guid_wide: bool,
    blob_wide: bool,
}

impl TableSizes {
    fn str_sz(&self) -> usize {
        if self.str_wide {
            4
        } else {
            2
        }
    }
    fn guid_sz(&self) -> usize {
        if self.guid_wide {
            4
        } else {
            2
        }
    }
    fn blob_sz(&self) -> usize {
        if self.blob_wide {
            4
        } else {
            2
        }
    }
    fn tbl_wide(&self, t: u8) -> bool {
        self.counts.get(t as usize).copied().unwrap_or(0) >= 65536
    }
    fn tbl_sz(&self, t: u8) -> usize {
        if self.tbl_wide(t) {
            4
        } else {
            2
        }
    }
    fn coded_wide(&self, tag_bits: u32, tables: &[u8]) -> bool {
        let limit = 1u32 << (16 - tag_bits);
        tables
            .iter()
            .any(|&t| t != 0xFF && self.counts.get(t as usize).copied().unwrap_or(0) >= limit)
    }
    fn coded_sz(&self, tag_bits: u32, tables: &[u8]) -> usize {
        if self.coded_wide(tag_bits, tables) {
            4
        } else {
            2
        }
    }
}

fn rd_idx(buf: &[u8], cur: &mut usize, wide: bool) -> Hr<u32> {
    if wide {
        let v = rd_u32_le(buf, *cur)?;
        *cur += 4;
        Ok(v)
    } else {
        let v = rd_u16_le(buf, *cur)? as u32;
        *cur += 2;
        Ok(v)
    }
}

fn decode_coded(raw: u32, tag_bits: u32, tables: &[u8]) -> Hr<u32> {
    if raw == 0 {
        return Ok(0);
    }
    let tag = (raw & ((1u32 << tag_bits) - 1)) as usize;
    let rid = raw >> tag_bits;
    if rid == 0 {
        return Ok(0);
    }
    match tables.get(tag).copied() {
        Some(t) if t != 0xFF => Ok(((t as u32) << 24) | rid),
        _ => Err(COR_E_BADIMAGEFORMAT),
    }
}

const CODED_TYPE_DEF_OR_REF: &[u8] = &[table::TYPE_DEF, table::TYPE_REF, table::TYPE_SPEC];
const CODED_HAS_CONSTANT: &[u8] = &[table::FIELD, table::PARAM, table::PROPERTY];
const CODED_HAS_CUSTOM_ATTR: &[u8] = &[
    table::METHOD_DEF,
    table::FIELD,
    table::TYPE_REF,
    table::TYPE_DEF,
    table::PARAM,
    table::INTERFACE_IMPL,
    table::MEMBER_REF,
    table::MODULE,
    table::DECL_SECURITY,
    table::PROPERTY,
    table::EVENT,
    table::STAND_ALONE_SIG,
    table::MODULE_REF,
    table::TYPE_SPEC,
    table::ASSEMBLY,
    table::ASSEMBLY_REF,
    table::FILE,
    table::EXPORTED_TYPE,
    table::MANIFEST_RESOURCE,
    table::GENERIC_PARAM,
    table::GENERIC_PARAM_CONSTRAINT,
    table::METHOD_SPEC,
];
const CODED_HAS_FIELD_MARSHAL: &[u8] = &[table::FIELD, table::PARAM];
const CODED_HAS_DECL_SECURITY: &[u8] = &[table::TYPE_DEF, table::METHOD_DEF, table::ASSEMBLY];
const CODED_MEMBER_REF_PARENT: &[u8] = &[
    table::TYPE_DEF,
    table::TYPE_REF,
    table::MODULE_REF,
    table::METHOD_DEF,
    table::TYPE_SPEC,
];
const CODED_HAS_SEMANTICS: &[u8] = &[table::EVENT, table::PROPERTY];
const CODED_METHOD_DEF_OR_REF: &[u8] = &[table::METHOD_DEF, table::MEMBER_REF];
const CODED_MEMBER_FORWARDED: &[u8] = &[table::FIELD, table::METHOD_DEF];
const CODED_IMPLEMENTATION: &[u8] = &[table::FILE, table::ASSEMBLY_REF, table::EXPORTED_TYPE];
const CODED_CUSTOM_ATTR_TYPE: &[u8] = &[0xFF, 0xFF, table::METHOD_DEF, table::MEMBER_REF, 0xFF];
const CODED_RESOLUTION_SCOPE: &[u8] = &[
    table::MODULE,
    table::MODULE_REF,
    table::ASSEMBLY_REF,
    table::TYPE_REF,
];
const CODED_TYPE_OR_METHOD_DEF: &[u8] = &[table::TYPE_DEF, table::METHOD_DEF];

struct MdModule {
    mvid: u32,
}

struct MdTypeRef {
    resolution_scope: u32,
    name: u32,
    namespace: u32,
}

struct MdTypeDef {
    flags: u32,
    name: u32,
    namespace: u32,
    extends: u32,
    method_list: u32,
}

struct MdMethodDef {
    flags: u16,
    name: u32,
    signature: u32,
}

struct MdMemberRef {
    class: u32,
    name: u32,
}

struct MdCustomAttr {
    parent: u32,
    ctor: u32,
    value: u32,
}

struct MdAssembly {
    version: [u16; 4],
    public_key: u32,
    name: u32,
    culture: u32,
}

struct MdAssemblyRef {
    name: u32,
}

struct ParsedMetadata {
    version_string: String,
    strings_heap: Vec<u8>,
    guid_heap: Vec<u8>,
    blob_heap: Vec<u8>,
    modules: Vec<MdModule>,
    type_refs: Vec<MdTypeRef>,
    type_defs: Vec<MdTypeDef>,
    method_defs: Vec<MdMethodDef>,
    member_refs: Vec<MdMemberRef>,
    custom_attrs: Vec<MdCustomAttr>,
    assemblies: Vec<MdAssembly>,
    assembly_refs: Vec<MdAssemblyRef>,
    generic_param_owners: BTreeSet<u32>,
    has_files: bool,
    has_exported_types: bool,
}

impl ParsedMetadata {
    fn parse(md_bytes: &[u8]) -> Hr<Self> {
        let streams = parse_metadata_streams(md_bytes).map_err(|_| COR_E_BADIMAGEFORMAT)?;
        let t = &streams.tables_stream;
        if t.len() < 24 {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        let heap_sizes = *t.get(6).ok_or(COR_E_BADIMAGEFORMAT)?;
        let valid = rd_u64_le(t, 8)?;
        let mut cur = 24usize;
        let mut counts = [0u32; 64];
        for (i, c) in counts.iter_mut().enumerate() {
            if (valid & (1u64 << i)) != 0 {
                *c = rd_u32_le(t, cur)?;
                cur += 4;
            }
        }
        if (heap_sizes & 0x40) != 0 {
            cur = cur.checked_add(4).ok_or(COR_E_BADIMAGEFORMAT)?;
        }
        if cur > t.len() || counts.iter().map(|&n| n as u64).sum::<u64>() > 262_144 {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        // Reject uncompressed pointer indirection tables so TypeDef.method_list
        // ranges map directly onto MethodDef rows.
        for ptr_tbl in [
            table::FIELD_PTR,
            table::METHOD_PTR,
            table::PARAM_PTR,
            table::EVENT_PTR,
            table::PROPERTY_PTR,
        ] {
            if counts[ptr_tbl as usize] != 0 {
                return Err(COR_E_NOTSUPPORTED);
            }
        }

        let sz = TableSizes {
            counts,
            str_wide: (heap_sizes & 0x01) != 0,
            guid_wide: (heap_sizes & 0x02) != 0,
            blob_wide: (heap_sizes & 0x04) != 0,
        };

        let mut parsed = ParsedMetadata {
            version_string: streams.version_string,
            strings_heap: streams.strings_heap,
            guid_heap: streams.guid_heap,
            blob_heap: streams.blob_heap,
            modules: Vec::new(),
            type_refs: Vec::new(),
            type_defs: Vec::new(),
            method_defs: Vec::new(),
            member_refs: Vec::new(),
            custom_attrs: Vec::new(),
            assemblies: Vec::new(),
            assembly_refs: Vec::new(),
            generic_param_owners: BTreeSet::new(),
            has_files: counts[table::FILE as usize] != 0,
            has_exported_types: counts[table::EXPORTED_TYPE as usize] != 0,
        };

        let skip_rows = |cur: &mut usize, n: usize, row_sz: usize| -> Hr<()> {
            let bytes = n.checked_mul(row_sz).ok_or(COR_E_BADIMAGEFORMAT)?;
            *cur = cur.checked_add(bytes).ok_or(COR_E_BADIMAGEFORMAT)?;
            if *cur > t.len() {
                return Err(COR_E_BADIMAGEFORMAT);
            }
            Ok(())
        };

        for tid in 0u8..64u8 {
            let n = counts[tid as usize] as usize;
            if n == 0 {
                continue;
            }
            match tid {
                table::MODULE => {
                    for _ in 0..n {
                        cur = cur.checked_add(2).ok_or(COR_E_BADIMAGEFORMAT)?;
                        let _name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let mvid = rd_idx(t, &mut cur, sz.guid_wide)?;
                        cur = cur
                            .checked_add(sz.guid_sz() * 2)
                            .ok_or(COR_E_BADIMAGEFORMAT)?;
                        parsed.modules.push(MdModule { mvid });
                    }
                }
                table::TYPE_REF => {
                    let rs_wide = sz.coded_wide(2, CODED_RESOLUTION_SCOPE);
                    for _ in 0..n {
                        let resolution_scope =
                            decode_coded(rd_idx(t, &mut cur, rs_wide)?, 2, CODED_RESOLUTION_SCOPE)?;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let namespace = rd_idx(t, &mut cur, sz.str_wide)?;
                        parsed.type_refs.push(MdTypeRef {
                            resolution_scope,
                            name,
                            namespace,
                        });
                    }
                }
                table::TYPE_DEF => {
                    let ext_wide = sz.coded_wide(2, CODED_TYPE_DEF_OR_REF);
                    let f_wide = sz.tbl_wide(table::FIELD);
                    let m_wide = sz.tbl_wide(table::METHOD_DEF);
                    for _ in 0..n {
                        let flags = rd_u32_le(t, cur)?;
                        cur += 4;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let namespace = rd_idx(t, &mut cur, sz.str_wide)?;
                        let extends =
                            decode_coded(rd_idx(t, &mut cur, ext_wide)?, 2, CODED_TYPE_DEF_OR_REF)?;
                        let _field_list = rd_idx(t, &mut cur, f_wide)?;
                        let method_list = rd_idx(t, &mut cur, m_wide)?;
                        parsed.type_defs.push(MdTypeDef {
                            flags,
                            name,
                            namespace,
                            extends,
                            method_list,
                        });
                    }
                }
                table::FIELD => skip_rows(&mut cur, n, 2 + sz.str_sz() + sz.blob_sz())?,
                table::METHOD_DEF => {
                    let p_wide = sz.tbl_wide(table::PARAM);
                    for _ in 0..n {
                        let _rva = rd_u32_le(t, cur)?;
                        let _impl_flags = rd_u16_le(t, cur + 4)?;
                        let flags = rd_u16_le(t, cur + 6)?;
                        cur += 8;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let signature = rd_idx(t, &mut cur, sz.blob_wide)?;
                        let _param_list = rd_idx(t, &mut cur, p_wide)?;
                        parsed.method_defs.push(MdMethodDef {
                            flags,
                            name,
                            signature,
                        });
                    }
                }
                table::PARAM => skip_rows(&mut cur, n, 4 + sz.str_sz())?,
                table::INTERFACE_IMPL => {
                    let row_sz = sz.tbl_sz(table::TYPE_DEF) + sz.coded_sz(2, CODED_TYPE_DEF_OR_REF);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::MEMBER_REF => {
                    let p_wide = sz.coded_wide(3, CODED_MEMBER_REF_PARENT);
                    for _ in 0..n {
                        let class =
                            decode_coded(rd_idx(t, &mut cur, p_wide)?, 3, CODED_MEMBER_REF_PARENT)?;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let _signature = rd_idx(t, &mut cur, sz.blob_wide)?;
                        parsed.member_refs.push(MdMemberRef { class, name });
                    }
                }
                table::CONSTANT => {
                    let row_sz = 2 + sz.coded_sz(2, CODED_HAS_CONSTANT) + sz.blob_sz();
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::CUSTOM_ATTRIBUTE => {
                    let p_wide = sz.coded_wide(5, CODED_HAS_CUSTOM_ATTR);
                    let c_wide = sz.coded_wide(3, CODED_CUSTOM_ATTR_TYPE);
                    for _ in 0..n {
                        let parent =
                            decode_coded(rd_idx(t, &mut cur, p_wide)?, 5, CODED_HAS_CUSTOM_ATTR)?;
                        let ctor =
                            decode_coded(rd_idx(t, &mut cur, c_wide)?, 3, CODED_CUSTOM_ATTR_TYPE)?;
                        let value = rd_idx(t, &mut cur, sz.blob_wide)?;
                        parsed.custom_attrs.push(MdCustomAttr {
                            parent,
                            ctor,
                            value,
                        });
                    }
                }
                table::FIELD_MARSHAL => {
                    let row_sz = sz.coded_sz(1, CODED_HAS_FIELD_MARSHAL) + sz.blob_sz();
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::DECL_SECURITY => {
                    let row_sz = 2 + sz.coded_sz(2, CODED_HAS_DECL_SECURITY) + sz.blob_sz();
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::CLASS_LAYOUT => {
                    skip_rows(&mut cur, n, 6 + sz.tbl_sz(table::TYPE_DEF))?;
                }
                table::FIELD_LAYOUT => {
                    skip_rows(&mut cur, n, 4 + sz.tbl_sz(table::FIELD))?;
                }
                table::STAND_ALONE_SIG => skip_rows(&mut cur, n, sz.blob_sz())?,
                table::EVENT_MAP => {
                    skip_rows(
                        &mut cur,
                        n,
                        sz.tbl_sz(table::TYPE_DEF) + sz.tbl_sz(table::EVENT),
                    )?;
                }
                table::EVENT => {
                    let row_sz = 2 + sz.str_sz() + sz.coded_sz(2, CODED_TYPE_DEF_OR_REF);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::PROPERTY_MAP => {
                    skip_rows(
                        &mut cur,
                        n,
                        sz.tbl_sz(table::TYPE_DEF) + sz.tbl_sz(table::PROPERTY),
                    )?;
                }
                table::PROPERTY => skip_rows(&mut cur, n, 2 + sz.str_sz() + sz.blob_sz())?,
                table::METHOD_SEMANTICS => {
                    let row_sz =
                        2 + sz.tbl_sz(table::METHOD_DEF) + sz.coded_sz(1, CODED_HAS_SEMANTICS);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::METHOD_IMPL => {
                    let row_sz =
                        sz.tbl_sz(table::TYPE_DEF) + sz.coded_sz(1, CODED_METHOD_DEF_OR_REF) * 2;
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::MODULE_REF => skip_rows(&mut cur, n, sz.str_sz())?,
                table::TYPE_SPEC => skip_rows(&mut cur, n, sz.blob_sz())?,
                table::IMPL_MAP => {
                    let row_sz = 2
                        + sz.coded_sz(1, CODED_MEMBER_FORWARDED)
                        + sz.str_sz()
                        + sz.tbl_sz(table::MODULE_REF);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::FIELD_RVA => {
                    skip_rows(&mut cur, n, 4 + sz.tbl_sz(table::FIELD))?;
                }
                table::ENC_LOG => skip_rows(&mut cur, n, 8)?,
                table::ENC_MAP => skip_rows(&mut cur, n, 4)?,
                table::ASSEMBLY => {
                    for _ in 0..n {
                        let _hash_alg = rd_u32_le(t, cur)?;
                        cur += 4;
                        let mut version = [0u16; 4];
                        for part in &mut version {
                            *part = rd_u16_le(t, cur)?;
                            cur += 2;
                        }
                        let _flags = rd_u32_le(t, cur)?;
                        cur += 4;
                        let public_key = rd_idx(t, &mut cur, sz.blob_wide)?;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let culture = rd_idx(t, &mut cur, sz.str_wide)?;
                        parsed.assemblies.push(MdAssembly {
                            version,
                            public_key,
                            name,
                            culture,
                        });
                    }
                }
                table::ASSEMBLY_PROCESSOR => skip_rows(&mut cur, n, 4)?,
                table::ASSEMBLY_OS => skip_rows(&mut cur, n, 12)?,
                table::ASSEMBLY_REF => {
                    for _ in 0..n {
                        cur = cur.checked_add(12).ok_or(COR_E_BADIMAGEFORMAT)?;
                        let _pk = rd_idx(t, &mut cur, sz.blob_wide)?;
                        let name = rd_idx(t, &mut cur, sz.str_wide)?;
                        let _culture = rd_idx(t, &mut cur, sz.str_wide)?;
                        let _hash = rd_idx(t, &mut cur, sz.blob_wide)?;
                        parsed.assembly_refs.push(MdAssemblyRef { name });
                    }
                }
                table::ASSEMBLY_REF_PROCESSOR => {
                    skip_rows(&mut cur, n, 4 + sz.tbl_sz(table::ASSEMBLY_REF))?;
                }
                table::ASSEMBLY_REF_OS => {
                    skip_rows(&mut cur, n, 12 + sz.tbl_sz(table::ASSEMBLY_REF))?;
                }
                table::FILE => {
                    skip_rows(&mut cur, n, 4 + sz.str_sz() + sz.blob_sz())?;
                }
                table::EXPORTED_TYPE => {
                    let row_sz = 8 + sz.str_sz() * 2 + sz.coded_sz(2, CODED_IMPLEMENTATION);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::MANIFEST_RESOURCE => {
                    let row_sz = 8 + sz.str_sz() + sz.coded_sz(2, CODED_IMPLEMENTATION);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::NESTED_CLASS => {
                    skip_rows(&mut cur, n, sz.tbl_sz(table::TYPE_DEF) * 2)?;
                }
                table::GENERIC_PARAM => {
                    let o_wide = sz.coded_wide(1, CODED_TYPE_OR_METHOD_DEF);
                    for _ in 0..n {
                        cur = cur.checked_add(4).ok_or(COR_E_BADIMAGEFORMAT)?;
                        let owner = decode_coded(
                            rd_idx(t, &mut cur, o_wide)?,
                            1,
                            CODED_TYPE_OR_METHOD_DEF,
                        )?;
                        let _name = rd_idx(t, &mut cur, sz.str_wide)?;
                        if owner != 0 {
                            parsed.generic_param_owners.insert(owner);
                        }
                    }
                }
                table::METHOD_SPEC => {
                    let row_sz = sz.coded_sz(1, CODED_METHOD_DEF_OR_REF) + sz.blob_sz();
                    skip_rows(&mut cur, n, row_sz)?;
                }
                table::GENERIC_PARAM_CONSTRAINT => {
                    let row_sz =
                        sz.tbl_sz(table::GENERIC_PARAM) + sz.coded_sz(2, CODED_TYPE_DEF_OR_REF);
                    skip_rows(&mut cur, n, row_sz)?;
                }
                _ => return Err(COR_E_BADIMAGEFORMAT),
            }
            if cur > t.len() {
                return Err(COR_E_BADIMAGEFORMAT);
            }
        }
        Ok(parsed)
    }

    fn string(&self, idx: u32) -> Hr<&str> {
        let off = idx as usize;
        if off == 0 {
            return Ok("");
        }
        let tail = self.strings_heap.get(off..).ok_or(COR_E_BADIMAGEFORMAT)?;
        let end = tail
            .iter()
            .take(1025)
            .position(|&b| b == 0)
            .ok_or(COR_E_BADIMAGEFORMAT)?;
        std::str::from_utf8(&tail[..end]).map_err(|_| COR_E_BADIMAGEFORMAT)
    }

    fn guid(&self, idx: u32) -> Hr<[u8; 16]> {
        let rid = idx.checked_sub(1).ok_or(COR_E_BADIMAGEFORMAT)? as usize;
        let off = rid.checked_mul(16).ok_or(COR_E_BADIMAGEFORMAT)?;
        let slice = self
            .guid_heap
            .get(off..off + 16)
            .ok_or(COR_E_BADIMAGEFORMAT)?;
        let mut out = [0u8; 16];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn blob(&self, idx: u32) -> Hr<&[u8]> {
        let mut pos = idx as usize;
        if pos == 0 {
            return Ok(&[]);
        }
        if pos >= self.blob_heap.len() {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        let len =
            read_compressed_uint(&self.blob_heap, &mut pos).ok_or(COR_E_BADIMAGEFORMAT)? as usize;
        let end = pos.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)?;
        self.blob_heap.get(pos..end).ok_or(COR_E_BADIMAGEFORMAT)
    }

    fn is_core_assembly_scope(&self, resolution_scope: u32) -> Hr<bool> {
        let tbl = (resolution_scope >> 24) as u8;
        let rid = (resolution_scope & 0x00FF_FFFF) as usize;
        if tbl != table::ASSEMBLY_REF || rid == 0 {
            return Ok(false);
        }
        let aref = self
            .assembly_refs
            .get(rid - 1)
            .ok_or(COR_E_BADIMAGEFORMAT)?;
        let name = self.string(aref.name)?;
        Ok(name.eq_ignore_ascii_case("mscorlib")
            || name.eq_ignore_ascii_case("System.Runtime")
            || name.eq_ignore_ascii_case("System.Runtime.InteropServices")
            || name.eq_ignore_ascii_case("netstandard")
            || name.eq_ignore_ascii_case("System.Private.CoreLib"))
    }

    fn type_ref_name(&self, rid: usize) -> Hr<(&str, &str, bool)> {
        let tr = self
            .type_refs
            .get(rid.checked_sub(1).ok_or(COR_E_BADIMAGEFORMAT)?)
            .ok_or(COR_E_BADIMAGEFORMAT)?;
        let ns = self.string(tr.namespace)?;
        let nm = self.string(tr.name)?;
        let is_core = self.is_core_assembly_scope(tr.resolution_scope)?;
        Ok((ns, nm, is_core))
    }

    fn type_def_name(&self, rid: usize) -> Hr<(&str, &str)> {
        let td = self
            .type_defs
            .get(rid.checked_sub(1).ok_or(COR_E_BADIMAGEFORMAT)?)
            .ok_or(COR_E_BADIMAGEFORMAT)?;
        Ok((self.string(td.namespace)?, self.string(td.name)?))
    }

    /// Resolve a CustomAttribute constructor token to `(namespace, type_name, is_core_scope)`.
    fn resolve_attr_type(&self, ctor: u32) -> Hr<(&str, &str, bool)> {
        let tbl = (ctor >> 24) as u8;
        let rid = (ctor & 0x00FF_FFFF) as usize;
        if rid == 0 {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        match tbl {
            table::MEMBER_REF => {
                let mr = self.member_refs.get(rid - 1).ok_or(COR_E_BADIMAGEFORMAT)?;
                if self.string(mr.name)? != ".ctor" {
                    return Err(COR_E_BADIMAGEFORMAT);
                }
                let ptbl = (mr.class >> 24) as u8;
                let prid = (mr.class & 0x00FF_FFFF) as usize;
                match ptbl {
                    table::TYPE_REF => self.type_ref_name(prid),
                    table::TYPE_DEF => {
                        let (ns, nm) = self.type_def_name(prid)?;
                        Ok((ns, nm, false))
                    }
                    _ => Err(COR_E_BADIMAGEFORMAT),
                }
            }
            table::METHOD_DEF => {
                let md = self.method_defs.get(rid - 1).ok_or(COR_E_BADIMAGEFORMAT)?;
                if self.string(md.name)? != ".ctor" {
                    return Err(COR_E_BADIMAGEFORMAT);
                }
                let owner_idx = self.find_method_owner_type_def(rid)?;
                let (ns, nm) = self.type_def_name(owner_idx)?;
                Ok((ns, nm, false))
            }
            _ => Err(COR_E_BADIMAGEFORMAT),
        }
    }

    fn find_method_owner_type_def(&self, method_rid: usize) -> Hr<usize> {
        // TypeDef.MethodList was validated as monotonic before resolving attributes.
        let owner = self
            .type_defs
            .partition_point(|td| td.method_list as usize <= method_rid);
        if owner == 0 || method_rid > self.method_defs.len() {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        Ok(owner)
    }

    fn type_method_range(&self, td_idx: usize) -> Hr<std::ops::Range<usize>> {
        let total = self.method_defs.len();
        let start = self.type_defs[td_idx].method_list as usize;
        let end = self
            .type_defs
            .get(td_idx + 1)
            .map_or(total + 1, |next| next.method_list as usize);
        if start == 0 || start > end || end > total + 1 {
            return Err(COR_E_BADIMAGEFORMAT);
        }
        Ok((start - 1)..(end - 1))
    }
}

fn valid_assembly_component(s: &str) -> bool {
    !s.is_empty()
        && !s.ends_with(['.', ' '])
        && !s.contains([':', '/', '\\', '"', '*', '?', '<', '>', '|', ',', ';', '='])
        && !s.chars().any(char::is_control)
        && crate::path::device_name(s).is_none()
}

fn valid_reg_key_segment(s: &str) -> bool {
    !s.is_empty()
        && s.encode_utf16().count() <= 255
        && !s.contains(['\\', '/', '\0'])
        && !s.chars().any(char::is_control)
        && s != "."
        && s != ".."
}

fn is_reserved_hkcr_root(s: &str) -> bool {
    [
        "CLSID",
        "Interface",
        "TypeLib",
        "AppID",
        "Record",
        "Component Categories",
        "Licenses",
        "DirectShow",
        "Media Type",
        "Installer",
        "Wow6432Node",
        "*",
    ]
    .iter()
    .any(|r| s.eq_ignore_ascii_case(r))
}

fn decode_ca_bool(blob: &[u8]) -> Hr<bool> {
    if blob.len() != 5 || blob[0..2] != [0x01, 0x00] || blob[3..5] != [0x00, 0x00] {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    match blob[2] {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(COR_E_BADIMAGEFORMAT),
    }
}

fn decode_ca_ser_string(blob: &[u8]) -> Hr<Option<String>> {
    if blob.len() > 1032 || blob.len() < 5 || blob[0..2] != [0x01, 0x00] {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let mut pos = 2usize;
    let value = if blob[pos] == 0xFF {
        pos += 1;
        None
    } else {
        let len = read_compressed_uint(blob, &mut pos).ok_or(COR_E_BADIMAGEFORMAT)? as usize;
        let end = pos.checked_add(len).ok_or(COR_E_BADIMAGEFORMAT)?;
        let raw = blob.get(pos..end).ok_or(COR_E_BADIMAGEFORMAT)?;
        let text = std::str::from_utf8(raw).map_err(|_| COR_E_BADIMAGEFORMAT)?;
        pos = end;
        Some(text.to_owned())
    };
    if blob.get(pos..) != Some(&[0x00, 0x00]) {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    Ok(value)
}

fn parse_guid_attribute_text(raw: &str) -> Hr<String> {
    let trimmed = raw
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(raw);
    let b = trimmed.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return Err(E_INVALIDARG);
    }
    let hex = |range: std::ops::Range<usize>| -> Hr<u64> {
        let mut acc = 0u64;
        for &c in &b[range] {
            let d = match c {
                b'0'..=b'9' => (c - b'0') as u64,
                b'a'..=b'f' => (c - b'a' + 10) as u64,
                b'A'..=b'F' => (c - b'A' + 10) as u64,
                _ => return Err(E_INVALIDARG),
            };
            acc = (acc << 4) | d;
        }
        Ok(acc)
    };
    let d1 = hex(0..8)? as u32;
    let d2 = hex(9..13)? as u16;
    let d3 = hex(14..18)? as u16;
    let mut d4 = [0u8; 8];
    d4[0] = hex(19..21)? as u8;
    d4[1] = hex(21..23)? as u8;
    for i in 0..6 {
        d4[2 + i] = hex(24 + 2 * i..26 + 2 * i)? as u8;
    }
    let g = Guid { d1, d2, d3, d4 };
    if g == Guid::ZERO {
        return Err(E_INVALIDARG);
    }
    // Match RegistrationServices.cs:416 ("{" + guid.ToString().ToUpper(InvariantCulture) + "}").
    Ok(format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    ))
}

enum BaseKind {
    SystemObject,
    ValueTypeOrEnum,
    Delegate,
    Other,
}

fn classify_base_type(md: &ParsedMetadata, extends: u32) -> Hr<BaseKind> {
    if extends == 0 {
        return Ok(BaseKind::Other);
    }
    let tbl = (extends >> 24) as u8;
    let rid = (extends & 0x00FF_FFFF) as usize;
    if tbl != table::TYPE_REF || rid == 0 {
        return Ok(BaseKind::Other);
    }
    let (ns, name, is_core) = md.type_ref_name(rid)?;
    if !is_core || ns != "System" {
        return Ok(BaseKind::Other);
    }
    Ok(match name {
        "Object" => BaseKind::SystemObject,
        "ValueType" | "Enum" => BaseKind::ValueTypeOrEnum,
        "Delegate" | "MulticastDelegate" => BaseKind::Delegate,
        _ => BaseKind::Other,
    })
}

fn has_public_parameterless_ctor(md: &ParsedMetadata, methods: std::ops::Range<usize>) -> Hr<bool> {
    for mid in methods {
        let m = &md.method_defs[mid];
        // mdMemberAccessMask (0x0007) == mdPublic (0x0006), not mdStatic (0x0010),
        // mdSpecialName (0x0800) | mdRTSpecialName (0x1000).
        if (m.flags & 0x0007) != 0x0006 || (m.flags & 0x0010) != 0 || (m.flags & 0x1800) != 0x1800 {
            continue;
        }
        if md.string(m.name)? != ".ctor" {
            continue;
        }
        // Calling convention HASTHIS (0x20), paramCount = 0, return ELEMENT_TYPE_VOID (0x01).
        if md.blob(m.signature)? == [0x20, 0x00, 0x01] {
            return Ok(true);
        }
    }
    Ok(false)
}

fn analyze_assembly_metadata(file_id: (u64, u64), md_bytes: &[u8]) -> Hr<AssemblyPlan> {
    let md = ParsedMetadata::parse(md_bytes)?;
    if md.has_files || md.has_exported_types {
        return Err(COR_E_NOTSUPPORTED);
    }
    let [module_row] = md.modules.as_slice() else {
        return Err(COR_E_BADIMAGEFORMAT);
    };
    let mvid = md.guid(module_row.mvid)?;
    if mvid == [0u8; 16] {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let [asm_row] = md.assemblies.as_slice() else {
        return Err(COR_E_BADIMAGEFORMAT);
    };
    let asm_name = md.string(asm_row.name)?;
    let asm_culture = md.string(asm_row.culture)?;
    if !valid_assembly_component(asm_name)
        || (!asm_culture.is_empty() && !valid_assembly_component(asm_culture))
    {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    if md.version_string.len() > 64
        || md.version_string.is_empty()
        || !md.version_string.is_ascii()
        || super::runtime::parse_version(&md.version_string).is_none()
    {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    let [v0, v1, v2, v3] = asm_row.version;
    let assembly_version = format!("{v0}.{v1}.{v2}.{v3}");
    let culture_text = if asm_culture.is_empty() {
        "neutral"
    } else {
        asm_culture
    };
    let pkt_text = if asm_row.public_key == 0 {
        String::from("null")
    } else {
        let key_blob = md.blob(asm_row.public_key)?;
        super::tokens::token(key_blob)?
            .into_iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    // System.Reflection.Assembly.FullName does not append processorArchitecture.
    let assembly_full_name = format!(
        "{asm_name}, Version={assembly_version}, Culture={culture_text}, PublicKeyToken={pkt_text}"
    );

    // Validate method_list monotonicity upfront.
    for td_idx in 0..md.type_defs.len() {
        let _ = md.type_method_range(td_idx)?;
    }

    // Index custom attributes by target token.
    let mut attrs_by_parent: BTreeMap<u32, Vec<&MdCustomAttr>> = BTreeMap::new();
    for ca in &md.custom_attrs {
        attrs_by_parent.entry(ca.parent).or_default().push(ca);
    }

    // Inspect assembly-level custom attributes.
    let asm_token = ((table::ASSEMBLY as u32) << 24) | 1;
    let mut assembly_com_visible: Option<bool> = None;
    if let Some(list) = attrs_by_parent.get(&asm_token) {
        for ca in list {
            let (ns, name, is_core) = md.resolve_attr_type(ca.ctor)?;
            if ns == "System.Runtime.InteropServices" {
                match name {
                    "PrimaryInteropAssemblyAttribute" | "ImportedFromTypeLibAttribute" => {
                        return Err(COR_E_NOTSUPPORTED);
                    }
                    "ComVisibleAttribute" if is_core => {
                        if assembly_com_visible.is_some() {
                            return Err(COR_E_BADIMAGEFORMAT);
                        }
                        assembly_com_visible = Some(decode_ca_bool(md.blob(ca.value)?)?);
                    }
                    _ => {}
                }
            }
        }
    }
    let default_com_visible = assembly_com_visible.unwrap_or(true);

    let mut classes = Vec::new();
    let mut seen_clsids = BTreeSet::new();
    let mut seen_progids = BTreeSet::new();

    for (td_idx, td) in md.type_defs.iter().enumerate() {
        let td_rid = (td_idx + 1) as u32;
        let td_token = ((table::TYPE_DEF as u32) << 24) | td_rid;
        let name = md.string(td.name)?;
        let ns = md.string(td.namespace)?;
        if td_idx == 0 && name == "<Module>" && ns.is_empty() {
            continue;
        }
        let visibility = td.flags & 0x0000_0007;
        let is_top_public = visibility == 0x1;
        let is_nested_public = visibility == 0x2;
        if !is_top_public && !is_nested_public {
            continue;
        }
        // Skip interfaces (tdInterface = 0x20), abstract classes (tdAbstract = 0x80),
        // and generic type definitions (GenericParam owner).
        if (td.flags & 0x0000_0020) != 0
            || (td.flags & 0x0000_0080) != 0
            || md.generic_param_owners.contains(&td_token)
        {
            continue;
        }

        // Parse type-level COM interop attributes.
        let mut type_com_visible: Option<bool> = None;
        let mut explicit_guid: Option<String> = None;
        let mut explicit_progid: Option<Option<String>> = None;
        let mut has_com_import_attr = (td.flags & 0x0000_1000) != 0; // tdImport
        if let Some(list) = attrs_by_parent.get(&td_token) {
            for ca in list {
                let (ans, aname, is_core) = md.resolve_attr_type(ca.ctor)?;
                if ans != "System.Runtime.InteropServices" {
                    continue;
                }
                match aname {
                    "ComVisibleAttribute" if is_core => {
                        if type_com_visible.is_some() {
                            return Err(COR_E_BADIMAGEFORMAT);
                        }
                        type_com_visible = Some(decode_ca_bool(md.blob(ca.value)?)?);
                    }
                    "GuidAttribute" if is_core => {
                        if explicit_guid.is_some() {
                            return Err(COR_E_BADIMAGEFORMAT);
                        }
                        let Some(raw) = decode_ca_ser_string(md.blob(ca.value)?)? else {
                            return Err(E_INVALIDARG);
                        };
                        explicit_guid = Some(parse_guid_attribute_text(&raw)?);
                    }
                    "ProgIdAttribute" if is_core => {
                        if explicit_progid.is_some() {
                            return Err(COR_E_BADIMAGEFORMAT);
                        }
                        let raw = decode_ca_ser_string(md.blob(ca.value)?)?;
                        explicit_progid = Some(raw.filter(|s| !s.is_empty()));
                    }
                    "ComImportAttribute" => {
                        has_com_import_attr = true;
                    }
                    _ => {}
                }
            }
        }

        let is_com_visible = type_com_visible.unwrap_or(default_com_visible);
        if !is_com_visible {
            continue;
        }

        let base_kind = classify_base_type(&md, td.extends)?;
        match base_kind {
            BaseKind::Delegate => continue, // Delegates lack a public parameterless .ctor().
            BaseKind::ValueTypeOrEnum => return Err(COR_E_NOTSUPPORTED),
            BaseKind::SystemObject | BaseKind::Other => {}
        }

        let methods = md.type_method_range(td_idx)?;
        if !has_public_parameterless_ctor(&md, methods.clone())? {
            continue;
        }

        // From here on, RegistrationServices.TypeRequiresRegistrationHelper would return true.
        // Enforce our narrow validated concrete top-level class contract honestly.
        if is_nested_public || has_com_import_attr || !matches!(base_kind, BaseKind::SystemObject) {
            return Err(COR_E_NOTSUPPORTED);
        }

        // Reject any method carrying [ComRegisterFunction] or [ComUnregisterFunction]
        // (public or non-public, static or instance, matching CallUserDefinedRegistrationMethod).
        for mid in methods {
            let m_token = ((table::METHOD_DEF as u32) << 24) | ((mid + 1) as u32);
            if let Some(list) = attrs_by_parent.get(&m_token) {
                for ca in list {
                    let (ans, aname, _) = md.resolve_attr_type(ca.ctor)?;
                    if ans == "System.Runtime.InteropServices"
                        && matches!(
                            aname,
                            "ComRegisterFunctionAttribute" | "ComUnregisterFunctionAttribute"
                        )
                    {
                        return Err(COR_E_NOTSUPPORTED);
                    }
                }
            }
        }

        // Require an explicit declared [GuidAttribute] (do not synthesize layout-hashed GUIDs).
        let Some(clsid) = explicit_guid else {
            return Err(COR_E_NOTSUPPORTED);
        };

        if name.is_empty()
            || name.contains(['\\', '/', '\0', '+', '`', '[', ']'])
            || ns.contains(['\\', '/', '\0', '+', '`', '[', ']'])
            || name.chars().any(char::is_control)
            || ns.chars().any(char::is_control)
        {
            return Err(E_INVALIDARG);
        }
        let class_name = if ns.is_empty() {
            name.to_owned()
        } else {
            format!("{ns}.{name}")
        };
        let prog_id = match explicit_progid {
            Some(opt) => opt,
            None => Some(class_name.clone()),
        };
        if let Some(ref p) = prog_id {
            if !valid_reg_key_segment(p) || is_reserved_hkcr_root(p) {
                return Err(E_INVALIDARG);
            }
            if !seen_progids.insert(p.to_ascii_lowercase()) {
                return Err(COR_E_INVALIDOPERATION);
            }
        }
        if !seen_clsids.insert(clsid.to_ascii_lowercase()) {
            return Err(COR_E_INVALIDOPERATION);
        }
        if classes.len() >= MAX_CLASSES_PER_ASSEMBLY {
            return Err(E_OUTOFMEMORY);
        }
        classes.push(ClassEntry {
            clsid,
            class_name,
            prog_id,
        });
    }

    let hash_vec = Digest::Sha256.hash(md_bytes);
    let mut metadata_sha256 = [0u8; 32];
    if hash_vec.len() != 32 {
        return Err(COR_E_BADIMAGEFORMAT);
    }
    metadata_sha256.copy_from_slice(&hash_vec);

    Ok(AssemblyPlan {
        identity: ModuleIdentity {
            file_id,
            mvid,
            metadata_sha256,
            assembly_full_name,
            assembly_version,
            runtime_version: md.version_string,
        },
        classes,
    })
}

// ---------------------------------------------------------------------------
// Build the complete expected tree once for both installation and removal.
fn update_classes(plan: &AssemblyPlan, remove: bool) -> Hr<()> {
    if plan.classes.is_empty() {
        return Ok(());
    }
    let id = &plan.identity;
    let owner = Owner {
        file: id.file_id,
        digest: id.metadata_sha256,
        mvid: id.mvid,
    };
    let mut keys = Vec::new();
    for entry in &plan.classes {
        let clsid = format!(r"{CLSID_ROOT_KEY}\{}", entry.clsid);
        let server = format!(r"{clsid}\InprocServer32");
        let categories = format!(r"{clsid}\{IMPLEMENTED_CATEGORIES_KEY}");
        let mut values = vec![
            ("Class", entry.class_name.as_str()),
            ("Assembly", id.assembly_full_name.as_str()),
            ("RuntimeVersion", id.runtime_version.as_str()),
        ];
        keys.push(Key {
            path: format!(r"{server}\{}", id.assembly_version),
            values: values.clone(),
        });
        values.extend([
            ("", MSCOREE_FILE_NAME),
            ("ThreadingModel", THREADING_MODEL_BOTH),
        ]);
        keys.push(Key {
            path: server,
            values,
        });
        keys.push(Key {
            path: format!(r"{categories}\{MANAGED_CATEGORY_GUID}"),
            values: vec![],
        });
        keys.push(Key {
            path: categories,
            values: vec![],
        });
        if let Some(prog) = &entry.prog_id {
            keys.push(Key {
                path: prog.clone(),
                values: vec![("", &entry.class_name)],
            });
            keys.push(Key {
                path: format!(r"{prog}\{CLSID_ROOT_KEY}"),
                values: vec![("", &entry.clsid)],
            });
            keys.push(Key {
                path: format!(r"{clsid}\ProgId"),
                values: vec![("", prog)],
            });
        }
        keys.push(Key {
            path: clsid,
            values: vec![("", &entry.class_name)],
        });
    }
    let category = Key {
        path: format!(r"{COMPONENT_CATEGORIES_KEY}\{MANAGED_CATEGORY_GUID}"),
        values: vec![("0", MANAGED_CATEGORY_DESCRIPTION)],
    };
    registration::apply(owner, keys, category, remove).map_err(|code| match code {
        crate::types::err::ERROR_ALREADY_EXISTS if remove => E_ACCESSDENIED,
        crate::types::err::ERROR_ALREADY_EXISTS => COR_E_INVALIDOPERATION,
        _ => win32_to_hr(code),
    })
}

unsafe fn run_registration(hmod: HMODULE, unregister: bool) -> HRESULT {
    let result = (|| -> Hr<()> {
        let (_module_guard, file_id, md_bytes) = load_verified_module_metadata(hmod)?;
        let plan = analyze_assembly_metadata(file_id, &md_bytes)?;
        update_classes(&plan, unregister)
    })();
    match result {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe fn shim_with_bind(
    bind_fn: impl FnOnce() -> Result<(), HRESULT>,
    hmod: HMODULE,
    unregister: bool,
) -> HRESULT {
    if let Err(hr) = bind_fn() {
        return hr;
    }
    run_registration(hmod, unregister)
}

/// `STDAPI EEDllRegisterServer(HMODULE hModule)` (`mscoree.dll`).
///
/// Binds the process CLR shim via `legacy::bind` before registering validated
/// concrete COM-visible classes from a live, backed Win64 managed module.
pub unsafe extern "win64" fn EEDllRegisterServer(hmod: HMODULE) -> HRESULT {
    shim_with_bind(|| super::legacy::bind(), hmod, false)
}

/// `STDAPI EEDllUnregisterServer(HMODULE hModule)` (`mscoree.dll`).
///
/// Binds the process CLR shim via `legacy::bind` before unregistering
/// identity-pinned COM-visible classes owned by a live, backed Win64 managed module.
pub unsafe extern "win64" fn EEDllUnregisterServer(hmod: HMODULE) -> HRESULT {
    shim_with_bind(|| super::legacy::bind(), hmod, true)
}

/// `STDAPI EEDllRegisterServer(HMODULE hModule)` (`mscorwks.dll`).
///
/// Invokes runtime registration directly without triggering `mscoree.dll`
/// `LockClrVersion` shim binding.
pub unsafe extern "win64" fn workstation_ee_dll_register_server(hmod: HMODULE) -> HRESULT {
    run_registration(hmod, false)
}

/// `STDAPI EEDllUnregisterServer(HMODULE hModule)` (`mscorwks.dll`).
///
/// Invokes runtime unregistration directly without triggering `mscoree.dll`
/// `LockClrVersion` shim binding.
pub unsafe extern "win64" fn workstation_ee_dll_unregister_server(hmod: HMODULE) -> HRESULT {
    run_registration(hmod, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        registry_create_inheriting_with_disposition, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use crate::strings::to_wide_z;
    use crate::types::HANDLE;
    use std::ptr::null_mut;
    fn apply_registration(plan: &AssemblyPlan) -> Hr<()> {
        update_classes(plan, false)
    }
    fn apply_unregistration(plan: &AssemblyPlan) -> Hr<()> {
        update_classes(plan, true)
    }
    #[derive(Clone, PartialEq, Eq)]
    struct RegVal {
        ty: u32,
        bytes: Vec<u8>,
    }

    impl RegVal {
        fn sz(text: &str) -> Self {
            let bytes = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            Self { ty: REG_SZ, bytes }
        }

        fn as_sz_string(&self) -> Option<String> {
            if self.ty != REG_SZ || self.bytes.len() % 2 != 0 {
                return None;
            }
            let units: Vec<u16> = self
                .bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            String::from_utf16(&units[..end]).ok()
        }
    }

    struct RegKeyHandle(HANDLE);

    impl Drop for RegKeyHandle {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    impl RegKeyHandle {
        unsafe fn open(root: HANDLE, path: &str) -> Hr<Option<Self>> {
            let mut h = null_mut();
            match RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_ACCESS, &mut h) {
                FILE_NOT_FOUND => Ok(None),
                0 => Ok(Some(Self(h))),
                code => Err(win32_to_hr(code)),
            }
        }

        unsafe fn create(root: HANDLE, path: &str) -> Hr<(Self, bool)> {
            let mut h = null_mut();
            let mut disp = 0u32;
            let code = registry_create_inheriting_with_disposition(
                root,
                to_wide_z(path).as_ptr(),
                KEY_ACCESS,
                &mut h,
                &mut disp,
            );
            if code != 0 {
                return Err(win32_to_hr(code));
            }
            Ok((Self(h), disp == 1))
        }

        unsafe fn read(&self, name: &str) -> Hr<Option<RegVal>> {
            let wide = to_wide_z(name);
            let mut ty = 0u32;
            let mut len = 0u32;
            let rc = RegQueryValueExW(
                self.0,
                wide.as_ptr(),
                null_mut(),
                &mut ty,
                null_mut(),
                &mut len,
            );
            if rc == FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != 0 {
                return Err(win32_to_hr(rc));
            }
            if (len as usize) > MAX_REG_VALUE_BYTES {
                return Err(E_OUTOFMEMORY);
            }
            let mut bytes = vec![0u8; len as usize];
            let rc = RegQueryValueExW(
                self.0,
                wide.as_ptr(),
                null_mut(),
                &mut ty,
                bytes.as_mut_ptr(),
                &mut len,
            );
            if rc != 0 {
                return Err(win32_to_hr(rc));
            }
            bytes.truncate(len as usize);
            Ok(Some(RegVal { ty, bytes }))
        }

        unsafe fn set(&self, name: &str, value: Option<&RegVal>) -> Hr<()> {
            let wide = to_wide_z(name);
            if let Some(v) = value {
                let rc = RegSetValueExW(
                    self.0,
                    wide.as_ptr(),
                    0,
                    v.ty,
                    v.bytes.as_ptr(),
                    v.bytes.len() as u32,
                );
                if rc != 0 {
                    return Err(win32_to_hr(rc));
                }
                Ok(())
            } else {
                match RegDeleteValueW(self.0, wide.as_ptr()) {
                    0 | FILE_NOT_FOUND => Ok(()),
                    code => Err(win32_to_hr(code)),
                }
            }
        }
    }
    unsafe fn key_exists(root: HANDLE, path: &str) -> Hr<bool> {
        Ok(RegKeyHandle::open(root, path)?.is_some())
    }

    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    const FILE_NOT_FOUND: u32 = 2;
    const KEY_ACCESS: u32 = 0x0002_001F; // KEY_READ | KEY_WRITE
    const REG_SZ: u32 = 1;

    const MAX_REG_VALUE_BYTES: usize = 64 * 1024;

    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey};
    use crate::misc::combase::ProgIDFromCLSID;
    use crate::misc::mscoree::GetRequestedRuntimeVersionForCLSID;
    use crate::misc::ole32::{CLSIDFromProgID, CoTaskMemFree};
    use crate::strings::read_wide_z;
    use crate::types::E_FAIL;

    const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
    const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;

    // Minimal ECMA-335 BSJB builder supporting CustomAttributes, TypeDefs,
    // MethodDefs, GenericParams, File/ExportedType rows for thorough unit testing.
    struct MdBuilder {
        runtime_ver: String,
        asm_name: String,
        asm_ver: [u16; 4],
        mvid: [u8; 16],
        strings: Vec<u8>,
        blobs: Vec<u8>,
        type_refs: Vec<(u32, u32, u32)>, // (res_scope_coded, name, ns)
        type_defs: Vec<(u32, u32, u32, u32, u32, u32)>,
        methods: Vec<(u16, u32, u32)>,      // (flags, name, sig)
        member_refs: Vec<(u32, u32, u32)>,  // (parent_coded, name, sig)
        custom_attrs: Vec<(u32, u32, u32)>, // (parent_coded, ctor_coded, blob)
        generic_params: Vec<(u32, u32)>,    // (owner_coded, name)
        extra_files: u32,
        extra_exported: u32,
    }

    impl MdBuilder {
        fn new(asm_name: &str, asm_ver: [u16; 4], runtime_ver: &str, mvid: [u8; 16]) -> Self {
            let mut b = Self {
                runtime_ver: runtime_ver.to_owned(),
                asm_name: asm_name.to_owned(),
                asm_ver,
                mvid,
                strings: vec![0],
                blobs: vec![0],
                type_refs: Vec::new(),
                type_defs: Vec::new(),
                methods: Vec::new(),
                member_refs: Vec::new(),
                custom_attrs: Vec::new(),
                generic_params: Vec::new(),
                extra_files: 0,
                extra_exported: 0,
            };
            // Row 1: <Module>
            let mod_name = b.add_str("<Module>");
            b.type_defs.push((0, mod_name, 0, 0, 1, 1));
            b
        }

        fn add_str(&mut self, s: &str) -> u32 {
            if s.is_empty() {
                return 0;
            }
            let off = self.strings.len() as u32;
            self.strings.extend_from_slice(s.as_bytes());
            self.strings.push(0);
            off
        }

        fn add_blob(&mut self, data: &[u8]) -> u32 {
            let off = self.blobs.len() as u32;
            assert!(data.len() < 128);
            self.blobs.push(data.len() as u8);
            self.blobs.extend_from_slice(data);
            off
        }

        fn add_type_ref(&mut self, ns: &str, name: &str) -> u32 {
            // ResolutionScope = AssemblyRef #1 -> coded (1 << 2) | 2 = 6
            let ns_i = self.add_str(ns);
            let nm_i = self.add_str(name);
            self.type_refs.push((6, nm_i, ns_i));
            self.type_refs.len() as u32
        }

        fn add_attr_ctor(&mut self, tr_rid: u32) -> u32 {
            // MemberRefParent: TypeRef is tag 1 -> (tr_rid << 3) | 1
            let ctor_name = self.add_str(".ctor");
            let sig = self.add_blob(&[0x20, 0x00, 0x01]);
            self.member_refs.push(((tr_rid << 3) | 1, ctor_name, sig));
            self.member_refs.len() as u32
        }

        fn add_type(&mut self, flags: u32, ns: &str, name: &str, base_tr_rid: u32) -> u32 {
            let ns_i = self.add_str(ns);
            let nm_i = self.add_str(name);
            let extends = if base_tr_rid == 0 {
                0
            } else {
                (base_tr_rid << 2) | 1 // TypeDefOrRef tag 1 = TypeRef
            };
            let mlist = (self.methods.len() + 1) as u32;
            self.type_defs.push((flags, nm_i, ns_i, extends, 1, mlist));
            self.type_defs.len() as u32
        }

        fn add_method(&mut self, flags: u16, name: &str, sig_bytes: &[u8]) -> u32 {
            let nm_i = self.add_str(name);
            let sig = self.add_blob(sig_bytes);
            self.methods.push((flags, nm_i, sig));
            self.methods.len() as u32
        }

        fn add_default_ctor(&mut self) -> u32 {
            self.add_method(0x1886, ".ctor", &[0x20, 0x00, 0x01])
        }

        fn add_ca_coded(&mut self, parent_coded: u32, mr_rid: u32, payload: &[u8]) {
            let ctor_coded = (mr_rid << 3) | 3; // CustomAttributeType tag 3 = MemberRef
            let val = self.add_blob(payload);
            self.custom_attrs.push((parent_coded, ctor_coded, val));
        }

        fn ca_parent_assembly() -> u32 {
            (1u32 << 5) | 14 // HasCustomAttribute tag 14 = Assembly
        }

        fn ca_parent_typedef(rid: u32) -> u32 {
            (rid << 5) | 3 // tag 3 = TypeDef
        }

        fn ca_parent_method(rid: u32) -> u32 {
            (rid << 5) | 0 // tag 0 = MethodDef
        }

        fn bool_blob(v: bool) -> Vec<u8> {
            vec![0x01, 0x00, u8::from(v), 0x00, 0x00]
        }

        fn str_blob(s: Option<&str>) -> Vec<u8> {
            let mut out = vec![0x01, 0x00];
            match s {
                None => out.push(0xFF),
                Some(text) => {
                    assert!(text.len() < 128);
                    out.push(text.len() as u8);
                    out.extend_from_slice(text.as_bytes());
                }
            }
            out.extend_from_slice(&[0x00, 0x00]);
            out
        }

        fn build_bsjb(mut self) -> Vec<u8> {
            let mod_name = self.add_str("Fixture.dll");
            let asm_name = self.add_str(&self.asm_name.clone());
            let mscorlib = self.add_str("mscorlib");

            let mut valid = (1u64 << table::MODULE)
                | (1u64 << table::TYPE_DEF)
                | (1u64 << table::ASSEMBLY)
                | (1u64 << table::ASSEMBLY_REF);
            if !self.type_refs.is_empty() {
                valid |= 1u64 << table::TYPE_REF;
            }
            if !self.methods.is_empty() {
                valid |= 1u64 << table::METHOD_DEF;
            }
            if !self.member_refs.is_empty() {
                valid |= 1u64 << table::MEMBER_REF;
            }
            if !self.custom_attrs.is_empty() {
                valid |= 1u64 << table::CUSTOM_ATTRIBUTE;
            }
            if self.extra_files > 0 {
                valid |= 1u64 << table::FILE;
            }
            if self.extra_exported > 0 {
                valid |= 1u64 << table::EXPORTED_TYPE;
            }
            if !self.generic_params.is_empty() {
                valid |= 1u64 << table::GENERIC_PARAM;
            }

            let mut t = Vec::new();
            t.extend_from_slice(&0u32.to_le_bytes()); // Reserved
            t.push(2); // MajorVersion
            t.push(0); // MinorVersion
            t.push(0); // HeapSizes (all 2-byte indices)
            t.push(1); // Reserved
            t.extend_from_slice(&valid.to_le_bytes());
            t.extend_from_slice(&0u64.to_le_bytes()); // Sorted

            // Row counts in ascending table ID order
            t.extend_from_slice(&1u32.to_le_bytes()); // Module
            if !self.type_refs.is_empty() {
                t.extend_from_slice(&(self.type_refs.len() as u32).to_le_bytes());
            }
            t.extend_from_slice(&(self.type_defs.len() as u32).to_le_bytes());
            if !self.methods.is_empty() {
                t.extend_from_slice(&(self.methods.len() as u32).to_le_bytes());
            }
            if !self.member_refs.is_empty() {
                t.extend_from_slice(&(self.member_refs.len() as u32).to_le_bytes());
            }
            if !self.custom_attrs.is_empty() {
                t.extend_from_slice(&(self.custom_attrs.len() as u32).to_le_bytes());
            }
            t.extend_from_slice(&1u32.to_le_bytes()); // Assembly
            t.extend_from_slice(&1u32.to_le_bytes()); // AssemblyRef
            if self.extra_files > 0 {
                t.extend_from_slice(&self.extra_files.to_le_bytes());
            }
            if self.extra_exported > 0 {
                t.extend_from_slice(&self.extra_exported.to_le_bytes());
            }
            if !self.generic_params.is_empty() {
                t.extend_from_slice(&(self.generic_params.len() as u32).to_le_bytes());
            }

            // Module row (10 bytes)
            t.extend_from_slice(&0u16.to_le_bytes());
            t.extend_from_slice(&(mod_name as u16).to_le_bytes());
            t.extend_from_slice(&1u16.to_le_bytes()); // MVID #1
            t.extend_from_slice(&0u16.to_le_bytes());
            t.extend_from_slice(&0u16.to_le_bytes());

            // TypeRef rows
            for &(rs, nm, ns) in &self.type_refs {
                t.extend_from_slice(&(rs as u16).to_le_bytes());
                t.extend_from_slice(&(nm as u16).to_le_bytes());
                t.extend_from_slice(&(ns as u16).to_le_bytes());
            }

            // TypeDef rows
            for &(flags, nm, ns, ext, fl, ml) in &self.type_defs {
                t.extend_from_slice(&flags.to_le_bytes());
                t.extend_from_slice(&(nm as u16).to_le_bytes());
                t.extend_from_slice(&(ns as u16).to_le_bytes());
                t.extend_from_slice(&(ext as u16).to_le_bytes());
                t.extend_from_slice(&(fl as u16).to_le_bytes());
                t.extend_from_slice(&(ml as u16).to_le_bytes());
            }

            // MethodDef rows
            for &(flags, nm, sig) in &self.methods {
                t.extend_from_slice(&0u32.to_le_bytes()); // RVA
                t.extend_from_slice(&0u16.to_le_bytes()); // ImplFlags
                t.extend_from_slice(&flags.to_le_bytes());
                t.extend_from_slice(&(nm as u16).to_le_bytes());
                t.extend_from_slice(&(sig as u16).to_le_bytes());
                t.extend_from_slice(&1u16.to_le_bytes()); // ParamList
            }

            // MemberRef rows
            for &(cls, nm, sig) in &self.member_refs {
                t.extend_from_slice(&(cls as u16).to_le_bytes());
                t.extend_from_slice(&(nm as u16).to_le_bytes());
                t.extend_from_slice(&(sig as u16).to_le_bytes());
            }

            // CustomAttribute rows
            for &(parent, ctor, val) in &self.custom_attrs {
                t.extend_from_slice(&(parent as u16).to_le_bytes());
                t.extend_from_slice(&(ctor as u16).to_le_bytes());
                t.extend_from_slice(&(val as u16).to_le_bytes());
            }

            // Assembly row
            t.extend_from_slice(&0x8004u32.to_le_bytes()); // SHA1
            for part in self.asm_ver {
                t.extend_from_slice(&part.to_le_bytes());
            }
            t.extend_from_slice(&0u32.to_le_bytes()); // Flags
            t.extend_from_slice(&0u16.to_le_bytes()); // PublicKey
            t.extend_from_slice(&(asm_name as u16).to_le_bytes());
            t.extend_from_slice(&0u16.to_le_bytes()); // Culture

            // AssemblyRef row (mscorlib)
            for part in [4u16, 0, 0, 0] {
                t.extend_from_slice(&part.to_le_bytes());
            }
            t.extend_from_slice(&0u32.to_le_bytes());
            t.extend_from_slice(&0u16.to_le_bytes());
            t.extend_from_slice(&(mscorlib as u16).to_le_bytes());
            t.extend_from_slice(&0u16.to_le_bytes());
            t.extend_from_slice(&0u16.to_le_bytes());

            // Optional File rows
            for _ in 0..self.extra_files {
                t.extend_from_slice(&0u32.to_le_bytes());
                t.extend_from_slice(&(mod_name as u16).to_le_bytes());
                t.extend_from_slice(&0u16.to_le_bytes());
            }
            // Optional ExportedType rows
            for _ in 0..self.extra_exported {
                t.extend_from_slice(&1u32.to_le_bytes());
                t.extend_from_slice(&0u32.to_le_bytes());
                t.extend_from_slice(&(mod_name as u16).to_le_bytes());
                t.extend_from_slice(&0u16.to_le_bytes());
                t.extend_from_slice(&0u16.to_le_bytes());
            }
            // Optional GenericParam rows
            for &(owner, nm) in &self.generic_params {
                t.extend_from_slice(&0u16.to_le_bytes());
                t.extend_from_slice(&0u16.to_le_bytes());
                t.extend_from_slice(&(owner as u16).to_le_bytes());
                t.extend_from_slice(&(nm as u16).to_le_bytes());
            }

            while t.len() % 4 != 0 {
                t.push(0);
            }
            while self.strings.len() % 4 != 0 {
                self.strings.push(0);
            }
            while self.blobs.len() % 4 != 0 {
                self.blobs.push(0);
            }
            let guids = self.mvid.to_vec();

            // Build BSJB root
            let mut ver_padded = self.runtime_ver.as_bytes().to_vec();
            ver_padded.push(0);
            while ver_padded.len() % 4 != 0 {
                ver_padded.push(0);
            }

            let streams: [(&[u8], &[u8]); 4] = [
                (b"#~\0\0", &t),
                (b"#Strings\0\0\0\0", &self.strings),
                (b"#GUID\0\0\0", &guids),
                (b"#Blob\0\0\0", &self.blobs),
            ];
            let dir_size: usize = streams.iter().map(|(n, _)| 8 + n.len()).sum();
            let header_size = 16 + ver_padded.len() + 4 + dir_size;

            let mut out = Vec::new();
            out.extend_from_slice(&0x424A_5342u32.to_le_bytes()); // BSJB
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&1u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(ver_padded.len() as u32).to_le_bytes());
            out.extend_from_slice(&ver_padded);
            out.extend_from_slice(&0u16.to_le_bytes()); // Flags
            out.extend_from_slice(&(streams.len() as u16).to_le_bytes());

            let mut off = header_size;
            for (name, data) in &streams {
                out.extend_from_slice(&(off as u32).to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(name);
                off += data.len();
            }
            for (_, data) in &streams {
                out.extend_from_slice(data);
            }
            out
        }
    }

    struct ScopedHkcr {
        subkey: String,
        handle: HANDLE,
    }

    impl ScopedHkcr {
        unsafe fn new(tag: &str) -> Self {
            let subkey = format!(r"Software\RegAsm372Unit_{}_{tag}", std::process::id());
            let mut h = null_mut();
            let rc = RegCreateKeyExW(
                HKCU,
                to_wide_z(&subkey).as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ACCESS,
                null_mut(),
                &mut h,
                null_mut(),
            );
            assert_eq!(rc, 0);
            assert_eq!(RegOverridePredefKey(HKCR, h), 0);
            Self { subkey, handle: h }
        }
    }

    impl Drop for ScopedHkcr {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKCR, null_mut());
                let _ = RegCloseKey(self.handle);
                let _ = RegDeleteTreeW(HKCU, to_wide_z(&self.subkey).as_ptr());
            }
        }
    }

    unsafe fn query_hkcr_sz(sub: &str, name: &str) -> Option<String> {
        let key = RegKeyHandle::open(HKCR, sub).ok()??;
        key.read(name).ok()??.as_sz_string()
    }

    #[test]
    fn metadata_validates_narrow_concrete_classes_and_rejects_unsupported() {
        let mvid = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];

        // 1. Positive assembly with default ProgId, custom ProgId, suppressed ProgId,
        //    and non-registrable types (non-public, abstract, interface, generic,
        //    missing default ctor, [ComVisible(false)]).
        let mut b = MdBuilder::new("DemoAsm", [2, 3, 4, 5], "v4.0.30319", mvid);
        let tr_obj = b.add_type_ref("System", "Object");
        let tr_guid = b.add_type_ref("System.Runtime.InteropServices", "GuidAttribute");
        let tr_progid = b.add_type_ref("System.Runtime.InteropServices", "ProgIdAttribute");
        let tr_comvis = b.add_type_ref("System.Runtime.InteropServices", "ComVisibleAttribute");
        let mr_guid = b.add_attr_ctor(tr_guid);
        let mr_progid = b.add_attr_ctor(tr_progid);
        let mr_comvis = b.add_attr_ctor(tr_comvis);

        // Concrete public class with default ProgId
        let t_widget = b.add_type(0x0010_0001, "DemoNs", "Widget", tr_obj);
        b.add_default_ctor();
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_widget),
            mr_guid,
            &MdBuilder::str_blob(Some("11223344-5566-7788-99aa-bbccddeeff01")),
        );

        // Concrete public class with custom ProgId
        let t_gadget = b.add_type(0x0010_0001, "DemoNs", "Gadget", tr_obj);
        b.add_default_ctor();
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_gadget),
            mr_guid,
            &MdBuilder::str_blob(Some("{11223344-5566-7788-99aa-bbccddeeff02}")),
        );
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_gadget),
            mr_progid,
            &MdBuilder::str_blob(Some("Custom.Gadget.1")),
        );

        // Concrete public class with empty ProgId (suppresses ProgId keys)
        let t_noprog = b.add_type(0x0010_0001, "DemoNs", "NoProg", tr_obj);
        b.add_default_ctor();
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_noprog),
            mr_guid,
            &MdBuilder::str_blob(Some("11223344-5566-7788-99aa-bbccddeeff03")),
        );
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_noprog),
            mr_progid,
            &MdBuilder::str_blob(Some("")),
        );

        // Skipped: [ComVisible(false)]
        let t_hidden = b.add_type(0x0010_0001, "DemoNs", "Hidden", tr_obj);
        b.add_default_ctor();
        b.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_hidden),
            mr_comvis,
            &MdBuilder::bool_blob(false),
        );

        // Skipped: non-public, abstract, interface, no default ctor, generic
        let _t_internal = b.add_type(0x0010_0000, "DemoNs", "InternalOnly", tr_obj);
        b.add_default_ctor();
        let _t_abstract = b.add_type(0x0010_0081, "DemoNs", "AbstractOnly", tr_obj);
        b.add_default_ctor();
        let _t_iface = b.add_type(0x0000_00A1, "DemoNs", "IFace", 0);
        let _t_noctor = b.add_type(0x0010_0001, "DemoNs", "NoDefaultCtor", tr_obj);
        b.add_method(0x1886, ".ctor", &[0x20, 0x01, 0x01, 0x08]); // .ctor(int32)
        let t_gen = b.add_type(0x0010_0001, "DemoNs", "Box`1", tr_obj);
        b.add_default_ctor();
        let tp = b.add_str("T");
        b.generic_params.push(((t_gen << 1) | 0, tp));

        let md = b.build_bsjb();
        let plan = analyze_assembly_metadata((1, 2), &md).unwrap();
        assert_eq!(
            plan.identity.assembly_full_name,
            "DemoAsm, Version=2.3.4.5, Culture=neutral, PublicKeyToken=null"
        );
        assert_eq!(plan.identity.assembly_version, "2.3.4.5");
        assert_eq!(plan.identity.runtime_version, "v4.0.30319");
        assert_eq!(plan.classes.len(), 3);
        assert_eq!(
            plan.classes[0],
            ClassEntry {
                clsid: "{11223344-5566-7788-99AA-BBCCDDEEFF01}".into(),
                class_name: "DemoNs.Widget".into(),
                prog_id: Some("DemoNs.Widget".into()),
            }
        );
        assert_eq!(
            plan.classes[1],
            ClassEntry {
                clsid: "{11223344-5566-7788-99AA-BBCCDDEEFF02}".into(),
                class_name: "DemoNs.Gadget".into(),
                prog_id: Some("Custom.Gadget.1".into()),
            }
        );
        assert_eq!(
            plan.classes[2],
            ClassEntry {
                clsid: "{11223344-5566-7788-99AA-BBCCDDEEFF03}".into(),
                class_name: "DemoNs.NoProg".into(),
                prog_id: None,
            }
        );

        // 2. Reject [ComRegisterFunction] on private static method
        let mut cb = MdBuilder::new("CbAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        let tr_obj = cb.add_type_ref("System", "Object");
        let tr_guid = cb.add_type_ref("System.Runtime.InteropServices", "GuidAttribute");
        let tr_regfn = cb.add_type_ref(
            "System.Runtime.InteropServices",
            "ComRegisterFunctionAttribute",
        );
        let mr_guid = cb.add_attr_ctor(tr_guid);
        let mr_regfn = cb.add_attr_ctor(tr_regfn);
        let t_cb = cb.add_type(0x0010_0001, "DemoNs", "WithCb", tr_obj);
        cb.add_default_ctor();
        let m_reg = cb.add_method(0x0011, "OnReg", &[0x00, 0x01, 0x01, 0x0E]);
        cb.add_ca_coded(
            MdBuilder::ca_parent_typedef(t_cb),
            mr_guid,
            &MdBuilder::str_blob(Some("11223344-5566-7788-99aa-bbccddeeff10")),
        );
        cb.add_ca_coded(MdBuilder::ca_parent_method(m_reg), mr_regfn, &[1, 0, 0, 0]);
        assert_eq!(
            analyze_assembly_metadata((1, 3), &cb.build_bsjb()).unwrap_err(),
            COR_E_NOTSUPPORTED
        );

        // 3. Reject missing explicit [GuidAttribute]
        let mut noguid = MdBuilder::new("NoGuidAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        let tr_obj = noguid.add_type_ref("System", "Object");
        let _t = noguid.add_type(0x0010_0001, "DemoNs", "NoGuid", tr_obj);
        noguid.add_default_ctor();
        assert_eq!(
            analyze_assembly_metadata((1, 4), &noguid.build_bsjb()).unwrap_err(),
            COR_E_NOTSUPPORTED
        );

        // 4. Reject COM-visible ValueType
        let mut vt = MdBuilder::new("ValAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        let tr_vt = vt.add_type_ref("System", "ValueType");
        let _t = vt.add_type(0x0010_0109, "DemoNs", "MyStruct", tr_vt);
        assert_eq!(
            analyze_assembly_metadata((1, 5), &vt.build_bsjb()).unwrap_err(),
            COR_E_NOTSUPPORTED
        );

        // 5. Reject [PrimaryInteropAssembly]
        let mut pia = MdBuilder::new("PiaAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        let tr_pia = pia.add_type_ref(
            "System.Runtime.InteropServices",
            "PrimaryInteropAssemblyAttribute",
        );
        let mr_pia = pia.add_attr_ctor(tr_pia);
        pia.add_ca_coded(
            MdBuilder::ca_parent_assembly(),
            mr_pia,
            &[1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        assert_eq!(
            analyze_assembly_metadata((1, 6), &pia.build_bsjb()).unwrap_err(),
            COR_E_NOTSUPPORTED
        );

        // 6. Reject multi-file / exported-type assemblies.
        let mut mf = MdBuilder::new("MultiFileAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        mf.extra_files = 1;
        assert_eq!(
            analyze_assembly_metadata((1, 8), &mf.build_bsjb()).unwrap_err(),
            COR_E_NOTSUPPORTED
        );

        // 7. [assembly: ComVisible(false)] -> 0 registrable classes succeeds!
        let mut invis = MdBuilder::new("InvisAsm", [1, 0, 0, 0], "v4.0.30319", mvid);
        let tr_obj = invis.add_type_ref("System", "Object");
        let tr_cv = invis.add_type_ref("System.Runtime.InteropServices", "ComVisibleAttribute");
        let mr_cv = invis.add_attr_ctor(tr_cv);
        invis.add_ca_coded(
            MdBuilder::ca_parent_assembly(),
            mr_cv,
            &MdBuilder::bool_blob(false),
        );
        let _t = invis.add_type(0x0010_0001, "DemoNs", "DefaultHidden", tr_obj);
        invis.add_default_ctor();
        let empty_plan = analyze_assembly_metadata((1, 7), &invis.build_bsjb()).unwrap();
        assert!(empty_plan.classes.is_empty());
    }

    #[test]
    fn registration_lifecycle_collision_and_identity_pinning() {
        unsafe {
            let _hkcr = ScopedHkcr::new("lifecycle");

            let plan_a = AssemblyPlan {
                identity: ModuleIdentity {
                    file_id: (100, 200),
                    mvid: [0xAA; 16],
                    metadata_sha256: [0x11; 32],
                    assembly_full_name:
                        "UnitDemo, Version=1.2.3.4, Culture=neutral, PublicKeyToken=null".into(),
                    assembly_version: "1.2.3.4".into(),
                    runtime_version: "v4.0.30319".into(),
                },
                classes: vec![
                    ClassEntry {
                        clsid: "{AABBCCDD-1122-3344-5566-778899001122}".into(),
                        class_name: "UnitNs.Alpha".into(),
                        prog_id: Some("UnitNs.Alpha".into()),
                    },
                    ClassEntry {
                        clsid: "{AABBCCDD-1122-3344-5566-778899001123}".into(),
                        class_name: "UnitNs.Beta".into(),
                        prog_id: None,
                    },
                ],
            };

            let mut readonly = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKCU,
                    to_wide_z(&_hkcr.subkey).as_ptr(),
                    0,
                    0x20019,
                    &mut readonly
                ),
                0
            );
            assert_eq!(RegOverridePredefKey(HKCR, readonly), 0);
            assert_eq!(RegCloseKey(readonly), 0);
            assert_eq!(apply_registration(&plan_a), Err(E_ACCESSDENIED));
            assert!(!key_exists(HKCR, "UnitNs.Alpha").unwrap());
            assert_eq!(RegOverridePredefKey(HKCR, _hkcr.handle), 0);
            assert_eq!(apply_registration(&plan_a), Ok(()));
            // Verify exact Microsoft Reference Source entries.
            let c1 = r"CLSID\{AABBCCDD-1122-3344-5566-778899001122}";
            let inproc = format!(r"{c1}\InprocServer32");
            let ver = format!(r"{inproc}\1.2.3.4");
            assert_eq!(query_hkcr_sz(c1, "").as_deref(), Some("UnitNs.Alpha"));
            assert_eq!(query_hkcr_sz(&inproc, "").as_deref(), Some("mscoree.dll"));
            assert_eq!(
                query_hkcr_sz(&inproc, "ThreadingModel").as_deref(),
                Some("Both")
            );
            assert_eq!(
                query_hkcr_sz(&inproc, "Class").as_deref(),
                Some("UnitNs.Alpha")
            );
            assert_eq!(
                query_hkcr_sz(&inproc, "Assembly").as_deref(),
                Some("UnitDemo, Version=1.2.3.4, Culture=neutral, PublicKeyToken=null")
            );
            assert_eq!(
                query_hkcr_sz(&inproc, "RuntimeVersion").as_deref(),
                Some("v4.0.30319")
            );
            assert_eq!(query_hkcr_sz(&inproc, "CodeBase"), None);
            assert_eq!(
                query_hkcr_sz(&ver, "Class").as_deref(),
                Some("UnitNs.Alpha")
            );
            assert_eq!(
                query_hkcr_sz(&ver, "RuntimeVersion").as_deref(),
                Some("v4.0.30319")
            );
            assert_eq!(
                query_hkcr_sz(&format!(r"{c1}\ProgId"), "").as_deref(),
                Some("UnitNs.Alpha")
            );
            assert!(key_exists(
                HKCR,
                &format!(r"{c1}\Implemented Categories\{MANAGED_CATEGORY_GUID}")
            )
            .unwrap());
            assert_eq!(
                query_hkcr_sz("UnitNs.Alpha", "").as_deref(),
                Some("UnitNs.Alpha")
            );
            assert_eq!(
                query_hkcr_sz(r"UnitNs.Alpha\CLSID", "").as_deref(),
                Some("{AABBCCDD-1122-3344-5566-778899001122}")
            );
            assert_eq!(
                query_hkcr_sz(
                    &format!(r"Component Categories\{MANAGED_CATEGORY_GUID}"),
                    "0"
                )
                .as_deref(),
                Some(".NET Category")
            );
            // Beta suppressed ProgId: no ProgId subkey or root key.
            assert!(
                !key_exists(HKCR, r"CLSID\{AABBCCDD-1122-3344-5566-778899001123}\ProgId").unwrap()
            );
            assert!(!key_exists(HKCR, "UnitNs.Beta").unwrap());

            // Cross-API verification: GetRequestedRuntimeVersionForCLSID, CLSIDFromProgID, ProgIDFromCLSID.
            let mut resolved_clsid = [0u8; 16];
            assert_eq!(
                CLSIDFromProgID(
                    to_wide_z("UnitNs.Alpha").as_ptr(),
                    resolved_clsid.as_mut_ptr()
                ),
                S_OK
            );
            let guid_val: Guid = std::ptr::read_unaligned(resolved_clsid.as_ptr().cast());
            let mut rt_buf = [0u16; 64];
            let mut rt_bytes = 0u32;
            assert_eq!(
                GetRequestedRuntimeVersionForCLSID(
                    &guid_val,
                    rt_buf.as_mut_ptr(),
                    rt_buf.len() as u32,
                    &mut rt_bytes,
                    0,
                ),
                S_OK
            );
            assert_eq!(read_wide_z(rt_buf.as_ptr(), rt_buf.len()), "v4.0.30319");
            let mut pid_out = null_mut();
            assert_eq!(ProgIDFromCLSID(&guid_val, &mut pid_out), S_OK);
            assert_eq!(read_wide_z(pid_out, 64), "UnitNs.Alpha");
            CoTaskMemFree(pid_out.cast());

            // Idempotent re-register with identical module identity succeeds.
            assert_eq!(apply_registration(&plan_a), Ok(()));

            // Impostor with different file identity / MVID cannot overwrite or unregister.
            let mut plan_impostor = plan_a.clone();
            plan_impostor.identity.file_id = (100, 201);
            plan_impostor.identity.mvid = [0xBB; 16];
            assert_eq!(
                apply_registration(&plan_impostor),
                Err(COR_E_INVALIDOPERATION)
            );
            assert_eq!(apply_unregistration(&plan_impostor), Err(E_ACCESSDENIED));
            assert_eq!(query_hkcr_sz(&inproc, "").as_deref(), Some("mscoree.dll"));

            // Atomic collision refusal: free class + pre-existing foreign class writes neither.
            let foreign_clsid = "{AABBCCDD-1122-3344-5566-778899009999}";
            let (fk, _) =
                RegKeyHandle::create(HKCR, &format!(r"CLSID\{foreign_clsid}\InprocServer32"))
                    .unwrap();
            fk.set("", Some(&RegVal::sz("foreign.dll"))).unwrap();
            drop(fk);

            let plan_collide = AssemblyPlan {
                identity: ModuleIdentity {
                    file_id: (100, 300),
                    mvid: [0xCC; 16],
                    metadata_sha256: [0x22; 32],
                    assembly_full_name:
                        "CollideAsm, Version=1.0.0.0, Culture=neutral, PublicKeyToken=null".into(),
                    assembly_version: "1.0.0.0".into(),
                    runtime_version: "v4.0.30319".into(),
                },
                classes: vec![
                    ClassEntry {
                        clsid: "{AABBCCDD-1122-3344-5566-778899008888}".into(),
                        class_name: "Collide.First".into(),
                        prog_id: Some("Collide.First".into()),
                    },
                    ClassEntry {
                        clsid: foreign_clsid.into(),
                        class_name: "Collide.Second".into(),
                        prog_id: Some("Collide.Second".into()),
                    },
                ],
            };
            assert_eq!(
                apply_registration(&plan_collide),
                Err(COR_E_INVALIDOPERATION)
            );
            assert!(!key_exists(HKCR, r"CLSID\{AABBCCDD-1122-3344-5566-778899008888}").unwrap());
            assert!(!key_exists(HKCR, "Collide.First").unwrap());
            assert_eq!(
                query_hkcr_sz(&format!(r"CLSID\{foreign_clsid}\InprocServer32"), "").as_deref(),
                Some("foreign.dll")
            );
            // External registration must also not be deleted by unregister.
            assert_eq!(apply_unregistration(&plan_collide), Err(E_ACCESSDENIED));
            assert_eq!(
                query_hkcr_sz(&format!(r"CLSID\{foreign_clsid}\InprocServer32"), "").as_deref(),
                Some("foreign.dll")
            );

            // External tampering of an owned registration blocks both re-register and unregister.
            let (inproc_h, _) = RegKeyHandle::create(HKCR, &inproc).unwrap();
            inproc_h.set("", Some(&RegVal::sz("hijack.dll"))).unwrap();
            assert_eq!(apply_registration(&plan_a), Err(COR_E_INVALIDOPERATION));
            assert_eq!(apply_unregistration(&plan_a), Err(E_ACCESSDENIED));
            assert_eq!(query_hkcr_sz(&inproc, "").as_deref(), Some("hijack.dll"));
            // Restore original value before positive unregister.
            inproc_h.set("", Some(&RegVal::sz("mscoree.dll"))).unwrap();
            drop(inproc_h);

            let extra_version = format!(r"{inproc}\5.0.0.0");
            drop(RegKeyHandle::create(HKCR, &extra_version).unwrap());
            assert_eq!(apply_unregistration(&plan_a), Err(E_ACCESSDENIED));
            assert!(key_exists(HKCR, &extra_version).unwrap());
            assert!(key_exists(HKCR, &ver).unwrap());
            assert_eq!(RegDeleteTreeW(HKCR, to_wide_z(&extra_version).as_ptr()), 0);

            // Positive unregister of plan_a cleans all owned keys while leaving foreign_clsid intact.
            assert_eq!(apply_unregistration(&plan_a), Ok(()));
            assert!(!key_exists(HKCR, c1).unwrap());
            assert!(!key_exists(HKCR, "UnitNs.Alpha").unwrap());
            assert!(!key_exists(HKCR, r"CLSID\{AABBCCDD-1122-3344-5566-778899001123}").unwrap());
            assert_eq!(
                GetRequestedRuntimeVersionForCLSID(
                    &guid_val,
                    rt_buf.as_mut_ptr(),
                    rt_buf.len() as u32,
                    &mut rt_bytes,
                    0,
                ),
                REGDB_E_CLASSNOTREG
            );
            assert_eq!(
                query_hkcr_sz(&format!(r"CLSID\{foreign_clsid}\InprocServer32"), "").as_deref(),
                Some("foreign.dll")
            );
            // Second unregister on absent keys is an idempotent S_OK no-op.
            assert_eq!(apply_unregistration(&plan_a), Ok(()));

            // A recreated empty leaf looks identical but is no longer ours.
            assert_eq!(apply_registration(&plan_a), Ok(()));
            let leaf = format!(r"{c1}\Implemented Categories\{MANAGED_CATEGORY_GUID}");
            assert_eq!(RegDeleteTreeW(HKCR, to_wide_z(&leaf).as_ptr()), 0);
            drop(RegKeyHandle::create(HKCR, &leaf).unwrap());
            assert_eq!(apply_unregistration(&plan_a), Err(E_ACCESSDENIED));
            assert_eq!(apply_registration(&plan_a), Err(COR_E_INVALIDOPERATION));
            assert!(key_exists(HKCR, &leaf).unwrap());
            assert_eq!(query_hkcr_sz(&inproc, "").as_deref(), Some("mscoree.dll"));

            // Invalid/tagged handles and failed shim binding.
            assert_eq!(workstation_ee_dll_register_server(null_mut()), E_HANDLE);
            assert_eq!(workstation_ee_dll_unregister_server(null_mut()), E_HANDLE);
            assert_eq!(
                workstation_ee_dll_register_server(0x1001usize as HMODULE),
                E_HANDLE
            );
            assert_eq!(shim_with_bind(|| Err(E_FAIL), null_mut(), false), E_FAIL);
            assert_eq!(shim_with_bind(|| Ok(()), null_mut(), false), E_HANDLE);
            assert_eq!(EEDllRegisterServer(null_mut()), E_HANDLE);
            assert_eq!(EEDllUnregisterServer(null_mut()), E_HANDLE);
        }
    }
}
