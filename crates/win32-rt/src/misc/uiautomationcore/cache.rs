//! Element-scope UI Automation caches. Adapted from Wine 12.0-rc2
//! dlls/uiautomationcore/uia_client.c (UiaGetUpdatedCache, UiaNodeFromFocus,
//! UiaHUiaNodeFromVariant) and include/uiautomationcoreapi.h.
//! Copyright 2022 Connor McAdams for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::oleaut32::{
    marshal::check, SafeArrayCreate, SafeArrayDestroy, SafeArrayPutElement, VariantClear,
};
use crate::user32::{input::GetFocus, window::WindowFromPoint, POINT};
use std::ptr::null_mut;

type Hr<T> = Result<T, HRESULT>;
const FRAGMENT_ROOT: Guid = guid("620ce2a5-ab8f-40a9-86cb-de3c75599b58");
const VT_VARIANT: u16 = 12;
const TREE_SCOPE_ELEMENT: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    condition: *const i32,
    scope: i32,
    properties: *const i32,
    property_count: i32,
    patterns: *const i32,
    pattern_count: i32,
    mode: i32,
}
const _: () = assert!(size_of::<Request>() == 48);

fn success(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn list(pointer: *const i32, count: i32) -> Hr<Vec<i32>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if !(1..=4096).contains(&count) || check(pointer.cast(), count as usize * 4, false).is_err() {
        return Err(E_INVALIDARG);
    }
    Ok((0..count as usize)
        .map(|i| pointer.add(i).read_unaligned())
        .collect())
}

struct Value(Variant);

impl Drop for Value {
    fn drop(&mut self) {
        unsafe {
            VariantClear((&mut self.0 as *mut Variant).cast());
        }
    }
}

impl Value {
    unsafe fn property(node: HANDLE, id: i32) -> Hr<Self> {
        let mut value = std::mem::zeroed::<Variant>();
        let hr = UiaGetPropertyValue(node, id, &mut value);
        if hr < 0 && hr != E_NOTIMPL {
            return Err(hr);
        }
        Ok(Self(value))
    }
}

// Take a UTF-16 snapshot before running any provider callbacks. A BSTR
// can have embedded NULs and cannot be read as a C string.
unsafe fn string(value: u64) -> Hr<Vec<u16>> {
    if value == 0 {
        return Ok(Vec::new());
    }
    let start = value as *const u8;
    let bytes = pattern::read(start.wrapping_sub(4).cast::<u32>())? as usize;
    if bytes % 2 != 0 || check(start, bytes, false).is_err() {
        return Err(E_INVALIDARG);
    }
    let data = start.cast::<u16>();
    Ok((0..bytes / 2)
        .map(|n| data.add(n).read_unaligned())
        .collect())
}

enum Condition {
    Constant(bool),
    Property(i32, Variant, Option<Vec<u16>>, u32),
    Group(bool, Vec<Condition>),
    Not(Box<Condition>),
}

impl Condition {
    unsafe fn capture(p: *const i32, budget: &mut u32) -> Hr<Self> {
        *budget = budget.checked_sub(1).ok_or(E_INVALIDARG)?;
        let kind = pattern::read(p)?;
        let data = p.cast::<u8>();
        match kind {
            0 | 1 => Ok(Self::Constant(kind == 0)),
            2 => {
                check(data, 36, false).map_err(|_| E_INVALIDARG)?;
                let property = p.add(1).read_unaligned();
                let value = data.add(8).cast::<Variant>().read_unaligned();
                let flags = data.add(32).cast::<u32>().read_unaligned();
                let text = match value.vt {
                    VT_BSTR if flags & !3 == 0 => Some(string(value.val1)?),
                    2..=5 | 11 | 16..=23 if flags == 0 => None,
                    _ => return Err(E_NOTIMPL),
                };
                Ok(Self::Property(property, value, text, flags))
            }
            3 | 4 => {
                check(data, 20, false).map_err(|_| E_INVALIDARG)?;
                let children = data.add(8).cast::<*const *const i32>().read_unaligned();
                let count = data.add(16).cast::<u32>().read_unaligned();
                if count == 0 || count > *budget {
                    return Err(E_INVALIDARG);
                }
                check(children.cast(), count as usize * 8, false).map_err(|_| E_INVALIDARG)?;
                let mut items = Vec::with_capacity(count as usize);
                for i in 0..count as usize {
                    items.push(Self::capture(children.add(i).read_unaligned(), budget)?);
                }
                Ok(Self::Group(kind == 3, items))
            }
            5 => {
                check(data, 16, false).map_err(|_| E_INVALIDARG)?;
                let child = data.add(8).cast::<*const i32>().read_unaligned();
                Ok(Self::Not(Box::new(Self::capture(child, budget)?)))
            }
            _ => Err(E_INVALIDARG),
        }
    }

