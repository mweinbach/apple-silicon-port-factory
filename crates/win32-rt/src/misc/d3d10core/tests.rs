//! Exercise COM ownership and compatibility without a shader converter.
use super::*;
use std::ptr::{null, null_mut};

unsafe fn device() -> PDevice {
    let mut dev = null_mut();
    assert_eq!(
        create_d3d10_device_core(null_mut(), null_mut(), 0, D3D_FEATURE_LEVEL_10_1, &mut dev),
        S_OK
    );
    dev.cast()
}

#[test]
fn rejects_unavailable_drivers_and_invalid_stream_output() {
    unsafe {
        let mut out = std::ptr::dangling_mut();
        assert_eq!(
            create_d3d10_device_and_swapchain(
                null_mut(),
                D3D10_DRIVER_TYPE_WARP,
                null_mut(),
                0,
                D3D_FEATURE_LEVEL_10_0,
                null(),
                null_mut(),
                &mut out,
            ),
            DXGI_ERROR_UNSUPPORTED
        );
        assert!(out.is_null());
        out = std::ptr::dangling_mut();
        assert_eq!(
            dev_create_gs_with_so(null_mut(), null(), 0, null(), 0, 0, &mut out),
            E_INVALIDARG
        );
        assert!(out.is_null());
    }
}

#[test]
fn removal_reason_follows_only_the_wrapped_device() {
    unsafe {
        assert_eq!(dev_get_device_removed_reason(null_mut()), E_INVALIDARG);
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let dev = device();
        let other = device();
        assert_eq!(dev_get_device_removed_reason(dev), S_OK);
        let renderer = Obj::get(ComObj::inner(dev).renderer.dev());
        *renderer.core.removed_reason.lock().unwrap() = DXGI_ERROR_INVALID_CALL;
        assert_eq!(dev_get_device_removed_reason(dev), DXGI_ERROR_INVALID_CALL);
        assert_eq!(dev_get_device_removed_reason(other), S_OK);
        assert_eq!(ComObj::release(dev), 0);
        assert_eq!(ComObj::release(other), 0);
    }
}

#[test]
fn overlapping_views_and_last_release_update_both_devices() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let dev = device();
        let other = device();
        let desc = D3D10_TEXTURE2D_DESC {
            width: 16,
            height: 8,
            mip_levels: 2,
            array_size: 1,
            format: 28,
            sample_desc: DXGI_SAMPLE_DESC {
                count: 1,
                quality: 0,
            },
            bind_flags: t11::bind_flag::SHADER_RESOURCE | t11::bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let mut tex = null_mut();
        assert_eq!(dev_create_tex2d(dev, &desc, null(), &mut tex), S_OK);
        let mut rtv = null_mut();
        assert_eq!(dev_create_rtv(other, tex, null(), &mut rtv), E_INVALIDARG);
        assert!(rtv.is_null());
        assert_eq!(dev_create_rtv(dev, tex, null(), &mut rtv), S_OK);
        let mut all = null_mut();
        assert_eq!(dev_create_srv(dev, tex, null(), &mut all), S_OK);
        let mut resolved = D3D10_SHADER_RESOURCE_VIEW_DESC::default();
        srv_get_desc(all.cast(), &mut resolved);
        assert_eq!(
            (resolved.format, resolved.view_dimension),
            (28, t11::srv_dim::TEXTURE2D)
        );
        let mut high = null_mut();
        resolved.union_words = [1, 1, 0, 0];
        assert_eq!(dev_create_srv(dev, tex, &resolved, &mut high), S_OK);

        // RTV writes mip zero. Evict only the overlapping SRV in every stage.
        dev_vs_set_srvs(dev, 0, 1, &all);
        dev_gs_set_srvs(dev, 0, 1, &all);
        dev_ps_set_srvs(dev, 0, 2, [all, high].as_ptr());
        dev_om_set_render_targets(dev, 1, &rtv, null_mut());
        let mut got = [tex; 2];
        dev_vs_get_srvs(dev, 0, 1, got.as_mut_ptr());
        assert!(got[0].is_null());
        got[0] = tex;
        dev_gs_get_srvs(dev, 0, 1, got.as_mut_ptr());
        assert!(got[0].is_null());
        dev_ps_get_srvs(dev, 0, 2, got.as_mut_ptr());
        assert_eq!(got, [null_mut(), high]);
        assert_eq!(com_call_release(got[1]), 1);
        dev_ps_set_srvs(dev, 0, 1, &all);
        dev_ps_get_srvs(dev, 0, 1, got.as_mut_ptr());
        assert!(got[0].is_null());

        assert_eq!(com_call_release(rtv), 0);
        dev_om_get_render_targets(dev, 1, got.as_mut_ptr(), null_mut());
        assert!(got[0].is_null());
        dev_ps_set_srvs(dev, 0, 1, &all);
        // Wrong class and another device must not replace valid bindings.
        dev_ps_set_srvs(dev, 0, 1, &tex);
        dev_ps_set_srvs(other, 0, 1, &all);
        dev_ps_get_srvs(other, 0, 1, got.as_mut_ptr());
        assert!(got[0].is_null());
        dev_ps_get_srvs(dev, 0, 1, got.as_mut_ptr());
        assert_eq!(got[0], all);
        com_call_release(got[0]);
        assert_eq!(com_call_release(high), 0);
        assert_eq!(com_call_release(all), 0);
        dev_ps_get_srvs(dev, 0, 2, got.as_mut_ptr());
        assert!(got.iter().all(|p| p.is_null()));
        assert_eq!(com_call_release(tex), 0);
        assert_eq!(ComObj::release(other), 0);
        assert_eq!(ComObj::release(dev), 0);
    }
}

