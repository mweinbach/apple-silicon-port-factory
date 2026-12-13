//! IMFASFContentInfo exposed by the ASF sink shares its controlling IUnknown.
//! Setting a profile configures one stream sink per configured stream.

use super::*;
use crate::com::ComPtr;
use crate::misc::mferror::MF_E_UNSUPPORTED_REPRESENTATION;
use sink_writer::Claim;

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

fn result(value: Hr<()>) -> HRESULT {
    value.map_or_else(|hr| hr, |_| S_OK)
}

pub(super) unsafe fn validate(info: Object) -> Hr<()> {
    if info.is_null() {
        return Err(E_POINTER);
    }
    let _layout = framing::Layout::load(info, true)?;
    Ok(())
}

pub(super) unsafe fn make_stream(number: u16, mt: Object) -> Hr<AsfSinkStream> {
    if !(1..=127).contains(&number) {
        return Err(MF_E_INVALIDSTREAMNUMBER);
    }
    let media_type = if mt.is_null() {
        None
    } else {
        let copy = media_type_clone(mt)?;
        formats::spec(number, copy.as_ptr())?;
        Some(copy)
    };
    let queue = receive_com(|out| MFCreateEventQueue(out))?;
    Ok(AsfSinkStream {
        id: number as u32,
        media_type,
        stream_event_queue: OwnedCom::from_raw(queue.into_raw()).ok_or(E_OUTOFMEMORY)?,
    })
}

unsafe fn prepared(profile: Object) -> Hr<Vec<AsfSinkStream>> {
    let mut streams = Vec::new();
    for (id, mt) in formats::media(profile, true)? {
        streams.push(make_stream(id, mt.as_ptr())?);
    }
    Ok(streams)
}

pub(super) unsafe fn create(info: Object) -> Hr<(Arc<OwnedCom>, Vec<AsfSinkStream>)> {
    let owned = receive_com(|out| MFCreateASFContentInfo(out))?;
    let mut streams = Vec::new();
    if !info.is_null() {
        validate(info)?;
        let profile = receive_com(|out| com_call_slot(info, 6, out as u64, 0, 0))?;
        streams = prepared(profile.as_ptr())?;
        check_hr(ci_set_profile(owned.as_usize(), profile.as_ptr()))?;
        if let Some(source) = framing::native_info(info) {
            let (properties, size) = {
                let st = source.state.lock().unwrap_or_else(|e| e.into_inner());
                (st.properties.clone(), st.packet_size)
            };
            let target = ci_ref(owned.as_usize()).ok_or(E_FAIL)?;
            let mut st = target.state.lock().unwrap_or_else(|e| e.into_inner());
            st.properties = properties;
            st.packet_size = size;
        }
    }
    Ok((
        OwnedCom::from_raw(owned.into_raw()).ok_or(E_OUTOFMEMORY)?,
        streams,
    ))
}

unsafe fn root<'a>(this: usize) -> Hr<&'a AsfMediaSinkObj> {
    asf_sink_from_offset(this, ASF_SINK_OFF_INFO).ok_or(E_INVALIDARG)
}

unsafe fn current(obj: &AsfMediaSinkObj) -> Hr<Arc<OwnedCom>> {
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content
        .clone()
        .ok_or(MF_E_SHUTDOWN)
}

// Called with a Claim, with the state mutex released. Snapshot manually
// added/removed streams before GetProfile or writing the first packet.
pub(super) unsafe fn synchronize(obj: &AsfMediaSinkObj) -> Hr<()> {
    let (info, entries) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.profile_dirty {
            return Ok(());
        }
        let entries: Vec<_> = st
            .streams
            .iter()
            .map(|s| (s.id as u16, s.media_type.clone()))
            .collect();
        (st.content.clone().ok_or(MF_E_SHUTDOWN)?, entries)
    };
    let profile = receive_com(|out| MFCreateASFProfile(out))?;
    for (number, media) in entries {
        let mt = media.ok_or(MF_E_NOT_INITIALIZED)?;
        let config =
            ComPtr::from_raw(alloc_asf_stream_config(mt.as_ptr(), number)?).ok_or(E_OUTOFMEMORY)?;
        check_hr(com_call_slot(
            profile.as_ptr(),
            36,
            config.as_usize() as u64,
            0,
            0,
        ))?;
    }
    check_hr(ci_set_profile(info.as_ptr() as usize, profile.as_ptr()))?;
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile_dirty = false;
    Ok(())
}

unsafe fn synced(this: usize) -> Hr<Arc<OwnedCom>> {
    let obj = root(this)?;
    let dirty = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .profile_dirty;
    if dirty {
        let _claim = Claim::enter(obj, true)?;
        synchronize(obj)?;
    }
    current(obj)
}

