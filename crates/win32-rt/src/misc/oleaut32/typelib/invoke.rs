//! Automation signature resolution and delegation to IDispatch.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.c, include/oaidl.idl.
//! Copyright 1997 Marcus Meissner, 1999 Rein Klazes, 2000 Francois Jacques,
//! 2001 Huw D M Davies for CodeWeavers, 2004 Alastair Bridgewater,
//! 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{VT_DISPATCH, VT_I4, VT_SAFEARRAY, VT_UNKNOWN};
use super::*;
use crate::misc::combase::interface::method;
use std::cell::Cell;

const LOCALE_USER_DEFAULT: u32 = 0x400;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

// Work only on the private descriptor built for this invocation. Metadata
// callers must still see the original VT_USERDEFINED and HREFTYPE.
struct Projection {
    ty: TypeDesc,
    iid: Option<Guid>,
    // A pointer to a named interface denotes a COM pointer passed by
    // value. Only the next pointer means BYREF.
    consumes_pointer: bool,
}

impl Projection {
    fn plain(ty: TypeDesc) -> Self {
        Self {
            ty,
            iid: None,
            consumes_pointer: false,
        }
    }
}

fn interface_type(mut target: imports::Entry<'_>, depth: u8) -> Result<Projection, HRESULT> {
    let mut coclass = false;
    for _ in depth..=32 {
        let ty = target.ty();
        if ty.attr.kind == TKIND_COCLASS {
            let Some(href) = ty.default_interface() else {
                log::warn!("ITypeInfo::Invoke cannot identify the coclass interface");
                return Err(E_NOTIMPL);
            };
            coclass = true;
            target = target.resolve(href)?;
            continue;
        }
        let iid = ty.attr.guid;
        let dispatch = ty.attr.kind == TKIND_DISPATCH
            || ty.attr.flags & TYPEFLAG_FDISPATCHABLE != 0
            || iid == crate::com::IID_IDispatch;
        if !matches!(ty.attr.kind, TKIND_INTERFACE | TKIND_DISPATCH)
            || iid == Guid::ZERO
            || (coclass && !dispatch)
        {
            log::warn!("ITypeInfo::Invoke cannot obtain the required Automation interface IID");
            return Err(E_NOTIMPL);
        }
        return Ok(Projection {
            ty: TypeDesc {
                vt: if dispatch { VT_DISPATCH } else { VT_UNKNOWN },
                value: 0,
            },
            iid: Some(iid),
            consumes_pointer: true,
        });
    }
    Err(TYPE_E_CIRCULARTYPE)
}

unsafe fn resolve_type(
    storage: &mut DescriptorStorage,
    origin: imports::Entry<'_>,
    desc: TypeDesc,
    depth: u8,
) -> Result<Projection, HRESULT> {
    if depth > 32 {
        return Err(TYPE_E_CIRCULARTYPE);
    }
    match desc.vt {
        VT_PTR | VT_SAFEARRAY => {
            // Every nested pointer belongs to this call's DescriptorStorage.
            let item = desc.value as *mut TypeDesc;
            if item.is_null() {
                return Err(TYPE_E_INVDATAREAD);
            }
            let mut nested = resolve_type(storage, origin, item.read_unaligned(), depth + 1)?;
            if nested.iid.is_some() {
                if desc.vt == VT_SAFEARRAY || nested.ty.vt == VT_PTR {
                    log::warn!("ITypeInfo::Invoke cannot marshal typed interface arrays or extra indirections");
                    return Err(E_NOTIMPL);
                }
                if nested.consumes_pointer {
                    nested.consumes_pointer = false;
                    return Ok(nested);
                }
            }
            item.write_unaligned(nested.ty);
            nested.ty = desc;
            Ok(nested)
        }
        VT_USERDEFINED => {
            let resolved = origin.resolve(desc.value as u32)?;
            match resolved.ty().attr.kind {
                TKIND_ENUM => Ok(Projection::plain(TypeDesc {
                    vt: VT_I4,
                    value: 0,
                })),
                TKIND_ALIAS => {
                    let decoded = storage.desc(resolved.library, resolved.ty().data, 0)?;
                    if matches!(decoded.vt, VT_DISPATCH | VT_UNKNOWN) {
                        log::warn!("ITypeInfo::Invoke cannot infer an IID for an interface alias");
                        return Err(E_NOTIMPL);
                    }
                    resolve_type(storage, resolved, decoded, depth + 1)
                }
                TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS => interface_type(resolved, depth),
                kind => {
                    log::warn!("ITypeInfo::Invoke cannot marshal user-defined TYPEKIND {kind}");
                    Err(E_NOTIMPL)
                }
            }
        }
        _ => Ok(Projection::plain(desc)),
    }
}

