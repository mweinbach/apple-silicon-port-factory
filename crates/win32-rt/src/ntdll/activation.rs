//! Guest activation context ownership and per-thread stack. ABI, cookie
//! structure and query rules from Wine 12.0-rc2 dlls/ntdll/actctx.c and
//! include/{winbase,winternl,winnt}.h. Copyright 2004 Jon Griffiths,
//! 2007 Eric Pouech, Jacek Caban for CodeWeavers, Alexandre Julliard,
//! 2013 Nikolay Sivov. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    loader_info::nul_terminated,
    registry::{self, read, writable, write},
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_HANDLE,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_SUCCESS,
    UNICODE_STRING,
};
use crate::{
    teb,
    types::{HANDLE, NTSTATUS},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    ptr::null_mut,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, LazyLock, Mutex,
    },
};

#[path = "activation/manifest.rs"]
mod manifest;
use manifest::Manifest;

type Result<T> = std::result::Result<T, NTSTATUS>;
const CANT_GENERATE: NTSTATUS = 0xc015_0002u32 as i32;
const DISABLED: NTSTATUS = 0xc015_0007u32 as i32;
const KEY_NOT_FOUND: NTSTATUS = 0xc015_0008u32 as i32;
const EARLY_DEACTIVATION: NTSTATUS = 0xc015_000fu32 as i32;
const INVALID_DEACTIVATION: NTSTATUS = 0xc015_0010u32 as i32;
const STACK: usize = 0x290;
const STACK_POINTER: usize = 0x2c8;

struct Context {
    refs: usize,
    disabled: bool,
    manifest: Arc<Manifest>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ModuleBinding {
    pub(super) context: usize,
    pub(super) ldr_entry: usize,
    pub(super) release: usize,
}

static CONTEXTS: LazyLock<Mutex<HashMap<usize, Context>>> = LazyLock::new(Mutex::default);
static MODULE_CONTEXTS: LazyLock<Mutex<HashMap<usize, ModuleBinding>>> =
    LazyLock::new(Mutex::default);
static NEXT_CONTEXT: AtomicUsize = AtomicUsize::new(1);

pub(super) fn is_valid_context(id: usize) -> bool {
    id != 0 && acquire(id, false).is_ok()
}

pub(super) fn module_context(base: usize) -> usize {
    MODULE_CONTEXTS
        .lock()
        .unwrap()
        .get(&base)
        .map_or(0, |b| b.context)
}

pub(super) fn set_module_context(
    base: usize,
    context: usize,
    ldr_entry: usize,
    release: usize,
) -> Option<ModuleBinding> {
    let mut map = MODULE_CONTEXTS.lock().unwrap();
    if context == 0 {
        map.remove(&base)
    } else {
        map.insert(base, ModuleBinding { context, ldr_entry, release })
    }
}

pub(super) fn take_module_context(base: usize) -> Option<ModuleBinding> {
    MODULE_CONTEXTS.lock().unwrap().remove(&base)
}

pub(super) unsafe fn activate_module_context(base: usize) -> Option<usize> {
    let id = module_context(base);
    if id == 0 {
        return None;
    }
    push(id, None).ok()
}

pub(super) unsafe fn deactivate_module_context(cookie: usize) {
    let _ = deactivate(0, cookie);
}

fn install(manifest: Manifest) -> Result<usize> {
    let id = NEXT_CONTEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| STATUS_NO_MEMORY)?;
    let mut contexts = CONTEXTS.lock().unwrap();
    contexts.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
    contexts.insert(
        id,
        Context {
            refs: 1,
            disabled: false,
            manifest: Arc::new(manifest),
        },
    );
    Ok(id)
}

fn acquire(id: usize, addref: bool) -> Result<Arc<Manifest>> {
    let mut contexts = CONTEXTS.lock().unwrap();
    let ctx = contexts.get_mut(&id).ok_or(STATUS_INVALID_HANDLE)?;
    if ctx.disabled {
        return Err(DISABLED);
    }
    if addref {
        ctx.refs = ctx.refs.checked_add(1).ok_or(STATUS_NO_MEMORY)?;
    }
    Ok(ctx.manifest.clone())
}

