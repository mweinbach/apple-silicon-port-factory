//! Built-in IMoniker and IROTData implementations. Adapted from Wine
//! 12.0-rc2 dlls/ole32/{item,class,file,pointer,anti,composite}moniker.c.
//! Copyright 1999 Noomen Hamza, 2005-2007 Robert Shearman and 2008
//! Robert Shearman for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Weak};

mod binding;
mod object;
mod paths;
mod persist;

pub(super) use object::parse_objref;
pub use object::CreateObjrefMoniker;
pub(in crate::misc) use object::{
    objref_from_target, objref_target, pointer_from_target, pointer_target,
};
pub use paths::MonikerRelativePathTo;

const FILE: Guid = guid("00000303-0000-0000-c000-000000000046");
const ITEM: Guid = guid("00000304-0000-0000-c000-000000000046");
const ANTI: Guid = guid("00000305-0000-0000-c000-000000000046");
const POINTER: Guid = guid("00000306-0000-0000-c000-000000000046");
const COMPOSITE: Guid = guid("00000309-0000-0000-c000-000000000046");
const CLASS: Guid = guid("0000031a-0000-0000-c000-000000000046");
const OBJREF: Guid = guid("00000327-0000-0000-c000-000000000046");
const MK_E_NOINVERSE: HRESULT = 0x8004_01ecu32 as i32;
const MK_S_ME: HRESULT = 0x0004_01e4;
const MK_S_HIM: HRESULT = 0x0004_01e5;
const MAX_COMPONENTS: usize = 1024;

enum Form {
    Item(Option<Vec<u16>>, Vec<u16>),
    Class(Guid, Vec<u16>),
    File(Vec<u16>),
    Pointer(Option<Arc<ComPtr>>),
    Objref(Option<Arc<ComPtr>>),
    Anti(u32),
    Composite(Vec<Arc<ComPtr>>),
}

impl Form {
    fn system(&self) -> (Guid, u32) {
        match self {
            Self::Composite(_) => (COMPOSITE, 1),
            Self::File(_) => (FILE, 2),
            Self::Anti(_) => (ANTI, 3),
            Self::Item(..) => (ITEM, 4),
            Self::Pointer(_) => (POINTER, 5),
            Self::Class(..) => (CLASS, 7),
            Self::Objref(_) => (OBJREF, 8),
        }
    }

    unsafe fn display(&self, context: Interface) -> Hr<Vec<u16>> {
        match self {
            Self::Item(delimiter, name) => {
                let mut result = delimiter.clone().unwrap_or_default();
                result.extend(name);
                Ok(result)
            }
            Self::Class(id, data) => {
                let text = crate::misc::guid_string(id.to_bytes().as_ptr());
                let mut result: Vec<u16> =
                    format!("clsid:{}", &text[1..37]).encode_utf16().collect();
                result.extend(data);
                result.push(b':' as u16);
                Ok(result)
            }
            Self::File(path) => Ok(path.clone()),
            Self::Anti(n) => Ok([92, 46, 46].repeat(*n as usize)),
            // OBJREF display names own live packets and are committed only
            // after successful task-allocator output in display().
            Self::Pointer(_) | Self::Objref(_) => Err(E_NOTIMPL),
            Self::Composite(items) => {
                if items
                    .iter()
                    .any(|item| objref_target(item.as_ptr()).is_some())
                {
                    log::warn!("IMoniker::GetDisplayName cannot concatenate a live OBJREF token");
                    return Err(MK_E_SYNTAX);
                }
                let mut result = Vec::new();
                for item in items {
                    let part = display_name(item.as_ptr(), context)?;
                    if result.len() + part.len() > NAME_MAX {
                        return Err(E_OUTOFMEMORY);
                    }
                    result.extend(part);
                }
                Ok(result)
            }
        }
    }

