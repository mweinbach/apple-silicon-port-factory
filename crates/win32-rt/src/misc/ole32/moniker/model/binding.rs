//! Local moniker binding and item-container lifetime. Adapted from Wine
//! 12.0-rc2 dlls/ole32/{class,item,pointer,file,composite}moniker.c.
//! Copyright 1999 Noomen Hamza, 2005-2007 Robert Shearman and 2008
//! Robert Shearman for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::combase::activation::{self, Source};
use crate::misc::ole32::{create_resolved, get_resolved_class_object, GetClassFile};

const IID_ITEM_CONTAINER: Guid = guid("0000011c-0000-0000-c000-000000000046");
const IID_ACTIVATOR: Guid = guid("00000140-0000-0000-c000-000000000046");
const IID_PERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");
const IID_STORAGE: Guid = guid("0000000b-0000-0000-c000-000000000046");

#[repr(C)]
struct BindOptions {
    size: u32,
    flags: u32,
    mode: u32,
    deadline: u32,
    track: u32,
    class_context: u32,
    locale: u32,
    server: usize,
}

unsafe fn options(ctx: Interface) -> Hr<BindOptions> {
    let mut opts = BindOptions {
        size: size_of::<BindOptions>() as u32,
        flags: 0,
        mode: 2,
        deadline: 0,
        track: 0,
        class_context: 0x15,
        locale: 0,
        server: 0,
    };
    succeeds(call(ctx, 7, &[(&mut opts) as *mut _ as u64]))?;
    crate::misc::combase::instance::local_server(opts.server as *const c_void, opts.class_context)?;
    Ok(opts)
}

struct ContainerLock(ComPtr);

impl Drop for ContainerLock {
    fn drop(&mut self) {
        unsafe {
            call(self.0.as_ptr(), 5, &[0]);
        }
    }
}

unsafe extern "win64" fn lock_qi(
    this: *mut ComObj<ContainerLock>,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    qi_helper(this, iid, out, &[])
}

unsafe fn lock_container(container: &ComPtr, ctx: Interface) -> Hr<()> {
    static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            lock_qi as *const () as usize,
            com_add_ref::<ContainerLock> as *const () as usize,
            com_release::<ContainerLock> as *const () as usize,
        ]
    });
    succeeds(call(container.as_ptr(), 5, &[1]))?;
    let guard = ComObj::new(table, ContainerLock(container.clone()));
    let hr = call(ctx, 3, &[guard as u64]);
    com_release(guard);
    succeeds(hr)
}

unsafe fn bind_item(
    name: &[u16],
    ctx: Interface,
    left: Interface,
    storage: bool,
    iid: &Guid,
) -> Hr<ComPtr> {
    if left.is_null() {
        return Err(E_INVALIDARG);
    }
    let container = bind_as(left, ctx, null_mut(), false, &IID_ITEM_CONTAINER)?;
    lock_container(&container, ctx)?;
    let mut text = name.to_vec();
    text.push(0);
    let mut result = null_mut();
    let hr = if storage {
        call(
            container.as_ptr(),
            7,
            &[
                text.as_ptr() as u64,
                ctx as u64,
                iid as *const _ as u64,
                (&mut result) as Output as u64,
            ],
        )
    } else {
        let speed = match options(ctx)?.deadline {
            0 => 1,
            1..=2499 => 3,
            _ => 2,
        };
        call(
            container.as_ptr(),
            6,
            &[
                text.as_ptr() as u64,
                speed,
                ctx as u64,
                iid as *const _ as u64,
                (&mut result) as Output as u64,
            ],
        )
    };
    owned(hr, result)
}

