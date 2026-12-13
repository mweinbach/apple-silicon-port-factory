//! Fake PE images for builtin (Rust-implemented) DLLs.
//!
//! On Windows an `HMODULE` is the base of a mapped PE image, and some code
//! resolves exports by walking `IMAGE_EXPORT_DIRECTORY` itself instead of
//! calling `GetProcAddress` (Streamline's `sl.interposer` does this for
//! `dxgi.dll`/`d3d12.dll`, see `third_party/streamline/source/core/
//! sl.interposer/hook.cpp`, `enumerateModuleExports`). So every builtin
//! module gets a small image:
//!
//! ```text
//! +0x0000  headers   DOS + NT headers, 2 section headers, export data dir
//! +0x1000  .rdata    IMAGE_EXPORT_DIRECTORY, AddressOfFunctions,
//!                    AddressOfNames (sorted, for binary search),
//!                    AddressOfNameOrdinals, DLL name + export name strings
//! +N       .text     one 16-byte thunk per code export:
//!                    `jmp qword ptr [rip+0]` + absolute target + int3 pad
//! ```
//!
//! EAT entries are 32-bit RVAs, and our implementations live in the loader
//! binary (anywhere in the 64-bit address space), hence the thunks. They
//! also keep every guest-visible function pointer in guest-protectable
//! memory: code that `VirtualProtect`s and patches an export's first bytes
//! (detours, Streamline's `restoreOriginalCode`) touches the thunk page,
//! never host `__TEXT`. Data exports cannot go through a thunk; they get a
//! direct unsigned RVA to the original storage. The ARM64 loader places
//! data-bearing images in a dedicated non-executable reservation below that
//! storage. The provider remains the sole owner of the data, which is
//! outside the synthetic image and its section protections.
//!
//! Explicit ordinals stay fixed. Synthetic ordinals for named functions
//! start above every declared fixed slot, including unimplemented ones.

use std::collections::BTreeMap;

#[path = "builtin_image/ordinal_limits.rs"]
mod ordinal_limits;
#[path = "builtin_image/placement.rs"]
mod placement;

pub(crate) use placement::map_image;

/// A raw export walker must never find an unrelated named function at a
/// known, unsupported ordinal. Reserve slots from all literal DLLs that
/// route to the same builtin provider. Runtime alias overrides are local
/// configuration and must not change the built-in layout between processes.
fn fixed_ordinal_limit(dll_name: &str) -> u32 {
    use std::sync::OnceLock;
    static LIMITS: OnceLock<BTreeMap<String, u16>> = OnceLock::new();
    let limits = LIMITS.get_or_init(|| {
        let mut limits = BTreeMap::<String, u16>::new();
        for &(dll, max) in ordinal_limits::FIXED_ORDINAL_LIMITS {
            let provider = port_manifest::canonical_dll(dll);
            let value = limits.entry(provider).or_default();
            *value = (*value).max(max);
        }
        limits
    });
    let provider = port_manifest::canonical_dll(&pe_image::normalize_dll_name(dll_name));
    u32::from(limits.get(&provider).copied().unwrap_or(0))
}

pub const PAGE: usize = 0x1000;
pub const THUNK_SIZE: usize = 16;

/// One export to place into the image.
#[derive(Clone, Debug)]
pub struct ImageExport {
    pub name: Option<String>,
    /// Fixed slots in declaration order. The first one owns the name and
    /// additional slots share its address without duplicating the thunk.
    pub ordinals: Vec<u16>,
    pub target: usize,
    /// Code exports get a thunk; data exports a direct RVA.
    pub is_code: bool,
}

/// Result of laying out an image.
pub struct BuiltImage {
    pub bytes: Vec<u8>,
    /// Size in memory (page aligned).
    pub size: usize,
    /// `.text` range [start, end) as RVAs (executable pages).
    pub text: (usize, usize),
    /// Export name -> absolute address that `GetProcAddress` should return.
    pub by_name: BTreeMap<String, usize>,
    /// Ordinal -> absolute address.
    pub by_ordinal: BTreeMap<u16, usize>,
    /// Thunk address -> export name (for symbolization).
    pub thunk_names: BTreeMap<usize, String>,
    /// Data exports that could not be expressed as an RVA (outside 4 GB).
    pub unreachable_data: Vec<String>,
    /// Optional 8-byte `Wow64PrepareForException` pointer slot inside `ntdll.dll`'s
    /// `.mrdata` section (referenced by `KiUserExceptionDispatcher`).
    pub wow64_prepare_slot: Option<usize>,
}

