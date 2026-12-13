//! WinRT parameterized interface and delegate IDs. The callback ABI and
//! signature grammar follow Wine 12.0-rc2 include/roparameterizediid.idl
//! and tools/widl/typetree.c, and Microsoft Learn's WinRT type system.
//! Copyright 2017 Alex Henrie, 2008 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::interface;
use crate::com::{register_vtable_once, Guid, IID_IInspectable, IID_IUnknown};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::bcrypt::Digest;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, CString};
use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

type ResultHr<T> = Result<T, HRESULT>;
type Wide = *const u16;
type Names = *const Wide;
type Object = *mut c_void;
const MAX_ELEMENTS: usize = 4096;
const MAX_TEXT: usize = 1 << 20;
const MAX_DEPTH: usize = 64;
const INVALID_EXTRA: usize = usize::MAX;

fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), true).is_none()
}

fn name(ptr: Wide) -> ResultHr<String> {
    let raw = read_terminated_bytes::<2>(ptr as usize, 32768).map_err(|_| E_INVALIDARG)?;
    let units = raw
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]));
    let mut value = String::new();
    value.try_reserve(raw.len()).map_err(|_| E_OUTOFMEMORY)?;
    for unit in char::decode_utf16(units) {
        let ch = unit.map_err(|_| E_INVALIDARG)?;
        if ch.is_control() || matches!(ch, ';' | '(' | ')' | '{' | '}' | '<' | '>' | ',') {
            return Err(E_INVALIDARG);
        }
        value.push(ch);
    }
    if value.is_empty() {
        return Err(E_INVALIDARG);
    }
    Ok(value)
}

unsafe fn names(count: u32, ptr: Names) -> ResultHr<Vec<String>> {
    let len = count as usize;
    if !(1..=MAX_ELEMENTS).contains(&len)
        || ptr.is_null()
        || inaccessible(ptr as usize, len * size_of::<Wide>(), false).is_some()
    {
        return Err(E_INVALIDARG);
    }
    let mut budget = MAX_TEXT;
    let mut result = Vec::new();
    result.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    for i in 0..len {
        let item = name(ptr.add(i).read_unaligned())?;
        budget = budget.checked_sub(item.len()).ok_or(E_INVALIDARG)?;
        result.push(item);
    }
    Ok(result)
}

unsafe fn id(ptr: *const Guid) -> ResultHr<Guid> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<Guid>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    Ok(ptr.read_unaligned())
}