unsafe fn bind_class(id: &Guid, ctx: Interface, left: Interface, iid: &Guid) -> Hr<ComPtr> {
    let opts = options(ctx)?;
    let mut out = null_mut();
    let hr = if left.is_null() {
        let id = activation::resolve(Source::Moniker, *id)?;
        if opts.class_context & 3 == 0 {
            // Local server registrations can be backed by a live guest
            // factory. Never resolve an in-process DLL for this request.
            if opts.class_context & 4 != 0 {
                if let Some(factory) =
                    activation::registered_factory(&id.to_bytes(), opts.class_context, true)?
                {
                    return query(factory.as_ptr(), iid);
                }
            }
            return Err(crate::misc::ole32::REGDB_E_CLASSNOTREG);
        }
        get_resolved_class_object(
            id.to_bytes(),
            opts.class_context,
            true,
            iid.to_bytes(),
            &mut out,
        )
    } else {
        let activator = bind_as(left, ctx, null_mut(), false, &IID_ACTIVATOR)?;
        call(
            activator.as_ptr(),
            3,
            &[
                id as *const _ as u64,
                opts.class_context as u64,
                opts.locale as u64,
                iid as *const _ as u64,
                (&mut out) as Output as u64,
            ],
        )
    };
    owned(hr, out)
}

fn local_file(path: &[u16]) -> Hr<Vec<u16>> {
    if path.is_empty() || path.starts_with(&[92, 92]) || path.starts_with(&[47, 47]) {
        return Err(MK_E_SYNTAX);
    }
    let mut file = path.to_vec();
    file.push(0);
    Ok(file)
}

unsafe fn bind_file(
    this: This,
    path: &[u16],
    ctx: Interface,
    left: Interface,
    storage: bool,
    iid: &Guid,
) -> Hr<ComPtr> {
    if !left.is_null() {
        return Err(MK_E_NOTBINDABLE);
    }
    let file = local_file(path)?;
    let opts = options(ctx)?;
    let mut result = null_mut();
    if storage {
        // StgOpenStorage can also be called internally with a host path.
        // A guest file moniker must stay within the mapped Windows drives.
        if !mounted_file(path) {
            return Err(MK_E_NOOBJECT);
        }
        if *iid != IID_STORAGE {
            return Err(E_NOINTERFACE);
        }
        let mut mode = opts.mode;
        if mode & 0x70 == 0 {
            mode |= 0x10;
        }
        let hr = crate::misc::coml2::StgOpenStorage(
            file.as_ptr(),
            null_mut(),
            mode,
            null(),
            0,
            &mut result,
        );
        return owned(hr, result);
    }

    let object = match rot::get(this.cast()) {
        Ok(object) => object,
        Err(MK_E_UNAVAILABLE) => {
            if opts.class_context & 3 == 0 {
                return Err(E_NOTIMPL);
            }
            let mut clsid = Guid::ZERO;
            succeeds(GetClassFile(file.as_ptr(), &mut clsid))?;
            let clsid = activation::resolve(Source::Moniker, clsid)?;
            let hr = create_resolved(
                clsid.to_bytes().as_ptr(),
                null_mut(),
                opts.class_context & 3,
                IID_PERSIST_FILE.to_bytes().as_ptr(),
                &mut result,
            );
            let persist = owned(hr, result)?;
            succeeds(call(
                persist.as_ptr(),
                5,
                &[file.as_ptr() as u64, opts.mode as u64],
            ))?;
            persist
        }
        Err(hr) => return Err(hr),
    };
    let requested = object.query_interface(iid)?;
    succeeds(call(ctx, 3, &[requested.as_ptr() as u64]))?;
    Ok(requested)
}

