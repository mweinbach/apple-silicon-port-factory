//! Clock, audio session policy and software gain services for the renderer.
//! Interface layout and service identities follow Wine 12.0-rc2 include/mfidl.idl
//! and dlls/mf/sar.c (Copyright 2019 Nikolay Sivov for CodeWeavers,
//! LGPL-2.1-or-later). No hardware volume or default device is changed.

use super::*;
use crate::misc::mferror::{MF_E_REVERSE_UNSUPPORTED, MF_E_UNSUPPORTED_RATE};
use crate::types::BOOL;

pub(super) const SIMPLE_VOLUME: Guid = guid("089edf13-cf71-4338-8d13-9e569dbdc319");
pub(super) const STREAM_VOLUME: Guid = guid("76b1bbdb-4ec8-4f36-b106-70a9316df593");
pub(super) const AUDIO_POLICY: Guid = guid("a0638c2b-6465-4395-9ae7-a321a9fd2856");
pub(super) const RATE_SUPPORT: Guid = guid("0a9ccdbc-d797-4563-9667-94ec5d79292d");
pub(super) const SIMPLE_SERVICE: Guid = guid("1abaa2ac-9d3b-47c6-ab48-c59506de784d");
pub(super) const STREAM_SERVICE: Guid = guid("f8b5fa2f-32ef-46f5-b172-1321212fb2c4");
pub(super) const POLICY_SERVICE: Guid = guid("911fd737-6775-4ab0-a614-297862fdac88");
pub(super) const RATE_SERVICE: Guid = guid("866fa297-b802-4bf8-9dc9-5e3b6a9f53c9");
const MIN_RATE: f32 = 0.125;
const MAX_RATE: f32 = 8.0;

pub(super) unsafe extern "win64" fn get_service(
    this: Interface,
    service: *const Guid,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let (Some(service), Some(iid)) = (read_guid(service), read_guid(iid)) else {
        return E_POINTER;
    };
    let owner = renderer(this);
    if let Some(hr) = owner.unavailable((*this).kind.stream()) {
        return hr;
    }
    let kind = match (service, iid) {
        (SIMPLE_SERVICE, SIMPLE_VOLUME) => Kind::Volume,
        (STREAM_SERVICE, STREAM_VOLUME) => Kind::Channels,
        (POLICY_SERVICE, AUDIO_POLICY) => Kind::Policy,
        (RATE_SERVICE, RATE_SUPPORT) => Kind::Rate,
        _ => return E_NOINTERFACE,
    };
    owner.publish(kind, out)
}

unsafe extern "win64" fn start(this: Interface, _system: i64, position: i64) -> HRESULT {
    status(renderer(this).core.start(position))
}

unsafe extern "win64" fn stop(this: Interface, _system: i64) -> HRESULT {
    status(renderer(this).core.stop(false))
}

unsafe extern "win64" fn pause(this: Interface, _system: i64) -> HRESULT {
    status(renderer(this).core.stop(true))
}

unsafe extern "win64" fn restart(this: Interface, _system: i64) -> HRESULT {
    status(renderer(this).core.start(i64::MAX))
}

fn check_rate(value: f32) -> HRESULT {
    if !value.is_finite() || value < MIN_RATE || value > MAX_RATE {
        if value < 0.0 {
            MF_E_REVERSE_UNSUPPORTED
        } else {
            MF_E_UNSUPPORTED_RATE
        }
    } else {
        S_OK
    }
}

unsafe extern "win64" fn set_rate(this: Interface, _system: i64, rate: f32) -> HRESULT {
    let hr = check_rate(rate);
    if hr < 0 {
        log::warn!("MF audio renderer OnClockSetRate: unsupported rate {rate}");
        return hr;
    }
    status(renderer(this).core.set_rate(rate))
}
crate::win64_bridge!(fn set_rate(Interface,i64,f32)->HRESULT);