fn release(id: usize) {
    let mut contexts = CONTEXTS.lock().unwrap();
    if let Some(ctx) = contexts.get_mut(&id) {
        ctx.refs -= 1;
        if ctx.refs == 0 {
            contexts.remove(&id);
        }
    }
}

fn string(address: usize, wide: bool) -> Result<String> {
    if address == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if wide {
        registry::decode(&nul_terminated::<2>(address, 65536).ok_or(STATUS_ACCESS_VIOLATION)?)
    } else {
        String::from_utf8(nul_terminated::<1>(address, 65536).ok_or(STATUS_ACCESS_VIOLATION)?)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    }
}

pub(crate) unsafe fn create(desc: *const c_void, wide: bool) -> Result<usize> {
    if desc.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let saved = teb::last_error();
    let manifest = manifest::load(desc.cast(), wide);
    teb::set_last_error(saved);
    install(manifest?)
}

pub unsafe extern "win64" fn RtlCreateActivationContext(
    out: *mut HANDLE,
    desc: *const c_void,
) -> NTSTATUS {
    if writable(out.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    match create(desc, true) {
        Err(status) => status,
        Ok(id) => {
            if let Err(status) = write(out.cast(), &id.to_le_bytes()) {
                release(id);
                return status;
            }
            STATUS_SUCCESS
        }
    }
}

pub unsafe extern "win64" fn RtlAddRefActivationContext(ctx: HANDLE) {
    let _ = acquire(ctx as usize, true);
}
pub unsafe extern "win64" fn RtlReleaseActivationContext(ctx: HANDLE) {
    release(ctx as usize);
}
pub unsafe extern "win64" fn RtlZombifyActivationContext(ctx: HANDLE) -> NTSTATUS {
    let mut contexts = CONTEXTS.lock().unwrap();
    let Some(ctx) = contexts.get_mut(&(ctx as usize)) else {
        return STATUS_INVALID_HANDLE;
    };
    ctx.disabled = true;
    STATUS_SUCCESS
}

struct Frame {
    context: usize,
    address: usize,
    // Caller-allocated frames are never freed by this runtime.
    _owned: Option<Box<[usize; 3]>>,
}
impl Drop for Frame {
    fn drop(&mut self) {
        release(self.context);
    }
}
thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

fn active() -> usize {
    FRAMES.with(|s| s.borrow().last().map_or(0, |f| f.context))
}

unsafe fn set_top(address: usize) {
    let thread = teb::current();
    teb::set_field(thread, STACK_POINTER, thread.wrapping_add(STACK) as usize);
    teb::set_field(thread, STACK, address);
}

unsafe fn push(context: usize, provided: Option<*mut u8>) -> Result<usize> {
    FRAMES.with(|cell| {
        let mut frames = cell.borrow_mut();
        frames.try_reserve(1).map_err(|_| STATUS_NO_MEMORY)?;
        let previous = frames.last().map_or(0, |f| f.address);
        if let Some(addr) = provided {
            writable(addr, 20)?;
            if frames.iter().any(|f| f.address == addr as usize) {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        if context != 0 {
            acquire(context, true)?;
        }
        let mut frame = Frame {
            context,
            address: 0,
            _owned: None,
        };
        if let Some(addr) = provided {
            write(addr, &previous.to_le_bytes())?;
            write(addr.wrapping_add(8), &context.to_le_bytes())?;
            write(addr.wrapping_add(16), &[0; 4])?;
            frame.address = addr as usize;
        } else {
            let mut words = Box::new([previous, context, 8]);
            frame.address = words.as_mut_ptr() as usize;
            frame._owned = Some(words);
        }
        let cookie = frame.address;
        frames.push(frame);
        set_top(cookie);
        Ok(cookie)
    })
}

pub(crate) unsafe fn deactivate(flags: u32, cookie: usize) -> NTSTATUS {
    FRAMES.with(|cell| {
        let mut frames = cell.borrow_mut();
        let Some(i) = frames.iter().rposition(|f| f.address == cookie) else {
            return INVALID_DEACTIVATION;
        };
        if flags & 1 == 0 && i + 1 != frames.len() {
            return EARLY_DEACTIVATION;
        }
        frames.truncate(i);
        set_top(frames.last().map_or(0, |f| f.address));
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn RtlActivateActivationContext(
    flags: u32,
    ctx: HANDLE,
    cookie: *mut usize,
) -> NTSTATUS {
    RtlActivateActivationContextEx(flags, teb::current(), ctx, cookie)
}

pub unsafe extern "win64" fn RtlActivateActivationContextEx(
    _flags: u32,
    thread: *mut u8,
    ctx: HANDLE,
    cookie: *mut usize,
) -> NTSTATUS {
    if thread.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if thread != teb::current() {
        return STATUS_NOT_SUPPORTED;
    }
    if writable(cookie.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    match push(ctx as usize, None) {
        Err(status) => status,
        Ok(id) => {
            if let Err(status) = write(cookie.cast(), &id.to_le_bytes()) {
                deactivate(0, id);
                return status;
            }
            STATUS_SUCCESS
        }
    }
}

pub unsafe extern "win64" fn RtlDeactivateActivationContext(flags: u32, cookie: usize) {
    let status = deactivate(flags, cookie);
    if status != STATUS_SUCCESS {
        crate::unwind::raise_export_exception(
            RtlDeactivateActivationContext as *const () as usize,
            "ntdll.dll",
            "RtlDeactivateActivationContext",
            status as u32,
            &[],
        );
    }
}

pub unsafe extern "win64" fn RtlActivateActivationContextUnsafeFast(
    frame: *mut u8,
    ctx: HANDLE,
) -> *mut u8 {
    if frame.is_null() {
        return null_mut();
    }
    push(ctx as usize, Some(frame.wrapping_add(16))).unwrap_or(0) as *mut u8
}

pub unsafe extern "win64" fn RtlDeactivateActivationContextUnsafeFast(frame: *mut u8) {
    RtlDeactivateActivationContext(0, frame.wrapping_add(16) as usize);
}

pub unsafe extern "win64" fn RtlFreeThreadActivationContextStack() {
    FRAMES.with(|s| s.borrow_mut().clear());
    set_top(0);
}
pub unsafe extern "win64" fn RtlFreeActivationContextStack(stack: *mut u8) {
    if stack == teb::current().wrapping_add(STACK) {
        RtlFreeThreadActivationContextStack();
    } else if !stack.is_null() {
        log::warn!("RtlFreeActivationContextStack: foreign activation stack");
    }
}
pub unsafe extern "win64" fn RtlGetActiveActivationContext(out: *mut HANDLE) -> NTSTATUS {
    let id = active();
    if writable(out.cast(), 8).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if id != 0 {
        if let Err(error) = acquire(id, true) {
            return error;
        }
    }
    if let Err(error) = write(out.cast(), &id.to_le_bytes()) {
        release(id);
        return error;
    }
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn RtlIsActivationContextActive(ctx: HANDLE) -> u8 {
    let id = ctx as usize;
    if id != 0 && acquire(id, false).is_err() {
        return 0;
    }
    FRAMES.with(|s| s.borrow().iter().any(|f| f.context == id) as u8)
}

pub unsafe extern "win64" fn RtlQueryActivationContextApplicationSettings(
    flags: u32,
    ctx: HANDLE,
    namespace: *const u16,
    name: *const u16,
    buffer: *mut u16,
    capacity: usize,
    written: *mut usize,
) -> NTSTATUS {
    if flags != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let namespace = if namespace.is_null() {
        manifest::DEFAULT_NS.to_owned()
    } else {
        match string(namespace as usize, true) {
            Ok(text) if manifest::settings_ns(&text) => text,
            Ok(_) => return STATUS_INVALID_PARAMETER,
            Err(e) => return e,
        }
    };
    let key = match string(name as usize, true) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if ctx.is_null() {
        return KEY_NOT_FOUND;
    }
    let manifest = match acquire(ctx as usize, false) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Some(setting) = manifest.settings.get(&(namespace, key)) else {
        return KEY_NOT_FOUND;
    };
    let mut bytes = registry::wide(setting);
    bytes.extend_from_slice(&[0, 0]);
    let units = bytes.len() / 2;
    if !written.is_null() && write(written.cast(), &units.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if capacity < units {
        return STATUS_BUFFER_TOO_SMALL;
    }
    write(buffer.cast(), &bytes).err().unwrap_or(STATUS_SUCCESS)
}

fn put_u32(out: &mut [u8], at: usize, value: usize) {
    out[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
}
fn put_ptr(out: &mut [u8], at: usize, value: usize) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

unsafe fn keyed_size(flags: u32, namespace: *const c_void, data: *mut c_void) -> Result<usize> {
    if !namespace.is_null() || flags & !1 != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if data.is_null() {
        return Ok(0);
    }
    let size = u32::from_le_bytes(read(data.cast())?) as usize;
    if size < 64 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(size)
}

unsafe fn publish_key(
    id: usize,
    flags: u32,
    section: &manifest::Section,
    key: (usize, usize),
    data: *mut c_void,
    size: usize,
) -> NTSTATUS {
    if data.is_null() {
        return STATUS_SUCCESS;
    }
    let mut out = [0u8; 68];
    let length = if size >= 68 { 68 } else { 64 };
    let base = section.bytes.as_ptr() as usize;
    put_u32(&mut out, 0, size);
    put_u32(&mut out, 4, 1);
    put_ptr(&mut out, 8, base + key.0);
    put_u32(&mut out, 16, key.1);
    if section.global != 0 {
        put_ptr(&mut out, 24, base + 40);
        put_u32(&mut out, 32, section.global);
    }
    put_ptr(&mut out, 40, base);
    put_u32(&mut out, 48, section.bytes.len());
    if flags & 1 != 0 {
        if let Err(e) = acquire(id, true) {
            return e;
        }
        put_ptr(&mut out, 56, id);
    }
    put_u32(&mut out, 64, 1);
    if let Err(e) = write(data.cast(), &out[..length]) {
        if flags & 1 != 0 {
            release(id);
        }
        return e;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFindActivationContextSectionString(
    flags: u32,
    namespace: *const c_void,
    kind: u32,
    key: *const UNICODE_STRING,
    data: *mut c_void,
) -> NTSTATUS {
    let size = match keyed_size(flags, namespace, data) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if key.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let text = match registry::counted(key, false) {
        Ok(s) if !s.is_empty() => s.to_uppercase(),
        Ok(_) => return STATUS_INVALID_PARAMETER,
        Err(e) => return e,
    };
    let id = active();
    if id == 0 {
        return KEY_NOT_FOUND;
    }
    let manifest = match acquire(id, false) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let section = match kind {
        2 => &manifest.dlls,
        3 => &manifest.classes,
        _ => return KEY_NOT_FOUND,
    };
    let Some(key) = section.strings.get(&text) else {
        return KEY_NOT_FOUND;
    };
    publish_key(id, flags, section, *key, data, size)
}

pub unsafe extern "win64" fn RtlFindActivationContextSectionGuid(
    flags: u32,
    namespace: *const c_void,
    kind: u32,
    key: *const c_void,
    data: *mut c_void,
) -> NTSTATUS {
    if key.is_null() || data.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let size = match keyed_size(flags, namespace, data) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let Ok(guid) = read::<16>(key.cast()) else {
        return STATUS_ACCESS_VIOLATION;
    };
    let id = active();
    if kind != 6 || id == 0 {
        return KEY_NOT_FOUND;
    }
    let manifest = match acquire(id, false) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let section = &manifest.libraries;
    let Some(key) = section.guids.get(&guid) else {
        return KEY_NOT_FOUND;
    };
    publish_key(id, flags, section, *key, data, size)
}

fn add_string(out: &mut Vec<u8>, base: usize, field: usize, text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let address = base.wrapping_add(out.len());
    put_ptr(out, field, address);
    let bytes = registry::wide(text);
    out.extend_from_slice(&bytes);
    out.extend_from_slice(&[0; 2]);
    bytes.len()
}

unsafe fn query_record(id: usize, index: *const u8, class: u32, base: usize) -> Result<Vec<u8>> {
    if class == 1 {
        if id != 0 {
            acquire(id, false)?;
        }
        let mut bytes = vec![0; 16];
        put_ptr(&mut bytes, 0, id);
        return Ok(bytes);
    }
    let m = if id == 0 {
        Arc::new(Manifest::default())
    } else {
        acquire(id, false)?
    };
    match class {
        2 => {
            let mut out = vec![0; 64];
            let path = add_string(&mut out, base, 40, &m.path);
            let dir = add_string(&mut out, base, 56, &m.appdir);
            put_u32(&mut out, 4, (id != 0) as usize);
            put_u32(&mut out, 8, (id != 0) as usize);
            put_u32(&mut out, 12, if path == 0 { 0 } else { 2 });
            put_u32(&mut out, 16, path / 2);
            put_u32(&mut out, 20, 1);
            put_u32(&mut out, 28, if dir == 0 { 1 } else { 2 });
            put_u32(&mut out, 32, dir / 2);
            Ok(out)
        }
        3 => {
            if id == 0 || index.is_null() || u32::from_le_bytes(read(index)?) != 1 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let mut out = vec![0; 104];
            let identity = add_string(&mut out, base, 64, &m.identity);
            let path = add_string(&mut out, base, 72, &m.path);
            put_u32(&mut out, 4, identity);
            put_u32(&mut out, 8, if path == 0 { 1 } else { 2 });
            put_u32(&mut out, 12, path);
            put_u32(&mut out, 24, 1);
            put_u32(&mut out, 44, 1);
            put_u32(&mut out, 96, m.files.len());
            Ok(out)
        }
        4 => {
            if index.is_null() {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let which = u64::from_le_bytes(read(index)?);
            if which as u32 != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let filename = m
                .files
                .get((which >> 32) as usize)
                .ok_or(STATUS_INVALID_PARAMETER)?;
            let mut out = vec![0; 32];
            let len = add_string(&mut out, base, 16, filename);
            put_u32(&mut out, 0, 2);
            put_u32(&mut out, 4, len);
            Ok(out)
        }
        5 => {
            let mut out = vec![0; 12];
            put_u32(&mut out, 4, m.runlevel as usize);
            put_u32(&mut out, 8, m.ui_access as usize);
            Ok(out)
        }
        6 => {
            let mut out = vec![0; 8 + 32 * m.compatibility.len()];
            put_u32(&mut out, 0, m.compatibility.len());
            for (item, id) in out[8..].chunks_exact_mut(32).zip(&m.compatibility) {
                item[..16].copy_from_slice(id);
                put_u32(item, 16, 1);
            }
            Ok(out)
        }
        _ => Err(STATUS_NOT_SUPPORTED),
    }
}

pub unsafe extern "win64" fn RtlQueryInformationActivationContext(
    flags: u32,
    ctx: HANDLE,
    index: *const c_void,
    class: u32,
    buffer: *mut c_void,
    capacity: usize,
    returned: *mut usize,
) -> NTSTATUS {
    if !returned.is_null() && write(returned.cast(), &[0; 8]).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if flags & !0x8000_001c != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let id = match flags & 0x1c {
        0 => ctx as usize,
        4 if ctx.is_null() => active(),
        8 | 16 if !ctx.is_null() => {
            let Some(module) = crate::try_loader().and_then(|loader| {
                let base = loader.module_from_address(ctx as usize)?;
                loader.is_module_live(base).then_some(base)
            }) else {
                return 0xc000_0135u32 as i32;
            };
            if flags & 8 != 0 && module != ctx as usize {
                return 0xc000_0135u32 as i32;
            }
            module_context(module)
        }
        _ => return STATUS_INVALID_PARAMETER,
    };
    let bytes = match query_record(id, index.cast(), class, buffer as usize) {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    let short = buffer.is_null() || capacity < bytes.len();
    let size = if class == 4 && !short { 0 } else { bytes.len() };
    if !returned.is_null() && write(returned.cast(), &size.to_le_bytes()).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if short {
        return STATUS_BUFFER_TOO_SMALL;
    }
    let addref = id != 0 && class == 1 && flags & 0x8000_0000 == 0;
    if addref {
        if let Err(e) = acquire(id, true) {
            return e;
        }
    }
    if let Err(e) = write(buffer.cast(), &bytes) {
        if addref {
            release(id);
        }
        return e;
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlQueryInformationActiveActivationContext(
    class: u32,
    buffer: *mut c_void,
    capacity: usize,
    returned: *mut usize,
) -> NTSTATUS {
    RtlQueryInformationActivationContext(
        4,
        null_mut(),
        std::ptr::null(),
        class,
        buffer,
        capacity,
        returned,
    )
}

#[cfg(test)]
pub(crate) fn context_from_xml(bytes: &[u8]) -> Result<usize> {
    install(manifest::parse(
        bytes,
        "x.manifest".into(),
        "C:\\Temp\\".into(),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    const XML: &[u8] = br#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
        <assemblyIdentity name="Example" type="win32" version="1.2.3.4"/>
        <file name="provider.dll">
            <windowClass>Sample</windowClass>
            <typelib tlbid="{12345678-9abc-4def-9123-456789abcdef}" version="2.5" helpdir="help"/>
        </file>
        <application xmlns="urn:schemas-microsoft-com:asm.v3">
            <windowsSettings><dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true</dpiAware></windowsSettings>
        </application>
    </assembly>"#;

    #[test]
    fn caller_frames_addref_forced_pop_and_stale_release() {
        unsafe {
            let id = context_from_xml(XML).unwrap();
            let ctx = id as HANDLE;
            let mut cookie = 0;
            let mut buf = [0xcdu8; 48];
            assert_eq!(RtlActivateActivationContext(0, ctx, &mut cookie), 0);
            RtlReleaseActivationContext(ctx);
            let frame = buf.as_mut_ptr().add(1);
            let top = RtlActivateActivationContextUnsafeFast(frame, ctx);
            assert_eq!(top, frame.add(16));
            assert_eq!(top.cast::<usize>().read_unaligned(), cookie);
            assert_eq!(top.add(8).cast::<HANDLE>().read_unaligned(), ctx);
            assert_eq!(deactivate(0, cookie), EARLY_DEACTIVATION);
            assert_eq!(RtlIsActivationContextActive(ctx), 1);
            assert_eq!(deactivate(1, cookie), 0);
            assert_eq!(RtlIsActivationContextActive(ctx), 0);
            assert_eq!(
                RtlActivateActivationContext(0, ctx, &mut cookie),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(deactivate(0, cookie), INVALID_DEACTIVATION);
            assert_eq!(buf[37], 0xcd);
        }
    }

    #[test]
    fn keyed_queries_win64_sections_and_terminator_capacity() {
        unsafe {
            let ctx = context_from_xml(XML).unwrap() as HANDLE;
            let mut cookie = 0;
            assert_eq!(RtlActivateActivationContext(0, ctx, &mut cookie), 0);
            let mut raw = [0xcdu8; 84];
            let out = raw.as_mut_ptr().add(1);
            out.cast::<u32>().write_unaligned(68);
            let mut name = crate::strings::to_wide_z("PROVIDER.DLL");
            let key = UNICODE_STRING {
                len: 24,
                max: 26,
                buf: name.as_mut_ptr(),
            };
            assert_eq!(
                RtlFindActivationContextSectionString(1, null_mut(), 2, &key, out.cast()),
                0
            );
            assert_eq!(out.add(56).cast::<HANDLE>().read_unaligned(), ctx);
            let redir = out.add(8).cast::<*const u32>().read_unaligned();
            assert_eq!(redir.read_unaligned(), 20);
            assert_eq!(redir.add(1).read_unaligned(), 2);
            assert_eq!(raw[69], 0xcd);
            RtlReleaseActivationContext(ctx);
            let guid = [
                0x78u8, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xef, 0x4d, 0x91, 0x23, 0x45, 0x67, 0x89,
                0xab, 0xcd, 0xef,
            ];
            assert_eq!(
                RtlFindActivationContextSectionGuid(
                    0,
                    null_mut(),
                    6,
                    guid.as_ptr().cast(),
                    out.cast()
                ),
                0
            );
            let data = out.add(8).cast::<*const u32>().read_unaligned();
            assert_eq!(data.add(7).read_unaligned(), 0x0005_0002);
            let setting = crate::strings::to_wide_z("dpiAware");
            let mut value = [0xabcd; 6];
            let mut count = 0;
            for cap in [4, 5] {
                assert_eq!(
                    RtlQueryActivationContextApplicationSettings(
                        0,
                        ctx,
                        null_mut(),
                        setting.as_ptr(),
                        value.as_mut_ptr(),
                        cap,
                        &mut count
                    ),
                    if cap == 4 { STATUS_BUFFER_TOO_SMALL } else { 0 }
                );
                assert_eq!(count, 5);
                if cap == 4 {
                    assert_eq!(value, [0xabcd; 6]);
                }
            }
            assert_eq!(&value[..5], crate::strings::to_wide_z("true"));
            assert_eq!(value[5], 0xabcd);
            RtlDeactivateActivationContext(0, cookie);
            RtlReleaseActivationContext(ctx);
        }
    }
    #[test]
    fn short_buffer_returns_size_and_zombie_cannot_be_reactivated() {
        unsafe {
            let ctx = context_from_xml(XML).unwrap() as HANDLE;
            let mut record = [0xcdu8; 128];
            let mut need = 0;
            let out = record.as_mut_ptr().add(1);
            assert_eq!(
                RtlQueryInformationActivationContext(
                    0,
                    ctx,
                    null_mut(),
                    2,
                    out.cast(),
                    63,
                    &mut need
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert!(need > 64 && need < 127);
            assert_eq!(record, [0xcd; 128]);
            assert_eq!(
                RtlQueryInformationActivationContext(
                    0,
                    ctx,
                    null_mut(),
                    2,
                    out.cast(),
                    need,
                    &mut need
                ),
                0
            );
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 1);
            assert_eq!(record[need + 1], 0xcd);
            let mut cookie = 17;
            assert_eq!(RtlZombifyActivationContext(ctx), 0);
            assert_eq!(RtlActivateActivationContext(0, ctx, &mut cookie), DISABLED);
            assert_eq!(cookie, 17);
            RtlReleaseActivationContext(ctx);
        }
    }
    #[test]
    fn malformed_or_unsupported_manifests_do_not_get_handles() {
        for xml in [
            b"<bogus/>".as_slice(),
            &XML[..42],
            b"<!DOCTYPE x><assembly/>",
        ] {
            assert!(context_from_xml(xml).is_err());
        }
        let mut desc = [0u8; 56];
        desc[0] = 56;
        let mut ctx = 0xcdu8 as usize as HANDLE;
        unsafe {
            assert_eq!(
                RtlCreateActivationContext(&mut ctx, desc.as_ptr().cast()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(ctx as usize, 0xcd);
        }
    }

    #[test]
    fn module_context_binding_and_activation_roundtrip() {
        unsafe {
            let base = 0x7700_1000usize;
            assert_eq!(module_context(base), 0);
            assert!(activate_module_context(base).is_none());
            let id = context_from_xml(XML).unwrap();
            assert!(is_valid_context(id));
            assert!(!is_valid_context(0));
            assert!(!is_valid_context(usize::MAX));
            assert_eq!(set_module_context(base, id, 0x1234, 0), None);
            assert_eq!(module_context(base), id);
            let cookie = activate_module_context(base).unwrap();
            assert_eq!(RtlIsActivationContextActive(id as HANDLE), 1);
            deactivate_module_context(cookie);
            assert_eq!(RtlIsActivationContextActive(id as HANDLE), 0);
            assert_eq!(
                take_module_context(base),
                Some(ModuleBinding {
                    context: id,
                    ldr_entry: 0x1234,
                    release: 0,
                })
            );
            assert_eq!(module_context(base), 0);
            assert_eq!(RtlZombifyActivationContext(id as HANDLE), 0);
            assert!(!is_valid_context(id));
            RtlReleaseActivationContext(id as HANDLE);
        }
    }
}