pub(super) unsafe fn resolve_signature(
    entry: imports::Entry<'_>,
    desc: &mut Returned<FuncDesc>,
) -> Result<Vec<Option<Guid>>, HRESULT> {
    let storage = &mut desc.storage;
    let result = resolve_type(storage, entry, desc.value.result.ty, 0)?;
    if result.iid.is_some() && result.ty.vt == VT_PTR {
        log::warn!("ITypeInfo::Invoke cannot return an unowned reference to an interface pointer");
        return Err(E_NOTIMPL);
    }
    desc.value.result.ty = result.ty;
    let mut iids = Vec::new();
    for i in 0..storage.parameters.len() {
        let ty = storage.parameters[i].ty;
        let projected = resolve_type(storage, entry, ty, 0)?;
        let parameter = &mut storage.parameters[i];
        parameter.ty = projected.ty;
        if let Some(iid) = projected.iid {
            match (parameter.ty.vt, parameter.flags & 0xf) {
                // Both [out] and [out,retval] IFoo** receive an owned
                // IFoo*. There is no input pointer to query. The caller
                // supplies the former, the invocation helper the latter.
                (VT_PTR, 2 | 10) => (),
                (VT_DISPATCH | VT_UNKNOWN, 0 | 1) => {
                    if iids.is_empty() {
                        iids.resize(storage.parameters.len(), None);
                    }
                    iids[i] = Some(iid);
                }
                _ => {
                    log::warn!(
                        "ITypeInfo::Invoke cannot convert this by-reference interface argument"
                    );
                    return Err(E_NOTIMPL);
                }
            }
        }
    }
    Ok(iids)
}

