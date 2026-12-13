//! IMFASFStreamSelector, defined by wmcontainer.h. Build one output per
//! connected set of mutually exclusive tracks. Stream numbers are 1..127,
//! so a u128 can represent a complete ASF stream selection losslessly.
//!
//! https://learn.microsoft.com/windows/win32/api/wmcontainer/nn-wmcontainer-imfasfstreamselector
//! https://learn.microsoft.com/windows/win32/medfound/using-mutual-exclusion-for-asf-streams
//! Wine 12.0-rc2 dlls/mf/mf.spec lists the factory without a body.

mod bandwidth;
mod profile;

use super::{check_hr, receive_com};
use crate::com::{
    com_add_ref, com_call_slot, com_release, guid, qi_helper, register_vtable, ComObj, ComPtr,
    Guid, IID_IUnknown,
};
use crate::misc::mferror::{
    MF_E_ATTRIBUTENOTFOUND, MF_E_INVALIDREQUEST, MF_E_INVALIDSTREAMNUMBER, MF_E_NOT_FOUND,
    MF_E_UNSUPPORTED_REPRESENTATION,
};
use crate::types::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Mutex, MutexGuard, OnceLock};

type Hr<T> = Result<T, HRESULT>;
type Object = *mut c_void;
type SelectorPtr = *mut ComObj<Selector>;
const IID: Guid = guid("d01bad4a-4fa0-4a60-9349-c27e62da9d41");
const BITRATE: Guid = guid("72178c2c-e45b-11d5-bc2a-00b0d0f3f4ab");
const DISABLE_THINNING: u32 = 1;
const USE_AVERAGE: u32 = 2;
const OFF: u32 = 0;
const CLEAN: u32 = 1;
const ALL: u32 = 2;

struct Track {
    number: u16,
    mask: u128,
    average: Option<u32>,
    maximum: Option<u32>,
    priority: usize,
}

struct Exclusion {
    object: ComPtr,
    members: u128,
    records: Vec<u128>,
    kind: Guid,
}

struct Output {
    members: u128,
    exclusions: Vec<usize>,
}

struct Options {
    flags: u32,
    selection: Vec<u32>,
    record: Vec<Option<usize>>,
}

struct Selector {
    tracks: Vec<Track>,
    exclusions: Vec<Exclusion>,
    outputs: Vec<Output>,
    mandatory: u128,
    options: Mutex<Options>,
}

impl Selector {
    fn options(&self) -> MutexGuard<'_, Options> {
        self.options.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn output(&self, index: u32) -> Hr<&Output> {
        self.outputs.get(index as usize).ok_or(MF_E_INVALIDREQUEST)
    }

    fn exclusion(&self, output: u32, index: u32) -> Hr<usize> {
        self.output(output)?
            .exclusions
            .get(index as usize)
            .copied()
            .ok_or(MF_E_INVALIDREQUEST)
    }
}

unsafe fn write_u32(out: *mut u32, value: impl FnOnce() -> Hr<u32>) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match value() {
        Ok(value) => {
            out.write_unaligned(value);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn query(this: SelectorPtr, iid: *const Guid, out: *mut Object) -> HRESULT {
    qi_helper(this, iid, out, &[IID])
}

unsafe extern "win64" fn stream_count(this: SelectorPtr, out: *mut u32) -> HRESULT {
    write_u32(out, || Ok(ComObj::inner(this).tracks.len() as u32))
}

unsafe extern "win64" fn output_count(this: SelectorPtr, out: *mut u32) -> HRESULT {
    write_u32(out, || Ok(ComObj::inner(this).outputs.len() as u32))
}

unsafe extern "win64" fn track_count(this: SelectorPtr, index: u32, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        Ok(ComObj::inner(this).output(index)?.members.count_ones())
    })
}

unsafe extern "win64" fn track_numbers(this: SelectorPtr, index: u32, out: *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let selector = ComObj::inner(this);
    let Ok(output) = selector.output(index) else {
        return MF_E_INVALIDREQUEST;
    };
    for (i, track) in selector
        .tracks
        .iter()
        .filter(|t| output.members & t.mask != 0)
        .enumerate()
    {
        out.add(i).write_unaligned(track.number);
    }
    S_OK
}

unsafe extern "win64" fn find_output(this: SelectorPtr, number: u16, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        let mask = 1u128
            .checked_shl(number.into())
            .ok_or(MF_E_INVALIDREQUEST)?;
        ComObj::inner(this)
            .outputs
            .iter()
            .position(|o| o.members & mask != 0)
            .map(|i| i as u32)
            .ok_or(MF_E_INVALIDREQUEST)
    })
}

unsafe extern "win64" fn get_override(this: SelectorPtr, index: u32, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        ComObj::inner(this)
            .options()
            .selection
            .get(index as usize)
            .copied()
            .ok_or(MF_E_INVALIDREQUEST)
    })
}