#[test]
fn independent_dxgi_factory_wraps_the_same_d3d10_backbuffer() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let dev = device();
        let mut factory = null_mut();
        assert_eq!(CreateDXGIFactory(&IID_IDXGIFactory, &mut factory), S_OK);
        let desc = SwapChainDesc {
            width: 16,
            height: 8,
            format: 28,
            sample_count: 1,
            buffer_count: 2,
            buffer_usage: 0x20,
            windowed: TRUE,
            ..Default::default()
        };
        let mut sc: *mut c_void = null_mut();
        assert_eq!(
            crate::com::com_call_slot(
                factory,
                10,
                dev as u64,
                std::ptr::from_ref(&desc) as u64,
                std::ptr::from_mut(&mut sc) as u64
            ),
            S_OK
        );
        let mut owner = null_mut();
        assert_eq!(
            sc_get_device(sc.cast(), &IID_ID3D10Device, &mut owner),
            S_OK
        );
        assert_eq!(owner, dev.cast());
        com_call_release(owner);
        let mut a = null_mut();
        let mut b = null_mut();
        assert_eq!(
            sc_get_buffer(sc.cast(), 0, &IID_ID3D10Texture2D, &mut a),
            S_OK
        );
        assert_eq!(
            sc_get_buffer(sc.cast(), 0, &IID_ID3D10Resource, &mut b),
            S_OK
        );
        assert_eq!(a, b);
        assert_eq!(
            sc_resize_buffers(sc.cast(), 2, 32, 8, 28, 0),
            DXGI_ERROR_INVALID_CALL
        );
        com_call_release(a);
        com_call_release(b);
        assert_eq!(sc_resize_buffers(sc.cast(), 2, 32, 8, 28, 0), S_OK);
        assert_eq!(com_call_release(sc), 0);
        com_call_release(factory);
        assert_eq!(ComObj::release(dev), 0);
    }
}

#[test]
fn d3d10core_exports_registered() {
    let dlls = crate::misc::dlls();
    let dll = dlls
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case("d3d10core.dll"))
        .expect("d3d10core.dll missing from misc::dlls()");
    for name in [
        "D3D10CoreCreateDevice",
        "D3D10CoreGetSupportedVersions",
        "D3D10CoreRegisterLayers",
    ] {
        assert!(
            dll.exports.iter().any(|e| e.name == name),
            "d3d10core.dll missing export {name}"
        );
    }
}

