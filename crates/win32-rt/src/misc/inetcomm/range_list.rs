//! Local `IRangeList` COM implementation (`CreateRangeList`).
//!
//! Interface IID and exact 22-slot vtable layout from Wine 12.0-rc2
//! `include/imnxport.idl` (LGPL-2.1-or-later) and Microsoft Learn `IRangeList`.
//! Stores normalized sorted disjoint inclusive `u32` intervals in memory.
//! No network or IMAP transport I/O is performed.

use super::table::{stream, writable};
use super::*;
use crate::kernel32::memory::inaccessible;
use crate::types::E_FAIL;
use std::sync::MutexGuard;

pub(super) const IID_IRANGE_LIST: Guid = guid("8c438160-4ef6-11d0-874f-00aa00530ee9");
const RL_RANGE_ERROR: ULONG = ULONG::MAX;
const MAX_INTERVALS: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Interval {
    low: u32,
    high: u32,
}

#[derive(Default)]
struct RangeListState {
    ranges: Vec<Interval>,
}

impl RangeListState {
    fn clear(&mut self) {
        self.ranges.clear();
    }

    fn contains(&self, value: u32) -> Option<Interval> {
        let idx = self.ranges.partition_point(|r| r.high < value);
        self.ranges
            .get(idx)
            .copied()
            .filter(|r| r.low <= value && value <= r.high)
    }

    fn add(&mut self, a: u32, b: u32) {
        let (mut low, mut high) = if a <= b { (a, b) } else { (b, a) };
        let mut merged = Vec::with_capacity(self.ranges.len() + 1);
        let mut inserted = false;
        for r in self.ranges.iter().copied() {
            if r.high < low.saturating_sub(1) {
                merged.push(r);
            } else if high < r.low.saturating_sub(1) {
                if !inserted {
                    merged.push(Interval { low, high });
                    inserted = true;
                }
                merged.push(r);
            } else {
                low = low.min(r.low);
                high = high.max(r.high);
            }
        }
        if !inserted {
            merged.push(Interval { low, high });
        }
        self.ranges = merged;
    }

    fn delete(&mut self, a: u32, b: u32) {
        let (low, high) = if a <= b { (a, b) } else { (b, a) };
        let mut out = Vec::with_capacity(self.ranges.len() + 1);
        for r in self.ranges.iter().copied() {
            if r.high < low || r.low > high {
                out.push(r);
            } else {
                if r.low < low {
                    out.push(Interval {
                        low: r.low,
                        high: low - 1,
                    });
                }
                if r.high > high {
                    out.push(Interval {
                        low: high + 1,
                        high: r.high,
                    });
                }
            }
        }
        self.ranges = out;
    }

    fn min(&self) -> Option<u32> {
        self.ranges.first().map(|r| r.low)
    }

    fn max(&self) -> Option<u32> {
        self.ranges.last().map(|r| r.high)
    }

    fn next_after(&self, current: u32) -> Option<u32> {
        let target = current.checked_add(1)?;
        let idx = self.ranges.partition_point(|r| r.high < target);
        let r = self.ranges.get(idx)?;
        Some(r.low.max(target))
    }

    fn prev_before(&self, current: u32) -> Option<u32> {
        let target = current.checked_sub(1)?;
        let idx = self.ranges.partition_point(|r| r.low <= target);
        let r = self.ranges.get(idx.checked_sub(1)?)?;
        Some(r.high.min(target))
    }

    fn cardinality_from(&self, start: u32) -> u32 {
        let mut total: u64 = 0;
        for r in &self.ranges {
            if r.high < start {
                continue;
            }
            let lo = r.low.max(start) as u64;
            let hi = r.high as u64;
            total = total.saturating_add(hi - lo + 1);
        }
        total.min(u32::MAX as u64) as u32
    }

