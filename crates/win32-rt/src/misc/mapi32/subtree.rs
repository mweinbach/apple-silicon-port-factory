//! Local `HrValidateIPMSubtree` operating on a caller-supplied `IMsgStore`
//! COM object.
//!
//! ABI and folder tags/flags from MinGW-w64 public-domain `mapiutil.h`,
//! `mapitags.h`, and `mapidefs.h`, plus Microsoft Learn `HrValidateIPMSubtree`.
//! Validates (and with `MAPI_FORCE_CREATE`, creates) the standard IPM subtree
//! folders on the provided `IMsgStore` and updates `PR_VALID_FOLDER_MASK`.

use super::values::{self as v, out};
use super::*;

const MAPI_FORCE_CREATE: ULONG = 1;
const MAPI_FULL_IPM_TREE: ULONG = 2;
const MAPI_MODIFY: ULONG = 0x0000_0001;
const OPEN_IF_EXISTS: ULONG = 0x0000_0200;
const FOLDER_GENERIC: ULONG = 1;
const FOLDER_SEARCH: ULONG = 2;

const PR_ENTRYID: ULONG = 0x0FFF_0102;
const PR_VALID_FOLDER_MASK: ULONG = 0x35DF_0003;
const PR_IPM_SUBTREE_ENTRYID: ULONG = 0x35E0_0102;
const PR_IPM_OUTBOX_ENTRYID: ULONG = 0x35E2_0102;
const PR_IPM_WASTEBASKET_ENTRYID: ULONG = 0x35E3_0102;
const PR_IPM_SENTMAIL_ENTRYID: ULONG = 0x35E4_0102;
const PR_VIEWS_ENTRYID: ULONG = 0x35E5_0102;
const PR_COMMON_VIEWS_ENTRYID: ULONG = 0x35E6_0102;
const PR_FINDER_ENTRYID: ULONG = 0x35E7_0102;

const FOLDER_IPM_SUBTREE_VALID: ULONG = 0x0000_0001;
const FOLDER_IPM_OUTBOX_VALID: ULONG = 0x0000_0004;
const FOLDER_IPM_WASTEBASKET_VALID: ULONG = 0x0000_0008;
const FOLDER_IPM_SENTMAIL_VALID: ULONG = 0x0000_0010;
const FOLDER_VIEWS_VALID: ULONG = 0x0000_0020;
const FOLDER_COMMON_VIEWS_VALID: ULONG = 0x0000_0040;
const FOLDER_FINDER_VALID: ULONG = 0x0000_0080;

struct FolderSpec {
    tag: ULONG,
    mask: ULONG,
    under_ipm: bool,
    folder_type: ULONG,
    name: &'static [u8],
    full_only: bool,
}

const SPECS: &[FolderSpec] = &[
    FolderSpec {
        tag: PR_IPM_SUBTREE_ENTRYID,
        mask: FOLDER_IPM_SUBTREE_VALID,
        under_ipm: false,
        folder_type: FOLDER_GENERIC,
        name: b"Top of Information Store\0",
        full_only: false,
    },
    FolderSpec {
        tag: PR_FINDER_ENTRYID,
        mask: FOLDER_FINDER_VALID,
        under_ipm: false,
        folder_type: FOLDER_SEARCH,
        name: b"Finder\0",
        full_only: false,
    },
    FolderSpec {
        tag: PR_VIEWS_ENTRYID,
        mask: FOLDER_VIEWS_VALID,
        under_ipm: false,
        folder_type: FOLDER_GENERIC,
        name: b"Views\0",
        full_only: true,
    },
    FolderSpec {
        tag: PR_COMMON_VIEWS_ENTRYID,
        mask: FOLDER_COMMON_VIEWS_VALID,
        under_ipm: false,
        folder_type: FOLDER_GENERIC,
        name: b"Common Views\0",
        full_only: true,
    },
    FolderSpec {
        tag: PR_IPM_WASTEBASKET_ENTRYID,
        mask: FOLDER_IPM_WASTEBASKET_VALID,
        under_ipm: true,
        folder_type: FOLDER_GENERIC,
        name: b"Deleted Items\0",
        full_only: false,
    },
    FolderSpec {
        tag: PR_IPM_OUTBOX_ENTRYID,
        mask: FOLDER_IPM_OUTBOX_VALID,
        under_ipm: true,
        folder_type: FOLDER_GENERIC,
        name: b"Outbox\0",
        full_only: true,
    },
    FolderSpec {
        tag: PR_IPM_SENTMAIL_ENTRYID,
        mask: FOLDER_IPM_SENTMAIL_VALID,
        under_ipm: true,
        folder_type: FOLDER_GENERIC,
        name: b"Sent Items\0",
        full_only: true,
    },
];