fn align(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

struct W<'a>(&'a mut Vec<u8>);
impl W<'_> {
    fn u16(&mut self, o: usize, v: u16) {
        self.0[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, o: usize, v: u32) {
        self.0[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, o: usize, v: u64) {
        self.0[o..o + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, o: usize, b: &[u8]) {
        self.0[o..o + b.len()].copy_from_slice(b);
    }
}

/// Lay out a builtin image for `dll_name` mapped at `base`.
pub fn build(dll_name: &str, base: usize, exports: &[ImageExport]) -> BuiltImage {
    // ---- ordinal assignment ---------------------------------------------
    let mut exps: Vec<ImageExport> = Vec::new();
    {
        let mut seen = std::collections::HashSet::new();
        for e in exports {
            if let Some(n) = &e.name {
                if !seen.insert(n.clone()) {
                    continue;
                }
            }
            exps.push(e.clone());
        }
    }
    exps.sort_by(|a, b| a.name.cmp(&b.name));
    let fixed = exps.iter().flat_map(|e| e.ordinals.iter().copied()).map(u32::from);
    let limit = fixed_ordinal_limit(dll_name);
    let ord_base = fixed.clone().min().unwrap_or(limit + 1).max(1);
    let mut next = fixed.max().unwrap_or(0).max(limit) + 1;
    let ords: Vec<u32> = exps.iter().map(|e| {
        e.ordinals.first().copied().map(u32::from).unwrap_or_else(|| {
            let auto = next;
            next += 1;
            auto
        })
    }).collect();
    // Even a trailing alias with no name needs a physical EAT slot.
    let n_funcs = (next - ord_base) as usize;
    let named: Vec<usize> = (0..exps.len()).filter(|&i| exps[i].name.is_some()).collect(); // already sorted by name

    // ---- .rdata layout ----------------------------------------------------
    let rdata = PAGE;
    let dir = rdata;
    let funcs = dir + 40;
    let names = funcs + 4 * n_funcs;
    let name_ords = names + 4 * named.len();
    let mut strings = align(name_ords + 2 * named.len(), 4);
    let dll_name_rva = strings;
    strings += dll_name.len() + 1;
    let mut name_rvas = Vec::with_capacity(named.len());
    for &i in &named {
        name_rvas.push(strings);
        strings += exps[i].name.as_ref().unwrap().len() + 1;
    }
    let export_end = strings;
    let text = align(export_end, PAGE);
    let is_ntdll = dll_name.eq_ignore_ascii_case("ntdll.dll");
    let code = exps.iter().filter(|e| e.is_code);
    let n_code = if is_ntdll {
        code.count()
    } else {
        code.map(|e| e.target).collect::<std::collections::HashSet<_>>().len()
    };
    let text_end = text + align((n_code * THUNK_SIZE).max(1), PAGE);
    let mrdata = text_end;
    let size = if is_ntdll { mrdata + PAGE } else { text_end };

    let mut img = vec![0u8; size];
    let mut by_name = BTreeMap::new();
    let mut by_ordinal = BTreeMap::new();
    let mut thunk_names = BTreeMap::new();
    let mut unreachable_data = Vec::new();
    {
        let mut w = W(&mut img);
        // ---- headers ------------------------------------------------------
        w.u16(0, 0x5A4D); // MZ
        w.u32(0x3C, 0x80);
        w.u32(0x80, 0x0000_4550); // PE\0\0
        let fh = 0x84;
        w.u16(fh, 0x8664); // AMD64
        w.u16(fh + 2, if is_ntdll { 3 } else { 2 }); // sections
        w.u16(fh + 16, 0xF0); // SizeOfOptionalHeader
        w.u16(fh + 18, 0x2022); // EXECUTABLE | LARGE_ADDRESS_AWARE | DLL
        let oh = fh + 20;
        w.u16(oh, 0x20B);
        w.u32(oh + 4, (text_end - text) as u32); // SizeOfCode
        w.u32(oh + 8, (text - rdata + if is_ntdll { PAGE } else { 0 }) as u32); // SizeOfInitializedData
        w.u32(oh + 20, text as u32); // BaseOfCode
        w.u64(oh + 24, base as u64);
        w.u32(oh + 32, PAGE as u32); // SectionAlignment
        w.u32(oh + 36, PAGE as u32); // FileAlignment (= section alignment: file layout == memory layout)
        w.u16(oh + 40, 10); // OS version
        w.u16(oh + 48, 10); // subsystem version
        w.u32(oh + 56, size as u32); // SizeOfImage
        w.u32(oh + 60, PAGE as u32); // SizeOfHeaders
        w.u16(oh + 68, 3); // subsystem: console
        w.u16(oh + 70, 0x0160); // DllCharacteristics: HIGH_ENTROPY_VA | DYNAMIC_BASE | NX_COMPAT
        w.u32(oh + 108, 16); // NumberOfRvaAndSizes
        // DataDirectory[0] = export
        w.u32(oh + 112, dir as u32);
        w.u32(oh + 116, (export_end - dir) as u32);
        // Section headers.
        let sh = oh + 0xF0;
        let mut sect = |i: usize, name: &[u8], rva: usize, len: usize, ch: u32| {
            let s = sh + i * 40;
            w.bytes(s, name);
            w.u32(s + 8, len as u32); // VirtualSize
            w.u32(s + 12, rva as u32);
            w.u32(s + 16, align(len, PAGE) as u32); // SizeOfRawData
            w.u32(s + 20, rva as u32); // PointerToRawData
            w.u32(s + 36, ch);
        };
        sect(0, b".rdata", rdata, export_end - rdata, 0x4000_0040); // INITIALIZED_DATA | READ
        sect(1, b".text", text, n_code * THUNK_SIZE, 0x6000_0020); // CODE | EXECUTE | READ
        if is_ntdll {
            sect(2, b".mrdata", mrdata, PAGE, 0x4000_0040); // INITIALIZED_DATA | READ (Wow64PrepareForException slot)
        }

        // ---- export directory ---------------------------------------------
        w.u32(dir + 12, dll_name_rva as u32);
        w.u32(dir + 16, ord_base);
        w.u32(dir + 20, n_funcs as u32);
        w.u32(dir + 24, named.len() as u32);
        w.u32(dir + 28, funcs as u32);
        w.u32(dir + 32, names as u32);
        w.u32(dir + 36, name_ords as u32);
        w.bytes(dll_name_rva, dll_name.as_bytes());
        let mut thunk = text;
        let mut code_rvas = BTreeMap::new();
        for (i, e) in exps.iter().enumerate() {
            let idx = (ords[i] - ord_base) as usize;
            // Named aliases have independent ordinal slots but one function
            // address. NTDLL thunks carry name-specific instructions.
            let (addr, rva) = if !e.is_code {
                let rva = match e.target.checked_sub(base) {
                    // Outside our own allocation, in particular outside the
                    // export directory (which PE parsers treat as forwarders).
                    Some(r) if r >= size && r <= u32::MAX as usize => r as u32,
                    _ => {
                        unreachable_data.push(e.name.clone().unwrap_or_else(|| format!("#{}", ords[i])));
                        0
                    }
                };
                (e.target, rva)
            } else if let Some(&rva) = code_rvas.get(&e.target) {
                (base + rva as usize, rva)
            } else {
                // On native ARM64 (`aarch64`), emit authentic Windows 10 x64 stubs in
                // `ntdll.dll`:
                // - Syscall exports get `mov r10, rcx; mov eax, <SSN>; syscall; ret`
                //   so anti-tamper / SSN-extraction checks see unhooked ntdll bytes.
                // - `KiUserExceptionDispatcher` gets the canonical Windows 10 x64
                //   `cld; mov rax, [rip + Wow64PrepareForException]; test rax, rax; jz +2; call rax; ret`
                //   pointing into `.mrdata` so user-mode exception dispatch hooks work.
                // Direct calls still fast-path into Rust via `register_native_va`.
                #[cfg(not(target_arch = "x86_64"))]
                let is_ki_user_exc = is_ntdll && e.name.as_deref() == Some("KiUserExceptionDispatcher");
                #[cfg(target_arch = "x86_64")]
                let is_ki_user_exc = false;
                #[cfg(not(target_arch = "x86_64"))]
                let ntdll_ssn = if is_ntdll {
                    e.name.as_deref().and_then(win32_rt::ntsyscall::lookup_ssn_by_name)
                } else {
                    None
                };
                #[cfg(target_arch = "x86_64")]
                let ntdll_ssn: Option<u32> = None;
                if is_ki_user_exc {
                    let disp = (mrdata as isize - (thunk as isize + 8)) as i32;
                    let d = disp.to_le_bytes();
                    w.bytes(
                        thunk,
                        &[
                            0xFC, // cld
                            0x48, 0x8B, 0x05, d[0], d[1], d[2], d[3], // mov rax, [rip + disp32]
                            0x48, 0x85, 0xC0, // test rax, rax
                            0x74, 0x02, // jz +2
                            0xFF, 0xD0, // call rax
                            0xC3, // ret
                        ],
                    );
                } else if let Some(ssn) = ntdll_ssn {
                    let stub = win32_rt::ntsyscall::encode_ntdll_syscall_stub(ssn);
                    w.bytes(thunk, &stub);
                } else {
                    #[cfg(target_arch = "x86_64")]
                    {
                        // jmp qword ptr [rip+0]; dq target; int3 int3
                        w.bytes(thunk, &[0xFF, 0x25, 0, 0, 0, 0]);
                        w.u64(thunk + 6, e.target as u64);
                        w.bytes(thunk + 14, &[0xCC, 0xCC]);
                    }
                    #[cfg(not(target_arch = "x86_64"))]
                    {
                        // On ARM64, direct calls dispatch via `register_native_address(thunk_va, host_fn)`.
                        // Avoid `FF 25 <rip+0> <host_arm64_ptr>` here: guest import-forwarder /
                        // hook scanners follow `jmp [rip+disp32]` thunks and try to resolve the
                        // target inside PEB->Ldr, crashing on the non-PE Mach-O host pointer.
                        w.bytes(
                            thunk,
                            &[
                                0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
                                0x48, 0x83, 0xC4, 0x28, // add rsp, 0x28
                                0xC3, // ret
                                0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
                            ],
                        );
                    }
                }
                let rva = thunk as u32;
                if !is_ntdll {
                    code_rvas.insert(e.target, rva);
                }
                let a = base + thunk;
                thunk += THUNK_SIZE;
                #[cfg(not(target_arch = "x86_64"))]
                if base != 0 {
                    x86_runtime::exe::register_native_address(a as u64, e.target);
                }
                (a, rva)
            };
            w.u32(funcs + 4 * idx, rva);
            if let Some(n) = &e.name {
                by_name.insert(n.clone(), addr);
                if e.is_code {
                    thunk_names.entry(addr).or_insert_with(|| n.clone());
                }
            } else if e.is_code {
                thunk_names.entry(addr).or_insert_with(|| format!("#{}", ords[i]));
            }
            // Only declared ordinals are resolvable: auto-assigned ones exist
            // in the EAT but do not match real Windows numbering, so an
            // ordinal import of something we lack must still trap.
            for &o in &e.ordinals {
                by_ordinal.insert(o, addr);
                let alias_idx = (u32::from(o) - ord_base) as usize;
                if alias_idx != idx {
                    w.u32(funcs + 4 * alias_idx, rva);
                }
            }
        }
        for (k, &i) in named.iter().enumerate() {
            let n = exps[i].name.as_ref().unwrap();
            w.u32(names + 4 * k, name_rvas[k] as u32);
            w.u16(name_ords + 2 * k, (ords[i] - ord_base) as u16);
            w.bytes(name_rvas[k], n.as_bytes());
        }
    }
    BuiltImage {
        bytes: img,
        size,
        text: (text, text_end),
        by_name,
        by_ordinal,
        thunk_names,
        unreachable_data,
        wow64_prepare_slot: (is_ntdll && base != 0).then_some(base + mrdata),
    }
}

// ---------------------------------------------------------------------------
// Host introspection: is an address code, and where is the host binary?
// ---------------------------------------------------------------------------

/// `__TEXT` ranges of host Mach-O images, cached per image base.
fn text_range_of(fbase: usize) -> Option<(usize, usize)> {
    use std::sync::Mutex;
    static CACHE: Mutex<BTreeMap<usize, Option<(usize, usize)>>> = Mutex::new(BTreeMap::new());
    let mut c = CACHE.lock().unwrap();
    *c.entry(fbase).or_insert_with(|| unsafe { parse_text_segment(fbase) })
}

/// Walk the Mach-O load commands of the image at `fbase` for the
/// `__TEXT,__text` section (immutable statics live in `__TEXT,__const`, so
/// the whole segment would misclassify data as code).
unsafe fn parse_text_segment(fbase: usize) -> Option<(usize, usize)> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    let rd32 = |a: usize| std::ptr::read_unaligned(a as *const u32);
    let rd64 = |a: usize| std::ptr::read_unaligned(a as *const u64);
    if rd32(fbase) != MH_MAGIC_64 {
        return None;
    }
    let ncmds = rd32(fbase + 16);
    let mut lc = fbase + 32;
    let mut seg_vmaddr = None;
    let mut text = None;
    for _ in 0..ncmds {
        let cmd = rd32(lc);
        let size = rd32(lc + 4) as usize;
        if cmd == LC_SEGMENT_64 {
            let name = std::slice::from_raw_parts((lc + 8) as *const u8, 16);
            if name.starts_with(b"__TEXT\0") {
                seg_vmaddr = Some(rd64(lc + 24));
                let nsects = rd32(lc + 64) as usize;
                for i in 0..nsects {
                    let sect = lc + 72 + i * 80;
                    let sname = std::slice::from_raw_parts(sect as *const u8, 16);
                    if sname.starts_with(b"__text\0") {
                        text = Some((rd64(sect + 32), rd64(sect + 40)));
                    }
                }
            }
        }
        if size == 0 {
            break;
        }
        lc += size;
    }
    let (addr, len) = text?;
    let slide = fbase as u64 - seg_vmaddr?;
    Some(((addr + slide) as usize, (addr + slide + len) as usize))
}

/// Test the host's exact `__TEXT,__text` section before consulting dyld.
/// Most builtin functions live there. A symbol lookup per export can cost
/// seconds on large runners. Data and other sections (including static
/// translations) still go through the normal image and section checks.
pub fn is_host_code(addr: usize) -> bool {
    host_text_range().is_some_and(|(start, end)| (start..end).contains(&addr))
        || is_image_code(addr)
}

fn is_image_code(addr: usize) -> bool {
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(addr as *const libc::c_void, &mut info) == 0 || info.dli_fbase.is_null() {
            return false;
        }
        match text_range_of(info.dli_fbase as usize) {
            Some((s, e)) => addr >= s && addr < e,
            None => false,
        }
    }
}

