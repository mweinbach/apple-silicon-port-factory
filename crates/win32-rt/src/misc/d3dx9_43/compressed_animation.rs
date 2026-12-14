// SPDX-License-Identifier: LGPL-2.1-or-later
// Interface layout and factory ABI verified from Wine 12.0-rc2
// include/d3dx9anim.h (C) 2011 Dylan Smith and Direct3D 9 SDK
// D3DXCreateCompressedAnimationSet / ID3DXCompressedAnimationSet docs.
// See LICENSE-LGPL-2.1.
//! ID3DXCompressedAnimationSet.
//!
//! Stores caller-provided compressed animation bytes, timing metadata, and
//! callback keys. Raw compressed-data round-trips (`GetCompressedData`),
//! playback timing (`GetName`, `GetPeriod`, `GetPeriodicPosition`,
//! `GetPlaybackType`, `GetSourceTicksPerSecond`), callback queries
//! (`GetCallback`, `GetNumCallbackKeys`, `GetCallbackKeys`), and controller
//! registration/callback dispatch are supported natively. Decoding the
//! proprietary D3DX compressed keyframe bitstream (`GetSRT`) is unsupported
//! and returns `E_NOTIMPL` without fabricating animation tracks or poses.

use super::{
    checked_method, checked_range as check,
    frame::name_bytes,
    keyframes::{
        copy_name, find_callback, periodic_position, EXCLUDE_INITIAL, IID_SET, Key, Keys,
        PINGPONG, SEARCH_BEHIND, SetResult, Timing,
    },
    mesh_object::MAX_BUFFER,
    D3DERR_INVALIDCALL, D3DXQUATERNION as Quat, D3DXVECTOR3 as Vec3,
};
use crate::com::{
    com_add_ref, com_release, guid, name_iid, qi_helper, register_vtable_once, ComObj, Guid,
};
use crate::d3d12::blob;
use crate::misc::d3d9::D3DERR_NOTFOUND;
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

const IID_COMPRESSED: Guid = guid("6cc2480d-3808-4739-9f88-de49facd8d4c");

pub(super) struct CompressedSet {
    pub(super) name: Vec<u8>,
    pub(super) timing: Timing,
    compressed_data: Vec<u8>,
    pub(super) callbacks: Keys<usize>,
    pub(super) period: f64,
}

pub(super) type CompressedInterface = *mut ComObj<CompressedSet>;

pub(super) unsafe fn object<'a>(this: CompressedInterface) -> SetResult<&'a CompressedSet> {
    if !this.is_aligned() {
        return Err(D3DERR_INVALIDCALL);
    }
    check(this, 1, false)?;
    let obj =
        ComObj::<CompressedSet>::from_iface(this.cast(), vtable()).ok_or(D3DERR_INVALIDCALL)?;
    Ok(&obj.inner)
}

unsafe fn read_compressed_buffer(buffer: *mut c_void) -> SetResult<Vec<u8>> {
    let get_ptr = checked_method(buffer, 3)?;
    let get_size = checked_method(buffer, 4)?;
    // ID3DXBuffer::GetBufferSize returns DWORD (u32); mask upper 32 bits.
    let size = crate::call_guest8(get_size, buffer as u64, 0, 0, 0, 0, 0, 0, 0) as u32 as usize;
    if size == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    if size > MAX_BUFFER {
        return Err(E_OUTOFMEMORY);
    }
    let data = crate::call_guest8(get_ptr, buffer as u64, 0, 0, 0, 0, 0, 0, 0) as *const u8;
    check(data, size, false)?;
    let mut copy = Vec::new();
    copy.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    copy.extend_from_slice(std::slice::from_raw_parts(data, size));
    Ok(copy)
}

unsafe extern "win64" fn query(
    this: CompressedInterface,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    if check(iid, 1, false).is_err() || object(this).is_err() {
        out.write_unaligned(null_mut());
        return E_POINTER;
    }
    qi_helper(this, iid, out, &[IID_SET, IID_COMPRESSED])
}

unsafe extern "win64" fn get_name(this: CompressedInterface) -> *const u8 {
    object(this).map_or(null(), |set| set.name.as_ptr())
}

unsafe extern "win64" fn get_period(this: CompressedInterface) -> f64 {
    object(this).map_or(0.0, |set| set.period)
}

