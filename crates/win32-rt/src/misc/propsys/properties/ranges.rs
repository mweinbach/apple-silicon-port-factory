// IPropertyEnumTypeList and IPropertyEnumType2 for discrete values and
// ranges. Interfaces per Wine 12.0-rc2 include/propsys.idl, Copyright
// 2009 Maarten Lankhorst.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use schema::enumeration::{Entry, Enumeration, Rule, Scalar};

const IID_LIST: Guid = guid("a99400f4-3d84-4557-94ba-1242fb2cc9a6");
const IID_TYPE: Guid = guid("11e1fbf9-2d56-4a6b-8db3-7cd193a471f2");
const IID_TYPE2: Guid = guid("9b6e051c-5ddd-4321-9070-fe2acb55e794");
const PET_DISCRETEVALUE: u32 = 0;
const PET_RANGEDVALUE: u32 = 1;
const PET_ENDRANGE: u32 = 3;

struct Item {
    list: Arc<Enumeration>,
    index: usize,
}

impl Item {
    fn entry(&self) -> &Entry {
        &self.list.entries[self.index]
    }
}

type RangePtr = *mut ComObj<Item>;
type ListPtr = *mut ComObj<Arc<Enumeration>>;

unsafe extern "win64" fn range_qi(
    this: RangePtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_TYPE, IID_TYPE2])
}

unsafe extern "win64" fn range_kind(this: RangePtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(match &ComObj::inner(this).entry().rule {
        Rule::Discrete(_) => PET_DISCRETEVALUE,
        Rule::EndRange(_) => PET_ENDRANGE,
        Rule::Range { .. } => PET_RANGEDVALUE,
    });
    S_OK
}

unsafe fn publish(item: &Item, value: Option<&Scalar>, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    match value {
        None => TYPE_E_ELEMENTNOTFOUND,
        Some(v) => v.publish(item.list.vt, out),
    }
}

unsafe extern "win64" fn discrete_value(this: RangePtr, out: *mut u8) -> HRESULT {
    let item = ComObj::inner(this);
    publish(
        item,
        match &item.entry().rule {
            Rule::Discrete(v) | Rule::EndRange(v) => Some(v),
            _ => None,
        },
        out,
    )
}

unsafe extern "win64" fn range_min(this: RangePtr, out: *mut u8) -> HRESULT {
    let item = ComObj::inner(this);
    publish(
        item,
        match &item.entry().rule {
            Rule::Range { min, .. } | Rule::EndRange(min) => Some(min),
            _ => None,
        },
        out,
    )
}

unsafe extern "win64" fn range_set(this: RangePtr, out: *mut u8) -> HRESULT {
    let item = ComObj::inner(this);
    publish(
        item,
        match &item.entry().rule {
            Rule::Range { set, .. } => set.as_ref(),
            _ => None,
        },
        out,
    )
}

unsafe fn publish_text(text: Option<&str>, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(text) = text else {
        write_null_out(out);
        return TYPE_E_ELEMENTNOTFOUND;
    };
    let label = alloc_cotask_wide(text);
    out.write_unaligned(label);
    if label.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn range_label(this: RangePtr, out: *mut *mut u16) -> HRESULT {
    publish_text(ComObj::inner(this).entry().text.as_deref(), out)
}

unsafe extern "win64" fn image_resource(this: RangePtr, out: *mut *mut u16) -> HRESULT {
    publish_text(ComObj::inner(this).entry().image.as_deref(), out)
}

unsafe extern "win64" fn list_qi(
    this: ListPtr,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, out, &[IID_LIST])
}

unsafe extern "win64" fn count(this: ListPtr, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).entries.len() as u32);
    S_OK
}

unsafe extern "win64" fn at(
    this: ListPtr,
    index: u32,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let list = ComObj::inner(this);
    let index = index as usize;
    if index >= list.entries.len() {
        return E_INVALIDARG;
    }
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            range_qi as *const () as usize,
            com_add_ref::<Item> as *const () as usize,
            com_release::<Item> as *const () as usize,
            range_kind as *const () as usize,
            discrete_value as *const () as usize,
            range_min as *const () as usize,
            range_set as *const () as usize,
            range_label as *const () as usize,
            image_resource as *const () as usize,
        ]
    });
    let obj = ComObj::new(
        vtable,
        Item {
            list: Arc::clone(list),
            index,
        },
    );
    let hr = range_qi(obj, riid, out);
    com_release(obj);
    hr
}

// The public IPropertyEnumTypeList contract explicitly reserves
// GetConditionAt as unsupported, including for an existing range.
unsafe extern "win64" fn condition_at(
    _this: ListPtr,
    index: u32,
    _riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    log::warn!("IPropertyEnumTypeList::GetConditionAt is not supported for index {index}");
    E_NOTIMPL
}

unsafe extern "win64" fn find(this: ListPtr, cmp: *const u8, index: *mut u32) -> HRESULT {
    if index.is_null() {
        return E_POINTER;
    }
    index.write_unaligned(u32::MAX);
    let i = match ComObj::inner(this).find(cmp) {
        Err(hr) => return hr,
        Ok(None) => return TYPE_E_ELEMENTNOTFOUND,
        Ok(Some(i)) => i,
    };
    index.write_unaligned(i as u32);
    S_OK
}

