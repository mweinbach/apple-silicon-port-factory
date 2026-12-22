use super::*;
use crate::d3d12::com::thunk_name;

#[test]
fn kmt_adapter_forwards_share_the_gdi_handle_namespace() {
    for name in [
        "D3DKMTCheckVidPnExclusiveOwnership",
        "D3DKMTCloseAdapter",
        "D3DKMTCreateAllocation",
        "D3DKMTCreateDevice",
        "D3DKMTCreateSynchronizationObject",
        "D3DKMTDestroyAllocation",
        "D3DKMTDestroyDevice",
        "D3DKMTDestroySynchronizationObject",
        "D3DKMTEscape",
        "D3DKMTOpenAdapterFromGdiDisplayName",
        "D3DKMTOpenAdapterFromHdc",
        "D3DKMTOpenResource",
        "D3DKMTQueryAdapterInfo",
        "D3DKMTQueryResourceInfo",
        "D3DKMTSetVidPnSourceOwner",
    ] {
        let d3d = crate::lookup("d3d11.dll", name).unwrap();
        assert_eq!(Some(d3d), crate::lookup("gdi32.dll", name), "{name}");
    }
    for operation in [
        "CreateContext",
        "DestroyContext",
        "GetContextSchedulingPriority",
        "GetDeviceState",
        "GetRuntimeData",
        "Lock",
        "QueryAllocationResidency",
        "Render",
        "SetAllocationPriority",
        "SetContextSchedulingPriority",
        "SignalSynchronizationObject",
        "GetDisplayModeList",
        "GetMultisampleMethodList",
        "GetSharedPrimaryHandle",
        "Present",
        "SetDisplayMode",
        "SetGammaRamp",
        "Unlock",
        "WaitForSynchronizationObject",
        "WaitForVerticalBlankEvent",
    ] {
        let d3d = crate::lookup("d3d11.dll", &format!("D3DKMT{operation}")).unwrap();
        let win = crate::lookup("win32u.dll", &format!("NtGdiDdDDI{operation}"));
        assert_eq!(Some(d3d), win, "{operation}");
    }
    assert!(crate::lookup("d3d11.dll", "D3DKMTEnumAdapters2").is_none());
    unsafe {
        assert_eq!(D3DKMTCloseAdapter(std::ptr::null()) as u32, 0xc000000d);
        assert_eq!(D3DKMTQueryAdapterInfo(std::ptr::null_mut()) as u32, 0xc000000d);
    }
}

unsafe fn vtbl_slot(obj: *mut c_void, slot: usize) -> usize {
    let vt = *(obj as *const *const usize);
    *vt.add(slot)
}

#[test]
fn vtable_slot_counts_and_key_offsets() {
    // Verify compile-time/class constants and exact slot names in the built vtables.
    assert_eq!(device::ID3D11_DEVICE_BASE_SLOTS, 43);
    assert_eq!(device::ID3D11_DEVICE1_TOTAL_SLOTS, 50);
    assert_eq!(context::ID3D11_CONTEXT_BASE_SLOTS, 115);
    assert_eq!(context::ID3D11_CONTEXT1_TOTAL_SLOTS, 134);
    assert_eq!(resources::ID3D11_RESOURCE_SLOT_COUNT, 10);
    assert_eq!(resources::ID3D11_TYPED_RESOURCE_SLOT_COUNT, 11);
    assert_eq!(resources::ID3D11_VIEW_SLOT_COUNT, 9);
    assert_eq!(device::IDXGI_DEVICE_BASE_SLOTS, 12);
    assert_eq!(device::IDXGI_DEVICE1_TOTAL_SLOTS, 14);
    assert_eq!(device::IDXGI_DEVICE3_TOTAL_SLOTS, 18);
    assert_eq!(resources::IDXGI_RESOURCE1_SLOT_COUNT, 14);
    assert_eq!(resources::IDXGI_SURFACE2_SLOT_COUNT, 14);
    assert_eq!(swapchain::IDXGISWAPCHAIN4_SLOT_COUNT, 41);

    let dev_vt = D3d11Device::class().vtbl;
    let ctx_vt = context::D3d11Context::class().vtbl;
    let buf_vt = resources::D3d11Buffer::class().vtbl;
    let tex2d_vt = resources::D3d11Texture2D::class().vtbl;
    let dxgi_res_vt = resources::DxgiResource::class().vtbl;
    let surf_vt = resources::DxgiSurface::class().vtbl;
    let rtv_vt = resources::D3d11Rtv::class().vtbl;
    let dxgi_dev_vt = device::DxgiDevice::class().vtbl;
    let sc_vt = swapchain::D3d11SwapChain::class().vtbl;

    unsafe {
        // ID3D11Device key slots (0..42) + ID3D11Device1 (43..49)
        assert_eq!(thunk_name(*dev_vt.add(3)).as_deref(), Some("ID3D11Device1::CreateBuffer"));
        assert_eq!(thunk_name(*dev_vt.add(5)).as_deref(), Some("ID3D11Device1::CreateTexture2D"));
        assert_eq!(thunk_name(*dev_vt.add(9)).as_deref(), Some("ID3D11Device1::CreateRenderTargetView"));
        assert_eq!(thunk_name(*dev_vt.add(12)).as_deref(), Some("ID3D11Device1::CreateVertexShader"));
        assert_eq!(thunk_name(*dev_vt.add(15)).as_deref(), Some("ID3D11Device1::CreatePixelShader"));
        assert_eq!(thunk_name(*dev_vt.add(18)).as_deref(), Some("ID3D11Device1::CreateComputeShader"));
        assert_eq!(thunk_name(*dev_vt.add(27)).as_deref(), Some("ID3D11Device1::CreateDeferredContext"));
        assert_eq!(thunk_name(*dev_vt.add(28)).as_deref(), Some("ID3D11Device1::OpenSharedResource"));
        assert_eq!(thunk_name(*dev_vt.add(33)).as_deref(), Some("ID3D11Device1::CheckFeatureSupport"));
        assert_eq!(thunk_name(*dev_vt.add(37)).as_deref(), Some("ID3D11Device1::GetFeatureLevel"));
        assert_eq!(thunk_name(*dev_vt.add(40)).as_deref(), Some("ID3D11Device1::GetImmediateContext"));
        assert_eq!(thunk_name(*dev_vt.add(42)).as_deref(), Some("ID3D11Device1::GetExceptionMode"));
        assert_eq!(thunk_name(*dev_vt.add(43)).as_deref(), Some("ID3D11Device1::GetImmediateContext1"));
        assert_eq!(thunk_name(*dev_vt.add(48)).as_deref(), Some("ID3D11Device1::OpenSharedResource1"));
        assert_eq!(thunk_name(*dev_vt.add(49)).as_deref(), Some("ID3D11Device1::OpenSharedResourceByName"));

        // ID3D11DeviceContext key slots (0..114) + ID3D11DeviceContext1 (115..133)
        assert_eq!(thunk_name(*ctx_vt.add(3)).as_deref(), Some("ID3D11DeviceContext1::GetDevice"));
        assert_eq!(thunk_name(*ctx_vt.add(7)).as_deref(), Some("ID3D11DeviceContext1::VSSetConstantBuffers"));
        assert_eq!(thunk_name(*ctx_vt.add(12)).as_deref(), Some("ID3D11DeviceContext1::DrawIndexed"));
        assert_eq!(thunk_name(*ctx_vt.add(13)).as_deref(), Some("ID3D11DeviceContext1::Draw"));
        assert_eq!(thunk_name(*ctx_vt.add(14)).as_deref(), Some("ID3D11DeviceContext1::Map"));
        assert_eq!(thunk_name(*ctx_vt.add(15)).as_deref(), Some("ID3D11DeviceContext1::Unmap"));
        assert_eq!(thunk_name(*ctx_vt.add(33)).as_deref(), Some("ID3D11DeviceContext1::OMSetRenderTargets"));
        assert_eq!(thunk_name(*ctx_vt.add(39)).as_deref(), Some("ID3D11DeviceContext1::DrawIndexedInstancedIndirect"));
        assert_eq!(thunk_name(*ctx_vt.add(40)).as_deref(), Some("ID3D11DeviceContext1::DrawInstancedIndirect"));
        assert_eq!(thunk_name(*ctx_vt.add(41)).as_deref(), Some("ID3D11DeviceContext1::Dispatch"));
        assert_eq!(thunk_name(*ctx_vt.add(42)).as_deref(), Some("ID3D11DeviceContext1::DispatchIndirect"));
        assert_eq!(thunk_name(*ctx_vt.add(46)).as_deref(), Some("ID3D11DeviceContext1::CopySubresourceRegion"));
        assert_eq!(thunk_name(*ctx_vt.add(47)).as_deref(), Some("ID3D11DeviceContext1::CopyResource"));
        assert_eq!(thunk_name(*ctx_vt.add(48)).as_deref(), Some("ID3D11DeviceContext1::UpdateSubresource"));
        assert_eq!(thunk_name(*ctx_vt.add(49)).as_deref(), Some("ID3D11DeviceContext1::CopyStructureCount"));
        assert_eq!(thunk_name(*ctx_vt.add(50)).as_deref(), Some("ID3D11DeviceContext1::ClearRenderTargetView"));
        assert_eq!(thunk_name(*ctx_vt.add(53)).as_deref(), Some("ID3D11DeviceContext1::ClearDepthStencilView"));
        assert_eq!(thunk_name(*ctx_vt.add(54)).as_deref(), Some("ID3D11DeviceContext1::GenerateMips"));
        assert_eq!(thunk_name(*ctx_vt.add(58)).as_deref(), Some("ID3D11DeviceContext1::ExecuteCommandList"));
        assert_eq!(thunk_name(*ctx_vt.add(110)).as_deref(), Some("ID3D11DeviceContext1::ClearState"));
        assert_eq!(thunk_name(*ctx_vt.add(111)).as_deref(), Some("ID3D11DeviceContext1::Flush"));
        assert_eq!(thunk_name(*ctx_vt.add(112)).as_deref(), Some("ID3D11DeviceContext1::GetType"));
        assert_eq!(thunk_name(*ctx_vt.add(114)).as_deref(), Some("ID3D11DeviceContext1::FinishCommandList"));
        assert_eq!(thunk_name(*ctx_vt.add(115)).as_deref(), Some("ID3D11DeviceContext1::CopySubresourceRegion1"));
        assert_eq!(thunk_name(*ctx_vt.add(132)).as_deref(), Some("ID3D11DeviceContext1::ClearView"));
        assert_eq!(thunk_name(*ctx_vt.add(133)).as_deref(), Some("ID3D11DeviceContext1::DiscardView1"));

        // Buffer / Texture2D / RTV / IDXGIDevice1 / SwapChain key slots
        assert_eq!(thunk_name(*buf_vt.add(7)).as_deref(), Some("ID3D11Buffer::GetType"));
        assert_eq!(thunk_name(*buf_vt.add(10)).as_deref(), Some("ID3D11Buffer::GetDesc"));
        assert_eq!(thunk_name(*tex2d_vt.add(7)).as_deref(), Some("ID3D11Texture2D::GetType"));
        assert_eq!(thunk_name(*tex2d_vt.add(10)).as_deref(), Some("ID3D11Texture2D::GetDesc"));
        assert_eq!(thunk_name(*rtv_vt.add(7)).as_deref(), Some("ID3D11RenderTargetView::GetResource"));
        assert_eq!(thunk_name(*rtv_vt.add(8)).as_deref(), Some("ID3D11RenderTargetView::GetDesc"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(7)).as_deref(), Some("IDXGIDevice3::GetAdapter"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(12)).as_deref(), Some("IDXGIDevice3::SetMaximumFrameLatency"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(14)).as_deref(), Some("IDXGIDevice3::OfferResources"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(15)).as_deref(), Some("IDXGIDevice3::ReclaimResources"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(16)).as_deref(), Some("IDXGIDevice3::EnqueueSetEvent"));
        assert_eq!(thunk_name(*dxgi_dev_vt.add(17)).as_deref(), Some("IDXGIDevice3::Trim"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(8)).as_deref(), Some("IDXGIResource1::GetSharedHandle"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(9)).as_deref(), Some("IDXGIResource1::GetUsage"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(10)).as_deref(), Some("IDXGIResource1::SetEvictionPriority"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(11)).as_deref(), Some("IDXGIResource1::GetEvictionPriority"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(12)).as_deref(), Some("IDXGIResource1::CreateSubresourceSurface"));
        assert_eq!(thunk_name(*dxgi_res_vt.add(13)).as_deref(), Some("IDXGIResource1::CreateSharedHandle"));
        assert_eq!(thunk_name(*surf_vt.add(9)).as_deref(), Some("IDXGISurface2::Map"));
        assert_eq!(thunk_name(*surf_vt.add(10)).as_deref(), Some("IDXGISurface2::Unmap"));
        assert_eq!(thunk_name(*surf_vt.add(13)).as_deref(), Some("IDXGISurface2::GetResource"));
        assert_eq!(thunk_name(*sc_vt.add(8)).as_deref(), Some("IDXGISwapChain4(D3D11)::Present"));
        assert_eq!(thunk_name(*sc_vt.add(9)).as_deref(), Some("IDXGISwapChain4(D3D11)::GetBuffer"));
    }
}

#[test]
fn create_device_qi_dxgi_and_unsupported_stages() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut fl = 0u32;
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let hr = D3D11CreateDevice(
            std::ptr::null_mut(),
            driver_type::HARDWARE,
            std::ptr::null_mut(),
            0,
            levels.as_ptr(),
            levels.len() as u32,
            D3D11_SDK_VERSION,
            &mut dev,
            &mut fl,
            &mut ctx,
        );
        assert_eq!(hr, S_OK);
        assert!(!dev.is_null());
        assert!(!ctx.is_null());
        assert_eq!(fl, D3D_FEATURE_LEVEL_11_1);

        // Check GetFeatureLevel (slot 37) and GetDeviceRemovedReason (slot 39).
        let get_fl: unsafe extern "win64" fn(*mut c_void) -> u32 = std::mem::transmute(vtbl_slot(dev, 37));
        assert_eq!(get_fl(dev), D3D_FEATURE_LEVEL_11_1);
        let get_rem: unsafe extern "win64" fn(*mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 39));
        assert_eq!(get_rem(dev), S_OK);

        // QueryInterface -> IDXGIDevice & IDXGIDevice1, and back to ID3D11Device.
        let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(dev, &IID_IDXGIDevice, &mut dxgi_dev), S_OK);
        assert!(!dxgi_dev.is_null());
        let mut back_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(dxgi_dev, &IID_ID3D11Device, &mut back_dev), S_OK);
        assert_eq!(back_dev, dev);
        com_release(back_dev);

        // IDXGIDevice::GetAdapter (slot 7) -> IDXGIAdapter
        let get_adp: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_dev, 7));
        let mut adp: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_adp(dxgi_dev, &mut adp), S_OK);
        assert!(!adp.is_null());
        com_release(adp);
        com_release(dxgi_dev);

        // Geometry, Hull, Domain, and Stream-Output Geometry shaders validate bytecode (E_INVALIDARG on null/empty).
        let create_gs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 13));
        let mut gs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_gs(dev, std::ptr::null(), 0, std::ptr::null_mut(), &mut gs), E_INVALIDARG);
        assert!(gs.is_null());

        let create_hs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 16));
        let mut hs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_hs(dev, std::ptr::null(), 0, std::ptr::null_mut(), &mut hs), E_INVALIDARG);
        assert!(hs.is_null());

        let create_ds: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 17));
        let mut ds: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_ds(dev, std::ptr::null(), 0, std::ptr::null_mut(), &mut ds), E_INVALIDARG);
        assert!(ds.is_null());

        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void, *const c_void, usize, *const c_void, u32, *const u32, u32, u32, *mut c_void, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));
        let mut gso: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(dev, std::ptr::null(), 0, std::ptr::null(), 0, std::ptr::null(), 0, 0, std::ptr::null_mut(), &mut gso),
            E_INVALIDARG
        );
        assert!(gso.is_null());

        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn buffer_map_discard_update_subresource_copy_and_readback() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut fl = 0u32;
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                &mut fl,
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));

        // 1. Dynamic buffer -> Map(WRITE_DISCARD) -> Unmap -> CopyResource -> Staging -> Map(READ).
        let dyn_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DYNAMIC,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: cpu_access::WRITE,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let def_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let stg_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let (mut dyn_b, mut def_b, mut stg_b) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &dyn_desc, std::ptr::null(), &mut dyn_b), S_OK);
        assert_eq!(create_buf(dev, &def_desc, std::ptr::null(), &mut def_b), S_OK);
        assert_eq!(create_buf(dev, &stg_desc, std::ptr::null(), &mut stg_b), S_OK);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, dyn_b, 0, map_type::WRITE_DISCARD, 0, &mut mapped), S_OK);
        assert!(!mapped.pData.is_null());
        let pattern: [u32; 16] = std::array::from_fn(|i| 0x1122_0000 + i as u32);
        std::ptr::copy_nonoverlapping(pattern.as_ptr() as *const u8, mapped.pData as *mut u8, 64);
        unmap_fn(ctx, dyn_b, 0);

        copy_res(ctx, stg_b, dyn_b);
        assert_eq!(map_fn(ctx, stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
        let got = std::slice::from_raw_parts(mapped.pData as *const u32, 16);
        assert_eq!(got, &pattern);
        unmap_fn(ctx, stg_b, 0);

        // 2. UpdateSubresource onto DEFAULT buffer -> CopyResource -> Staging -> Map(READ).
        let pattern2: [u32; 16] = std::array::from_fn(|i| 0xCAFE_B000 + i as u32);
        update_sub(ctx, def_b, 0, std::ptr::null(), pattern2.as_ptr() as *const c_void, 64, 64);
        copy_res(ctx, stg_b, def_b);
        assert_eq!(map_fn(ctx, stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
        let got2 = std::slice::from_raw_parts(mapped.pData as *const u32, 16);
        assert_eq!(got2, &pattern2);
        unmap_fn(ctx, stg_b, 0);

        com_release(stg_b);
        com_release(def_b);
        com_release(dyn_b);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn texture2d_rtv_clear_flush_and_pixel_readback() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let flush_fn: unsafe extern "win64" fn(*mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 111));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));

        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..td
        };
        let (mut tex, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, tex, std::ptr::null(), &mut rtv), S_OK);

        // Clear to bright green [0, 1, 0, 1] -> RGBA8 LE u32 = 0xFF00FF00.
        let green = [0.0f32, 1.0, 0.0, 1.0];
        clear_rtv(ctx, rtv, &green);
        flush_fn(ctx);
        copy_res(ctx, stg, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert!(mapped.RowPitch >= 32);
        let px0 = *(mapped.pData as *const u32);
        assert_eq!(px0, 0xFF00_FF00, "cleared RTV pixel must be exact green");
        unmap_fn(ctx, stg, 0);

        com_release(rtv);
        com_release(stg);
        com_release(tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn deferred_context_record_finish_and_execute_command_list() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut imm: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut imm,
            ),
            S_OK
        );

        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let mut def_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_def(dev, 0, &mut def_ctx), S_OK);
        let get_ty: unsafe extern "win64" fn(*mut c_void) -> u32 = std::mem::transmute(vtbl_slot(def_ctx, 112));
        assert_eq!(get_ty(def_ctx), context_type::DEFERRED);
        assert_eq!(get_ty(imm), context_type::IMMEDIATE);

        let td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };
        let (mut tex, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, tex, std::ptr::null(), &mut rtv), S_OK);

        // Record clear to red [1, 0, 0, 1] on deferred context.
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(def_ctx, 50));
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(def_ctx, 114));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(imm, 58));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(imm, 47));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(imm, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(imm, 15));

        let red = [1.0f32, 0.0, 0.0, 1.0];
        clear_rtv(def_ctx, rtv, &red);
        let mut cl: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(def_ctx, FALSE, &mut cl), S_OK);
        assert!(!cl.is_null());

        exec_cl(imm, cl, FALSE);
        copy_res(imm, stg, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(imm, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), 0xFF00_00FF, "deferred clear must render red");
        unmap_fn(imm, stg, 0);

        com_release(cl);
        com_release(def_ctx);
        com_release(rtv);
        com_release(stg);
        com_release(tex);
        com_release(imm);
        com_release(dev);
    }
}

#[test]
fn device_and_swapchain_clear_and_present_offscreen() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let sc_desc = SwapChainDesc {
            width: 16,
            height: 16,
            refresh_num: 60,
            refresh_den: 1,
            format: 28, // R8G8B8A8_UNORM
            scanline_ordering: 0,
            scaling: 0,
            sample_count: 1,
            sample_quality: 0,
            buffer_usage: 0x20, // DXGI_USAGE_RENDER_TARGET_OUTPUT
            buffer_count: 2,
            output_window: 0, // offscreen headless swapchain
            windowed: TRUE,
            swap_effect: 0, // DXGI_SWAP_EFFECT_DISCARD
            flags: 0,
        };
        let (mut sc, mut dev, mut ctx) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let mut fl = 0u32;
        let hr = D3D11CreateDeviceAndSwapChain(
            std::ptr::null_mut(),
            driver_type::HARDWARE,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            &sc_desc as *const _ as *const c_void,
            &mut sc,
            &mut dev,
            &mut fl,
            &mut ctx,
        );
        assert_eq!(hr, S_OK);
        assert!(!sc.is_null() && !dev.is_null() && !ctx.is_null());

        // GetBuffer(0, IID_ID3D11Texture2D) -> CreateRenderTargetView -> Clear -> Present.
        let get_buf: unsafe extern "win64" fn(*mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(sc, 9));
        let present_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(sc, 8));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        let mut bb: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_buf(sc, 0, &IID_ID3D11Texture2D, &mut bb), S_OK);
        assert!(!bb.is_null());

        let mut rtv: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_rtv_fn(dev, bb, std::ptr::null(), &mut rtv), S_OK);

        let blue = [0.0f32, 0.0, 1.0, 1.0];
        clear_rtv(ctx, rtv, &blue);
        assert_eq!(present_fn(sc, 0, 0), S_OK);
        clear_rtv(ctx, rtv, &blue);
        assert_eq!(present_fn(sc, 0, 0), S_OK);

        com_release(rtv);
        com_release(bb);
        com_release(sc);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn port_d3d11_zero_opt_out_returns_unsupported() {
    let prev = std::env::var_os("PORT_D3D11");
    std::env::set_var("PORT_D3D11", "0");
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut fl = 0u32;
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let hr = D3D11CreateDevice(
            std::ptr::null_mut(),
            driver_type::HARDWARE,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            &mut dev,
            &mut fl,
            &mut ctx,
        );
        assert_eq!(hr, DXGI_ERROR_UNSUPPORTED);
        assert!(dev.is_null());
        assert!(ctx.is_null());
        assert_eq!(fl, 0);

        let mut sc: *mut c_void = std::ptr::null_mut();
        let hr2 = D3D11CreateDeviceAndSwapChain(
            std::ptr::null_mut(),
            driver_type::HARDWARE,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            std::ptr::null(),
            &mut sc,
            &mut dev,
            &mut fl,
            &mut ctx,
        );
        assert_eq!(hr2, DXGI_ERROR_UNSUPPORTED);
    }
    match prev {
        Some(v) => std::env::set_var("PORT_D3D11", v),
        None => std::env::remove_var("PORT_D3D11"),
    }
}

#[test]
fn initial_data_uav_clear_queries_state_getters_and_dxgi_surface() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_uav_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 8));
        let create_dsv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_DEPTH_STENCIL_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 10));
        let create_query_fn: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));
        let check_fmt: unsafe extern "win64" fn(*mut c_void, u32, *mut u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 29));
        let check_msaa: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 30));
        let check_feat: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 33));

        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_uav_u: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [u32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 51));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data_q: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let rs_get_vp: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 95));
        let clear_st: unsafe extern "win64" fn(*mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 110));

        // Format / MSAA / Feature checks.
        let mut fmt_sup = 0u32;
        assert_eq!(check_fmt(dev, 28, &mut fmt_sup), S_OK);
        assert!(fmt_sup != 0);
        let mut msaa_q = 0u32;
        assert_eq!(check_msaa(dev, 28, 4, &mut msaa_q), S_OK);
        assert!(msaa_q >= 1);
        let mut threading = [0u32; 2];
        assert_eq!(check_feat(dev, feature::THREADING, threading.as_mut_ptr() as *mut c_void, 8), S_OK);
        assert_eq!(threading, [1, 1]);

        // Initial-data Texture2D + IDXGISurface QI + readback verification.
        let init_px: [u32; 16] = std::array::from_fn(|i| 0xFF10_2000 + i as u32);
        let init_sd = D3D11_SUBRESOURCE_DATA {
            pSysMem: init_px.as_ptr() as *const c_void,
            SysMemPitch: 16,
            SysMemSlicePitch: 64,
        };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };
        let (mut tex, mut stg) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &td, &init_sd, &mut tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);

        // QI Texture2D -> IDXGISurface
        let mut surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(tex, &IID_IDXGISurface, &mut surf), S_OK);
        let surf_get_desc: unsafe extern "win64" fn(*mut c_void, *mut DXGI_SURFACE_DESC) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf, 8));
        let mut sdesc = DXGI_SURFACE_DESC::default();
        assert_eq!(surf_get_desc(surf, &mut sdesc), S_OK);
        assert_eq!((sdesc.Width, sdesc.Height, sdesc.Format), (4, 4, 28));
        com_release(surf);

        copy_res(ctx, stg, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        for y in 0..4usize {
            let row = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize) as *const u32, 4);
            assert_eq!(row, &init_px[y * 4..y * 4 + 4]);
        }
        unmap_fn(ctx, stg, 0);

        // UAV buffer ClearUnorderedAccessViewUint + readback.
        let uav_bdesc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::UNORDERED_ACCESS,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::BUFFER_ALLOW_RAW_VIEWS,
            StructureByteStride: 0,
        };
        let rb_bdesc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let (mut uav_buf, mut rb_buf, mut uav) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &uav_bdesc, std::ptr::null(), &mut uav_buf), S_OK);
        assert_eq!(create_buf(dev, &rb_bdesc, std::ptr::null(), &mut rb_buf), S_OK);
        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: 39, // R32_TYPELESS (raw)
            ViewDimension: uav_dim::BUFFER,
            u: [0, 16, 1], // RAW flag = 1
        };
        assert_eq!(create_uav_fn(dev, uav_buf, &uav_desc, &mut uav), S_OK);
        let pat = [0xDEAD_C0DEu32, 0, 0, 0];
        clear_uav_u(ctx, uav, &pat);
        copy_res(ctx, rb_buf, uav_buf);
        assert_eq!(map_fn(ctx, rb_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let words = std::slice::from_raw_parts(mapped.pData as *const u32, 16);
        assert!(words.iter().all(|&w| w == 0xDEAD_C0DE));
        unmap_fn(ctx, rb_buf, 0);

        // Depth-stencil texture + DSV + ClearDepthStencilView.
        let ds_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 40, // D32_FLOAT
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::DEPTH_STENCIL,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let (mut ds_tex, mut dsv) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &ds_td, std::ptr::null(), &mut ds_tex), S_OK);
        assert_eq!(create_dsv_fn(dev, ds_tex, std::ptr::null(), &mut dsv), S_OK);
        context::clear_depth_stencil_view(ctx as context::PCtx, dsv, clear_flag::DEPTH, 0.5, 0);

        // Queries: EVENT and TIMESTAMP_DISJOINT.
        let mut ev_q: *mut c_void = std::ptr::null_mut();
        let mut ts_q: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_query_fn(dev, &D3D11_QUERY_DESC { Query: query_kind::EVENT, MiscFlags: 0 }, &mut ev_q), S_OK);
        assert_eq!(create_query_fn(dev, &D3D11_QUERY_DESC { Query: query_kind::TIMESTAMP_DISJOINT, MiscFlags: 0 }, &mut ts_q), S_OK);
        begin_q(ctx, ts_q);
        end_q(ctx, ev_q);
        end_q(ctx, ts_q);
        let mut ev_done: BOOL = 0;
        assert_eq!(get_data_q(ctx, ev_q, &mut ev_done as *mut _ as *mut c_void, 4, 0), S_OK);
        assert_eq!(ev_done, TRUE);
        let mut ts_data = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
        assert_eq!(get_data_q(ctx, ts_q, &mut ts_data as *mut _ as *mut c_void, 16, 0), S_OK);
        assert!(ts_data.Frequency > 0);
        assert_eq!(ts_data.Disjoint, FALSE);

        // State getter round-trip & ClearState.
        let vp = D3D11_VIEWPORT { TopLeftX: 1.0, TopLeftY: 2.0, Width: 320.0, Height: 240.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        let mut n_vp = 1u32;
        let mut got_vp = D3D11_VIEWPORT::default();
        rs_get_vp(ctx, &mut n_vp, &mut got_vp);
        assert_eq!(n_vp, 1);
        assert_eq!(got_vp, vp);
        clear_st(ctx);
        let mut n_vp2 = 0u32;
        rs_get_vp(ctx, &mut n_vp2, std::ptr::null_mut());
        assert_eq!(n_vp2, 0);

        com_release(ts_q);
        com_release(ev_q);
        com_release(dsv);
        com_release(ds_tex);
        com_release(uav);
        com_release(rb_buf);
        com_release(uav_buf);
        com_release(stg);
        com_release(tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn sm5_compute_shader_dispatch_end_to_end_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    // Minimal hand-assembled SM5 compute shader (`cs_5_0`):
    //   dcl_constantbuffer cb0[1], immediateIndexed
    //   dcl_uav_typed_buffer (float,float,float,float) u0
    //   dcl_input vThreadID.x
    //   dcl_thread_group 64, 1, 1
    //   store_uav_typed u0.xyzw, vThreadID.xxxx, cb0[0].xyzw
    //   ret
    let words = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|v| v.to_le_bytes()).collect() };
    const EMPTY_SIG: [u8; 8] = [0, 0, 0, 0, 8, 0, 0, 0];
    #[rustfmt::skip]
    let shex = words(&[
        0x0005_0050, 25,
        0x0100_086a,
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0400_089c, 0x0011_e000, 0, 0x5555,
        0x0200_005f, 0x0002_0012,
        0x0400_009b, 64, 1, 1,
        0x0700_00a4, 0x0011_e0f2, 0, 0x0002_0006, 0x0020_8e46, 0, 0,
        0x0100_003e,
    ]);
    let cs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &EMPTY_SIG),
        (*b"SHEX", &shex),
    ]);

    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_uav_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 8));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));

        let cs_set_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 69));
        let cs_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 71));
        let dispatch_fn: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 41));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));

        let mut cs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_cs(dev, cs_dxbc.as_ptr() as *const c_void, cs_dxbc.len(), std::ptr::null_mut(), &mut cs), S_OK);
        assert!(!cs.is_null());

        let cb_vals: [f32; 4] = [0.25, 0.5, 0.75, 1.0];
        let cb_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: cb_vals.as_ptr() as *const c_void,
            SysMemPitch: 16,
            SysMemSlicePitch: 16,
        };
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let out_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64 * 16, // 64 float4 elements
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::UNORDERED_ACCESS,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let rb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64 * 16,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let (mut cb, mut out_buf, mut rb_buf, mut uav) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        assert_eq!(create_buf(dev, &out_desc, std::ptr::null(), &mut out_buf), S_OK);
        assert_eq!(create_buf(dev, &rb_desc, std::ptr::null(), &mut rb_buf), S_OK);

        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: 2, // DXGI_FORMAT_R32G32B32A32_FLOAT
            ViewDimension: uav_dim::BUFFER,
            u: [0, 64, 0],
        };
        assert_eq!(create_uav_fn(dev, out_buf, &uav_desc, &mut uav), S_OK);

        cs_set_shader(ctx, cs, std::ptr::null(), 0);
        cs_set_cbs(ctx, 0, 1, &cb);
        cs_set_uavs(ctx, 0, 1, &uav, std::ptr::null());
        dispatch_fn(ctx, 1, 1, 1);

        copy_res(ctx, rb_buf, out_buf);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, rb_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let out_f = std::slice::from_raw_parts(mapped.pData as *const [f32; 4], 64);
        for (i, &v) in out_f.iter().enumerate() {
            assert_eq!(v, cb_vals, "SM5 compute shader output element {i}");
        }
        unmap_fn(ctx, rb_buf, 0);

        com_release(uav);
        com_release(rb_buf);
        com_release(out_buf);
        com_release(cb);
        com_release(cs);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn sm5_graphics_vs_ps_draw_and_dxgi_factory_swapchain_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let words = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|v| v.to_le_bytes()).collect() };
    const EMPTY_SIG: [u8; 8] = [0, 0, 0, 0, 8, 0, 0, 0];

    // vs_5_0: dcl_input v0.xyzw; dcl_output_siv o0.xyzw, position; mov o0.xyzw, v0.xyzw; ret
    #[rustfmt::skip]
    let vs_shex = words(&[
        0x0001_0050, 15,
        0x0300_005f, 0x0010_10f2, 0,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0100_003e,
    ]);
    let mut vs_isgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    vs_isgn.extend_from_slice(&[0x0f, 0x0f, 0, 0]);
    vs_isgn.extend_from_slice(b"POSITION\0\0\0\0");
    let mut vs_osgn = words(&[1, 8, 32, 0, 1, 3, 0]);
    vs_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    vs_osgn.extend_from_slice(b"SV_Position\0");
    let vs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &vs_isgn),
        (*b"OSGN", &vs_osgn),
        (*b"SHEX", &vs_shex),
    ]);

    // ps_5_0: dcl_output o0.xyzw; mov o0.xyzw, l(1.0, 0.5, 0.0, 1.0); ret
    #[rustfmt::skip]
    let ps_shex = words(&[
        0x0000_0050, 14,
        0x0300_0065, 0x0010_20f2, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x3f80_0000, 0x3f00_0000, 0, 0x3f80_0000,
        0x0100_003e,
    ]);
    let mut ps_osgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    ps_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    ps_osgn.extend_from_slice(b"SV_Target\0\0\0");
    let ps_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &ps_osgn),
        (*b"SHEX", &ps_shex),
    ]);

    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        // Also verify IDXGIDevice -> GetAdapter -> GetParent(IDXGIFactory) -> CreateSwapChain(dev).
        let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(dev, &IID_IDXGIDevice1, &mut dxgi_dev), S_OK);
        let get_adp: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_dev, 7));
        let mut adp: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_adp(dxgi_dev, &mut adp), S_OK);
        let get_parent: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(adp, 6));
        let mut fac: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_parent(adp, &crate::dxgi::IID_IDXGIFactory, &mut fac), S_OK);
        let fac_create_sc: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const SwapChainDesc, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(fac, 10));
        let sc_desc = SwapChainDesc {
            width: 8,
            height: 8,
            refresh_num: 60,
            refresh_den: 1,
            format: 28,
            sample_count: 1,
            buffer_usage: 0x20,
            buffer_count: 2,
            output_window: 0,
            windowed: TRUE,
            swap_effect: 0,
            ..Default::default()
        };
        let mut sc: *mut c_void = std::ptr::null_mut();
        assert_eq!(fac_create_sc(fac, dev, &sc_desc, &mut sc), S_OK);
        assert!(!sc.is_null());
        com_release(sc);
        com_release(fac);
        com_release(adp);
        com_release(dxgi_dev);

        // Now draw a fullscreen triangle with SM5 VS + PS into an 8x8 RGBA8 render target!
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
        ];
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of_val(&verts) as u32,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let vb_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: verts.as_ptr() as *const c_void,
            SysMemPitch: vb_desc.ByteWidth,
            SysMemSlicePitch: vb_desc.ByteWidth,
        };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };

        let (mut vb, mut rt, mut stg, mut rtv) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut ps, mut il, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2, // R32G32B32A32_FLOAT
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let black = [0.0f32; 4];
        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let offset = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &offset);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        draw_fn(ctx, 3, 0);

        copy_res(ctx, stg, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px0 = *(mapped.pData as *const u32);
        // Output color (1.0, 0.5, 0.0, 1.0) in R8G8B8A8_UNORM = R=0xFF, G=0x80 (or 0x7F), B=0x00, A=0xFF.
        let r = px0 & 0xFF;
        let g = (px0 >> 8) & 0xFF;
        let b = (px0 >> 16) & 0xFF;
        let a = (px0 >> 24) & 0xFF;
        assert_eq!((r, b, a), (0xFF, 0x00, 0xFF), "rendered pixel RGBA = ({r},{g},{b},{a})");
        assert!((127..=128).contains(&g), "rendered pixel G = {g}");
        unmap_fn(ctx, stg, 0);

        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(vs);
        com_release(rtv);
        com_release(stg);
        com_release(rt);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

// -----------------------------------------------------------------------
// SM 5.0 DXBC shader builders for Metal 4 GPU tests
// -----------------------------------------------------------------------

const EMPTY_SIG: [u8; 8] = [0, 0, 0, 0, 8, 0, 0, 0];

fn le_words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn osgn_one_rt() -> Vec<u8> {
    let mut s = le_words(&[1, 8, 32, 0, 0, 3, 0]);
    s.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    s.extend_from_slice(b"SV_Target\0\0\0");
    s
}

/// `vs_5_0`: passthrough `v0.xyzw` (`POSITION`) -> `o0.xyzw` (`SV_Position`).
fn sm5_vs_passthrough() -> Vec<u8> {
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0001_0050, 15,
        0x0300_005f, 0x0010_10f2, 0,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0100_003e,
    ]);
    let mut isgn = le_words(&[1, 8, 32, 0, 0, 3, 0]);
    isgn.extend_from_slice(&[0x0f, 0x0f, 0, 0]);
    isgn.extend_from_slice(b"POSITION\0\0\0\0");
    let mut osgn = le_words(&[1, 8, 32, 0, 1, 3, 0]);
    osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    osgn.extend_from_slice(b"SV_Position\0");
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &isgn), (*b"OSGN", &osgn), (*b"SHEX", &shex)])
}

/// `ps_5_0`: outputs `cb0[0].xyzw` to `SV_Target0`.
fn sm5_ps_cb0_color() -> Vec<u8> {
    sm5_ps_cb_color(0)
}

fn sm5_ps_cb_color(register: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0000_0050, 17,
        0x0100_086a,
        0x0400_0059, 0x0020_8e46, register, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0600_0036, 0x0010_20f2, 0, 0x0020_8e46, register, 0,
        0x0100_003e,
    ]);
    let osgn = osgn_one_rt();
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &EMPTY_SIG), (*b"OSGN", &osgn), (*b"SHEX", &shex)])
}

/// `ps_5_0`: writes distinct colors to two MRTs (`SV_Target0` = red, `SV_Target1` = blue).
fn sm5_ps_mrt2_red_blue() -> Vec<u8> {
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0000_0050, 25,
        0x0300_0065, 0x0010_20f2, 0,
        0x0300_0065, 0x0010_20f2, 1,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x3f80_0000, 0, 0, 0x3f80_0000,
        0x0800_0036, 0x0010_20f2, 1, 0x0000_4002, 0, 0, 0x3f80_0000, 0x3f80_0000,
        0x0100_003e,
    ]);
    let mut osgn = le_words(&[
        2, 8,
        // elem 0: SV_Target0 (reg 0)
        56, 0, 0, 3, 0, 0x0000_000f,
        // elem 1: SV_Target1 (reg 1)
        56, 1, 0, 3, 1, 0x0000_000f,
    ]);
    osgn.extend_from_slice(b"SV_Target\0\0\0");
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &EMPTY_SIG), (*b"OSGN", &osgn), (*b"SHEX", &shex)])
}

/// `ps_5_0`: samples `t0` (dimension token `dcl_res_dim`: `6` = TextureCube, `8` = Texture2DArray)
/// with sampler `s0` using coordinate `cb0[0].xyz`.
fn sm5_ps_sample_3d_coord(dcl_res_dim: u32) -> Vec<u8> {
    let dcl_res_op = 0x0400_0058 | ((dcl_res_dim & 0x1f) << 11);
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0000_0050, 28,
        0x0100_086a,
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0300_005a, 0x0010_6000, 0,
        dcl_res_op, 0x0010_7000, 0, 0x5555,
        0x0300_0065, 0x0010_20f2, 0,
        0x0a00_0045, 0x0010_20f2, 0, 0x0020_8e46, 0, 0, 0x0010_7e46, 0, 0x0010_6000, 0,
        0x0100_003e,
    ]);
    let osgn = osgn_one_rt();
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &EMPTY_SIG), (*b"OSGN", &osgn), (*b"SHEX", &shex)])
}

/// `cs_5_0`: `[numthreads(4, 1, 1)]` writing `u0[vThreadID.x] = cb0[0]`.
fn sm5_cs_write_cb0_tg4() -> Vec<u8> {
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0005_0050, 25,
        0x0100_086a,
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0400_089c, 0x0011_e000, 0, 0x5555,
        0x0200_005f, 0x0002_0012,
        0x0400_009b, 4, 1, 1,
        0x0700_00a4, 0x0011_e0f2, 0, 0x0002_0006, 0x0020_8e46, 0, 0,
        0x0100_003e,
    ]);
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &EMPTY_SIG), (*b"OSGN", &EMPTY_SIG), (*b"SHEX", &shex)])
}

/// `cs_5_0`: `[numthreads(4, 1, 1)]` calling `imm_atomic_alloc r0.x, u0`
/// (`u0.IncrementCounter()`) on a 16-byte-stride structured UAV and storing
/// `float4(1.0, 2.0, 3.0, 4.0)` at `u0[r0.x]`.
fn sm5_cs_uav_increment_counter() -> Vec<u8> {
    #[rustfmt::skip]
    let shex = le_words(&[
        0x0005_0050, 31,
        0x0100_086a,
        // dcl_uav_structured_opc u0, 16 (bit 23 = HAS_ORDER_PRESERVING_COUNTER)
        0x0480_009e, 0x0011_e000, 0, 16,
        // dcl_temps 1
        0x0200_0068, 1,
        // dcl_thread_group 4, 1, 1
        0x0400_009b, 4, 1, 1,
        // imm_atomic_alloc r0.x, u0
        0x0500_00b2, 0x0010_0012, 0, 0x0011_e000, 0,
        // store_structured u0.xyzw, r0.x, l(0), l(1.0, 2.0, 3.0, 4.0)
        0x0c00_00a8, 0x0011_e0f2, 0, 0x0010_000a, 0, 0x0000_4001, 0,
            0x0000_4002, 0x3f80_0000, 0x4000_0000, 0x4040_0000, 0x4080_0000,
        // ret
        0x0100_003e,
    ]);
    dxil_metal::dxbc::build_container(&[(*b"ISGN", &EMPTY_SIG), (*b"OSGN", &EMPTY_SIG), (*b"SHEX", &shex)])
}

fn gpu_sm5_ready() -> bool {
    use dxil_metal::{BackendKind, CompilerPolicy, ShaderPipeline};
    let gpu = d3d12_metal::metal::device().is_some();
    // A cache-only player can infer native policy from its namespace. Never
    // probe the converter dylibs to decide whether such a test should run.
    if CompilerPolicy::from_env().unwrap() != CompilerPolicy::Msc
        || BackendKind::from_env() == Some(BackendKind::CacheOnly)
        || ShaderPipeline::backend_if_initialized() == Some(BackendKind::CacheOnly)
    {
        assert!(gpu, "the requested D3D11 shader run needs a Metal device");
        return true;
    }
    gpu && dxil_metal::converter_available() && dxil_metal::dxilconv::available()
}

unsafe fn make_test_device() -> (*mut c_void, *mut c_void) {
    let mut dev: *mut c_void = std::ptr::null_mut();
    let mut ctx: *mut c_void = std::ptr::null_mut();
    assert_eq!(
        D3D11CreateDevice(
            std::ptr::null_mut(),
            driver_type::HARDWARE,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            0,
            D3D11_SDK_VERSION,
            &mut dev,
            std::ptr::null_mut(),
            &mut ctx,
        ),
        S_OK
    );
    (dev, ctx)
}

#[test]
fn generate_mips_2d_and_cubemap_immediate_and_deferred_on_metal() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_srv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_SHADER_RESOURCE_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 7));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let gen_mips: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 54));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(ctx, 58));

        // Part 1: 4x4 2D texture with auto mip chain (MipLevels = 0 -> 3 mips: 4x4, 2x2, 1x1).
        let td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 0,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::GENERATE_MIPS,
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            MipLevels: 3,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            ..td
        };
        let (mut tex, mut stg, mut srv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_srv_fn(dev, tex, std::ptr::null(), &mut srv), S_OK);

        // Upload mip 0: 4 solid 2x2 quadrants (TL=Red, TR=Green, BL=Blue, BR=White).
        let red = 0xFF00_00FFu32;
        let green = 0xFF00_FF00u32;
        let blue = 0xFFFF_0000u32;
        let white = 0xFFFF_FFFFu32;
        let mip0: [u32; 16] = [
            red, red, green, green,
            red, red, green, green,
            blue, blue, white, white,
            blue, blue, white, white,
        ];
        update_sub(ctx, tex, 0, std::ptr::null(), mip0.as_ptr() as *const c_void, 16, 64);
        gen_mips(ctx, srv);
        copy_res(ctx, stg, tex);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        // Verify mip 0
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        for y in 0..4usize {
            let row = std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize) as *const u32, 4);
            assert_eq!(row, &mip0[y * 4..y * 4 + 4], "GenerateMips mip 0 row {y}");
        }
        unmap_fn(ctx, stg, 0);

        // Verify mip 1 (2x2)
        assert_eq!(map_fn(ctx, stg, 1, map_type::READ, 0, &mut mapped), S_OK);
        let r0 = std::slice::from_raw_parts(mapped.pData as *const u32, 2);
        let r1 = std::slice::from_raw_parts((mapped.pData as *const u8).add(mapped.RowPitch as usize) as *const u32, 2);
        assert_eq!(r0, &[red, green], "GenerateMips mip 1 row 0");
        assert_eq!(r1, &[blue, white], "GenerateMips mip 1 row 1");
        unmap_fn(ctx, stg, 1);

        // Verify mip 2 (1x1): average of (R, G, B, W) = (~128, ~128, ~128, 255)
        assert_eq!(map_fn(ctx, stg, 2, map_type::READ, 0, &mut mapped), S_OK);
        let px2 = *(mapped.pData as *const u32);
        let (r, g, b, a) = (px2 & 0xFF, (px2 >> 8) & 0xFF, (px2 >> 16) & 0xFF, (px2 >> 24) & 0xFF);
        assert!(
            (127..=128).contains(&r) && (127..=128).contains(&g) && (127..=128).contains(&b) && a == 255,
            "GenerateMips mip 2 RGBA = ({r},{g},{b},{a})"
        );
        unmap_fn(ctx, stg, 2);

        // Verify partial-mip SRV (MostDetailedMip = 1): overwrite mip 1 with solid cyan and downsample mip 1 -> mip 2 without touching mip 0.
        let cyan = 0xFFFF_FF00u32;
        let mip1_cyan = [cyan; 4];
        update_sub(ctx, tex, 1, std::ptr::null(), mip1_cyan.as_ptr() as *const c_void, 8, 16);
        let sub_srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: 28,
            ViewDimension: srv_dim::TEXTURE2D,
            u: [1, u32::MAX, 0, 0],
        };
        let mut sub_srv: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_srv_fn(dev, tex, &sub_srv_desc, &mut sub_srv), S_OK);
        gen_mips(ctx, sub_srv);
        copy_res(ctx, stg, tex);
        assert_eq!(map_fn(ctx, stg, 2, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), cyan, "partial-mip GenerateMips must update mip 2 from mip 1");
        unmap_fn(ctx, stg, 2);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), red, "partial-mip GenerateMips must leave mip 0 untouched");
        unmap_fn(ctx, stg, 0);
        com_release(sub_srv);

        // Part 1b: 2D Texture Array (2 slices x 3 mips) GenerateMips
        let arr_td = D3D11_TEXTURE2D_DESC { ArraySize: 2, MipLevels: 3, ..td };
        let arr_stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, MiscFlags: 0, ..arr_td };
        let (mut arr_tex, mut arr_stg, mut arr_srv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &arr_td, std::ptr::null(), &mut arr_tex), S_OK);
        assert_eq!(create_tex2d(dev, &arr_stg_td, std::ptr::null(), &mut arr_stg), S_OK);
        assert_eq!(create_srv_fn(dev, arr_tex, std::ptr::null(), &mut arr_srv), S_OK);
        let s0_px = [green; 16];
        let s1_px = [blue; 16];
        update_sub(ctx, arr_tex, 0, std::ptr::null(), s0_px.as_ptr() as *const c_void, 16, 64);
        update_sub(ctx, arr_tex, 3, std::ptr::null(), s1_px.as_ptr() as *const c_void, 16, 64);
        gen_mips(ctx, arr_srv);
        copy_res(ctx, arr_stg, arr_tex);
        for mip in 0..3u32 {
            assert_eq!(map_fn(ctx, arr_stg, mip, map_type::READ, 0, &mut mapped), S_OK);
            assert_eq!(*(mapped.pData as *const u32), green, "2D array slice 0 mip {mip}");
            unmap_fn(ctx, arr_stg, mip);
            assert_eq!(map_fn(ctx, arr_stg, 3 + mip, map_type::READ, 0, &mut mapped), S_OK);
            assert_eq!(*(mapped.pData as *const u32), blue, "2D array slice 1 mip {mip}");
            unmap_fn(ctx, arr_stg, 3 + mip);
        }
        com_release(arr_srv);
        com_release(arr_stg);
        com_release(arr_tex);

        // Part 2: Cubemap (6 faces x 3 mips) with deferred-context GenerateMips!
        let cube_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 3,
            ArraySize: 6,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::TEXTURECUBE | misc_flag::GENERATE_MIPS,
        };
        let cube_stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            ..cube_td
        };
        let (mut cube, mut cube_stg, mut cube_srv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &cube_td, std::ptr::null(), &mut cube), S_OK);
        assert_eq!(create_tex2d(dev, &cube_stg_td, std::ptr::null(), &mut cube_stg), S_OK);
        assert_eq!(create_srv_fn(dev, cube, std::ptr::null(), &mut cube_srv), S_OK);

        let face_colors: [([f32; 4], u32); 6] = [
            ([1.0, 0.0, 0.0, 1.0], 0xFF00_00FF),
            ([0.0, 1.0, 0.0, 1.0], 0xFF00_FF00),
            ([0.0, 0.0, 1.0, 1.0], 0xFFFF_0000),
            ([1.0, 1.0, 0.0, 1.0], 0xFF00_FFFF),
            ([0.0, 1.0, 1.0, 1.0], 0xFFFF_FF00),
            ([1.0, 0.0, 1.0, 1.0], 0xFFFF_00FF),
        ];
        for (face, &(col, _)) in face_colors.iter().enumerate() {
            let rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: 28,
                ViewDimension: rtv_dim::TEXTURE2DARRAY,
                u: [0, face as u32, 1],
            };
            let mut frtv: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_rtv_fn(dev, cube, &rtv_desc, &mut frtv), S_OK);
            clear_rtv(ctx, frtv, &col);
            com_release(frtv);
        }

        // Record GenerateMips on a deferred context and replay on immediate context.
        let mut def_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_def(dev, 0, &mut def_ctx), S_OK);
        let def_gen_mips: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(def_ctx, 54));
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(def_ctx, 114));
        def_gen_mips(def_ctx, cube_srv);
        let mut cl: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(def_ctx, FALSE, &mut cl), S_OK);
        exec_cl(ctx, cl, FALSE);
        copy_res(ctx, cube_stg, cube);

        for (face, &(_, expected)) in face_colors.iter().enumerate() {
            for mip in 0..3u32 {
                let sub = face as u32 * 3 + mip;
                assert_eq!(map_fn(ctx, cube_stg, sub, map_type::READ, 0, &mut mapped), S_OK);
                let got = *(mapped.pData as *const u32);
                assert_eq!(got, expected, "cubemap face {face} mip {mip}");
                unmap_fn(ctx, cube_stg, sub);
            }
        }

        com_release(cl);
        com_release(def_ctx);
        com_release(cube_srv);
        com_release(cube_stg);
        com_release(cube);
        com_release(srv);
        com_release(stg);
        com_release(tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn draw_instanced_indirect_and_draw_indexed_instanced_indirect_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let vs_dxbc = sm5_vs_passthrough();
    let ps_dxbc = sm5_ps_cb0_color();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 19));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let draw_idx_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 39));
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 40));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(ctx, 58));

        // Vertices 0..3 are degenerate; vertices 3..6 form a fullscreen triangle (tests StartVertex=3 & BaseVertex=2).
        let verts: [[f32; 4]; 6] = [
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0, 3.0, 0.0, 1.0],
            [3.0, -1.0, 0.0, 1.0],
        ];
        let indices: [u16; 6] = [0, 0, 0, 1, 2, 3]; // start_index=3, base_vertex=2 -> verts 3,4,5
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of_val(&verts) as u32,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::VERTEX_BUFFER,
            ..Default::default()
        };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: vb_desc.ByteWidth, SysMemSlicePitch: vb_desc.ByteWidth };
        let ib_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of_val(&indices) as u32,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::INDEX_BUFFER,
            ..Default::default()
        };
        let ib_init = D3D11_SUBRESOURCE_DATA { pSysMem: indices.as_ptr() as *const c_void, SysMemPitch: ib_desc.ByteWidth, SysMemSlicePitch: ib_desc.ByteWidth };
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            ..Default::default()
        };
        let args_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            BindFlags: 0,
            MiscFlags: misc_flag::DRAWINDIRECT_ARGS,
            ..Default::default()
        };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };

        let (mut vb, mut ib, mut cb, mut args_buf) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut rt, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut ps, mut il, mut rs) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &ib_desc, &ib_init, &mut ib), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, std::ptr::null(), &mut cb), S_OK);
        assert_eq!(create_buf(dev, &args_desc, std::ptr::null(), &mut args_buf), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        // Populate indirect buffer:
        // offset 16: DrawInstancedIndirect args [3, 1, 3, 0]
        // offset 32: DrawIndexedInstancedIndirect args [3, 1, 3, 2, 0]
        let raw_args: [u32; 16] = [
            0, 0, 0, 0,
            3, 1, 3, 0,
            3, 1, 3, 2, 0, 0, 0, 0,
        ];
        update_sub(ctx, args_buf, 0, std::ptr::null(), raw_args.as_ptr() as *const c_void, 64, 64);

        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        let stride = 16u32;
        let voff = 0u32;

        // Test 1: immediate DrawInstancedIndirect (offset 16) -> bright green
        let black = [0.0f32; 4];
        let c1 = [0.0f32, 1.0, 0.5, 1.0];
        update_sub(ctx, cb, 0, std::ptr::null(), c1.as_ptr() as *const c_void, 16, 16);
        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);
        draw_ind(ctx, args_buf, 16);

        copy_res(ctx, stg, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px1 = *(mapped.pData as *const u32);
        let (r, g, b, a) = (px1 & 0xFF, (px1 >> 8) & 0xFF, (px1 >> 16) & 0xFF, (px1 >> 24) & 0xFF);
        assert_eq!((r, g, a), (0, 255, 255), "DrawInstancedIndirect RGBA=({r},{g},{b},{a})");
        assert!((127..=128).contains(&b), "DrawInstancedIndirect B={b}");
        unmap_fn(ctx, stg, 0);

        // Test 2: deferred DrawIndexedInstancedIndirect (offset 32, R16_UINT IB) -> magenta-ish
        let c2 = [1.0f32, 0.0, 1.0, 1.0];
        update_sub(ctx, cb, 0, std::ptr::null(), c2.as_ptr() as *const c_void, 16, 16);
        let mut def_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_def(dev, 0, &mut def_ctx), S_OK);
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(def_ctx, 114));
        clear_rtv(def_ctx, rtv, &black);
        om_set_rts(def_ctx, 1, &rtv, std::ptr::null_mut());
        rs_set_vp(def_ctx, 1, &vp);
        rs_set_st(def_ctx, rs);
        ia_set_il(def_ctx, il);
        ia_set_vbs(def_ctx, 0, 1, &vb, &stride, &voff);
        ia_set_ib(def_ctx, ib, 57, 0); // DXGI_FORMAT_R16_UINT
        ia_set_topo(def_ctx, topology::TRIANGLELIST);
        vs_set(def_ctx, vs, std::ptr::null(), 0);
        ps_set(def_ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(def_ctx, 0, 1, &cb);
        draw_idx_ind(def_ctx, args_buf, 32);
        let mut cl: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(def_ctx, FALSE, &mut cl), S_OK);
        exec_cl(ctx, cl, FALSE);

        copy_res(ctx, stg, rt);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px2 = *(mapped.pData as *const u32);
        assert_eq!(px2, 0xFFFF_00FF, "DrawIndexedInstancedIndirect must render magenta");
        unmap_fn(ctx, stg, 0);

        com_release(cl);
        com_release(def_ctx);
        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(vs);
        com_release(rtv);
        com_release(stg);
        com_release(rt);
        com_release(args_buf);
        com_release(cb);
        com_release(ib);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn dispatch_indirect_immediate_and_deferred_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let cs_dxbc = sm5_cs_write_cb0_tg4();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_uav_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 8));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let dispatch_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 42));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_uav_u: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [u32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 51));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(ctx, 58));
        let cs_set_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 69));
        let cs_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 71));

        let mut cs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_cs(dev, cs_dxbc.as_ptr() as *const c_void, cs_dxbc.len(), std::ptr::null_mut(), &mut cs), S_OK);

        let cb_vals: [f32; 4] = [1.5, 2.5, 3.5, 4.5];
        let cb_init = D3D11_SUBRESOURCE_DATA { pSysMem: cb_vals.as_ptr() as *const c_void, SysMemPitch: 16, SysMemSlicePitch: 16 };
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
        let out_desc = D3D11_BUFFER_DESC { ByteWidth: 16 * 16, Usage: usage::DEFAULT, BindFlags: bind_flag::UNORDERED_ACCESS, ..Default::default() };
        let rb_desc = D3D11_BUFFER_DESC { ByteWidth: 16 * 16, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() };
        // Indirect args at offset 16: (3, 1, 1) -> 3*4 = 12 elements written out of 16.
        let args_words: [u32; 8] = [0, 0, 0, 0, 3, 1, 1, 0];
        let args_init = D3D11_SUBRESOURCE_DATA { pSysMem: args_words.as_ptr() as *const c_void, SysMemPitch: 32, SysMemSlicePitch: 32 };
        let args_desc = D3D11_BUFFER_DESC { ByteWidth: 32, Usage: usage::DEFAULT, MiscFlags: misc_flag::DRAWINDIRECT_ARGS, ..Default::default() };

        let (mut cb, mut out_buf, mut rb_buf, mut args_buf, mut uav) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        assert_eq!(create_buf(dev, &out_desc, std::ptr::null(), &mut out_buf), S_OK);
        assert_eq!(create_buf(dev, &rb_desc, std::ptr::null(), &mut rb_buf), S_OK);
        assert_eq!(create_buf(dev, &args_desc, &args_init, &mut args_buf), S_OK);

        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: 2, ViewDimension: uav_dim::BUFFER, u: [0, 16, 0] };
        assert_eq!(create_uav_fn(dev, out_buf, &uav_desc, &mut uav), S_OK);

        let zeros = [0u32; 4];
        clear_uav_u(ctx, uav, &zeros);
        cs_set_shader(ctx, cs, std::ptr::null(), 0);
        cs_set_cbs(ctx, 0, 1, &cb);
        cs_set_uavs(ctx, 0, 1, &uav, std::ptr::null());
        dispatch_ind(ctx, args_buf, 16);

        copy_res(ctx, rb_buf, out_buf);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, rb_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let got = std::slice::from_raw_parts(mapped.pData as *const [f32; 4], 16);
        for i in 0..12 {
            assert_eq!(got[i], cb_vals, "DispatchIndirect active elem {i}");
        }
        for i in 12..16 {
            assert_eq!(got[i], [0.0; 4], "DispatchIndirect untouched tail elem {i}");
        }
        unmap_fn(ctx, rb_buf, 0);

        // Also verify DispatchIndirect recorded & replayed from a deferred context.
        clear_uav_u(ctx, uav, &zeros);
        let mut def_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_def(dev, 0, &mut def_ctx), S_OK);
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(def_ctx, 114));
        cs_set_shader(def_ctx, cs, std::ptr::null(), 0);
        cs_set_cbs(def_ctx, 0, 1, &cb);
        cs_set_uavs(def_ctx, 0, 1, &uav, std::ptr::null());
        dispatch_ind(def_ctx, args_buf, 16);
        let mut cl: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(def_ctx, FALSE, &mut cl), S_OK);
        exec_cl(ctx, cl, FALSE);

        copy_res(ctx, rb_buf, out_buf);
        assert_eq!(map_fn(ctx, rb_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let got2 = std::slice::from_raw_parts(mapped.pData as *const [f32; 4], 16);
        assert_eq!(got2[0], cb_vals);
        assert_eq!(got2[11], cb_vals);
        assert_eq!(got2[12], [0.0; 4]);
        unmap_fn(ctx, rb_buf, 0);

        com_release(cl);
        com_release(def_ctx);
        com_release(uav);
        com_release(args_buf);
        com_release(rb_buf);
        com_release(out_buf);
        com_release(cb);
        com_release(cs);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn copy_structure_count_and_gpu_uav_counter_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let cs_dxbc = sm5_cs_uav_increment_counter();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_uav_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 8));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let om_set_rts_uavs: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void, u32, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 34));
        let dispatch_fn: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 41));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let copy_struct_cnt: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 49));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(ctx, 58));
        let cs_set_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 69));

        let mut cs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_cs(dev, cs_dxbc.as_ptr() as *const c_void, cs_dxbc.len(), std::ptr::null_mut(), &mut cs), S_OK);

        let struct_desc = D3D11_BUFFER_DESC {
            ByteWidth: 32 * 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::UNORDERED_ACCESS,
            MiscFlags: misc_flag::BUFFER_STRUCTURED,
            StructureByteStride: 16,
            ..Default::default()
        };
        let struct_rb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 32 * 16,
            Usage: usage::STAGING,
            CPUAccessFlags: cpu_access::READ,
            ..Default::default()
        };
        let dst_desc = D3D11_BUFFER_DESC {
            ByteWidth: 32,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            ..Default::default()
        };
        let dst_rb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 32,
            Usage: usage::STAGING,
            CPUAccessFlags: cpu_access::READ,
            ..Default::default()
        };

        let (mut sbuf, mut sbuf_rb, mut dst, mut dst_rb, mut uav) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &struct_desc, std::ptr::null(), &mut sbuf), S_OK);
        assert_eq!(create_buf(dev, &struct_rb_desc, std::ptr::null(), &mut sbuf_rb), S_OK);
        assert_eq!(create_buf(dev, &dst_desc, std::ptr::null(), &mut dst), S_OK);
        assert_eq!(create_buf(dev, &dst_rb_desc, std::ptr::null(), &mut dst_rb), S_OK);

        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: 0,
            ViewDimension: uav_dim::BUFFER,
            u: [0, 32, uav_flag::COUNTER],
        };
        assert_eq!(create_uav_fn(dev, sbuf, &uav_desc, &mut uav), S_OK);

        // 1. Set initial count = 7 via CSSetUnorderedAccessViews, copy to offset 4.
        let init7 = 7u32;
        cs_set_uavs(ctx, 0, 1, &uav, &init7);
        copy_struct_cnt(ctx, dst, 4, uav);

        // 2. Keep sentinel (0xFFFFFFFF) must preserve 7 -> copy to offset 8.
        let keep = D3D11_UAV_COUNTER_KEEP;
        cs_set_uavs(ctx, 0, 1, &uav, &keep);
        copy_struct_cnt(ctx, dst, 8, uav);

        // 3. Dispatch 4-thread compute shader calling IncrementCounter() -> 7 + 4 = 11 -> copy to offset 12.
        cs_set_shader(ctx, cs, std::ptr::null(), 0);
        dispatch_fn(ctx, 1, 1, 1);
        copy_struct_cnt(ctx, dst, 12, uav);

        // 4. Deferred context resets counter to 42 and records CopyStructureCount -> offset 16.
        let mut def_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_def(dev, 0, &mut def_ctx), S_OK);
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(def_ctx, 114));
        let init42 = 42u32;
        cs_set_uavs(def_ctx, 0, 1, &uav, &init42);
        copy_struct_cnt(def_ctx, dst, 16, uav);
        let mut cl: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(def_ctx, FALSE, &mut cl), S_OK);
        exec_cl(ctx, cl, FALSE);

        // 5. OMSetRenderTargetsAndUnorderedAccessViews resets counter to 99 -> copy to offset 20.
        let init99 = 99u32;
        om_set_rts_uavs(ctx, u32::MAX, std::ptr::null(), std::ptr::null_mut(), 0, 1, &uav, &init99);
        copy_struct_cnt(ctx, dst, 20, uav);

        // Readback counter destination buffer & structured payload buffer.
        copy_res(ctx, dst_rb, dst);
        copy_res(ctx, sbuf_rb, sbuf);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, dst_rb, 0, map_type::READ, 0, &mut mapped), S_OK);
        let words = std::slice::from_raw_parts(mapped.pData as *const u32, 8);
        assert_eq!(words[1], 7, "initial count 7 at offset 4");
        assert_eq!(words[2], 7, "0xFFFFFFFF must keep count 7 at offset 8");
        assert_eq!(words[3], 11, "GPU IncrementCounter x4 from 7 -> 11 at offset 12");
        assert_eq!(words[4], 42, "deferred SetUavCounter + CopyStructureCount -> 42 at offset 16");
        assert_eq!(words[5], 99, "OMSetRenderTargetsAndUAVs initial count -> 99 at offset 20");
        unmap_fn(ctx, dst_rb, 0);

        assert_eq!(map_fn(ctx, sbuf_rb, 0, map_type::READ, 0, &mut mapped), S_OK);
        let elems = std::slice::from_raw_parts(mapped.pData as *const [f32; 4], 32);
        for idx in 7..11 {
            assert_eq!(elems[idx], [1.0, 2.0, 3.0, 4.0], "structured elem {idx} written at allocated counter index");
        }
        unmap_fn(ctx, sbuf_rb, 0);

        com_release(cl);
        com_release(def_ctx);
        com_release(uav);
        com_release(dst_rb);
        com_release(dst);
        com_release(sbuf_rb);
        com_release(sbuf);
        com_release(cs);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn cubemap_per_face_rtv_and_srv_sampling_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let vs_dxbc = sm5_vs_passthrough();
    let ps_solid_dxbc = sm5_ps_cb0_color();
    let ps_cube_dxbc = sm5_ps_sample_3d_coord(6); // D3D10_SB_RESOURCE_DIMENSION_TEXTURECUBE = 6
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_srv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_SHADER_RESOURCE_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 7));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_samp: unsafe extern "win64" fn(*mut c_void, *const D3D11_SAMPLER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 23));

        let ps_set_srvs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 8));
        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let ps_set_samps: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 10));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::IMMUTABLE, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };

        let cube_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 6,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::TEXTURECUBE,
        };
        let out_td = D3D11_TEXTURE2D_DESC { ArraySize: 1, MiscFlags: 0, BindFlags: bind_flag::RENDER_TARGET, ..cube_td };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..out_td };

        let (mut vb, mut cb, mut cube, mut out_rt, mut out_stg) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut cube_srv, mut out_rtv, mut samp) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut ps_solid, mut ps_cube, mut il, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());

        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, std::ptr::null(), &mut cb), S_OK);
        assert_eq!(create_tex2d(dev, &cube_td, std::ptr::null(), &mut cube), S_OK);
        assert_eq!(create_tex2d(dev, &out_td, std::ptr::null(), &mut out_rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut out_stg), S_OK);
        assert_eq!(create_srv_fn(dev, cube, std::ptr::null(), &mut cube_srv), S_OK);
        assert_eq!(create_rtv_fn(dev, out_rt, std::ptr::null(), &mut out_rtv), S_OK);

        // Verify default SRV on TEXTURECUBE Texture2D resolves to srv_dim::TEXTURECUBE.
        let srv_get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3D11_SHADER_RESOURCE_VIEW_DESC) =
            std::mem::transmute(vtbl_slot(cube_srv, 8));
        let mut got_sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC::default();
        srv_get_desc(cube_srv, &mut got_sdesc);
        assert_eq!(got_sdesc.ViewDimension, srv_dim::TEXTURECUBE);

        let sdesc = D3D11_SAMPLER_DESC {
            Filter: 0, // MIN_MAG_MIP_POINT
            AddressU: 3, // CLAMP
            AddressV: 3,
            AddressW: 3,
            MaxAnisotropy: 1,
            ComparisonFunc: 1,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        assert_eq!(create_samp(dev, &sdesc, &mut samp), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_solid_dxbc.as_ptr() as *const c_void, ps_solid_dxbc.len(), std::ptr::null_mut(), &mut ps_solid), S_OK);
        assert_eq!(create_ps(dev, ps_cube_dxbc.as_ptr() as *const c_void, ps_cube_dxbc.len(), std::ptr::null_mut(), &mut ps_cube), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1;
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
        let stride = 16u32;
        let voff = 0u32;
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);

        // Render distinct solid colors into all 6 cubemap faces via per-face RTVs.
        let faces: [([f32; 4], [f32; 4], u32); 6] = [
            ([1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 0.0], 0xFF00_00FF),  // +X red
            ([0.0, 1.0, 0.0, 1.0], [-1.0, 0.0, 0.0, 0.0], 0xFF00_FF00), // -X green
            ([0.0, 0.0, 1.0, 1.0], [0.0, 1.0, 0.0, 0.0], 0xFFFF_0000),  // +Y blue
            ([1.0, 1.0, 0.0, 1.0], [0.0, -1.0, 0.0, 0.0], 0xFF00_FFFF), // -Y yellow
            ([0.0, 1.0, 1.0, 1.0], [0.0, 0.0, 1.0, 0.0], 0xFFFF_FF00),  // +Z cyan
            ([1.0, 0.0, 1.0, 1.0], [0.0, 0.0, -1.0, 0.0], 0xFFFF_00FF), // -Z magenta
        ];
        ps_set(ctx, ps_solid, std::ptr::null(), 0);
        for (face, &(col, _, _)) in faces.iter().enumerate() {
            let rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: 28,
                ViewDimension: rtv_dim::TEXTURE2DARRAY,
                u: [0, face as u32, 1],
            };
            let mut frtv: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_rtv_fn(dev, cube, &rtv_desc, &mut frtv), S_OK);
            update_sub(ctx, cb, 0, std::ptr::null(), col.as_ptr() as *const c_void, 16, 16);
            om_set_rts(ctx, 1, &frtv, std::ptr::null_mut());
            draw_fn(ctx, 3, 0);
            com_release(frtv);
        }

        // Now bind cubemap as SRV and sample all 6 directions into out_rt!
        om_set_rts(ctx, 1, &out_rtv, std::ptr::null_mut());
        ps_set(ctx, ps_cube, std::ptr::null(), 0);
        ps_set_srvs(ctx, 0, 1, &cube_srv);
        ps_set_samps(ctx, 0, 1, &samp);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        for (face, &(_, dir, expected)) in faces.iter().enumerate() {
            update_sub(ctx, cb, 0, std::ptr::null(), dir.as_ptr() as *const c_void, 16, 16);
            draw_fn(ctx, 3, 0);
            copy_res(ctx, out_stg, out_rt);
            assert_eq!(map_fn(ctx, out_stg, 0, map_type::READ, 0, &mut mapped), S_OK);
            let got = *(mapped.pData as *const u32);
            assert_eq!(got, expected, "cubemap sampled face {face} (dir={dir:?})");
            unmap_fn(ctx, out_stg, 0);
        }

        com_release(rs);
        com_release(il);
        com_release(ps_cube);
        com_release(ps_solid);
        com_release(vs);
        com_release(samp);
        com_release(out_rtv);
        com_release(cube_srv);
        com_release(out_stg);
        com_release(out_rt);
        com_release(cube);
        com_release(cb);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn texture2d_array_per_slice_rtv_and_srv_sampling_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let vs_dxbc = sm5_vs_passthrough();
    let ps_solid_dxbc = sm5_ps_cb0_color();
    let ps_arr_dxbc = sm5_ps_sample_3d_coord(8); // D3D10_SB_RESOURCE_DIMENSION_TEXTURE2DARRAY = 8
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_srv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_SHADER_RESOURCE_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 7));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_samp: unsafe extern "win64" fn(*mut c_void, *const D3D11_SAMPLER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 23));

        let ps_set_srvs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 8));
        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let ps_set_samps: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 10));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::IMMUTABLE, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };

        let arr_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 4,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            ..Default::default()
        };
        let out_td = D3D11_TEXTURE2D_DESC { ArraySize: 1, BindFlags: bind_flag::RENDER_TARGET, ..arr_td };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..out_td };

        let (mut vb, mut cb, mut arr, mut out_rt, mut out_stg) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut arr_srv, mut out_rtv, mut samp) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut ps_solid, mut ps_arr, mut il, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());

        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, std::ptr::null(), &mut cb), S_OK);
        assert_eq!(create_tex2d(dev, &arr_td, std::ptr::null(), &mut arr), S_OK);
        assert_eq!(create_tex2d(dev, &out_td, std::ptr::null(), &mut out_rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut out_stg), S_OK);
        assert_eq!(create_srv_fn(dev, arr, std::ptr::null(), &mut arr_srv), S_OK);
        assert_eq!(create_rtv_fn(dev, out_rt, std::ptr::null(), &mut out_rtv), S_OK);

        let srv_get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3D11_SHADER_RESOURCE_VIEW_DESC) =
            std::mem::transmute(vtbl_slot(arr_srv, 8));
        let mut got_sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC::default();
        srv_get_desc(arr_srv, &mut got_sdesc);
        assert_eq!(got_sdesc.ViewDimension, srv_dim::TEXTURE2DARRAY);
        assert_eq!(got_sdesc.u[3], 4);

        let sdesc = D3D11_SAMPLER_DESC {
            Filter: 0,
            AddressU: 3,
            AddressV: 3,
            AddressW: 3,
            MaxAnisotropy: 1,
            ComparisonFunc: 1,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        assert_eq!(create_samp(dev, &sdesc, &mut samp), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_solid_dxbc.as_ptr() as *const c_void, ps_solid_dxbc.len(), std::ptr::null_mut(), &mut ps_solid), S_OK);
        assert_eq!(create_ps(dev, ps_arr_dxbc.as_ptr() as *const c_void, ps_arr_dxbc.len(), std::ptr::null_mut(), &mut ps_arr), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1;
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
        let stride = 16u32;
        let voff = 0u32;
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);

        let slices: [([f32; 4], u32); 4] = [
            ([1.0, 0.0, 0.0, 1.0], 0xFF00_00FF),
            ([0.0, 1.0, 0.0, 1.0], 0xFF00_FF00),
            ([0.0, 0.0, 1.0, 1.0], 0xFFFF_0000),
            ([1.0, 1.0, 0.0, 1.0], 0xFF00_FFFF),
        ];
        ps_set(ctx, ps_solid, std::ptr::null(), 0);
        for (s, &(col, _)) in slices.iter().enumerate() {
            let rtv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                Format: 28,
                ViewDimension: rtv_dim::TEXTURE2DARRAY,
                u: [0, s as u32, 1],
            };
            let mut srtv: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_rtv_fn(dev, arr, &rtv_desc, &mut srtv), S_OK);
            update_sub(ctx, cb, 0, std::ptr::null(), col.as_ptr() as *const c_void, 16, 16);
            om_set_rts(ctx, 1, &srtv, std::ptr::null_mut());
            draw_fn(ctx, 3, 0);
            com_release(srtv);
        }

        om_set_rts(ctx, 1, &out_rtv, std::ptr::null_mut());
        ps_set(ctx, ps_arr, std::ptr::null(), 0);
        ps_set_srvs(ctx, 0, 1, &arr_srv);
        ps_set_samps(ctx, 0, 1, &samp);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        for (s, &(_, expected)) in slices.iter().enumerate() {
            let uvw: [f32; 4] = [0.5, 0.5, s as f32, 0.0];
            update_sub(ctx, cb, 0, std::ptr::null(), uvw.as_ptr() as *const c_void, 16, 16);
            draw_fn(ctx, 3, 0);
            copy_res(ctx, out_stg, out_rt);
            assert_eq!(map_fn(ctx, out_stg, 0, map_type::READ, 0, &mut mapped), S_OK);
            let got = *(mapped.pData as *const u32);
            assert_eq!(got, expected, "Texture2DArray sampled slice {s}");
            unmap_fn(ctx, out_stg, 0);
        }

        com_release(rs);
        com_release(il);
        com_release(ps_arr);
        com_release(ps_solid);
        com_release(vs);
        com_release(samp);
        com_release(out_rtv);
        com_release(arr_srv);
        com_release(out_stg);
        com_release(out_rt);
        com_release(arr);
        com_release(cb);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn depth_stencil_less_test_rejects_far_quad_on_metal() {
    depth_draws(false);
}

#[test]
fn read_only_dsv_flags_mask_depth_and_stencil_independently_on_metal() {
    depth_draws(true);
}

fn depth_draws(switch_planes: bool) {
    if !gpu_sm5_ready() {
        return;
    }
    let vs_dxbc = sm5_vs_passthrough();
    let ps_dxbc = sm5_ps_cb0_color();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_dsv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_DEPTH_STENCIL_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 10));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_dss: unsafe extern "win64" fn(*mut c_void, *const D3D11_DEPTH_STENCIL_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 21));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let om_set_dss: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 36));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        // 3 fullscreen quads (2 tris each = 6 verts each) at z = 0.25 (near), z = 0.75 (far), z = 0.10 (nearest).
        let quad = |z: f32| -> [[f32; 4]; 6] {
            [
                [-1.0, -1.0, z, 1.0], [-1.0, 1.0, z, 1.0], [1.0, 1.0, z, 1.0],
                [-1.0, -1.0, z, 1.0], [1.0, 1.0, z, 1.0], [1.0, -1.0, z, 1.0],
            ]
        };
        let mut verts = Vec::<[f32; 4]>::new();
        verts.extend_from_slice(&quad(0.25)); // start_vertex 0: near
        verts.extend_from_slice(&quad(0.75)); // start_vertex 6: far
        verts.extend_from_slice(&quad(0.10)); // start_vertex 12: nearest
        if switch_planes {
            // Culling is disabled. Check both stencil faces in each readback.
            for pair in verts.chunks_exact_mut(6) {
                pair.swap(4, 5);
            }
        }

        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: (verts.len() * 16) as u32,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::VERTEX_BUFFER,
            ..Default::default()
        };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: vb_desc.ByteWidth, SysMemSlicePitch: vb_desc.ByteWidth };
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };

        let rt_td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..rt_td };
        // D32_FLOAT or D32_FLOAT_S8X24_UINT.
        let ds_td = D3D11_TEXTURE2D_DESC { Format: if switch_planes { 20 } else { 40 }, BindFlags: bind_flag::DEPTH_STENCIL, ..rt_td };

        let (mut vb, mut cb, mut rt, mut stg, mut ds_tex) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut rtv, mut dsv, mut dss, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut ps, mut il) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());

        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, std::ptr::null(), &mut cb), S_OK);
        assert_eq!(create_tex2d(dev, &rt_td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_tex2d(dev, &ds_td, std::ptr::null(), &mut ds_tex), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_dsv_fn(dev, ds_tex, std::ptr::null(), &mut dsv), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);

        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);

        let mut dss_desc = D3D11_DEPTH_STENCIL_DESC::default_d3d11();
        dss_desc.DepthEnable = TRUE;
        dss_desc.DepthWriteMask = 1; // ALL
        dss_desc.DepthFunc = 2; // LESS
        if switch_planes {
            dss_desc.StencilEnable = TRUE;
            dss_desc.FrontFace.StencilPassOp = 3; // REPLACE
            dss_desc.BackFace = dss_desc.FrontFace;
        }
        assert_eq!(create_dss(dev, &dss_desc, &mut dss), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1;
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let black = [0.0f32; 4];
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let red = [1.0f32, 0.0, 0.0, 1.0];
        let blue = [0.0f32, 0.0, 1.0, 1.0];

        clear_rtv(ctx, rtv, &black);
        let clear = clear_flag::DEPTH | if switch_planes { clear_flag::STENCIL } else { 0 };
        context::clear_depth_stencil_view(ctx as context::PCtx, dsv, clear, 1.0, 0);
        om_set_rts(ctx, 1, &rtv, dsv);
        om_set_dss(ctx, dss, 0);
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let voff = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);

        // Draw 1: near quad (z = 0.25) in green -> passes (0.25 < 1.0), writes depth 0.25.
        update_sub(ctx, cb, 0, std::ptr::null(), green.as_ptr() as *const c_void, 16, 16);
        draw_fn(ctx, 6, 0);

        // Draw 2: far quad (z = 0.75) in red -> rejected by LESS (0.75 < 0.25 is false).
        update_sub(ctx, cb, 0, std::ptr::null(), red.as_ptr() as *const c_void, 16, 16);
        draw_fn(ctx, 6, 6);

        let check_color = |expected: u32, why: &str| {
            copy_res(ctx, stg, rt);
            let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
            for y in 0..8 {
                let row = m.pData.cast::<u8>().add(y * m.RowPitch as usize).cast::<u32>();
                for x in 0..8 {
                    assert_eq!(std::ptr::read_unaligned(row.add(x)), expected, "{why} at ({x}, {y})");
                }
            }
            unmap_fn(ctx, stg, 0);
        };
        check_color(0xFF00_FF00, "far red quad must fail LESS and preserve green");

        let bind_view = |flags| {
            let desc = D3D11_DEPTH_STENCIL_VIEW_DESC {
                Format: ds_td.Format,
                ViewDimension: dsv_dim::TEXTURE2D,
                Flags: flags,
                u: [0; 3],
            };
            let mut view = std::ptr::null_mut();
            assert_eq!(create_dsv_fn(dev, ds_tex, &desc, &mut view), S_OK);
            om_set_rts(ctx, 1, &rtv, view);
            com_release(view);
        };
        if switch_planes {
            bind_view(1); // Read-only depth. Only stencil may change.
            om_set_dss(ctx, dss, 7);
        }
        // The even nearer quad at z=0.10 passes and turns the target blue.
        update_sub(ctx, cb, 0, std::ptr::null(), blue.as_ptr() as *const c_void, 16, 16);
        draw_fn(ctx, 6, 12);
        if switch_planes {
            // Change only the reference. Even with encoder reuse, LESS
            // must see 0.25 again and allow stencil 42 to replace 7.
            om_set_dss(ctx, dss, 42);
            draw_fn(ctx, 6, 12);
        }
        check_color(0xFFFF_0000, "nearer blue quad must pass LESS");

        if switch_planes {
            // Same state object, opposite view flags. LESS must still see
            // 0.25. Store 0.10 but preserve stencil 42 despite reference 55.
            bind_view(2);
            om_set_dss(ctx, dss, 55);
            update_sub(ctx, cb, 0, std::ptr::null(), red.as_ptr().cast(), 16, 16);
            draw_fn(ctx, 6, 12);
            om_set_rts(ctx, 1, &rtv, dsv);
            update_sub(ctx, cb, 0, std::ptr::null(), green.as_ptr().cast(), 16, 16);
            draw_fn(ctx, 6, 12); // Equal depth now fails LESS.
            check_color(0xFF00_00FF, "only the red z=0.10 draw may write depth");
            dss_desc.DepthEnable = FALSE;
            dss_desc.StencilWriteMask = 0;
            dss_desc.FrontFace.StencilFunc = 3; // EQUAL
            dss_desc.BackFace = dss_desc.FrontFace;
            let mut check = std::ptr::null_mut();
            assert_eq!(create_dss(dev, &dss_desc, &mut check), S_OK);
            om_set_dss(ctx, check, 42);
            draw_fn(ctx, 6, 6);
            check_color(0xFF00_FF00, "stencil must still equal 42");
            com_release(check);
        }

        com_release(rs);
        com_release(dss);
        com_release(il);
        com_release(ps);
        com_release(vs);
        com_release(dsv);
        com_release(rtv);
        com_release(ds_tex);
        com_release(stg);
        com_release(rt);
        com_release(cb);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn mrt_two_render_targets_distinct_colors_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let vs_dxbc = sm5_vs_passthrough();
    let ps_mrt_dxbc = sm5_ps_mrt2_red_blue();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::IMMUTABLE, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };

        let (mut vb, mut rt0, mut rt1, mut stg0, mut stg1) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut rtv0, mut rtv1, mut vs, mut ps, mut il, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt0), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt1), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg0), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg1), S_OK);
        assert_eq!(create_rtv_fn(dev, rt0, std::ptr::null(), &mut rtv0), S_OK);
        assert_eq!(create_rtv_fn(dev, rt1, std::ptr::null(), &mut rtv1), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_mrt_dxbc.as_ptr() as *const c_void, ps_mrt_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1;
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let black = [0.0f32; 4];
        clear_rtv(ctx, rtv0, &black);
        clear_rtv(ctx, rtv1, &black);
        let rtvs = [rtv0, rtv1];
        om_set_rts(ctx, 2, rtvs.as_ptr(), std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let voff = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        draw_fn(ctx, 3, 0);

        copy_res(ctx, stg0, rt0);
        copy_res(ctx, stg1, rt1);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg0, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), 0xFF00_00FF, "MRT target 0 must be exact red");
        unmap_fn(ctx, stg0, 0);
        assert_eq!(map_fn(ctx, stg1, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), 0xFFFF_0000, "MRT target 1 must be exact blue");
        unmap_fn(ctx, stg1, 0);

        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(vs);
        com_release(rtv1);
        com_release(rtv0);
        com_release(stg1);
        com_release(stg0);
        com_release(rt1);
        com_release(rt0);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn gpu_driven_append_uav_copy_structure_count_into_draw_instanced_indirect_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let cs_dxbc = sm5_cs_uav_increment_counter();
    let vs_dxbc = sm5_vs_passthrough();
    let ps_dxbc = sm5_ps_cb0_color();
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_uav_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 8));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 40));
        let dispatch_fn: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 41));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let copy_struct_cnt: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 49));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let cs_set_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 69));

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::IMMUTABLE, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::IMMUTABLE, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
        let cb_init = D3D11_SUBRESOURCE_DATA { pSysMem: green.as_ptr() as *const c_void, SysMemPitch: 16, SysMemSlicePitch: 16 };

        // Indirect args buffer starts with VertexCount=3, InstanceCount=0, StartVertex=0, StartInstance=0.
        let init_args: [u32; 4] = [3, 0, 0, 0];
        let args_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, MiscFlags: misc_flag::DRAWINDIRECT_ARGS, ..Default::default() };
        let args_init = D3D11_SUBRESOURCE_DATA { pSysMem: init_args.as_ptr() as *const c_void, SysMemPitch: 16, SysMemSlicePitch: 16 };

        let append_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16 * 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::UNORDERED_ACCESS,
            MiscFlags: misc_flag::BUFFER_STRUCTURED,
            StructureByteStride: 16,
            ..Default::default()
        };
        let rt_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..rt_td };

        let (mut vb, mut cb, mut args_buf, mut append_buf, mut append_uav) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut rt, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut cs, mut vs, mut ps, mut il, mut rs) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        assert_eq!(create_buf(dev, &args_desc, &args_init, &mut args_buf), S_OK);
        assert_eq!(create_buf(dev, &append_desc, std::ptr::null(), &mut append_buf), S_OK);
        assert_eq!(create_tex2d(dev, &rt_td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);

        // APPEND UAV (default counter == 0)
        let uav_desc = D3D11_UNORDERED_ACCESS_VIEW_DESC {
            Format: 0,
            ViewDimension: uav_dim::BUFFER,
            u: [0, 16, uav_flag::APPEND],
        };
        assert_eq!(create_uav_fn(dev, append_buf, &uav_desc, &mut append_uav), S_OK);
        assert_eq!(create_cs(dev, cs_dxbc.as_ptr() as *const c_void, cs_dxbc.len(), std::ptr::null_mut(), &mut cs), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1;
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        // Step 1: Copy default 0 counter into InstanceCount (offset 4) -> DrawInstancedIndirect must draw 0 instances (stays black!).
        let black = [0.0f32, 0.0, 0.0, 1.0];
        clear_rtv(ctx, rtv, &black);
        copy_struct_cnt(ctx, args_buf, 4, append_uav);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let voff = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &voff);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);
        draw_ind(ctx, args_buf, 0);

        copy_res(ctx, stg, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), 0xFF00_0000, "0-instance indirect draw must leave RT black");
        unmap_fn(ctx, stg, 0);

        // Step 2: Compute shader appends 4 items -> CopyStructureCount writes InstanceCount=4 -> DrawInstancedIndirect renders green!
        let init0 = 0u32;
        cs_set_shader(ctx, cs, std::ptr::null(), 0);
        cs_set_uavs(ctx, 0, 1, &append_uav, &init0);
        dispatch_fn(ctx, 1, 1, 1);
        copy_struct_cnt(ctx, args_buf, 4, append_uav);
        draw_ind(ctx, args_buf, 0);

        copy_res(ctx, stg, rt);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(*(mapped.pData as *const u32), 0xFF00_FF00, "GPU-populated InstanceCount=4 indirect draw must render green");
        unmap_fn(ctx, stg, 0);

        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(vs);
        com_release(cs);
        com_release(rtv);
        com_release(stg);
        com_release(rt);
        com_release(append_uav);
        com_release(append_buf);
        com_release(args_buf);
        com_release(cb);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn dxgi_device3_and_surface2_methods_work_without_vtable_overrun() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let (dev, ctx) = make_test_device();
        let mut dxgi3: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(dev, &IID_IDXGIDevice3, &mut dxgi3), S_OK);
        assert!(!dxgi3.is_null());

        // OfferResources (14), ReclaimResources (15), EnqueueSetEvent (16), Trim (17)
        let offer: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi3, 14));
        let reclaim: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut BOOL) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi3, 15));
        let enqueue_ev: unsafe extern "win64" fn(*mut c_void, HANDLE) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi3, 16));
        let trim: unsafe extern "win64" fn(*mut c_void) =
            std::mem::transmute(vtbl_slot(dxgi3, 17));

        assert_eq!(offer(dxgi3, 0, std::ptr::null(), 1), S_OK);
        let mut discarded: BOOL = TRUE;
        assert_eq!(reclaim(dxgi3, 1, std::ptr::null(), &mut discarded), S_OK);
        assert_eq!(discarded, FALSE);

        let ev = crate::handles::insert(Arc::new(crate::handles::Event::new(true, false, None)));
        assert_eq!(enqueue_ev(dxgi3, ev), S_OK);
        assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 5000), 0);
        crate::handles::close(ev);

        trim(dxgi3);

        // IDXGISurface2::GetResource (slot 13)
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            ..Default::default()
        };
        let mut tex: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        let mut surf2: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(tex, &IID_IDXGISurface2, &mut surf2), S_OK);
        let get_res: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf2, 13));
        let mut parent_tex: *mut c_void = std::ptr::null_mut();
        let mut sub = 99u32;
        assert_eq!(get_res(surf2, &IID_ID3D11Texture2D, &mut parent_tex, &mut sub), S_OK);
        assert_eq!(parent_tex, tex);
        assert_eq!(sub, 0);

        com_release(parent_tex);
        com_release(surf2);
        com_release(tex);
        com_release(dxgi3);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn dxgi_surface_map_write_discard_partial_write_and_gpu_readback_on_metal() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let (dev, ctx) = make_test_device();
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let map_ctx: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_ctx: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 2,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..td
        };
        let (mut tex, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, tex, std::ptr::null(), &mut rtv), S_OK);

        let mut surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(tex, &IID_IDXGISurface, &mut surf), S_OK);
        let surf_map_fn: unsafe extern "win64" fn(*mut c_void, *mut DXGI_MAPPED_RECT, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf, 9));
        let surf_unmap_fn: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf, 10));

        // Invalid MapFlags must honestly fail with E_INVALIDARG.
        let mut rect = DXGI_MAPPED_RECT { Pitch: 0, pBits: std::ptr::null_mut() };
        assert_eq!(surf_map_fn(surf, &mut rect, 0), E_INVALIDARG);
        assert_eq!(surf_map_fn(surf, &mut rect, dxgi_map::READ | dxgi_map::DISCARD), E_INVALIDARG);
        assert_eq!(surf_map_fn(surf, std::ptr::null_mut(), dxgi_map::READ), E_INVALIDARG);

        // 1) IDXGISurface::Map(WRITE | DISCARD) -> write unique 8x8 pattern -> Unmap -> GPU CopyResource readback.
        assert_eq!(surf_map_fn(surf, &mut rect, dxgi_map::WRITE | dxgi_map::DISCARD), S_OK);
        assert!(rect.Pitch >= 32 && !rect.pBits.is_null());

        // Double-Map while active must fail deterministically.
        let mut rect2 = DXGI_MAPPED_RECT { Pitch: 0, pBits: std::ptr::null_mut() };
        assert_eq!(surf_map_fn(surf, &mut rect2, dxgi_map::READ), DXGI_ERROR_WAS_STILL_DRAWING);
        assert!(rect2.pBits.is_null());

        let pixel_at = |x: usize, y: usize| -> u32 { 0xFF00_0000 | ((y as u32) << 12) | ((x as u32) << 4) | 0x05 };
        for y in 0..8usize {
            let row = rect.pBits.add(y * rect.Pitch as usize) as *mut u32;
            for x in 0..8usize {
                std::ptr::write_unaligned(row.add(x), pixel_at(x, y));
            }
        }
        assert_eq!(surf_unmap_fn(surf), S_OK);

        copy_res(ctx, stg, tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_ctx(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        for y in 0..8usize {
            let row = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize) as *const u32;
            for x in 0..8usize {
                let got = std::ptr::read_unaligned(row.add(x));
                assert_eq!(got, pixel_at(x, y), "CopyResource readback mismatch at ({x},{y})");
            }
        }
        unmap_ctx(ctx, stg, 0);

        // 2) IDXGISurface::Map(WRITE) without DISCARD must preserve existing pixels while updating (0, 0).
        assert_eq!(surf_map_fn(surf, &mut rect, dxgi_map::WRITE), S_OK);
        std::ptr::write_unaligned(rect.pBits as *mut u32, 0xDEAD_BEEF);
        assert_eq!(surf_unmap_fn(surf), S_OK);

        assert_eq!(surf_map_fn(surf, &mut rect, dxgi_map::READ), S_OK);
        let p00 = std::ptr::read_unaligned(rect.pBits as *const u32);
        let p57 = std::ptr::read_unaligned((rect.pBits.add(7 * rect.Pitch as usize) as *const u32).add(5));
        assert_eq!(p00, 0xDEAD_BEEF, "partial WRITE must update modified pixel");
        assert_eq!(p57, pixel_at(5, 7), "partial WRITE without DISCARD must preserve untouched pixels");
        assert_eq!(surf_unmap_fn(surf), S_OK);

        // 3) GPU ClearRenderTargetView -> IDXGISurface::Map(READ) sees exact GPU-rendered pixels.
        let cyan = [0.0f32, 1.0, 1.0, 1.0]; // RGBA8 LE = 0xFFFF_FF00
        clear_rtv(ctx, rtv, &cyan);
        assert_eq!(surf_map_fn(surf, &mut rect, dxgi_map::READ), S_OK);
        for y in 0..8usize {
            let row = rect.pBits.add(y * rect.Pitch as usize) as *const u32;
            for x in 0..8usize {
                assert_eq!(
                    std::ptr::read_unaligned(row.add(x)),
                    0xFFFF_FF00,
                    "IDXGISurface::Map(READ) must see GPU-cleared cyan at ({x},{y})"
                );
            }
        }
        assert_eq!(surf_unmap_fn(surf), S_OK);

        // 4) IDXGIResource1::CreateSubresourceSurface for mip 1 (4x4) + Map/Unmap round-trip.
        let mut dxgi_res: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(tex, &IID_IDXGIResource1, &mut dxgi_res), S_OK);
        let create_sub_surf: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_res, 12));
        let mut mip1_surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_sub_surf(dxgi_res, 1, &mut mip1_surf), S_OK);
        let mip1_desc_fn: unsafe extern "win64" fn(*mut c_void, *mut DXGI_SURFACE_DESC) -> HRESULT =
            std::mem::transmute(vtbl_slot(mip1_surf, 8));
        let mut mdesc = DXGI_SURFACE_DESC::default();
        assert_eq!(mip1_desc_fn(mip1_surf, &mut mdesc), S_OK);
        assert_eq!((mdesc.Width, mdesc.Height), (4, 4));
        let mip1_get_res: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(mip1_surf, 13));
        let mut p_res: *mut c_void = std::ptr::null_mut();
        let mut sub_idx = 99u32;
        assert_eq!(mip1_get_res(mip1_surf, &IID_ID3D11Texture2D, &mut p_res, &mut sub_idx), S_OK);
        assert_eq!(sub_idx, 1);
        com_release(p_res);

        assert_eq!(surf_map_fn(mip1_surf, &mut rect, dxgi_map::WRITE | dxgi_map::DISCARD), S_OK);
        std::ptr::write_unaligned(rect.pBits as *mut u32, 0xCAFE_BABE);
        assert_eq!(surf_unmap_fn(mip1_surf), S_OK);
        assert_eq!(surf_map_fn(mip1_surf, &mut rect, dxgi_map::READ), S_OK);
        assert_eq!(std::ptr::read_unaligned(rect.pBits as *const u32), 0xCAFE_BABE);
        assert_eq!(surf_unmap_fn(mip1_surf), S_OK);

        com_release(mip1_surf);
        com_release(dxgi_res);
        com_release(surf);
        com_release(rtv);
        com_release(stg);
        com_release(tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn shared_resource_legacy_nt_named_and_cross_device_coherence_on_metal() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let (dev_a, ctx_a) = make_test_device();
        let (dev_b, ctx_b) = make_test_device();

        let create_buf_a: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_a, 3));
        let create_tex2d_a: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_a, 5));
        let create_rtv_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_a, 9));

        let create_buf_b: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 3));
        let create_tex2d_b: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 5));
        let create_rtv_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 9));
        let open_shared_b: unsafe extern "win64" fn(*mut c_void, HANDLE, *const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 28));
        let open_shared1_b: unsafe extern "win64" fn(*mut c_void, HANDLE, *const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 48));
        let open_shared_name_b: unsafe extern "win64" fn(*mut c_void, LPCWSTR, u32, *const Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 49));

        let clear_rtv_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx_a, 50));
        let clear_rtv_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx_b, 50));
        let copy_res_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx_a, 47));
        let copy_res_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx_b, 47));
        let map_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx_a, 14));
        let unmap_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx_a, 15));
        let map_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx_b, 14));
        let unmap_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx_b, 15));
        let update_sub_a: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx_a, 48));

        let base_td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET | bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..base_td
        };
        let (mut stg_a, mut stg_b) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d_a(dev_a, &stg_td, std::ptr::null(), &mut stg_a), S_OK);
        assert_eq!(create_tex2d_b(dev_b, &stg_td, std::ptr::null(), &mut stg_b), S_OK);

        // --- Part A: Legacy D3D11_RESOURCE_MISC_SHARED ---
        let shared_td = D3D11_TEXTURE2D_DESC { MiscFlags: misc_flag::SHARED, ..base_td };
        let (mut tex_a, mut unshared_a) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d_a(dev_a, &shared_td, std::ptr::null(), &mut tex_a), S_OK);
        assert_eq!(create_tex2d_a(dev_a, &base_td, std::ptr::null(), &mut unshared_a), S_OK);

        let (mut dxgi_a, mut dxgi_unshared) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(com_query(tex_a, &IID_IDXGIResource1, &mut dxgi_a), S_OK);
        assert_eq!(com_query(unshared_a, &IID_IDXGIResource1, &mut dxgi_unshared), S_OK);

        let get_shared_h: unsafe extern "win64" fn(*mut c_void, *mut HANDLE) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_a, 8));
        let get_usage: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_a, 9));
        let create_shared_h: unsafe extern "win64" fn(*mut c_void, *const c_void, u32, LPCWSTR, *mut HANDLE) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_a, 13));

        let mut u = 0u32;
        assert_eq!(get_usage(dxgi_a, &mut u), S_OK);
        assert_ne!(u & 0x80, 0, "DXGI_USAGE_SHARED must be set");

        // Non-shared resource must reject GetSharedHandle honestly.
        let mut bad_h: HANDLE = std::ptr::null_mut();
        assert_eq!(get_shared_h(dxgi_unshared, &mut bad_h), E_INVALIDARG);
        assert!(bad_h.is_null());

        // Legacy-only shared resource rejects CreateSharedHandle (no SHARED_NTHANDLE).
        assert_eq!(
            create_shared_h(dxgi_a, std::ptr::null(), dxgi_shared_resource::READ, std::ptr::null(), &mut bad_h),
            E_INVALIDARG
        );

        let (mut h1, mut h2): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(get_shared_h(dxgi_a, &mut h1), S_OK);
        assert_eq!(get_shared_h(dxgi_a, &mut h2), S_OK);
        assert!(!h1.is_null() && h1 == h2, "GetSharedHandle must return stable non-null handle");

        // Open on dev_b as ID3D11Texture2D, IDXGISurface, and verify mismatched IID returns E_NOINTERFACE.
        let (mut tex_b, mut surf_b, mut wrong_buf) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(open_shared_b(dev_b, h1, &IID_ID3D11Buffer, &mut wrong_buf), E_NOINTERFACE);
        assert!(wrong_buf.is_null());
        assert_eq!(open_shared_b(dev_b, h1, &IID_ID3D11Texture2D, &mut tex_b), S_OK);
        assert_eq!(open_shared_b(dev_b, h1, &IID_IDXGISurface, &mut surf_b), S_OK);
        assert!(!tex_b.is_null() && !surf_b.is_null());

        // Verify tex_b->GetDevice() returns dev_b.
        let get_dev_fn: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(tex_b, 3));
        let mut got_dev: *mut c_void = std::ptr::null_mut();
        get_dev_fn(tex_b, &mut got_dev);
        assert_eq!(got_dev, dev_b, "opened shared resource must report opening device");
        com_release(got_dev);

        // Clear on dev_a -> read back via tex_b (CopyResource) AND surf_b (IDXGISurface::Map(READ)) on dev_b!
        let (mut rtv_a, mut rtv_b) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_rtv_a(dev_a, tex_a, std::ptr::null(), &mut rtv_a), S_OK);
        assert_eq!(create_rtv_b(dev_b, tex_b, std::ptr::null(), &mut rtv_b), S_OK);

        let red = [1.0f32, 0.0, 0.0, 1.0];
        clear_rtv_a(ctx_a, rtv_a, &red);

        copy_res_b(ctx_b, stg_b, tex_b);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_b(ctx_b, stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(std::ptr::read_unaligned(mapped.pData as *const u32), 0xFF00_00FF, "dev_b must see red cleared on dev_a");
        unmap_b(ctx_b, stg_b, 0);

        let surf_map_b: unsafe extern "win64" fn(*mut c_void, *mut DXGI_MAPPED_RECT, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf_b, 9));
        let surf_unmap_b: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(surf_b, 10));
        let mut srect = DXGI_MAPPED_RECT { Pitch: 0, pBits: std::ptr::null_mut() };
        assert_eq!(surf_map_b(surf_b, &mut srect, dxgi_map::READ), S_OK);
        assert_eq!(std::ptr::read_unaligned(srect.pBits as *const u32), 0xFF00_00FF);
        assert_eq!(surf_unmap_b(surf_b), S_OK);

        // Reverse direction: clear blue on dev_b -> read back on dev_a!
        let blue = [0.0f32, 0.0, 1.0, 1.0];
        clear_rtv_b(ctx_b, rtv_b, &blue);
        copy_res_a(ctx_a, stg_a, tex_a);
        assert_eq!(map_a(ctx_a, stg_a, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(std::ptr::read_unaligned(mapped.pData as *const u32), 0xFFFF_0000, "dev_a must see blue cleared on dev_b");
        unmap_a(ctx_a, stg_a, 0);

        // --- Part B: NT shared handle + named lookup (case-insensitive) ---
        let nt_td = D3D11_TEXTURE2D_DESC {
            MiscFlags: misc_flag::SHARED | misc_flag::SHARED_NTHANDLE,
            ..base_td
        };
        let mut nt_a: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d_a(dev_a, &nt_td, std::ptr::null(), &mut nt_a), S_OK);
        let mut dxgi_nt: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(nt_a, &IID_IDXGIResource1, &mut dxgi_nt), S_OK);

        // SHARED_NTHANDLE resource rejects legacy GetSharedHandle.
        assert_eq!(get_shared_h(dxgi_nt, &mut bad_h), E_INVALIDARG);

        let name_w = crate::strings::to_wide_z("Global\\D3D11_Test_SharedTex");
        let name_lower_w = crate::strings::to_wide_z("global\\d3d11_test_sharedtex");
        let mut h_nt: HANDLE = std::ptr::null_mut();
        assert_eq!(
            create_shared_h(
                dxgi_nt,
                std::ptr::null(),
                dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                name_w.as_ptr(),
                &mut h_nt,
            ),
            S_OK
        );
        assert!(!h_nt.is_null());

        // Duplicate live name (case-insensitive) must fail honestly with DXGI_ERROR_NAME_ALREADY_EXISTS.
        assert_eq!(
            create_shared_h(
                dxgi_nt,
                std::ptr::null(),
                dxgi_shared_resource::READ,
                name_lower_w.as_ptr(),
                &mut bad_h,
            ),
            DXGI_ERROR_NAME_ALREADY_EXISTS
        );

        let (mut nt_b1, mut nt_b2) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(open_shared1_b(dev_b, h_nt, &IID_ID3D11Texture2D, &mut nt_b1), S_OK);
        assert_eq!(
            open_shared_name_b(
                dev_b,
                name_lower_w.as_ptr(),
                dxgi_shared_resource::READ | dxgi_shared_resource::WRITE,
                &IID_ID3D11Texture2D,
                &mut nt_b2,
            ),
            S_OK
        );

        // Clear green on dev_a -> visible on both nt_b1 (OpenSharedResource1) and nt_b2 (OpenSharedResourceByName).
        let mut nt_rtv_a: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_rtv_a(dev_a, nt_a, std::ptr::null(), &mut nt_rtv_a), S_OK);
        let green = [0.0f32, 1.0, 0.0, 1.0];
        clear_rtv_a(ctx_a, nt_rtv_a, &green);

        for opened in [nt_b1, nt_b2] {
            copy_res_b(ctx_b, stg_b, opened);
            assert_eq!(map_b(ctx_b, stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
            assert_eq!(std::ptr::read_unaligned(mapped.pData as *const u32), 0xFF00_FF00);
            unmap_b(ctx_b, stg_b, 0);
        }

        // Write via IDXGISurface::Map(WRITE|DISCARD) on nt_b2 -> visible on nt_a!
        let mut nt_surf_b2: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(nt_b2, &IID_IDXGISurface, &mut nt_surf_b2), S_OK);
        assert_eq!(surf_map_b(nt_surf_b2, &mut srect, dxgi_map::WRITE | dxgi_map::DISCARD), S_OK);
        std::ptr::write_unaligned(srect.pBits as *mut u32, 0xFFFF_00FF);
        assert_eq!(surf_unmap_b(nt_surf_b2), S_OK);
        copy_res_a(ctx_a, stg_a, nt_a);
        assert_eq!(map_a(ctx_a, stg_a, 0, map_type::READ, 0, &mut mapped), S_OK);
        assert_eq!(std::ptr::read_unaligned(mapped.pData as *const u32), 0xFFFF_00FF);
        unmap_a(ctx_a, stg_a, 0);

        // Closing the NT handle invalidates subsequent opens by handle and by name.
        assert!(crate::handles::close(h_nt));
        let mut closed_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(open_shared1_b(dev_b, h_nt, &IID_ID3D11Texture2D, &mut closed_out), E_HANDLE);
        assert_eq!(
            open_shared_name_b(dev_b, name_w.as_ptr(), dxgi_shared_resource::READ, &IID_ID3D11Texture2D, &mut closed_out),
            E_HANDLE
        );

        // --- Part C: Shared ID3D11Buffer across devices ---
        let sbuf_desc = D3D11_BUFFER_DESC {
            ByteWidth: 32,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::SHARED,
            StructureByteStride: 4,
        };
        let stg_bdesc = D3D11_BUFFER_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            ..sbuf_desc
        };
        let (mut sbuf_a, mut sbuf_stg_b) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf_a(dev_a, &sbuf_desc, std::ptr::null(), &mut sbuf_a), S_OK);
        assert_eq!(create_buf_b(dev_b, &stg_bdesc, std::ptr::null(), &mut sbuf_stg_b), S_OK);
        let mut dxgi_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(sbuf_a, &IID_IDXGIResource, &mut dxgi_buf), S_OK);
        let mut h_buf: HANDLE = std::ptr::null_mut();
        assert_eq!(get_shared_h(dxgi_buf, &mut h_buf), S_OK);
        let mut sbuf_b: *mut c_void = std::ptr::null_mut();
        assert_eq!(open_shared_b(dev_b, h_buf, &IID_ID3D11Buffer, &mut sbuf_b), S_OK);
        let words: [u32; 8] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80];
        update_sub_a(ctx_a, sbuf_a, 0, std::ptr::null(), words.as_ptr() as *const c_void, 32, 32);
        copy_res_b(ctx_b, sbuf_stg_b, sbuf_b);
        assert_eq!(map_b(ctx_b, sbuf_stg_b, 0, map_type::READ, 0, &mut mapped), S_OK);
        let got_words = std::slice::from_raw_parts(mapped.pData as *const u32, 8);
        assert_eq!(got_words, &words);
        unmap_b(ctx_b, sbuf_stg_b, 0);

        // --- Part D: Honest failure on unknown handles / names / null pointers ---
        let mut dummy: *mut c_void = std::ptr::null_mut();
        let bogus_h = 0x1234_5678usize as HANDLE;
        let missing_w = crate::strings::to_wide_z("Global\\DoesNotExist_SharedTex");
        assert_eq!(open_shared_b(dev_b, std::ptr::null_mut(), &IID_ID3D11Texture2D, &mut dummy), E_INVALIDARG);
        assert_eq!(open_shared_b(dev_b, bogus_h, &IID_ID3D11Texture2D, &mut dummy), E_HANDLE);
        assert_eq!(open_shared1_b(dev_b, std::ptr::null_mut(), &IID_ID3D11Texture2D, &mut dummy), E_INVALIDARG);
        assert_eq!(open_shared1_b(dev_b, bogus_h, &IID_ID3D11Texture2D, &mut dummy), E_HANDLE);
        assert_eq!(open_shared_name_b(dev_b, std::ptr::null(), dxgi_shared_resource::READ, &IID_ID3D11Texture2D, &mut dummy), E_INVALIDARG);
        assert_eq!(open_shared_name_b(dev_b, missing_w.as_ptr(), dxgi_shared_resource::READ, &IID_ID3D11Texture2D, &mut dummy), E_HANDLE);

        com_release(sbuf_b);
        com_release(dxgi_buf);
        com_release(sbuf_stg_b);
        com_release(sbuf_a);
        com_release(nt_surf_b2);
        com_release(nt_rtv_a);
        com_release(nt_b2);
        com_release(nt_b1);
        com_release(dxgi_nt);
        com_release(nt_a);
        com_release(rtv_b);
        com_release(rtv_a);
        com_release(surf_b);
        com_release(tex_b);
        com_release(dxgi_unshared);
        com_release(dxgi_a);
        com_release(unshared_a);
        com_release(tex_a);
        com_release(stg_b);
        com_release(stg_a);
        com_release(ctx_b);
        com_release(dev_b);
        com_release(ctx_a);
        com_release(dev_a);
    }
}

#[test]
fn timestamp_query_pool_supports_256_concurrent_queries_on_metal() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));
        let end_query: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let flush_fn: unsafe extern "win64" fn(*mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 111));

        // Exceed Apple AGX's ~32 MTL4CounterHeap limit by 8x on a single device.
        const N: usize = 256;
        let qd = D3D11_QUERY_DESC { Query: query_kind::TIMESTAMP, MiscFlags: 0 };
        let mut queries = Vec::with_capacity(N);
        for _ in 0..N {
            let mut q: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_query(dev, &qd, &mut q), S_OK);
            assert!(!q.is_null());
            end_query(ctx, q);
            queries.push(q);
        }
        flush_fn(ctx);

        for (i, &q) in queries.iter().enumerate() {
            let mut ts = 0u64;
            assert_eq!(get_data(ctx, q, &mut ts as *mut u64 as *mut c_void, 8, 0), S_OK, "query {i}");
            assert!(ts > 0, "query {i} timestamp must be nonzero");
        }

        // Releasing all queries returns slots to the pool; creating a fresh batch reuses them cleanly.
        for q in queries {
            com_release(q);
        }
        let mut reused: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_query(dev, &qd, &mut reused), S_OK);
        end_query(ctx, reused);
        flush_fn(ctx);
        let mut ts = 0u64;
        assert_eq!(get_data(ctx, reused, &mut ts as *mut u64 as *mut c_void, 8, 0), S_OK);
        assert!(ts > 0);

        com_release(reused);
        com_release(ctx);
        com_release(dev);
    }
}

fn geometry_shaders() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let words = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|v| v.to_le_bytes()).collect() };
    const EMPTY_SIG: [u8; 8] = [0, 0, 0, 0, 8, 0, 0, 0];

    // vs_5_0: dcl_input v0.xyzw; dcl_output_siv o0.xyzw, position; mov o0.xyzw, v0.xyzw; ret
    #[rustfmt::skip]
    let vs_shex = words(&[
        0x0001_0050, 15,
        0x0300_005f, 0x0010_10f2, 0,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0100_003e,
    ]);
    let mut vs_isgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    vs_isgn.extend_from_slice(&[0x0f, 0x0f, 0, 0]);
    vs_isgn.extend_from_slice(b"POSITION\0\0\0\0");
    let mut vs_osgn = words(&[1, 8, 32, 0, 1, 3, 0]);
    vs_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    vs_osgn.extend_from_slice(b"SV_Position\0");
    let vs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &vs_isgn),
        (*b"OSGN", &vs_osgn),
        (*b"SHEX", &vs_shex),
    ]);

    // gs_5_0: point -> trianglestrip (maxvertexcount 3) emitting a fullscreen triangle!
    // dcl_inputprimitive point; dcl_outputtopology trianglestrip; dcl_maxout 3;
    // dcl_output_siv o0.xyzw, position;
    // mov o0, l(-1,-1,0,1); emit;
    // mov o0, l(-1, 3,0,1); emit;
    // mov o0, l( 3,-1,0,1); emit;
    // cut; ret
    #[rustfmt::skip]
    let gs_shex = words(&[
        0x0002_0050, 39,
        0x0100_085d, // dcl_inputprimitive point
        0x0100_285c, // dcl_outputtopology trianglestrip
        0x0200_005e, 3, // dcl_maxout 3
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0xbf80_0000, 0xbf80_0000, 0, 0x3f80_0000,
        0x0100_0013, // emit
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0xbf80_0000, 0x4040_0000, 0, 0x3f80_0000,
        0x0100_0013, // emit
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x4040_0000, 0xbf80_0000, 0, 0x3f80_0000,
        0x0100_0013, // emit
        0x0100_0009, // cut (0x14 is emitThenCut)
        0x0100_003e, // ret
    ]);
    let gs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &vs_osgn),
        (*b"SHEX", &gs_shex),
    ]);

    // ps_5_0: output solid cyan (0.0, 1.0, 1.0, 1.0)
    #[rustfmt::skip]
    let ps_shex = words(&[
        0x0000_0050, 14,
        0x0300_0065, 0x0010_20f2, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x0000_0000, 0x3f80_0000, 0x3f80_0000, 0x3f80_0000,
        0x0100_003e,
    ]);
    let mut ps_osgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    ps_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    ps_osgn.extend_from_slice(b"SV_Target\0\0\0");
    let ps_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &ps_osgn),
        (*b"SHEX", &ps_shex),
    ]);

    (vs_dxbc, gs_dxbc, ps_dxbc)
}

#[test]
fn sm5_geometry_shader_emulation_draw_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let (vs_dxbc, gs_dxbc, ps_dxbc) = geometry_shaders();
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_gs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 13));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let gs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 23));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));

        // Single point vertex; the geometry shader expands it to a fullscreen triangle!
        let pt: [[f32; 4]; 1] = [[0.0, 0.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: pt.as_ptr() as *const c_void, SysMemPitch: 16, SysMemSlicePitch: 16 };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let stg_td = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..td };

        let (mut vb, mut rt, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        let (mut vs, mut gs, mut ps, mut il, mut rs) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_gs(dev, gs_dxbc.as_ptr() as *const c_void, gs_dxbc.len(), std::ptr::null_mut(), &mut gs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        let black = [0.0f32; 4];
        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let offset = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &offset);
        ia_set_topo(ctx, topology::POINTLIST);
        vs_set(ctx, vs, std::ptr::null(), 0);
        gs_set(ctx, gs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        draw_fn(ctx, 1, 0);

        let check = |label: &str, expected: u32| {
            copy_res(ctx, stg, rt);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
            for y in 0..8 {
                for x in 0..8 {
                    let off = y * mapped.RowPitch as usize + x * 4;
                    let px = mapped.pData.cast::<u8>().add(off).cast::<u32>().read_unaligned();
                    assert_eq!(px, expected, "{label} pixel ({x},{y})");
                }
            }
            unmap_fn(ctx, stg, 0);
        };
        const CYAN: u32 = 0xFFFF_FF00;
        check("direct geometry", CYAN);

        if dxil_metal::ShaderPipeline::global().unwrap().policy() == dxil_metal::CompilerPolicy::Native {
            let draw: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(vtbl_slot(ctx, 40));
            let indexed: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
                std::mem::transmute(vtbl_slot(ctx, 39));
            let bind_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) =
                std::mem::transmute(vtbl_slot(ctx, 19));
            let make = |data: &[u32], bind, misc| {
                let size = std::mem::size_of_val(data) as u32;
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: size, Usage: usage::DEFAULT, BindFlags: bind, MiscFlags: misc,
                    ..Default::default()
                };
                let init = D3D11_SUBRESOURCE_DATA {
                    pSysMem: data.as_ptr().cast(), SysMemPitch: size, SysMemSlicePitch: size,
                };
                let mut b = std::ptr::null_mut();
                assert_eq!(create_buf(dev, &desc, &init, &mut b), S_OK);
                b
            };
            // In a D3D11 point list the R16 cut suppresses the GS entirely.
            // The next indexed command selects the real point after that cut.
            let ib = make(&[0x0000_ffff], bind_flag::INDEX_BUFFER, 0);
            let args = make(&[1, 1, 0, 0, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0], 0, misc_flag::DRAWINDIRECT_ARGS);
            clear_rtv(ctx, rtv, &black);
            draw(ctx, args, 0);
            check("indirect geometry", CYAN);
            bind_ib(ctx, ib, 57, 0);
            clear_rtv(ctx, rtv, &black);
            indexed(ctx, args, 16);
            check("indirect restart", 0);
            indexed(ctx, args, 36);
            check("indirect indexed geometry", CYAN);
            com_release(args);
            com_release(ib);
        }

        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(gs);
        com_release(vs);
        com_release(rtv);
        com_release(stg);
        com_release(rt);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn dxgi_device_create_surface_and_gdi_interop_get_dc_on_metal() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                create_device_flag::BGRA_SUPPORT,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        // 1. IDXGIDevice::CreateSurface creates real Metal-backed IDXGISurface2 objects.
        let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(dev, &IID_IDXGIDevice, &mut dxgi_dev), S_OK);
        let create_surf: unsafe extern "win64" fn(
            *mut c_void, *const DXGI_SURFACE_DESC, u32, u32, *const HANDLE, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dxgi_dev, 8));
        let sdesc = DXGI_SURFACE_DESC {
            Width: 8,
            Height: 4,
            Format: 87, // DXGI_FORMAT_B8G8R8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        };
        let mut surfs = [std::ptr::null_mut(); 2];
        assert_eq!(create_surf(dxgi_dev, &sdesc, 0, 0x20, std::ptr::null(), surfs.as_mut_ptr()), E_INVALIDARG);
        assert_eq!(create_surf(dxgi_dev, &sdesc, 2, 0x20 | 0x10, std::ptr::null(), surfs.as_mut_ptr()), S_OK);
        assert!(!surfs[0].is_null() && !surfs[1].is_null());
        let get_desc: unsafe extern "win64" fn(*mut c_void, *mut DXGI_SURFACE_DESC) -> HRESULT =
            std::mem::transmute(vtbl_slot(surfs[0], 8));
        let mut got_sd = DXGI_SURFACE_DESC::default();
        assert_eq!(get_desc(surfs[0], &mut got_sd), S_OK);
        assert_eq!((got_sd.Width, got_sd.Height, got_sd.Format), (8, 4, 87));
        com_release(surfs[0]);
        com_release(surfs[1]);
        com_release(dxgi_dev);

        // 2. IDXGISurface1::GetDC / ReleaseDC with real GDI32 rasterization into a Metal texture.
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let map_fn: unsafe extern "win64" fn(
            *mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));

        // Non-GDI_COMPATIBLE texture rejects GetDC with DXGI_ERROR_INVALID_CALL.
        let non_gdi_td = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 4,
            MipLevels: 1,
            ArraySize: 1,
            Format: 87,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut non_gdi_tex: *mut c_void = std::ptr::null_mut();
        let mut non_gdi_surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev, &non_gdi_td, std::ptr::null(), &mut non_gdi_tex), S_OK);
        assert_eq!(com_query(non_gdi_tex, &IID_IDXGISurface1, &mut non_gdi_surf), S_OK);
        let get_dc: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(non_gdi_surf, 11));
        let rel_dc: unsafe extern "win64" fn(*mut c_void, *const c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(non_gdi_surf, 12));
        let mut hdc: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_dc(non_gdi_surf, TRUE, &mut hdc), DXGI_ERROR_INVALID_CALL);
        assert!(hdc.is_null());
        com_release(non_gdi_surf);
        com_release(non_gdi_tex);

        // GDI_COMPATIBLE BGRA8 texture: draw with GDI SetPixel, ReleaseDC, verify GPU readback!
        let gdi_td = D3D11_TEXTURE2D_DESC {
            MiscFlags: misc_flag::GDI_COMPATIBLE,
            ..non_gdi_td
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            ..non_gdi_td
        };
        let mut gdi_tex: *mut c_void = std::ptr::null_mut();
        let mut stg_tex: *mut c_void = std::ptr::null_mut();
        let mut gdi_surf: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev, &gdi_td, std::ptr::null(), &mut gdi_tex), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg_tex), S_OK);
        assert_eq!(com_query(gdi_tex, &IID_IDXGISurface1, &mut gdi_surf), S_OK);

        // ReleaseDC without GetDC -> DXGI_ERROR_INVALID_CALL.
        assert_eq!(rel_dc(gdi_surf, std::ptr::null()), DXGI_ERROR_INVALID_CALL);

        // Bind gdi_tex as an RTV; successful GetDC must unbind it from the output merger.
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let om_get_rts: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 89));
        let mut gdi_rtv: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_rtv_fn(dev, gdi_tex, std::ptr::null(), &mut gdi_rtv), S_OK);
        om_set_rts(ctx, 1, &gdi_rtv, std::ptr::null_mut());
        let mut bound_rtv: *mut c_void = std::ptr::null_mut();
        om_get_rts(ctx, 1, &mut bound_rtv, std::ptr::null_mut());
        assert_eq!(bound_rtv, gdi_rtv);
        com_release(bound_rtv);

        assert_eq!(get_dc(gdi_surf, TRUE, &mut hdc), S_OK);
        assert!(!hdc.is_null());
        bound_rtv = 0x1 as *mut c_void;
        om_get_rts(ctx, 1, &mut bound_rtv, std::ptr::null_mut());
        assert!(bound_rtv.is_null(), "GetDC must unbind the surface from OM render targets");
        com_release(gdi_rtv);
        // Double GetDC fails while active.
        let mut hdc2: *mut c_void = std::ptr::null_mut();
        assert_eq!(get_dc(gdi_surf, TRUE, &mut hdc2), DXGI_ERROR_INVALID_CALL);

        // Draw pixel (1, 2) = COLORREF(R=0x12, G=0x34, B=0x56) = 0x00563412 via real gdi32::SetPixel!
        crate::misc::gdi32::SetPixel(hdc as usize, 1, 2, 0x0056_3412);
        assert_eq!(rel_dc(gdi_surf, std::ptr::null()), S_OK);

        // Re-acquire with Discard=FALSE and verify pixel (1,2) survived GPU round-trip!
        assert_eq!(get_dc(gdi_surf, FALSE, &mut hdc), S_OK);
        assert_eq!(crate::misc::gdi32::GetPixel(hdc as usize, 1, 2), 0x0056_3412);
        // Also paint pixel (2, 1) with dirty rect upload.
        crate::misc::gdi32::SetPixel(hdc as usize, 2, 1, 0x00AA_BBCC);
        let dirty = crate::user32::RECT::new(2, 1, 3, 2);
        assert_eq!(rel_dc(gdi_surf, &dirty as *const crate::user32::RECT as *const c_void), S_OK);

        copy_res(ctx, stg_tex, gdi_tex);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut mapped), S_OK);
        let base = mapped.pData as *const u8;
        let pitch = mapped.RowPitch as usize;
        // BGRA byte order in B8G8R8A8_UNORM: [B, G, R, A].
        let p12 = std::slice::from_raw_parts(base.add(2 * pitch + 1 * 4), 4);
        assert_eq!(&p12[..3], &[0x56, 0x34, 0x12], "GDI pixel (1,2) must match BGRA in Metal texture");
        let p21 = std::slice::from_raw_parts(base.add(1 * pitch + 2 * 4), 4);
        assert_eq!(&p21[..3], &[0xAA, 0xBB, 0xCC], "GDI dirty-rect pixel (2,1) must match BGRA");
        unmap_fn(ctx, stg_tex, 0);

        com_release(gdi_surf);
        com_release(stg_tex);
        com_release(gdi_tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn d3d11_device_context_state_class_linkage_and_counters() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        // 1. CheckCounter / CreateCounter match Windows when CheckCounterInfo reports 0 counters.
        let check_info: unsafe extern "win64" fn(*mut c_void, *mut D3D11_COUNTER_INFO) =
            std::mem::transmute(vtbl_slot(dev, 31));
        let check_counter_fn: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_COUNTER_DESC, *mut u32, *mut u32, *mut u8, *mut u32, *mut u8, *mut u32, *mut u8, *mut u32,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 32));
        let create_counter_fn: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_COUNTER_DESC, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 26));
        let mut cinfo = D3D11_COUNTER_INFO { LastDeviceDependentCounter: 1, NumSimultaneousCounters: 1, NumDetectableParallelUnits: 1 };
        check_info(dev, &mut cinfo);
        assert_eq!(cinfo.LastDeviceDependentCounter, 0);
        let cdesc = D3D11_COUNTER_DESC { Counter: 0x4000_0000, MiscFlags: 0 };
        let mut ctr: *mut c_void = 1usize as *mut c_void;
        assert_eq!(create_counter_fn(dev, std::ptr::null(), &mut ctr), E_INVALIDARG);
        assert!(ctr.is_null());
        assert_eq!(create_counter_fn(dev, &cdesc, &mut ctr), DXGI_ERROR_UNSUPPORTED);
        assert_eq!(
            check_counter_fn(
                dev, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            ),
            E_INVALIDARG
        );
        assert_eq!(
            check_counter_fn(
                dev, &cdesc, std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            ),
            DXGI_ERROR_UNSUPPORTED
        );

        // 2. ID3D11Device::CreateClassLinkage returns a live ID3D11ClassLinkage (S_FALSE on NULL out).
        let create_cl: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 19));
        let mut cl: *mut c_void = 1usize as *mut c_void;
        assert_eq!(create_cl(dev, &mut cl), S_OK);
        assert!(!cl.is_null());
        com_release(cl);
        assert_eq!(create_cl(dev, std::ptr::null_mut()), S_FALSE);

        // 3. ID3D11Device1::CreateDeviceContextState + ID3D11DeviceContext1::SwapDeviceContextState.
        let create_dcs: unsafe extern "win64" fn(
            *mut c_void, u32, *const u32, u32, u32, *const Guid, *mut u32, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 47));
        let swap_dcs: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 131));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let ia_get_topo: unsafe extern "win64" fn(*mut c_void, *mut u32) =
            std::mem::transmute(vtbl_slot(ctx, 83));

        let fls = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        // D3D10 emulated interfaces must be rejected honestly until ID3D10Device/1 are implemented.
        let mut d3d10_state: *mut c_void = 0x1 as *mut c_void;
        assert_eq!(
            create_dcs(
                dev,
                0,
                fls.as_ptr(),
                2,
                D3D11_SDK_VERSION,
                &crate::dxgi::adapter::IID_ID3D10Device,
                std::ptr::null_mut(),
                &mut d3d10_state,
            ),
            DXGI_ERROR_UNSUPPORTED
        );
        assert!(d3d10_state.is_null());
        d3d10_state = 0x1 as *mut c_void;
        assert_eq!(
            create_dcs(
                dev,
                0,
                fls.as_ptr(),
                2,
                D3D11_SDK_VERSION,
                &IID_ID3D10Device1,
                std::ptr::null_mut(),
                &mut d3d10_state,
            ),
            DXGI_ERROR_UNSUPPORTED
        );
        assert!(d3d10_state.is_null());

        let mut chosen_fl = 0u32;
        let mut state_b: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_dcs(dev, 0, fls.as_ptr(), 2, D3D11_SDK_VERSION, &IID_ID3D11Device1, &mut chosen_fl, &mut state_b),
            S_OK
        );
        assert_eq!(chosen_fl, D3D_FEATURE_LEVEL_11_1);
        assert!(!state_b.is_null());

        // Set TRIANGLELIST on initial state A, swap to fresh state B (topology = UNDEFINED),
        // set LINELIST on state B, swap back to state A -> topology must be TRIANGLELIST!
        ia_set_topo(ctx, topology::TRIANGLELIST);
        let mut state_a: *mut c_void = std::ptr::null_mut();
        swap_dcs(ctx, state_b, &mut state_a);
        assert!(!state_a.is_null());
        let mut topo = 99u32;
        ia_get_topo(ctx, &mut topo);
        assert_eq!(topo, topology::UNDEFINED);
        ia_set_topo(ctx, topology::LINELIST);

        let mut prev_b: *mut c_void = std::ptr::null_mut();
        swap_dcs(ctx, state_a, &mut prev_b);
        assert_eq!(prev_b, state_b);
        ia_get_topo(ctx, &mut topo);
        assert_eq!(topo, topology::TRIANGLELIST);

        // Swap back to B -> must restore LINELIST.
        swap_dcs(ctx, state_b, std::ptr::null_mut());
        ia_get_topo(ctx, &mut topo);
        assert_eq!(topo, topology::LINELIST);

        com_release(prev_b);
        com_release(state_a);
        com_release(state_b);
        com_release(ctx);
        com_release(dev);
    }

    // 4. Pipeline statistics:
    //    - Non-indexed draws accurately count IA/VS/GS/HS (including GS `[instance(N)]`, and
    //      skipping GSInvocations when HS is bound).
    //    - Indexed draws do not fabricate VSInvocations from submitted index counts (vertex cache
    //      reuse makes VSInvocations GPU-dependent), and indexed strips do not guess cut counts.
    {
        let mut s_gs_only = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        super::context::accumulate_draw_pipeline_stats(
            &mut s_gs_only,
            topology::TRIANGLELIST,
            6,
            2,
            false,
            Some(1),
            false,
        );
        assert_eq!(s_gs_only.IAVertices, 12);
        assert_eq!(s_gs_only.IAPrimitives, 4);
        assert_eq!(s_gs_only.VSInvocations, 12);
        assert_eq!(s_gs_only.GSInvocations, 4);
        assert_eq!(s_gs_only.HSInvocations, 0);

        let mut s_gs_instanced = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        super::context::accumulate_draw_pipeline_stats(
            &mut s_gs_instanced,
            topology::TRIANGLELIST,
            6,
            2,
            false,
            Some(4),
            false,
        );
        assert_eq!(s_gs_instanced.IAPrimitives, 4);
        assert_eq!(s_gs_instanced.GSInvocations, 16, "GS `[instance(4)]` must multiply invocations by 4");

        let mut s_tess_gs = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        super::context::accumulate_draw_pipeline_stats(
            &mut s_tess_gs,
            topology::PATCHLIST_3,
            9,
            2,
            false,
            Some(2),
            true,
        );
        assert_eq!(s_tess_gs.IAVertices, 18);
        assert_eq!(s_tess_gs.IAPrimitives, 6);
        assert_eq!(s_tess_gs.VSInvocations, 18);
        assert_eq!(s_tess_gs.HSInvocations, 6);
        assert_eq!(s_tess_gs.GSInvocations, 0, "must not fabricate GSInvocations from IA patch count");

        let mut s_indexed = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        super::context::accumulate_draw_pipeline_stats(
            &mut s_indexed,
            topology::TRIANGLELIST,
            6,
            2,
            true,
            None,
            false,
        );
        assert_eq!(s_indexed.IAVertices, 12);
        assert_eq!(s_indexed.IAPrimitives, 4);
        assert_eq!(s_indexed.VSInvocations, 0, "must not overstate VSInvocations on indexed draws");

        let mut s_indexed_strip = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        super::context::accumulate_draw_pipeline_stats(
            &mut s_indexed_strip,
            topology::TRIANGLESTRIP,
            6,
            1,
            true,
            Some(1),
            false,
        );
        assert_eq!(s_indexed_strip.IAVertices, 0);
        assert_eq!(s_indexed_strip.IAPrimitives, 0);
        assert_eq!(s_indexed_strip.VSInvocations, 0);
        assert_eq!(s_indexed_strip.GSInvocations, 0);
    }
}

fn tessellation_shaders() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let words = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|v| v.to_le_bytes()).collect() };
    const EMPTY_SIG: [u8; 8] = [0, 0, 0, 0, 8, 0, 0, 0];

    // vs_5_0: pass-through POSITION control point (o0 = v0)
    #[rustfmt::skip]
    let vs_shex = words(&[
        0x0001_0050, 14,
        0x0300_005f, 0x0010_10f2, 0,          // dcl_input v0.xyzw
        0x0300_0065, 0x0010_20f2, 0,          // dcl_output o0.xyzw
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0.xyzw, v0.xyzw
        0x0100_003e,                          // ret
    ]);
    let mut pos_isgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    pos_isgn.extend_from_slice(&[0x0f, 0x0f, 0, 0]);
    pos_isgn.extend_from_slice(b"POSITION\0\0\0\0");
    let mut pos_osgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    pos_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    pos_osgn.extend_from_slice(b"POSITION\0\0\0\0");
    let vs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &pos_isgn),
        (*b"OSGN", &pos_osgn),
        (*b"SHEX", &vs_shex),
    ]);

    // hs_5_0: 3-control-point triangle domain pass-through hull shader, tess factor = 2.0
    #[rustfmt::skip]
    let hs_shex = build_shex(0x0003_0050, &[
        0x0100_0071,                          // hs_decls
        0x0100_1893,                          // dcl_input_control_point_count 3
        0x0100_1894,                          // dcl_output_control_point_count 3
        0x0100_1095,                          // dcl_tessellator_domain domain_tri
        0x0100_0896,                          // dcl_tessellator_partitioning partitioning_integer
        0x0100_1897,                          // dcl_tessellator_output_primitive output_triangle_cw
        0x0200_0098, 0x4000_0000,             // dcl_hs_max_tessfactor l(2.0)
        0x0100_0073,                          // hs_fork_phase
        0x0400_0067, 0x0010_2012, 0, 13,      // dcl_output_siv o0.x, finalTriUeq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 1, 13,      // dcl_output_siv o1.x, finalTriVeq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 2, 13,      // dcl_output_siv o2.x, finalTriWeq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 3, 14,      // dcl_output_siv o3.x, finalTriInsideTessFactor
        0x0500_0036, 0x0010_2012, 0, 0x0000_4001, 0x4000_0000, // mov o0.x, l(2.0)
        0x0500_0036, 0x0010_2012, 1, 0x0000_4001, 0x4000_0000, // mov o1.x, l(2.0)
        0x0500_0036, 0x0010_2012, 2, 0x0000_4001, 0x4000_0000, // mov o2.x, l(2.0)
        0x0500_0036, 0x0010_2012, 3, 0x0000_4001, 0x4000_0000, // mov o3.x, l(2.0)
        0x0100_003e,                          // ret
    ]);
    // PCSG with 4 elements: 3x SV_TessFactor (sysval 13) + 1x SV_InsideTessFactor (sysval 14).
    // Header: 8 bytes + 4 * 24 bytes = 104 bytes; string table starts at 104.
    let mut pcsg = words(&[
        4, 8,
        104, 0, 13, 3, 0, 0x0000_0001, // SV_TessFactor[0], reg 0, mask x, rw_mask 0
        104, 1, 13, 3, 1, 0x0000_0001, // SV_TessFactor[1], reg 1, mask x
        104, 2, 13, 3, 2, 0x0000_0001, // SV_TessFactor[2], reg 2, mask x
        120, 0, 14, 3, 3, 0x0000_0001, // SV_InsideTessFactor[0], reg 3, mask x
    ]);
    pcsg.extend_from_slice(b"SV_TessFactor\0\0\0");        // 16 bytes -> offset 104
    pcsg.extend_from_slice(b"SV_InsideTessFactor\0");      // 20 bytes -> offset 120
    let hs_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &pos_isgn),
        (*b"OSGN", &pos_osgn),
        (*b"PCSG", &pcsg),
        (*b"SHEX", &hs_shex),
    ]);

    // ds_5_0: barycentric evaluation o0 = vDomain.x*vicp[0][0] + vDomain.y*vicp[1][0] + vDomain.z*vicp[2][0]
    #[rustfmt::skip]
    let ds_shex = words(&[
        0x0004_0050, 42,
        0x0100_1893,                          // dcl_input_control_point_count 3
        0x0100_1095,                          // dcl_tessellator_domain domain_tri
        0x0200_005f, 0x0001_c072,             // dcl_input vDomain.xyz
        0x0400_005f, 0x0021_90f2, 3, 0,       // dcl_input vicp[3][0].xyzw
        0x0400_0067, 0x0010_20f2, 0, 1,       // dcl_output_siv o0.xyzw, position
        0x0200_0068, 1,                       // dcl_temps 1
        0x0700_0038, 0x0010_00f2, 0, 0x0001_c006, 0x0021_9e46, 0, 0, // mul r0, vDomain.xxxx, vicp[0][0]
        0x0900_0032, 0x0010_00f2, 0, 0x0001_c556, 0x0021_9e46, 1, 0, 0x0010_0e46, 0, // mad r0, vDomain.yyyy, vicp[1][0], r0
        0x0900_0032, 0x0010_20f2, 0, 0x0001_caa6, 0x0021_9e46, 2, 0, 0x0010_0e46, 0, // mad o0, vDomain.zzzz, vicp[2][0], r0
        0x0100_003e,                          // ret
    ]);
    let mut sv_pos_osgn = words(&[1, 8, 32, 0, 1, 3, 0]);
    sv_pos_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    sv_pos_osgn.extend_from_slice(b"SV_Position\0");
    let ds_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &pos_isgn),
        (*b"OSGN", &sv_pos_osgn),
        (*b"PCSG", &pcsg),
        (*b"SHEX", &ds_shex),
    ]);

    // ps_5_0: output solid magenta (1.0, 0.0, 1.0, 1.0)
    #[rustfmt::skip]
    let ps_shex = words(&[
        0x0000_0050, 14,
        0x0300_0065, 0x0010_20f2, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x3f80_0000, 0x0000_0000, 0x3f80_0000, 0x3f80_0000,
        0x0100_003e,
    ]);
    let mut ps_osgn = words(&[1, 8, 32, 0, 0, 3, 0]);
    ps_osgn.extend_from_slice(&[0x0f, 0x00, 0, 0]);
    ps_osgn.extend_from_slice(b"SV_Target\0\0\0");
    let ps_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &ps_osgn),
        (*b"SHEX", &ps_shex),
    ]);

    (vs_dxbc, hs_dxbc, ds_dxbc, ps_dxbc)
}

#[test]
fn sm5_hull_domain_tessellation_draw_and_pipeline_stats_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let (vs_dxbc, hs_dxbc, ds_dxbc, ps_dxbc) = tessellation_shaders();
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_hs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 16));
        let create_ds: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 17));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let hs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 60));
        let ds_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 64));
        let hs_get: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32) =
            std::mem::transmute(vtbl_slot(ctx, 98));
        let ds_get: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32) =
            std::mem::transmute(vtbl_slot(ctx, 102));

        // 3 control points forming a fullscreen triangle patch.
        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0,  3.0, 0.0, 1.0],
            [ 3.0, -1.0, 0.0, 1.0],
        ];
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 48,
            Usage: usage::IMMUTABLE,
            BindFlags: bind_flag::VERTEX_BUFFER,
            ..Default::default()
        };
        let vb_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: verts.as_ptr() as *const c_void,
            SysMemPitch: 48,
            SysMemSlicePitch: 48,
        };
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_td = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..td
        };

        let (mut vb, mut rt, mut stg, mut rtv) = (
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
        );
        let (mut vs, mut hs, mut ds, mut ps, mut il, mut rs, mut q_stats) = (
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_td, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_hs(dev, hs_dxbc.as_ptr() as *const c_void, hs_dxbc.len(), std::ptr::null_mut(), &mut hs), S_OK);
        assert_eq!(create_ds(dev, ds_dxbc.as_ptr() as *const c_void, ds_dxbc.len(), std::ptr::null_mut(), &mut ds), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);
        let qd = D3D11_QUERY_DESC { Query: query_kind::PIPELINE_STATISTICS, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd, &mut q_stats), S_OK);

        let black = [0.0f32; 4];
        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let offset = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &offset);
        ia_set_topo(ctx, topology::PATCHLIST_3);
        vs_set(ctx, vs, std::ptr::null(), 0);
        hs_set(ctx, hs, std::ptr::null(), 0);
        ds_set(ctx, ds, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);

        // Verify HSGetShader and DSGetShader round-trip.
        let mut got_hs: *mut c_void = std::ptr::null_mut();
        let mut got_ds: *mut c_void = std::ptr::null_mut();
        let mut nci = 0u32;
        hs_get(ctx, &mut got_hs, std::ptr::null_mut(), &mut nci);
        ds_get(ctx, &mut got_ds, std::ptr::null_mut(), &mut nci);
        assert_eq!(got_hs, hs);
        assert_eq!(got_ds, ds);
        com_release(got_hs);
        com_release(got_ds);

        begin_q(ctx, q_stats);
        draw_fn(ctx, 3, 0);
        end_q(ctx, q_stats);

        copy_res(ctx, stg, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        // Solid magenta (255, 0, 255, 255) = 0xFFFF_00FF in RGBA8_UNORM.
        let px0 = std::ptr::read_unaligned(mapped.pData as *const u32);
        assert_eq!(px0, 0xFFFF_00FF, "HS+DS tessellated triangle patch must render magenta, got {px0:#010x}");
        unmap_fn(ctx, stg, 0);

        let mut stats = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(
            get_data(
                ctx,
                q_stats,
                &mut stats as *mut D3D11_QUERY_DATA_PIPELINE_STATISTICS as *mut c_void,
                std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32,
                0,
            ),
            S_OK
        );
        assert_eq!(stats.IAVertices, 3);
        assert_eq!(stats.IAPrimitives, 1);
        assert_eq!(stats.VSInvocations, 3);
        assert_eq!(stats.HSInvocations, 1);

        // Regression test: D3D11 DrawInstancedIndirect and DrawIndexedInstancedIndirect with
        // bound Hull + Domain shaders must route through tessellation mesh emulation on Metal 4.
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 40));
        let draw_idx_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 39));
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 19));

        let indices: [u16; 3] = [0, 1, 2];
        let ib_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: indices.as_ptr() as *const c_void,
            SysMemPitch: 6,
            SysMemSlicePitch: 6,
        };
        let ib_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::INDEX_BUFFER,
            ..Default::default()
        };
        // Offset 0: DrawInstancedIndirect args (3 vertices, 1 instance, 0 startVertex, 0 startInstance)
        // Offset 32: DrawIndexedInstancedIndirect args (3 indices, 1 instance, 0 startIndex, 0 baseVertex, 0 startInstance)
        let ind_words: [u32; 16] = [
            3, 1, 0, 0, 0, 0, 0, 0,
            3, 1, 0, 0, 0, 0, 0, 0,
        ];
        let ind_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: ind_words.as_ptr() as *const c_void,
            SysMemPitch: 64,
            SysMemSlicePitch: 64,
        };
        let ind_desc = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            MiscFlags: misc_flag::DRAWINDIRECT_ARGS,
            ..Default::default()
        };
        let (mut ib, mut ind_buf) = (std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &ib_desc, &ib_init, &mut ib), S_OK);
        assert_eq!(create_buf(dev, &ind_desc, &ind_init, &mut ind_buf), S_OK);

        // Non-indexed DrawInstancedIndirect with HS+DS.
        clear_rtv(ctx, rtv, &black);
        draw_ind(ctx, ind_buf, 0);
        copy_res(ctx, stg, rt);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_ind = std::ptr::read_unaligned(mapped.pData as *const u32);
        assert_eq!(px_ind, 0xFFFF_00FF, "HS+DS DrawInstancedIndirect must render magenta, got {px_ind:#010x}");
        unmap_fn(ctx, stg, 0);

        // Indexed DrawIndexedInstancedIndirect with HS+DS.
        clear_rtv(ctx, rtv, &black);
        ia_set_ib(ctx, ib, 57, 0); // DXGI_FORMAT_R16_UINT
        draw_idx_ind(ctx, ind_buf, 32);
        copy_res(ctx, stg, rt);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_idx_ind = std::ptr::read_unaligned(mapped.pData as *const u32);
        assert_eq!(px_idx_ind, 0xFFFF_00FF, "HS+DS DrawIndexedInstancedIndirect must render magenta, got {px_idx_ind:#010x}");
        unmap_fn(ctx, stg, 0);

        com_release(ind_buf);
        com_release(ib);
        com_release(q_stats);
        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(ds);
        com_release(hs);
        com_release(vs);
        com_release(rtv);
        com_release(stg);
        com_release(rt);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }

    // Regression test: GPU predication (`CommandList::set_predication`) must suppress or allow
    // both non-indexed and indexed tessellation draws under EQUAL_ZERO (0) and NOT_EQUAL_ZERO (1).
    {
        use d3d12_metal::layout::PlacedFootprint;
        use d3d12_metal::metal::cmdlist::{CommandAllocator, CommandList, CopyLoc, TargetView};
        use d3d12_metal::metal::pipeline::{GraphicsDesc, GraphicsPipeline};
        use d3d12_metal::metal::queue::{ListType, Queue};
        use d3d12_metal::metal::resource::Resource as MtlResource;
        use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};

        let rs = super::state::build_graphics_root_signature();
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        let gdesc = GraphicsDesc {
            vs: &vs_dxbc,
            ps: Some(&ps_dxbc),
            blend: D3D11_BLEND_DESC::default_d3d11().to_d3d12(),
            sample_mask: u32::MAX,
            raster: d3d12_metal::state::raster_state(&rdesc.to_desc1().to_d3d12()),
            depth_stencil: d3d12_metal::state::depth_stencil_state(
                &D3D11_DEPTH_STENCIL_DESC::default_d3d11().to_d3d12(),
            ),
            input_layout: vec![dxil_metal::InputElement {
                semantic_name: "POSITION".to_string(),
                semantic_index: 0,
                format: 2,
                input_slot: 0,
                aligned_byte_offset: 0,
                input_slot_class: 0,
                instance_data_step_rate: 0,
            }],
            strip_cut: 0,
            topology_type: d3d12_metal::topology::topology_type::PATCH,
            rtv_formats: vec![28],
            dsv_format: 0,
            sample_count: 1,
        };
        let pso = Arc::new(
            GraphicsPipeline::new_with_tessellation(rs.clone(), &gdesc, &hs_dxbc, &ds_dxbc, None, "test_pred_tess")
                .expect("tessellation PSO for predication test"),
        );

        let queue = Queue::new(ListType::Direct, "pred_tess_q").expect("queue");
        let alloc = CommandAllocator::new(ListType::Direct).expect("alloc");
        let mut cl = CommandList::new(ListType::Direct).expect("cl");
        let res_heap = d3d12_metal::metal::descriptor::DescriptorHeap::new(
            d3d12_metal::metal::descriptor::heap_kind::CBV_SRV_UAV,
            16,
            true,
            "pred_tess_res_heap",
        )
        .expect("res_heap");
        let samp_heap = d3d12_metal::metal::descriptor::DescriptorHeap::new(
            d3d12_metal::metal::descriptor::heap_kind::SAMPLER,
            16,
            true,
            "pred_tess_samp_heap",
        )
        .expect("samp_heap");

        let mk_buf = |bytes: &[u8], hp_ty: u32, name: &str| -> MtlResource {
            let rd = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: bytes.len().max(16) as u64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let hp = HeapProperties { Type: hp_ty, ..Default::default() };
            let r = super::resources::new_committed_resource(&rd, &hp, name).expect(name);
            if !bytes.is_empty() {
                unsafe {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.cpu_ptr().unwrap(), bytes.len());
                }
            }
            r
        };

        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0,  3.0, 0.0, 1.0],
            [ 3.0, -1.0, 0.0, 1.0],
        ];
        let vb_bytes = unsafe { std::slice::from_raw_parts(verts.as_ptr() as *const u8, 48) };
        let vb = mk_buf(vb_bytes, heap_type::UPLOAD, "pred_tess_vb");
        let indices: [u32; 3] = [0, 1, 2];
        let ib_bytes = unsafe { std::slice::from_raw_parts(indices.as_ptr() as *const u8, 12) };
        let ib = mk_buf(ib_bytes, heap_type::UPLOAD, "pred_tess_ib");
        let pred_zero = mk_buf(&0u64.to_le_bytes(), heap_type::UPLOAD, "pred_zero");
        let pred_one = mk_buf(&1u64.to_le_bytes(), heap_type::UPLOAD, "pred_one");
        let draw_args: [u32; 4] = [3, 1, 0, 0];
        let draw_args_buf = mk_buf(
            unsafe { std::slice::from_raw_parts(draw_args.as_ptr() as *const u8, 16) },
            heap_type::UPLOAD,
            "pred_tess_ind_draw",
        );
        let draw_idx_args: [u32; 5] = [3, 1, 0, 0, 0];
        let draw_idx_args_buf = mk_buf(
            unsafe { std::slice::from_raw_parts(draw_idx_args.as_ptr() as *const u8, 20) },
            heap_type::UPLOAD,
            "pred_tess_ind_draw_idx",
        );
        let rb = mk_buf(&[0u8; 256 * 8], heap_type::READBACK, "pred_tess_rb");

        let rt_desc = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 28,
            SampleCount: 1,
            Flags: 0x1, // D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
            ..Default::default()
        };
        let rt = super::resources::new_committed_resource(
            &rt_desc,
            &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
            "pred_tess_rt",
        )
        .expect("rt");
        let tv = TargetView::rtv(&rt, None).expect("tv");
        let fp = PlacedFootprint {
            offset: 0,
            format: 28,
            width: 8,
            height: 8,
            depth: 1,
            row_pitch: 256,
            _pad: 0,
        };

        let cases: [(&str, bool, bool, u64, u32, u32); 6] = [
            // (label, indirect, indexed, pred_va, pred_op, expected_pixel)
            ("non-indexed EQUAL_ZERO pred=0 suppresses",          false, false, pred_zero.gpu_va, 0, 0x0000_0000),
            ("non-indexed EQUAL_ZERO pred=1 allows",              false, false, pred_one.gpu_va,  0, 0xFFFF_00FF),
            ("indexed NOT_EQUAL_ZERO pred=1 suppresses",          false, true,  pred_one.gpu_va,  1, 0x0000_0000),
            ("indexed NOT_EQUAL_ZERO pred=0 allows",              false, true,  pred_zero.gpu_va, 1, 0xFFFF_00FF),
            ("indirect non-indexed EQUAL_ZERO pred=0 suppresses", true,  false, pred_zero.gpu_va, 0, 0x0000_0000),
            ("indirect indexed NOT_EQUAL_ZERO pred=0 allows",     true,  true,  pred_zero.gpu_va, 1, 0xFFFF_00FF),
        ];

        for (label, indirect, indexed, pred_va, pred_op, expected) in cases {
            alloc.reset();
            cl.begin(&alloc).expect("begin");
            cl.set_descriptor_heaps(res_heap.gpu_base, samp_heap.gpu_base);
            unsafe { cl.clear_rtv(&tv, [0.0; 4], &[]).expect("clear") };
            cl.set_render_targets(vec![tv], None);
            cl.set_graphics_pipeline(pso.clone());
            cl.gfx_root.set_root_signature(rs.clone()).expect("rs");
            cl.set_viewports_raw(&[(0.0, 0.0, 8.0, 8.0, 0.0, 1.0)]);
            cl.gfx.topology = topology::PATCHLIST_3;
            cl.gfx.vbs[0] = (vb.gpu_va, 48, 16);
            cl.gfx.ib = Some((ib.gpu_va, 12, 42)); // DXGI_FORMAT_R32_UINT
            cl.set_predication(Some((pred_va, pred_op)));
            if indirect {
                let layout = d3d12_metal::metal::indirect::IndirectLayout {
                    stride: if indexed { 20 } else { 16 },
                    work: if indexed {
                        d3d12_metal::metal::indirect::Work::DrawIndexed
                    } else {
                        d3d12_metal::metal::indirect::Work::Draw
                    },
                    work_offset: 0,
                    patches: Vec::new(),
                    vb_offsets: Vec::new(),
                    ib_offset: None,
                };
                let args_va = if indexed { draw_idx_args_buf.gpu_va } else { draw_args_buf.gpu_va };
                cl.execute_indirect(&layout, 1, args_va, None, None).expect("execute_indirect");
            } else if indexed {
                cl.draw_indexed(3, 1, 0, 0, 0).expect("draw_indexed");
            } else {
                cl.draw(3, 1, 0, 0).expect("draw");
            }
            cl.set_predication(None);
            cl.barrier();
            cl.copy_texture_region(CopyLoc::Footprint(&rb, fp), [0, 0, 0], CopyLoc::Subresource(&rt, 0), None)
                .expect("readback copy");
            cl.close().expect("close");
            let v = queue.submit(&[&cl.cb]);
            queue.timeline.wait_cpu(v, u64::MAX);
            let got = unsafe { std::ptr::read_unaligned(rb.cpu_ptr().unwrap() as *const u32) };
            assert_eq!(got, expected, "predicated tessellation case '{label}': got {got:#010x}, expected {expected:#010x}");
        }
    }
}

#[test]
fn metal41_set_resource_min_lod_propagates_to_srv_hardware_view() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
            d3d12_metal::metal::m41::reset_env_cache();
        }
    }
    let _g_master = EnvGuard { key: "PORT_METAL41", prev: std::env::var_os("PORT_METAL41") };
    let _g_sub = EnvGuard {
        key: "PORT_METAL41_VIEW_MIN_LOD",
        prev: std::env::var_os("PORT_METAL41_VIEW_MIN_LOD"),
    };
    std::env::set_var("PORT_METAL41_VIEW_MIN_LOD", "1");
    d3d12_metal::metal::m41::reset_env_cache();

    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void,
            *const D3D11_TEXTURE2D_DESC,
            *const D3D11_SUBRESOURCE_DATA,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let create_srv: unsafe extern "win64" fn(
            *mut c_void,
            *mut c_void,
            *const D3D11_SHADER_RESOURCE_VIEW_DESC,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 7));
        let get_min_lod: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> f32 =
            std::mem::transmute(vtbl_slot(ctx, 56));

        let td = D3D11_TEXTURE2D_DESC {
            Width: 32,
            Height: 32,
            MipLevels: 5,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev, &td, std::ptr::null(), &mut tex), S_OK);
        let mut srv: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_srv(dev, tex, std::ptr::null(), &mut srv), S_OK);

        let srv_ptr = crate::d3d12::com::Obj::<super::resources::D3d11Srv>::from_iface(srv)
            .expect("D3d11Srv");
        let srv_obj = &(*srv_ptr).inner.inner;
        let (_, e0) = srv_obj.entry().expect("initial entry");
        let id0 = u64::from_le_bytes(e0[8..16].try_into().unwrap());
        let lod0 = f32::from_bits(u32::from_le_bytes(e0[16..20].try_into().unwrap()));
        assert_eq!(lod0, 0.0);

        // Update MinLOD via ID3D11DeviceContext::SetResourceMinLOD and verify cache invalidates
        // and updates the descriptor entry's min_lod_clamp + hardware view resource ID.
        context::set_resource_min_lod(ctx as context::PCtx, tex, 2.25);
        assert!((get_min_lod(ctx, tex) - 2.25).abs() < 1e-6);
        let (_, e1) = srv_obj.entry().expect("updated entry");
        let id1 = u64::from_le_bytes(e1[8..16].try_into().unwrap());
        let lod1 = f32::from_bits(u32::from_le_bytes(e1[16..20].try_into().unwrap()));
        assert!((lod1 - 2.25).abs() < 1e-6, "descriptor min_lod_clamp must update to 2.25, got {lod1}");
        if d3d12_metal::metal::device().is_some_and(|d| d.supports_texture_view_min_lod()) {
            assert_ne!(id1, id0, "hardware minLOD view must produce a distinct MTLTexture resource ID");
        }

        com_release(srv);
        com_release(tex);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn df_plain_registration_audit_and_pso_key_compactness() {
    // GraphicsPsoKey must stay compact (single 64-byte cache line, down from 544B).
    assert!(
        std::mem::size_of::<state::GraphicsPsoKey>() <= 64,
        "GraphicsPsoKey bloated to {} bytes",
        std::mem::size_of::<state::GraphicsPsoKey>()
    );

    let plain: std::collections::HashSet<usize> = crate::plain_builtin_fns().iter().copied().collect();

    // Hot Win32 runtime builtins added to DF_PLAIN.
    for (name, addr) in [
        ("FlsGetValue", crate::kernel32::threads::FlsGetValue as *const () as usize),
        ("FlsSetValue", crate::kernel32::threads::FlsSetValue as *const () as usize),
        ("HeapAlloc", crate::kernel32::memory::HeapAlloc as *const () as usize),
        ("HeapFree", crate::kernel32::memory::HeapFree as *const () as usize),
        ("_Mtx_lock", crate::misc::msvcp140::_Mtx_lock as *const () as usize),
        ("InterlockedPopEntrySList", crate::sync::InterlockedPopEntrySList as *const () as usize),
    ] {
        assert!(plain.contains(&addr), "{name} missing from plain_builtin_fns()");
    }

    // Verify D3D11 immediate context vtable slots against DF_PLAIN allow/deny rules.
    let vtbl = <context::D3d11Context as crate::d3d12::com::ComClass>::class().vtbl;
    let slot_addr = |idx: usize| unsafe { *(vtbl.add(idx)) };

    // Strictly callback-free, integer-only <= 8-arg hot context methods MUST be DF_PLAIN.
    for (name, idx) in [
        ("DrawIndexed", 12),
        ("Draw", 13),
        ("Map", 14),
        ("Unmap", 15),
        ("DrawIndexedInstanced", 20),
        ("DrawInstanced", 21),
        ("IASetPrimitiveTopology", 24),
        ("DrawIndexedInstancedIndirect", 39),
        ("DrawInstancedIndirect", 40),
        ("Dispatch", 41),
        ("DispatchIndirect", 42),
        ("RSSetViewports", 44),
        ("RSSetScissorRects", 45),
        ("CopyResource", 47),
        ("UpdateSubresource", 48),
        ("Flush", 111),
        ("UpdateSubresource1", 116),
    ] {
        assert!(
            plain.contains(&slot_addr(idx)),
            "ID3D11DeviceContext::{name} (slot {idx}) missing from plain_builtin_fns()"
        );
    }

    // Float-arg / float-ret / >8-arg AND COM-release/AddRef callback-capable methods MUST
    // stay excluded from DF_PLAIN.
    for (name, idx) in [
        ("VSSetConstantBuffers", 7),
        ("PSSetShaderResources", 8),
        ("PSSetShader", 9),
        ("PSSetSamplers", 10),
        ("VSSetShader", 11),
        ("IASetInputLayout", 17),
        ("IASetVertexBuffers", 18),
        ("IASetIndexBuffer", 19),
        ("OMSetRenderTargets", 33),
        ("OMSetRenderTargetsAndUnorderedAccessViews", 34),
        ("OMSetBlendState", 35),
        ("OMSetDepthStencilState", 36),
        ("RSSetState", 43),
        ("CopySubresourceRegion", 46),
        ("ClearRenderTargetView", 50),
        ("ClearUnorderedAccessViewFloat", 52),
        ("ClearDepthStencilView", 53),
        ("SetResourceMinLOD", 55),
        ("GetResourceMinLOD", 56),
        ("ExecuteCommandList", 58),
        ("ClearState", 110),
        ("FinishCommandList", 114),
        ("CopySubresourceRegion1", 115),
        ("SwapDeviceContextState", 131),
        ("ClearView", 132),
    ] {
        assert!(
            !plain.contains(&slot_addr(idx)),
            "ID3D11DeviceContext::{name} (slot {idx}) must NOT be in plain_builtin_fns()"
        );
    }
}

#[test]
fn hot_path_pso_reuse_dynamic_pool_and_frame_stats_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_blend: unsafe extern "win64" fn(*mut c_void, *const D3D11_BLEND_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 20));
        let create_ds: unsafe extern "win64" fn(*mut c_void, *const D3D11_DEPTH_STENCIL_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 21));
        let create_rast: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));

        let ps_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set_shader: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw: unsafe extern "win64" fn(*mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 24));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let om_set_blend: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4], u32) =
            std::mem::transmute(vtbl_slot(ctx, 35));
        let om_set_ds: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 36));
        let rs_set_state: unsafe extern "win64" fn(*mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vps: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let flush_fn: unsafe extern "win64" fn(*mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 111));

        // 1. Verify PSO key excludes ScissorEnable, BlendFactor, StencilRef, and DS when no DSV is bound.
        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut rt = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev, &rt_desc, std::ptr::null(), &mut rt), S_OK);
        let mut rtv = std::ptr::null_mut();
        assert_eq!(create_rtv(dev, rt, std::ptr::null(), &mut rtv), S_OK);

        let vs_dxbc = sm5_vs_passthrough();
        let ps_dxbc = sm5_ps_cb0_color();
        let mut vs = std::ptr::null_mut();
        let mut ps = std::ptr::null_mut();
        assert_eq!(create_vs(dev, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_dxbc.as_ptr() as *const c_void, ps_dxbc.len(), std::ptr::null_mut(), &mut ps), S_OK);

        let sem = b"POSITION\0";
        let ied = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: sem.as_ptr(),
            SemanticIndex: 0,
            Format: 2, // R32G32B32A32_FLOAT
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        let mut il = std::ptr::null_mut();
        assert_eq!(create_il(dev, &ied, 1, vs_dxbc.as_ptr() as *const c_void, vs_dxbc.len(), &mut il), S_OK);

        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        let vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 48,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut vb = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);

        let mut rast_a_desc = D3D11_RASTERIZER_DESC::default_d3d11();
        rast_a_desc.ScissorEnable = 0;
        let mut rast_b_desc = rast_a_desc;
        rast_b_desc.ScissorEnable = 1;
        let mut rast_a = std::ptr::null_mut();
        let mut rast_b = std::ptr::null_mut();
        assert_eq!(create_rast(dev, &rast_a_desc, &mut rast_a), S_OK);
        assert_eq!(create_rast(dev, &rast_b_desc, &mut rast_b), S_OK);

        let mut ds_a_desc = D3D11_DEPTH_STENCIL_DESC::default_d3d11();
        ds_a_desc.DepthEnable = 1;
        let mut ds_b_desc = ds_a_desc;
        ds_b_desc.DepthEnable = 0;
        let mut ds_a = std::ptr::null_mut();
        let mut ds_b = std::ptr::null_mut();
        assert_eq!(create_ds(dev, &ds_a_desc, &mut ds_a), S_OK);
        assert_eq!(create_ds(dev, &ds_b_desc, &mut ds_b), S_OK);

        let blend_desc = D3D11_BLEND_DESC::default_d3d11();
        let mut blend = std::ptr::null_mut();
        assert_eq!(create_blend(dev, &blend_desc, &mut blend), S_OK);

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DYNAMIC,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            CPUAccessFlags: cpu_access::WRITE,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &cb_desc, std::ptr::null(), &mut cb), S_OK);

        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vps(ctx, 1, &vp);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let offset = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &offset);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        vs_set_shader(ctx, vs, std::ptr::null(), 0);
        ps_set_shader(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);

        let dev_core = (*crate::d3d12::com::Obj::<device::D3d11Device>::from_iface(dev).unwrap()).inner.core.clone();
        let _ = dev_core.take_frame_stats();

        // Issue 256 draws toggling ScissorEnable, BlendFactor, StencilRef, and DS state (no DSV bound)
        // plus Map(WRITE_DISCARD) on the ring-backed dynamic CB every draw.
        for i in 0..256u32 {
            rs_set_state(ctx, if i & 1 == 0 { rast_a } else { rast_b });
            let bf = [0.25 * (i & 3) as f32, 0.5, 0.75, 1.0];
            om_set_blend(ctx, blend, &bf, u32::MAX);
            om_set_ds(ctx, if i & 1 == 0 { ds_a } else { ds_b }, i & 0xFF);
            let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, cb, 0, map_type::WRITE_DISCARD, 0, &mut m), S_OK);
            let color: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
            std::ptr::copy_nonoverlapping(color.as_ptr() as *const u8, m.pData as *mut u8, 16);
            unmap_fn(ctx, cb, 0);
            draw(ctx, 3, 0);
        }
        flush_fn(ctx);
        let stats = dev_core.take_frame_stats();
        assert_eq!(stats.draws, 256);
        assert_eq!(stats.flushes, 1);
        assert_eq!(stats.mid_frame_flushes, 0);
        assert_eq!(stats.mid_frame_stalls, 0);
        assert_eq!(stats.samp_slots, 0, "PS with no samplers must allocate 0 sampler slots");
        assert_eq!(stats.res_slots, 256, "PS with only cb0 must allocate 1 resource slot per draw");
        assert_eq!(
            dev_core.gfx_psos.lock().unwrap().len(),
            1,
            "ScissorEnable, BlendFactor, StencilRef, and DSV-less DepthStencilState must share 1 PSO"
        );
        if dxil_metal::ShaderPipeline::global().unwrap().policy() == dxil_metal::CompilerPolicy::Native {
            use d3d12_metal::metal::pipeline::ComputeBind;
            let cache = dev_core.gfx_psos.lock().unwrap();
            let cached = cache.values().next().unwrap();
            assert_eq!(cached.pso.vs.producer, dxil_metal::ShaderProducer::NativeDxbc);
            assert_eq!(cached.pso.ps.as_ref().unwrap().producer, dxil_metal::ShaderProducer::NativeDxbc);
            // The pixel b0 is at the head of parameter 2. Parameter 0 is
            // also a valid b0 table, but is visible only to the vertex stage.
            assert_eq!(cached.usage.vs.cbv_mask, 0);
            assert_eq!(cached.usage.ps.cbv_mask, 1);
            assert_eq!(cached.pso.vs_access.read_slots, Some(vec![]));
            assert_eq!(
                cached.pso.ps_access.as_ref().unwrap().read_slots,
                Some(vec![ComputeBind::TableEntry { param: 2, byte_offset: 0 }])
            );
        }

        // 2. Verify pooled dynamic buffer (> 64 KiB) Map(WRITE_DISCARD) + CopyResource readback.
        let big_len = 96 * 1024u32;
        let big_dyn_desc = D3D11_BUFFER_DESC {
            ByteWidth: big_len,
            Usage: usage::DYNAMIC,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: cpu_access::WRITE,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let big_stg_desc = D3D11_BUFFER_DESC {
            ByteWidth: big_len,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut big_dyn = std::ptr::null_mut();
        let mut big_stg = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &big_dyn_desc, std::ptr::null(), &mut big_dyn), S_OK);
        assert_eq!(create_buf(dev, &big_stg_desc, std::ptr::null(), &mut big_stg), S_OK);
        for iter in 0..4u32 {
            let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, big_dyn, 0, map_type::WRITE_DISCARD, 0, &mut m), S_OK);
            let words = std::slice::from_raw_parts_mut(m.pData as *mut u32, (big_len / 4) as usize);
            words[0] = 0x1234_0000 | iter;
            words[words.len() - 1] = 0xABCD_0000 | iter;
            unmap_fn(ctx, big_dyn, 0);
            copy_res(ctx, big_stg, big_dyn);
            let mut rb = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, big_stg, 0, map_type::READ, 0, &mut rb), S_OK);
            let got = std::slice::from_raw_parts(rb.pData as *const u32, (big_len / 4) as usize);
            assert_eq!(got[0], 0x1234_0000 | iter);
            assert_eq!(got[got.len() - 1], 0xABCD_0000 | iter);
            unmap_fn(ctx, big_stg, 0);
        }

        if dxil_metal::ShaderPipeline::global().unwrap().policy() == dxil_metal::CompilerPolicy::Native {
            // A known out-of-range register fails at creation. The device
            // remains usable for another program.
            let reason: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(dev, 39));
            let outside = sm5_ps_cb_color(14);
            let mut bad_ps: *mut c_void = std::ptr::dangling_mut();
            for out in [std::ptr::null_mut(), &mut bad_ps as *mut _] {
                assert_eq!(
                    create_ps(dev, outside.as_ptr().cast(), outside.len(), std::ptr::null_mut(), out),
                    E_INVALIDARG
                );
            }
            assert!(bad_ps.is_null());
            // The second PS is valid on its own. It consumes TEXCOORD0,
            // which the installed VS does not write. This can only fail
            // when the draw links the pair. Do not reuse the old pipeline.
            let sig = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 15, 15)]);
            #[rustfmt::skip]
            let body = build_shex(0x50, &[
                0x03001062, 0x001010f2, 0, // dcl_input_ps linear v0
                0x03000065, 0x001020f2, 0,
                0x05000036, 0x001020f2, 0, 0x00101e46, 0,
                0x0100003e,
            ]);
            let unlinked = dxil_metal::dxbc::build_container(&[
                (*b"ISGN", &sig), (*b"OSGN", &osgn_one_rt()), (*b"SHEX", &body),
            ]);
            assert_eq!(create_ps(dev, unlinked.as_ptr().cast(), unlinked.len(), std::ptr::null_mut(), &mut bad_ps), S_OK);
            ps_set_shader(ctx, bad_ps, std::ptr::null(), 0);
            assert_eq!(reason(dev), S_OK);
            draw(ctx, 3, 0);
            flush_fn(ctx);
            assert_eq!(reason(dev), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
            assert_eq!(dev_core.gfx_psos.lock().unwrap().len(), 1);
            com_release(bad_ps);
        }

        com_release(big_stg);
        com_release(big_dyn);
        com_release(cb);
        com_release(vb);
        com_release(il);
        com_release(blend);
        com_release(ds_b);
        com_release(ds_a);
        com_release(rast_b);
        com_release(rast_a);
        com_release(ps);
        com_release(vs);
        com_release(rtv);
        com_release(rt);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn shared_resource_min_lod_invalidates_importing_device_desc_version() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev_a = std::ptr::null_mut();
        let mut ctx_a = std::ptr::null_mut();
        let mut dev_b = std::ptr::null_mut();
        let mut ctx_b = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(std::ptr::null_mut(), driver_type::HARDWARE, std::ptr::null_mut(), 0, std::ptr::null(), 0, D3D11_SDK_VERSION, &mut dev_a, std::ptr::null_mut(), &mut ctx_a),
            S_OK
        );
        assert_eq!(
            D3D11CreateDevice(std::ptr::null_mut(), driver_type::HARDWARE, std::ptr::null_mut(), 0, std::ptr::null(), 0, D3D11_SDK_VERSION, &mut dev_b, std::ptr::null_mut(), &mut ctx_b),
            S_OK
        );

        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_a, 5));
        let open_shared_b: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const crate::d3d12::com::Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev_b, 28));

        let td = D3D11_TEXTURE2D_DESC {
            Width: 16,
            Height: 16,
            MipLevels: 4,
            ArraySize: 1,
            Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::SHARED,
        };
        let mut tex_a = std::ptr::null_mut();
        assert_eq!(create_tex2d(dev_a, &td, std::ptr::null(), &mut tex_a), S_OK);

        let qi_fn: unsafe extern "win64" fn(*mut c_void, *const crate::d3d12::com::Guid, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(tex_a, 0));
        let mut dxgi_res = std::ptr::null_mut();
        assert_eq!(qi_fn(tex_a, &IID_IDXGIResource, &mut dxgi_res), S_OK);
        let get_shared_handle: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dxgi_res, 8));
        let mut handle = std::ptr::null_mut();
        assert_eq!(get_shared_handle(dxgi_res, &mut handle), S_OK);
        assert!(!handle.is_null());

        let mut tex_b = std::ptr::null_mut();
        assert_eq!(open_shared_b(dev_b, handle, &IID_ID3D11Texture2D, &mut tex_b), S_OK);

        let core_a = (*crate::d3d12::com::Obj::<device::D3d11Device>::from_iface(dev_a).unwrap()).inner.core.clone();
        let core_b = (*crate::d3d12::com::Obj::<device::D3d11Device>::from_iface(dev_b).unwrap()).inner.core.clone();
        let va0 = core_a.desc_resource_version();
        let vb0 = core_b.desc_resource_version();

        context::set_resource_min_lod(ctx_b as context::PCtx, tex_b, 1.5);
        assert!(core_a.desc_resource_version() > va0, "owning device A desc_resource_version must bump");
        assert!(core_b.desc_resource_version() > vb0, "importing device B desc_resource_version must bump");

        com_release(tex_b);
        com_release(dxgi_res);
        com_release(tex_a);
        com_release(ctx_b);
        com_release(dev_b);
        com_release(ctx_a);
        com_release(dev_a);
    }
}

#[test]
fn d3d11_device_probe_deferred_ctx_query_predicate_buffer_and_map_conformance() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        // 1. D3D11CreateDevice / D3D11CreateDeviceAndSwapChain capability probe returns S_FALSE.
        let mut fl = 0u32;
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                std::ptr::null_mut(),
                &mut fl,
                std::ptr::null_mut(),
            ),
            S_FALSE
        );
        assert!(fl >= D3D_FEATURE_LEVEL_11_0);

        // Null adapter with D3D_DRIVER_TYPE_UNKNOWN returns E_INVALIDARG.
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::UNKNOWN,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                std::ptr::null_mut(),
                &mut fl,
                std::ptr::null_mut(),
            ),
            E_INVALIDARG
        );

        // D3D11CreateDeviceAndSwapChain ignores non-null pSwapChainDesc when ppSwapChain is NULL.
        let dummy_sc_desc = crate::dxgi::swapchain::SwapChainDesc::default();
        fl = 0;
        assert_eq!(
            D3D11CreateDeviceAndSwapChain(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &dummy_sc_desc as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut fl,
                std::ptr::null_mut(),
            ),
            S_FALSE
        );
        assert!(fl >= D3D_FEATURE_LEVEL_11_0);

        // 2. SINGLETHREADED device rejects CreateDeferredContext with DXGI_ERROR_INVALID_CALL.
        let mut st_dev = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                create_device_flag::SINGLETHREADED,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut st_dev,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            S_OK
        );
        let create_def_st: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(st_dev, 27));
        let mut dctx = 0x1usize as *mut c_void;
        assert_eq!(create_def_st(st_dev, 0, &mut dctx), DXGI_ERROR_INVALID_CALL);
        assert!(dctx.is_null());
        com_release(st_dev);

        // Normal multi-threaded device: CreateDeferredContext rejects flags != 0, returns S_FALSE for null out.
        let mut dev = std::ptr::null_mut();
        let mut ctx = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );
        let create_def: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));
        assert_eq!(create_def(dev, 1, &mut dctx), E_INVALIDARG);
        assert_eq!(create_def(dev, 0, std::ptr::null_mut()), S_FALSE);

        // 3. CreateQuery / CreatePredicate validation and ID3D11Predicate QI conformance.
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));
        let create_pred: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 25));

        let invalid_q = D3D11_QUERY_DESC { Query: 99, MiscFlags: 0 };
        let mut q = std::ptr::null_mut();
        assert_eq!(create_query(dev, &invalid_q, &mut q), E_INVALIDARG);
        assert_eq!(create_query(dev, &invalid_q, std::ptr::null_mut()), E_INVALIDARG);

        // Non-predicate query cannot be created via CreatePredicate and fails QI(IID_ID3D11Predicate).
        let ev_q = D3D11_QUERY_DESC { Query: query_kind::EVENT, MiscFlags: 0 };
        assert_eq!(create_pred(dev, &ev_q, &mut q), E_INVALIDARG);
        assert_eq!(create_query(dev, &ev_q, &mut q), S_OK);
        let mut pred_iface = std::ptr::null_mut();
        assert_eq!(com_query(q, &IID_ID3D11Predicate, &mut pred_iface), E_NOINTERFACE);
        assert!(pred_iface.is_null());
        com_release(q);

        // Stream-specific overflow predicate can be queried for IID_ID3D11Predicate, but rejected by CreatePredicate.
        let s0_pred = D3D11_QUERY_DESC { Query: query_kind::SO_OVERFLOW_PREDICATE_STREAM0, MiscFlags: 0 };
        assert_eq!(create_pred(dev, &s0_pred, &mut q), E_INVALIDARG);
        assert_eq!(create_query(dev, &s0_pred, &mut q), S_OK);
        assert_eq!(com_query(q, &IID_ID3D11Predicate, &mut pred_iface), S_OK);
        assert!(!pred_iface.is_null());
        com_release(pred_iface);
        com_release(q);

        // OCCLUSION_PREDICATE succeeds via both CreatePredicate and QI(IID_ID3D11Predicate).
        let occ_pred = D3D11_QUERY_DESC { Query: query_kind::OCCLUSION_PREDICATE, MiscFlags: 0 };
        assert_eq!(create_pred(dev, &occ_pred, std::ptr::null_mut()), S_FALSE);
        assert_eq!(create_pred(dev, &occ_pred, &mut q), S_OK);
        assert_eq!(com_query(q, &IID_ID3D11Predicate, &mut pred_iface), S_OK);
        com_release(pred_iface);
        com_release(q);

        // 4. CreateBuffer validation + StructureByteStride normalization.
        let create_buf: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));
        let mut buf = std::ptr::null_mut();

        // Constant buffer must have ByteWidth % 16 == 0.
        let bad_cb = D3D11_BUFFER_DESC {
            ByteWidth: 20,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        assert_eq!(create_buf(dev, &bad_cb, std::ptr::null(), &mut buf), E_INVALIDARG);

        // Raw + Structured together is invalid; Structured with non-multiple-of-4 stride is invalid.
        let raw_and_struct = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: misc_flag::BUFFER_ALLOW_RAW_VIEWS | misc_flag::BUFFER_STRUCTURED,
            StructureByteStride: 16,
        };
        assert_eq!(create_buf(dev, &raw_and_struct, std::ptr::null(), &mut buf), E_INVALIDARG);

        let bad_stride = D3D11_BUFFER_DESC {
            MiscFlags: misc_flag::BUFFER_STRUCTURED,
            StructureByteStride: 6,
            ..raw_and_struct
        };
        assert_eq!(create_buf(dev, &bad_stride, std::ptr::null(), &mut buf), E_INVALIDARG);

        // STAGING with non-zero BindFlags, DYNAMIC without WRITE, and IMMUTABLE with CPUAccessFlags -> E_INVALIDARG.
        let bad_staging = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::STAGING,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: cpu_access::READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        assert_eq!(create_buf(dev, &bad_staging, std::ptr::null(), &mut buf), E_INVALIDARG);
        let bad_dyn = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DYNAMIC,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        assert_eq!(create_buf(dev, &bad_dyn, std::ptr::null(), &mut buf), E_INVALIDARG);

        // Non-structured buffer clears StructureByteStride in GetDesc().
        let plain_vb = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 32,
        };
        assert_eq!(create_buf(dev, &plain_vb, std::ptr::null(), &mut buf), S_OK);
        let buf_get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3D11_BUFFER_DESC) =
            std::mem::transmute(vtbl_slot(buf, 10));
        let mut got_bd = D3D11_BUFFER_DESC::default();
        buf_get_desc(buf, &mut got_bd);
        assert_eq!(got_bd.StructureByteStride, 0);

        // 5. ID3D11DeviceContext::Map validation and pData-only zeroing on error.
        let map_fn: unsafe extern "win64" fn(
            *mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 15));

        // Mapping a DEFAULT (non-CPU-accessible) buffer fails, zeroes pData, and preserves RowPitch/DepthPitch.
        let mut mapped = D3D11_MAPPED_SUBRESOURCE {
            pData: 0xDEAD_BEEFusize as *mut c_void,
            RowPitch: 0x1111,
            DepthPitch: 0x2222,
        };
        assert_eq!(map_fn(ctx, buf, 0, map_type::WRITE_DISCARD, 0, &mut mapped), E_INVALIDARG);
        assert!(mapped.pData.is_null());
        assert_eq!(mapped.RowPitch, 0x1111);
        assert_eq!(mapped.DepthPitch, 0x2222);
        com_release(buf);

        // DYNAMIC buffer rejects Map(WRITE) and subresource != 0, accepts WRITE_DISCARD and WRITE_NO_OVERWRITE.
        let dyn_vb = D3D11_BUFFER_DESC {
            ByteWidth: 64,
            Usage: usage::DYNAMIC,
            BindFlags: bind_flag::VERTEX_BUFFER,
            CPUAccessFlags: cpu_access::WRITE,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        assert_eq!(create_buf(dev, &dyn_vb, std::ptr::null(), &mut buf), S_OK);
        mapped.pData = 0xCAFEusize as *mut c_void;
        assert_eq!(map_fn(ctx, buf, 0, map_type::WRITE, 0, &mut mapped), E_INVALIDARG);
        assert!(mapped.pData.is_null());
        mapped.pData = 0xCAFEusize as *mut c_void;
        assert_eq!(map_fn(ctx, buf, 1, map_type::WRITE_DISCARD, 0, &mut mapped), E_INVALIDARG);
        assert!(mapped.pData.is_null());
        assert_eq!(map_fn(ctx, buf, 0, map_type::WRITE_DISCARD, 0, &mut mapped), S_OK);
        assert!(!mapped.pData.is_null());
        unmap_fn(ctx, buf, 0);
        assert_eq!(map_fn(ctx, buf, 0, map_type::WRITE_NO_OVERWRITE, 0, &mut mapped), S_OK);
        assert!(!mapped.pData.is_null());
        unmap_fn(ctx, buf, 0);

        com_release(buf);
        com_release(ctx);
        com_release(dev);
    }
}

/// Build a DXBC `ISGN`/`OSGN` (24B/entry) or `OSG5` (28B/entry) signature chunk.
/// Each tuple is `(stream, name, sem_idx, sys_val, reg, mask, rw_mask)`.
fn build_sig_chunk(is_osg5: bool, entries: &[(u32, &str, u32, u32, u32, u8, u8)]) -> Vec<u8> {
    let elem_sz = if is_osg5 { 28usize } else { 24usize };
    let header_sz = 8 + entries.len() * elem_sz;
    let mut strings = Vec::new();
    let mut name_offs = Vec::with_capacity(entries.len());
    for &(_, name, ..) in entries {
        name_offs.push((header_sz + strings.len()) as u32);
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
    }
    while strings.len() % 4 != 0 {
        strings.push(0);
    }
    let mut out = Vec::with_capacity(header_sz + strings.len());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    for (i, &(stream, _, sem_idx, sys_val, reg, mask, rw_mask)) in entries.iter().enumerate() {
        if is_osg5 {
            out.extend_from_slice(&stream.to_le_bytes());
        }
        out.extend_from_slice(&name_offs[i].to_le_bytes());
        out.extend_from_slice(&sem_idx.to_le_bytes());
        out.extend_from_slice(&sys_val.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes()); // float32 component type
        out.extend_from_slice(&reg.to_le_bytes());
        out.extend_from_slice(&[mask, rw_mask, 0, 0]);
    }
    out.extend_from_slice(&strings);
    out
}

/// Build an SM5 `SHEX` chunk with automatic total-dword length patching.
fn build_shex(stage_ver: u32, body: &[u32]) -> Vec<u8> {
    let mut w = Vec::with_capacity(body.len() + 2);
    w.push(stage_ver);
    w.push((body.len() + 2) as u32);
    w.extend_from_slice(body);
    le_words(&w)
}

/// Build a real SM5 `ps_5_0` shader using `ID3D11ClassLinkage` (`IFCE` + `fcall` + `this[0]`):
/// - ClassType 0: `DiffuseShader` (cb_stride=2, tex=1, samp=1) -> `ft0 = { fb0 }`
///   `fb0`: reads `cb[this[0].x][this[0].y].xyzw` -> `o0.xyzw`
/// - ClassType 1: `SpecularShader` (cb_stride=1, tex=0, samp=0) -> `ft1 = { fb1 }`
///   `fb1`: reads `cb[this[0].x][this[0].y].xyzw * l(2.0, 2.0, 2.0, 1.0)` -> `o0.xyzw`
/// - Pre-instantiated `g_Light` of type `DiffuseShader` at `cb1[3], t2, s1`.
/// - Interface slot 0: `fp0[1][1]` accepting types `[0, 1]` -> tables `[0, 1]`.
fn sm5_ps_dynamic_linkage_ifce() -> Vec<u8> {
    // Operand tokens:
    //   r0.xyzw write: 0x0010_00f2, 0
    //   r0.x write:    0x0010_0012, 0   | r0.y write: 0x0010_0022, 0
    //   r0.x select1:  0x0010_000a, 0   | r0.y select1: 0x0010_001a, 0
    //   this[0].xyzw:  reg_type=0x1d, order=1(imm), swizzle=xyzw -> (1<<20)|(0x1d<<12)|(0xe4<<4)|(1<<2)|2 = 0x0011_de46
    //   cb[r0.x][r0.y].xyzw: reg_type=0x08, order=2, idx0=REL(2<<22), idx1=REL(2<<25), swizzle=xyzw
    //                        -> (2<<25)|(2<<22)|(2<<20)|(8<<12)|(0xe4<<4)|(1<<2)|2 = 0x04a0_8e46
    //   fp0[0]:        reg_type=0x13, order=2(imm,imm), dim=0 -> (2<<20)|(0x13<<12) = 0x0021_3000
    //   fb<N> operand: reg_type=0x11, order=1(imm), dim=0 -> (1<<20)|(0x11<<12) = 0x0011_1000
    #[rustfmt::skip]
    let shex = build_shex(0x0000_0050, &[
        0x0100_086a, // dcl_globalFlags refactoringAllowed
        0x0200_0068, 2, // dcl_temps 2
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0090, 0, // dcl_function_body fb0
        0x0200_0090, 1, // dcl_function_body fb1
        0x0400_0091, 0, 1, 0, // dcl_function_table ft0 = { fb0 }
        0x0400_0091, 1, 1, 1, // dcl_function_table ft1 = { fb1 }
        0x0600_0092, 0, 1, (1u32 << 16) | 2, 0, 1, // dcl_interface fp0[1][1] = { ft0, ft1 }
        // main:
        0x0500_0078, 0, 0x0021_3000, 0, 0, // fcall fp0[0][0]
        0x0100_003e, // ret
        // label fb0 (DiffuseShader: o0 = cb[this.x][this.y]):
        0x0300_002c, 0x0011_1000, 0,
        0x0500_0036, 0x0010_00f2, 0, 0x0011_de46, 0, // mov r0.xyzw, this[0].xyzw
        0x0800_0036, 0x0010_20f2, 0, 0x04a0_8e46, 0x0010_000a, 0, 0x0010_001a, 0, // mov o0.xyzw, cb[r0.x][r0.y].xyzw
        0x0100_003e, // ret
        // label fb1 (SpecularShader: o0 = cb[this.x][this.y] * (2,2,2,1)):
        0x0300_002c, 0x0011_1000, 1,
        0x0500_0036, 0x0010_00f2, 0, 0x0011_de46, 0, // mov r0.xyzw, this[0].xyzw
        0x0800_0036, 0x0010_00f2, 1, 0x04a0_8e46, 0x0010_000a, 0, 0x0010_001a, 0, // mov r1.xyzw, cb[r0.x][r0.y].xyzw
        0x0a00_0038, 0x0010_20f2, 0, 0x0010_0e46, 1, 0x0000_4002, 0x4000_0000, 0x4000_0000, 0x4000_0000, 0x3f80_0000,
        0x0100_003e, // ret
    ]);
    let ifce = sm5::build_ifce_chunk(
        &[
            ("DiffuseShader", 0, 2, 1, 1),
            ("SpecularShader", 1, 1, 0, 0),
        ],
        &[("g_Light", 0, 1, 3, 2, 1)],
        &[(1, &[0, 1], &[0, 1])],
    );
    let osgn = osgn_one_rt();
    dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &EMPTY_SIG),
        (*b"OSGN", &osgn),
        (*b"IFCE", &ifce),
        (*b"SHEX", &shex),
    ])
}

#[test]
fn class_linkage_and_class_instance_full_lifecycle() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_cl: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 19));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_buf: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));

        // Probe with NULL out pointer -> S_FALSE; normal creation -> S_OK.
        assert_eq!(create_cl(dev, std::ptr::null_mut()), S_FALSE);
        let mut linkage: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_cl(dev, &mut linkage), S_OK);
        assert!(!linkage.is_null());

        // QI for ID3D11ClassLinkage and ID3D11DeviceChild succeeds; unrelated IID fails.
        let mut qi_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(com_query(linkage, &IID_ID3D11ClassLinkage, &mut qi_out), S_OK);
        assert_eq!(qi_out, linkage);
        com_release(qi_out);
        assert_eq!(com_query(linkage, &IID_ID3D11DeviceChild, &mut qi_out), S_OK);
        assert_eq!(qi_out, linkage);
        com_release(qi_out);
        assert_eq!(com_query(linkage, &IID_ID3D11ClassInstance, &mut qi_out), E_NOINTERFACE);
        assert!(qi_out.is_null());

        let cl_get_dev: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(linkage, 3));
        let cl_get_pd: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32, *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(linkage, 4));
        let cl_set_pd: unsafe extern "win64" fn(*mut c_void, *const Guid, u32, *const c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(linkage, 5));
        let cl_get_ci: unsafe extern "win64" fn(*mut c_void, *const u8, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(linkage, 7));
        let cl_create_ci: unsafe extern "win64" fn(
            *mut c_void, *const u8, u32, u32, u32, u32, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(linkage, 8));

        let mut got_dev: *mut c_void = std::ptr::null_mut();
        cl_get_dev(linkage, &mut got_dev);
        assert_eq!(got_dev, dev);
        com_release(got_dev);

        let tag_guid = crate::d3d12::com::guid("11112222-3333-4444-5555-666677778888");
        let pd_val = 0x1234_5678u32;
        assert_eq!(cl_set_pd(linkage, &tag_guid, 4, &pd_val as *const u32 as *const c_void), S_OK);
        let mut pd_out = 0u32;
        let mut pd_sz = 4u32;
        assert_eq!(cl_get_pd(linkage, &tag_guid, &mut pd_sz, &mut pd_out as *mut u32 as *mut c_void), S_OK);
        assert_eq!(pd_out, pd_val);

        // Validation on CreateClassInstance & GetClassInstance.
        let mut bad_ci: *mut c_void = 0x1 as *mut c_void;
        assert_eq!(cl_create_ci(linkage, std::ptr::null(), 0, 0, 0, 0, &mut bad_ci), E_INVALIDARG);
        assert!(bad_ci.is_null());
        assert_eq!(cl_create_ci(linkage, b"\0".as_ptr(), 0, 0, 0, 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_create_ci(linkage, b"Diff\0".as_ptr(), 0, 0, 0, 0, std::ptr::null_mut()), E_INVALIDARG);
        assert_eq!(cl_create_ci(linkage, b"Diff\0".as_ptr(), 14, 0, 0, 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_create_ci(linkage, b"Diff\0".as_ptr(), 0, 4096, 0, 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_create_ci(linkage, b"Diff\0".as_ptr(), 0, 0, 128, 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_create_ci(linkage, b"Diff\0".as_ptr(), 0, 0, 0, 16, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_get_ci(linkage, std::ptr::null(), 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_get_ci(linkage, b"\0".as_ptr(), 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_get_ci(linkage, b"g_Light\0".as_ptr(), 0, std::ptr::null_mut()), E_INVALIDARG);

        // Before linking any shader with IFCE, GetClassInstance MUST fail honestly (never invent fake IDs!).
        assert_eq!(cl_get_ci(linkage, b"g_Light\0".as_ptr(), 0, &mut bad_ci), E_FAIL);
        assert!(bad_ci.is_null());

        // Real IFCE shader MUST reject NULL class linkage (E_INVALIDARG), and succeed with `linkage`.
        let linked_ps_bc = sm5_ps_dynamic_linkage_ifce();
        let mut ps_no_link: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_ps(dev, linked_ps_bc.as_ptr() as *const c_void, linked_ps_bc.len(), std::ptr::null_mut(), &mut ps_no_link),
            E_INVALIDARG
        );
        assert!(ps_no_link.is_null());

        let mut linked_ps: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_ps(dev, linked_ps_bc.as_ptr() as *const c_void, linked_ps_bc.len(), linkage, &mut linked_ps),
            S_OK
        );
        assert!(!linked_ps.is_null());

        // After IFCE registration, unknown class types and unknown instance names are honestly rejected!
        assert_eq!(cl_create_ci(linkage, b"UnknownClass\0".as_ptr(), 0, 0, 0, 0, &mut bad_ci), E_INVALIDARG);
        assert_eq!(cl_get_ci(linkage, b"g_DoesNotExist\0".as_ptr(), 0, &mut bad_ci), E_FAIL);

        // Create two instances of DiffuseShader (TypeId=0) and one of SpecularShader (TypeId=1).
        let mut ci1: *mut c_void = std::ptr::null_mut();
        let mut ci2: *mut c_void = std::ptr::null_mut();
        let mut ci3: *mut c_void = std::ptr::null_mut();
        assert_eq!(cl_create_ci(linkage, b"DiffuseShader\0".as_ptr(), 1, 4, 2, 3, &mut ci1), S_OK);
        assert_eq!(cl_create_ci(linkage, b"DiffuseShader\0".as_ptr(), 2, 8, 5, 1, &mut ci2), S_OK);
        assert_eq!(cl_create_ci(linkage, b"SpecularShader\0".as_ptr(), 0, 1, 0, 0, &mut ci3), S_OK);

        // QI + GetClassLinkage + GetDesc + GetTypeName + GetInstanceName on ci1.
        assert_eq!(com_query(ci1, &IID_ID3D11ClassInstance, &mut qi_out), S_OK);
        assert_eq!(qi_out, ci1);
        com_release(qi_out);
        let ci_get_linkage: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(ci1, 7));
        let ci_get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3D11_CLASS_INSTANCE_DESC) =
            std::mem::transmute(vtbl_slot(ci1, 8));
        let ci_get_inst_name: unsafe extern "win64" fn(*mut c_void, *mut u8, *mut usize) =
            std::mem::transmute(vtbl_slot(ci1, 9));
        let ci_get_type_name: unsafe extern "win64" fn(*mut c_void, *mut u8, *mut usize) =
            std::mem::transmute(vtbl_slot(ci1, 10));

        let mut got_cl: *mut c_void = std::ptr::null_mut();
        ci_get_linkage(ci1, &mut got_cl);
        assert_eq!(got_cl, linkage);
        com_release(got_cl);

        let mut d1 = D3D11_CLASS_INSTANCE_DESC::default();
        let mut d2 = D3D11_CLASS_INSTANCE_DESC::default();
        let mut d3 = D3D11_CLASS_INSTANCE_DESC::default();
        ci_get_desc(ci1, &mut d1);
        ci_get_desc(ci2, &mut d2);
        ci_get_desc(ci3, &mut d3);
        assert_eq!(d1.Created, TRUE);
        assert_eq!(d1.ConstantBuffer, 1);
        assert_eq!(d1.BaseConstantBufferOffset, 4);
        assert_eq!(d1.BaseTexture, 2);
        assert_eq!(d1.BaseSampler, 3);
        assert_eq!(d1.InstanceIndex, 0);
        assert_eq!(d1.TypeId, 0);
        assert_eq!(d2.TypeId, 0);
        assert_eq!(d3.TypeId, 1);
        assert_ne!(d1.InstanceId, d2.InstanceId);

        let mut len = 0usize;
        ci_get_type_name(ci1, std::ptr::null_mut(), &mut len);
        assert_eq!(len, "DiffuseShader".len() + 1);
        let mut buf = vec![0xAAu8; len];
        ci_get_type_name(ci1, buf.as_mut_ptr(), &mut len);
        assert_eq!(len, "DiffuseShader".len() + 1);
        assert_eq!(&buf, b"DiffuseShader\0");

        // Truncated buffer preserves NUL termination.
        let mut trunc_len = 5usize;
        let mut trunc_buf = [0xBBu8; 5];
        ci_get_type_name(ci1, trunc_buf.as_mut_ptr(), &mut trunc_len);
        assert_eq!(trunc_len, 5);
        assert_eq!(&trunc_buf, b"Diff\0");

        // Created instance has empty instance name (`""`).
        let mut iname_len = 0usize;
        ci_get_inst_name(ci1, std::ptr::null_mut(), &mut iname_len);
        assert_eq!(iname_len, 1);

        // GetClassInstance returns REAL IFCE strided offsets (cb=1, off=3+2*2=7, tex=2+2*1=4, samp=1+2*1=3).
        let mut cin1: *mut c_void = std::ptr::null_mut();
        let mut cin2: *mut c_void = std::ptr::null_mut();
        assert_eq!(cl_get_ci(linkage, b"g_Light\0".as_ptr(), 2, &mut cin1), S_OK);
        assert_eq!(cl_get_ci(linkage, b"g_Light\0".as_ptr(), 2, &mut cin2), S_OK);
        let mut dn1 = D3D11_CLASS_INSTANCE_DESC::default();
        let mut dn2 = D3D11_CLASS_INSTANCE_DESC::default();
        ci_get_desc(cin1, &mut dn1);
        ci_get_desc(cin2, &mut dn2);
        assert_eq!(dn1.Created, FALSE);
        assert_eq!(dn1.InstanceIndex, 2);
        assert_eq!(dn1.TypeId, 0);
        assert_eq!(dn1.ConstantBuffer, 1);
        assert_eq!(dn1.BaseConstantBufferOffset, 7);
        assert_eq!(dn1.BaseTexture, 4);
        assert_eq!(dn1.BaseSampler, 3);
        assert_eq!(dn1, dn2);
        let mut nlen = 0usize;
        ci_get_inst_name(cin1, std::ptr::null_mut(), &mut nlen);
        assert_eq!(nlen, "g_Light".len() + 1);
        let mut nbuf = vec![0u8; nlen];
        ci_get_inst_name(cin1, nbuf.as_mut_ptr(), &mut nlen);
        assert_eq!(&nbuf, b"g_Light\0");

        // Verify REAL SM5 shader specialization & execution across THREE distinct ID3D11ClassInstances!
        let ps_blob = state::ps_from_ptr(linked_ps).expect("linked PS blob");
        assert!(ps_blob.has_dynamic_linkage());
        let ci1_inner = state::class_instance_from_ptr(ci1).unwrap();
        let ci3_inner = state::class_instance_from_ptr(ci3).unwrap();
        let cin1_inner = state::class_instance_from_ptr(cin1).unwrap();

        // Missing class instance slot MUST fail specialization honestly.
        assert!(ps_blob.specialize_for(&[]).is_err());
        assert!(ps_blob.specialize_for(&[None]).is_err());

        // Prepare CB0 (vec[1] = [0.2, 0.3, 0.4, 1.0]) and CB1 (vec[4] = [0.25, 0.5, 0.75, 1.0], vec[7] = [0.9, 0.1, 0.2, 1.0]).
        let mut cb0_bytes = vec![0u8; 4 * 16];
        for (k, &f) in [0.2f32, 0.3, 0.4, 1.0].iter().enumerate() {
            cb0_bytes[16 + k * 4..16 + (k + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        let mut cb1_bytes = vec![0u8; 8 * 16];
        for (k, &f) in [0.25f32, 0.5, 0.75, 1.0].iter().enumerate() {
            cb1_bytes[4 * 16 + k * 4..4 * 16 + (k + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        for (k, &f) in [0.9f32, 0.1, 0.2, 1.0].iter().enumerate() {
            cb1_bytes[7 * 16 + k * 4..7 * 16 + (k + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
        let mut vm_cbs: Vec<Option<(Vec<u8>, u32)>> = vec![None; 14];
        vm_cbs[0] = Some((cb0_bytes.clone(), 0));
        vm_cbs[1] = Some((cb1_bytes.clone(), 0));
        let vm_srvs: Vec<Option<sm5::VmSrv>> = vec![None; 16];
        let vm_res = sm5::VmResources { cbs: &vm_cbs, srvs: &vm_srvs };

        // 1) Specialize for ci1 (DiffuseShader @ cb1[4]) -> IFCE stripped, o0 == [0.25, 0.5, 0.75, 1.0].
        let spec_diff = ps_blob.specialize_for(&[Some(ci1_inner.clone())]).expect("specialize DiffuseShader");
        assert!(sm5::parse_ifce(&spec_diff).unwrap().is_none(), "IFCE must be stripped from specialized DXBC");
        let parsed_diff = sm5::ParsedShader::parse(&spec_diff).expect("parse specialized DiffuseShader");
        let mut vm_diff = sm5::VmState::new(&parsed_diff);
        vm_diff.execute(&parsed_diff, &vm_res).expect("execute specialized DiffuseShader");
        let out_diff: [f32; 4] = std::array::from_fn(|c| f32::from_bits(vm_diff.outputs[0][c]));
        assert_eq!(out_diff, [0.25, 0.5, 0.75, 1.0]);

        // 2) Specialize for ci3 (SpecularShader @ cb0[1]) -> executes fb1 (2x RGB!), o0 == [0.4, 0.6, 0.8, 1.0].
        let spec_spec = ps_blob.specialize_for(&[Some(ci3_inner.clone())]).expect("specialize SpecularShader");
        assert!(sm5::parse_ifce(&spec_spec).unwrap().is_none());
        let parsed_spec = sm5::ParsedShader::parse(&spec_spec).expect("parse specialized SpecularShader");
        let mut vm_spec = sm5::VmState::new(&parsed_spec);
        vm_spec.execute(&parsed_spec, &vm_res).expect("execute specialized SpecularShader");
        let out_spec: [f32; 4] = std::array::from_fn(|c| f32::from_bits(vm_spec.outputs[0][c]));
        assert!((out_spec[0] - 0.4).abs() < 1e-6 && (out_spec[1] - 0.6).abs() < 1e-6 && (out_spec[2] - 0.8).abs() < 1e-6 && (out_spec[3] - 1.0).abs() < 1e-6);

        // 3) Specialize for cin1 (GetClassInstance("g_Light", 2) -> DiffuseShader @ cb1[7]) -> o0 == [0.9, 0.1, 0.2, 1.0].
        let spec_named = ps_blob.specialize_for(&[Some(cin1_inner.clone())]).expect("specialize g_Light[2]");
        let parsed_named = sm5::ParsedShader::parse(&spec_named).expect("parse specialized g_Light[2]");
        let mut vm_named = sm5::VmState::new(&parsed_named);
        vm_named.execute(&parsed_named, &vm_res).expect("execute specialized g_Light[2]");
        let out_named: [f32; 4] = std::array::from_fn(|c| f32::from_bits(vm_named.outputs[0][c]));
        assert_eq!(out_named, [0.9, 0.1, 0.2, 1.0]);

        // Shaders accept a valid ID3D11ClassLinkage and reject non-linkage pointers.
        let vs_bc = sm5_vs_passthrough();
        let mut vs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(), linkage, &mut vs), S_OK);

        let dummy_bd = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER,
            ..Default::default()
        };
        let mut dummy_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &dummy_bd, std::ptr::null(), &mut dummy_buf), S_OK);
        let mut bad_vs: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(), dummy_buf, &mut bad_vs), E_INVALIDARG);
        assert!(bad_vs.is_null());
        com_release(dummy_buf);

        // Bind & retrieve class instances across VS and PS (including count-query, rebind same shader, and clear).
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let vs_get: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32) =
            std::mem::transmute(vtbl_slot(ctx, 76));
        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let ps_get: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32) =
            std::mem::transmute(vtbl_slot(ctx, 74));

        let cis = [ci1, cin1];
        vs_set(ctx, vs, cis.as_ptr(), 2);
        let mut got_vs: *mut c_void = std::ptr::null_mut();
        let mut got_n = 99u32;
        vs_get(ctx, &mut got_vs, std::ptr::null_mut(), &mut got_n);
        assert_eq!(got_vs, vs);
        assert_eq!(got_n, 2);
        com_release(got_vs);

        let mut got_cis: [*mut c_void; 3] = [1usize as *mut c_void; 3];
        got_n = 3;
        vs_get(ctx, &mut got_vs, got_cis.as_mut_ptr(), &mut got_n);
        assert_eq!(got_vs, vs);
        assert_eq!(got_n, 2);
        assert_eq!(got_cis[0], ci1);
        assert_eq!(got_cis[1], cin1);
        assert!(got_cis[2].is_null());
        com_release(got_vs);
        com_release(got_cis[0]);
        com_release(got_cis[1]);

        // Re-binding the SAME shader with a different class-instance array must update the instances.
        let cis2 = [ci3];
        vs_set(ctx, vs, cis2.as_ptr(), 1);
        got_n = 1;
        vs_get(ctx, std::ptr::null_mut(), got_cis.as_mut_ptr(), &mut got_n);
        assert_eq!(got_n, 1);
        assert_eq!(got_cis[0], ci3);
        com_release(got_cis[0]);

        // Exercise linked_ps with both class instances on the selected compiler.
        if gpu_sm5_ready() {
            let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(dev, 5));
            let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(dev, 9));
            let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vtbl_slot(dev, 11));
            let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
            let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
                std::mem::transmute(vtbl_slot(ctx, 14));
            let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
            let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 16));
            let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
            let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
                std::mem::transmute(vtbl_slot(ctx, 18));
            let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
            let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 33));
            let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) = std::mem::transmute(vtbl_slot(ctx, 44));
            let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 47));

            let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
            let vb_d = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
            let vb_i = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
            let cb0_d = D3D11_BUFFER_DESC { ByteWidth: cb0_bytes.len() as u32, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
            let cb0_i = D3D11_SUBRESOURCE_DATA { pSysMem: cb0_bytes.as_ptr() as *const c_void, SysMemPitch: cb0_bytes.len() as u32, SysMemSlicePitch: cb0_bytes.len() as u32 };
            let cb1_d = D3D11_BUFFER_DESC { ByteWidth: cb1_bytes.len() as u32, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
            let cb1_i = D3D11_SUBRESOURCE_DATA { pSysMem: cb1_bytes.as_ptr() as *const c_void, SysMemPitch: cb1_bytes.len() as u32, SysMemSlicePitch: cb1_bytes.len() as u32 };
            let rt_d = D3D11_TEXTURE2D_DESC {
                Width: 4, Height: 4, MipLevels: 1, ArraySize: 1, Format: 28,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage::DEFAULT, BindFlags: bind_flag::RENDER_TARGET, ..Default::default()
            };
            let stg_d = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..rt_d };
            let (mut vb, mut g_cb0, mut g_cb1, mut rt, mut stg, mut rtv, mut il) = (
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert_eq!(create_buf(dev, &vb_d, &vb_i, &mut vb), S_OK);
            assert_eq!(create_buf(dev, &cb0_d, &cb0_i, &mut g_cb0), S_OK);
            assert_eq!(create_buf(dev, &cb1_d, &cb1_i, &mut g_cb1), S_OK);
            assert_eq!(create_tex2d(dev, &rt_d, std::ptr::null(), &mut rt), S_OK);
            assert_eq!(create_tex2d(dev, &stg_d, std::ptr::null(), &mut stg), S_OK);
            assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
            let ie = D3D11_INPUT_ELEMENT_DESC {
                SemanticName: b"POSITION\0".as_ptr(), SemanticIndex: 0, Format: 2, InputSlot: 0,
                AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
            };
            assert_eq!(create_il(dev, &ie, 1, vs_bc.as_ptr() as *const c_void, vs_bc.len(), &mut il), S_OK);

            om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
            let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
            rs_set_vp(ctx, 1, &vp);
            ia_set_il(ctx, il);
            ia_set_topo(ctx, topology::TRIANGLELIST);
            let stride = 16u32;
            let zero = 0u32;
            ia_set_vbs(ctx, 0, 1, &vb, &stride, &zero);
            vs_set(ctx, vs, std::ptr::null(), 0);
            let cbs = [g_cb0, g_cb1];
            ps_set_cbs(ctx, 0, 2, cbs.as_ptr());

            // Draw with ci1 (DiffuseShader -> ~[64, 128, 191, 255]) vs ci3 (SpecularShader -> ~[102, 153, 204, 255]).
            ps_set(ctx, linked_ps, &ci1, 1);
            draw_fn(ctx, 3, 0);
            copy_res(ctx, stg, rt);
            let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
            assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
            let px1 = std::ptr::read_unaligned(m.pData as *const [u8; 4]);
            unmap_fn(ctx, stg, 0);
            assert!((px1[0] as i32 - 64).abs() <= 2 && (px1[1] as i32 - 128).abs() <= 2 && (px1[2] as i32 - 191).abs() <= 2);

            ps_set(ctx, linked_ps, &ci3, 1);
            draw_fn(ctx, 3, 0);
            copy_res(ctx, stg, rt);
            assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
            let px2 = std::ptr::read_unaligned(m.pData as *const [u8; 4]);
            unmap_fn(ctx, stg, 0);
            assert!((px2[0] as i32 - 102).abs() <= 2 && (px2[1] as i32 - 153).abs() <= 2 && (px2[2] as i32 - 204).abs() <= 2);

            com_release(il);
            com_release(rtv);
            com_release(stg);
            com_release(rt);
            com_release(g_cb1);
            com_release(g_cb0);
            com_release(vb);
        }

        // Binding PS with class instances and clearing by setting shader = NULL.
        ps_set(ctx, linked_ps, cis.as_ptr(), 2);
        let mut got_ps: *mut c_void = std::ptr::null_mut();
        got_n = 0;
        ps_get(ctx, &mut got_ps, std::ptr::null_mut(), &mut got_n);
        assert_eq!(got_ps, linked_ps);
        assert_eq!(got_n, 2);
        com_release(got_ps);

        ps_set(ctx, std::ptr::null_mut(), std::ptr::null(), 0);
        got_n = 99;
        ps_get(ctx, &mut got_ps, std::ptr::null_mut(), &mut got_n);
        assert!(got_ps.is_null());
        assert_eq!(got_n, 0);

        // Verify GS, HS, DS, CS SetShader/GetShader class instance round-trip as well.
        let create_gs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 13));
        let create_hs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 16));
        let create_ds: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 17));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));
        let cs_shex = le_words(&[0x0005_0050, 7, 0x0400_009b, 1, 1, 1, 0x0100_003e]);
        let cs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG),
            (*b"OSGN", &EMPTY_SIG),
            (*b"SHEX", &cs_shex),
        ]);
        let (mut gs, mut hs, mut ds, mut cs) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let (_, gs_bc, _) = geometry_shaders();
        let (_, hs_bc, ds_bc, _) = tessellation_shaders();
        assert_eq!(create_gs(dev, gs_bc.as_ptr().cast(), gs_bc.len(), linkage, &mut gs), S_OK);
        assert_eq!(create_hs(dev, hs_bc.as_ptr().cast(), hs_bc.len(), linkage, &mut hs), S_OK);
        assert_eq!(create_ds(dev, ds_bc.as_ptr().cast(), ds_bc.len(), linkage, &mut ds), S_OK);
        assert_eq!(create_cs(dev, cs_bc.as_ptr() as *const c_void, cs_bc.len(), linkage, &mut cs), S_OK);
        for (set_slot, get_slot, sh) in [
            (23usize, 82usize, gs),
            (60, 98, hs),
            (64, 102, ds),
            (69, 107, cs),
        ] {
            let set_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
                std::mem::transmute(vtbl_slot(ctx, set_slot));
            let get_fn: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void, *mut *mut c_void, *mut u32) =
                std::mem::transmute(vtbl_slot(ctx, get_slot));
            set_fn(ctx, sh, cis.as_ptr(), 2);
            let mut got_sh: *mut c_void = std::ptr::null_mut();
            let mut out_arr: [*mut c_void; 2] = [std::ptr::null_mut(); 2];
            let mut cnt = 2u32;
            get_fn(ctx, &mut got_sh, out_arr.as_mut_ptr(), &mut cnt);
            assert_eq!(got_sh, sh);
            assert_eq!(cnt, 2);
            assert_eq!(out_arr[0], ci1);
            assert_eq!(out_arr[1], cin1);
            com_release(got_sh);
            com_release(out_arr[0]);
            com_release(out_arr[1]);
        }

        // ClearState releases all bound class instances cleanly.
        let clear_state_fn: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(vtbl_slot(ctx, 110));
        clear_state_fn(ctx);
        got_n = 99;
        vs_get(ctx, &mut got_vs, std::ptr::null_mut(), &mut got_n);
        assert!(got_vs.is_null());
        assert_eq!(got_n, 0);

        com_release(cs);
        com_release(ds);
        com_release(hs);
        com_release(gs);
        com_release(vs);
        com_release(linked_ps);
        com_release(cin2);
        com_release(cin1);
        com_release(ci3);
        com_release(ci2);
        com_release(ci1);
        com_release(linkage);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn create_geometry_shader_with_stream_output_validation() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void,
            *const c_void,
            usize,
            *const D3D11_SO_DECLARATION_ENTRY,
            u32,
            *const u32,
            u32,
            u32,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));

        let vs_bc = sm5_vs_passthrough();
        let ps_bc = sm5_ps_cb0_color();
        let pos_entry = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0,
            SemanticName: b"SV_Position\0".as_ptr(),
            SemanticIndex: 0,
            StartComponent: 0,
            ComponentCount: 4,
            OutputSlot: 0,
        };
        let mut gs: *mut c_void = std::ptr::null_mut();

        // Pixel shader bytecode rejected.
        assert_eq!(
            create_gs_so(
                dev,
                ps_bc.as_ptr() as *const c_void,
                ps_bc.len(),
                &pos_entry,
                1,
                std::ptr::null(),
                0,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs,
            ),
            E_INVALIDARG
        );
        // Invalid RasterizedStream (4).
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                &pos_entry,
                1,
                std::ptr::null(),
                0,
                4,
                std::ptr::null_mut(),
                &mut gs,
            ),
            E_INVALIDARG
        );
        // Non-null decl with NumEntries == 0.
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                &pos_entry,
                0,
                std::ptr::null(),
                0,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs,
            ),
            E_INVALIDARG
        );
        // Bad stream >= 4, wrong stream not in OSGN, non-existent semantic, bad slot >= 4, bad component range, gap-only slot.
        let bad_entries = [
            D3D11_SO_DECLARATION_ENTRY { Stream: 4, ..pos_entry },
            D3D11_SO_DECLARATION_ENTRY { Stream: 1, ..pos_entry }, // OSGN only has stream 0!
            D3D11_SO_DECLARATION_ENTRY { SemanticName: b"POSITION\0".as_ptr(), ..pos_entry }, // OSGN outputs SV_Position, not POSITION!
            D3D11_SO_DECLARATION_ENTRY { SemanticName: b"NO_SUCH_SEM\0".as_ptr(), ..pos_entry },
            D3D11_SO_DECLARATION_ENTRY { OutputSlot: 4, ..pos_entry },
            D3D11_SO_DECLARATION_ENTRY { StartComponent: 2, ComponentCount: 3, ..pos_entry },
            D3D11_SO_DECLARATION_ENTRY { StartComponent: 0, ComponentCount: 0, ..pos_entry },
            // Gap-only slot is invalid.
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: std::ptr::null(),
                SemanticIndex: 0,
                StartComponent: 0,
                ComponentCount: 4,
                OutputSlot: 0,
            },
        ];
        for bad in &bad_entries {
            assert_eq!(
                create_gs_so(
                    dev,
                    vs_bc.as_ptr() as *const c_void,
                    vs_bc.len(),
                    bad,
                    1,
                    std::ptr::null(),
                    0,
                    D3D11_SO_NO_RASTERIZED_STREAM,
                    std::ptr::null_mut(),
                    &mut gs,
                ),
                E_INVALIDARG
            );
        }
        // Gap entry with ComponentCount > 4 or ComponentCount == 0 MUST be rejected (D3D11 spec).
        for bad_gap_count in [0u8, 5u8] {
            let bad_gap = [
                D3D11_SO_DECLARATION_ENTRY { StartComponent: 0, ComponentCount: 2, ..pos_entry },
                D3D11_SO_DECLARATION_ENTRY {
                    Stream: 0,
                    SemanticName: std::ptr::null(),
                    SemanticIndex: 0,
                    StartComponent: 0,
                    ComponentCount: bad_gap_count,
                    OutputSlot: 0,
                },
            ];
            assert_eq!(
                create_gs_so(
                    dev,
                    vs_bc.as_ptr() as *const c_void,
                    vs_bc.len(),
                    bad_gap.as_ptr(),
                    2,
                    std::ptr::null(),
                    0,
                    D3D11_SO_NO_RASTERIZED_STREAM,
                    std::ptr::null_mut(),
                    &mut gs,
                ),
                E_INVALIDARG
            );
        }
        // Out-of-mask component range rejected against partial OSGN mask (.xy = 0x3).
        let xy_osgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x3, 0x0)]);
        let xy_vs_shex = build_shex(0x0001_0050, &[
            0x0300_005f, 0x0010_1032, 0, // dcl_input v0.xy
            0x0300_0065, 0x0010_2032, 0, // dcl_output o0.xy
            0x0500_0036, 0x0010_2032, 0, 0x0010_1e46, 0,
            0x0100_003e,
        ]);
        let xy_vs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &xy_osgn),
            (*b"OSGN", &xy_osgn),
            (*b"SHEX", &xy_vs_shex),
        ]);
        let oob_mask_entry = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0,
            SemanticName: b"TEXCOORD\0".as_ptr(),
            SemanticIndex: 0,
            StartComponent: 1,
            ComponentCount: 2, // requests .yz, but OSGN only declares .xy!
            OutputSlot: 0,
        };
        assert_eq!(
            create_gs_so(
                dev,
                xy_vs_bc.as_ptr() as *const c_void,
                xy_vs_bc.len(),
                &oob_mask_entry,
                1,
                std::ptr::null(),
                0,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs,
            ),
            E_INVALIDARG
        );

        // Overlapping semantic components rejected.
        let overlap = [
            D3D11_SO_DECLARATION_ENTRY { StartComponent: 0, ComponentCount: 3, ..pos_entry },
            D3D11_SO_DECLARATION_ENTRY { StartComponent: 2, ComponentCount: 2, ..pos_entry },
        ];
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                overlap.as_ptr(),
                2,
                std::ptr::null(),
                0,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs,
            ),
            E_INVALIDARG
        );
        // Bad strides: not multiple of 4, > 2048, or smaller than slot payload (16).
        for bad_s in [6u32, 2052, 12] {
            assert_eq!(
                create_gs_so(
                    dev,
                    vs_bc.as_ptr() as *const c_void,
                    vs_bc.len(),
                    &pos_entry,
                    1,
                    &bad_s,
                    1,
                    D3D11_SO_NO_RASTERIZED_STREAM,
                    std::ptr::null_mut(),
                    &mut gs,
                ),
                E_INVALIDARG
            );
        }

        // Valid split components + gap across two slots (matching OSGN "SV_Position"); NULL out returns S_FALSE.
        let split_entries = [
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: b"SV_Position\0".as_ptr(),
                SemanticIndex: 0,
                StartComponent: 0,
                ComponentCount: 2,
                OutputSlot: 0,
            },
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: std::ptr::null(),
                SemanticIndex: 0,
                StartComponent: 0,
                ComponentCount: 2,
                OutputSlot: 0,
            },
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: b"SV_Position\0".as_ptr(),
                SemanticIndex: 0,
                StartComponent: 2,
                ComponentCount: 2,
                OutputSlot: 1,
            },
        ];
        let strides = [16u32, 12u32];
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                split_entries.as_ptr(),
                3,
                strides.as_ptr(),
                2,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            S_FALSE
        );
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                split_entries.as_ptr(),
                3,
                strides.as_ptr(),
                2,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs,
            ),
            S_OK
        );
        assert!(!gs.is_null());
        let blob = state::gs_from_ptr(gs).expect("valid GS");
        let so = blob.stream_output.as_ref().expect("StreamOutputLayout stored");
        assert_eq!(so.entries.len(), 3);
        assert_eq!(so.entries[0].output_register, 0);
        assert_eq!(so.entries[2].output_register, 0);
        assert_eq!(so.buffer_strides, [16, 12, 0, 0]);
        assert_eq!(so.rasterized_stream, D3D11_SO_NO_RASTERIZED_STREAM);
        assert!(so.rasterization_disabled);
        assert!(so.is_passthrough);

        com_release(gs);
        com_release(ctx);
        com_release(dev);
    }
}

/// Non-skipped end-to-end Stream Output verification on Apple Silicon (no external shader converter required):
/// - Real SM5 VS transformation (`cb0` multiply+add + computed `COLOR0` output NOT in InputLayout)
/// - `SV_VertexID` + `SV_InstanceID` generating VS with NO vertex buffer bound
/// - Real SM5 GS: point->triangle amplification + `[instance(2)]` (`vGSInstanceID`), conditional culling,
///   and multi-stream `OSG5` (`emit_stream m0` + `emit_stream m1`)
/// - `StorageModePrivate` (`usage::DEFAULT`, `CPUAccessFlags: 0`) VB, CB, SO targets (with gap preservation),
///   and `DrawInstancedIndirect` args buffer with `D3D11_SO_NO_RASTERIZED_STREAM` (verifying RT untouched)
/// - Chained `DrawAuto()` reading `so_written_bytes` from a previous SO pass!
#[test]
fn stream_output_real_vs_gs_execution_private_buffers_and_draw_auto() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void, *const c_void, usize, *const D3D11_SO_DECLARATION_ENTRY, u32, *const u32, u32, u32,
            *mut c_void, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));

        let vs_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 7));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let draw_inst: unsafe extern "win64" fn(*mut c_void, u32, u32, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 21));
        let gs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 23));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 33));
        let so_set_targets: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 37));
        let draw_auto_fn: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(vtbl_slot(ctx, 38));
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 40));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) = std::mem::transmute(vtbl_slot(ctx, 50));

        // ------------------------------------------------------------------
        // Part 1: Transforming VS (`o0 = v0 * cb0[0] + cb0[1]`, `o1 = v0 * 0.5 + cb0[2]`)
        //         where `COLOR0` (`o1`) is NOT in InputLayout, and VB/CB/SO are all StorageModePrivate!
        // ------------------------------------------------------------------
        #[rustfmt::skip]
        let xform_vs_shex = build_shex(0x0001_0050, &[
            0x0400_0059, 0x0020_8e46, 0, 3, // dcl_constantbuffer cb0[3]
            0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw (COLOR0)
            // mad o0.xyzw, v0.xyzw, cb0[0].xyzw, cb0[1].xyzw
            0x0b00_0032, 0x0010_20f2, 0, 0x0010_1e46, 0, 0x0020_8e46, 0, 0, 0x0020_8e46, 0, 1,
            // mad o1.xyzw, v0.xyzw, l(0.5, 0.5, 0.5, 0.5), cb0[2].xyzw
            0x0d00_0032, 0x0010_20f2, 1, 0x0010_1e46, 0,
                0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0x3f00_0000, 0x3f00_0000,
                0x0020_8e46, 0, 2,
            0x0100_003e, // ret
        ]);
        let xform_isgn = build_sig_chunk(false, &[(0, "POSITION", 0, 0, 0, 0x0f, 0x0f)]);
        let xform_osgn = build_sig_chunk(false, &[
            (0, "SV_Position", 0, 1, 0, 0x0f, 0x00),
            (0, "COLOR", 0, 0, 1, 0x0f, 0x00),
        ]);
        let xform_vs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &xform_isgn),
            (*b"OSGN", &xform_osgn),
            (*b"SHEX", &xform_vs_shex),
        ]);

        let in_verts: [[f32; 4]; 3] = [
            [1.0, 2.0, 3.0, 1.0],
            [4.0, 5.0, 6.0, 1.0],
            [7.0, 8.0, 9.0, 1.0],
        ];
        let cb_data: [[f32; 4]; 3] = [
            [2.0, 3.0, 4.0, 1.0],    // scale
            [10.0, 20.0, 30.0, 0.0], // bias
            [0.25, 0.5, 0.75, 1.0],  // color bias
        ];
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: in_verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
        let cb_init = D3D11_SUBRESOURCE_DATA { pSysMem: cb_data.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        // SO target pre-filled with 0xCAFE_BABE sentinel to prove gap preservation on StorageModePrivate!
        let so_seed = [0xCAFE_BABEu32; 64];
        let so_desc = D3D11_BUFFER_DESC {
            ByteWidth: 256,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER | bind_flag::STREAM_OUTPUT,
            ..Default::default()
        };
        let so_init = D3D11_SUBRESOURCE_DATA { pSysMem: so_seed.as_ptr() as *const c_void, SysMemPitch: 256, SysMemSlicePitch: 256 };
        let stg_desc = D3D11_BUFFER_DESC { ByteWidth: 256, Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..Default::default() };

        let (mut vb, mut cb, mut so_priv, mut stg) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        assert_eq!(create_buf(dev, &so_desc, &so_init, &mut so_priv), S_OK);
        assert_eq!(create_buf(dev, &stg_desc, std::ptr::null(), &mut stg), S_OK);

        let mut xform_vs: *mut c_void = std::ptr::null_mut();
        let mut xform_gs_so: *mut c_void = std::ptr::null_mut();
        let mut il: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, xform_vs_bc.as_ptr() as *const c_void, xform_vs_bc.len(), std::ptr::null_mut(), &mut xform_vs), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(), SemanticIndex: 0, Format: 2, InputSlot: 0,
            AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, xform_vs_bc.as_ptr() as *const c_void, xform_vs_bc.len(), &mut il), S_OK);
        let xform_decl = [
            D3D11_SO_DECLARATION_ENTRY { Stream: 0, SemanticName: b"SV_Position\0".as_ptr(), SemanticIndex: 0, StartComponent: 0, ComponentCount: 2, OutputSlot: 0 },
            D3D11_SO_DECLARATION_ENTRY { Stream: 0, SemanticName: std::ptr::null(), SemanticIndex: 0, StartComponent: 0, ComponentCount: 1, OutputSlot: 0 },
            D3D11_SO_DECLARATION_ENTRY { Stream: 0, SemanticName: b"COLOR\0".as_ptr(), SemanticIndex: 0, StartComponent: 0, ComponentCount: 3, OutputSlot: 0 },
        ];
        let xform_stride = 24u32; // 2 + 1(gap) + 3 = 6 dwords = 24B
        assert_eq!(
            create_gs_so(
                dev, xform_vs_bc.as_ptr() as *const c_void, xform_vs_bc.len(),
                xform_decl.as_ptr(), 3, &xform_stride, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut xform_gs_so,
            ),
            S_OK
        );

        ia_set_il(ctx, il);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        let stride16 = 16u32;
        let zero = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        vs_set(ctx, xform_vs, std::ptr::null(), 0);
        vs_set_cbs(ctx, 0, 1, &cb);
        gs_set(ctx, xform_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_priv, &zero);
        draw_fn(ctx, 3, 0);

        assert_eq!(
            resources::buffer_from_ptr(so_priv).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            72
        );
        copy_res(ctx, stg, so_priv);
        let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let mut out_w = [0u32; 18];
        std::ptr::copy_nonoverlapping(m.pData as *const u8, out_w.as_mut_ptr() as *mut u8, 72);
        unmap_fn(ctx, stg, 0);
        for (i, v) in in_verts.iter().enumerate() {
            let b = i * 6;
            assert_eq!(f32::from_bits(out_w[b]), v[0] * 2.0 + 10.0, "transformed SV_Position.x[{i}]");
            assert_eq!(f32::from_bits(out_w[b + 1]), v[1] * 3.0 + 20.0, "transformed SV_Position.y[{i}]");
            assert_eq!(out_w[b + 2], 0xCAFE_BABE, "gap dword must be preserved on StorageModePrivate SO buffer");
            assert_eq!(f32::from_bits(out_w[b + 3]), v[0] * 0.5 + 0.25, "computed COLOR.r[{i}]");
            assert_eq!(f32::from_bits(out_w[b + 4]), v[1] * 0.5 + 0.5, "computed COLOR.g[{i}]");
            assert_eq!(f32::from_bits(out_w[b + 5]), v[2] * 0.5 + 0.75, "computed COLOR.b[{i}]");
        }

        // ------------------------------------------------------------------
        // Part 2: SV_VertexID + SV_InstanceID generating VS with NO vertex buffer bound!
        // ------------------------------------------------------------------
        #[rustfmt::skip]
        let svid_vs_shex = build_shex(0x0001_0050, &[
            0x0200_0068, 1, // dcl_temps 1
            0x0400_0060, 0x0010_1012, 0, 6, // dcl_input_sgv v0.x, vertex_id
            0x0400_0060, 0x0010_1012, 1, 8, // dcl_input_sgv v1.x, instance_id
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            0x0500_0056, 0x0010_0012, 0, 0x0010_100a, 0, // utof r0.x, v0.x
            0x0500_0056, 0x0010_0022, 0, 0x0010_100a, 1, // utof r0.y, v1.x
            // mad o0.x, r0.x, l(10.0), r0.y
            0x0900_0032, 0x0010_2012, 0, 0x0010_000a, 0, 0x0000_4001, 0x4120_0000, 0x0010_001a, 0,
            0x0500_0036, 0x0010_2022, 0, 0x0010_000a, 0, // mov o0.y, r0.x
            0x0500_0036, 0x0010_2042, 0, 0x0010_001a, 0, // mov o0.z, r0.y
            0x0500_0036, 0x0010_2082, 0, 0x0000_4001, 0x3f80_0000, // mov o0.w, l(1.0)
            0x0100_003e,
        ]);
        let svid_isgn = build_sig_chunk(false, &[
            (0, "SV_VertexID", 0, 6, 0, 0x1, 0x1),
            (0, "SV_InstanceID", 0, 8, 1, 0x1, 0x1),
        ]);
        let pos_only_osgn = build_sig_chunk(false, &[(0, "SV_Position", 0, 1, 0, 0x0f, 0x00)]);
        let svid_vs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &svid_isgn),
            (*b"OSGN", &pos_only_osgn),
            (*b"SHEX", &svid_vs_shex),
        ]);
        let mut svid_vs: *mut c_void = std::ptr::null_mut();
        let mut svid_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, svid_vs_bc.as_ptr() as *const c_void, svid_vs_bc.len(), std::ptr::null_mut(), &mut svid_vs), S_OK);
        let pos4_decl = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0, SemanticName: b"SV_Position\0".as_ptr(), SemanticIndex: 0,
            StartComponent: 0, ComponentCount: 4, OutputSlot: 0,
        };
        assert_eq!(
            create_gs_so(
                dev, svid_vs_bc.as_ptr() as *const c_void, svid_vs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut svid_gs_so,
            ),
            S_OK
        );
        let null_vb: *mut c_void = std::ptr::null_mut();
        ia_set_il(ctx, std::ptr::null_mut());
        ia_set_vbs(ctx, 0, 1, &null_vb, &zero, &zero);
        ia_set_topo(ctx, topology::POINTLIST);
        vs_set(ctx, svid_vs, std::ptr::null(), 0);
        gs_set(ctx, svid_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_priv, &zero);
        draw_inst(ctx, 3, 2, 0, 0);

        assert_eq!(
            resources::buffer_from_ptr(so_priv).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            96
        );
        copy_res(ctx, stg, so_priv);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let mut gen_v = [[0.0f32; 4]; 6];
        std::ptr::copy_nonoverlapping(m.pData as *const u8, gen_v.as_mut_ptr() as *mut u8, 96);
        unmap_fn(ctx, stg, 0);
        for inst in 0..2usize {
            for vid in 0..3usize {
                assert_eq!(
                    gen_v[inst * 3 + vid],
                    [(vid as f32) * 10.0 + (inst as f32), vid as f32, inst as f32, 1.0],
                    "SV_VertexID={vid}, SV_InstanceID={inst}"
                );
            }
        }

        // ------------------------------------------------------------------
        // Part 3a: Real amplifying GS `[instance(2)]`: point -> triangle (3 verts) + vGSInstanceID
        //          Also verifies PIPELINE_STATISTICS GSInvocations (Bug #1 fix when rasterization_disabled!)
        //          and real GSPrimitives!
        // ------------------------------------------------------------------
        // Operand `v[0][0].xyzw`: RT_INPUT=1, order=2(imm,imm), swizzle=xyzw -> (2<<20)|(1<<12)|(0xe4<<4)|(1<<2)|2 = 0x0020_1e46
        // Operand `vGSInstanceID`: RT_GS_INSTANCE_ID=0x25, order=0, scalar -> (0x25<<12)|1 = 0x0002_5001
        #[rustfmt::skip]
        let amp_gs_shex = build_shex(0x0002_0050, &[
            0x0100_085d, // dcl_inputprimitive point
            0x0100_285c, // dcl_outputtopology trianglestrip
            0x0200_005e, 3, // dcl_maxout 3
            0x0200_00ce, 2, // dcl_gsinstances 2
            0x0200_0068, 2, // dcl_temps 2
            0x0400_005f, 0x0020_10f2, 1, 0, // dcl_input v[1][0].xyzw
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            // utof r0.x, vGSInstanceID
            0x0400_0056, 0x0010_0012, 0, 0x0002_5001,
            // mul r0.x, r0.x, l(100.0)
            0x0700_0038, 0x0010_0012, 0, 0x0010_000a, 0, 0x0000_4001, 0x42c8_0000,
            // r1 = v[0][0] + (r0.x, 0, 0, 0)
            0x0600_0036, 0x0010_00f2, 1, 0x0020_1e46, 0, 0, // mov r1, v[0][0]
            0x0700_0000, 0x0010_0012, 1, 0x0010_000a, 1, 0x0010_000a, 0, // add r1.x, r1.x, r0.x
            // Emit vertex 0: o0 = r1
            0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 1,
            0x0100_0013, // emit
            // Emit vertex 1: o0 = r1 + (1, 0, 0, 0)
            0x0a00_0000, 0x0010_20f2, 0, 0x0010_0e46, 1, 0x0000_4002, 0x3f80_0000, 0, 0, 0,
            0x0100_0013, // emit
            // Emit vertex 2: o0 = r1 + (0, 1, 0, 0)
            0x0a00_0000, 0x0010_20f2, 0, 0x0010_0e46, 1, 0x0000_4002, 0, 0x3f80_0000, 0, 0,
            0x0100_0013, // emit
            0x0100_0009, // cut
            0x0100_003e, // ret
        ]);
        let amp_gs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &pos_only_osgn),
            (*b"OSGN", &pos_only_osgn),
            (*b"SHEX", &amp_gs_shex),
        ]);
        let mut amp_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, amp_gs_bc.as_ptr() as *const c_void, amp_gs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut amp_gs_so,
            ),
            S_OK
        );
        let vs_pass_bc = sm5_vs_passthrough();
        let mut vs_pass: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, vs_pass_bc.as_ptr() as *const c_void, vs_pass_bc.len(), std::ptr::null_mut(), &mut vs_pass), S_OK);
        let mut q_pipe: *mut c_void = std::ptr::null_mut();
        let mut q_so: *mut c_void = std::ptr::null_mut();
        let qd_pipe = D3D11_QUERY_DESC { Query: query_kind::PIPELINE_STATISTICS, MiscFlags: 0 };
        let qd_so = D3D11_QUERY_DESC { Query: query_kind::SO_STATISTICS, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd_pipe, &mut q_pipe), S_OK);
        assert_eq!(create_query(dev, &qd_so, &mut q_so), S_OK);

        ia_set_il(ctx, il);
        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        ia_set_topo(ctx, topology::POINTLIST);
        vs_set(ctx, vs_pass, std::ptr::null(), 0);
        gs_set(ctx, amp_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_priv, &zero);
        begin_q(ctx, q_pipe);
        begin_q(ctx, q_so);
        draw_fn(ctx, 2, 0); // 2 points * 2 GS instances = 4 triangles = 12 verts = 192B!
        end_q(ctx, q_pipe);
        end_q(ctx, q_so);

        assert_eq!(
            resources::buffer_from_ptr(so_priv).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            192
        );
        let mut pstats = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        let pstat_sz = std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32;
        assert_eq!(get_data(ctx, q_pipe, &mut pstats as *mut _ as *mut c_void, pstat_sz, 0), S_OK);
        assert_eq!(pstats.IAVertices, 2);
        assert_eq!(pstats.IAPrimitives, 2);
        assert_eq!(pstats.VSInvocations, 2);
        assert_eq!(pstats.GSInvocations, 4, "dcl_gsinstances 2 must run 2*2=4 GS invocations even with rasterization_disabled");
        assert_eq!(pstats.GSPrimitives, 4, "amplifying GS emitted 4 triangles");
        assert_eq!(pstats.CInvocations, 0, "D3D11_SO_NO_RASTERIZED_STREAM must not rasterize");
        assert_eq!(pstats.CPrimitives, 0);
        assert_eq!(pstats.PSInvocations, 0);

        let mut sost = D3D11_QUERY_DATA_SO_STATISTICS::default();
        assert_eq!(get_data(ctx, q_so, &mut sost as *mut _ as *mut c_void, 16, 0), S_OK);
        assert_eq!(sost.NumPrimitivesWritten, 4);
        assert_eq!(sost.PrimitivesStorageNeeded, 4);

        copy_res(ctx, stg, so_priv);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let mut amp_v = [[0.0f32; 4]; 12];
        std::ptr::copy_nonoverlapping(m.pData as *const u8, amp_v.as_mut_ptr() as *mut u8, 192);
        unmap_fn(ctx, stg, 0);
        // Point 0, GS inst 0: base=(1,2,3,1); Point 0, GS inst 1: base=(101,2,3,1);
        // Point 1, GS inst 0: base=(4,5,6,1); Point 1, GS inst 1: base=(104,5,6,1).
        assert_eq!(amp_v[0], [1.0, 2.0, 3.0, 1.0]);
        assert_eq!(amp_v[1], [2.0, 2.0, 3.0, 1.0]);
        assert_eq!(amp_v[2], [1.0, 3.0, 3.0, 1.0]);
        assert_eq!(amp_v[3], [101.0, 2.0, 3.0, 1.0]);
        assert_eq!(amp_v[6], [4.0, 5.0, 6.0, 1.0]);
        assert_eq!(amp_v[9], [104.0, 5.0, 6.0, 1.0]);

        // ------------------------------------------------------------------
        // Part 3b: Conditional culling GS (emits point only when v[0][0].x >= 0.0)
        // ------------------------------------------------------------------
        #[rustfmt::skip]
        let cull_gs_shex = build_shex(0x0002_0050, &[
            0x0100_085d, // dcl_inputprimitive point
            0x0100_085c, // dcl_outputtopology pointlist
            0x0200_005e, 1, // dcl_maxout 1
            0x0200_0068, 1, // dcl_temps 1
            0x0400_005f, 0x0020_10f2, 1, 0, // dcl_input v[1][0].xyzw
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            // ge r0.x, v[0][0].x, l(0.0)  (v[0][0].x select1: 0x0020_100a, 0, 0)
            0x0800_001d, 0x0010_0012, 0, 0x0020_100a, 0, 0, 0x0000_4001, 0x0000_0000,
            0x0304_001f, 0x0010_000a, 0, // if_nz r0.x
            0x0600_0036, 0x0010_20f2, 0, 0x0020_1e46, 0, 0, // mov o0, v[0][0]
            0x0100_0013, // emit
            0x0100_0015, // endif
            0x0100_003e, // ret
        ]);
        let cull_gs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &pos_only_osgn),
            (*b"OSGN", &pos_only_osgn),
            (*b"SHEX", &cull_gs_shex),
        ]);
        let mut cull_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, cull_gs_bc.as_ptr() as *const c_void, cull_gs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut cull_gs_so,
            ),
            S_OK
        );
        let cull_pts: [[f32; 4]; 2] = [[-5.0, 1.0, 0.0, 1.0], [7.0, 2.0, 0.0, 1.0]];
        let cull_vb_d = D3D11_BUFFER_DESC { ByteWidth: 32, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let cull_vb_i = D3D11_SUBRESOURCE_DATA { pSysMem: cull_pts.as_ptr() as *const c_void, SysMemPitch: 32, SysMemSlicePitch: 32 };
        let mut cull_vb: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &cull_vb_d, &cull_vb_i, &mut cull_vb), S_OK);
        ia_set_vbs(ctx, 0, 1, &cull_vb, &stride16, &zero);
        gs_set(ctx, cull_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_priv, &zero);
        begin_q(ctx, q_pipe);
        begin_q(ctx, q_so);
        draw_fn(ctx, 2, 0);
        end_q(ctx, q_pipe);
        end_q(ctx, q_so);

        assert_eq!(
            resources::buffer_from_ptr(so_priv).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            16,
            "culled point must produce 0 bytes, emitted point 16 bytes"
        );
        assert_eq!(get_data(ctx, q_pipe, &mut pstats as *mut _ as *mut c_void, pstat_sz, 0), S_OK);
        assert_eq!(pstats.GSInvocations, 2);
        assert_eq!(pstats.GSPrimitives, 1, "only 1 of 2 points survived GS culling");
        assert_eq!(get_data(ctx, q_so, &mut sost as *mut _ as *mut c_void, 16, 0), S_OK);
        assert_eq!(sost.NumPrimitivesWritten, 1);
        assert_eq!(sost.PrimitivesStorageNeeded, 1);

        // ------------------------------------------------------------------
        // Part 3c: Multi-stream OSG5 GS (`emit_stream m0` + `emit_stream m1`) into 2 SO buffers
        // ------------------------------------------------------------------
        // Stream operand `m<N>`: RT_STREAM=0x10, order=1(imm), dim=0 -> (1<<20)|(0x10<<12) = 0x0011_0000
        #[rustfmt::skip]
        let ms_gs_shex = build_shex(0x0002_0050, &[
            0x0100_085d, // dcl_inputprimitive point
            0x0200_005e, 2, // dcl_maxout 2
            0x0400_005f, 0x0020_10f2, 1, 0, // dcl_input v[1][0].xyzw
            0x0300_008f, 0x0011_0000, 0, // dcl_stream m0
            0x0100_085c, // dcl_outputtopology pointlist
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw (stream 0)
            0x0300_008f, 0x0011_0000, 1, // dcl_stream m1
            0x0100_085c, // dcl_outputtopology pointlist
            0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw (stream 1)
            // Stream 0: o0 = v[0][0] * l(2, 2, 2, 1)
            0x0b00_0038, 0x0010_20f2, 0, 0x0020_1e46, 0, 0, 0x0000_4002, 0x4000_0000, 0x4000_0000, 0x4000_0000, 0x3f80_0000,
            0x0300_0075, 0x0011_0000, 0, // emit_stream m0
            // Stream 1: o1 = v[0][0] + l(5, 6, 7, 0)
            0x0b00_0000, 0x0010_20f2, 1, 0x0020_1e46, 0, 0, 0x0000_4002, 0x40a0_0000, 0x40c0_0000, 0x40e0_0000, 0,
            0x0300_0075, 0x0011_0000, 1, // emit_stream m1
            0x0100_003e,
        ]);
        let ms_osg5 = build_sig_chunk(true, &[
            (0, "STREAM_A", 0, 0, 0, 0x0f, 0x00),
            (1, "STREAM_B", 0, 0, 1, 0x0f, 0x00),
        ]);
        let ms_gs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &pos_only_osgn),
            (*b"OSG5", &ms_osg5),
            (*b"SHEX", &ms_gs_shex),
        ]);
        let ms_decl = [
            D3D11_SO_DECLARATION_ENTRY { Stream: 0, SemanticName: b"STREAM_A\0".as_ptr(), SemanticIndex: 0, StartComponent: 0, ComponentCount: 4, OutputSlot: 0 },
            D3D11_SO_DECLARATION_ENTRY { Stream: 1, SemanticName: b"STREAM_B\0".as_ptr(), SemanticIndex: 0, StartComponent: 0, ComponentCount: 4, OutputSlot: 1 },
        ];
        let ms_strides = [16u32, 16u32];
        let mut ms_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, ms_gs_bc.as_ptr() as *const c_void, ms_gs_bc.len(),
                ms_decl.as_ptr(), 2, ms_strides.as_ptr(), 2, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut ms_gs_so,
            ),
            S_OK
        );
        let mut so_s1: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &so_desc, std::ptr::null(), &mut so_s1), S_OK);
        let mut q_so1: *mut c_void = std::ptr::null_mut();
        let qd_so1 = D3D11_QUERY_DESC { Query: query_kind::SO_STATISTICS_STREAM1, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd_so1, &mut q_so1), S_OK);

        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        gs_set(ctx, ms_gs_so, std::ptr::null(), 0);
        let so_pair = [so_priv, so_s1];
        let zero_pair = [0u32, 0u32];
        so_set_targets(ctx, 2, so_pair.as_ptr(), zero_pair.as_ptr());
        begin_q(ctx, q_so);
        begin_q(ctx, q_so1);
        draw_fn(ctx, 1, 0);
        end_q(ctx, q_so);
        end_q(ctx, q_so1);

        assert_eq!(get_data(ctx, q_so, &mut sost as *mut _ as *mut c_void, 16, 0), S_OK);
        assert_eq!(sost.NumPrimitivesWritten, 1);
        assert_eq!(get_data(ctx, q_so1, &mut sost as *mut _ as *mut c_void, 16, 0), S_OK);
        assert_eq!(sost.NumPrimitivesWritten, 1);

        copy_res(ctx, stg, so_priv);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let s0_out = std::ptr::read_unaligned(m.pData as *const [f32; 4]);
        unmap_fn(ctx, stg, 0);
        assert_eq!(s0_out, [2.0, 4.0, 6.0, 1.0], "Stream 0 output");

        copy_res(ctx, stg, so_s1);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let s1_out = std::ptr::read_unaligned(m.pData as *const [f32; 4]);
        unmap_fn(ctx, stg, 0);
        assert_eq!(s1_out, [6.0, 8.0, 10.0, 1.0], "Stream 1 output");

        // ------------------------------------------------------------------
        // Part 4: DrawInstancedIndirect on StorageModePrivate args buffer + D3D11_SO_NO_RASTERIZED_STREAM
        //         (Bug #2 fix: must NOT fall through to rasterization!), followed by chained DrawAuto()!
        // ------------------------------------------------------------------
        let rt_d = D3D11_TEXTURE2D_DESC {
            Width: 4, Height: 4, MipLevels: 1, ArraySize: 1, Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage::DEFAULT, BindFlags: bind_flag::RENDER_TARGET, ..Default::default()
        };
        let stg_tex_d = D3D11_TEXTURE2D_DESC { Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..rt_d };
        let (mut rt, mut stg_tex, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex2d(dev, &rt_d, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_tex_d, std::ptr::null(), &mut stg_tex), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        let blue = [0.0f32, 0.0, 1.0, 1.0];
        clear_rtv(ctx, rtv, &blue);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());

        // StorageModePrivate indirect args: DrawInstancedIndirect { vertex_count=3, instance_count=1, start_vertex=0, start_instance=0 }.
        let ind_args = [3u32, 1, 0, 0];
        let ind_d = D3D11_BUFFER_DESC {
            ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: 0, MiscFlags: misc_flag::DRAWINDIRECT_ARGS, ..Default::default()
        };
        let ind_i = D3D11_SUBRESOURCE_DATA { pSysMem: ind_args.as_ptr() as *const c_void, SysMemPitch: 16, SysMemSlicePitch: 16 };
        let mut ind_buf: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &ind_d, &ind_i, &mut ind_buf), S_OK);

        let mut xform_pos_gs: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, xform_vs_bc.as_ptr() as *const c_void, xform_vs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut xform_pos_gs,
            ),
            S_OK
        );

        ia_set_il(ctx, il);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        vs_set(ctx, xform_vs, std::ptr::null(), 0);
        vs_set_cbs(ctx, 0, 1, &cb);
        gs_set(ctx, xform_pos_gs, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_priv, &zero);
        draw_ind(ctx, ind_buf, 0);

        // RT must remain untouched blue!
        copy_res(ctx, stg_tex, rt);
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut m), S_OK);
        let rt_px = std::ptr::read_unaligned(m.pData as *const u32);
        unmap_fn(ctx, stg_tex, 0);
        assert_eq!(rt_px, 0xFFFF_0000, "DrawInstancedIndirect with D3D11_SO_NO_RASTERIZED_STREAM must NOT rasterize");
        assert_eq!(
            resources::buffer_from_ptr(so_priv).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            48
        );

        // Chain SO -> DrawAuto() -> SO into `so_s1` (applies transform a second time)!
        so_set_targets(ctx, 1, &so_s1, &zero);
        ia_set_vbs(ctx, 0, 1, &so_priv, &stride16, &zero);
        draw_auto_fn(ctx);

        assert_eq!(
            resources::buffer_from_ptr(so_s1).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            48
        );
        copy_res(ctx, stg, so_s1);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let mut twice = [[0.0f32; 4]; 3];
        std::ptr::copy_nonoverlapping(m.pData as *const u8, twice.as_mut_ptr() as *mut u8, 48);
        unmap_fn(ctx, stg, 0);
        for (i, v) in in_verts.iter().enumerate() {
            let x1 = v[0] * 2.0 + 10.0;
            let y1 = v[1] * 3.0 + 20.0;
            let z1 = v[2] * 4.0 + 30.0;
            assert_eq!(twice[i], [x1 * 2.0 + 10.0, y1 * 3.0 + 20.0, z1 * 4.0 + 30.0, 1.0]);
        }

        com_release(xform_pos_gs);
        com_release(ind_buf);
        com_release(rtv);
        com_release(stg_tex);
        com_release(rt);
        com_release(q_so1);
        com_release(so_s1);
        com_release(ms_gs_so);
        com_release(cull_vb);
        com_release(cull_gs_so);
        com_release(q_so);
        com_release(q_pipe);
        com_release(vs_pass);
        com_release(amp_gs_so);
        com_release(svid_gs_so);
        com_release(svid_vs);
        com_release(xform_gs_so);
        com_release(il);
        com_release(xform_vs);
        com_release(stg);
        com_release(so_priv);
        com_release(cb);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

/// Non-skipped regression tests for Bug #3 (unflushed GPU IB write before strip scan) and
/// Bug #4 (overwrite-race on IB / indirect-args buffer before EndQuery/GetData), plus honest
/// zeroing of unavailable GPU counters (`VSInvocations` on indexed draws, `CPrimitives`, `PSInvocations`).
#[test]
fn pipeline_statistics_snapshot_race_and_unflushed_ib_regression() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void, *const c_void, usize, *const D3D11_SO_DECLARATION_ENTRY, u32, *const u32, u32, u32,
            *mut c_void, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));

        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_indexed: unsafe extern "win64" fn(*mut c_void, u32, u32, i32) = std::mem::transmute(vtbl_slot(ctx, 12));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 19));
        let gs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 23));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let so_set_targets: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 37));
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 40));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));

        let vs_bc = sm5_vs_passthrough();
        let pos4_decl = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0, SemanticName: b"SV_Position\0".as_ptr(), SemanticIndex: 0,
            StartComponent: 0, ComponentCount: 4, OutputSlot: 0,
        };
        let stride16 = 16u32;
        let zero = 0u32;
        let (mut vs, mut gs_so, mut il, mut q) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_vs(dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(
            create_gs_so(
                dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut gs_so,
            ),
            S_OK
        );
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(), SemanticIndex: 0, Format: 2, InputSlot: 0,
            AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_bc.as_ptr() as *const c_void, vs_bc.len(), &mut il), S_OK);
        let qd = D3D11_QUERY_DESC { Query: query_kind::PIPELINE_STATISTICS, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd, &mut q), S_OK);

        let verts = [[0.0f32, 0.0, 0.0, 1.0]; 6];
        let vb_d = D3D11_BUFFER_DESC { ByteWidth: 96, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_i = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 96, SysMemSlicePitch: 96 };
        let ib_d = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::INDEX_BUFFER, ..Default::default() };
        let ind_d = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: 0, MiscFlags: misc_flag::DRAWINDIRECT_ARGS, ..Default::default() };
        let so_d = D3D11_BUFFER_DESC { ByteWidth: 256, Usage: usage::DEFAULT, BindFlags: bind_flag::STREAM_OUTPUT, ..Default::default() };
        let (mut vb, mut ib, mut ind_buf, mut so_buf) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_d, &vb_i, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &ib_d, std::ptr::null(), &mut ib), S_OK);
        assert_eq!(create_buf(dev, &ind_d, std::ptr::null(), &mut ind_buf), S_OK);
        assert_eq!(create_buf(dev, &so_d, std::ptr::null(), &mut so_buf), S_OK);

        ia_set_il(ctx, il);
        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        ia_set_ib(ctx, ib, 57, 0);
        vs_set(ctx, vs, std::ptr::null(), 0);
        gs_set(ctx, gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_buf, &zero);

        // 1. Unflushed UpdateSubresource(ib) -> Begin -> DrawIndexed(TRIANGLESTRIP) -> immediate IB overwrite -> End -> GetData.
        let strip_good: [u16; 8] = [0, 1, 2, 0xFFFF, 0, 1, 2, 0];
        let strip_clobber: [u16; 8] = [0xFFFF; 8];
        update_sub(ctx, ib, 0, std::ptr::null(), strip_good.as_ptr() as *const c_void, 16, 16);
        ia_set_topo(ctx, topology::TRIANGLESTRIP);
        begin_q(ctx, q);
        draw_indexed(ctx, 7, 0, 0);
        // Immediately overwrite IB with all primitive-restart cuts BEFORE EndQuery/GetData!
        update_sub(ctx, ib, 0, std::ptr::null(), strip_clobber.as_ptr() as *const c_void, 16, 16);
        end_q(ctx, q);

        let stat_sz = std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32;
        let mut st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.IAVertices, 6, "GPU strip snapshot must see unflushed strip_good and ignore later overwrite");
        assert_eq!(st.IAPrimitives, 2);
        assert_eq!(st.VSInvocations, 0, "indexed VSInvocations must NOT be fabricated");
        assert_eq!(st.CInvocations, 0);
        assert_eq!(st.CPrimitives, 0);
        assert_eq!(st.PSInvocations, 0);

        // 2. Indirect draw args overwrite-race before EndQuery/GetData.
        let ind_good = [6u32, 2, 0, 0]; // 6 verts * 2 instances = 12 verts, 4 tris
        let ind_clobber = [3u32, 1, 0, 0];
        update_sub(ctx, ind_buf, 0, std::ptr::null(), ind_good.as_ptr() as *const c_void, 16, 16);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        begin_q(ctx, q);
        draw_ind(ctx, ind_buf, 0);
        update_sub(ctx, ind_buf, 0, std::ptr::null(), ind_clobber.as_ptr() as *const c_void, 16, 16);
        end_q(ctx, q);

        st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.IAVertices, 12, "indirect stats must capture draw-time args, not later overwrite");
        assert_eq!(st.IAPrimitives, 4);
        assert_eq!(st.VSInvocations, 12);

        com_release(so_buf);
        com_release(ind_buf);
        com_release(ib);
        com_release(vb);
        com_release(q);
        com_release(il);
        com_release(gs_so);
        com_release(vs);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn stream_output_capture_append_and_draw_auto_roundtrip() {
    if !gpu_sm5_ready() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(
            *mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void, *const c_void, usize, *const D3D11_SO_DECLARATION_ENTRY, u32, *const u32, u32, u32,
            *mut c_void, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));
        let create_deferred: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 27));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(
            *mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
        let ps_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 16));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(
            *mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32,
        ) = std::mem::transmute(vtbl_slot(ctx, 18));
        let gs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 23));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let so_set_targets: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 37));
        let draw_auto_fn: unsafe extern "win64" fn(*mut c_void) = std::mem::transmute(vtbl_slot(ctx, 38));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 47));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) =
            std::mem::transmute(vtbl_slot(ctx, 50));
        let exec_cl: unsafe extern "win64" fn(*mut c_void, *mut c_void, BOOL) =
            std::mem::transmute(vtbl_slot(ctx, 58));
        let so_get_targets: unsafe extern "win64" fn(*mut c_void, u32, *mut *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 93));
        let finish_cl: unsafe extern "win64" fn(*mut c_void, BOOL, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 114));

        // Fullscreen triangle vertices (POSITION float4 = 16 bytes each, 3 vertices = 48 bytes).
        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0,  3.0, 0.0, 1.0],
            [ 3.0, -1.0, 0.0, 1.0],
        ];
        let vb_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: verts.as_ptr() as *const c_void,
            SysMemPitch: 48,
            SysMemSlicePitch: 48,
        };
        let src_vb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 48,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER,
            ..Default::default()
        };
        let so_buf_desc = D3D11_BUFFER_DESC {
            ByteWidth: 96, // Fits exactly 2 triangles (6 vertices * 16 bytes)
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::VERTEX_BUFFER | bind_flag::STREAM_OUTPUT,
            ..Default::default()
        };
        let stg_buf_desc = D3D11_BUFFER_DESC {
            ByteWidth: 96,
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..Default::default()
        };
        let green: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
        let cb_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: green.as_ptr() as *const c_void,
            SysMemPitch: 16,
            SysMemSlicePitch: 16,
        };
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::CONSTANT_BUFFER,
            ..Default::default()
        };
        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: 8,
            Height: 8,
            MipLevels: 1,
            ArraySize: 1,
            Format: 28, // R8G8B8A8_UNORM
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::RENDER_TARGET,
            ..Default::default()
        };
        let stg_tex_desc = D3D11_TEXTURE2D_DESC {
            Usage: usage::STAGING,
            BindFlags: 0,
            CPUAccessFlags: cpu_access::READ,
            ..rt_desc
        };

        let (mut src_vb, mut so_buf, mut so_buf_def, mut stg_buf, mut cb) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let (mut rt, mut stg_tex, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &src_vb_desc, &vb_init, &mut src_vb), S_OK);
        assert_eq!(create_buf(dev, &so_buf_desc, std::ptr::null(), &mut so_buf), S_OK);
        assert_eq!(create_buf(dev, &so_buf_desc, std::ptr::null(), &mut so_buf_def), S_OK);
        assert_eq!(create_buf(dev, &stg_buf_desc, std::ptr::null(), &mut stg_buf), S_OK);
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        assert_eq!(create_tex2d(dev, &rt_desc, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_tex2d(dev, &stg_tex_desc, std::ptr::null(), &mut stg_tex), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);

        let vs_bc = sm5_vs_passthrough();
        let ps_bc = sm5_ps_cb0_color();
        let so_decl = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0,
            SemanticName: b"SV_Position\0".as_ptr(),
            SemanticIndex: 0,
            StartComponent: 0,
            ComponentCount: 4,
            OutputSlot: 0,
        };
        let so_stride = 16u32;
        let (mut vs, mut gs_so, mut ps, mut il, mut rs) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(create_vs(dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                &so_decl,
                1,
                &so_stride,
                1,
                D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(),
                &mut gs_so,
            ),
            S_OK
        );
        assert_eq!(create_ps(dev, ps_bc.as_ptr() as *const c_void, ps_bc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(),
            SemanticIndex: 0,
            Format: 2, // R32G32B32A32_FLOAT
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_bc.as_ptr() as *const c_void, vs_bc.len(), &mut il), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        assert_eq!(create_rs(dev, &rdesc, &mut rs), S_OK);

        // Bind pipeline and clear RT to black.
        let black = [0.0f32; 4];
        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        let stride = 16u32;
        let zero_off = 0u32;
        ia_set_vbs(ctx, 0, 1, &src_vb, &stride, &zero_off);
        vs_set(ctx, vs, std::ptr::null(), 0);
        gs_set(ctx, gs_so, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);

        // Pass 1: SO capture at offset 0 with D3D11_SO_NO_RASTERIZED_STREAM (must NOT rasterize!).
        so_set_targets(ctx, 1, &so_buf, &zero_off);
        let mut got_so: *mut c_void = std::ptr::null_mut();
        so_get_targets(ctx, 1, &mut got_so);
        assert_eq!(got_so, so_buf);
        com_release(got_so);

        draw_fn(ctx, 3, 0);
        assert_eq!(
            resources::buffer_from_ptr(so_buf).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            48
        );

        // Confirm RT is still black (rasterization disabled!).
        copy_res(ctx, stg_tex, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_no_rast = std::ptr::read_unaligned(mapped.pData as *const u32);
        unmap_fn(ctx, stg_tex, 0);
        assert_eq!(px_no_rast, 0x0000_0000, "D3D11_SO_NO_RASTERIZED_STREAM must skip rasterization");

        // Pass 2: SOSetTargets with -1 (0xFFFFFFFF) preserves offset and appends a second triangle.
        let append_off = u32::MAX;
        so_set_targets(ctx, 1, &so_buf, &append_off);
        let mut q_so: *mut c_void = std::ptr::null_mut();
        let mut q_ovf: *mut c_void = std::ptr::null_mut();
        let qd_so = D3D11_QUERY_DESC { Query: query_kind::SO_STATISTICS, MiscFlags: 0 };
        let qd_ovf = D3D11_QUERY_DESC { Query: query_kind::SO_OVERFLOW_PREDICATE, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd_so, &mut q_so), S_OK);
        assert_eq!(create_query(dev, &qd_ovf, &mut q_ovf), S_OK);

        begin_q(ctx, q_so);
        begin_q(ctx, q_ovf);
        draw_fn(ctx, 3, 0); // fills bytes 48..96 (fits!)
        draw_fn(ctx, 3, 0); // overflows 96-byte buffer!
        end_q(ctx, q_so);
        end_q(ctx, q_ovf);

        let mut so_stats = D3D11_QUERY_DATA_SO_STATISTICS::default();
        assert_eq!(
            get_data(ctx, q_so, &mut so_stats as *mut _ as *mut c_void, 16, 0),
            S_OK
        );
        assert_eq!(so_stats.NumPrimitivesWritten, 1);
        assert_eq!(so_stats.PrimitivesStorageNeeded, 2);
        let mut ovf_flag: BOOL = FALSE;
        assert_eq!(
            get_data(ctx, q_ovf, &mut ovf_flag as *mut BOOL as *mut c_void, 4, 0),
            S_OK
        );
        assert_eq!(ovf_flag, TRUE);
        com_release(q_so);
        com_release(q_ovf);

        assert_eq!(
            resources::buffer_from_ptr(so_buf).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            96
        );
        copy_res(ctx, stg_buf, so_buf);
        assert_eq!(map_fn(ctx, stg_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let mut out_verts = [[0.0f32; 4]; 6];
        std::ptr::copy_nonoverlapping(mapped.pData as *const u8, out_verts.as_mut_ptr() as *mut u8, 96);
        unmap_fn(ctx, stg_buf, 0);
        assert_eq!(&out_verts[0..3], &verts);
        assert_eq!(&out_verts[3..6], &verts);

        // Pass 3: Unbind SO & GS, bind `so_buf` as VB0, and render via DrawAuto()!
        so_set_targets(ctx, 0, std::ptr::null(), std::ptr::null());
        gs_set(ctx, std::ptr::null_mut(), std::ptr::null(), 0);
        ia_set_vbs(ctx, 0, 1, &so_buf, &stride, &zero_off);
        draw_auto_fn(ctx);

        copy_res(ctx, stg_tex, rt);
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_draw_auto = std::ptr::read_unaligned(
            (mapped.pData as *const u8).add(4 * mapped.RowPitch as usize + 4 * 4) as *const u32,
        );
        unmap_fn(ctx, stg_tex, 0);
        assert_eq!(
            px_draw_auto, 0xFF00_FF00,
            "DrawAuto must render green fullscreen triangle from SO buffer, got {px_draw_auto:#010x}"
        );

        // Pass 4: Deferred context SO Draw -> DrawAuto round-trip via ExecuteCommandList!
        let red = [1.0f32, 0.0, 0.0, 1.0];
        clear_rtv(ctx, rtv, &red);
        let mut dctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_deferred(dev, 0, &mut dctx), S_OK);
        om_set_rts(dctx, 1, &rtv, std::ptr::null_mut());
        rs_set_vp(dctx, 1, &vp);
        rs_set_st(dctx, rs);
        ia_set_il(dctx, il);
        ia_set_topo(dctx, topology::TRIANGLELIST);
        ia_set_vbs(dctx, 0, 1, &src_vb, &stride, &zero_off);
        vs_set(dctx, vs, std::ptr::null(), 0);
        gs_set(dctx, gs_so, std::ptr::null(), 0);
        ps_set(dctx, ps, std::ptr::null(), 0);
        ps_set_cbs(dctx, 0, 1, &cb);
        so_set_targets(dctx, 1, &so_buf_def, &zero_off);
        draw_fn(dctx, 3, 0);
        so_set_targets(dctx, 0, std::ptr::null(), std::ptr::null());
        gs_set(dctx, std::ptr::null_mut(), std::ptr::null(), 0);
        ia_set_vbs(dctx, 0, 1, &so_buf_def, &stride, &zero_off);
        draw_auto_fn(dctx);

        let mut cmd_list: *mut c_void = std::ptr::null_mut();
        assert_eq!(finish_cl(dctx, FALSE, &mut cmd_list), S_OK);
        assert!(!cmd_list.is_null());
        exec_cl(ctx, cmd_list, FALSE);
        com_release(cmd_list);
        com_release(dctx);

        copy_res(ctx, stg_tex, rt);
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_def = std::ptr::read_unaligned(
            (mapped.pData as *const u8).add(4 * mapped.RowPitch as usize + 4 * 4) as *const u32,
        );
        unmap_fn(ctx, stg_tex, 0);
        assert_eq!(
            px_def, 0xFF00_FF00,
            "Deferred SO Draw -> DrawAuto replay must render green, got {px_def:#010x}"
        );

        // Pass 5: Indexed Draw + multi-slot split SO with gap + rasterized_stream = 0 (captures SO AND rasterizes!).
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 19));
        let draw_indexed_fn: unsafe extern "win64" fn(*mut c_void, u32, u32, i32) =
            std::mem::transmute(vtbl_slot(ctx, 12));
        let split_decl = [
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: b"SV_Position\0".as_ptr(),
                SemanticIndex: 0,
                StartComponent: 0,
                ComponentCount: 2,
                OutputSlot: 0,
            },
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: std::ptr::null(),
                SemanticIndex: 0,
                StartComponent: 0,
                ComponentCount: 1,
                OutputSlot: 0,
            },
            D3D11_SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: b"SV_Position\0".as_ptr(),
                SemanticIndex: 0,
                StartComponent: 2,
                ComponentCount: 2,
                OutputSlot: 1,
            },
        ];
        let split_strides = [12u32, 8u32];
        let mut gs_split: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev,
                vs_bc.as_ptr() as *const c_void,
                vs_bc.len(),
                split_decl.as_ptr(),
                3,
                split_strides.as_ptr(),
                2,
                0, // rasterized_stream = 0 -> rasterize AND stream out!
                std::ptr::null_mut(),
                &mut gs_split,
            ),
            S_OK
        );
        let idx_data: [u16; 3] = [0, 1, 2];
        let ib_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: idx_data.as_ptr() as *const c_void,
            SysMemPitch: 6,
            SysMemSlicePitch: 6,
        };
        let ib_desc = D3D11_BUFFER_DESC {
            ByteWidth: 16,
            Usage: usage::DEFAULT,
            BindFlags: bind_flag::INDEX_BUFFER,
            ..Default::default()
        };
        let slot0_seed = [0x1122_3344u32; 24];
        let slot0_init = D3D11_SUBRESOURCE_DATA {
            pSysMem: slot0_seed.as_ptr() as *const c_void,
            SysMemPitch: 96,
            SysMemSlicePitch: 96,
        };
        let (mut ib_so, mut so_s0, mut so_s1) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &ib_desc, &ib_init, &mut ib_so), S_OK);
        assert_eq!(create_buf(dev, &so_buf_desc, &slot0_init, &mut so_s0), S_OK);
        assert_eq!(create_buf(dev, &so_buf_desc, std::ptr::null(), &mut so_s1), S_OK);

        clear_rtv(ctx, rtv, &black);
        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs);
        ia_set_il(ctx, il);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        ia_set_vbs(ctx, 0, 1, &src_vb, &stride, &zero_off);
        ia_set_ib(ctx, ib_so, 57, 0);
        vs_set(ctx, vs, std::ptr::null(), 0);
        gs_set(ctx, gs_split, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        ps_set_cbs(ctx, 0, 1, &cb);
        let so_pair = [so_s0, so_s1];
        let zero_pair = [0u32, 0u32];
        so_set_targets(ctx, 2, so_pair.as_ptr(), zero_pair.as_ptr());
        draw_indexed_fn(ctx, 3, 0, 0);

        // Verify slot 0 has (x, y, preserved gap 0x11223344) for all 3 vertices (36 bytes).
        assert_eq!(
            resources::buffer_from_ptr(so_s0).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            36
        );
        assert_eq!(
            resources::buffer_from_ptr(so_s1).unwrap().so_written_bytes.load(std::sync::atomic::Ordering::Acquire),
            24
        );
        copy_res(ctx, stg_buf, so_s0);
        assert_eq!(map_fn(ctx, stg_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let mut s0_words = [0u32; 9];
        std::ptr::copy_nonoverlapping(mapped.pData as *const u8, s0_words.as_mut_ptr() as *mut u8, 36);
        unmap_fn(ctx, stg_buf, 0);
        for v in 0..3 {
            assert_eq!(f32::from_bits(s0_words[v * 3]), verts[v][0]);
            assert_eq!(f32::from_bits(s0_words[v * 3 + 1]), verts[v][1]);
            assert_eq!(s0_words[v * 3 + 2], 0x1122_3344, "SO gap dword must remain preserved");
        }
        copy_res(ctx, stg_buf, so_s1);
        assert_eq!(map_fn(ctx, stg_buf, 0, map_type::READ, 0, &mut mapped), S_OK);
        let mut s1_floats = [0.0f32; 6];
        std::ptr::copy_nonoverlapping(mapped.pData as *const u8, s1_floats.as_mut_ptr() as *mut u8, 24);
        unmap_fn(ctx, stg_buf, 0);
        for v in 0..3 {
            assert_eq!(s1_floats[v * 2], verts[v][2]);
            assert_eq!(s1_floats[v * 2 + 1], verts[v][3]);
        }
        // Verify rasterized_stream = 0 ALSO rendered green to the RT!
        copy_res(ctx, stg_tex, rt);
        assert_eq!(map_fn(ctx, stg_tex, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px_rast_so = std::ptr::read_unaligned(
            (mapped.pData as *const u8).add(4 * mapped.RowPitch as usize + 4 * 4) as *const u32,
        );
        unmap_fn(ctx, stg_tex, 0);
        assert_eq!(px_rast_so, 0xFF00_FF00, "rasterized_stream=0 must both capture SO and rasterize green");

        com_release(so_s1);
        com_release(so_s0);
        com_release(ib_so);
        com_release(gs_split);
        com_release(rs);
        com_release(il);
        com_release(ps);
        com_release(gs_so);
        com_release(vs);
        com_release(rtv);
        com_release(stg_tex);
        com_release(rt);
        com_release(cb);
        com_release(stg_buf);
        com_release(so_buf_def);
        com_release(so_buf);
        com_release(src_vb);
        com_release(ctx);
        com_release(dev);
    }
}

#[test]
fn pipeline_statistics_full_counters_and_indirect_readback() {
    if !gpu_sm5_ready() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(),
                driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev,
                std::ptr::null_mut(),
                &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex2d: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let create_rtv_fn: unsafe extern "win64" fn(
            *mut c_void, *mut c_void, *const D3D11_RENDER_TARGET_VIEW_DESC, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(
            *mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 18));
        let create_rs: unsafe extern "win64" fn(*mut c_void, *const D3D11_RASTERIZER_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 22));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));

        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_indexed: unsafe extern "win64" fn(*mut c_void, u32, u32, i32) =
            std::mem::transmute(vtbl_slot(ctx, 12));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(
            *mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32,
        ) = std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 19));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let om_set_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) =
            std::mem::transmute(vtbl_slot(ctx, 33));
        let draw_idx_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 39));
        let draw_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 40));
        let dispatch_fn: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 41));
        let dispatch_ind: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 42));
        let rs_set_st: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 43));
        let rs_set_vp: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) =
            std::mem::transmute(vtbl_slot(ctx, 44));
        let rs_set_sc: unsafe extern "win64" fn(*mut c_void, u32, *const d3d12_metal::types::Rect) =
            std::mem::transmute(vtbl_slot(ctx, 45));
        let update_sub: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const D3D11_BOX, *const c_void, u32, u32) =
            std::mem::transmute(vtbl_slot(ctx, 48));
        let cs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) =
            std::mem::transmute(vtbl_slot(ctx, 69));

        let verts: [[f32; 4]; 3] = [
            [-1.0, -1.0, 0.0, 1.0],
            [-1.0,  3.0, 0.0, 1.0],
            [ 3.0, -1.0, 0.0, 1.0],
        ];
        let vb_init = D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr() as *const c_void, SysMemPitch: 48, SysMemSlicePitch: 48 };
        let vb_desc = D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let strip_indices: [u16; 7] = [0, 1, 2, 0xFFFF, 0, 1, 2];
        let ib_init = D3D11_SUBRESOURCE_DATA { pSysMem: strip_indices.as_ptr() as *const c_void, SysMemPitch: 14, SysMemSlicePitch: 14 };
        let ib_desc = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::INDEX_BUFFER, ..Default::default() };
        let mut ind_words = [0u32; 20];
        ind_words[0] = 3; ind_words[1] = 2; // DrawInstancedIndirect: 3 verts * 2 inst
        ind_words[8] = 3; ind_words[9] = 1; // DrawIndexedInstancedIndirect: 3 indices * 1 inst
        ind_words[16] = 2; ind_words[17] = 3; ind_words[18] = 1; // DispatchIndirect: 2*3*1 groups
        let ind_init = D3D11_SUBRESOURCE_DATA { pSysMem: ind_words.as_ptr() as *const c_void, SysMemPitch: 80, SysMemSlicePitch: 80 };
        let ind_desc = D3D11_BUFFER_DESC { ByteWidth: 80, Usage: usage::DEFAULT, BindFlags: 0, MiscFlags: misc_flag::DRAWINDIRECT_ARGS, ..Default::default() };
        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: 8, Height: 8, MipLevels: 1, ArraySize: 1, Format: 28,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage::DEFAULT, BindFlags: bind_flag::RENDER_TARGET, ..Default::default()
        };

        let (mut vb, mut ib, mut ind_buf, mut rt, mut rtv) = (
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
        );
        assert_eq!(create_buf(dev, &vb_desc, &vb_init, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &ib_desc, &ib_init, &mut ib), S_OK);
        assert_eq!(create_buf(dev, &ind_desc, &ind_init, &mut ind_buf), S_OK);
        assert_eq!(create_tex2d(dev, &rt_desc, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_rtv_fn(dev, rt, std::ptr::null(), &mut rtv), S_OK);

        let vs_bc = sm5_vs_passthrough();
        let ps_bc = sm5_ps_cb0_color();
        let cs_shex = le_words(&[0x0005_0050, 7, 0x0400_009b, 4, 2, 1, 0x0100_003e]);
        let cs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG), (*b"OSGN", &EMPTY_SIG), (*b"SHEX", &cs_shex),
        ]);

        let (mut vs, mut ps, mut cs, mut il, mut q, mut rs_sc) = (
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
        );
        assert_eq!(create_vs(dev, vs_bc.as_ptr() as *const c_void, vs_bc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_bc.as_ptr() as *const c_void, ps_bc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        assert_eq!(create_cs(dev, cs_bc.as_ptr() as *const c_void, cs_bc.len(), std::ptr::null_mut(), &mut cs), S_OK);
        let ie = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(), SemanticIndex: 0, Format: 2, InputSlot: 0,
            AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie, 1, vs_bc.as_ptr() as *const c_void, vs_bc.len(), &mut il), S_OK);
        let qd = D3D11_QUERY_DESC { Query: query_kind::PIPELINE_STATISTICS, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd, &mut q), S_OK);
        let mut rdesc = D3D11_RASTERIZER_DESC::default_d3d11();
        rdesc.CullMode = 1; // CULL_NONE
        rdesc.ScissorEnable = TRUE;
        assert_eq!(create_rs(dev, &rdesc, &mut rs_sc), S_OK);

        om_set_rts(ctx, 1, &rtv, std::ptr::null_mut());
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_set_vp(ctx, 1, &vp);
        rs_set_st(ctx, rs_sc);
        let full_sc = d3d12_metal::types::Rect { left: 0, top: 0, right: 8, bottom: 8 };
        rs_set_sc(ctx, 1, &full_sc);
        ia_set_il(ctx, il);
        let stride = 16u32;
        let zero = 0u32;
        ia_set_vbs(ctx, 0, 1, &vb, &stride, &zero);
        ia_set_ib(ctx, ib, 57, 0);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        cs_set(ctx, cs, std::ptr::null(), 0);

        let stat_sz = std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32;

        // 1. Direct non-indexed draw + indexed strip draw with cut + direct dispatch.
        //    Honest counters: VSInvocations=3 (indexed=0), CPrimitives=0, PSInvocations measured via HW visibility!
        begin_q(ctx, q);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        draw_fn(ctx, 3, 0); // 64 passing pixels
        ia_set_topo(ctx, topology::TRIANGLESTRIP);
        draw_indexed(ctx, 7, 0, 0); // 2 fullscreen triangles -> 128 passing pixels
        dispatch_fn(ctx, 1, 2, 1); // 16 threads
        end_q(ctx, q);

        let mut st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.IAVertices, 3 + 6);
        assert_eq!(st.IAPrimitives, 1 + 2);
        assert_eq!(st.VSInvocations, 3, "only non-indexed VSInvocations are exact; indexed must stay 0");
        assert_eq!(st.CInvocations, 3);
        assert_eq!(st.CPrimitives, 0, "CPrimitives must stay 0 (no HW clipper counter)");
        assert_eq!(st.PSInvocations, 64 + 128, "HW visibility counting must measure exact passing pixels");
        assert_eq!(st.CSInvocations, 16);
        assert_eq!(st.GSInvocations, 0);
        assert_eq!(st.GSPrimitives, 0);
        assert_eq!(st.HSInvocations, 0);
        assert_eq!(st.DSInvocations, 0);

        // 2. Half-scissored fullscreen triangle MUST report 32 HW PSInvocations (proves NOT fabricated from viewport_area!).
        let half_sc = d3d12_metal::types::Rect { left: 0, top: 0, right: 4, bottom: 8 };
        rs_set_sc(ctx, 1, &half_sc);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        begin_q(ctx, q);
        draw_fn(ctx, 3, 0);
        end_q(ctx, q);
        st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.PSInvocations, 32, "half-scissored 8x8 draw must report 32 real passing pixels");
        rs_set_sc(ctx, 1, &full_sc);

        // 3. Null PS produces CInvocations == 1, CPrimitives == 0, PSInvocations == 0.
        ps_set(ctx, std::ptr::null_mut(), std::ptr::null(), 0);
        begin_q(ctx, q);
        draw_fn(ctx, 3, 0);
        end_q(ctx, q);
        st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.CInvocations, 1);
        assert_eq!(st.CPrimitives, 0);
        assert_eq!(st.PSInvocations, 0);

        // 4. Indirect draw, indexed indirect draw, and DispatchIndirect with immediate args overwrite before GetData!
        ps_set(ctx, ps, std::ptr::null(), 0);
        ia_set_topo(ctx, topology::TRIANGLELIST);
        begin_q(ctx, q);
        draw_ind(ctx, ind_buf, 0);       // 3 verts * 2 inst = 6 verts, 2 prims, 128 px
        draw_idx_ind(ctx, ind_buf, 32);  // 3 indices * 1 inst = 3 verts, 1 prim, 64 px
        dispatch_ind(ctx, ind_buf, 64);  // 2*3*1 groups * 8 threads = 48 threads
        // Clobber indirect args buffer BEFORE EndQuery/GetData to prove GPU snapshot immunity!
        let clobber = [0u32; 20];
        update_sub(ctx, ind_buf, 0, std::ptr::null(), clobber.as_ptr() as *const c_void, 80, 80);
        end_q(ctx, q);
        st = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st.IAVertices, 6 + 3);
        assert_eq!(st.IAPrimitives, 2 + 1);
        assert_eq!(st.VSInvocations, 6, "indexed indirect VSInvocations must stay 0");
        assert_eq!(st.CInvocations, 3);
        assert_eq!(st.CPrimitives, 0);
        assert_eq!(st.PSInvocations, 128 + 64);
        assert_eq!(st.CSInvocations, 48);

        // Repeated GetData returns the exact same counters without double-counting indirect args.
        let mut st2 = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q, &mut st2 as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(st2.IAVertices, st.IAVertices);
        assert_eq!(st2.IAPrimitives, st.IAPrimitives);
        assert_eq!(st2.VSInvocations, st.VSInvocations);
        assert_eq!(st2.PSInvocations, st.PSInvocations);
        assert_eq!(st2.CSInvocations, st.CSInvocations);

        com_release(rs_sc);
        com_release(q);
        com_release(il);
        com_release(cs);
        com_release(ps);
        com_release(vs);
        com_release(rtv);
        com_release(rt);
        com_release(ind_buf);
        com_release(ib);
        com_release(vb);
        com_release(ctx);
        com_release(dev);
    }
}

/// Non-skipped regression tests for SM5 ClassLinkage & VM edge cases:
/// - Finding 2: `this[0]` constant propagation preserved across `if/else/endif` and `loop/endloop`
/// - Finding 3: nested `ret`/`retc` inside `loop` lowered cleanly via scratch flag temp +
///              VM `call_stack` unwinds stale loop blocks on early subroutine `ret`
/// - Finding 4: dynamic interface array indexing `fp0[r + base]` clamps to `array_size - base`
/// - Finding 5: malformed huge counts in `IFCE` and `dcl_function_table` rejected without OOM
/// - Finding 7: CB-less `IFCE` class instance (`cb=0xFFFF, cb_off=0xFFFF`) reports `BaseConstantBufferOffset == 0`
/// - Finding 8.1: unresolved dynamic `t[r]` / `s[r]` indexing returns explicit `Err`
#[test]
fn sm5_class_linkage_control_flow_nested_ret_bounds_and_ifce_safety() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }

    // ------------------------------------------------------------------
    // Finding 5: Untrusted huge counts in IFCE & dcl_function_table must fail cleanly (no OOM).
    // ------------------------------------------------------------------
    {
        // Huge class_type_count / class_instance_count / slot_record_count / interface_slot_count.
        for bad_hdr in [
            [0u32, 0x7FFF_FFFF, 0, 0, 0, 28, 28],
            [0x7FFF_FFFF, 0, 0, 0, 0, 28, 28],
            [0, 0, 0x7FFF_FFFF, 0, 0, 28, 28],
            [0, 0, 0, 0xFFFF_FFFF, 0, 28, 28],
        ] {
            let raw = le_words(&bad_hdr);
            assert!(sm5::parse_ifce_chunk(&raw).is_err(), "oversized IFCE header must return Err");
        }
        // Valid 1-record header, but InterfaceSlot[0].count = 0x7FFF_FFFF.
        let bad_slot = le_words(&[
            0, 0, 1, 1, 0, 28, 28, // header (28B)
            1, 0x7FFF_FFFF, 44, 44, // InterfaceSlot[0] (16B)
        ]);
        assert!(sm5::parse_ifce_chunk(&bad_slot).is_err(), "oversized InterfaceSlot.count must return Err");

        // Malformed dcl_function_table declaring count = 0x7FFF_FFFF in 4 dwords.
        let bad_ft_shex = build_shex(0x0000_0050, &[
            0x0200_0090, 0,
            0x0400_0091, 0, 0x7FFF_FFFF, 0, // declares 0x7FFF_FFFF bodies, only 1 present!
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0,
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 0,
            0x0100_003e,
        ]);
        let bad_ft_ifce = sm5::build_ifce_chunk(&[("T", 0, 1, 0, 0)], &[], &[(1, &[0], &[0])]);
        let bad_ft_dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG),
            (*b"OSGN", &osgn_one_rt()),
            (*b"IFCE", &bad_ft_ifce),
            (*b"SHEX", &bad_ft_shex),
        ]);
        let parsed_ifce = sm5::parse_ifce(&bad_ft_dxbc).unwrap().unwrap();
        let b = sm5::BoundClassInstance {
            type_name: "T".into(), cb_slot: 0, cb_vec_offset: 0, base_texture: 0, base_sampler: 0,
        };
        assert!(
            sm5::specialize_linked_sm5(&bad_ft_dxbc, &parsed_ifce, &[Some(b)]).is_err(),
            "oversized dcl_function_table count must return Err without OOM"
        );
    }

    // ------------------------------------------------------------------
    // Finding 2: `this[0]` hoisted in prologue survives across `if/else/endif` and `loop/endloop`!
    // Method fb0:
    //   mov r0.xyzw, this[0].xyzw
    //   if_nz v0.x
    //     mov r2.xyzw, cb[r0.x][r0.y + 0].xyzw
    //   else
    //     mov r2.xyzw, cb[r0.x][r0.y + 1].xyzw
    //   endif
    //   mov r1.x, l(0)
    //   loop
    //     ige r1.y, r1.x, l(2)
    //     breakc_nz r1.y
    //     add r2.xyzw, r2.xyzw, cb[r0.x][r0.y + 2].xyzw
    //     iadd r1.x, r1.x, l(1)
    //   endloop
    //   mov o0.xyzw, r2.xyzw
    //   ret
    // ------------------------------------------------------------------
    {
        #[rustfmt::skip]
        let cf_shex = build_shex(0x0000_0050, &[
            0x0200_0068, 3, // dcl_temps 3
            0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0200_0090, 0,
            0x0400_0091, 0, 1, 0,
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0, // fcall fp0[0][0]
            0x0100_003e,
            // label fb0:
            0x0300_002c, 0x0011_1000, 0,
            0x0500_0036, 0x0010_00f2, 0, 0x0011_de46, 0, // mov r0, this[0]
            0x0304_001f, 0x0010_100a, 0, // if_nz v0.x
            0x0800_0036, 0x0010_00f2, 2, 0x04a0_8e46, 0x0010_000a, 0, 0x0010_001a, 0, // mov r2, cb[r0.x][r0.y]
            0x0100_0012, // else
            0x0900_0036, 0x0010_00f2, 2, 0x06a0_8e46, 0x0010_000a, 0, 1, 0x0010_001a, 0, // mov r2, cb[r0.x][r0.y+1]
            0x0100_0015, // endif
            0x0500_0036, 0x0010_0012, 1, 0x0000_4001, 0, // mov r1.x, l(0)
            0x0100_0030, // loop
            0x0700_0021, 0x0010_0022, 1, 0x0010_000a, 1, 0x0000_4001, 2, // ige r1.y, r1.x, l(2)
            0x0304_0003, 0x0010_001a, 1, // breakc_nz r1.y
            0x0b00_0000, 0x0010_00f2, 2, 0x0010_0e46, 2, 0x06a0_8e46, 0x0010_000a, 0, 2, 0x0010_001a, 0, // add r2, r2, cb[r0.x][r0.y+2]
            0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x0000_4001, 1, // iadd r1.x, r1.x, l(1)
            0x0100_0016, // endloop
            0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 2, // mov o0, r2
            0x0100_003e,
        ]);
        let cf_ifce = sm5::build_ifce_chunk(&[("BranchedMat", 0, 3, 0, 0)], &[], &[(1, &[0], &[0])]);
        let cf_isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
        let cf_dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &cf_isgn),
            (*b"OSGN", &osgn_one_rt()),
            (*b"IFCE", &cf_ifce),
            (*b"SHEX", &cf_shex),
        ]);
        let ifce_meta = sm5::parse_ifce(&cf_dxbc).unwrap().unwrap();
        let inst = sm5::BoundClassInstance {
            type_name: "BranchedMat".into(),
            cb_slot: 1,
            cb_vec_offset: 2,
            base_texture: 0,
            base_sampler: 0,
        };
        let spec = sm5::specialize_linked_sm5(&cf_dxbc, &ifce_meta, &[Some(inst)])
            .expect("this[0] must survive across if/else/endif and loop/endloop");
        let parsed = sm5::ParsedShader::parse(&spec).expect("parse specialized branched shader");

        // CB1: vec[2]=[1,2,3,4], vec[3]=[10,20,30,40], vec[4]=[0.5,0.5,0.5,0.5].
        let mut cb1 = vec![0u8; 5 * 16];
        for (vi, vals) in [(2usize, [1.0f32, 2.0, 3.0, 4.0]), (3, [10.0, 20.0, 30.0, 40.0]), (4, [0.5, 0.5, 0.5, 0.5])] {
            for (c, &f) in vals.iter().enumerate() {
                cb1[vi * 16 + c * 4..vi * 16 + (c + 1) * 4].copy_from_slice(&f.to_le_bytes());
            }
        }
        let mut vm_cbs: Vec<Option<(Vec<u8>, u32)>> = vec![None; 14];
        vm_cbs[1] = Some((cb1, 0));
        let vm_srvs: Vec<Option<sm5::VmSrv>> = vec![None; 16];
        let vm_res = sm5::VmResources { cbs: &vm_cbs, srvs: &vm_srvs };

        // Branch v0.x = 1 -> vec[2] + 2 * vec[4] = [2, 3, 4, 5].
        let mut vm1 = sm5::VmState::new(&parsed);
        vm1.inputs_1d[0][0] = 1;
        vm1.execute(&parsed, &vm_res).unwrap();
        let o1: [f32; 4] = std::array::from_fn(|c| f32::from_bits(vm1.outputs[0][c]));
        assert_eq!(o1, [2.0, 3.0, 4.0, 5.0]);

        // Branch v0.x = 0 -> vec[3] + 2 * vec[4] = [11, 21, 31, 41].
        let mut vm0 = sm5::VmState::new(&parsed);
        vm0.inputs_1d[0][0] = 0;
        vm0.execute(&parsed, &vm_res).unwrap();
        let o0: [f32; 4] = std::array::from_fn(|c| f32::from_bits(vm0.outputs[0][c]));
        assert_eq!(o0, [11.0, 21.0, 31.0, 41.0]);
    }

    // ------------------------------------------------------------------
    // Finding 3a: Interior `retc` inside a nested `loop` in `fb0` must exit the ENTIRE method
    //             (never falling through past `endloop` to poison `mov o0, l(999)`!).
    // ------------------------------------------------------------------
    {
        #[rustfmt::skip]
        let nret_shex = build_shex(0x0000_0050, &[
            0x0200_0068, 2, // dcl_temps 2
            0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x (1 = trigger early retc in loop, 0 = normal break)
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0200_0090, 0,
            0x0400_0091, 0, 1, 0,
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0,
            0x0100_003e,
            // label fb0:
            0x0300_002c, 0x0011_1000, 0,
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x4228_0000, 0, 0, 0x3f80_0000, // mov o0, l(42,0,0,1)
            0x0100_0030, // loop
            0x0304_003f, 0x0010_100a, 0, // retc_nz v0.x (early return FROM INSIDE LOOP!)
            0x0100_0002, // break (normal loop exit when v0.x == 0)
            0x0100_0016, // endloop
            // Poison instruction after loop — must execute ONLY when v0.x == 0!
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x4479_c000, 0, 0, 0x3f80_0000, // mov o0, l(999,0,0,1)
            0x0100_003e,
        ]);
        let ifce_b = sm5::build_ifce_chunk(&[("EarlyRet", 0, 0, 0, 0)], &[], &[(1, &[0], &[0])]);
        let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &isgn), (*b"OSGN", &osgn_one_rt()), (*b"IFCE", &ifce_b), (*b"SHEX", &nret_shex),
        ]);
        let meta = sm5::parse_ifce(&dxbc).unwrap().unwrap();
        let inst = sm5::BoundClassInstance {
            type_name: "EarlyRet".into(), cb_slot: 0, cb_vec_offset: 0, base_texture: 0, base_sampler: 0,
        };
        let spec = sm5::specialize_linked_sm5(&dxbc, &meta, &[Some(inst)]).expect("specialize nested retc");
        let parsed = sm5::ParsedShader::parse(&spec).expect("parse specialized nested retc");
        assert!(parsed.temp_count >= 3, "nested ret lowering must bump dcl_temps for scratch flag");
        let empty_res = sm5::VmResources { cbs: &[], srvs: &[] };

        let mut vm_early = sm5::VmState::new(&parsed);
        vm_early.inputs_1d[0][0] = 1;
        vm_early.execute(&parsed, &empty_res).unwrap();
        assert_eq!(f32::from_bits(vm_early.outputs[0][0]), 42.0, "nested retc inside loop must NOT fall through");

        let mut vm_norm = sm5::VmState::new(&parsed);
        vm_norm.inputs_1d[0][0] = 0;
        vm_norm.execute(&parsed, &empty_res).unwrap();
        assert_eq!(f32::from_bits(vm_norm.outputs[0][0]), 999.0, "normal break must still reach post-loop code");
    }

    // ------------------------------------------------------------------
    // Finding 3b: VM `call_stack` unwinds stale loop frames on early `ret` from `call l0`!
    // ------------------------------------------------------------------
    {
        #[rustfmt::skip]
        let call_shex = build_shex(0x0000_0050, &[
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0100_0030, // caller loop
            0x0300_0004, 0x0011_1000, 0, // call l0
            0x0100_0002, // break (MUST break caller loop, NOT stale subroutine loop!)
            0x0100_0016, // endloop
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x429a_0000, 0, 0, 0x3f80_0000, // mov o0, l(77,0,0,1)
            0x0100_003e, // ret (end main)
            // label l0: enters inner loop and executes early `ret` directly out of inner loop!
            0x0300_002c, 0x0011_1000, 0,
            0x0100_0030, // inner loop
            0x0100_003e, // early ret from inside inner loop!
            0x0100_0016, // endloop
        ]);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG), (*b"OSGN", &osgn_one_rt()), (*b"SHEX", &call_shex),
        ]);
        let parsed = sm5::ParsedShader::parse(&dxbc).unwrap();
        let mut vm = sm5::VmState::new(&parsed);
        vm.execute(&parsed, &sm5::VmResources { cbs: &[], srvs: &[] }).unwrap();
        assert_eq!(f32::from_bits(vm.outputs[0][0]), 77.0, "caller break after early subroutine ret must exit caller loop");
    }

    // ------------------------------------------------------------------
    // Finding 4: Dynamic interface array indexing `fp0[r0.x + 1]` (`base=1, array_size=3`)
    //            clamps cases to `0..(3-1)` so it NEVER spills into adjacent `fp1` (slot 3)!
    // ------------------------------------------------------------------
    {
        #[rustfmt::skip]
        let dyn_arr_shex = build_shex(0x0000_0050, &[
            0x0200_0068, 1, // dcl_temps 1
            0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x (dynamic array index)
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0200_0090, 0,
            0x0200_0090, 1,
            0x0200_0090, 2,
            0x0400_0091, 0, 1, 0, // ft0 = { fb0 } (outputs 10.0)
            0x0400_0091, 1, 1, 1, // ft1 = { fb1 } (outputs 20.0)
            0x0400_0091, 2, 1, 2, // ft2 = { fb2 } (unrelated fp1 type, outputs 99.0)
            0x0600_0092, 0, 1, (3u32 << 16) | 2, 0, 1, // dcl_interface fp0[3][1] = { ft0, ft1 }
            0x0500_0092, 1, 1, (1u32 << 16) | 1, 2,    // dcl_interface fp1[1][1] = { ft2 }
            0x0500_0036, 0x0010_0012, 0, 0x0010_100a, 0, // mov r0.x, v0.x
            0x0700_0078, 0, 0x0621_3000, 0, 1, 0x0010_000a, 0, // fcall fp0[r0.x + 1][0]
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 0,
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x4120_0000, 0, 0, 0x3f80_0000, // 10.0
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 1,
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x41a0_0000, 0, 0, 0x3f80_0000, // 20.0
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 2,
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x42c6_0000, 0, 0, 0x3f80_0000, // 99.0
            0x0100_003e,
        ]);
        let ifce_b = sm5::build_ifce_chunk(
            &[("A", 0, 0, 0, 0), ("B", 1, 0, 0, 0), ("Other", 2, 0, 0, 0)],
            &[],
            &[(3, &[0, 1], &[0, 1]), (1, &[2], &[2])],
        );
        let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &isgn), (*b"OSGN", &osgn_one_rt()), (*b"IFCE", &ifce_b), (*b"SHEX", &dyn_arr_shex),
        ]);
        let meta = sm5::parse_ifce(&dxbc).unwrap().unwrap();
        let mk = |t: &str| Some(sm5::BoundClassInstance {
            type_name: t.into(), cb_slot: 0, cb_vec_offset: 0, base_texture: 0, base_sampler: 0,
        });
        // Slots: fp0[0]=A, fp0[1]=A (10.0), fp0[2]=B (20.0); fp1[0]=Other (99.0).
        let spec = sm5::specialize_linked_sm5(&dxbc, &meta, &[mk("A"), mk("A"), mk("B"), mk("Other")])
            .expect("specialize fp0[r0.x + 1]");
        let parsed = sm5::ParsedShader::parse(&spec).unwrap();
        let empty = sm5::VmResources { cbs: &[], srvs: &[] };

        // r0.x = 0 -> fp0[1] (A -> 10.0); r0.x = 1 -> fp0[2] (B -> 20.0); r0.x = 2 MUST NOT dispatch into fp1[0] (99.0)!
        for (idx_val, expected) in [(0u32, 10.0f32), (1, 20.0), (2, 0.0)] {
            let mut vm = sm5::VmState::new(&parsed);
            vm.inputs_1d[0][0] = idx_val;
            vm.execute(&parsed, &empty).unwrap();
            assert_eq!(f32::from_bits(vm.outputs[0][0]), expected, "fp0[{idx_val} + 1]");
        }
    }

    // ------------------------------------------------------------------
    // Finding 8.1: Unresolved dynamic `t[r]` indexing in class method must return Err!
    // ------------------------------------------------------------------
    {
        #[rustfmt::skip]
        let dyn_t_shex = build_shex(0x0000_0050, &[
            0x0200_0068, 4,
            0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x (non-constant runtime index)
            0x0300_0065, 0x0010_20f2, 0,
            0x0200_0090, 0,
            0x0400_0091, 0, 1, 0,
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0,
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 0,
            0x0500_0036, 0x0010_0012, 3, 0x0010_100a, 0, // mov r3.x, v0.x (runtime unknown!)
            0x0b00_002d, 0x0010_20f2, 0, 0x0000_4002, 0, 0, 0, 0, 0x0090_7e46, 0x0010_000a, 3, // ld o0, l(0), t[r3.x]
            0x0100_003e,
        ]);
        let ifce_b = sm5::build_ifce_chunk(&[("BadTex", 0, 0, 1, 0)], &[], &[(1, &[0], &[0])]);
        let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &isgn), (*b"OSGN", &osgn_one_rt()), (*b"IFCE", &ifce_b), (*b"SHEX", &dyn_t_shex),
        ]);
        let meta = sm5::parse_ifce(&dxbc).unwrap().unwrap();
        let inst = sm5::BoundClassInstance {
            type_name: "BadTex".into(), cb_slot: 0, cb_vec_offset: 0, base_texture: 0, base_sampler: 0,
        };
        assert!(
            sm5::specialize_linked_sm5(&dxbc, &meta, &[Some(inst)]).is_err(),
            "unresolved dynamic t[r3.x] must error instead of emitting illegal SM5.0"
        );
    }

    // ------------------------------------------------------------------
    // Finding 7: CB-less IFCE global instance (`cb=0xFFFF, cb_off=0xFFFF`) -> BaseConstantBufferOffset == 0!
    // ------------------------------------------------------------------
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(), driver_type::HARDWARE, std::ptr::null_mut(), 0,
                std::ptr::null(), 0, D3D11_SDK_VERSION, &mut dev, std::ptr::null_mut(), &mut ctx,
            ),
            S_OK
        );
        let create_cl: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 19));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 15));
        let mut linkage: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_cl(dev, &mut linkage), S_OK);

        let no_cb_ifce = sm5::build_ifce_chunk(
            &[("Stateless", 0, 0, 0, 0)],
            &[("g_NoCb", 0, u16::MAX, u16::MAX, u16::MAX, u16::MAX)],
            &[(1, &[0], &[0])],
        );
        let shex = build_shex(0x0000_0050, &[
            0x0300_0065, 0x0010_20f2, 0,
            0x0200_0090, 0,
            0x0400_0091, 0, 1, 0,
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0,
            0x0100_003e,
            0x0300_002c, 0x0011_1000, 0,
            0x0100_003e,
        ]);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG), (*b"OSGN", &osgn_one_rt()), (*b"IFCE", &no_cb_ifce), (*b"SHEX", &shex),
        ]);
        let mut ps: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_ps(dev, dxbc.as_ptr() as *const c_void, dxbc.len(), linkage, &mut ps), S_OK);

        let cl_get_ci: unsafe extern "win64" fn(*mut c_void, *const u8, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(linkage, 7));
        let mut ci: *mut c_void = std::ptr::null_mut();
        assert_eq!(cl_get_ci(linkage, b"g_NoCb\0".as_ptr(), 3, &mut ci), S_OK);
        let ci_get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3D11_CLASS_INSTANCE_DESC) =
            std::mem::transmute(vtbl_slot(ci, 8));
        let mut d = D3D11_CLASS_INSTANCE_DESC::default();
        ci_get_desc(ci, &mut d);
        assert_eq!(d.ConstantBuffer, 0);
        assert_eq!(d.BaseConstantBufferOffset, 0, "0xFFFF cb_off sentinel must map to 0, not 65535");
        assert_eq!(d.BaseTexture, 0);
        assert_eq!(d.BaseSampler, 0);

        com_release(ci);
        com_release(ps);
        com_release(linkage);
        com_release(ctx);
        com_release(dev);
    }
}

/// Non-skipped regression tests for StreamOutput & PipelineStatistics edge cases:
/// - Finding 1: FXC `register == u32::MAX` SV entries (GS ISGN SV_PrimitiveID/SV_GSInstanceID,
///              OSGN SV_Depth) do not OOM `VmState::new`/`gs_in_regs` and are rejected as SO targets
/// - Finding 6: `PendingIndirectStat::IndexedStrip` on a short (<16B) IB does not read padded zeros
/// - Finding 8.2: `SV_PrimitiveID` resets to 0 on every instanced draw iteration
/// - Finding 8.3: SO trailing stride padding (`stride > packed_payload_bytes`) preserves existing bytes
/// - Finding 8.4: `CreateGeometryShaderWithStreamOutput` rejects DXBC missing SHEX/SHDR/DXIL
/// - Finding 8.5: 1-byte (`R8_UINT`) & 2-byte (`R16_UINT`) formats use exact sizes in `APPEND_ALIGNED_ELEMENT` and typed buffer SRVs
#[test]
fn stream_output_and_pipeline_stats_edge_case_regressions() {
    if d3d12_metal::metal::device().is_none() {
        return;
    }
    unsafe {
        let mut dev: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3D11CreateDevice(
                std::ptr::null_mut(), driver_type::HARDWARE, std::ptr::null_mut(), 0,
                std::ptr::null(), 0, D3D11_SDK_VERSION, &mut dev, std::ptr::null_mut(), &mut ctx,
            ),
            S_OK
        );

        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 3));
        let create_srv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_SHADER_RESOURCE_VIEW_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 7));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 12));
        let create_gs_so: unsafe extern "win64" fn(
            *mut c_void, *const c_void, usize, *const D3D11_SO_DECLARATION_ENTRY, u32, *const u32, u32, u32,
            *mut c_void, *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 14));
        let create_query: unsafe extern "win64" fn(*mut c_void, *const D3D11_QUERY_DESC, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 24));

        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 11));
        let draw_indexed: unsafe extern "win64" fn(*mut c_void, u32, u32, i32) = std::mem::transmute(vtbl_slot(ctx, 12));
        let draw_fn: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_set_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_set_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) =
            std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_set_ib: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 19));
        let draw_inst: unsafe extern "win64" fn(*mut c_void, u32, u32, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 21));
        let gs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 23));
        let ia_set_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let vs_set_srvs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 25));
        let begin_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 27));
        let end_q: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 28));
        let get_data: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(ctx, 29));
        let so_set_targets: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 37));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 47));

        let pos4_decl = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0, SemanticName: b"SV_Position\0".as_ptr(), SemanticIndex: 0,
            StartComponent: 0, ComponentCount: 4, OutputSlot: 0,
        };

        // ------------------------------------------------------------------
        // Finding 8.4: DXBC lacking SHEX/SHDR/DXIL MUST be rejected with E_INVALIDARG!
        // ------------------------------------------------------------------
        let pos_osgn = build_sig_chunk(false, &[(0, "SV_Position", 0, 1, 0, 0x0f, 0x00)]);
        let no_prog_dxbc = dxil_metal::dxbc::build_container(&[(*b"OSGN", &pos_osgn)]);
        let mut bad_gs: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, no_prog_dxbc.as_ptr() as *const c_void, no_prog_dxbc.len(),
                &pos4_decl, 1, std::ptr::null(), 0, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut bad_gs,
            ),
            E_INVALIDARG
        );

        // ------------------------------------------------------------------
        // Finding 1 + 8.2 + 8.3:
        // - GS ISGN has SV_PrimitiveID & SV_GSInstanceID at register = u32::MAX (real FXC encoding!)
        // - GS OSGN has SV_Position at reg 0 AND SV_Depth at register = u32::MAX
        // - Targeting SV_Depth in SO returns E_INVALIDARG (cannot collide with gap sentinel)
        // - Executing GS across DrawInstanced(2, 2, 0, 0) does NOT OOM, outputs SV_PrimitiveID = [0, 1, 0, 1]
        //   (resetting per instance!), AND stride = 24 (> 16B payload) preserves trailing 0xDEAD_BEEF padding!
        // ------------------------------------------------------------------
        let gs_isgn_sv = build_sig_chunk(false, &[
            (0, "SV_Position", 0, 1, 0, 0x0f, 0x0f),
            (0, "SV_PrimitiveID", 0, 7, u32::MAX, 0x01, 0x01),
            (0, "SV_GSInstanceID", 0, 8, u32::MAX, 0x01, 0x01),
        ]);
        let gs_osgn_sv = build_sig_chunk(false, &[
            (0, "SV_Position", 0, 1, 0, 0x0f, 0x00),
            (0, "SV_Depth", 0, 0, u32::MAX, 0x01, 0x00),
        ]);
        #[rustfmt::skip]
        let prim_gs_shex = build_shex(0x0002_0050, &[
            0x0100_085d, // dcl_inputprimitive point
            0x0100_085c, // dcl_outputtopology pointlist
            0x0200_005e, 1, // dcl_maxout 1
            0x0200_0068, 1, // dcl_temps 1
            0x0400_005f, 0x0020_10f2, 1, 0, // dcl_input v[1][0].xyzw
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            0x0600_0036, 0x0010_00f2, 0, 0x0020_1e46, 0, 0, // mov r0, v[0][0]
            0x0400_0056, 0x0010_0022, 0, 0x0000_b001,       // utof r0.y, vPrim
            0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,    // mov o0, r0
            0x0100_0013, // emit
            0x0100_003e,
        ]);
        let prim_gs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &gs_isgn_sv), (*b"OSGN", &gs_osgn_sv), (*b"SHEX", &prim_gs_shex),
        ]);

        // Reject SO entry targeting SV_Depth (register == u32::MAX)!
        let depth_decl = D3D11_SO_DECLARATION_ENTRY {
            Stream: 0, SemanticName: b"SV_Depth\0".as_ptr(), SemanticIndex: 0,
            StartComponent: 0, ComponentCount: 1, OutputSlot: 0,
        };
        assert_eq!(
            create_gs_so(
                dev, prim_gs_bc.as_ptr() as *const c_void, prim_gs_bc.len(),
                &depth_decl, 1, std::ptr::null(), 0, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut bad_gs,
            ),
            E_INVALIDARG
        );

        // Stride = 24B (> 16B SV_Position payload), NO explicit NULL gap entry -> trailing 8B must be preserved!
        let stride24 = 24u32;
        let mut prim_gs: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, prim_gs_bc.as_ptr() as *const c_void, prim_gs_bc.len(),
                &pos4_decl, 1, &stride24, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut prim_gs,
            ),
            S_OK
        );

        let vs_pass_bc = sm5_vs_passthrough();
        let mut vs_pass: *mut c_void = std::ptr::null_mut();
        let mut il_pos: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, vs_pass_bc.as_ptr() as *const c_void, vs_pass_bc.len(), std::ptr::null_mut(), &mut vs_pass), S_OK);
        let ie_pos = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: b"POSITION\0".as_ptr(), SemanticIndex: 0, Format: 2, InputSlot: 0,
            AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
        };
        assert_eq!(create_il(dev, &ie_pos, 1, vs_pass_bc.as_ptr() as *const c_void, vs_pass_bc.len(), &mut il_pos), S_OK);

        let pts: [[f32; 4]; 2] = [[11.0, 0.0, 0.0, 1.0], [22.0, 0.0, 0.0, 1.0]];
        let vb_d = D3D11_BUFFER_DESC { ByteWidth: 32, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let vb_i = D3D11_SUBRESOURCE_DATA { pSysMem: pts.as_ptr() as *const c_void, SysMemPitch: 32, SysMemSlicePitch: 32 };
        let pad_seed = [0xDEAD_BEEFu32; 32];
        let so_d = D3D11_BUFFER_DESC { ByteWidth: 128, Usage: usage::DEFAULT, BindFlags: bind_flag::STREAM_OUTPUT, ..Default::default() };
        let so_i = D3D11_SUBRESOURCE_DATA { pSysMem: pad_seed.as_ptr() as *const c_void, SysMemPitch: 128, SysMemSlicePitch: 128 };
        let stg_d = D3D11_BUFFER_DESC { ByteWidth: 128, Usage: usage::STAGING, BindFlags: 0, CPUAccessFlags: cpu_access::READ, ..Default::default() };
        let (mut vb, mut so_buf, mut stg) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &vb_d, &vb_i, &mut vb), S_OK);
        assert_eq!(create_buf(dev, &so_d, &so_i, &mut so_buf), S_OK);
        assert_eq!(create_buf(dev, &stg_d, std::ptr::null(), &mut stg), S_OK);

        let stride16 = 16u32;
        let zero = 0u32;
        ia_set_il(ctx, il_pos);
        ia_set_vbs(ctx, 0, 1, &vb, &stride16, &zero);
        ia_set_topo(ctx, topology::POINTLIST);
        vs_set(ctx, vs_pass, std::ptr::null(), 0);
        gs_set(ctx, prim_gs, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_buf, &zero);
        draw_inst(ctx, 2, 2, 0, 0);

        copy_res(ctx, stg, so_buf);
        let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let mut w_out = [0u32; 24];
        std::ptr::copy_nonoverlapping(m.pData as *const u8, w_out.as_mut_ptr() as *mut u8, 96);
        unmap_fn(ctx, stg, 0);
        // 4 emitted records (6 dwords each): inst0=(p0->prim0, p1->prim1), inst1=(p0->prim0, p1->prim1)!
        let expected_prim_ids = [0.0f32, 1.0, 0.0, 1.0];
        for (rec, &exp_pid) in expected_prim_ids.iter().enumerate() {
            let b = rec * 6;
            assert_eq!(f32::from_bits(w_out[b + 1]), exp_pid, "SV_PrimitiveID must reset per instance (rec {rec})");
            assert_eq!(w_out[b + 4], 0xDEAD_BEEF, "trailing stride pad dword 4 must be preserved");
            assert_eq!(w_out[b + 5], 0xDEAD_BEEF, "trailing stride pad dword 5 must be preserved");
        }

        // ------------------------------------------------------------------
        // Finding 6: IndexedStrip with short IB (6 bytes < 16B READBACK pad) & count=6
        //            must ONLY scan the 6 real bytes (3 verts, 1 tri), NOT zero-padded bytes 6..16!
        // ------------------------------------------------------------------
        let short_ib_data: [u16; 3] = [0, 1, 2];
        let short_ib_d = D3D11_BUFFER_DESC { ByteWidth: 6, Usage: usage::DEFAULT, BindFlags: bind_flag::INDEX_BUFFER, ..Default::default() };
        let short_ib_i = D3D11_SUBRESOURCE_DATA { pSysMem: short_ib_data.as_ptr() as *const c_void, SysMemPitch: 6, SysMemSlicePitch: 6 };
        let mut short_ib: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_buf(dev, &short_ib_d, &short_ib_i, &mut short_ib), S_OK);
        let mut pass_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            create_gs_so(
                dev, vs_pass_bc.as_ptr() as *const c_void, vs_pass_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut pass_gs_so,
            ),
            S_OK
        );
        let mut q_pipe: *mut c_void = std::ptr::null_mut();
        let qd_pipe = D3D11_QUERY_DESC { Query: query_kind::PIPELINE_STATISTICS, MiscFlags: 0 };
        assert_eq!(create_query(dev, &qd_pipe, &mut q_pipe), S_OK);

        ia_set_ib(ctx, short_ib, 57, 0);
        ia_set_topo(ctx, topology::TRIANGLESTRIP);
        gs_set(ctx, pass_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_buf, &zero);
        begin_q(ctx, q_pipe);
        draw_indexed(ctx, 6, 0, 0); // requests 12B from 6B IB -> must clamp to 6B (3 indices = 1 tri)!
        end_q(ctx, q_pipe);

        let stat_sz = std::mem::size_of::<D3D11_QUERY_DATA_PIPELINE_STATISTICS>() as u32;
        let mut pstats = D3D11_QUERY_DATA_PIPELINE_STATISTICS::default();
        assert_eq!(get_data(ctx, q_pipe, &mut pstats as *mut _ as *mut c_void, stat_sz, 0), S_OK);
        assert_eq!(pstats.IAVertices, 3, "short 6B IB must not count padded bytes 6..16 as phantom 0u16 indices");
        assert_eq!(pstats.IAPrimitives, 1);

        // ------------------------------------------------------------------
        // Finding 8.5: 1-byte (`R8_UINT=62`) and 2-byte (`R16_UINT=57`) formats in
        //              APPEND_ALIGNED_ELEMENT InputLayout + typed `R8_UINT` buffer SRV `ld`!
        // ------------------------------------------------------------------
        #[rustfmt::skip]
        let small_fmt_vs_shex = build_shex(0x0001_0050, &[
            0x0200_0068, 2, // dcl_temps 2
            0x0300_005f, 0x0010_1012, 0, // dcl_input v0.x (BYTE_A: R8_UINT)
            0x0300_005f, 0x0010_1012, 1, // dcl_input v1.x (SHORT_B: R16_UINT)
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
            0x0500_0056, 0x0010_2012, 0, 0x0010_100a, 0, // utof o0.x, v0.x
            0x0500_0056, 0x0010_2022, 0, 0x0010_100a, 1, // utof o0.y, v1.x
            // Load element index 1 from typed R8_UINT buffer SRV t0!
            0x0800_0036, 0x0010_00f2, 0, 0x0000_4002, 1, 0, 0, 0, // mov r0, l(1,0,0,0)
            0x0700_002d, 0x0010_00f2, 1, 0x0010_0e46, 0, 0x0010_7e46, 0, // ld r1, r0, t0
            0x0500_0056, 0x0010_2042, 0, 0x0010_000a, 1, // utof o0.z, r1.x
            0x0500_0036, 0x0010_2082, 0, 0x0000_4001, 0x3f80_0000, // mov o0.w, l(1.0)
            0x0100_003e,
        ]);
        let sf_isgn = build_sig_chunk(false, &[
            (0, "TEXCOORD", 0, 0, 0, 0x1, 0x1),
            (0, "TEXCOORD", 1, 0, 1, 0x1, 0x1),
        ]);
        let sf_vs_bc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &sf_isgn), (*b"OSGN", &pos_osgn), (*b"SHEX", &small_fmt_vs_shex),
        ]);
        let mut sf_vs: *mut c_void = std::ptr::null_mut();
        let mut sf_il: *mut c_void = std::ptr::null_mut();
        let mut sf_gs_so: *mut c_void = std::ptr::null_mut();
        assert_eq!(create_vs(dev, sf_vs_bc.as_ptr() as *const c_void, sf_vs_bc.len(), std::ptr::null_mut(), &mut sf_vs), S_OK);
        // Pack R8_UINT (offset 0, 1 byte) + R16_UINT (APPEND_ALIGNED_ELEMENT -> offset 1, 2 bytes)!
        let sf_ies = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: b"TEXCOORD\0".as_ptr(), SemanticIndex: 0, Format: 62, // R8_UINT
                InputSlot: 0, AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0,
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: b"TEXCOORD\0".as_ptr(), SemanticIndex: 1, Format: 57, // R16_UINT
                InputSlot: 0, AlignedByteOffset: u32::MAX, InputSlotClass: 0, InstanceDataStepRate: 0,
            },
        ];
        assert_eq!(create_il(dev, sf_ies.as_ptr(), 2, sf_vs_bc.as_ptr() as *const c_void, sf_vs_bc.len(), &mut sf_il), S_OK);
        assert_eq!(
            create_gs_so(
                dev, sf_vs_bc.as_ptr() as *const c_void, sf_vs_bc.len(),
                &pos4_decl, 1, &stride16, 1, D3D11_SO_NO_RASTERIZED_STREAM,
                std::ptr::null_mut(), &mut sf_gs_so,
            ),
            S_OK
        );

        // Packed 4B vertex: byte 0 = 42u8, bytes 1..3 = 1000u16 LE (0x03E8 -> [0xE8, 0x03]), byte 3 = 0.
        let packed_vb: [u8; 4] = [42, 0xE8, 0x03, 0];
        let pvb_d = D3D11_BUFFER_DESC { ByteWidth: 4, Usage: usage::DEFAULT, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() };
        let pvb_i = D3D11_SUBRESOURCE_DATA { pSysMem: packed_vb.as_ptr() as *const c_void, SysMemPitch: 4, SysMemSlicePitch: 4 };
        // Typed R8_UINT SRV buffer: [7u8, 99u8, 123u8, 200u8] -> index 1 MUST decode 99 (NOT byte 4 = 0!).
        let srv_bytes: [u8; 4] = [7, 99, 123, 200];
        let sbuf_d = D3D11_BUFFER_DESC { ByteWidth: 4, Usage: usage::DEFAULT, BindFlags: bind_flag::SHADER_RESOURCE, ..Default::default() };
        let sbuf_i = D3D11_SUBRESOURCE_DATA { pSysMem: srv_bytes.as_ptr() as *const c_void, SysMemPitch: 4, SysMemSlicePitch: 4 };
        let (mut pvb, mut sbuf, mut srv_r8) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &pvb_d, &pvb_i, &mut pvb), S_OK);
        assert_eq!(create_buf(dev, &sbuf_d, &sbuf_i, &mut sbuf), S_OK);
        let srv_d = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: 62, // R8_UINT
            ViewDimension: srv_dim::BUFFER,
            u: [0, 4, 0, 0], // FirstElement=0, NumElements=4
        };
        assert_eq!(create_srv(dev, sbuf, &srv_d, &mut srv_r8), S_OK);

        let stride4 = 4u32;
        ia_set_il(ctx, sf_il);
        ia_set_vbs(ctx, 0, 1, &pvb, &stride4, &zero);
        ia_set_topo(ctx, topology::POINTLIST);
        vs_set(ctx, sf_vs, std::ptr::null(), 0);
        vs_set_srvs(ctx, 0, 1, &srv_r8);
        gs_set(ctx, sf_gs_so, std::ptr::null(), 0);
        so_set_targets(ctx, 1, &so_buf, &zero);
        draw_fn(ctx, 1, 0);

        copy_res(ctx, stg, so_buf);
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut m), S_OK);
        let sf_out = std::ptr::read_unaligned(m.pData as *const [f32; 4]);
        unmap_fn(ctx, stg, 0);
        assert_eq!(sf_out, [42.0, 1000.0, 99.0, 1.0], "1-byte R8_UINT & 2-byte R16_UINT must not inflate to 4B");

        com_release(srv_r8);
        com_release(sbuf);
        com_release(pvb);
        com_release(sf_gs_so);
        com_release(sf_il);
        com_release(sf_vs);
        com_release(q_pipe);
        com_release(pass_gs_so);
        com_release(short_ib);
        com_release(stg);
        com_release(so_buf);
        com_release(vb);
        com_release(il_pos);
        com_release(vs_pass);
        com_release(prim_gs);
        com_release(ctx);
        com_release(dev);
    }
}

/// Review fix 1: `update_const_regs` must invalidate `ops[1]` when `ops[0]` is `RT_NULL`
/// (e.g. `imul null, r0.y, v0.x, l(1)`), without losing unaffected channels like `r0.x`.
#[test]
fn sm5_update_const_regs_invalidates_second_dst_when_first_is_null() {
    let ifce_chunk = sm5::build_ifce_chunk(&[("MulMat", 0, 4, 1, 0)], &[], &[(1, &[0], &[0])]);
    let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
    let inst = sm5::BoundClassInstance {
        type_name: "MulMat".into(),
        cb_slot: 1,
        cb_vec_offset: 2,
        base_texture: 0,
        base_sampler: 0,
    };

    // Case A: `mov r0, this[0]` sets r0.x=1 (cb_slot) and r0.y=2 (cb_vec_offset);
    // `imul null, r0.y, v0.x, l(1)` overwrites r0.y via ops[1] while ops[0]==RT_NULL.
    // Subsequent `cb[r0.x][r0.y]` must fold r0.x->1 but keep r0.y dynamic (NOT stale 2!).
    #[rustfmt::skip]
    let cb_shex = build_shex(0x0000_0050, &[
        0x0200_0068, 1, // dcl_temps 1
        0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0, // fcall fp0[0][0]
        0x0100_003e,
        // label fb0:
        0x0300_002c, 0x0011_1000, 0,
        0x0500_0036, 0x0010_00f2, 0, 0x0011_de46, 0, // mov r0.xyzw, this[0].xyzw
        0x0800_0026, 0x0000_d000, 0x0010_0022, 0, 0x0010_100a, 0, 0x0000_4001, 1, // imul null, r0.y, v0.x, l(1)
        0x0800_0036, 0x0010_20f2, 0, 0x04a0_8e46, 0x0010_000a, 0, 0x0010_001a, 0, // mov o0, cb[r0.x][r0.y]
        0x0100_003e,
    ]);
    let cb_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &isgn),
        (*b"OSGN", &osgn_one_rt()),
        (*b"IFCE", &ifce_chunk),
        (*b"SHEX", &cb_shex),
    ]);
    let meta = sm5::parse_ifce(&cb_dxbc).unwrap().unwrap();
    let spec = sm5::specialize_linked_sm5(&cb_dxbc, &meta, &[Some(inst.clone())])
        .expect("cb[r0.x][r0.y] must specialize with static cb1 and dynamic r0.y");
    let parsed = sm5::ParsedShader::parse(&spec).expect("parse specialized imul-null shader");

    let mut cb1 = vec![0u8; 4 * 16];
    for (vi, val) in [(0usize, 10.0f32), (1, 15.0), (2, 20.0), (3, 30.0)] {
        let vec4 = [val, 0.0, 0.0, 1.0];
        for (c, &f) in vec4.iter().enumerate() {
            cb1[vi * 16 + c * 4..vi * 16 + (c + 1) * 4].copy_from_slice(&f.to_le_bytes());
        }
    }
    let mut vm_cbs: Vec<Option<(Vec<u8>, u32)>> = vec![None; 14];
    vm_cbs[1] = Some((cb1, 0));
    let vm_srvs: Vec<Option<sm5::VmSrv>> = vec![None; 16];
    let vm_res = sm5::VmResources { cbs: &vm_cbs, srvs: &vm_srvs };

    for (runtime_idx, expected) in [(0u32, 10.0f32), (3, 30.0)] {
        let mut vm = sm5::VmState::new(&parsed);
        vm.inputs_1d[0][0] = runtime_idx;
        vm.execute(&parsed, &vm_res).unwrap();
        assert_eq!(
            f32::from_bits(vm.outputs[0][0]),
            expected,
            "imul null, r0.y must invalidate constant-tracked r0.y instead of folding stale cb1[2]"
        );
    }

    // Case B: `imul null, r0.z, v0.x, l(1)` invalidates constant-tracked base_texture in r0.z,
    // so subsequent `ld o0, l(0), t[r0.z]` must fail specialization rather than folding to stale t0.
    #[rustfmt::skip]
    let tex_shex = build_shex(0x0000_0050, &[
        0x0200_0068, 1,
        0x0300_0062, 0x0010_1012, 0,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0,
        0x0100_003e,
        // label fb0:
        0x0300_002c, 0x0011_1000, 0,
        0x0500_0036, 0x0010_00f2, 0, 0x0011_de46, 0, // mov r0, this[0]
        0x0800_0026, 0x0000_d000, 0x0010_0042, 0, 0x0010_100a, 0, 0x0000_4001, 1, // imul null, r0.z, v0.x, l(1)
        0x0b00_002d, 0x0010_20f2, 0, 0x0000_4002, 0, 0, 0, 0, 0x0090_7e46, 0x0010_002a, 0, // ld o0, l(0), t[r0.z]
        0x0100_003e,
    ]);
    let tex_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &isgn),
        (*b"OSGN", &osgn_one_rt()),
        (*b"IFCE", &ifce_chunk),
        (*b"SHEX", &tex_shex),
    ]);
    let tex_meta = sm5::parse_ifce(&tex_dxbc).unwrap().unwrap();
    assert!(
        sm5::specialize_linked_sm5(&tex_dxbc, &tex_meta, &[Some(inst)]).is_err(),
        "t[r0.z] after `imul null, r0.z, ...` must be rejected as unresolved dynamic texture index"
    );
}

/// Review fix 2: `VmState::write_dst_u32` drops OOB `RT_INDEXABLE_TEMP` writes (such as
/// `x0[0xFFFF_FFFF]`) without growing `x_temps`, enforces caps on `RT_TEMP` (4096) and
/// `RT_OUTPUT` (64), and returns `Err` instead of panicking on missing `dst.indices`.
#[test]
fn sm5_vm_write_dst_bounds_and_indexable_temp_oob_drop() {
    let empty_res = sm5::VmResources { cbs: &[], srvs: &[] };
    let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
    let osgn2 = build_sig_chunk(
        false,
        &[
            (0, "SV_Target", 0, 0, 0, 0xf, 0x0),
            (0, "SV_Target", 1, 0, 1, 0xf, 0x0),
        ],
    );

    // 1. Dynamic & immediate `x0[0xFFFF_FFFF]` (and undeclared `x5[0]`) writes must be silently dropped!
    #[rustfmt::skip]
    let x_shex = build_shex(0x0000_0050, &[
        0x0200_0068, 1,             // dcl_temps 1
        0x0400_0069, 0, 4, 4,       // dcl_indexableTemp x0[4], 4
        0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw
        // mov x0[1].xyzw, l(42.0, 0, 0, 1.0)
        0x0900_0036, 0x0020_30f2, 0, 1, 0x0000_4002, 0x4228_0000, 0, 0, 0x3f80_0000,
        // mov r0.x, v0.x (runtime 0xFFFF_FFFF)
        0x0500_0036, 0x0010_0012, 0, 0x0010_100a, 0,
        // mov x0[r0.x].xyzw, l(999.0, 0, 0, 1.0) -> dynamic OOB write drop
        0x0a00_0036, 0x0420_30f2, 0, 0x0010_000a, 0, 0x0000_4002, 0x4479_c000, 0, 0, 0x3f80_0000,
        // mov x0[0xFFFF_FFFF].xyzw, l(777.0, 0, 0, 1.0) -> immediate OOB write drop
        0x0900_0036, 0x0020_30f2, 0, 0xFFFF_FFFF, 0x0000_4002, 0x4442_4000, 0, 0, 0x3f80_0000,
        // mov x5[0].xyzw, l(555.0, 0, 0, 1.0) -> undeclared x# array write drop
        0x0900_0036, 0x0020_30f2, 5, 0, 0x0000_4002, 0x440a_c000, 0, 0, 0x3f80_0000,
        // mov o0.xyzw, x0[1].xyzw
        0x0600_0036, 0x0010_20f2, 0, 0x0020_3e46, 0, 1,
        // mov o1.xyzw, x0[r0.x].xyzw
        0x0700_0036, 0x0010_20f2, 1, 0x0420_3e46, 0, 0x0010_000a, 0,
        0x0100_003e,
    ]);
    let x_dxbc = dxil_metal::dxbc::build_container(&[
        (*b"ISGN", &isgn),
        (*b"OSGN", &osgn2),
        (*b"SHEX", &x_shex),
    ]);
    let parsed = sm5::ParsedShader::parse(&x_dxbc).expect("parse indexableTemp shader");
    let mut vm = sm5::VmState::new(&parsed);
    vm.inputs_1d[0][0] = 0xFFFF_FFFF;
    vm.execute(&parsed, &empty_res)
        .expect("OOB x0[0xFFFF_FFFF] write must drop cleanly without OOM");
    assert_eq!(vm.x_temps.len(), 1, "undeclared x5 must not be allocated");
    assert_eq!(vm.x_temps[&0].len(), 4, "x0 must remain at declared length 4");
    assert_eq!(f32::from_bits(vm.outputs[0][0]), 42.0, "in-bounds x0[1] must be preserved");
    assert_eq!(vm.outputs[1], [0, 0, 0, 0], "OOB x0[0xFFFF_FFFF] read must return zero");

    // 2. Writes past RT_TEMP (4096) and RT_OUTPUT (64) caps, or with missing indices, return Err.
    for (label, body) in [
        ("r4096", &[0x0500_0036u32, 0x0010_0012, 4096, 0x0000_4001, 1, 0x0100_003e][..]),
        ("o64", &[0x0500_0036u32, 0x0010_2012, 64, 0x0000_4001, 1, 0x0100_003e][..]),
        ("missing_r_idx", &[0x0400_0036u32, 0x0000_0012, 0x0000_4001, 1, 0x0100_003e][..]),
    ] {
        let shex = build_shex(0x0000_0050, body);
        let dxbc = dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &EMPTY_SIG),
            (*b"OSGN", &osgn_one_rt()),
            (*b"SHEX", &shex),
        ]);
        let p = sm5::ParsedShader::parse(&dxbc).unwrap();
        let mut st = sm5::VmState::new(&p);
        assert!(
            st.execute(&p, &empty_res).is_err(),
            "SM5 VM write_dst_u32 case {label} must return Err without OOM or panic"
        );
    }
}

/// Review fix 3: `assemble_so_primitives` and `scan_indexed_strip_snapshot` must clamp
/// pre-allocation and iteration to `ib.len() / step` when `indexed == true` so an oversized
/// guest/indirect `count` like `0x7FFF_FFFF` against a small IB never OOM-aborts.
#[test]
fn assemble_so_primitives_and_strip_scan_clamp_oversized_indexed_count() {
    // 6-byte R16_UINT IB: [0, 1, 2] -> 1 triangle strip primitive (3 verts).
    let ib16: Vec<u8> = [0u16, 1, 2].iter().flat_map(|v| v.to_le_bytes()).collect();
    let (vpp16, verts16) = context::assemble_so_primitives(
        topology::TRIANGLESTRIP,
        0x7FFF_FFFF,
        true,
        0,
        0,
        Some(&ib16),
        57, // DXGI_FORMAT_R16_UINT
        false,
    );
    assert_eq!(vpp16, 3);
    assert_eq!(verts16.len(), 3);
    assert_eq!(
        [verts16[0].vb_idx, verts16[1].vb_idx, verts16[2].vb_idx],
        [0, 1, 2]
    );
    assert_eq!(
        context::scan_indexed_strip_snapshot(&ib16, 57, 0x7FFF_FFFF, topology::TRIANGLESTRIP),
        (3, 1)
    );

    // 16-byte R32_UINT IB: [0, 1, 2, 0xFFFF_FFFF (strip cut)] -> 3 non-cut verts, 1 primitive.
    let ib32: Vec<u8> = [0u32, 1, 2, 0xFFFF_FFFF]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let (vpp32, verts32) = context::assemble_so_primitives(
        topology::TRIANGLESTRIP,
        u32::MAX,
        true,
        0,
        0,
        Some(&ib32),
        42, // DXGI_FORMAT_R32_UINT
        false,
    );
    assert_eq!(vpp32, 3);
    assert_eq!(verts32.len(), 3);
    assert_eq!(
        context::scan_indexed_strip_snapshot(&ib32, 42, u32::MAX, topology::TRIANGLESTRIP),
        (3, 1)
    );

    // Indexed draw with None IB slice and huge count must return empty without pre-allocating.
    let (vpp_none, verts_none) = context::assemble_so_primitives(
        topology::TRIANGLESTRIP,
        0x7FFF_FFFF,
        true,
        0,
        0,
        None,
        57,
        false,
    );
    assert_eq!(vpp_none, 0);
    assert!(verts_none.is_empty());
}

/// Review fix 4: `specialize_linked_sm5` must reject `dcl_temps > 4096` and must fail with
/// `Err` if allocating a `ret_flag_reg` for a nested `ret`/`retc` would exceed 4096 temps.
#[test]
fn sm5_specialize_rejects_dcl_temps_over_4096_and_ret_flag_overflow() {
    let ifce_b = sm5::build_ifce_chunk(&[("TempCap", 0, 0, 0, 0)], &[], &[(1, &[0], &[0])]);
    let isgn = build_sig_chunk(false, &[(0, "TEXCOORD", 0, 0, 0, 0x1, 0x1)]);
    let inst = sm5::BoundClassInstance {
        type_name: "TempCap".into(),
        cb_slot: 0,
        cb_vec_offset: 0,
        base_texture: 0,
        base_sampler: 0,
    };

    let build_nested_ret_dxbc = |temp_count: u32, nested_ret: bool| -> Vec<u8> {
        let mut words = vec![
            0x0200_0068, temp_count, // dcl_temps <temp_count>
            0x0300_0062, 0x0010_1012, 0, // dcl_input_ps v0.x
            0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
            0x0200_0090, 0,
            0x0400_0091, 0, 1, 0,
            0x0500_0092, 0, 1, (1u32 << 16) | 1, 0,
            0x0500_0078, 0, 0x0021_3000, 0, 0, // fcall fp0[0][0]
            0x0100_003e,
            // label fb0:
            0x0300_002c, 0x0011_1000, 0,
        ];
        if nested_ret {
            words.extend_from_slice(&[
                0x0100_0030, // loop
                0x0304_003f, 0x0010_100a, 0, // retc_nz v0.x
                0x0100_0002, // break
                0x0100_0016, // endloop
            ]);
        }
        words.push(0x0100_003e); // ret
        let shex = build_shex(0x0000_0050, &words);
        dxil_metal::dxbc::build_container(&[
            (*b"ISGN", &isgn),
            (*b"OSGN", &osgn_one_rt()),
            (*b"IFCE", &ifce_b),
            (*b"SHEX", &shex),
        ])
    };

    // 1. `dcl_temps 4097` and `dcl_temps u32::MAX` must be rejected with Err.
    for bad_tc in [4097u32, u32::MAX] {
        let dxbc = build_nested_ret_dxbc(bad_tc, false);
        let meta = sm5::parse_ifce(&dxbc).unwrap().unwrap();
        assert!(
            sm5::specialize_linked_sm5(&dxbc, &meta, &[Some(inst.clone())]).is_err(),
            "dcl_temps {bad_tc} must be rejected"
        );
    }

    // 2. `dcl_temps 4096` + nested `retc` inside loop needs 4097 temps -> must return Err!
    let overflow_dxbc = build_nested_ret_dxbc(4096, true);
    let overflow_meta = sm5::parse_ifce(&overflow_dxbc).unwrap().unwrap();
    assert!(
        sm5::specialize_linked_sm5(&overflow_dxbc, &overflow_meta, &[Some(inst.clone())]).is_err(),
        "allocating ret_flag_reg when dcl_temps == 4096 must return Err instead of emitting dcl_temps 4097"
    );

    // 3. `dcl_temps 4095` + nested `retc` inside loop -> allocates r4095, emits valid `dcl_temps 4096`.
    let boundary_dxbc = build_nested_ret_dxbc(4095, true);
    let boundary_meta = sm5::parse_ifce(&boundary_dxbc).unwrap().unwrap();
    let spec_4095 = sm5::specialize_linked_sm5(&boundary_dxbc, &boundary_meta, &[Some(inst.clone())])
        .expect("dcl_temps 4095 + 1 ret_flag_reg should fit at exact SM5 limit 4096");
    assert_eq!(sm5::ParsedShader::parse(&spec_4095).unwrap().temp_count, 4096);

    // 4. `dcl_temps 4096` without nested `ret`/`retc` stays valid at 4096.
    let exact_dxbc = build_nested_ret_dxbc(4096, false);
    let exact_meta = sm5::parse_ifce(&exact_dxbc).unwrap().unwrap();
    let spec_4096 = sm5::specialize_linked_sm5(&exact_dxbc, &exact_meta, &[Some(inst)])
        .expect("dcl_temps 4096 without nested ret should succeed");
    assert_eq!(sm5::ParsedShader::parse(&spec_4096).unwrap().temp_count, 4096);
}

#[test]
fn d3d11_options2_reports_hardware_rovs_support() {
    let Some(mtl_dev) = d3d12_metal::metal::device() else {
        return;
    };
    let expected_rovs = u32::from(mtl_dev.supports_raster_order_groups());
    unsafe {
        let (dev, ctx) = make_test_device();
        let mut opts2 = [0u32; 8];
        let check: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, u32) -> HRESULT =
            std::mem::transmute(vtbl_slot(dev, 33));
        let hr = check(
            dev,
            types::feature::D3D11_OPTIONS2,
            opts2.as_mut_ptr() as *mut c_void,
            32,
        );
        assert_eq!(hr, S_OK);
        assert_eq!(opts2[1], 1, "TypedUAVLoadAdditionalFormats must be TRUE");
        assert_eq!(opts2[2], expected_rovs, "ROVsSupported must match hardware ROG capability");
        assert_eq!(opts2[7], 1, "UnifiedMemoryArchitecture must be TRUE on Apple Silicon");
        let rel_ctx: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(vtbl_slot(ctx, 2));
        let rel_dev: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(vtbl_slot(dev, 2));
        rel_ctx(ctx);
        rel_dev(dev);
    }
}

#[test]
fn d3dcompile_hlsl_vs_ps_and_cs_counter_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let compile = |src: &str, entry: &str, target: &str| -> Vec<u8> {
        let ce = std::ffi::CString::new(entry).unwrap();
        let ct = std::ffi::CString::new(target).unwrap();
        let mut code: *mut c_void = std::ptr::null_mut();
        let mut err: *mut c_void = std::ptr::null_mut();
        unsafe {
            let hr = crate::misc::d3dcompiler_47::D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                b"gpu_test.hlsl\0".as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                ce.as_ptr().cast(),
                ct.as_ptr().cast(),
                0,
                0,
                &mut code,
                &mut err,
            );
            let read_blob = |b: *mut c_void| -> Vec<u8> {
                let ptr_fn: unsafe extern "win64" fn(*mut c_void) -> *const u8 = std::mem::transmute(vtbl_slot(b, 3));
                let sz_fn: unsafe extern "win64" fn(*mut c_void) -> usize = std::mem::transmute(vtbl_slot(b, 4));
                let out = std::slice::from_raw_parts(ptr_fn(b), sz_fn(b)).to_vec();
                crate::com::com_call_release(b);
                out
            };
            let diag = if err.is_null() { String::new() } else { String::from_utf8_lossy(&read_blob(err)).into_owned() };
            assert_eq!(hr, S_OK, "D3DCompile({entry}, {target}) failed: {diag}");
            read_blob(code)
        }
    };

    let prev = std::env::var_os("PORT_HLSL_COMPILER");
    std::env::set_var("PORT_HLSL_COMPILER", "native");
    let vs_hlsl = r#"
cbuffer CB : register(b0) { float4x4 m; float4 tint; };
static const float2 kPos[3] = { float2(-1, -1), float2(-1, 3), float2(3, -1) };
struct Out { float4 pos : SV_Position; float4 col : COLOR0; };
Out VSMain(uint vid : SV_VertexID) {
    Out o;
    o.pos = float4(kPos[vid], 0.0f, 1.0f);
    o.col = mul(m, tint);
    return o;
}
"#;
    let ps_hlsl = r#"
float4 PSMain(float4 pos : SV_Position, float4 col : COLOR0) : SV_Target0 {
    return col;
}
"#;
    let cs_hlsl = r#"
RWStructuredBuffer<uint> gOut : register(u0);
[numthreads(4, 1, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    uint slot = gOut.IncrementCounter();
    gOut[slot] = tid.x + 100u;
}
"#;
    let vs_bc = compile(vs_hlsl, "VSMain", "vs_5_0");
    let ps_bc = compile(ps_hlsl, "PSMain", "ps_5_0");
    let cs_bc = compile(cs_hlsl, "CSMain", "cs_5_0");
    match prev {
        Some(v) => std::env::set_var("PORT_HLSL_COMPILER", v),
        None => std::env::remove_var("PORT_HLSL_COMPILER"),
    }

    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let create_uav: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 8));
        let create_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 9));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 15));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 18));
        let vs_set_cbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 7));
        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 11));
        let draw: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let om_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 33));
        let dispatch: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 41));
        let rs_vps: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) = std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 47));
        let copy_cnt: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 49));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) = std::mem::transmute(vtbl_slot(ctx, 50));
        let cs_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 69));

        // 1. VS+PS draw with column-major matrix scaling [2, 3, 4, 1] and translation/mix to test transpose!
        // Column-major matrix M whose col 0 = (0.5, 0, 0, 0), col 1 = (0.25, 0.5, 0, 0), col 2 = (0, 0, 0.5, 0), col 3 = (0, 0, 0, 1).
        // With tint = (0.5, 1.0, 0.5, 1.0): mul(M, tint) = (0.5*0.5 + 0.25*1.0, 0.5*1.0, 0.5*0.5, 1.0) = (0.5, 0.5, 0.25, 1.0).
        let cb_data: [f32; 20] = [
            0.5, 0.0, 0.0, 0.0,
            0.25, 0.5, 0.0, 0.0,
            0.0, 0.0, 0.5, 0.0,
            0.0, 0.0, 0.0, 1.0,
            0.5, 1.0, 0.5, 1.0,
        ];
        let mut cb: *mut c_void = std::ptr::null_mut();
        let cb_desc = D3D11_BUFFER_DESC { ByteWidth: 80, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() };
        let cb_init = D3D11_SUBRESOURCE_DATA { pSysMem: cb_data.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
        assert_eq!(create_buf(dev, &cb_desc, &cb_init, &mut cb), S_OK);
        let mut rt_desc = D3D11_TEXTURE2D_DESC { Width: 4, Height: 4, MipLevels: 1, ArraySize: 1, Format: 2, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage::DEFAULT, BindFlags: bind_flag::RENDER_TARGET, CPUAccessFlags: 0, MiscFlags: 0 };
        let (mut rt, mut stg, mut rtv) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex(dev, &rt_desc, std::ptr::null(), &mut rt), S_OK);
        rt_desc.Usage = usage::STAGING;
        rt_desc.BindFlags = 0;
        rt_desc.CPUAccessFlags = cpu_access::READ;
        assert_eq!(create_tex(dev, &rt_desc, std::ptr::null(), &mut stg), S_OK);
        assert_eq!(create_rtv(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        let (mut vs, mut ps, mut cs) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_vs(dev, vs_bc.as_ptr().cast(), vs_bc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_bc.as_ptr().cast(), ps_bc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        assert_eq!(create_cs(dev, cs_bc.as_ptr().cast(), cs_bc.len(), std::ptr::null_mut(), &mut cs), S_OK);
        clear_rtv(ctx, rtv, &[0.125, 0.0, 0.0, 0.0]);
        let vp = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_vps(ctx, 1, &vp);
        om_rts(ctx, 1, &rtv, std::ptr::null_mut());
        ia_topo(ctx, 4);
        vs_set_cbs(ctx, 0, 1, &cb);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        draw(ctx, 3, 0);
        copy_res(ctx, stg, rt);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, stg, 0, map_type::READ, 0, &mut mapped), S_OK);
        let px = mapped.pData.cast::<[f32; 4]>().read_unaligned();
        unmap_fn(ctx, stg, 0);
        assert_eq!(px, [0.5, 0.5, 0.25, 1.0], "HLSL VS+PS column-major mul mismatch");

        // 2. CS dispatch calling IncrementCounter() starting at 0 -> count = 4, values {100,101,102,103}.
        let (mut sbuf, mut srb, mut cbuf, mut crb, mut uav) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::DEFAULT, BindFlags: bind_flag::UNORDERED_ACCESS, MiscFlags: misc_flag::BUFFER_STRUCTURED, StructureByteStride: 4, ..Default::default() }, std::ptr::null(), &mut sbuf), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() }, std::ptr::null(), &mut srb), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() }, std::ptr::null(), &mut cbuf), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() }, std::ptr::null(), &mut crb), S_OK);
        assert_eq!(create_uav(dev, sbuf, &D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: 0, ViewDimension: uav_dim::BUFFER, u: [0, 16, uav_flag::COUNTER] }, &mut uav), S_OK);
        let zero = 0u32;
        cs_uavs(ctx, 0, 1, &uav, &zero);
        cs_set(ctx, cs, std::ptr::null(), 0);
        dispatch(ctx, 1, 1, 1);
        copy_cnt(ctx, cbuf, 0, uav);
        copy_res(ctx, crb, cbuf);
        copy_res(ctx, srb, sbuf);
        assert_eq!(map_fn(ctx, crb, 0, map_type::READ, 0, &mut mapped), S_OK);
        let cnt = mapped.pData.cast::<u32>().read_unaligned();
        unmap_fn(ctx, crb, 0);
        assert_eq!(cnt, 4, "HLSL CS IncrementCounter mismatch");
        assert_eq!(map_fn(ctx, srb, 0, map_type::READ, 0, &mut mapped), S_OK);
        let mut vals = [0u32; 4];
        for (i, v) in vals.iter_mut().enumerate() {
            *v = mapped.pData.cast::<u32>().add(i).read_unaligned();
        }
        unmap_fn(ctx, srb, 0);
        vals.sort_unstable();
        assert_eq!(vals, [100, 101, 102, 103]);

        for obj in [uav, crb, cbuf, srb, sbuf, cs, ps, vs, rtv, stg, rt, cb, ctx, dev] {
            crate::com::com_call_release(obj);
        }
    }
}

#[test]
fn d3dcompile_hlsl_atomics_xtemp_ps_counter_and_tess_on_metal() {
    if !gpu_sm5_ready() {
        return;
    }
    let compile = |src: &str, entry: &str, target: &str| -> Vec<u8> {
        let ce = std::ffi::CString::new(entry).unwrap();
        let ct = std::ffi::CString::new(target).unwrap();
        let mut code: *mut c_void = std::ptr::null_mut();
        let mut err: *mut c_void = std::ptr::null_mut();
        unsafe {
            let hr = crate::misc::d3dcompiler_47::D3DCompile(
                src.as_ptr().cast(), src.len(), b"gpu2.hlsl\0".as_ptr(),
                std::ptr::null(), std::ptr::null_mut(),
                ce.as_ptr().cast(), ct.as_ptr().cast(), 0, 0, &mut code, &mut err,
            );
            let read_blob = |b: *mut c_void| -> Vec<u8> {
                let p: unsafe extern "win64" fn(*mut c_void) -> *const u8 = std::mem::transmute(vtbl_slot(b, 3));
                let s: unsafe extern "win64" fn(*mut c_void) -> usize = std::mem::transmute(vtbl_slot(b, 4));
                let out = std::slice::from_raw_parts(p(b), s(b)).to_vec();
                crate::com::com_call_release(b);
                out
            };
            let diag = if err.is_null() { String::new() } else { String::from_utf8_lossy(&read_blob(err)).into_owned() };
            assert_eq!(hr, S_OK, "D3DCompile({entry}, {target}) failed: {diag}");
            read_blob(code)
        }
    };
    let cs_bc = compile(r#"
RWStructuredBuffer<int> gS : register(u0);
RWByteAddressBuffer gRaw : register(u1);
[numthreads(4, 1, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    uint lut[4];
    for (uint i = 0u; i < 4u; ++i) lut[i] = (i + 1u) * 10u;
    uint v = lut[tid.x];
    uint orig = 0u;
    gRaw.InterlockedAdd(0u, v, orig);
    int o = 0;
    InterlockedAdd(gS[0], int(v), o);
    InterlockedMax(gS[1], int(tid.x) - 2, o);
    InterlockedMin(gS[2], int(tid.x) - 2, o);
    AllMemoryBarrierWithGroupSync();
    if (tid.x == 0u) {
        gRaw.InterlockedCompareExchange(0u, 100u, 777u, orig);
        gRaw.Store(4u, orig);
    }
}
"#, "CSMain", "cs_5_0");
    let vs_bc = compile(r#"
static const float2 kTri[3] = { float2(-1, -1), float2(-1, 3), float2(3, -1) };
float4 VSMain(uint vid : SV_VertexID) : SV_Position { return float4(kTri[vid], 0.0f, 1.0f); }
"#, "VSMain", "vs_5_0");
    let ps_cnt_bc = compile(r#"
RWStructuredBuffer<uint> gHits : register(u1);
float4 PSMain(float4 pos : SV_Position) : SV_Target0 {
    uint slot = gHits.IncrementCounter();
    gHits[slot] = uint(pos.x) + uint(pos.y) * 16u;
    return float4(0.25f, 0.5f, 0.75f, 1.0f);
}
"#, "PSMain", "ps_5_0");
    let t_vs_bc = compile(r#"
struct V { float4 pos : POSITION; };
V main(V i) { return i; }
"#, "main", "vs_5_0");
    let t_hs_bc = compile(r#"
struct CP { float4 pos : POSITION; };
struct PC { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
PC PCF(InputPatch<CP, 3> p) {
    PC o; o.edges[0] = 2.0f; o.edges[1] = 2.0f; o.edges[2] = 2.0f; o.inside = 2.0f; return o;
}
[domain("tri")][partitioning("integer")][outputtopology("triangle_cw")][outputcontrolpoints(3)][patchconstantfunc("PCF")]
CP main(InputPatch<CP, 3> p, uint id : SV_OutputControlPointID) { return p[id]; }
"#, "main", "hs_5_0");
    let t_ds_bc = compile(r#"
struct CP { float4 pos : POSITION; };
struct PC { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
[domain("tri")]
float4 main(PC pc, float3 uvw : SV_DomainLocation, OutputPatch<CP, 3> p) : SV_Position {
    return p[0].pos * uvw.x + p[1].pos * uvw.y + p[2].pos * uvw.z;
}
"#, "main", "ds_5_0");
    let t_ps_bc = compile("float4 main(float4 pos : SV_Position) : SV_Target0 { return float4(0.125f, 0.75f, 0.25f, 1.0f); }", "main", "ps_5_0");

    unsafe {
        let (dev, ctx) = make_test_device();
        let create_buf: unsafe extern "win64" fn(*mut c_void, *const D3D11_BUFFER_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 3));
        let create_tex: unsafe extern "win64" fn(*mut c_void, *const D3D11_TEXTURE2D_DESC, *const D3D11_SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 5));
        let create_uav: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const D3D11_UNORDERED_ACCESS_VIEW_DESC, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 8));
        let create_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 9));
        let create_il: unsafe extern "win64" fn(*mut c_void, *const D3D11_INPUT_ELEMENT_DESC, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 11));
        let create_vs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 12));
        let create_ps: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 15));
        let create_hs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 16));
        let create_ds: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 17));
        let create_cs: unsafe extern "win64" fn(*mut c_void, *const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT = std::mem::transmute(vtbl_slot(dev, 18));
        let ps_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 9));
        let vs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 11));
        let draw: unsafe extern "win64" fn(*mut c_void, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 13));
        let map_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32, u32, *mut D3D11_MAPPED_SUBRESOURCE) -> HRESULT = std::mem::transmute(vtbl_slot(ctx, 14));
        let unmap_fn: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 15));
        let ia_il: unsafe extern "win64" fn(*mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 17));
        let ia_vbs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32, *const u32) = std::mem::transmute(vtbl_slot(ctx, 18));
        let ia_topo: unsafe extern "win64" fn(*mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 24));
        let om_rts: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 33));
        let om_rts_uavs: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *mut c_void, u32, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 34));
        let dispatch: unsafe extern "win64" fn(*mut c_void, u32, u32, u32) = std::mem::transmute(vtbl_slot(ctx, 41));
        let rs_vps: unsafe extern "win64" fn(*mut c_void, u32, *const D3D11_VIEWPORT) = std::mem::transmute(vtbl_slot(ctx, 44));
        let copy_res: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 47));
        let copy_cnt: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut c_void) = std::mem::transmute(vtbl_slot(ctx, 49));
        let clear_rtv: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const [f32; 4]) = std::mem::transmute(vtbl_slot(ctx, 50));
        let hs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 60));
        let ds_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 64));
        let cs_uavs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const *mut c_void, *const u32) = std::mem::transmute(vtbl_slot(ctx, 68));
        let cs_set: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const *mut c_void, u32) = std::mem::transmute(vtbl_slot(ctx, 69));

        // 1. CS device-scope atomics (signed min/max, add, raw CAS) + dynamic x# local array + AllMemoryBarrierWithGroupSync
        let zeros = [0i32; 16];
        let zinit = D3D11_SUBRESOURCE_DATA { pSysMem: zeros.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
        let (mut sbuf, mut srb, mut rbuf, mut rrb, mut suav, mut ruav, mut cs) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::DEFAULT, BindFlags: bind_flag::UNORDERED_ACCESS, MiscFlags: misc_flag::BUFFER_STRUCTURED, StructureByteStride: 4, ..Default::default() }, &zinit, &mut sbuf), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() }, std::ptr::null(), &mut srb), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::DEFAULT, BindFlags: bind_flag::UNORDERED_ACCESS, MiscFlags: misc_flag::BUFFER_ALLOW_RAW_VIEWS, ..Default::default() }, &zinit, &mut rbuf), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 64, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() }, std::ptr::null(), &mut rrb), S_OK);
        assert_eq!(create_uav(dev, sbuf, &D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: 0, ViewDimension: uav_dim::BUFFER, u: [0, 16, 0] }, &mut suav), S_OK);
        assert_eq!(create_uav(dev, rbuf, &D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: 39, ViewDimension: uav_dim::BUFFER, u: [0, 16, uav_flag::RAW] }, &mut ruav), S_OK);
        assert_eq!(create_cs(dev, cs_bc.as_ptr().cast(), cs_bc.len(), std::ptr::null_mut(), &mut cs), S_OK);
        let uavs = [suav, ruav];
        let keep = [u32::MAX, u32::MAX];
        cs_uavs(ctx, 0, 2, uavs.as_ptr(), keep.as_ptr());
        cs_set(ctx, cs, std::ptr::null(), 0);
        dispatch(ctx, 1, 1, 1);
        copy_res(ctx, srb, sbuf);
        copy_res(ctx, rrb, rbuf);
        let mut m = D3D11_MAPPED_SUBRESOURCE { pData: std::ptr::null_mut(), RowPitch: 0, DepthPitch: 0 };
        assert_eq!(map_fn(ctx, srb, 0, map_type::READ, 0, &mut m), S_OK);
        let sv = [0, 1, 2].map(|i| m.pData.cast::<i32>().add(i).read_unaligned());
        unmap_fn(ctx, srb, 0);
        assert_eq!(sv, [100, 1, -2], "HLSL CS atomics + x# mismatch");
        assert_eq!(map_fn(ctx, rrb, 0, map_type::READ, 0, &mut m), S_OK);
        let rv = [0, 1].map(|i| m.pData.cast::<u32>().add(i).read_unaligned());
        unmap_fn(ctx, rrb, 0);
        assert_eq!(rv, [777, 100], "HLSL CS raw CAS mismatch");
        let nulls = [std::ptr::null_mut(); 2];
        cs_uavs(ctx, 0, 2, nulls.as_ptr(), keep.as_ptr());

        // 2. PS IncrementCounter() on an odd 3x3 viewport -> exact count = 9 (helper lanes suppressed!).
        let mut rtd = D3D11_TEXTURE2D_DESC { Width: 3, Height: 3, MipLevels: 1, ArraySize: 1, Format: 2, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage::DEFAULT, BindFlags: bind_flag::RENDER_TARGET, CPUAccessFlags: 0, MiscFlags: 0 };
        let (mut rt, mut rtv, mut vs, mut ps, mut hbuf, mut huav, mut cbuf, mut crb) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex(dev, &rtd, std::ptr::null(), &mut rt), S_OK);
        assert_eq!(create_rtv(dev, rt, std::ptr::null(), &mut rtv), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 128, Usage: usage::DEFAULT, BindFlags: bind_flag::UNORDERED_ACCESS, MiscFlags: misc_flag::BUFFER_STRUCTURED, StructureByteStride: 4, ..Default::default() }, std::ptr::null(), &mut hbuf), S_OK);
        assert_eq!(create_uav(dev, hbuf, &D3D11_UNORDERED_ACCESS_VIEW_DESC { Format: 0, ViewDimension: uav_dim::BUFFER, u: [0, 32, uav_flag::COUNTER] }, &mut huav), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::DEFAULT, BindFlags: bind_flag::CONSTANT_BUFFER, ..Default::default() }, std::ptr::null(), &mut cbuf), S_OK);
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 16, Usage: usage::STAGING, CPUAccessFlags: cpu_access::READ, ..Default::default() }, std::ptr::null(), &mut crb), S_OK);
        assert_eq!(create_vs(dev, vs_bc.as_ptr().cast(), vs_bc.len(), std::ptr::null_mut(), &mut vs), S_OK);
        assert_eq!(create_ps(dev, ps_cnt_bc.as_ptr().cast(), ps_cnt_bc.len(), std::ptr::null_mut(), &mut ps), S_OK);
        clear_rtv(ctx, rtv, &[0.0; 4]);
        let vp3 = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 3.0, Height: 3.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_vps(ctx, 1, &vp3);
        let zero = 0u32;
        om_rts_uavs(ctx, 1, &rtv, std::ptr::null_mut(), 1, 1, &huav, &zero);
        ia_topo(ctx, 4);
        vs_set(ctx, vs, std::ptr::null(), 0);
        ps_set(ctx, ps, std::ptr::null(), 0);
        draw(ctx, 3, 0);
        copy_cnt(ctx, cbuf, 0, huav);
        copy_res(ctx, crb, cbuf);
        assert_eq!(map_fn(ctx, crb, 0, map_type::READ, 0, &mut m), S_OK);
        let ps_cnt = m.pData.cast::<u32>().read_unaligned();
        unmap_fn(ctx, crb, 0);
        assert_eq!(ps_cnt, 9, "HLSL PS IncrementCounter on 3x3 viewport must exclude helper lanes");

        // 3. HLSL-compiled hs_5_0 + ds_5_0 triangle tessellation draw on Metal 4.
        rtd.Width = 4; rtd.Height = 4;
        let (mut trt, mut tstg, mut trtv, mut vb, mut il, mut tvs, mut ths, mut tds, mut tps) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(create_tex(dev, &rtd, std::ptr::null(), &mut trt), S_OK);
        rtd.Usage = usage::STAGING; rtd.BindFlags = 0; rtd.CPUAccessFlags = cpu_access::READ;
        assert_eq!(create_tex(dev, &rtd, std::ptr::null(), &mut tstg), S_OK);
        assert_eq!(create_rtv(dev, trt, std::ptr::null(), &mut trtv), S_OK);
        let verts: [[f32; 4]; 3] = [[-1.0, -1.0, 0.0, 1.0], [-1.0, 3.0, 0.0, 1.0], [3.0, -1.0, 0.0, 1.0]];
        assert_eq!(create_buf(dev, &D3D11_BUFFER_DESC { ByteWidth: 48, Usage: usage::IMMUTABLE, BindFlags: bind_flag::VERTEX_BUFFER, ..Default::default() }, &D3D11_SUBRESOURCE_DATA { pSysMem: verts.as_ptr().cast(), SysMemPitch: 48, SysMemSlicePitch: 48 }, &mut vb), S_OK);
        let elem = D3D11_INPUT_ELEMENT_DESC { SemanticName: b"POSITION\0".as_ptr().cast(), SemanticIndex: 0, Format: 2, InputSlot: 0, AlignedByteOffset: 0, InputSlotClass: 0, InstanceDataStepRate: 0 };
        assert_eq!(create_il(dev, &elem, 1, t_vs_bc.as_ptr().cast(), t_vs_bc.len(), &mut il), S_OK);
        assert_eq!(create_vs(dev, t_vs_bc.as_ptr().cast(), t_vs_bc.len(), std::ptr::null_mut(), &mut tvs), S_OK);
        assert_eq!(create_hs(dev, t_hs_bc.as_ptr().cast(), t_hs_bc.len(), std::ptr::null_mut(), &mut ths), S_OK);
        assert_eq!(create_ds(dev, t_ds_bc.as_ptr().cast(), t_ds_bc.len(), std::ptr::null_mut(), &mut tds), S_OK);
        assert_eq!(create_ps(dev, t_ps_bc.as_ptr().cast(), t_ps_bc.len(), std::ptr::null_mut(), &mut tps), S_OK);
        clear_rtv(ctx, trtv, &[0.0; 4]);
        let vp4 = D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 4.0, Height: 4.0, MinDepth: 0.0, MaxDepth: 1.0 };
        rs_vps(ctx, 1, &vp4);
        om_rts(ctx, 1, &trtv, std::ptr::null_mut());
        ia_il(ctx, il);
        let (stride, off) = (16u32, 0u32);
        ia_vbs(ctx, 0, 1, &vb, &stride, &off);
        ia_topo(ctx, 35); // 3-control-point patchlist
        vs_set(ctx, tvs, std::ptr::null(), 0);
        hs_set(ctx, ths, std::ptr::null(), 0);
        ds_set(ctx, tds, std::ptr::null(), 0);
        ps_set(ctx, tps, std::ptr::null(), 0);
        draw(ctx, 3, 0);
        copy_res(ctx, tstg, trt);
        assert_eq!(map_fn(ctx, tstg, 0, map_type::READ, 0, &mut m), S_OK);
        let px = m.pData.cast::<[f32; 4]>().read_unaligned();
        unmap_fn(ctx, tstg, 0);
        assert_eq!(px, [0.125, 0.75, 0.25, 1.0], "HLSL HS+DS tessellation pixel mismatch");

        for obj in [tps, tds, ths, tvs, il, vb, trtv, tstg, trt, ps, vs, crb, cbuf, huav, hbuf, rtv, rt, cs, ruav, suav, rrb, rbuf, srb, sbuf, ctx, dev] {
            crate::com::com_call_release(obj);
        }
    }
}