unsafe extern "win64" fn get_periodic_position(this: CompressedInterface, position: f64) -> f64 {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXCompressedAnimationSet::GetPeriodicPosition",
            this as usize,
            0,
            "non-finite position",
        );
        return 0.0;
    }
    object(this).map_or(0.0, |set| {
        periodic_position(set.timing.playback, position, set.period)
    })
}
crate::win64_bridge!(fn get_periodic_position(CompressedInterface, f64) -> f64);

unsafe extern "win64" fn num_animations(this: CompressedInterface) -> u32 {
    let _ = object(this);
    0
}

unsafe extern "win64" fn name_by_index(
    this: CompressedInterface,
    _index: u32,
    out: *mut *const u8,
) -> HRESULT {
    if object(this).is_err() || check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    D3DERR_INVALIDCALL
}

unsafe extern "win64" fn index_by_name(
    this: CompressedInterface,
    name: *const u8,
    out: *mut u32,
) -> HRESULT {
    if object(this).is_err() || check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    match name_bytes(name) {
        Ok(Some(_)) => D3DERR_NOTFOUND,
        Ok(None) => D3DERR_INVALIDCALL,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn get_srt(
    this: CompressedInterface,
    position: f64,
    _animation: u32,
    scale: *mut Vec3,
    rotation: *mut Quat,
    translation: *mut Vec3,
) -> HRESULT {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXCompressedAnimationSet::GetSRT",
            this as usize,
            0,
            "non-finite position",
        );
        return D3DERR_INVALIDCALL;
    }
    let Ok(set) = object(this) else {
        return D3DERR_INVALIDCALL;
    };
    if check(scale, 1, true).is_err()
        || check(rotation, 1, true).is_err()
        || check(translation, 1, true).is_err()
    {
        return D3DERR_INVALIDCALL;
    }
    log::warn!(
        "ID3DXCompressedAnimationSet::GetSRT lacks a D3DX compressed animation decoder ({} compressed bytes)",
        set.compressed_data.len()
    );
    E_NOTIMPL
}
crate::win64_bridge!(fn get_srt(CompressedInterface, f64, u32, *mut Vec3, *mut Quat, *mut Vec3) -> HRESULT);