    fn to_imap_string(&self) -> String {
        let mut out = String::new();
        for (i, r) in self.ranges.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if r.low == r.high {
                out.push_str(&r.low.to_string());
            } else {
                out.push_str(&format!("{}:{}", r.low, r.high));
            }
        }
        out
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + self.ranges.len() * 8);
        out.extend_from_slice(&(self.ranges.len() as u32).to_le_bytes());
        for r in &self.ranges {
            out.extend_from_slice(&r.low.to_le_bytes());
            out.extend_from_slice(&r.high.to_le_bytes());
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<Vec<Interval>, HRESULT> {
        if bytes.len() < 4 {
            return Err(E_INVALIDARG);
        }
        let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        if count > MAX_INTERVALS || bytes.len() != 4 + count * 8 {
            return Err(E_INVALIDARG);
        }
        let mut state = RangeListState::default();
        for i in 0..count {
            let off = 4 + i * 8;
            let low = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
            let high = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap());
            state.add(low, high);
        }
        Ok(state.ranges)
    }
}

struct RangeListInner {
    state: Mutex<RangeListState>,
}

impl RangeListInner {
    fn lock(&self) -> MutexGuard<'_, RangeListState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

type This = *mut ComObj<RangeListInner>;

unsafe extern "win64" fn rl_qi(this: This, riid: *const Guid, ppv: *mut LPVOID) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IRANGE_LIST])
}

unsafe extern "win64" fn rl_clear(this: This) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.lock().clear();
    S_OK
}