    unsafe fn matches(&self, node: HANDLE) -> Hr<bool> {
        match self {
            Self::Constant(value) => Ok(*value),
            Self::Not(item) => Ok(!item.matches(node)?),
            Self::Group(and, items) => {
                for item in items {
                    if item.matches(node)? != *and {
                        return Ok(!*and);
                    }
                }
                Ok(*and)
            }
            Self::Property(id, expected, text, flags) => {
                let actual = Value::property(node, *id)?;
                if actual.0.vt != expected.vt {
                    return Ok(false);
                }
                let a = actual.0.val1;
                let b = expected.val1;
                Ok(match expected.vt {
                    2 | 18 => a as u16 == b as u16,
                    3 | 19 | 22 | 23 => a as u32 == b as u32,
                    4 => f32::from_bits(a as u32) == f32::from_bits(b as u32),
                    5 => f64::from_bits(a) == f64::from_bits(b),
                    11 => (a as u16 != 0) == (b as u16 != 0),
                    16 | 17 => a as u8 == b as u8,
                    VT_BSTR => {
                        let normalize = |chars: &[u16]| -> Vec<u16> {
                            if flags & 1 == 0 {
                                chars.to_vec()
                            } else {
                                String::from_utf16_lossy(chars)
                                    .to_lowercase()
                                    .encode_utf16()
                                    .collect()
                            }
                        };
                        let property = normalize(&string(a)?);
                        let wanted = normalize(text.as_deref().unwrap_or_default());
                        if flags & 2 != 0 {
                            wanted.is_empty() || property.windows(wanted.len()).any(|s| s == wanted)
                        } else {
                            property == wanted
                        }
                    }
                    _ => a == b,
                })
            }
        }
    }
}

struct Cache {
    properties: Vec<i32>,
    patterns: Vec<i32>,
    condition: Condition,
    full: bool,
}

struct Array(*mut u8);

impl Drop for Array {
    fn drop(&mut self) {
        unsafe {
            SafeArrayDestroy(self.0);
        }
    }
}

impl Array {
    unsafe fn put(&self, index: i32, value: &Variant) -> Hr<()> {
        success(SafeArrayPutElement(
            self.0,
            [0, index].as_ptr(),
            (value as *const Variant).cast(),
        ))
    }
}

struct TemporaryNode(HANDLE);

impl Drop for TemporaryNode {
    fn drop(&mut self) {
        unsafe {
            UiaNodeRelease(self.0);
        }
    }
}

impl Cache {
    unsafe fn capture(request: *const c_void, normalize: i32, custom: *const c_void) -> Hr<Self> {
        let request = pattern::read(request.cast::<Request>())?;
        if request.scope != TREE_SCOPE_ELEMENT {
            log::warn!("UI Automation cache supports TreeScope_Element only");
            return Err(E_NOTIMPL);
        }
        if !matches!(request.mode, 0 | 1) {
            return Err(E_INVALIDARG);
        }
        let condition = match normalize {
            0 => std::ptr::null(),
            1 => request.condition,
            2 => custom.cast(),
            _ => return Err(E_INVALIDARG),
        };
        let condition = if condition.is_null() {
            Condition::Constant(true)
        } else {
            Condition::capture(condition, &mut 64)?
        };
        let properties = list(request.properties, request.property_count)?;
        if properties.iter().any(|id| !(30000..=30174).contains(id)) {
            return Err(E_INVALIDARG);
        }
        let patterns = list(request.patterns, request.pattern_count)?;
        for id in &patterns {
            pattern::pattern_iid(*id)?;
        }
        Ok(Self {
            properties,
            patterns,
            condition,
            full: request.mode == 1,
        })
    }

    unsafe fn fill(&self, node: &UiaNode, handle: HANDLE) -> Hr<(*mut c_void, *mut u16)> {
        if !self.condition.matches(handle)? {
            // No parent traversal is needed for the constant-false view.
            // Other filters could match an ancestor outside this local node.
            return if matches!(self.condition, Condition::Constant(false)) {
                Ok((null_mut(), null_mut()))
            } else {
                Err(E_NOTIMPL)
            };
        }
        let columns = 1 + self.properties.len() + self.patterns.len();
        let bounds = [1u32, 0, columns as u32, 0];
        let data = Array(SafeArrayCreate(VT_VARIANT, 2, bounds.as_ptr().cast()));
        if data.0.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let mut identity = std::mem::zeroed::<Variant>();
        if self.full {
            let provider = node.provider.as_ref().ok_or(E_NOTIMPL)?;
            identity.vt = VT_UNKNOWN;
            identity.val1 = provider.0 as u64;
        }
        data.put(0, &identity)?;
        for (index, id) in self.properties.iter().enumerate() {
            let value = Value::property(handle, *id)?;
            data.put(index as i32 + 1, &value.0)?;
        }
        for (index, id) in self.patterns.iter().enumerate() {
            let mut value = Value(std::mem::zeroed());
            if let Some(object) = pattern::acquire(node, *id)? {
                value.0.vt = VT_UNKNOWN;
                value.0.val1 = pattern::cached(object) as u64;
            }
            data.put((index + 1 + self.properties.len()) as i32, &value.0)?;
        }
        if node.unavailable() {
            return Err(UIA_E_ELEMENTNOTAVAILABLE);
        }
        let tree = SysAllocString([b'P' as u16, b')' as u16, 0].as_ptr());
        if tree.is_null() {
            return Err(E_OUTOFMEMORY);
        }
        let result = data.0.cast();
        std::mem::forget(data);
        Ok((result, tree))
    }
}