pub(super) fn clock_sink() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                start as *const () as usize,
                stop as *const () as usize,
                pause as *const () as usize,
                restart as *const () as usize,
                crate::bridge_entry!(set_rate) as usize,
            ])
        })
        .as_ptr()
}

unsafe extern "win64" fn clock_characteristics(_this: Interface, flags: *mut u32) -> HRESULT {
    store(flags, 2) // MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ
}

unsafe extern "win64" fn correlated(
    this: Interface,
    _reserved: u32,
    time: *mut i64,
    system: *mut i64,
) -> HRESULT {
    if time.is_null() && system.is_null() {
        return E_POINTER;
    }
    match renderer(this).core.clock() {
        Ok((pos, now)) => {
            if !time.is_null() {
                time.write_unaligned(pos);
            }
            if !system.is_null() {
                system.write_unaligned(now);
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn continuity(_this: Interface, key: *mut u32) -> HRESULT {
    store(key, 0)
}

unsafe extern "win64" fn clock_state(this: Interface, _reserved: u32, value: *mut u32) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    let state = renderer(this).core.lock();
    if state.shutdown {
        return MF_E_SHUTDOWN;
    }
    store(value, state.status)
}

unsafe extern "win64" fn underlying(_this: Interface, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    // The renderer's IAudioClock is private, not a public IMFClock.
    MF_E_NO_CLOCK
}

pub(super) fn source() -> *const usize {
    table!(
        9,
        clock_characteristics,
        correlated,
        continuity,
        clock_state,
        crate::misc::mfplat::time_source::properties,
        underlying
    )
}

unsafe extern "win64" fn bound<const FAST: bool>(
    this: Interface,
    direction: u32,
    _thin: BOOL,
    rate: *mut f32,
) -> HRESULT {
    if rate.is_null() {
        return E_POINTER;
    }
    if let Err(hr) = renderer(this).core.client() {
        return hr;
    }
    match direction {
        0 => store(rate, if FAST { MAX_RATE } else { MIN_RATE }),
        1 => MF_E_REVERSE_UNSUPPORTED,
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn supported(
    this: Interface,
    _thin: BOOL,
    rate: f32,
    nearest: *mut f32,
) -> HRESULT {
    if let Err(hr) = renderer(this).core.client() {
        return hr;
    }
    if !nearest.is_null() && rate.is_finite() {
        nearest.write_unaligned(rate.clamp(MIN_RATE, MAX_RATE));
    }
    check_rate(rate)
}
crate::win64_bridge!(fn supported(Interface,BOOL,f32,*mut f32)->HRESULT);

pub(super) fn rate_support() -> *const usize {
    static TABLE: OnceLock<[usize; 6]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                bound::<false> as *const () as usize,
                bound::<true> as *const () as usize,
                crate::bridge_entry!(supported) as usize,
            ])
        })
        .as_ptr()
}

unsafe fn target(this: Interface) -> Hr<(Arc<client::Client>, Object)> {
    let client = renderer(this).core.client()?;
    let ptr = match (*this).kind {
        Kind::Volume => client.volume.as_ptr(),
        Kind::Channels => client.channels.as_ptr(),
        Kind::Policy => client.policy.as_ptr(),
        _ => return Err(E_NOINTERFACE),
    };
    Ok((client, ptr))
}

unsafe fn forward(this: Interface, slot: usize, args: &[u64]) -> HRESULT {
    let (_session, ptr) = match target(this) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    com_call_slot_raw(ptr, slot, args).map_or(E_FAIL, |hr| hr as HRESULT)
}

// Session volume accepts an additional event context. Preserve XMM1 or
// XMM2 when forwarding the floating argument and pass NULL for the context.
unsafe fn set_gain(this: Interface, channel: Option<u32>, level: f32) -> HRESULT {
    if !level.is_finite() || !(0.0..=1.0).contains(&level) {
        return E_INVALIDARG;
    }
    let (_session, ptr) = match target(this) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let slot = if channel.is_some() { 4 } else { 3 };
    let method = ptr
        .cast::<*const usize>()
        .read_unaligned()
        .add(slot)
        .read_unaligned();
    #[cfg(target_arch = "aarch64")]
    {
        let mut xmm = [0u128; 4];
        xmm[if channel.is_some() { 2 } else { 1 }] = u128::from(level.to_bits());
        crate::call_guest8_xmm(
            method,
            ptr as u64,
            u64::from(channel.unwrap_or_default()),
            0,
            0,
            0,
            0,
            0,
            0,
            xmm,
        )
        .0 as HRESULT
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if let Some(index) = channel {
            let call: unsafe extern "win64" fn(Object, u32, f32) -> HRESULT =
                std::mem::transmute(method);
            call(ptr, index, level)
        } else {
            let call: unsafe extern "win64" fn(Object, f32, *const Guid) -> HRESULT =
                std::mem::transmute(method);
            call(ptr, level, std::ptr::null())
        }
    }
}

unsafe extern "win64" fn set_master(this: Interface, value: f32) -> HRESULT {
    set_gain(this, None, value)
}
crate::win64_bridge!(fn set_master(Interface,f32)->HRESULT);

unsafe extern "win64" fn get_master(this: Interface, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 4, &[out as u64])
}