enum DefaultInterface {
    Known(Guid),
    Named(String),
    Generic(Vec<String>),
}
enum Metadata {
    Interface(Guid),
    Delegate(Guid),
    Generic {
        piid: Guid,
        arity: usize,
        delegate: bool,
    },
    Group {
        prefix: &'static str,
        name: String,
        default: DefaultInterface,
    },
    Struct(String, Vec<String>),
    Enum(String, &'static str),
}

// IRoSimpleMetaDataBuilder and IRoMetaDataLocator have no IUnknown prefix.
// The builder is a borrowed, synchronous C++ reference. Only its vtable word
// is visible to the caller. Never dereference an untrusted builder as Rust
// state, or hold a TLS borrow across a potentially reentrant locator call.
thread_local! {
    static BUILDERS: RefCell<HashMap<usize, Option<ResultHr<Metadata>>>> =
        RefCell::new(HashMap::new());
}

fn record(this: Object, result: ResultHr<Metadata>) -> HRESULT {
    BUILDERS.with(|active| {
        let mut active = active.borrow_mut();
        let Some(slot) = active.get_mut(&(this as usize)) else {
            return E_INVALIDARG;
        };
        match slot {
            Some(Err(hr)) => *hr,
            Some(Ok(_)) => {
                *slot = Some(Err(E_INVALIDARG));
                E_INVALIDARG
            }
            None => {
                let hr = result.as_ref().err().copied().unwrap_or(S_OK);
                *slot = Some(result);
                hr
            }
        }
    })
}

// A 16-byte GUID passed by value occupies an indirect slot on Win64.
unsafe extern "win64" fn set_interface(this: Object, iid: *const Guid) -> HRESULT {
    record(
        this,
        id(iid).and_then(|iid| {
            if iid == IID_IInspectable || iid == IID_IUnknown {
                Err(E_INVALIDARG)
            } else {
                Ok(Metadata::Interface(iid))
            }
        }),
    )
}
unsafe extern "win64" fn set_delegate(this: Object, iid: *const Guid) -> HRESULT {
    record(this, id(iid).map(Metadata::Delegate))
}
unsafe fn simple(
    prefix: &'static str,
    ty: Wide,
    default: Wide,
    iid: *const Guid,
) -> ResultHr<Metadata> {
    let default_name = name(default)?;
    let default = if iid.is_null() {
        DefaultInterface::Named(default_name)
    } else {
        DefaultInterface::Known(id(iid)?)
    };
    Ok(Metadata::Group {
        prefix,
        name: name(ty)?,
        default,
    })
}
unsafe fn generic_default(
    prefix: &'static str,
    ty: Wide,
    count: u32,
    list: Names,
) -> ResultHr<Metadata> {
    Ok(Metadata::Group {
        prefix,
        name: name(ty)?,
        default: DefaultInterface::Generic(names(count, list)?),
    })
}
unsafe extern "win64" fn group_simple(
    this: Object,
    ty: Wide,
    default: Wide,
    iid: *const Guid,
) -> HRESULT {
    record(this, simple("ig(", ty, default, iid))
}
unsafe extern "win64" fn group_generic(this: Object, ty: Wide, count: u32, list: Names) -> HRESULT {
    record(this, generic_default("ig(", ty, count, list))
}
unsafe extern "win64" fn class_simple(
    this: Object,
    ty: Wide,
    default: Wide,
    iid: *const Guid,
) -> HRESULT {
    record(this, simple("rc(", ty, default, iid))
}
unsafe extern "win64" fn class_generic(this: Object, ty: Wide, count: u32, list: Names) -> HRESULT {
    record(this, generic_default("rc(", ty, count, list))
}
unsafe extern "win64" fn set_struct(this: Object, ty: Wide, count: u32, fields: Names) -> HRESULT {
    record(
        this,
        name(ty).and_then(|n| Ok(Metadata::Struct(n, names(count, fields)?))),
    )
}
unsafe extern "win64" fn set_enum(this: Object, ty: Wide, base: Wide) -> HRESULT {
    record(
        this,
        name(ty).and_then(|n| {
            let value = match name(base)?.as_str() {
                "Int32" => "i4",
                "UInt32" => "u4",
                _ => return Err(E_INVALIDARG),
            };
            Ok(Metadata::Enum(n, value))
        }),
    )
}
unsafe fn generic(iid: *const Guid, count: u32, delegate: bool) -> ResultHr<Metadata> {
    if !(1..MAX_ELEMENTS).contains(&(count as usize)) {
        return Err(E_INVALIDARG);
    }
    Ok(Metadata::Generic {
        piid: id(iid)?,
        arity: count as usize,
        delegate,
    })
}
unsafe extern "win64" fn set_generic(this: Object, piid: *const Guid, count: u32) -> HRESULT {
    record(this, generic(piid, count, false))
}
unsafe extern "win64" fn set_generic_delegate(
    this: Object,
    piid: *const Guid,
    count: u32,
) -> HRESULT {
    record(this, generic(piid, count, true))
}

fn builder_table() -> *const usize {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            set_interface as *const () as usize,
            set_delegate as *const () as usize,
            group_simple as *const () as usize,
            group_generic as *const () as usize,
            class_simple as *const () as usize,
            class_generic as *const () as usize,
            set_struct as *const () as usize,
            set_enum as *const () as usize,
            set_generic as *const () as usize,
            set_generic_delegate as *const () as usize,
        ]
    })
}