/// Base address of the host loader binary (its Mach-O header).
pub fn host_binary_base() -> usize {
    static BASE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BASE.get_or_init(|| unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let f = host_binary_base as *const () as usize;
        if libc::dladdr(f as *const libc::c_void, &mut info) != 0 {
            info.dli_fbase as usize
        } else {
            0
        }
    })
}

/// `[start, end)` address range of the host loader binary's `__TEXT,__text` section.
pub fn host_text_range() -> Option<(usize, usize)> {
    static TEXT: std::sync::OnceLock<Option<(usize, usize)>> = std::sync::OnceLock::new();
    *TEXT.get_or_init(|| {
        let base = host_binary_base();
        if base == 0 { None } else { text_range_of(base) }
    })
}

/// Immutable, W^X-separated guest-visible thunk page for a fixed, closed table of internal
/// host entry points (e.g. verified Winsock2 extension functions).
pub struct FixedThunkPage {
    pub base: usize,
    pub thunks: Vec<(usize, &'static str)>,
}

impl FixedThunkPage {
    pub fn symbol_for(&self, addr: usize) -> Option<&'static str> {
        if addr < self.base || addr >= self.base + PAGE {
            return None;
        }
        let aligned = addr & !(THUNK_SIZE - 1);
        self.thunks.iter().find_map(|&(va, name)| (va == aligned).then_some(name))
    }
}