#[repr(C)]
struct SingleTag {
    c_values: ULONG,
    tag: ULONG,
}

#[repr(C)]
struct StoreTags {
    c_values: ULONG,
    tags: [ULONG; 8],
}

unsafe fn open_entry(mdb: LPVOID, eid: &[u8], flags: ULONG) -> Result<LPVOID, HRESULT> {
    let mut obj_type: ULONG = 0;
    let mut folder: LPVOID = ptr::null_mut();
    let (cb, ptr_eid) = if eid.is_empty() {
        (0u64, 0u64)
    } else {
        (eid.len() as u64, eid.as_ptr() as u64)
    };
    // IMsgStore::OpenEntry is vtable slot 17.
    v::call(
        mdb,
        17,
        &[
            cb,
            ptr_eid,
            0,
            flags as u64,
            ptr::addr_of_mut!(obj_type) as u64,
            ptr::addr_of_mut!(folder) as u64,
        ],
    )?;
    if folder.is_null() {
        return Err(MAPI_E_NOT_FOUND);
    }
    Ok(folder)
}

unsafe fn get_entry_id(folder: LPVOID) -> Result<Vec<u8>, HRESULT> {
    let tags = SingleTag {
        c_values: 1,
        tag: PR_ENTRYID,
    };
    let mut count: ULONG = 0;
    let mut props: *mut SPropValue = ptr::null_mut();
    // IMAPIProp::GetProps is vtable slot 5.
    v::call(
        folder,
        5,
        &[
            ptr::addr_of!(tags) as u64,
            0,
            ptr::addr_of_mut!(count) as u64,
            ptr::addr_of_mut!(props) as u64,
        ],
    )?;
    if props.is_null() || count == 0 {
        return Err(MAPI_E_NOT_FOUND);
    }
    let val = ptr::read_unaligned(props);
    let out = if val.ulPropTag == PR_ENTRYID {
        let bin = val.bin();
        if bin.cb > 0
            && !bin.lpb.is_null()
            && validation::readable(bin.lpb as usize, bin.cb as usize)
        {
            let mut bytes = vec![0u8; bin.cb as usize];
            copy_bytes(bin.lpb, bytes.as_mut_ptr(), bin.cb as usize);
            Ok(bytes)
        } else {
            Err(MAPI_E_NOT_FOUND)
        }
    } else {
        Err(MAPI_E_NOT_FOUND)
    };
    MAPIFreeBuffer(props.cast());
    out
}

unsafe fn create_subfolder(parent: LPVOID, spec: &FolderSpec) -> Result<(LPVOID, Vec<u8>), HRESULT> {
    let mut folder: LPVOID = ptr::null_mut();
    // IMAPIFolder::CreateFolder is vtable slot 22.
    v::call(
        parent,
        22,
        &[
            spec.folder_type as u64,
            spec.name.as_ptr() as u64,
            0,
            0,
            OPEN_IF_EXISTS as u64,
            ptr::addr_of_mut!(folder) as u64,
        ],
    )?;
    if folder.is_null() {
        return Err(MAPI_E_CALL_FAILED);
    }
    match get_entry_id(folder) {
        Ok(eid) => Ok((folder, eid)),
        Err(hr) => {
            com_call_release(folder);
            Err(hr)
        }
    }
}