unsafe fn request(
    raw: *const c_void,
    normalize: i32,
    custom: *const c_void,
    data: *mut *mut c_void,
    tree: *mut *mut u16,
    source: impl FnOnce() -> Hr<UiaNode>,
) -> HRESULT {
    if pattern::output(data).is_err() || pattern::output(tree).is_err() {
        return E_INVALIDARG;
    }
    let result = (|| {
        let cache = Cache::capture(raw, normalize, custom)?;
        let node = source()?;
        let temp = TemporaryNode(publish_node(UiaNode {
            hwnd: node.hwnd,
            provider: node.provider.clone(),
            disconnected: false,
        })?);
        cache.fill(&node, temp.0)
    })();
    match result {
        Ok((array, shape)) => {
            data.write_unaligned(array);
            tree.write_unaligned(shape);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub(super) unsafe fn updated(
    handle: HANDLE,
    raw: *const c_void,
    normalize: i32,
    condition: *const c_void,
    data: *mut *mut c_void,
    tree: *mut *mut u16,
) -> HRESULT {
    request(raw, normalize, condition, data, tree, || snapshot(handle))
}

unsafe fn window_node(hwnd: HWND, point: Option<(f64, f64)>) -> Hr<UiaNode> {
    if hwnd.is_null() {
        return Err(UIA_E_ELEMENTNOTAVAILABLE);
    }
    let mut handle = null_mut();
    success(UiaNodeFromHandle(hwnd, &mut handle))?;
    let temp = TemporaryNode(handle);
    let node = snapshot(temp.0)?;
    let provider = node.provider.as_ref().ok_or(UIA_E_ELEMENTNOTAVAILABLE)?;
    let root = match pattern::query(provider.0, &FRAGMENT_ROOT) {
        Ok(object) => object,
        Err(E_NOINTERFACE) => return Ok(node),
        Err(hr) => return Err(hr),
    };
    let mut found: *mut c_void = null_mut();
    let out = &mut found as *mut *mut c_void as u64;
    let hr = match point {
        Some((x, y)) => pattern::doubles(root.as_ptr(), 3, x, y, out),
        None => {
            let target = crate::misc::combase::interface::method(root.as_ptr(), 4)?;
            crate::call_guest8(target, root.as_ptr() as u64, out, 0, 0, 0, 0, 0, 0) as HRESULT
        }
    };
    success(hr)?;
    if found.is_null() {
        return Ok(node);
    }
    crate::misc::combase::interface::method(found, 2)?;
    let child = crate::com::ComPtr::from_raw(found).ok_or(E_NOINTERFACE)?;
    let simple = pattern::query(child.as_ptr(), &IID_IRAW_ELEMENT_PROVIDER_SIMPLE)?;
    Ok(UiaNode {
        hwnd,
        provider: Some(ProviderRef::owned(simple.into_raw())),
        disconnected: false,
    })
}

pub(super) unsafe fn focused(
    raw: *const c_void,
    data: *mut *mut c_void,
    tree: *mut *mut u16,
) -> HRESULT {
    request(raw, 1, std::ptr::null(), data, tree, || {
        window_node(GetFocus(), None)
    })
}

pub(super) unsafe extern "win64" fn from_point(
    x: f64,
    y: f64,
    raw: *const c_void,
    data: *mut *mut c_void,
    tree: *mut *mut u16,
) -> HRESULT {
    request(raw, 1, std::ptr::null(), data, tree, || {
        if ![x, y]
            .iter()
            .all(|v| v.is_finite() && (i32::MIN as f64..=i32::MAX as f64).contains(v))
        {
            return Err(E_INVALIDARG);
        }
        let hwnd = WindowFromPoint(POINT {
            x: x as i32,
            y: y as i32,
        });
        window_node(hwnd, Some((x, y)))
    })
}
crate::win64_bridge!(fn from_point(f64, f64, *const c_void, *mut *mut c_void, *mut *mut u16) -> HRESULT);