/// Provision an immutable single-page W^X thunk table for a fixed, closed list of
/// `(symbol_name, host_target)` entries.
///
/// - On ARM64 (macOS & iOS), writes harmless x86-64 stub bytes containing **no** host pointers,
///   switches the page to `PROT_READ`, registers guest `PAGE_EXECUTE_READ` metadata, and binds
///   each thunk VA to its fixed `host_target` via `x86_runtime::exe::register_native_va`.
/// - On `x86_64`, emits standard 16-byte `jmp [rip+0]` thunks and switches the page to
///   `PROT_READ | PROT_EXEC` (strict W^X).
pub fn build_fixed_thunk_page(entries: &[(&'static str, usize)]) -> FixedThunkPage {
    assert!(
        entries.len() * THUNK_SIZE <= PAGE,
        "fixed thunk table exceeds one page"
    );
    let base = map_image(PAGE, &[]).expect("fixed thunk page mmap failed");
    let mut thunks = Vec::with_capacity(entries.len());
    unsafe {
        std::ptr::write_bytes(base as *mut u8, 0xCC, PAGE);
        for (i, &(name, target)) in entries.iter().enumerate() {
            let off = i * THUNK_SIZE;
            let thunk_va = base + off;
            #[cfg(target_arch = "x86_64")]
            {
                let mut stub = [0xCCu8; THUNK_SIZE];
                stub[0..6].copy_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
                stub[6..14].copy_from_slice(&(target as u64).to_le_bytes());
                std::ptr::copy_nonoverlapping(stub.as_ptr(), thunk_va as *mut u8, THUNK_SIZE);
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                let stub: [u8; THUNK_SIZE] = [
                    0x48, 0x83, 0xEC, 0x28, // sub rsp, 0x28
                    0x48, 0x83, 0xC4, 0x28, // add rsp, 0x28
                    0xC3, // ret
                    0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC,
                ];
                std::ptr::copy_nonoverlapping(stub.as_ptr(), thunk_va as *mut u8, THUNK_SIZE);
                x86_runtime::exe::register_native_address(thunk_va as u64, target);
            }
            thunks.push((thunk_va, name));
        }
        #[cfg(target_arch = "x86_64")]
        let prot = libc::PROT_READ | libc::PROT_EXEC;
        #[cfg(not(target_arch = "x86_64"))]
        let prot = libc::PROT_READ;
        let _ = libc::mprotect(base as *mut libc::c_void, PAGE, prot);
    }
    win32_rt::kernel32::memory::register_builtin_image(
        base,
        PAGE,
        &[(base, base + PAGE, win32_rt::kernel32::memory::PAGE_EXECUTE_READ)],
    );
    FixedThunkPage { base, thunks }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn f1() -> u32 {
        1
    }
    unsafe extern "win64" fn f2() -> u32 {
        2
    }
    static DATA: u32 = 0xC0FFEE;

    #[test]
    fn host_code_cache_matches_loaded_image_sections() {
        let (start, end) = host_text_range().unwrap();
        for addr in [
            0, host_binary_base(), start - 1, start, end - 1, end, f1 as *const () as usize,
            &DATA as *const u32 as usize, libc::getpid as *const () as usize,
        ] {
            assert_eq!(is_host_code(addr), is_image_code(addr), "address {addr:#x}");
        }
        let mut local = 0;
        for dll in win32_rt::builtin_dlls() {
            for export in dll.exports {
                let addr = export.ptr.0 as usize;
                if (start..end).contains(&addr) {
                    local += 1;
                }
                assert_eq!(is_host_code(addr), is_image_code(addr), "{}!{}", dll.name, export.name);
            }
        }
        assert!(local > 0);
    }

    #[test]
    fn aliases_share_a_thunk_and_synthetic_names_never_fill_reserved_ordinals() {
        let function = |name: &str, ordinals| ImageExport {
            name: Some(name.into()),
            ordinals,
            target: f1 as *const () as usize,
            is_code: true,
        };
        let image = build("MSI.DLL", 0, &[
            function("Alpha", vec![101, 199]),
            function("Alias", vec![201]),
            function("Unnumbered", vec![]),
        ]);
        let pe = pe_image::Pe::parse(&image.bytes).unwrap();
        let table = pe.exports().unwrap();
        assert_eq!(image.by_name["Alpha"], image.by_name["Alias"]);
        assert_eq!(image.by_name["Alias"], image.by_name["Unnumbered"]);
        assert_eq!(image.thunk_names.len(), 1);
        assert_eq!(table.by_name("Alias").unwrap().ordinal, 201);
        assert_eq!(table.by_name("Alpha").unwrap().ordinal, 101);
        assert!(table.by_name("Unnumbered").unwrap().ordinal > 295);
        assert!(table.by_ordinal(202).is_none());
        assert!(table.by_ordinal(295).is_none());
        for index in [101, 199, 201] {
            let pe_image::ExportTarget::Rva(rva) = table.by_ordinal(index).unwrap().target else { panic!() };
            assert_eq!(rva as usize, image.by_name["Alpha"]);
        }
        for (dll, reserved) in [
            ("msimg32.dll", 1),
            ("secur32.dll", 2),
            ("softpub.dll", 24),
            ("mscat32.dll", 1),
            ("sfc.dll", 9),
        ] {
            let image = build(dll, 0, &[function("Unnumbered", vec![])]);
            let pe = pe_image::Pe::parse(&image.bytes).unwrap();
            let table = pe.exports().unwrap();
            assert!(table.by_ordinal(reserved).is_none(), "{dll} #{reserved}");
            assert!(table.by_name("Unnumbered").unwrap().ordinal > reserved);
            assert!(image.by_ordinal.is_empty());
        }
    }

    #[test]
    fn data_rvas_never_wrap_or_become_forwarders() {
        let base = 0x1_0000_0000usize;
        let export = |name: &str, slot, target| ImageExport {
            name: Some(name.into()),
            ordinals: vec![slot],
            target,
            is_code: false,
        };
        let last = base + u32::MAX as usize;
        let image = build("limits.dll", base, &[
            export("Before", 3, base - 1),
            export("AtBase", 4, base),
            export("InDirectory", 5, base + PAGE),
            export("Last", 6, last),
            export("Overflow", 7, last + 1),
        ]);
        let table = pe_image::Pe::parse(&image.bytes).unwrap().exports().unwrap();
        assert_eq!(image.unreachable_data, ["AtBase", "Before", "InDirectory", "Overflow"]);
        for (name, ordinal) in [("Before", 3), ("AtBase", 4), ("InDirectory", 5), ("Overflow", 7)] {
            assert!(table.by_name(name).is_none());
            assert!(table.by_ordinal(ordinal).is_none());
        }
        assert_eq!(table.by_name("Last").unwrap().target, pe_image::ExportTarget::Rva(u32::MAX));
        assert_eq!(image.by_ordinal[&6], last);
    }

    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    #[test]
    fn unaligned_data_aliases_reach_one_live_object_across_images() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static STORAGE: AtomicU64 = AtomicU64::new(0x1122_3344_5566_7788);
        let original = STORAGE.as_ptr() as usize + 1;
        let export = |name: Option<&str>, ordinals| ImageExport {
            name: name.map(str::to_owned),
            ordinals,
            target: original,
            is_code: false,
        };
        let exports = [
            export(Some("Original"), vec![4, 10]),
            export(Some("Alias"), vec![6]),
            export(None, vec![9]),
        ];
        let mut bases = Vec::new();
        for dll in ["first.dll", "second.dll"] {
            let size = build(dll, 0, &exports).size;
            let base = map_image(size, &exports).unwrap();
            let image = build(dll, base, &exports);
            assert!(image.unreachable_data.is_empty());
            assert!(image.thunk_names.is_empty());
            assert!(base + size <= original);
            let table = pe_image::Pe::parse(&image.bytes).unwrap().exports().unwrap();
            for name in ["Original", "Alias"] {
                let pe_image::ExportTarget::Rva(rva) = table.by_name(name).unwrap().target else { panic!() };
                assert_eq!(base + rva as usize, original);
                assert_eq!(image.by_name[name], original);
            }
            for slot in [4u16, 6, 9, 10] {
                let entry = table.by_ordinal(u32::from(slot)).unwrap();
                let pe_image::ExportTarget::Rva(rva) = entry.target else { panic!() };
                assert_eq!(base + rva as usize, original);
                assert_eq!(image.by_ordinal[&slot], original);
            }
            assert!(table.by_ordinal(9).unwrap().name.is_none());
            assert!(table.by_name("#9").is_none());
            assert!(table.by_ordinal(8).is_none());
            let pe_image::ExportTarget::Rva(rva) = table.by_ordinal(9).unwrap().target else { panic!() };
            bases.push((base, base + rva as usize));
        }
        assert_ne!(bases[0].0, bases[1].0);
        // STORAGE belongs solely to this test. The guest pointer is deliberately
        // unaligned and must not change either adjacent sentinel.
        unsafe { std::ptr::write_unaligned(bases[0].1 as *mut u32, 0xaabb_ccdd) };
        assert_eq!(STORAGE.load(Relaxed), 0x1122_33aa_bbcc_dd88);
        STORAGE.store(0x1122_3344_5566_7788, Relaxed);
        assert_eq!(unsafe { std::ptr::read_unaligned(bases[1].1 as *const u32) }, 0x4455_6677);
    }

    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    #[test]
    fn guest_rx_can_be_restored_without_ever_executing_host_image_bytes() {
        use placement::host_protection;
        use win32_rt::kernel32::memory as vm;
        let data = [ImageExport {
            name: Some("Data".into()),
            ordinals: vec![42],
            target: std::ptr::addr_of!(DATA) as usize,
            is_code: false,
        }];
        // Exercise both an arena image and an anonymous code-only image.
        // Guest .rdata and .text share a single 16 KiB host page here.
        let size = 4 * PAGE;
        for exports in [data.as_slice(), &[]] {
            let base = map_image(size, exports).unwrap();
            let thunk = base + 2 * PAGE;
            vm::register_builtin_image(base, size, &[(thunk, base + size, vm::PAGE_EXECUTE_READ)]);
            let change = |addr: usize, len, prot| {
                let mut old = 0;
                assert_eq!(unsafe { vm::VirtualProtect(addr as *mut _, len, prot, &mut old) }, 1);
                assert_eq!(vm::query(addr).unwrap().protect, prot);
                old
            };
            assert_eq!(host_protection(base), (3, 3));
            assert_eq!(change(thunk, PAGE, vm::PAGE_READWRITE), vm::PAGE_EXECUTE_READ);
            assert_eq!(vm::query(base).unwrap().protect, vm::PAGE_READONLY);
            assert_eq!(host_protection(thunk), (1, 3));
            assert_eq!(change(thunk, PAGE, vm::PAGE_EXECUTE_READ), vm::PAGE_READWRITE);
            assert_eq!(host_protection(thunk), (1, 3));

            let guarded = vm::PAGE_EXECUTE_READ | vm::PAGE_GUARD;
            assert_eq!(change(thunk, PAGE, guarded), vm::PAGE_EXECUTE_READ);
            assert_eq!(host_protection(thunk), (0, 3));
            let consumed = unsafe { vm::consume_guard_page(thunk) }.unwrap();
            assert_eq!(consumed.old_prot, guarded);
            assert!(!consumed.host_kept_none);
            assert_eq!(vm::query(thunk).unwrap().protect, vm::PAGE_EXECUTE_READ);
            assert_eq!(host_protection(thunk), (1, 3));

            let mut old = 0xdead_beef;
            assert_eq!(unsafe {
                vm::VirtualProtect(thunk as *mut _, size, vm::PAGE_READWRITE, &mut old)
            }, 0);
            assert_eq!(old, 0xdead_beef);
            assert_eq!(host_protection(thunk), (1, 3));
            assert_eq!(change(base, size, vm::PAGE_READWRITE), vm::PAGE_READONLY);
            assert_eq!(host_protection(base), (3, 3));
            assert_eq!(host_protection(data[0].target), (1, 1));
            vm::unregister_mapped_view(base, size);
        }
    }

    #[test]
    fn export_directory_parses_and_thunks_jump() {
        let ex = vec![
            ImageExport { name: Some("Zeta".into()), ordinals: vec![], target: f2 as *const () as usize, is_code: true },
            ImageExport { name: Some("Alpha".into()), ordinals: vec![101, 199], target: f1 as *const () as usize, is_code: true },
            ImageExport { name: Some("Data".into()), ordinals: vec![], target: &DATA as *const u32 as usize, is_code: false },
            ImageExport { name: Some("Alpha".into()), ordinals: vec![], target: f2 as *const () as usize, is_code: true }, // dup ignored
        ];
        let size_guess = 0x4000;
        let base = map_image(size_guess, &ex).unwrap();
        let img = build("test.dll", base, &ex);
        assert!(img.size <= size_guess);
        // Parse with pe-image as a file (file layout == memory layout).
        let pe = pe_image::Pe::parse(&img.bytes).unwrap();
        let e = pe.exports().unwrap();
        assert_eq!(e.dll_name, "test.dll");
        assert_eq!(e.ordinal_base, 101);
        let a = e.by_name("Alpha").unwrap();
        assert_eq!(a.ordinal, 101);
        let z = e.by_name("Zeta").unwrap();
        #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
        assert!(img.unreachable_data.is_empty(), "{:?}", img.unreachable_data);
        let alias = e.by_ordinal(199).expect("second slot for Alpha");
        assert_eq!(alias.name, None);
        let pe_image::ExportTarget::Rva(primary) = a.target else { panic!() };
        let pe_image::ExportTarget::Rva(second) = alias.target else { panic!() };
        assert_eq!(primary, second);
        assert_eq!(img.by_ordinal[&199], img.by_name["Alpha"]);
        assert_eq!(img.by_ordinal[&101], img.by_name["Alpha"]);
        assert!(e.by_ordinal(198).is_none());
        assert!(z.ordinal > 199);
        assert!(!img.by_ordinal.contains_key(&(z.ordinal as u16)));
        // Names are sorted (binary-search contract).
        let dir = pe.headers.dir(0).rva;
        let n = pe.u32_at(dir + 24).unwrap();
        let names_rva = pe.u32_at(dir + 32).unwrap();
        let mut prev = String::new();
        for i in 0..n {
            let s = pe.cstr_at(pe.u32_at(names_rva + 4 * i).unwrap()).unwrap();
            assert!(s > prev);
            prev = s;
        }
        // Map it executable and call through the EAT like sl.interposer does.
        unsafe {
            std::ptr::copy_nonoverlapping(img.bytes.as_ptr(), base as *mut u8, img.bytes.len());
            #[cfg(target_arch = "x86_64")]
            {
                libc::mprotect((base + img.text.0) as *mut libc::c_void, img.text.1 - img.text.0, libc::PROT_READ | libc::PROT_EXEC);
                let pe_image::ExportTarget::Rva(r) = a.target else { panic!() };
                let f: unsafe extern "win64" fn() -> u32 = std::mem::transmute(base + r as usize);
                assert_eq!(f(), 1);
                assert_eq!(img.by_name["Alpha"], base + r as usize);
                let pe_image::ExportTarget::Rva(r) = z.target else { panic!() };
                let f: unsafe extern "win64" fn() -> u32 = std::mem::transmute(base + r as usize);
                assert_eq!(f(), 2);
            }
            #[cfg(not(target_arch = "x86_64"))]
            {
                let pe_image::ExportTarget::Rva(r) = a.target else { panic!() };
                assert_eq!(img.by_name["Alpha"], base + r as usize);
                assert_eq!(x86_runtime::exe::call_va8((base + r as usize) as u64, 0, 0, 0, 0, 0, 0, 0, 0) as u32, 1);
                let pe_image::ExportTarget::Rva(r) = z.target else { panic!() };
                assert_eq!(x86_runtime::exe::call_va8((base + r as usize) as u64, 0, 0, 0, 0, 0, 0, 0, 0) as u32, 2);
            }
            if img.unreachable_data.is_empty() {
                let d = e.by_name("Data").unwrap();
                assert!(d.ordinal > 199 && d.ordinal != z.ordinal);
                let pe_image::ExportTarget::Rva(r) = d.target else { panic!() };
                assert_eq!(base + r as usize, std::ptr::addr_of!(DATA) as usize);
                assert_eq!(std::ptr::read_unaligned((base + r as usize) as *const u32), 0xC0FFEE);
            }
        }
        assert!(is_host_code(f1 as *const () as usize));
        assert!(!is_host_code(&DATA as *const u32 as usize));
    }

    #[cfg(not(target_arch = "x86_64"))]
    #[test]
    fn ntdll_exports_emit_canonical_syscall_stubs() {
        let ex = vec![
            ImageExport { name: Some("KiUserExceptionDispatcher".into()), ordinals: vec![], target: f2 as *const () as usize, is_code: true },
            ImageExport { name: Some("NtCreateSection".into()), ordinals: vec![], target: f1 as *const () as usize, is_code: true },
            ImageExport { name: Some("ZwCreateSection".into()), ordinals: vec![], target: f1 as *const () as usize, is_code: true },
            ImageExport { name: Some("RtlGetVersion".into()), ordinals: vec![], target: f2 as *const () as usize, is_code: true },
        ];
        let base = 0x1000_0000usize;
        let img = build("ntdll.dll", base, &ex);
        let slot = img.wow64_prepare_slot.expect("ntdll must expose Wow64PrepareForException slot");
        let pe = pe_image::Pe::parse(&img.bytes).unwrap();
        let e = pe.exports().unwrap();
        // Verify KiUserExceptionDispatcher starts with `cld; mov rax, [rip + disp32]` pointing at `slot`.
        let pe_image::ExportTarget::Rva(ki_rva) = e.by_name("KiUserExceptionDispatcher").unwrap().target else { panic!() };
        let ki_bytes = &img.bytes[ki_rva as usize..ki_rva as usize + 16];
        assert_eq!(&ki_bytes[0..4], &[0xFC, 0x48, 0x8B, 0x05]);
        let disp = i32::from_le_bytes(ki_bytes[4..8].try_into().unwrap()) as isize;
        assert_eq!((base as isize + ki_rva as isize + 8 + disp) as usize, slot);

        for sym in ["NtCreateSection", "ZwCreateSection"] {
            let pe_image::ExportTarget::Rva(rva) = e.by_name(sym).unwrap().target else { panic!() };
            let stub = &img.bytes[rva as usize..rva as usize + 16];
            let expected = win32_rt::ntsyscall::encode_ntdll_syscall_stub(win32_rt::ntsyscall::ssn::NT_CREATE_SECTION);
            assert_eq!(stub, &expected, "{sym} stub mismatch");
        }
        let pe_image::ExportTarget::Rva(rva) = e.by_name("RtlGetVersion").unwrap().target else { panic!() };
        assert_eq!(&img.bytes[rva as usize..rva as usize + 9], &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x83, 0xC4, 0x28, 0xC3]);
    }
}