unsafe fn replace(obj: &AsfMediaSinkObj, streams: Vec<AsfSinkStream>) {
    let (old, parsing) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.profile_dirty = false;
        (
            std::mem::replace(&mut st.streams, streams),
            st.parsing.take(),
        )
    };
    drop(parsing);
    for s in old {
        com_call_slot(s.stream_event_queue.as_ptr(), 9, 0, 0, 0);
    }
}

unsafe fn configure(this: usize, profile: Object) -> Hr<()> {
    if profile.is_null() {
        return Err(E_POINTER);
    }
    let obj = root(this)?;
    let _claim = Claim::enter(obj, true)?;
    let copy = receive_com(|out| com_call_slot(profile, 48, out as u64, 0, 0))?;
    let streams = prepared(copy.as_ptr())?;
    let info = current(obj)?;
    check_hr(ci_set_profile(info.as_ptr() as usize, copy.as_ptr()))?;
    replace(obj, streams);
    Ok(())
}

unsafe fn parse(this: usize, buffer: Object, offset: u64) -> Hr<HRESULT> {
    let obj = root(this)?;
    let _claim = Claim::enter(obj, true)?;
    // Parse into a private candidate. Incomplete or malformed metadata must
    // not replace a valid configuration that the caller is still using.
    let candidate = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.parsing.take()
    };
    let candidate = match candidate {
        Some(info) if offset != 0 => info,
        _ => create(std::ptr::null_mut())?.0,
    };
    let hr = ci_parse_header(candidate.as_ptr() as usize, buffer, offset);
    if hr != S_OK {
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).parsing = Some(candidate);
        return Ok(hr);
    }
    if framing::native_info(candidate.as_ptr()).is_some_and(|ci| {
        ci.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .header_info
            .as_ref()
            .is_some_and(|h| h.is_protected)
    }) {
        log::warn!("ASF sink: encrypted stream configuration is unavailable");
        return Err(MF_E_UNSUPPORTED_REPRESENTATION);
    }
    let profile = receive_com(|out| ci_get_profile(candidate.as_ptr() as usize, out))?;
    let streams = prepared(profile.as_ptr())?;
    let old = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .content
        .replace(candidate);
    replace(obj, streams);
    drop(old);
    Ok(S_OK)
}

unsafe extern "win64" fn qi(this: usize, iid: *const Guid, out: *mut Object) -> HRESULT {
    asf_sink_qi_common(this - ASF_SINK_OFF_INFO, iid, out)
}
unsafe extern "win64" fn addref(this: usize) -> u32 {
    asf_sink_add_ref_base(this - ASF_SINK_OFF_INFO)
}
unsafe extern "win64" fn release(this: usize) -> u32 {
    asf_sink_release_base(this - ASF_SINK_OFF_INFO)
}
unsafe extern "win64" fn header_size(this: usize, buffer: Object, size: *mut u64) -> HRESULT {
    match root(this).and_then(|obj| current(obj)) {
        Ok(ci) => ci_get_header_size(ci.as_ptr() as usize, buffer, size),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn parse_header(this: usize, buffer: Object, offset: u64) -> HRESULT {
    parse(this, buffer, offset).unwrap_or_else(|hr| hr)
}
unsafe extern "win64" fn generate_header(this: usize, buffer: Object, size: *mut u32) -> HRESULT {
    match synced(this) {
        Ok(ci) => ci_generate_header(ci.as_ptr() as usize, buffer, size),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn get_profile(this: usize, out: *mut Object) -> HRESULT {
    write_null_out(out);
    match synced(this) {
        Ok(ci) => ci_get_profile(ci.as_ptr() as usize, out),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn set_profile(this: usize, profile: Object) -> HRESULT {
    result(configure(this, profile))
}
unsafe extern "win64" fn presentation(this: usize, out: *mut Object) -> HRESULT {
    write_null_out(out);
    match synced(this) {
        Ok(ci) => ci_generate_presentation_descriptor(ci.as_ptr() as usize, out),
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn properties(this: usize, stream: u16, out: *mut Object) -> HRESULT {
    write_null_out(out);
    match root(this).and_then(|obj| current(obj)) {
        Ok(ci) => ci_get_encoding_config_prop_store(ci.as_ptr() as usize, stream, out),
        Err(hr) => hr,
    }
}

pub(super) fn table() -> *const usize {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                qi as *const () as usize,
                addref as *const () as usize,
                release as *const () as usize,
                header_size as *const () as usize,
                parse_header as *const () as usize,
                generate_header as *const () as usize,
                get_profile as *const () as usize,
                set_profile as *const () as usize,
                presentation as *const () as usize,
                properties as *const () as usize,
            ])
        })
        .as_ptr()
}