thread_local! {
    // A dispatch-only member can be exposed by a wrapper whose Invoke
    // delegates back to the same type information. Bound this recursion
    // without keeping a lock or mutable borrow over any guest call.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

pub(super) fn allowed_property(flags: u16, member_flags: u16) -> bool {
    member_flags & 0x80 == 0
        && match flags {
            2 | 3 => true,
            4 | 8 => member_flags & 1 == 0,
            _ => false,
        }
}

pub(super) unsafe fn delegate(
    instance: *mut c_void,
    id: i32,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    exception: *mut u8,
    arg_error: *mut u32,
) -> HRESULT {
    // The caller validated the DISPPARAMS header and named count.
    let count = params.add(16).cast::<u32>().read_unaligned() as usize;
    let named = params.add(20).cast::<u32>().read_unaligned() as usize;
    if instance.is_null()
        || (count > 0 && !readable(params.cast::<*const [u8; 24]>().read_unaligned(), count))
        || (named > 0 && !readable(params.add(8).cast::<*const i32>().read_unaligned(), named))
        || (!result.is_null() && !writable(result, 24))
        || (!exception.is_null() && !writable(exception, 64))
        || (!arg_error.is_null() && !writable(arg_error, 1))
    {
        return E_INVALIDARG;
    }
    if flags & 15 == 0 {
        return DISP_E_MEMBERNOTFOUND;
    }
    DEPTH.with(|depth| {
        let level = depth.get();
        if level >= 16 {
            log::warn!("ITypeInfo::Invoke exceeded the IDispatch delegation depth for member {id}");
            return TYPE_E_CIRCULARTYPE;
        }
        depth.set(level + 1);
        let hr = forward(instance, id, flags, params, result, exception, arg_error);
        depth.set(level);
        hr
    })
}

unsafe fn forward(
    instance: *mut c_void,
    id: i32,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    exception: *mut u8,
    arg_error: *mut u32,
) -> HRESULT {
    let query = match method(instance, 0) {
        Ok(call) => call,
        Err(hr) => return hr,
    };
    let iid = crate::com::IID_IDispatch;
    let mut dispatch: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        query,
        instance as u64,
        &raw const iid as u64,
        &raw mut dispatch as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if dispatch.is_null() {
        return crate::types::E_NOINTERFACE;
    }
    let release = match method(dispatch, 2) {
        Ok(call) => call,
        Err(hr) => return hr,
    };
    let invoke = method(dispatch, 6).and_then(|target| {
        let iid = Guid::ZERO;
        let slots = [
            dispatch as u64,
            id as u32 as u64,
            &raw const iid as u64,
            LOCALE_USER_DEFAULT as u64,
            flags as u64,
            params as u64,
            result as u64,
            exception as u64,
            arg_error as u64,
        ];
        crate::call_guest9(target, slots)
            .map(|hr| hr as HRESULT)
            .ok_or_else(|| {
                log::warn!(
                    "ITypeInfo::Invoke needs a nine-slot dispatcher for IDispatch member {id}"
                );
                E_NOTIMPL
            })
    });
    crate::call_guest8(release, dispatch as u64, 0, 0, 0, 0, 0, 0, 0);
    invoke.unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Handler {
        info: *mut Info,
        calls: AtomicU32,
        property: AtomicU32,
        enabled: bool,
    }

    unsafe extern "win64" fn query(
        this: *mut ComObj<Handler>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !ComObj::inner(this).enabled {
            return crate::types::E_NOINTERFACE;
        }
        crate::com::qi_helper(this, iid, out, &[crate::com::IID_IDispatch])
    }

    unsafe extern "win64" fn dispatch(
        this: *mut ComObj<Handler>,
        id: i32,
        iid: *const Guid,
        lcid: u32,
        flags: u16,
        params: *mut u8,
        result: *mut u8,
        exception: *mut u8,
        arg_error: *mut u32,
    ) -> HRESULT {
        if Guid::read(iid) != Some(Guid::ZERO) || lcid != LOCALE_USER_DEFAULT || params.is_null() {
            return E_INVALIDARG;
        }
        let self_ = ComObj::inner(this);
        self_.calls.fetch_add(1, Ordering::Relaxed);
        if id == 14 {
            return info_invoke(
                self_.info,
                this.cast(),
                id,
                flags,
                params,
                result,
                exception,
                arg_error,
            );
        }
        if id == 12 && flags == 4 {
            let input = params.cast::<*const u8>().read_unaligned();
            if input.is_null() {
                return E_INVALIDARG;
            }
            self_.property.store(
                input.add(8).cast::<u32>().read_unaligned(),
                Ordering::Relaxed,
            );
            return S_OK;
        }
        if id == 13 {
            if arg_error.is_null() || exception.is_null() {
                return E_INVALIDARG;
            }
            arg_error.write_unaligned(17);
            exception.cast::<u16>().write_unaligned(29);
            return 0x8002_0005u32 as i32;
        }
        if result.is_null() {
            return E_INVALIDARG;
        }
        let value = match (id, flags) {
            (11, 1) => 42,
            (12, 2) => self_.property.load(Ordering::Relaxed),
            _ => return DISP_E_MEMBERNOTFOUND,
        };
        result
            .cast::<[u64; 3]>()
            .write_unaligned([3, value as u64, 0]);
        S_OK
    }

    fn fixture() -> Library {
        let doc = Documentation {
            name: None,
            description: None,
            context: 0,
        };
        let method = |id| Member {
            id,
            doc: doc.clone(),
            ty: 0x8003_0003,
            flags: 0,
            detail: Detail::Function {
                kind: 4,
                invoke: 1,
                convention: 4,
                vtable_offset: 0,
                optional: 0,
                params: vec![],
                entry: None,
                ordinal: u16::MAX,
            },
        };
        let field = |id, flags| Member {
            id,
            doc: doc.clone(),
            ty: 0x8003_0003,
            flags,
            detail: Detail::Variable { kind: 3, value: 0 },
        };
        let iface = TypeInfo {
            attr: TypeAttr {
                kind: TKIND_DISPATCH,
                funcs: 3,
                vars: 2,
                ..TypeAttr::default()
            },
            doc: doc.clone(),
            href: 0,
            data: u32::MAX,
            dll: None,
            implemented: vec![],
            members: vec![
                method(11),
                method(13),
                method(14),
                field(12, 0),
                field(15, 1),
            ],
        };
        Library::new(
            LibAttr {
                guid: Guid::ZERO,
                lcid: 0x409,
                syskind: SYS_WIN64,
                major: 1,
                minor: 0,
                flags: 0,
            },
            doc,
            vec![iface],
        )
    }

    #[test]
    fn msft_dispatch_invocation_preserves_out_parameters_and_lifetime() {
        static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
        let vtable = register_vtable_once(&TABLE, || {
            [
                query as *const () as usize,
                crate::com::com_add_ref::<Handler> as *const () as usize,
                crate::com::com_release::<Handler> as *const () as usize,
                0,
                0,
                0,
                dispatch as *const () as usize,
            ]
        });
        unsafe {
            let lib = ComObj::new(library_vtable(), fixture());
            let info = info_at(lib, 0, false);
            let object = |enabled| {
                ComObj::new(
                    vtable,
                    Handler {
                        info,
                        calls: AtomicU32::new(0),
                        property: AtomicU32::new(0),
                        enabled,
                    },
                )
            };
            let denied = object(false);
            let server = object(true);
            let mut params = [0u64; 3];
            let mut result = [0u64; 3];
            let mut exception = [0u8; 64];
            let mut ninth = [0xabu8; 6];
            let arg_error = ninth.as_mut_ptr().add(1).cast::<u32>();
            let out = result.as_mut_ptr().cast::<u8>();
            let errors = exception.as_mut_ptr();
            let call = |server: *mut ComObj<Handler>, id, flags, params: &mut [u64; 3]| {
                info_invoke(
                    info,
                    server.cast(),
                    id,
                    flags,
                    params.as_mut_ptr().cast(),
                    out,
                    errors,
                    arg_error,
                )
            };
            assert_eq!(
                call(denied, 11, 1, &mut params),
                crate::types::E_NOINTERFACE
            );
            assert_eq!(ComObj::release(denied), 0);
            assert_eq!(call(server, 11, 1, &mut params), S_OK);
            assert_eq!(result, [3, 42, 0]);
            params[2] = 1;
            assert_eq!(call(server, 11, 1, &mut params), E_INVALIDARG);
            let value = [3u64, 85, 0];
            let put_id = -3i32;
            params = [
                value.as_ptr() as u64,
                &raw const put_id as u64,
                0x1_0000_0001,
            ];
            assert_eq!(call(server, 15, 4, &mut params), DISP_E_MEMBERNOTFOUND);
            assert_eq!(call(server, 12, 4, &mut params), S_OK);
            params = [0; 3];
            assert_eq!(call(server, 12, 2, &mut params), S_OK);
            assert_eq!(result, [3, 85, 0]);
            assert_eq!(call(server, 13, 1, &mut params), 0x8002_0005u32 as i32);
            assert_eq!(arg_error.read_unaligned(), 17);
            assert_eq!([ninth[0], ninth[5]], [0xab, 0xab]);
            assert_eq!(exception[0], 29);
            assert_eq!(ComObj::inner(server).calls.load(Ordering::Relaxed), 4);
            assert_eq!(call(server, 14, 1, &mut params), TYPE_E_CIRCULARTYPE);
            assert_eq!(call(server, 11, 1, &mut params), S_OK);
            assert_eq!(ComObj::release(server), 0);
            assert_eq!(info_release(info), 0);
            assert_eq!(ComObj::release(lib), 0);
        }
    }
}