unsafe fn bind(
    this: This,
    ctx: Interface,
    left: Interface,
    storage: bool,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(iid) {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    let form = snapshot(this);
    let result = match &*form {
        Form::Item(_, name) => bind_item(name, ctx, left, storage, &iid),
        Form::Pointer(Some(pointer)) | Form::Objref(Some(pointer)) => query(pointer.as_ptr(), &iid),
        Form::Pointer(None) | Form::Objref(None) => Err(E_UNEXPECTED),
        Form::Class(id, _) => bind_class(id, ctx, left, &iid),
        Form::File(path) => bind_file(this, path, ctx, left, storage, &iid),
        Form::Anti(_) => Err(MK_E_NOTBINDABLE),
        Form::Composite(items) => {
            let Some((last, head)) = items.split_last() else {
                return E_UNEXPECTED;
            };
            let first = assemble(head.to_vec());
            let prefix = match compose(left, first.as_ref().map_or(null_mut(), ComPtr::as_ptr)) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            bind_as(
                last.as_ptr(),
                ctx,
                prefix.as_ref().map_or(null_mut(), ComPtr::as_ptr),
                storage,
                &iid,
            )
        }
    };
    finish(out, result)
}

pub(super) unsafe extern "win64" fn bind_object(
    this: This,
    ctx: Interface,
    left: Interface,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    bind(this, ctx, left, false, iid, out)
}
pub(super) unsafe extern "win64" fn bind_storage(
    this: This,
    ctx: Interface,
    left: Interface,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    bind(this, ctx, left, true, iid, out)
}

pub(super) unsafe extern "win64" fn running(
    this: This,
    ctx: Interface,
    left: Interface,
    newly_running: Interface,
) -> HRESULT {
    let model = snapshot(this);
    if matches!(&*model, Form::Pointer(_)) {
        return S_OK;
    }
    if let Form::Objref(target) = &*model {
        return if target.is_some() { S_OK } else { S_FALSE };
    }
    if !newly_running.is_null() {
        return is_equal(this, newly_running);
    }
    if !left.is_null() {
        if let Form::Item(_, name) = &*model {
            let container = match bind_as(left, ctx, null_mut(), false, &IID_ITEM_CONTAINER) {
                Ok(container) => container,
                Err(hr) => return hr,
            };
            let mut text = name.clone();
            text.push(0);
            return call(container.as_ptr(), 8, &[text.as_ptr() as u64]);
        }
    }
    let target = match compose(left, this.cast()) {
        Ok(Some(value)) => value,
        Ok(None) => return S_FALSE,
        Err(hr) => return hr,
    };
    match rot::get(target.as_ptr()) {
        Ok(_) => S_OK,
        Err(MK_E_UNAVAILABLE) => S_FALSE,
        Err(hr) => hr,
    }
}

pub(super) unsafe extern "win64" fn last_change(
    this: This,
    ctx: Interface,
    left: Interface,
    out: *mut FILETIME,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    let form = snapshot(this);
    if matches!(&*form, Form::Item(..)) && left.is_null() {
        return MK_E_NOTBINDABLE;
    }
    if matches!(&*form, Form::Pointer(_) | Form::Anti(_)) {
        return E_NOTIMPL;
    }
    if matches!(&*form, Form::Class(..) | Form::Objref(_)) {
        return MK_E_UNAVAILABLE;
    }
    let target = match compose(left, this.cast()) {
        Ok(Some(p)) => p,
        Ok(None) => return MK_E_UNAVAILABLE,
        Err(hr) => return hr,
    };
    if let Ok(time) = rot::changed(target.as_ptr()) {
        out.write_unaligned(time);
        return S_OK;
    }
    if !left.is_null() {
        return call(left, 16, &[ctx as u64, 0, out as u64]);
    }
    if let Form::File(path) = &*form {
        if !mounted_file(path) {
            return MK_E_NOOBJECT;
        }
        let Ok(file) = local_file(path) else {
            return MK_E_NOOBJECT;
        };
        let mut attrs = [0u8; 36];
        if crate::kernel32::file::GetFileAttributesExW(file.as_ptr(), 0, attrs.as_mut_ptr()) == 0 {
            return MK_E_NOOBJECT;
        }
        out.write_unaligned(attrs.as_ptr().add(20).cast::<FILETIME>().read_unaligned());
        return S_OK;
    }
    MK_E_UNAVAILABLE
}

pub(super) unsafe extern "win64" fn parse(
    this: This,
    ctx: Interface,
    left: Interface,
    text: *const u16,
    eaten: *mut u32,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !writable(eaten) || !readable(text) {
        return E_INVALIDARG;
    }
    eaten.write_unaligned(0);
    let parser = match bind_as(this.cast(), ctx, left, false, &IID_PARSE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    call(
        parser.as_ptr(),
        3,
        &[ctx as u64, text as u64, eaten as u64, out as u64],
    )
}