unsafe extern "win64" fn rl_is_in_range(this: This, value: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if (*this).inner.lock().contains(value).is_some() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn rl_min(this: This, pul_min: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pul_min) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().min() {
        Some(v) => {
            pul_min.write_unaligned(v);
            S_OK
        }
        None => {
            pul_min.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_max(this: This, pul_max: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pul_max) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().max() {
        Some(v) => {
            pul_max.write_unaligned(v);
            S_OK
        }
        None => {
            pul_max.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_save(
    this: This,
    ppb_dest: *mut *mut u8,
    pul_size: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(ppb_dest) || !writable(pul_size) {
        return E_INVALIDARG;
    }
    ppb_dest.write_unaligned(ptr::null_mut());
    pul_size.write_unaligned(0);
    let data = (*this).inner.lock().encode();
    let buf = CoTaskMemAlloc(data.len()).cast::<u8>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
    ppb_dest.write_unaligned(buf);
    pul_size.write_unaligned(data.len() as ULONG);
    S_OK
}

unsafe extern "win64" fn rl_load(this: This, pb_src: *const u8, ul_size: ULONG) -> HRESULT {
    if this.is_null()
        || pb_src.is_null()
        || ul_size < 4
        || (ul_size as usize) > 4 + MAX_INTERVALS * 8
        || inaccessible(pb_src as usize, ul_size as usize, false).is_some()
    {
        return E_INVALIDARG;
    }
    let slice = std::slice::from_raw_parts(pb_src, ul_size as usize);
    let ranges = match RangeListState::decode(slice) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    (*this).inner.lock().ranges = ranges;
    S_OK
}

unsafe extern "win64" fn rl_add_range(this: This, low: ULONG, high: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.lock().add(low, high);
    S_OK
}

unsafe extern "win64" fn rl_add_single_value(this: This, value: ULONG) -> HRESULT {
    rl_add_range(this, value, value)
}

unsafe fn read_other_ranges(other: LPVOID) -> Result<Vec<Interval>, HRESULT> {
    if other.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut ptr_buf: *mut u8 = ptr::null_mut();
    let mut size: ULONG = 0;
    // IRangeList::Save is vtable slot 7.
    let hr = stream::call(
        other,
        7,
        &[
            ptr::addr_of_mut!(ptr_buf) as u64,
            ptr::addr_of_mut!(size) as u64,
        ],
    );
    if hr < 0 {
        return Err(hr);
    }
    if ptr_buf.is_null() || size < 4 || inaccessible(ptr_buf as usize, size as usize, false).is_some()
    {
        if !ptr_buf.is_null() {
            CoTaskMemFree(ptr_buf.cast());
        }
        return Err(E_INVALIDARG);
    }
    let res = RangeListState::decode(std::slice::from_raw_parts(ptr_buf, size as usize));
    CoTaskMemFree(ptr_buf.cast());
    res
}

unsafe extern "win64" fn rl_add_range_list(this: This, prl: LPVOID) -> HRESULT {
    if this.is_null() || prl.is_null() {
        return E_INVALIDARG;
    }
    let ranges = match read_other_ranges(prl) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let mut st = (*this).inner.lock();
    for r in ranges {
        st.add(r.low, r.high);
    }
    S_OK
}

unsafe extern "win64" fn rl_delete_range(this: This, low: ULONG, high: ULONG) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).inner.lock().delete(low, high);
    S_OK
}

unsafe extern "win64" fn rl_delete_single_value(this: This, value: ULONG) -> HRESULT {
    rl_delete_range(this, value, value)
}

unsafe extern "win64" fn rl_delete_range_list(this: This, prl: LPVOID) -> HRESULT {
    if this.is_null() || prl.is_null() {
        return E_INVALIDARG;
    }
    let ranges = match read_other_ranges(prl) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let mut st = (*this).inner.lock();
    for r in ranges {
        st.delete(r.low, r.high);
    }
    S_OK
}

unsafe extern "win64" fn rl_min_of_range(
    this: This,
    value: ULONG,
    pul_min: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(pul_min) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().contains(value) {
        Some(r) => {
            pul_min.write_unaligned(r.low);
            S_OK
        }
        None => {
            pul_min.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_max_of_range(
    this: This,
    value: ULONG,
    pul_max: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(pul_max) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().contains(value) {
        Some(r) => {
            pul_max.write_unaligned(r.high);
            S_OK
        }
        None => {
            pul_max.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_range_to_imap_string(
    this: This,
    ppsz_dest: *mut LPSTR,
    pdw_len: *mut DWORD,
) -> HRESULT {
    if this.is_null() || !writable(ppsz_dest) || !writable(pdw_len) {
        return E_INVALIDARG;
    }
    ppsz_dest.write_unaligned(ptr::null_mut());
    pdw_len.write_unaligned(0);
    let text = (*this).inner.lock().to_imap_string();
    let bytes = text.as_bytes();
    let buf = CoTaskMemAlloc(bytes.len() + 1).cast::<u8>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    if !bytes.is_empty() {
        ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    buf.add(bytes.len()).write_unaligned(0);
    ppsz_dest.write_unaligned(buf);
    pdw_len.write_unaligned(bytes.len() as DWORD);
    S_OK
}

unsafe extern "win64" fn rl_next(this: This, current: ULONG, pul_next: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pul_next) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().next_after(current) {
        Some(v) => {
            pul_next.write_unaligned(v);
            S_OK
        }
        None => {
            pul_next.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_prev(this: This, current: ULONG, pul_prev: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pul_prev) {
        return E_INVALIDARG;
    }
    match (*this).inner.lock().prev_before(current) {
        Some(v) => {
            pul_prev.write_unaligned(v);
            S_OK
        }
        None => {
            pul_prev.write_unaligned(RL_RANGE_ERROR);
            E_FAIL
        }
    }
}

unsafe extern "win64" fn rl_cardinality(this: This, pul_card: *mut ULONG) -> HRESULT {
    if this.is_null() || !writable(pul_card) {
        return E_INVALIDARG;
    }
    pul_card.write_unaligned((*this).inner.lock().cardinality_from(0));
    S_OK
}

unsafe extern "win64" fn rl_cardinality_from(
    this: This,
    ul_start: ULONG,
    pul_card: *mut ULONG,
) -> HRESULT {
    if this.is_null() || !writable(pul_card) {
        return E_INVALIDARG;
    }
    pul_card.write_unaligned((*this).inner.lock().cardinality_from(ul_start));
    S_OK
}

fn rl_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 22]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rl_qi as *const () as usize,
            com_add_ref::<RangeListInner> as *const () as usize,
            com_release::<RangeListInner> as *const () as usize,
            rl_clear as *const () as usize,
            rl_is_in_range as *const () as usize,
            rl_min as *const () as usize,
            rl_max as *const () as usize,
            rl_save as *const () as usize,
            rl_load as *const () as usize,
            rl_add_range as *const () as usize,
            rl_add_single_value as *const () as usize,
            rl_add_range_list as *const () as usize,
            rl_delete_range as *const () as usize,
            rl_delete_single_value as *const () as usize,
            rl_delete_range_list as *const () as usize,
            rl_min_of_range as *const () as usize,
            rl_max_of_range as *const () as usize,
            rl_range_to_imap_string as *const () as usize,
            rl_next as *const () as usize,
            rl_prev as *const () as usize,
            rl_cardinality as *const () as usize,
            rl_cardinality_from as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CreateRangeList(pp_range_list: *mut LPVOID) -> HRESULT {
    if !writable(pp_range_list) {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        rl_vtbl(),
        RangeListInner {
            state: Mutex::new(RangeListState::default()),
        },
    );
    pp_range_list.write_unaligned(obj.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_list_merges_splits_serializes_and_formats_imap() {
        unsafe {
            assert_eq!(CreateRangeList(ptr::null_mut()), E_INVALIDARG);
            let mut rl: LPVOID = ptr::null_mut();
            assert_eq!(CreateRangeList(&mut rl), S_OK);
            let obj = rl.cast::<ComObj<RangeListInner>>();

            assert_eq!(rl_add_range(obj, 1, 5), S_OK);
            assert_eq!(rl_add_range(obj, 6, 8), S_OK); // adjacent merge -> 1:8
            assert_eq!(rl_add_single_value(obj, 12), S_OK);
            assert_eq!(rl_delete_single_value(obj, 4), S_OK); // split -> 1:3,5:8,12

            assert_eq!(rl_is_in_range(obj, 3), S_OK);
            assert_eq!(rl_is_in_range(obj, 4), S_FALSE);
            assert_eq!(rl_is_in_range(obj, 12), S_OK);

            let mut v = 0u32;
            assert_eq!(rl_min(obj, &mut v), S_OK);
            assert_eq!(v, 1);
            assert_eq!(rl_max(obj, &mut v), S_OK);
            assert_eq!(v, 12);
            assert_eq!(rl_min_of_range(obj, 7, &mut v), S_OK);
            assert_eq!(v, 5);
            assert_eq!(rl_max_of_range(obj, 7, &mut v), S_OK);
            assert_eq!(v, 8);
            assert_eq!(rl_next(obj, 3, &mut v), S_OK);
            assert_eq!(v, 5);
            assert_eq!(rl_prev(obj, 5, &mut v), S_OK);
            assert_eq!(v, 3);
            assert_eq!(rl_cardinality(obj, &mut v), S_OK);
            assert_eq!(v, 8);
            assert_eq!(rl_cardinality_from(obj, 6, &mut v), S_OK);
            assert_eq!(v, 4);

            let mut imap: LPSTR = ptr::null_mut();
            let mut len = 0u32;
            assert_eq!(rl_range_to_imap_string(obj, &mut imap, &mut len), S_OK);
            assert_eq!(strings::from_ansi(imap), "1:3,5:8,12");
            assert_eq!(len, 10);
            CoTaskMemFree(imap.cast());

            let mut blob: *mut u8 = ptr::null_mut();
            let mut blob_len = 0u32;
            assert_eq!(rl_save(obj, &mut blob, &mut blob_len), S_OK);

            let mut rl2: LPVOID = ptr::null_mut();
            assert_eq!(CreateRangeList(&mut rl2), S_OK);
            let obj2 = rl2.cast::<ComObj<RangeListInner>>();
            assert_eq!(rl_load(obj2, blob, blob_len), S_OK);
            CoTaskMemFree(blob.cast());

            assert_eq!(rl_delete_range_list(obj, rl2), S_OK);
            assert_eq!(rl_cardinality(obj, &mut v), S_OK);
            assert_eq!(v, 0);
            assert_eq!(rl_min(obj, &mut v), E_FAIL);
            assert_eq!(v, RL_RANGE_ERROR);

            com_call_release(rl2);
            com_call_release(rl);
        }
    }
}