#[test]
fn core_device_resources_state_and_qi() {
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let hr = D3D10CoreCreateDevice(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0x20,
            D3D_FEATURE_LEVEL_10_1,
            &mut dev,
        );
        if d3d12_metal::metal::device().is_none() {
            assert_eq!(hr, DXGI_ERROR_UNSUPPORTED);
            assert!(dev.is_null());
            return;
        }
        assert_eq!(hr, S_OK);
        assert!(!dev.is_null());

        let vt = *(dev as *const *const usize);
        // GetFeatureLevel (slot 100) & GetCreationFlags (slot 94)
        let get_fl: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vt.add(100));
        let get_flags: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vt.add(94));
        assert_eq!(get_fl(dev), D3D_FEATURE_LEVEL_10_1);
        assert_eq!(get_flags(dev), 0x20);

        // QI IDXGIDevice1 & ID3D10Multithread
        let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(dev, &IID_IDXGIDevice1, &mut dxgi_dev), S_OK);
        assert!(!dxgi_dev.is_null());
        let mut mt: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_call_qi(dev, &IID_ID3D10Multithread, &mut mt), S_OK);
        assert!(!mt.is_null());
        assert_eq!(com_call_release(mt), 0);
        assert_eq!(com_call_release(dxgi_dev), 0);

        // CreateBuffer (slot 71), Map/Unmap, VSSetConstantBuffers / VSGetConstantBuffers
        let create_buf: unsafe extern "win64" fn(
            *mut c_void,
            *const D3D10_BUFFER_DESC,
            *const D3D10_SUBRESOURCE_DATA,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*vt.add(71));
        let init_bytes = std::array::from_fn::<_, 16, _>(|i| (i * 17) as u8);
        let bdesc = D3D10_BUFFER_DESC {
            byte_width: 16,
            usage: t11::usage::DEFAULT,
            bind_flags: t11::bind_flag::CONSTANT_BUFFER,
            cpu_access_flags: 0,
            misc_flags: 0,
        };
        let sdata = D3D10_SUBRESOURCE_DATA {
            sys_mem: init_bytes.as_ptr() as *const c_void,
            sys_mem_pitch: 16,
            sys_mem_slice_pitch: 0,
        };
        let mut buf: *mut c_void = std::ptr::null_mut();
        let invalid = D3D10_BUFFER_DESC {
            cpu_access_flags: t11::cpu_access::READ,
            ..bdesc
        };
        assert_eq!(create_buf(dev, &invalid, &sdata, &mut buf), E_INVALIDARG);
        assert!(buf.is_null());
        assert_eq!(create_buf(dev, &bdesc, &sdata, &mut buf), S_OK);
        assert!(!buf.is_null());

        let bvt = *(buf as *const *const usize);
        let bmap: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*bvt.add(10));
        let bunmap: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(*bvt.add(11));
        let mut mapped: *mut c_void = std::ptr::null_mut();
        assert!(bmap(buf, 1, 0, &mut mapped) < 0);
        assert!(mapped.is_null());
        let readback = D3D10_BUFFER_DESC {
            usage: t11::usage::STAGING,
            bind_flags: 0,
            cpu_access_flags: t11::cpu_access::READ,
            ..bdesc
        };
        let mut staging = std::ptr::null_mut();
        assert_eq!(
            create_buf(dev, &readback, std::ptr::null(), &mut staging),
            S_OK
        );
        dev_copy_resource(dev.cast(), staging, buf);
        assert_eq!(
            bmap(staging, 1, 0x100000, &mut mapped),
            DXGI_ERROR_UNSUPPORTED
        );
        assert!(mapped.is_null());
        assert_eq!(bmap(staging, 1, 0, &mut mapped), S_OK);
        assert_eq!(
            std::slice::from_raw_parts(mapped.cast::<u8>(), 16),
            &init_bytes
        );
        assert_eq!(bmap(staging, 1, 0, &mut mapped), DXGI_ERROR_INVALID_CALL);
        assert!(mapped.is_null());
        bunmap(staging);
        assert_eq!(com_call_release(staging), 0);

        let vs_set_cb: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(*vt.add(3));
        let vs_get_cb: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut c_void) =
            std::mem::transmute(*vt.add(39));
        vs_set_cb(dev, 0, 1, &buf);
        let mut got: *mut c_void = std::ptr::null_mut();
        vs_get_cb(dev, 0, 1, &mut got);
        assert_eq!(got, buf);
        assert_eq!(com_call_release(got), 1);

        // ClearState (slot 69)
        let clear_state: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(*vt.add(69));
        clear_state(dev);
        vs_get_cb(dev, 0, 1, &mut got);
        assert!(got.is_null());

        vs_set_cb(dev, 0, 1, &buf);
        assert_eq!(com_call_release(buf), 0);
        vs_get_cb(dev, 0, 1, &mut got);
        assert!(got.is_null());
        assert_eq!(com_call_release(dev), 0);

        // Supported versions & register layers
        let mut n = 0u32;
        assert_eq!(
            D3D10CoreGetSupportedVersions(std::ptr::null_mut(), &mut n, std::ptr::null_mut()),
            S_OK
        );
        assert_eq!(n, 1);
        let mut ver = 0u64;
        assert_eq!(
            D3D10CoreGetSupportedVersions(std::ptr::null_mut(), &mut n, &mut ver),
            S_OK
        );
        assert_eq!(ver, UMD_DRIVER_VERSION);
        assert_eq!(D3D10CoreRegisterLayers(), E_NOTIMPL);
    }
}