unsafe extern "win64" fn set_mute(this: Interface, mute: BOOL) -> HRESULT {
    forward(this, 5, &[mute as u32 as u64, 0])
}

unsafe extern "win64" fn get_mute(this: Interface, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 6, &[out as u64])
}

pub(super) fn volume() -> *const usize {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                crate::bridge_entry!(set_master) as usize,
                get_master as *const () as usize,
                set_mute as *const () as usize,
                get_mute as *const () as usize,
            ])
        })
        .as_ptr()
}

unsafe extern "win64" fn get_channels(this: Interface, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 3, &[out as u64])
}

unsafe extern "win64" fn set_channel(this: Interface, index: u32, value: f32) -> HRESULT {
    set_gain(this, Some(index), value)
}
crate::win64_bridge!(fn set_channel(Interface,u32,f32)->HRESULT);

unsafe extern "win64" fn get_channel(this: Interface, index: u32, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 5, &[index as u64, out as u64])
}

unsafe extern "win64" fn set_all(this: Interface, count: u32, data: *const f32) -> HRESULT {
    if data.is_null() {
        return E_POINTER;
    }
    if count != u32::from(renderer(this).core.config.format.channels) {
        return E_INVALIDARG;
    }
    for i in 0..count {
        let value = data.add(i as usize).read_unaligned();
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return E_INVALIDARG;
        }
    }
    forward(this, 6, &[count as u64, data as u64])
}

unsafe extern "win64" fn get_all(this: Interface, count: u32, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 7, &[count as u64, out as u64])
}

pub(super) fn channels() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                query as *const () as usize,
                add_ref as *const () as usize,
                release as *const () as usize,
                get_channels as *const () as usize,
                crate::bridge_entry!(set_channel) as usize,
                get_channel as *const () as usize,
                set_all as *const () as usize,
                get_all as *const () as usize,
            ])
        })
        .as_ptr()
}

// IMFAudioPolicy uses the session's grouping parameter, display name and
// icon path. IAudioSessionControl's setter event contexts are optional.
unsafe extern "win64" fn set_group(this: Interface, value: *const Guid) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    forward(this, 9, &[value as u64, 0])
}
unsafe extern "win64" fn get_group(this: Interface, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, 8, &[out as u64])
}
unsafe extern "win64" fn set_text<const SLOT: usize>(
    this: Interface,
    value: *const u16,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    forward(this, SLOT, &[value as u64, 0])
}
unsafe extern "win64" fn get_text<const SLOT: usize>(
    this: Interface,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    forward(this, SLOT, &[out as u64])
}
pub(super) fn policy() -> *const usize {
    table!(
        9,
        set_group,
        get_group,
        set_text::<5>,
        get_text::<4>,
        set_text::<7>,
        get_text::<6>
    )
}