    unsafe fn comparison(&self) -> Hr<Vec<u8>> {
        let (clsid, _) = self.system();
        let mut bytes = clsid.to_bytes().to_vec();
        match self {
            Self::Item(..) | Self::File(_) => {
                return Ok(name_key(clsid, &self.display(null_mut())?, true))
            }
            Self::Class(id, _) => bytes.extend_from_slice(&id.to_bytes()),
            Self::Anti(n) => bytes.extend_from_slice(&n.to_le_bytes()),
            Self::Pointer(_) | Self::Objref(_) => return Err(E_NOINTERFACE),
            Self::Composite(items) => {
                let ctx = context()?;
                // Generic composite streams associate from the left. Each
                // binary node contributes its class identifier before both children.
                for _ in 2..items.len() {
                    bytes.extend_from_slice(&COMPOSITE.to_bytes());
                }
                for item in items {
                    bytes.extend(rot::key(item.as_ptr(), ctx.as_ptr())?);
                }
            }
        }
        Ok(bytes)
    }

    unsafe fn hash(&self) -> Hr<u32> {
        match self {
            Self::Item(_, text) => Ok(text
                .iter()
                .fold(0u32, |h, &c| h.wrapping_mul(3) ^ upper(c) as u32)),
            Self::File(text) => {
                let (step, factor) = if text.len() < 16 {
                    (1, 37)
                } else {
                    (text.len() / 8, 39)
                };
                Ok(text
                    .iter()
                    .step_by(step)
                    .fold(0u32, |h, &c| h.wrapping_mul(factor).wrapping_add(c as u32)))
            }
            Self::Class(id, _) => Ok(id.d1),
            Self::Pointer(object) | Self::Objref(object) => {
                Ok(object.as_ref().map_or(0, |p| p.as_usize() as u32))
            }
            Self::Anti(n) => Ok(0x8000_0000 | *n),
            Self::Composite(items) => {
                let mut hash = 0u32;
                for item in items {
                    let mut part = 0u32;
                    succeeds(call(item.as_ptr(), 14, &[(&mut part) as *mut _ as u64]))?;
                    hash ^= part;
                }
                Ok(hash)
            }
        }
    }

    unsafe fn equal(&self, other: &Self) -> bool {
        let folded = |a: &[u16], b: &[u16]| {
            a.iter()
                .copied()
                .map(upper)
                .eq(b.iter().copied().map(upper))
        };
        match (self, other) {
            (Self::Item(_, a), Self::Item(_, b)) | (Self::File(a), Self::File(b)) => folded(a, b),
            (Self::Class(a, _), Self::Class(b, _)) => a == b,
            (Self::Pointer(a), Self::Pointer(b)) | (Self::Objref(a), Self::Objref(b)) => {
                a.as_deref().map(ComPtr::as_ptr) == b.as_deref().map(ComPtr::as_ptr)
            }
            (Self::Anti(a), Self::Anti(b)) => a == b,
            (Self::Composite(a), Self::Composite(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(a, b)| call(a.as_ptr(), 13, &[b.as_usize() as u64]) == S_OK)
            }
            _ => false,
        }
    }
}

// Recognize our own interface addresses through a private index. A foreign
// vtable (even a byte-for-byte copy) cannot be downcast to a Rust allocation.
type State = Mutex<Arc<Form>>;
static LOCAL: LazyLock<Mutex<HashMap<usize, Weak<State>>>> = LazyLock::new(Default::default);

#[repr(C)]
struct Moniker {
    rot_vtable: usize,
    address: usize,
    state: Arc<State>,
}

impl Drop for Moniker {
    fn drop(&mut self) {
        LOCAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.address);
    }
}

type This = *mut ComObj<Moniker>;

fn local(pointer: Interface) -> Option<Arc<Form>> {
    let state = LOCAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(pointer as usize))?
        .upgrade()?;
    let result = state.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Some(result)
}