unsafe extern "win64" fn set_override(this: SelectorPtr, index: u32, selection: u32) -> HRESULT {
    if selection > ALL {
        return E_INVALIDARG;
    }
    let selector = ComObj::inner(this);
    let Ok(output) = selector.output(index) else {
        return MF_E_INVALIDREQUEST;
    };
    let mut options = selector.options();
    if (selection == OFF && output.members & selector.mandatory != 0)
        || (selection == CLEAN && options.flags & DISABLE_THINNING != 0)
    {
        return MF_E_INVALIDREQUEST;
    }
    options.selection[index as usize] = selection;
    S_OK
}

unsafe extern "win64" fn mutex_count(this: SelectorPtr, output: u32, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        Ok(ComObj::inner(this).output(output)?.exclusions.len() as u32)
    })
}

unsafe extern "win64" fn get_mutex(
    this: SelectorPtr,
    output: u32,
    index: u32,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let selector = ComObj::inner(this);
    let Ok(i) = selector.exclusion(output, index) else {
        return MF_E_INVALIDREQUEST;
    };
    match selector.exclusions[i].object.query_interface(&IID_IUnknown) {
        Ok(ptr) => {
            out.write_unaligned(ptr.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn choose_record(
    this: SelectorPtr,
    output: u32,
    index: u32,
    record: u16,
) -> HRESULT {
    let selector = ComObj::inner(this);
    let Ok(i) = selector.exclusion(output, index) else {
        return MF_E_INVALIDREQUEST;
    };
    let exclusion = &selector.exclusions[i];
    let Some(&chosen) = exclusion.records.get(record as usize) else {
        return MF_E_INVALIDREQUEST;
    };
    if exclusion.members & selector.mandatory & !chosen != 0 {
        return MF_E_INVALIDREQUEST;
    }
    selector.options().record[i] = Some(record as usize);
    S_OK
}

unsafe extern "win64" fn step_count(this: SelectorPtr, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        let selector = ComObj::inner(this);
        Ok(selector.steps(&selector.options())?.len() as u32)
    })
}

unsafe extern "win64" fn get_step(
    this: SelectorPtr,
    step: u32,
    bitrate: *mut u32,
    numbers: *mut u16,
    selections: *mut u32,
) -> HRESULT {
    if bitrate.is_null() || numbers.is_null() || selections.is_null() {
        return E_POINTER;
    }
    let selector = ComObj::inner(this);
    let options = selector.options();
    let steps = match selector.steps(&options) {
        Ok(steps) => steps,
        Err(hr) => return hr,
    };
    let Some(chosen) = steps.get(step as usize) else {
        return MF_E_INVALIDREQUEST;
    };
    bitrate.write_unaligned(chosen.rate);
    for (i, track) in selector.tracks.iter().enumerate() {
        let selected = if chosen.members & track.mask == 0 {
            OFF
        } else if chosen.clean & track.mask != 0 {
            CLEAN
        } else {
            ALL
        };
        numbers.add(i).write_unaligned(track.number);
        selections.add(i).write_unaligned(selected);
    }
    S_OK
}

unsafe extern "win64" fn bitrate_to_step(this: SelectorPtr, rate: u32, out: *mut u32) -> HRESULT {
    write_u32(out, || {
        let selector = ComObj::inner(this);
        let steps = selector.steps(&selector.options())?;
        Ok(steps.partition_point(|s| s.rate <= rate).saturating_sub(1) as u32)
    })
}

unsafe extern "win64" fn set_flags(this: SelectorPtr, flags: u32) -> HRESULT {
    if flags & !(DISABLE_THINNING | USE_AVERAGE) != 0 {
        return E_INVALIDARG;
    }
    let mut options = ComObj::inner(this).options();
    if flags & DISABLE_THINNING != 0 && options.selection.contains(&CLEAN) {
        return MF_E_INVALIDREQUEST;
    }
    options.flags = flags;
    S_OK
}

pub unsafe extern "win64" fn MFCreateASFStreamSelector(
    profile: Object,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if profile.is_null() {
        return E_POINTER;
    }
    let selector = match Selector::read(profile) {
        Ok(selector) => selector,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 17]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        register_vtable([
            query as *const () as usize,
            com_add_ref::<Selector> as *const () as usize,
            com_release::<Selector> as *const () as usize,
            stream_count as *const () as usize,
            output_count as *const () as usize,
            track_count as *const () as usize,
            track_numbers as *const () as usize,
            find_output as *const () as usize,
            get_override as *const () as usize,
            set_override as *const () as usize,
            mutex_count as *const () as usize,
            get_mutex as *const () as usize,
            choose_record as *const () as usize,
            step_count as *const () as usize,
            get_step as *const () as usize,
            bitrate_to_step as *const () as usize,
            set_flags as *const () as usize,
        ])
    });
    out.write_unaligned(ComObj::new(table.as_ptr(), selector).cast());
    S_OK
}

#[cfg(test)]
mod tests;