unsafe fn locate(locator: Object, ty: &str) -> ResultHr<Metadata> {
    let target = interface::method(locator, 0)?;
    let text: Vec<u16> = ty.encode_utf16().chain([0]).collect();
    let mut builder = builder_table();
    let address = std::ptr::addr_of_mut!(builder) as usize;
    BUILDERS.with(|active| active.borrow_mut().insert(address, None));
    let hr = crate::call_guest8(
        target,
        locator as u64,
        text.as_ptr() as u64,
        address as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    let value = BUILDERS
        .with(|active| active.borrow_mut().remove(&address))
        .flatten();
    match value {
        Some(Err(error)) => Err(error),
        _ if hr < 0 => Err(hr),
        Some(Ok(value)) => Ok(value),
        None => Err(E_INVALIDARG),
    }
}

fn primitive(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "UInt8" => "u1",
        "Int16" => "i2",
        "UInt16" => "u2",
        "Int32" => "i4",
        "UInt32" => "u4",
        "Int64" => "i8",
        "UInt64" => "u8",
        "Single" => "f4",
        "Double" => "f8",
        "Boolean" => "b1",
        "Char16" => "c2",
        "String" => "string",
        "Guid" => "g16",
        "Object" => "cinterface(IInspectable)",
        _ => return None,
    })
}

#[derive(PartialEq)]
enum Kind {
    Interface,
    GenericInterface,
    GenericDelegate,
    Other,
}

struct Signature {
    locator: Object,
    text: String,
    remaining: usize,
    expanding: HashSet<String>,
}

impl Signature {
    fn append(&mut self, text: &str) -> ResultHr<()> {
        if self.text.len() + text.len() > MAX_TEXT {
            return Err(E_INVALIDARG);
        }
        self.text
            .try_reserve(text.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        self.text.push_str(text);
        Ok(())
    }

    fn iid(&mut self, guid: Guid) -> ResultHr<()> {
        // Guid::Debug can append a registered diagnostic name.
        let canonical = unsafe { crate::misc::guid_string(guid.to_bytes().as_ptr()) };
        self.append(&canonical.to_ascii_lowercase())
    }

    unsafe fn whole(&mut self, list: &[String], depth: usize) -> ResultHr<Kind> {
        let mut input = list.iter();
        let kind = self.one(&mut input, depth)?;
        if !input.as_slice().is_empty() {
            return Err(E_INVALIDARG);
        }
        Ok(kind)
    }

    unsafe fn one(
        &mut self,
        input: &mut std::slice::Iter<'_, String>,
        depth: usize,
    ) -> ResultHr<Kind> {
        if depth >= MAX_DEPTH || self.remaining == 0 {
            return Err(E_INVALIDARG);
        }
        self.remaining -= 1;
        let ty = input.next().ok_or(E_INVALIDARG)?;
        if let Some(code) = primitive(ty) {
            self.append(code)?;
            return Ok(Kind::Other);
        }
        let metadata = locate(self.locator, ty)?;
        match metadata {
            Metadata::Interface(iid) => {
                self.iid(iid)?;
                return Ok(Kind::Interface);
            }
            Metadata::Delegate(iid) => {
                self.append("delegate(")?;
                self.iid(iid)?;
            }
            Metadata::Generic {
                piid,
                arity,
                delegate,
            } => {
                if input.len() < arity {
                    return Err(E_INVALIDARG);
                }
                self.append("pinterface(")?;
                self.iid(piid)?;
                for _ in 0..arity {
                    self.append(";")?;
                    self.one(input, depth + 1)?;
                }
                self.append(")")?;
                return Ok(if delegate {
                    Kind::GenericDelegate
                } else {
                    Kind::GenericInterface
                });
            }
            Metadata::Enum(ty, base) => {
                self.append("enum(")?;
                self.append(&ty)?;
                self.append(";")?;
                self.append(base)?;
            }
            Metadata::Struct(ty, fields) => {
                if !self.expanding.insert(ty.clone()) {
                    return Err(E_INVALIDARG);
                }
                self.append("struct(")?;
                self.append(&ty)?;
                for field in fields {
                    self.append(";")?;
                    self.whole(std::slice::from_ref(&field), depth + 1)?;
                }
                self.expanding.remove(&ty);
            }
            Metadata::Group {
                prefix,
                name: ty,
                default,
            } => {
                if !self.expanding.insert(ty.clone()) {
                    return Err(E_INVALIDARG);
                }
                self.append(prefix)?;
                self.append(&ty)?;
                self.append(";")?;
                match default {
                    DefaultInterface::Known(iid) => self.iid(iid)?,
                    DefaultInterface::Named(name) => {
                        if self.whole(std::slice::from_ref(&name), depth + 1)? != Kind::Interface {
                            return Err(E_INVALIDARG);
                        }
                    }
                    DefaultInterface::Generic(parts) => {
                        if self.whole(&parts, depth + 1)? != Kind::GenericInterface {
                            return Err(E_INVALIDARG);
                        }
                    }
                }
                self.expanding.remove(&ty);
            }
        }
        self.append(")")?;
        Ok(Kind::Other)
    }
}

// RFC 4122 v5 hashes network-order namespace octets, not the little-endian
// GUID in memory. Convert each numeric field back after applying version bits.
fn instance_id(signature: &str) -> Guid {
    const NS: [u8; 16] = [
        0x11, 0xf4, 0x7a, 0xd5, 0x7b, 0x73, 0x42, 0xc0, 0xab, 0xae, 0x87, 0x8b, 0x1e, 0x16, 0xad,
        0xee,
    ];
    let mut raw = Digest::Sha1.hash_slices(&[&NS, signature.as_bytes()]);
    raw[6] = raw[6] & 0x0f | 0x50;
    raw[8] = raw[8] & 0x3f | 0x80;
    Guid {
        d1: u32::from_be_bytes(raw[..4].try_into().unwrap()),
        d2: u16::from_be_bytes(raw[4..6].try_into().unwrap()),
        d3: u16::from_be_bytes(raw[6..8].try_into().unwrap()),
        d4: raw[8..16].try_into().unwrap(),
    }
}

// The extra is an opaque handle. The pointed-to signature remains stable
// across table growth and is borrowed only until the caller frees the handle.
static EXTRAS: LazyLock<Mutex<HashMap<usize, CString>>> = LazyLock::new(Mutex::default);

fn save_extra(signature: String) -> ResultHr<usize> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let value = CString::new(signature).map_err(|_| E_INVALIDARG)?;
    let mut table = EXTRAS.lock().unwrap_or_else(|e| e.into_inner());
    table.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if id != 0 && id != INVALID_EXTRA && !table.contains_key(&id) {
            table.insert(id, value);
            return Ok(id);
        }
    }
}