unsafe extern "win64" fn get_callback(
    this: CompressedInterface,
    position: f64,
    flags: u32,
    out_position: *mut f64,
    out_data: *mut *mut c_void,
) -> HRESULT {
    if !position.is_finite() {
        crate::report_boundary_nan(
            "ID3DXCompressedAnimationSet::GetCallback",
            this as usize,
            0,
            "non-finite position",
        );
        return D3DERR_INVALIDCALL;
    }
    if flags & !(EXCLUDE_INITIAL | SEARCH_BEHIND) != 0 {
        return D3DERR_INVALIDCALL;
    }
    let Ok(set) = object(this) else {
        return D3DERR_INVALIDCALL;
    };
    if check(out_position, 1, true).is_err() || check(out_data, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    match find_callback(set.timing, &set.callbacks, set.period, position, flags) {
        Ok((at, data)) => {
            out_position.write_unaligned(at);
            out_data.write_unaligned(data as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}
crate::win64_bridge!(fn get_callback(CompressedInterface, f64, u32, *mut f64, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn playback_type(this: CompressedInterface) -> u32 {
    object(this).map_or(0, |set| set.timing.playback)
}

unsafe extern "win64" fn ticks_per_second(this: CompressedInterface) -> f64 {
    object(this).map_or(0.0, |set| set.timing.rate)
}

unsafe extern "win64" fn get_compressed_data(
    this: CompressedInterface,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    let Ok(set) = object(this) else {
        return D3DERR_INVALIDCALL;
    };
    let mut copy = Vec::new();
    if copy.try_reserve_exact(set.compressed_data.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    copy.extend_from_slice(&set.compressed_data);
    out.write_unaligned(blob::new(copy));
    S_OK
}

unsafe extern "win64" fn num_callbacks(this: CompressedInterface) -> u32 {
    object(this).map_or(0, |set| set.callbacks.values.len() as u32)
}

unsafe extern "win64" fn callbacks(this: CompressedInterface, out: *mut Key<usize>) -> HRESULT {
    let Ok(set) = object(this) else {
        return D3DERR_INVALIDCALL;
    };
    set.callbacks.get(None, out).err().unwrap_or(S_OK)
}

fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        name_iid(IID_SET, "ID3DXAnimationSet");
        name_iid(IID_COMPRESSED, "ID3DXCompressedAnimationSet");
        [
            query as *const () as usize,
            com_add_ref::<CompressedSet> as *const () as usize,
            com_release::<CompressedSet> as *const () as usize,
            get_name as *const () as usize,
            get_period as *const () as usize,
            crate::bridge_entry!(get_periodic_position) as usize,
            num_animations as *const () as usize,
            name_by_index as *const () as usize,
            index_by_name as *const () as usize,
            crate::bridge_entry!(get_srt) as usize,
            crate::bridge_entry!(get_callback) as usize,
            playback_type as *const () as usize,
            ticks_per_second as *const () as usize,
            get_compressed_data as *const () as usize,
            num_callbacks as *const () as usize,
            callbacks as *const () as usize,
        ]
    })
}

pub(super) unsafe extern "win64" fn create_compressed(
    name: *const u8,
    rate: f64,
    playback: u32,
    compressed_data: *mut c_void,
    callback_count: u32,
    callback_keys: *const c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    out.write_unaligned(null_mut());
    if !rate.is_finite() {
        crate::report_boundary_nan(
            "D3DXCreateCompressedAnimationSet",
            0,
            0,
            "non-finite tick rate",
        );
        return D3DERR_INVALIDCALL;
    }
    if rate <= 0.0 || playback > PINGPONG {
        return D3DERR_INVALIDCALL;
    }
    let name = match copy_name(name) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let timing = Timing { rate, playback };
    let callbacks = match Keys::copy_from(callback_keys.cast(), callback_count, timing) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let raw = match read_compressed_buffer(compressed_data) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    // Re-validate output memory after calling guest ID3DXBuffer methods.
    if check(out, 1, true).is_err() {
        return D3DERR_INVALIDCALL;
    }
    let period = callbacks.last_tick() as f64 / rate;
    let set = CompressedSet {
        name,
        timing,
        compressed_data: raw,
        callbacks,
        period,
    };
    out.write_unaligned(ComObj::new(vtable(), set).cast());
    S_OK
}
crate::win64_bridge!(fn create_compressed(*const u8, f64, u32, *mut c_void, u32, *const c_void, *mut *mut c_void) -> HRESULT);

#[cfg(test)]
mod tests {
    use super::super::{
        animation_controller::D3DXCreateAnimationController,
        keyframes::{LOOP, ONCE},
        D3DXCreateBuffer,
    };
    use super::*;
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw, IID_IUnknown};
    use crate::types::E_NOINTERFACE;
    use std::ptr::{addr_of, addr_of_mut};

    unsafe fn make_buffer(bytes: &[u8]) -> *mut c_void {
        let mut buf = null_mut();
        assert_eq!(D3DXCreateBuffer(bytes.len() as u32, &mut buf), S_OK);
        assert!(!buf.is_null());
        let ptr = com_call_slot_raw(buf, 3, &[]).unwrap() as *mut u8;
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        }
        buf
    }

    #[test]
    fn compressed_export_is_bridged_on_d3dx9_43() {
        assert_eq!(
            crate::lookup("d3dx9_43.dll", "D3DXCreateCompressedAnimationSet"),
            Some(crate::bridge_entry!(create_compressed)),
        );
    }

    #[test]
    fn compressed_set_round_trips_payload_callbacks_and_rejects_bad_inputs() {
        unsafe {
            let empty_buf = make_buffer(&[]);
            let payload = [0x10u8, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99];
            let src_buf = make_buffer(&payload);

            let mut out_bytes = [0xabu8; 10];
            let out = out_bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            let mut name = *b"RunClip\0";
            let mut keys = [
                Key {
                    time: 5.0,
                    value: 0x1111_2222_3333_4444usize,
                },
                Key {
                    time: 20.0,
                    value: 0x5555_6666_7777_8888usize,
                },
            ];

            // Negative factory validation.
            assert_eq!(
                create_compressed(name.as_ptr(), 10.0, LOOP, src_buf, 0, null(), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(null(), 10.0, LOOP, src_buf, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                create_compressed(name.as_ptr(), 0.0, LOOP, src_buf, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(name.as_ptr(), f64::NAN, LOOP, src_buf, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(name.as_ptr(), 10.0, 3, src_buf, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(name.as_ptr(), 10.0, LOOP, null_mut(), 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(name.as_ptr(), 10.0, LOOP, empty_buf, 0, null(), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_compressed(name.as_ptr(), 10.0, LOOP, src_buf, 1, null(), out),
                D3DERR_INVALIDCALL
            );

            // Positive creation through bridged Win64 entry with unaligned output pointer.
            #[cfg(target_arch = "aarch64")]
            let hr = create_compressed::bridge(
                name.as_ptr() as u64,
                0xdead_beef,
                (1u64 << 32) | (PINGPONG as u64),
                src_buf as u64,
                (1u64 << 32) | (keys.len() as u64),
                keys.as_ptr() as u64,
                out as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                f64::NAN,
                10.0,
                0.0,
                0.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let hr = create_compressed(
                name.as_ptr(),
                10.0,
                PINGPONG,
                src_buf,
                keys.len() as u32,
                keys.as_ptr().cast(),
                out,
            );
            assert_eq!(hr, S_OK);
            assert_eq!((out_bytes[0], out_bytes[9]), (0xab, 0xab));
            let this = out.read_unaligned().cast::<ComObj<CompressedSet>>();
            assert!(!this.is_null());

            // Mutating and releasing caller inputs must not affect the created set.
            name.fill(0);
            std::ptr::write_volatile(&mut keys[0].value, 0);
            let src_ptr = com_call_slot_raw(src_buf, 3, &[]).unwrap() as *mut u8;
            std::ptr::write_bytes(src_ptr, 0, payload.len());
            assert_eq!(com_call_release(src_buf), 0);
            assert_eq!(com_call_release(empty_buf), 0);

            // Metadata & timing queries.
            assert_eq!(name_bytes(get_name(this)).unwrap(), Some(&b"RunClip"[..]));
            assert_eq!(playback_type(this), PINGPONG);
            assert_eq!(ticks_per_second(this), 10.0);
            assert_eq!(get_period(this), 2.0);
            assert_eq!(get_periodic_position(this, 2.5), 1.5);
            assert_eq!(get_periodic_position(this, f64::NAN), 0.0);
            assert_eq!(num_animations(this), 0);

            // QueryInterface chain.
            for iid in [IID_IUnknown, IID_SET, IID_COMPRESSED] {
                assert_eq!(query(this, &iid, out), S_OK);
                assert_eq!(out.read_unaligned(), this.cast());
                assert_eq!(com_call_release(this.cast()), 1);
            }
            assert_eq!(query(this, &Guid::default(), out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(query(this, &IID_COMPRESSED, null_mut()), E_POINTER);

            // Raw compressed data round-trip via unaligned output pointer.
            assert_eq!(get_compressed_data(this, null_mut()), D3DERR_INVALIDCALL);
            assert_eq!(get_compressed_data(this, out), S_OK);
            let got_buf = out.read_unaligned();
            assert!(!got_buf.is_null());
            let got_size = com_call_slot_raw(got_buf, 4, &[]).unwrap() as u32 as usize;
            let got_ptr = com_call_slot_raw(got_buf, 3, &[]).unwrap() as *const u8;
            assert_eq!(got_size, payload.len());
            assert_eq!(std::slice::from_raw_parts(got_ptr, got_size), &payload);
            assert_eq!(com_call_release(got_buf), 0);

            // Callback keys (unaligned buffer preserving padding bytes).
            assert_eq!(num_callbacks(this), 2);
            let mut key_raw = [0xcdu8; 34];
            let unaligned_keys = key_raw.as_mut_ptr().add(1).cast::<Key<usize>>();
            assert_eq!(callbacks(this, unaligned_keys), S_OK);
            assert_eq!(unaligned_keys.read_unaligned().time, 5.0);
            assert_eq!(
                unaligned_keys.read_unaligned().value,
                0x1111_2222_3333_4444usize
            );
            assert_eq!(&key_raw[5..9], &[0xcd; 4]);
            assert_eq!(unaligned_keys.add(1).read_unaligned().time, 20.0);
            assert_eq!(
                unaligned_keys.add(1).read_unaligned().value,
                0x5555_6666_7777_8888usize
            );
            assert_eq!((key_raw[0], key_raw[33]), (0xcd, 0xcd));

            // Callback search (forward, reflected PINGPONG, reverse, invalid flags).
            let mut cb_pos = 0.0;
            let mut cb_data = null_mut();
            assert_eq!(
                get_callback(this, 0.0, 0, &mut cb_pos, &mut cb_data),
                S_OK
            );
            assert_eq!((cb_pos, cb_data as usize), (0.5, 0x1111_2222_3333_4444));
            assert_eq!(
                get_callback(this, 2.0, EXCLUDE_INITIAL, &mut cb_pos, &mut cb_data),
                S_OK
            );
            assert_eq!((cb_pos, cb_data as usize), (3.5, 0x1111_2222_3333_4444));
            assert_eq!(
                get_callback(
                    this,
                    2.0,
                    EXCLUDE_INITIAL | SEARCH_BEHIND,
                    &mut cb_pos,
                    &mut cb_data
                ),
                S_OK
            );
            assert_eq!((cb_pos, cb_data as usize), (0.5, 0x1111_2222_3333_4444));
            assert_eq!(
                get_callback(this, 0.0, 0x80, &mut cb_pos, &mut cb_data),
                D3DERR_INVALIDCALL
            );

            // Honest unimplemented track decoding / absent tracks.
            let mut anim_name = null();
            let mut anim_idx = 99u32;
            assert_eq!(name_by_index(this, 0, &mut anim_name), D3DERR_INVALIDCALL);
            assert_eq!(
                index_by_name(this, b"Root\0".as_ptr(), &mut anim_idx),
                D3DERR_NOTFOUND
            );
            assert_eq!(index_by_name(this, null(), &mut anim_idx), D3DERR_INVALIDCALL);
            let mut s = Vec3::default();
            let mut r = Quat::default();
            let mut t = Vec3::default();
            assert_eq!(
                get_srt(this, f64::NAN, 0, &mut s, &mut r, &mut t),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                get_srt(this, 0.5, 0, null_mut(), &mut r, &mut t),
                D3DERR_INVALIDCALL
            );
            assert_eq!(get_srt(this, 0.5, 0, &mut s, &mut r, &mut t), E_NOTIMPL);

            // Controller registration, lookup, track binding, and unregistration.
            let mut controller = null_mut();
            assert_eq!(D3DXCreateAnimationController(2, 2, 2, 4, &mut controller), S_OK);
            assert_eq!(com_call_slot(controller, 8, this as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot_raw(controller, 10, &[]), Some(1));
            let mut found = null_mut();
            assert_eq!(
                com_call_slot(
                    controller,
                    12,
                    b"RunClip\0".as_ptr() as u64,
                    addr_of_mut!(found) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(found, this.cast());
            assert_eq!(com_call_release(found), 2);
            assert_eq!(com_call_slot(controller, 16, 0, this as u64, 0), S_OK);
            assert_eq!(com_call_slot(controller, 9, this as u64, 0, 0), S_OK);
            assert_eq!(com_call_release(controller), 0);
            assert_eq!(com_call_release(this.cast()), 0);

            // ONCE playback returns D3DERR_NOTFOUND past the last callback.
            let buf2 = make_buffer(&[1, 2, 3, 4]);
            let mut once_out = null_mut();
            let one_key = Key {
                time: 4.0,
                value: 0x99usize,
            };
            assert_eq!(
                create_compressed(
                    b"OnceClip\0".as_ptr(),
                    2.0,
                    ONCE,
                    buf2,
                    1,
                    addr_of!(one_key).cast(),
                    &mut once_out
                ),
                S_OK
            );
            assert_eq!(com_call_release(buf2), 0);
            let once_set = once_out.cast::<ComObj<CompressedSet>>();
            assert_eq!(get_periodic_position(once_set, 5.0), 2.0);
            assert_eq!(
                get_callback(once_set, 2.0, EXCLUDE_INITIAL, &mut cb_pos, &mut cb_data),
                D3DERR_NOTFOUND
            );
            assert_eq!(com_call_release(once_set.cast()), 0);
        }
    }
}