pub(in crate::misc::propsys) unsafe extern "win64" fn enum_types(
    this: *mut ComObj<PropertyDescInner>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(rules) = ComObj::inner(this).desc.enumeration() else {
        return TYPE_E_ELEMENTNOTFOUND;
    };
    static VTABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let vtable = register_vtable_once(&VTABLE, || {
        [
            list_qi as *const () as usize,
            com_add_ref::<Arc<Enumeration>> as *const () as usize,
            com_release::<Arc<Enumeration>> as *const () as usize,
            count as *const () as usize,
            at as *const () as usize,
            condition_at as *const () as usize,
            find as *const () as usize,
        ]
    });
    let obj = ComObj::new(vtable, Arc::clone(rules));
    let hr = list_qi(obj, riid, out);
    com_release(obj);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use std::ptr::null_mut;

    #[test]
    fn media_group_boundaries_use_source_units_and_a_nonselectable_terminal_value() {
        unsafe {
            let duration = find_system_prop_by_name("System.Media.Duration").unwrap();
            let bitrate = find_system_prop_by_name("System.Audio.EncodingBitrate").unwrap();
            let d = duration.enumeration().unwrap();
            let b = bitrate.enumeration().unwrap();
            for (list, n, expected) in [
                (d, 599_999_999u64, Some(0)),
                (d, 600_000_000, Some(1)),
                (d, 36_000_000_000, Some(4)),
                (b, 32_768, Some(0)),
                (b, 32_769, Some(1)),
                (b, 131_073, Some(3)),
                (b, u64::from(u32::MAX), None),
            ] {
                let value = [list.vt as u64, n, 0];
                assert_eq!(list.find(value.as_ptr().cast()), Ok(expected));
            }
            assert!(matches!(&b.entries[4].rule, Rule::EndRange(_)));
        }
    }

    #[test]
    fn rating_range_has_distinct_minimum_and_set_value_and_no_image() {
        unsafe {
            let mut desc = null_mut::<c_void>();
            let mut list = null_mut::<c_void>();
            let mut item = null_mut::<c_void>();
            assert_eq!(
                PSGetPropertyDescriptionByName(
                    strings::to_wide_z("System.Rating").as_ptr(),
                    IID_IPropertyDescription.to_bytes().as_ptr(),
                    &mut desc
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    desc,
                    20,
                    IID_LIST.to_bytes().as_ptr() as u64,
                    (&raw mut list) as u64,
                    0
                ),
                S_OK
            );
            com_call_release(desc);
            assert_eq!(
                com_call_slot(
                    list,
                    4,
                    2,
                    IID_TYPE2.to_bytes().as_ptr() as u64,
                    (&raw mut item) as u64
                ),
                S_OK
            );
            com_call_release(list);
            let mut raw = [0xffu8; 25];
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(item, 4, p as u64, 0, 0),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert_eq!(pv_vt(p), VT_EMPTY);
            for (slot, expected) in [(5, 38), (6, 50)] {
                assert_eq!(com_call_slot(item, slot, p as u64, 0, 0), S_OK);
                assert_eq!(pv_vt(p), VT_UI4);
                assert_eq!(p.add(8).cast::<u32>().read_unaligned(), expected);
            }
            let mut text = 1usize as *mut u16;
            assert_eq!(
                com_call_slot(item, 8, (&raw mut text) as u64, 0, 0),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(text.is_null());
            assert_eq!(com_call_slot(item, 7, (&raw mut text) as u64, 0, 0), S_OK);
            com_call_release(item);
            assert_eq!(strings::from_wide(text), "3 Stars");
            CoTaskMemFree(text.cast());
        }
    }

    #[test]
    fn size_ranges_return_owned_boundaries_and_reject_the_reserved_condition_method() {
        unsafe {
            let mut desc = null_mut::<c_void>();
            let mut list = null_mut::<c_void>();
            assert_eq!(
                PSGetPropertyDescriptionByName(
                    strings::to_wide_z("System.Size").as_ptr(),
                    IID_IPropertyDescription.to_bytes().as_ptr(),
                    &mut desc
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    desc,
                    20,
                    IID_LIST.to_bytes().as_ptr() as u64,
                    (&raw mut list) as u64,
                    0
                ),
                S_OK
            );
            com_call_release(desc);
            let mut count = 0u32;
            assert_eq!(com_call_slot(list, 3, (&raw mut count) as u64, 0, 0), S_OK);
            assert_eq!(count, 7);
            for (n, expected) in [
                (0u64, 0),
                (1024, 1),
                (1_048_576, 2),
                (1_048_577, 3),
                (u64::MAX, 6),
            ] {
                let pv = [VT_UI8 as u64, n, 0];
                assert_eq!(
                    com_call_slot(list, 6, pv.as_ptr() as u64, (&raw mut count) as u64, 0),
                    S_OK
                );
                assert_eq!(count, expected);
            }
            let iid = IID_TYPE;
            let mut range = 1usize as *mut c_void;
            assert_eq!(
                com_call_slot(list, 5, 1, (&raw const iid) as u64, (&raw mut range) as u64),
                E_NOTIMPL
            );
            assert!(range.is_null());
            assert_eq!(
                com_call_slot(list, 4, 3, (&raw const iid) as u64, (&raw mut range) as u64),
                S_OK
            );
            com_call_release(list);
            let mut raw = [0u8; 25];
            let pv = raw.as_mut_ptr().add(1);
            assert_eq!(com_call_slot(range, 5, pv as u64, 0, 0), S_OK);
            assert_eq!(pv_vt(pv), VT_UI8);
            assert_eq!(pv.add(8).cast::<u64>().read_unaligned(), 1_048_577);
            com_call_release(range);
        }
    }
}