pub unsafe extern "win64" fn RoFreeParameterizedTypeExtra(extra: usize) {
    EXTRAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&extra);
}

pub unsafe extern "win64" fn RoParameterizedTypeExtraGetTypeSignature(extra: usize) -> *const u8 {
    EXTRAS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&extra)
        .map_or(null(), |text| text.as_ptr().cast())
}

pub unsafe extern "win64" fn RoGetParameterizedTypeInstanceIID(
    count: u32,
    elements: Names,
    locator: Object,
    iid: *mut Guid,
    extra: *mut usize,
) -> HRESULT {
    if !writable(iid) || (!extra.is_null() && !writable(extra)) {
        return E_POINTER;
    }
    iid.write_unaligned(Guid::ZERO);
    if !extra.is_null() {
        extra.write_unaligned(INVALID_EXTRA);
    }
    if locator.is_null() || count < 2 {
        return E_INVALIDARG;
    }
    let inputs = match names(count, elements) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut signature = Signature {
        locator,
        text: String::new(),
        remaining: MAX_ELEMENTS,
        expanding: HashSet::new(),
    };
    match signature.whole(&inputs, 0) {
        Ok(Kind::GenericInterface | Kind::GenericDelegate) => {}
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    }
    if !writable(iid) || (!extra.is_null() && !writable(extra)) {
        return E_POINTER;
    }
    let value = instance_id(&signature.text);
    if !extra.is_null() {
        match save_extra(signature.text) {
            Ok(handle) => extra.write_unaligned(handle),
            Err(hr) => return hr,
        }
    }
    iid.write_unaligned(value);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;
    use std::ptr::null_mut;

    const REFERENCE: Guid = guid("61c17706-2d65-11e0-9ae8-d48564015472");
    const VECTOR: Guid = guid("bbe1fa4c-b0e3-4583-baef-1f1b2e483e56");
    const EVENT: Guid = guid("22046e87-28b5-4c53-9804-bc69f6ee0299");
    const IFACE: Guid = guid("f7f968c2-b1d8-47e0-98db-1b04f2bba657");
    const NOT_FOUND: HRESULT = 0x80070490_u32 as i32;

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain([0]).collect()
    }

    #[repr(C)]
    struct Locator {
        table: *const usize,
        calls: u32,
        builder: Object,
    }

    impl Locator {
        fn new() -> Self {
            static TABLE: OnceLock<[usize; 1]> = OnceLock::new();
            Self {
                table: register_vtable_once(&TABLE, || [metadata as *const () as usize]),
                calls: 0,
                builder: null_mut(),
            }
        }
    }

    unsafe extern "win64" fn metadata(this: *mut Locator, ty: Wide, out: Object) -> HRESULT {
        (*this).calls += 1;
        (*this).builder = out;
        match name(ty).unwrap().as_str() {
            "Reference" => set_generic(out, &REFERENCE, 1),
            "Vector" => set_generic(out, &VECTOR, 1),
            "Event" => set_generic_delegate(out, &EVENT, 2),
            "I" => set_interface(out, &IFACE),
            "Delegate" => set_delegate(out, &IFACE),
            "Example.Kind" => set_enum(out, ty, wide("UInt32").as_ptr()),
            "Example.Payload" => {
                let values = [wide("Example.Kind"), wide("Double")];
                set_struct(
                    out,
                    ty,
                    2,
                    [values[0].as_ptr(), values[1].as_ptr()].as_ptr(),
                )
            }
            "Cycle" => set_struct(out, ty, 1, [ty].as_ptr()),
            "Class" => class_simple(out, ty, wide("I").as_ptr(), null()),
            "Group" => group_simple(out, ty, wide("I").as_ptr(), &IFACE),
            "GenericClass" | "GenericGroup" => {
                let values = [wide("Reference"), wide("String")];
                let elements = [values[0].as_ptr(), values[1].as_ptr()];
                if name(ty).unwrap() == "GenericClass" {
                    class_generic(out, ty, 2, elements.as_ptr())
                } else {
                    group_generic(out, ty, 2, elements.as_ptr())
                }
            }
            "BadClass" => class_simple(out, ty, wide("Boolean").as_ptr(), null()),
            "BadEnum" => {
                // Builder failures must propagate even when the locator ignores them.
                let _ = set_enum(out, ty, wide("String").as_ptr());
                S_OK
            }
            "Duplicate" => {
                let _ = set_interface(out, &IFACE);
                set_interface(out, &IFACE)
            }
            "Empty" => S_OK,
            "Reentrant" => {
                let names = [wide("Reference"), wide("UInt32")];
                let parts = [names[0].as_ptr(), names[1].as_ptr()];
                let mut nested = Guid::ZERO;
                let hr = RoGetParameterizedTypeInstanceIID(
                    2,
                    parts.as_ptr(),
                    this.cast(),
                    &mut nested,
                    null_mut(),
                );
                if hr < 0 {
                    return hr;
                }
                set_interface(out, &nested)
            }
            _ => NOT_FOUND,
        }
    }

    unsafe fn compute(locator: &mut Locator, list: &[&str]) -> ResultHr<(Guid, String)> {
        let values: Vec<_> = list.iter().map(|s| wide(s)).collect();
        let mut array = vec![0x5a; 2 + 8 * list.len()];
        let slots = array.as_mut_ptr().add(1).cast::<Wide>();
        for (index, name) in values.iter().enumerate() {
            slots.add(index).write_unaligned(name.as_ptr());
        }
        let mut output = [0x5au8; 18];
        let mut handle = [0x5au8; 10];
        let iid = output.as_mut_ptr().add(1).cast::<Guid>();
        let extra = handle.as_mut_ptr().add(1).cast::<usize>();
        let hr = RoGetParameterizedTypeInstanceIID(
            list.len() as u32,
            slots,
            (locator as *mut Locator).cast(),
            iid,
            extra,
        );
        assert_eq!([output[0], output[17], handle[0], handle[9]], [0x5a; 4]);
        let extra = extra.read_unaligned();
        let iid = iid.read_unaligned();
        if hr < 0 {
            assert_eq!(iid, Guid::ZERO);
            assert_eq!(extra, INVALID_EXTRA);
            return Err(hr);
        }
        let text = RoParameterizedTypeExtraGetTypeSignature(extra);
        assert!(!text.is_null());
        let signature = std::ffi::CStr::from_ptr(text.cast())
            .to_str()
            .unwrap()
            .to_owned();
        RoFreeParameterizedTypeExtra(extra);
        assert!(RoParameterizedTypeExtraGetTypeSignature(extra).is_null());
        RoFreeParameterizedTypeExtra(extra);
        Ok((iid, signature))
    }

    #[test]
    fn known_reference_vector_and_struct_guids() {
        unsafe {
            let mut loc = Locator::new();
            let (id, sig) = compute(&mut loc, &["Reference", "UInt32"]).unwrap();
            assert_eq!(id, guid("513ef3af-e784-5325-a91e-97c2b8111cf3"));
            assert_eq!(sig, "pinterface({61c17706-2d65-11e0-9ae8-d48564015472};u4)");
            assert_eq!(loc.calls, 1);
            assert_eq!(set_interface(loc.builder, &IFACE), E_INVALIDARG);
            let (id, _) = compute(&mut loc, &["Vector", "String"]).unwrap();
            assert_eq!(id, guid("2f13c006-a03a-5f69-b090-75a43e33423e"));
            let (id, _) = compute(&mut loc, &["Vector", "Reference", "UInt32"]).unwrap();
            assert_eq!(id, guid("5e10beb8-b8f7-5284-b71f-95fbbec4ae23"));
            let (id, sig) = compute(&mut loc, &["Reference", "Example.Payload"]).unwrap();
            assert_eq!(id, guid("b0ba67b9-fbcc-5808-8825-c65c7e04d4de"));
            assert!(sig.ends_with(";struct(Example.Payload;enum(Example.Kind;u4);f8))"));
        }
    }

    #[test]
    fn metadata_defaults_delegates_and_reentrancy() {
        unsafe {
            let mut loc = Locator::new();
            let (_, sig) = compute(&mut loc, &["Event", "Class", "Group"]).unwrap();
            assert_eq!(
                sig,
                concat!(
                    "pinterface({22046e87-28b5-4c53-9804-bc69f6ee0299};",
                    "rc(Class;{f7f968c2-b1d8-47e0-98db-1b04f2bba657});",
                    "ig(Group;{f7f968c2-b1d8-47e0-98db-1b04f2bba657}))"
                )
            );
            assert_eq!(loc.calls, 4);
            let (_, sig) = compute(&mut loc, &["Event", "GenericClass", "GenericGroup"]).unwrap();
            assert!(sig.contains(";rc(GenericClass;pinterface("));
            assert!(sig.contains(";ig(GenericGroup;pinterface("));
            assert!(sig.ends_with(";string)))"));
            let (_, sig) = compute(&mut loc, &["Event", "Delegate", "Reentrant"]).unwrap();
            assert!(sig.ends_with(";delegate({f7f968c2-b1d8-47e0-98db-1b04f2bba657});{513ef3af-e784-5325-a91e-97c2b8111cf3})"));
        }
    }

    #[test]
    fn malformed_names_metadata_and_callback_failures_publish_no_handle() {
        unsafe {
            let mut loc = Locator::new();
            for list in [
                &["Reference"][..],
                &["Reference", "UInt32", "Boolean"],
                &["Event", "UInt32"],
                &["Reference", "Cycle"],
                &["Reference", "BadClass"],
                &["Reference", "BadEnum"],
                &["Reference", "Duplicate"],
                &["Reference", "Empty"],
                &["Reference", "a;b"],
                &["UInt32", "UInt64"],
            ] {
                assert_eq!(compute(&mut loc, list), Err(E_INVALIDARG), "{list:?}");
            }
            assert_eq!(compute(&mut loc, &["Reference", "Unknown"]), Err(NOT_FOUND));
            let mut deep = vec!["Reference"; MAX_DEPTH];
            deep.push("String");
            assert_eq!(compute(&mut loc, &deep), Err(E_INVALIDARG));
            let mut iid = Guid::ZERO;
            assert_eq!(
                RoGetParameterizedTypeInstanceIID(2, null(), null_mut(), null_mut(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                RoGetParameterizedTypeInstanceIID(
                    u32::MAX,
                    null(),
                    (&mut loc as *mut Locator).cast(),
                    &mut iid,
                    null_mut()
                ),
                E_INVALIDARG
            );
            let invalid = [0xd800, 0];
            assert_eq!(name(invalid.as_ptr()), Err(E_INVALIDARG));
        }
    }
}