unsafe fn snapshot(this: This) -> Arc<Form> {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

unsafe extern "win64" fn qi(this: This, iid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(iid) {
        return E_POINTER;
    }
    let form = snapshot(this);
    let requested = iid.read_unaligned();
    let is_reference = matches!(&*form, Form::Pointer(_) | Form::Objref(_));
    let secondary = if is_reference {
        crate::com::IID_IMarshal
    } else {
        IID_IROT_DATA
    };
    let object = if requested == secondary {
        std::ptr::addr_of_mut!((*this).inner.rot_vtable).cast()
    } else if requested == POINTER && matches!(&*form, Form::Objref(_)) {
        this.cast()
    } else if [
        IID_IUnknown,
        IID_IPersist,
        IID_IPERSIST_STREAM,
        IID_IMONIKER,
        form.system().0,
    ]
    .contains(&requested)
    {
        this.cast()
    } else {
        return E_NOINTERFACE;
    };
    com_add_ref(this);
    out.write_unaligned(object);
    S_OK
}

unsafe fn from_rot(rot: Interface) -> This {
    rot.cast::<u8>()
        .sub(std::mem::offset_of!(ComObj<Moniker>, inner))
        .cast()
}

unsafe extern "win64" fn rot_qi(rot: Interface, iid: *const Guid, out: Output) -> HRESULT {
    qi(from_rot(rot), iid, out)
}
unsafe extern "win64" fn rot_add(rot: Interface) -> u32 {
    com_add_ref(from_rot(rot))
}
unsafe extern "win64" fn rot_release(rot: Interface) -> u32 {
    com_release(from_rot(rot))
}
unsafe extern "win64" fn comparison(
    rot: Interface,
    buffer: *mut u8,
    capacity: u32,
    len: *mut u32,
) -> HRESULT {
    if !writable(len) {
        return E_POINTER;
    }
    let data = match snapshot(from_rot(rot)).comparison() {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    len.write_unaligned(data.len() as u32);
    if data.len() > capacity as usize {
        return E_OUTOFMEMORY;
    }
    if buffer.is_null() || inaccessible(buffer as usize, data.len(), true).is_some() {
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len());
    S_OK
}

unsafe extern "win64" fn get_class_id(this: This, out: *mut Guid) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(snapshot(this).system().0);
    S_OK
}
unsafe extern "win64" fn is_dirty(_this: This) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn reduce(
    this: This,
    _ctx: Interface,
    _strategy: u32,
    _left: Output,
    out: Output,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    com_add_ref(this);
    out.write_unaligned(this.cast());
    MK_S_REDUCED_TO_SELF
}

unsafe fn flatten(moniker: Interface) -> Hr<Vec<Arc<ComPtr>>> {
    if moniker.is_null() {
        return Ok(Vec::new());
    }
    if let Some(local) = local(moniker) {
        if let Form::Composite(items) = &*local {
            return Ok(items.clone());
        }
    }
    Ok(vec![Arc::new(retain(moniker)?)])
}

fn assemble(items: Vec<Arc<ComPtr>>) -> Option<ComPtr> {
    match items.len() {
        0 => None,
        1 => Some(items[0].as_ref().clone()),
        _ => Some(make(Form::Composite(items))),
    }
}

unsafe fn compose(left: Interface, right: Interface) -> Hr<Option<ComPtr>> {
    let mut items = flatten(left)?;
    for next in flatten(right)? {
        if let Some(model) = local(next.as_ptr()) {
            if let Form::File(rhs) = &*model {
                if let Some(parent) = items.last().and_then(|p| local(p.as_ptr())) {
                    if let Form::File(lhs) = &*parent {
                        let joined = paths::join(lhs, rhs)?;
                        items.pop();
                        items.push(Arc::new(joined));
                        continue;
                    }
                }
            }
            if let Form::Anti(n) = &*model {
                let mut remaining = *n;
                while remaining > 0 {
                    let Some(item) = items.pop() else {
                        break;
                    };
                    if let Some(candidate) = local(item.as_ptr()) {
                        if let Form::Anti(prior) = &*candidate {
                            remaining = remaining
                                .checked_add(*prior)
                                .filter(|&n| n <= 0xfffff)
                                .ok_or(E_INVALIDARG)?;
                            break;
                        }
                    }
                    remaining -= 1;
                }
                if remaining > 0 {
                    items.push(Arc::new(make(Form::Anti(remaining))));
                }
                continue;
            }
        }
        if items.len() == MAX_COMPONENTS {
            return Err(E_OUTOFMEMORY);
        }
        items.push(next);
    }
    Ok(assemble(items))
}

pub unsafe extern "win64" fn CreateGenericComposite(
    left: Interface,
    right: Interface,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    match compose(left, right) {
        Ok(Some(value)) => {
            out.write_unaligned(value.into_raw());
            S_OK
        }
        Ok(None) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn compose_with(
    this: This,
    right: Interface,
    only_specific: BOOL,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if right.is_null() {
        return E_INVALIDARG;
    }
    if only_specific != 0
        && !local(right).is_some_and(|v| {
            matches!(&*v, Form::Anti(_))
                || matches!((&*snapshot(this), &*v), (Form::File(_), Form::File(_)))
        })
    {
        return MK_E_NEEDGENERIC;
    }
    CreateGenericComposite(this.cast(), right, out)
}

unsafe extern "win64" fn enumerate(this: This, forward: BOOL, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if let Form::Composite(items) = &*snapshot(this) {
        let mut items = items.clone();
        if forward == 0 {
            items.reverse();
        }
        out.write_unaligned(make_enum(Arc::new(items), 0));
    }
    S_OK
}

unsafe extern "win64" fn is_equal(this: This, other: Interface) -> HRESULT {
    if other.is_null() {
        return E_INVALIDARG;
    }
    if local(other).is_some_and(|candidate| snapshot(this).equal(&candidate)) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn hash(this: This, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    match snapshot(this).hash() {
        Ok(val) => {
            out.write_unaligned(val);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn inverse(this: This, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    match &*snapshot(this) {
        Form::Anti(_) => MK_E_NOINVERSE,
        Form::Composite(items) => {
            let mut chain: Option<ComPtr> = None;
            for item in items.iter().rev() {
                let mut inverse = null_mut();
                let hr = call(item.as_ptr(), 17, &[(&mut inverse) as Output as u64]);
                let inverse = match owned(hr, inverse) {
                    Ok(p) => p,
                    Err(hr) => return hr,
                };
                chain = match compose(
                    chain.as_ref().map_or(null_mut(), ComPtr::as_ptr),
                    inverse.as_ptr(),
                ) {
                    Ok(result) => result,
                    Err(hr) => return hr,
                };
            }
            finish(out, chain.ok_or(MK_E_NOINVERSE))
        }
        _ => CreateAntiMoniker(out),
    }
}

unsafe fn common(first: Interface, second: Interface) -> Hr<(ComPtr, HRESULT)> {
    if first.is_null() || second.is_null() {
        return Err(E_INVALIDARG);
    }
    let a = flatten(first)?;
    let b = flatten(second)?;
    let n = a
        .iter()
        .zip(&b)
        .take_while(|(x, y)| call(x.as_ptr(), 13, &[y.as_usize() as u64]) == S_OK)
        .count();
    if n == 0 {
        return Ok((paths::prefix(first, second)?, S_OK));
    }
    if n == a.len() {
        return Ok((retain(first)?, if n == b.len() { MK_S_US } else { MK_S_ME }));
    }
    if n == b.len() {
        return Ok((retain(second)?, MK_S_HIM));
    }
    Ok((assemble(a[..n].to_vec()).ok_or(MK_E_NOPREFIX)?, S_OK))
}

pub unsafe extern "win64" fn MonikerCommonPrefixWith(
    first: Interface,
    second: Interface,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    match common(first, second) {
        Ok((value, hr)) => {
            out.write_unaligned(value.into_raw());
            hr
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn prefix(this: This, other: Interface, out: Output) -> HRESULT {
    MonikerCommonPrefixWith(this.cast(), other, out)
}

unsafe extern "win64" fn relative(this: This, other: Interface, out: Output) -> HRESULT {
    MonikerRelativePathTo(this.cast(), other, out, TRUE)
}

unsafe extern "win64" fn display(
    this: This,
    ctx: Interface,
    left: Interface,
    out: *mut *mut u16,
) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if !left.is_null() {
        return E_INVALIDARG;
    }
    let form = snapshot(this);
    if let Form::Objref(target) = &*form {
        return object::display_name_for_target(target.as_deref(), out);
    }
    match form.display(ctx) {
        Ok(text) => allocate_text(&text, out),
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn system(this: This, out: *mut u32) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(snapshot(this).system().1);
    S_OK
}

fn make(form: Form) -> ComPtr {
    static TABLE: OnceLock<[usize; 23]> = OnceLock::new();
    static ROT: OnceLock<[usize; 4]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            com_add_ref::<Moniker> as *const () as usize,
            com_release::<Moniker> as *const () as usize,
            get_class_id as *const () as usize,
            is_dirty as *const () as usize,
            persist::load as *const () as usize,
            persist::save as *const () as usize,
            persist::size as *const () as usize,
            binding::bind_object as *const () as usize,
            binding::bind_storage as *const () as usize,
            reduce as *const () as usize,
            compose_with as *const () as usize,
            enumerate as *const () as usize,
            is_equal as *const () as usize,
            hash as *const () as usize,
            binding::running as *const () as usize,
            binding::last_change as *const () as usize,
            inverse as *const () as usize,
            prefix as *const () as usize,
            relative as *const () as usize,
            display as *const () as usize,
            binding::parse as *const () as usize,
            system as *const () as usize,
        ]
    });
    let rot = register_vtable_once(&ROT, || {
        [
            rot_qi as *const () as usize,
            rot_add as *const () as usize,
            rot_release as *const () as usize,
            comparison as *const () as usize,
        ]
    });
    let secondary = if matches!(&form, Form::Pointer(_) | Form::Objref(_)) {
        object::vtable()
    } else {
        rot
    };
    let state = Arc::new(Mutex::new(Arc::new(form)));
    let object = ComObj::new(
        table,
        Moniker {
            rot_vtable: secondary as usize,
            address: 0,
            state: state.clone(),
        },
    );
    unsafe {
        (*object).inner.address = object as usize;
        LOCAL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(object as usize, Arc::downgrade(&state));
        ComPtr::from_raw(object.cast()).unwrap()
    }
}

pub unsafe extern "win64" fn CreateItemMoniker(
    delimiter: *const u16,
    name: *const u16,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    let make_item = || -> Hr<ComPtr> {
        let delimiter = if delimiter.is_null() {
            None
        } else {
            Some(wide(delimiter)?)
        };
        let name = wide(name)?;
        if name.len() + delimiter.as_ref().map_or(0, Vec::len) > NAME_MAX {
            return Err(MK_E_SYNTAX);
        }
        Ok(make(Form::Item(delimiter, name)))
    };
    finish(out, make_item())
}

pub unsafe extern "win64" fn CreateClassMoniker(clsid: *const Guid, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(clsid) {
        return E_INVALIDARG;
    }
    finish(
        out,
        Ok(make(Form::Class(clsid.read_unaligned(), Vec::new()))),
    )
}

pub unsafe extern "win64" fn CreateFileMoniker(path: *const u16, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    finish(out, wide(path).map(|path| make(Form::File(path))))
}

pub unsafe extern "win64" fn CreatePointerMoniker(obj: Interface, out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    let object = if obj.is_null() {
        Ok(make(Form::Pointer(None)))
    } else {
        retain(obj).map(pointer_from_target)
    };
    finish(out, object)
}

pub unsafe extern "win64" fn CreateAntiMoniker(out: Output) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    finish(out, Ok(make(Form::Anti(1))))
}

pub(super) fn class_moniker(id: Guid, extra: Vec<u16>) -> ComPtr {
    make(Form::Class(id, extra))
}

pub(in crate::misc::ole32) fn known_class(class: Guid) -> bool {
    matches!(
        class,
        ITEM | FILE | POINTER | OBJREF | CLASS | ANTI | COMPOSITE
    )
}

pub(in crate::misc::ole32) unsafe fn create_instance(
    class: Guid,
    iid: Guid,
    outer: Interface,
    out: Output,
) -> Option<HRESULT> {
    let form = match class {
        ITEM => Form::Item(None, Vec::new()),
        CLASS => Form::Class(Guid::ZERO, Vec::new()),
        FILE => Form::File(Vec::new()),
        ANTI => Form::Anti(1),
        POINTER => Form::Pointer(None),
        OBJREF => Form::Objref(None),
        COMPOSITE => Form::Composite(Vec::new()),
        _ => return None,
    };
    if !outer.is_null() {
        return Some(0x8004_0110u32 as i32);
    }
    let object = make(form);
    Some(finish(out, object.query_interface(&iid)))
}