pub(crate) unsafe extern "win64" fn HrValidateIPMSubtree(
    lp_mdb: LPVOID,
    ul_flags: ULONG,
    lpc_values: *mut ULONG,
    lpp_values: *mut *mut SPropValue,
    lpp_err: *mut LPVOID,
) -> HRESULT {
    if !lpp_err.is_null() {
        if !out(lpp_err) {
            return E_INVALIDARG;
        }
        write_null_out(lpp_err);
    }
    if !lpc_values.is_null() {
        if !out(lpc_values) {
            return E_INVALIDARG;
        }
        ptr::write_unaligned(lpc_values, 0);
    }
    if !lpp_values.is_null() {
        if !out(lpp_values) {
            return E_INVALIDARG;
        }
        write_null_out(lpp_values);
    }
    if lp_mdb.is_null() || ul_flags & !(MAPI_FORCE_CREATE | MAPI_FULL_IPM_TREE | MAPI_UNICODE) != 0
    {
        return E_INVALIDARG;
    }

    let force_create = ul_flags & MAPI_FORCE_CREATE != 0;
    let full_tree = ul_flags & MAPI_FULL_IPM_TREE != 0;

    let query_tags = StoreTags {
        c_values: 8,
        tags: [
            PR_VALID_FOLDER_MASK,
            PR_IPM_SUBTREE_ENTRYID,
            PR_FINDER_ENTRYID,
            PR_VIEWS_ENTRYID,
            PR_COMMON_VIEWS_ENTRYID,
            PR_IPM_WASTEBASKET_ENTRYID,
            PR_IPM_OUTBOX_ENTRYID,
            PR_IPM_SENTMAIL_ENTRYID,
        ],
    };
    let mut got_count: ULONG = 0;
    let mut got_props: *mut SPropValue = ptr::null_mut();
    if let Err(hr) = v::call(
        lp_mdb,
        5,
        &[
            ptr::addr_of!(query_tags) as u64,
            0,
            ptr::addr_of_mut!(got_count) as u64,
            ptr::addr_of_mut!(got_props) as u64,
        ],
    ) {
        return hr;
    }

    let mut existing: Vec<(ULONG, Vec<u8>)> = Vec::new();
    let mut valid_mask: ULONG = 0;
    if !got_props.is_null() && got_count > 0 {
        for i in 0..(got_count as usize) {
            let p = ptr::read_unaligned(got_props.add(i));
            if p.ulPropTag == PR_VALID_FOLDER_MASK {
                valid_mask = p.u4();
            } else if prop_type(p.ulPropTag) == PT_BINARY {
                let bin = p.bin();
                if bin.cb > 0
                    && !bin.lpb.is_null()
                    && validation::readable(bin.lpb as usize, bin.cb as usize)
                {
                    let mut b = vec![0u8; bin.cb as usize];
                    copy_bytes(bin.lpb, b.as_mut_ptr(), bin.cb as usize);
                    existing.push((p.ulPropTag, b));
                }
            }
        }
        MAPIFreeBuffer(got_props.cast());
    }

    let mut root_folder: LPVOID = ptr::null_mut();
    let mut ipm_folder: LPVOID = ptr::null_mut();
    let mut new_mask = valid_mask;
    let mut updated_eids: Vec<(ULONG, Vec<u8>)> = Vec::new();
    let mut result_eids: Vec<(ULONG, Vec<u8>)> = Vec::new();

    let status: Result<(), HRESULT> = (|| {
        for spec in SPECS {
            if spec.full_only && !full_tree {
                continue;
            }
            let cur_eid = existing
                .iter()
                .find(|(t, _)| *t == spec.tag)
                .map(|(_, b)| b.clone());
            let opened = match cur_eid {
                Some(ref eid) => open_entry(lp_mdb, eid, 0).ok().map(|f| (f, eid.clone())),
                None => None,
            };
            if let Some((folder, eid)) = opened {
                new_mask |= spec.mask;
                result_eids.push((spec.tag, eid));
                if spec.tag == PR_IPM_SUBTREE_ENTRYID {
                    ipm_folder = folder;
                } else {
                    com_call_release(folder);
                }
                continue;
            }
            if !force_create {
                new_mask &= !spec.mask;
                continue;
            }
            let parent = if spec.under_ipm {
                if ipm_folder.is_null() {
                    return Err(MAPI_E_NOT_FOUND);
                }
                ipm_folder
            } else {
                if root_folder.is_null() {
                    root_folder = open_entry(lp_mdb, &[], MAPI_MODIFY)?;
                }
                root_folder
            };
            let (folder, eid) = create_subfolder(parent, spec)?;
            new_mask |= spec.mask;
            updated_eids.push((spec.tag, eid.clone()));
            result_eids.push((spec.tag, eid));
            if spec.tag == PR_IPM_SUBTREE_ENTRYID {
                ipm_folder = folder;
            } else {
                com_call_release(folder);
            }
        }
        Ok(())
    })();

    if !ipm_folder.is_null() {
        com_call_release(ipm_folder);
    }
    if !root_folder.is_null() {
        com_call_release(root_folder);
    }
    if let Err(hr) = status {
        return hr;
    }

    if !updated_eids.is_empty() || new_mask != valid_mask {
        let mut to_set: Vec<SPropValue> = Vec::with_capacity(updated_eids.len() + 1);
        let mut mask_prop = SPropValue {
            ulPropTag: PR_VALID_FOLDER_MASK,
            dwAlignPad: 0,
            value: [0u8; 16],
        };
        mask_prop.value[0..4].copy_from_slice(&new_mask.to_le_bytes());
        to_set.push(mask_prop);
        for (tag, bytes) in &mut updated_eids {
            let mut p = SPropValue {
                ulPropTag: *tag,
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            p.set_bin(bytes.len() as ULONG, bytes.as_mut_ptr());
            to_set.push(p);
        }
        // IMAPIProp::SetProps is vtable slot 8.
        if let Err(hr) = v::call(
            lp_mdb,
            8,
            &[to_set.len() as u64, to_set.as_ptr() as u64, 0],
        ) {
            return hr;
        }
    }

    if !lpc_values.is_null() && !lpp_values.is_null() {
        let total = result_eids.len() + 1;
        let Some(buf) = mailbox::Buffer::new::<SPropValue>(total) else {
            return E_OUTOFMEMORY;
        };
        let arr = buf.0.cast::<SPropValue>();
        let mut mask_prop = SPropValue {
            ulPropTag: PR_VALID_FOLDER_MASK,
            dwAlignPad: 0,
            value: [0u8; 16],
        };
        mask_prop.value[0..4].copy_from_slice(&new_mask.to_le_bytes());
        ptr::write_unaligned(arr, mask_prop);
        for (i, (tag, bytes)) in result_eids.iter().enumerate() {
            let Some(dst) = buf.more::<u8>(bytes.len()) else {
                return E_OUTOFMEMORY;
            };
            copy_bytes(bytes.as_ptr(), dst, bytes.len());
            let mut p = SPropValue {
                ulPropTag: *tag,
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            p.set_bin(bytes.len() as ULONG, dst);
            ptr::write_unaligned(arr.add(i + 1), p);
        }
        ptr::write_unaligned(lpc_values, total as ULONG);
        buf.publish(lpp_values);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, register_vtable_once};

    struct MockFolder {
        eid: Vec<u8>,
        next_id: Mutex<u32>,
    }

    unsafe extern "win64" fn mf_qi(
        this: *mut ComObj<MockFolder>,
        _riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        ptr::write_unaligned(ppv, this.cast());
        com_add_ref(this);
        S_OK
    }

    unsafe extern "win64" fn mf_get_props(
        this: *mut ComObj<MockFolder>,
        _tags: *const SPropTagArray,
        _flags: ULONG,
        count: *mut ULONG,
        out_props: *mut *mut SPropValue,
    ) -> HRESULT {
        let eid = &(*this).inner.eid;
        let Some(buf) = mailbox::Buffer::new::<SPropValue>(1) else {
            return E_OUTOFMEMORY;
        };
        let Some(dst) = buf.more::<u8>(eid.len()) else {
            return E_OUTOFMEMORY;
        };
        copy_bytes(eid.as_ptr(), dst, eid.len());
        let mut p = SPropValue {
            ulPropTag: PR_ENTRYID,
            dwAlignPad: 0,
            value: [0u8; 16],
        };
        p.set_bin(eid.len() as ULONG, dst);
        ptr::write_unaligned(buf.0.cast::<SPropValue>(), p);
        ptr::write_unaligned(count, 1);
        buf.publish(out_props);
        S_OK
    }

    unsafe extern "win64" fn mf_create_folder(
        this: *mut ComObj<MockFolder>,
        _ftype: ULONG,
        _name: LPCSTR,
        _comment: LPCSTR,
        _iid: *const Guid,
        _flags: ULONG,
        out_folder: *mut LPVOID,
    ) -> HRESULT {
        let mut guard = (*this).inner.next_id.lock().unwrap();
        *guard += 1;
        let id = *guard;
        drop(guard);
        let f = ComObj::new(
            mf_vtbl(),
            MockFolder {
                eid: id.to_le_bytes().to_vec(),
                next_id: Mutex::new(id * 10),
            },
        );
        ptr::write_unaligned(out_folder, f.cast());
        S_OK
    }

    unsafe extern "win64" fn stub_notimpl() -> HRESULT {
        MAPI_E_NO_SUPPORT
    }

    fn mf_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
        let ni = stub_notimpl as *const () as usize;
        register_vtable_once(&VTBL, || {
            let mut v = [ni; 23];
            v[0] = mf_qi as *const () as usize;
            v[1] = com_add_ref::<MockFolder> as *const () as usize;
            v[2] = com_release::<MockFolder> as *const () as usize;
            v[5] = mf_get_props as *const () as usize;
            v[22] = mf_create_folder as *const () as usize;
            v
        })
    }

    struct MockStore {
        mask: Mutex<ULONG>,
        set_count: AtomicU32,
    }

    unsafe extern "win64" fn ms_qi(
        this: *mut ComObj<MockStore>,
        _riid: *const Guid,
        ppv: *mut LPVOID,
    ) -> HRESULT {
        ptr::write_unaligned(ppv, this.cast());
        com_add_ref(this);
        S_OK
    }

    unsafe extern "win64" fn ms_get_props(
        this: *mut ComObj<MockStore>,
        _tags: *const SPropTagArray,
        _flags: ULONG,
        count: *mut ULONG,
        out_props: *mut *mut SPropValue,
    ) -> HRESULT {
        let mask = *(*this).inner.mask.lock().unwrap();
        let Some(buf) = mailbox::Buffer::new::<SPropValue>(1) else {
            return E_OUTOFMEMORY;
        };
        let mut p = SPropValue {
            ulPropTag: PR_VALID_FOLDER_MASK,
            dwAlignPad: 0,
            value: [0u8; 16],
        };
        p.value[0..4].copy_from_slice(&mask.to_le_bytes());
        ptr::write_unaligned(buf.0.cast::<SPropValue>(), p);
        ptr::write_unaligned(count, 1);
        buf.publish(out_props);
        S_OK
    }

    unsafe extern "win64" fn ms_set_props(
        this: *mut ComObj<MockStore>,
        c_values: ULONG,
        props: *const SPropValue,
        _problems: *mut LPVOID,
    ) -> HRESULT {
        for i in 0..(c_values as usize) {
            let p = ptr::read_unaligned(props.add(i));
            if p.ulPropTag == PR_VALID_FOLDER_MASK {
                *(*this).inner.mask.lock().unwrap() = p.u4();
            }
        }
        (*this).inner.set_count.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn ms_open_entry(
        _this: *mut ComObj<MockStore>,
        cb: ULONG,
        _eid: *const u8,
        _iid: *const Guid,
        _flags: ULONG,
        obj_type: *mut ULONG,
        out_obj: *mut LPVOID,
    ) -> HRESULT {
        if cb != 0 {
            return MAPI_E_NOT_FOUND;
        }
        let root = ComObj::new(
            mf_vtbl(),
            MockFolder {
                eid: vec![1, 0, 0, 0],
                next_id: Mutex::new(10),
            },
        );
        if !obj_type.is_null() {
            ptr::write_unaligned(obj_type, 3);
        }
        ptr::write_unaligned(out_obj, root.cast());
        S_OK
    }

    fn ms_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let ni = stub_notimpl as *const () as usize;
        register_vtable_once(&VTBL, || {
            let mut v = [ni; 18];
            v[0] = ms_qi as *const () as usize;
            v[1] = com_add_ref::<MockStore> as *const () as usize;
            v[2] = com_release::<MockStore> as *const () as usize;
            v[5] = ms_get_props as *const () as usize;
            v[8] = ms_set_props as *const () as usize;
            v[17] = ms_open_entry as *const () as usize;
            v
        })
    }

    #[test]
    fn validate_ipm_subtree_creates_minimal_and_full_folders() {
        unsafe {
            assert_eq!(
                HrValidateIPMSubtree(ptr::null_mut(), 0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
                E_INVALIDARG
            );
            let store = ComObj::new(
                ms_vtbl(),
                MockStore {
                    mask: Mutex::new(0),
                    set_count: AtomicU32::new(0),
                },
            );
            let mut count = 0u32;
            let mut props: *mut SPropValue = ptr::null_mut();
            assert_eq!(
                HrValidateIPMSubtree(
                    store.cast(),
                    MAPI_FORCE_CREATE | MAPI_FULL_IPM_TREE,
                    &mut count,
                    &mut props,
                    ptr::null_mut(),
                ),
                S_OK
            );
            assert_eq!(count, 8); // mask + 7 folders
            let expected_mask = FOLDER_IPM_SUBTREE_VALID
                | FOLDER_FINDER_VALID
                | FOLDER_VIEWS_VALID
                | FOLDER_COMMON_VIEWS_VALID
                | FOLDER_IPM_WASTEBASKET_VALID
                | FOLDER_IPM_OUTBOX_VALID
                | FOLDER_IPM_SENTMAIL_VALID;
            assert_eq!(*(*store).inner.mask.lock().unwrap(), expected_mask);
            assert_eq!((*store).inner.set_count.load(Ordering::Relaxed), 1);
            assert_eq!(MAPIFreeBuffer(props.cast()), 0);
            com_call_release(store.cast());
        }
    }
}
