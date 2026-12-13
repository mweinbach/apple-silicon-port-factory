use super::*;

fn ptr<T>(p: &T) -> usize {
    p as *const T as usize
}
fn dst<T>(p: &mut T) -> usize {
    p as *mut T as usize
}

unsafe fn device() -> usize {
    let root = wined3d_create(2);
    let adapter = wined3d_get_adapter(root, 0);
    let mut dev = 0usize;
    assert_eq!(
        wined3d_device_create(
            root,
            adapter,
            1,
            0,
            0,
            4,
            ptr(&[0xb000u32, 0x5000]),
            2,
            0,
            dst(&mut dev)
        ),
        S_OK
    );
    assert_eq!(wined3d_decref(root), 1);
    dev
}

#[test]
fn adapter_lifetime_formats_and_capability_boundaries() {
    unsafe {
        wined3d_mutex_lock();
        wined3d_mutex_lock();
        wined3d_mutex_unlock();
        wined3d_mutex_unlock();
        let root = wined3d_create(0);
        assert_eq!(wined3d_get_renderer(), 3);
        assert_eq!(wined3d_get_adapter_count(root), 1);
        assert_eq!(wined3d_get_adapter(root, 1), 0);
        let adapter = wined3d_get_adapter(root, 0);
        assert_eq!(wined3d_incref(root), 2);
        assert_eq!(wined3d_decref(root), 1);
        assert_eq!(wined3d_calculate_format_pitch(adapter, BGRA, 37), 148);
        assert_eq!(wined3d_calculate_format_pitch(adapter, 1, 7), 21);
        assert_eq!(
            wined3d_calculate_format_pitch(adapter, u32::from_le_bytes(*b"DXT1"), 5),
            16
        );
        assert_eq!(wined3d_calculate_format_pitch(adapter, 109, 5), 32);
        assert_eq!(wined3d_calculate_format_pitch(adapter, RGBA, u32::MAX), 0);
        assert_eq!(wined3d_calculate_format_pitch(adapter, 0, 1), 0);
        let mut info = [0x55u8; 34];
        assert_eq!(
            wined3d_adapter_get_video_memory_info(adapter, 0, 2, dst(&mut info) + 1),
            E_INVALIDARG
        );
        assert_eq!(info, [0x55; 34]);
        assert_eq!(
            wined3d_adapter_get_video_memory_info(adapter, 0, 1, dst(&mut info) + 1),
            S_OK
        );
        assert_eq!(&info[1..33], &[0; 32]);
        assert_eq!((info[0], info[33]), (0x55, 0x55));
        let mut quality = 0x1234u32;
        assert_eq!(
            wined3d_check_device_multisample_type(adapter, 1, BGRA, 1, 4, dst(&mut quality)),
            NOT_AVAILABLE
        );
        assert_eq!(quality, 0x1234);
        assert_eq!(
            wined3d_check_device_multisample_type(adapter, 1, BGRA, 1, 0, dst(&mut quality)),
            S_OK
        );
        assert_eq!(quality, 1);
        let mut caps = [0xc7u8; 358];
        assert_eq!(
            wined3d_get_device_caps(adapter, 1, dst(&mut caps) + 1),
            S_OK
        );
        assert_eq!(read::<u32>(ptr(&caps) + 353), Some(NO3D_FEATURE_LEVEL));
        assert_eq!((caps[0], caps[357]), (0xc7, 0xc7));
        let mut rejected = usize::MAX;
        assert_eq!(
            wined3d_device_create(
                root,
                adapter,
                1,
                0,
                0,
                4,
                ptr(&[0xb000u32]),
                1,
                0,
                dst(&mut rejected)
            ),
            E_FAIL
        );
        assert_eq!(rejected, usize::MAX);
        for idx in 0..wined3d_adapter_get_output_count(adapter) {
            let out = wined3d_adapter_get_output(adapter, idx);
            assert_eq!(wined3d_output_get_adapter(out), adapter);
            let count = wined3d_output_get_mode_count(out, 0, 0, 0);
            assert_ne!(count, 0);
            let mut mode = [0u32; 5];
            assert_eq!(
                wined3d_output_get_mode(out, BGRX, 0, 0, dst(&mut mode), 1),
                S_OK
            );
            assert!(mode[0] != 0 && mode[1] != 0);
            let previous = mode;
            assert_eq!(
                wined3d_output_get_mode(out, BGRX, 0, count, dst(&mut mode), 1),
                INVALID
            );
            assert_eq!(mode, previous);
            assert_eq!(
                wined3d_output_find_closest_matching_mode(out, dst(&mut mode)),
                S_OK
            );
            assert_eq!(mode, previous);
        }
        assert_eq!(wined3d_decref(root), 0);
        assert_eq!(wined3d_get_adapter_count(root), 0);
    }
}

#[test]
fn device_state_scene_transitions_and_palette_ranges() {
    unsafe {
        let dev = device();
        assert_eq!(wined3d_device_end_scene(dev), INVALID);
        assert_eq!(wined3d_device_begin_scene(dev), S_OK);
        assert_eq!(wined3d_device_begin_scene(dev), INVALID);
        assert_eq!(wined3d_device_end_scene(dev), S_OK);
        assert_eq!(wined3d_device_get_max_frame_latency(dev), 3);
        wined3d_device_set_max_frame_latency(dev, 7);
        assert_eq!(wined3d_device_get_max_frame_latency(dev), 7);
        wined3d_device_set_max_frame_latency(dev, 0);
        assert_eq!(wined3d_device_get_max_frame_latency(dev), 3);
        let ctx = wined3d_device_get_immediate_context(dev);
        let state = wined3d_device_get_state(dev);
        assert_eq!(wined3d_state_get_feature_level(state), 0x5000);
        let mut palette = 0usize;
        let mut entries = [[0x22u8, 0x33, 0x44, 0xff]; 256];
        assert_eq!(
            wined3d_palette_create(dev, 0, 256, ptr(&entries), dst(&mut palette)),
            S_OK
        );
        assert_eq!(
            wined3d_palette_get_entries(palette, 0, 0, 256, dst(&mut entries)),
            S_OK
        );
        assert_eq!(entries[0], [0, 0, 0, 0xff]);
        assert_eq!(entries[255], [255, 255, 255, 255]);
        assert_eq!(entries[1], [0x22, 0x33, 0x44, 0xff]);
        assert_eq!(
            wined3d_palette_set_entries(palette, 0, u32::MAX, 1, 0),
            INVALID
        );
        assert_eq!(
            wined3d_palette_get_entries(palette, 0, 255, 2, dst(&mut entries)),
            INVALID
        );
        assert_eq!(entries[0], [0, 0, 0, 0xff]);
        assert_eq!(wined3d_palette_decref(palette), 0);
        let mut indices = [1u8, 2, 3, 4];
        assert_eq!(
            wined3d_palette_create(dev, 1, 4, ptr(&indices), dst(&mut palette)),
            S_OK
        );
        indices.fill(0xff);
        assert_eq!(
            wined3d_palette_get_entries(palette, 0, 1, 2, dst(&mut indices) + 1),
            S_OK
        );
        assert_eq!(indices, [0xff, 2, 3, 0xff]);
        assert_eq!(wined3d_palette_decref(palette), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
        assert!(!is::<Context>(ctx));
        assert!(!is::<State>(state));
    }
}

unsafe fn buffer(dev: usize, desc: [u32; 6], data: usize) -> usize {
    let mut handle = 0usize;
    assert_eq!(
        wined3d_buffer_create(dev, ptr(&desc), data, 0, 0, dst(&mut handle)),
        S_OK
    );
    handle
}

unsafe fn texture(
    dev: usize,
    desc: Desc,
    layers: u32,
    levels: u32,
    flags: u32,
    initial: usize,
) -> usize {
    let mut handle = 0usize;
    assert_eq!(
        wined3d_texture_create(
            dev,
            ptr(&desc),
            layers,
            levels,
            flags,
            initial,
            0,
            0,
            dst(&mut handle)
        ),
        S_OK
    );
    handle
}
fn bgra(width: u32, height: u32) -> Desc {
    Desc {
        kind: 3,
        format: BGRA,
        width,
        height,
        depth: 1,
        access: 14,
        ..Default::default()
    }
}

#[test]
fn buffer_mapping_descriptor_alignment_access_and_streaming_wrap() {
    unsafe {
        let dev = device();
        let mut bad = usize::MAX;
        let mut desc = [31u32, 0, 4, 14, 0, 0];
        assert_eq!(
            wined3d_buffer_create(dev, ptr(&desc), 0, 0, 0, dst(&mut bad)),
            E_INVALIDARG
        );
        assert_eq!(bad, usize::MAX);
        desc[0] = 32;
        desc[3] = 6;
        let data = [0x69u8; 32];
        let source = Initial {
            data: ptr(&data),
            row: 0,
            slice: 0,
        };
        let res = buffer(dev, desc, ptr(&source));
        assert_eq!(wined3d_buffer_get_resource(res), res);
        assert_eq!(wined3d_texture_from_resource(res), 0);
        let mut raw = [0xa5u8; 18];
        assert_eq!(
            wined3d_resource_map(res, 0, dst(&mut raw) + 1, 0, MAP_WRITE),
            E_INVALIDARG
        );
        assert_eq!(raw, [0xa5; 18]);
        assert_eq!(
            wined3d_resource_map(
                res,
                0,
                dst(&mut raw) + 1,
                ptr(&[2u32, 0, 32, 1, 0, 1]),
                MAP_READ
            ),
            S_OK
        );
        let info = read::<Mapped>(ptr(&raw) + 1).unwrap();
        assert_eq!((info.row, info.slice), (32, 32));
        assert_eq!(read::<[u8; 30]>(info.data), Some([0x69; 30]));
        assert_eq!(raw[0], 0xa5);
        assert_eq!(raw[17], 0xa5);
        assert_eq!(wined3d_resource_unmap(res, 0), S_OK);
        assert_eq!(wined3d_buffer_decref(res), 0);
        let mut stream = Streaming {
            buffer: 0,
            pos: 0,
            bind: 1,
        };
        let mut pos = 999u32;
        assert_eq!(
            wined3d_streaming_buffer_upload(
                dev,
                dst(&mut stream),
                ptr(&data),
                17,
                7,
                dst(&mut pos)
            ),
            S_OK
        );
        assert_eq!((pos, stream.pos), (0, 17));
        assert_eq!(
            wined3d_streaming_buffer_upload(dev, dst(&mut stream), ptr(&data), 7, 7, dst(&mut pos)),
            S_OK
        );
        assert_eq!((pos, stream.pos), (21, 28));
        stream.pos = 512 * 1024 - 2;
        assert_eq!(
            wined3d_streaming_buffer_upload(
                dev,
                dst(&mut stream),
                ptr(&data),
                16,
                4,
                dst(&mut pos)
            ),
            S_OK
        );
        assert_eq!((pos, stream.pos), (0, 16));
        assert_eq!(
            wined3d_streaming_buffer_upload(dev, dst(&mut stream), ptr(&data), 3, 0, dst(&mut pos)),
            INVALID
        );
        assert_eq!(wined3d_buffer_decref(stream.buffer), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn mip_storage_external_pitch_parent_lod_and_dc() {
    unsafe {
        let dev = device();
        let desc = Desc {
            usage: MANAGED,
            ..bgra(7, 5)
        };
        let tex = texture(dev, desc, 2, 3, 0x20, 0);
        assert_eq!(wined3d_texture_get_resource(tex), tex);
        assert_eq!(wined3d_resource_get_sub_resource_count(tex), 6);
        assert_eq!(wined3d_texture_set_lod(tex, u32::MAX), 0);
        assert_eq!(wined3d_texture_get_lod(tex), 2);
        assert_eq!(wined3d_resource_set_priority(tex, 11), 0);
        assert_eq!(wined3d_resource_set_priority(tex, 16), 11);
        let mut sub = [0u32; 10];
        assert_eq!(
            wined3d_texture_get_sub_resource_desc(tex, 4, dst(&mut sub)),
            S_OK
        );
        assert_eq!(&sub[6..], &[3, 2, 1, 24]);
        assert_eq!(
            wined3d_texture_get_sub_resource_desc(tex, 6, dst(&mut sub)),
            INVALID
        );
        assert_eq!(&sub[6..], &[3, 2, 1, 24]);
        wined3d_texture_set_sub_resource_parent(tex, 4, 0x8080, 0);
        assert_eq!(wined3d_texture_get_sub_resource_parent(tex, 4), 0x8080);
        let mut mapped = Mapped::default();
        let area = [1u32, 1, 3, 2, 0, 1];
        assert_eq!(
            wined3d_resource_map(tex, 4, dst(&mut mapped), ptr(&area), MAP_WRITE),
            S_OK
        );
        assert_eq!((mapped.row, mapped.slice), (12, 24));
        write(mapped.data, 0x0badf00du32);
        assert_eq!(
            wined3d_resource_map(tex, 4, dst(&mut mapped), 0, MAP_READ),
            INVALID
        );
        assert_eq!(wined3d_resource_unmap(tex, 4), S_OK);
        assert_eq!(wined3d_resource_unmap(tex, 4), NOT_LOCKED);
        assert_eq!(
            wined3d_resource_map(tex, 4, dst(&mut mapped), 0, MAP_READ),
            S_OK
        );
        assert_eq!(read::<u32>(mapped.data + 16), Some(0x0badf00d));
        assert_eq!(wined3d_resource_unmap(tex, 4), S_OK);
        assert_eq!(wined3d_texture_decref(tex), 0);
        let tex = texture(dev, bgra(2, 2), 1, 1, 8, 0);
        let mut external = [0xccu8; 26];
        assert_eq!(
            wined3d_texture_update_desc(tex, 0, dst(&mut external) + 1, 7),
            INVALID
        );
        assert_eq!(
            wined3d_texture_update_desc(tex, 0, dst(&mut external) + 1, 12),
            S_OK
        );
        let mut dc = 0usize;
        assert_eq!(wined3d_texture_get_dc(tex, 0, dst(&mut dc)), S_OK);
        assert_ne!(dc, 0);
        assert_eq!(
            wined3d_resource_map(tex, 0, dst(&mut mapped), 0, MAP_READ),
            INVALID
        );
        assert_eq!(wined3d_texture_release_dc(tex, 0, dc + 1), INVALID);
        assert_eq!(wined3d_texture_release_dc(tex, 0, dc), S_OK);
        assert_eq!(
            wined3d_resource_map(tex, 0, dst(&mut mapped), 0, MAP_WRITE),
            S_OK
        );
        assert_eq!(
            (mapped.row, mapped.slice, mapped.data),
            (12, 24, ptr(&external) + 1)
        );
        write(mapped.data + 12, 0xff112233u32);
        assert_eq!(read::<u32>(ptr(&external) + 13), Some(0xff112233));
        assert_eq!((external[0], external[25]), (0xcc, 0xcc));
        assert_eq!(wined3d_resource_unmap(tex, 0), S_OK);
        assert_eq!(wined3d_texture_decref(tex), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn recorded_map_is_delayed_replayable_and_retains_its_buffer() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let mut deferred = 0usize;
        assert_eq!(
            wined3d_deferred_context_create(dev, dst(&mut deferred)),
            S_OK
        );
        let res = buffer(dev, [32, DYNAMIC, 1, 13, 0, 0], 0);
        let mut info = Mapped::default();
        assert_eq!(
            wined3d_device_context_map(deferred, res, 0, dst(&mut info), 0, MAP_READ),
            E_INVALIDARG
        );
        assert_eq!(
            wined3d_device_context_map(deferred, res, 0, dst(&mut info), 0, MAP_WRITE | 0x2000),
            S_OK
        );
        write(info.data, 0xaabbccddu32);
        let mut list = usize::MAX;
        assert_eq!(
            wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)),
            INVALID
        );
        assert_eq!(list, usize::MAX);
        assert_eq!(wined3d_device_context_unmap(deferred, res, 0), S_OK);
        assert_eq!(
            wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)),
            S_OK
        );
        wined3d_deferred_context_destroy(deferred);
        assert_eq!(wined3d_buffer_decref(res), 1);
        assert_eq!(
            wined3d_resource_map(res, 0, dst(&mut info), 0, MAP_READ),
            S_OK
        );
        assert_eq!(read::<u32>(info.data), Some(0));
        assert_eq!(wined3d_resource_unmap(res, 0), S_OK);
        for _ in 0..2 {
            wined3d_device_context_execute_command_list(ctx, list, 1);
            assert_eq!(
                wined3d_resource_map(res, 0, dst(&mut info), 0, MAP_WRITE | MAP_READ),
                S_OK
            );
            assert_eq!(read::<u32>(info.data), Some(0xaabbccdd));
            write(info.data, 0u32);
            assert_eq!(wined3d_resource_unmap(res, 0), S_OK);
        }
        assert_eq!(wined3d_command_list_decref(list), 0);
        assert!(!is::<Resource>(res));
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn deferred_queries_observe_execution_and_copy_only_payload_bytes() {
    unsafe {
        let dev = device();
        let immediate = wined3d_device_get_immediate_context(dev);
        let mut deferred = 0usize;
        assert_eq!(
            wined3d_deferred_context_create(dev, dst(&mut deferred)),
            S_OK
        );
        let mut q = usize::MAX;
        assert_eq!(
            wined3d_query_create(dev, 14, 0, 0, dst(&mut q)),
            NOT_AVAILABLE
        );
        assert_eq!(q, usize::MAX);
        assert_eq!(wined3d_query_create(dev, 8, 99, 0, dst(&mut q)), S_OK);
        assert_eq!(wined3d_query_get_parent(q), 99);
        assert_eq!(wined3d_query_get_type(q), 8);
        assert_eq!(wined3d_query_get_data_size(q), 4);
        let mut bytes = [0x55u8; 8];
        assert_eq!(
            wined3d_query_get_data(q, dst(&mut bytes) + 1, 4, 0),
            INVALID
        );
        assert_eq!(wined3d_query_issue(q, 2), S_OK);
        wined3d_device_context_issue_query(deferred, q, 1);
        let mut list = 0usize;
        assert_eq!(
            wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)),
            S_OK
        );
        wined3d_deferred_context_destroy(deferred);
        assert_eq!(
            wined3d_query_get_data(q, dst(&mut bytes) + 1, 4, 0),
            crate::types::S_FALSE
        );
        assert_eq!(bytes, [0x55; 8]);
        wined3d_device_context_execute_command_list(immediate, list, 1);
        assert_eq!(wined3d_query_get_data(q, dst(&mut bytes) + 1, 7, 0), S_OK);
        assert_eq!(bytes, [0x55, 1, 0, 0, 0, 0x55, 0x55, 0x55]);
        assert_eq!(wined3d_query_decref(q), 1);
        assert_eq!(wined3d_command_list_decref(list), 0);
        let before = crate::kernel32::time::interrupt_time_100ns();
        assert_eq!(wined3d_query_create(dev, 10, 0, 0, dst(&mut q)), S_OK);
        assert_eq!(wined3d_query_issue(q, 1), S_OK);
        let mut value = 0u64;
        assert_eq!(wined3d_query_get_data(q, dst(&mut value), 8, 1), S_OK);
        assert!((before..=crate::kernel32::time::interrupt_time_100ns()).contains(&value));
        assert_eq!(wined3d_query_decref(q), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn stage_checked_legacy_shader_bytecode_and_vertex_layout() {
    unsafe {
        let dev = device();
        // vs_1_1 mov oPos,v0
        let words = [0xfffe0101u32, 1, 0xc00f0000, 0x90e40000, 0xffff];
        let desc = [ptr(&words), usize::MAX];
        let mut vs = usize::MAX;
        assert_eq!(
            wined3d_shader_create_ps(dev, ptr(&desc), 0, 0, dst(&mut vs)),
            INVALID
        );
        assert_eq!(vs, usize::MAX);
        assert_eq!(
            wined3d_shader_create_vs(dev, ptr(&desc), 87, 0, dst(&mut vs)),
            S_OK
        );
        assert_eq!(wined3d_shader_get_parent(vs), 87);
        let mut length = 0u32;
        assert_eq!(wined3d_shader_get_byte_code(vs, 0, dst(&mut length)), S_OK);
        assert_eq!(length, 20);
        let mut bytes = [0x33u8; 22];
        length -= 1;
        assert_eq!(
            wined3d_shader_get_byte_code(vs, dst(&mut bytes) + 1, dst(&mut length)),
            INVALID
        );
        assert_eq!(length, 19);
        assert_eq!(bytes, [0x33; 22]);
        length += 1;
        assert_eq!(
            wined3d_shader_get_byte_code(vs, dst(&mut bytes) + 1, dst(&mut length)),
            S_OK
        );
        assert_eq!(read::<[u32; 5]>(ptr(&bytes) + 1), Some(words));
        assert_eq!((bytes[0], bytes[21]), (0x33, 0x33));
        assert_eq!(
            wined3d_shader_set_local_constants_float(vs, 255, ptr(&[0.5f32; 4]), 2),
            S_OK
        );
        let mut decl = usize::MAX;
        let mut elements = [
            [34u32, 0, 0, 1, 0, 0, 0],
            [44, 0, u32::MAX, 2, 0, 0, 5 << 8],
        ];
        assert_eq!(
            wined3d_vertex_declaration_create(dev, ptr(&elements), 2, vs, 0, 0, dst(&mut decl)),
            INVALID
        );
        assert_eq!(decl, usize::MAX);
        elements[0][3] = 0;
        elements[0][2] = 2;
        assert_eq!(
            wined3d_vertex_declaration_create(dev, ptr(&elements), 2, vs, 0, 0, dst(&mut decl)),
            E_INVALIDARG
        );
        elements[0][2] = 0;
        assert_eq!(
            wined3d_vertex_declaration_create(dev, ptr(&elements), 2, vs, 0, 0, dst(&mut decl)),
            S_OK
        );
        assert_eq!(
            access::<Declaration, _>(decl, |d| d.elements[1][2]),
            Some(12)
        );
        assert_eq!(wined3d_vertex_declaration_decref(decl), 0);
        assert_eq!(
            wined3d_vertex_declaration_create_from_fvf(dev, 0x152, 100, 0, dst(&mut decl)),
            S_OK
        );
        assert_eq!(
            access::<Declaration, _>(decl, |d| d
                .elements
                .iter()
                .map(|e| e[2])
                .collect::<Vec<_>>()),
            Some(vec![0, 12, 24, 28])
        );
        assert_eq!(wined3d_vertex_declaration_decref(decl), 0);
        assert_eq!(wined3d_shader_decref(vs), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn views_forward_identity_refs_and_resolve_input_output_conflicts() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let tex = texture(
            dev,
            Desc {
                bind: 0x28,
                access: 1,
                ..bgra(16, 8)
            },
            1,
            3,
            0,
            0,
        );
        let mut invalid = usize::MAX;
        let bad = [BGRA, 0, 2, 2, 0, 1];
        assert_eq!(
            wined3d_shader_resource_view_create(ptr(&bad), tex, 0, 0, dst(&mut invalid)),
            E_INVALIDARG
        );
        assert_eq!(invalid, usize::MAX);
        let srv = wined3d_texture_acquire_identity_srv(tex);
        assert_ne!(srv, 0);
        assert_eq!(wined3d_texture_acquire_identity_srv(tex), srv);
        assert_eq!(wined3d_shader_resource_view_incref(srv), 2);
        assert_eq!(wined3d_shader_resource_view_decref(srv), 1);
        wined3d_device_context_set_shader_resource_views(ctx, 0, 127, 1, ptr(&srv));
        assert_eq!(
            wined3d_device_context_get_shader_resource_view(ctx, 0, 127),
            srv
        );
        assert_eq!(wined3d_texture_incref(tex), 3);
        assert_eq!(wined3d_texture_decref(tex), 2);
        let mut rtv = 0usize;
        assert_eq!(
            wined3d_rendertarget_view_create_from_sub_resource(tex, 1, 77, 0, dst(&mut rtv)),
            S_OK
        );
        assert_eq!(wined3d_rendertarget_view_get_parent(rtv), 77);
        wined3d_rendertarget_view_set_parent(rtv, 88, 0);
        assert_eq!(wined3d_rendertarget_view_get_parent(rtv), 88);
        assert_eq!(wined3d_rendertarget_view_get_resource(rtv), tex);
        assert_eq!(
            wined3d_device_context_set_depth_stencil_view(ctx, rtv),
            INVALID
        );
        assert_eq!(
            wined3d_device_context_set_rendertarget_views(ctx, 0, 1, ptr(&rtv), 1),
            S_OK
        );
        assert_eq!(
            wined3d_device_context_get_shader_resource_view(ctx, 0, 127),
            0
        );
        assert_eq!(wined3d_device_context_get_rendertarget_view(ctx, 0), rtv);
        let mut viewport = [0.0f32; 6];
        wined3d_device_context_get_viewports(ctx, 0, dst(&mut viewport));
        assert_eq!(viewport, [0., 0., 8., 4., 0., 1.]);
        wined3d_device_context_set_shader_resource_views(ctx, 1, 0, 1, ptr(&srv));
        assert_eq!(
            wined3d_device_context_get_shader_resource_view(ctx, 1, 0),
            0
        );
        let mut mip = 0usize;
        let desc = [BGRA, 0, 2, 1, 0, 1];
        assert_eq!(
            wined3d_shader_resource_view_create(ptr(&desc), tex, 0, 0, dst(&mut mip)),
            S_OK
        );
        wined3d_device_context_set_shader_resource_views(ctx, 1, 0, 1, ptr(&mip));
        assert_eq!(
            wined3d_device_context_get_shader_resource_view(ctx, 1, 0),
            mip
        );
        assert_eq!(wined3d_shader_resource_view_decref(mip), 1);
        assert_eq!(wined3d_rendertarget_view_decref(rtv), 1);
        assert_eq!(wined3d_texture_decref(tex), 2);
        wined3d_device_context_reset_state(ctx);
        assert!(!is::<Resource>(tex));
        assert!(!is::<Srv>(srv));
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn retained_descriptors_and_atomic_stream_updates() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let mut state = usize::MAX;
        let mut desc = [0u32; 18];
        assert_eq!(
            wined3d_sampler_create(dev, ptr(&desc), 0, 0, dst(&mut state)),
            INVALID
        );
        assert_eq!(state, usize::MAX);
        desc[0..3].copy_from_slice(&[1, 2, 3]);
        desc[7..=9].copy_from_slice(&[2, 2, 0]);
        assert_eq!(
            wined3d_sampler_create(dev, ptr(&desc), 13, 0, dst(&mut state)),
            S_OK
        );
        assert_eq!(wined3d_sampler_get_parent(state), 13);
        assert_eq!(access::<Sampler, _>(state, |s| s.desc), Some(desc));
        wined3d_device_context_set_samplers(ctx, 5, 15, 1, ptr(&state));
        wined3d_device_context_set_samplers(ctx, 5, 15, 2, ptr(&[0usize; 2]));
        assert_eq!(wined3d_device_context_get_sampler(ctx, 5, 15), state);
        assert_eq!(wined3d_sampler_decref(state), 1);
        let vb = buffer(dev, [64, 0, 1, 14, 0, 0], 0);
        let stream = Stream {
            buffer: vb,
            offset: 8,
            stride: 24,
            frequency: 1,
            flags: 0,
        };
        assert_eq!(
            wined3d_device_context_set_stream_sources(ctx, 2, 1, ptr(&stream)),
            S_OK
        );
        let invalid = [
            Stream::default(),
            Stream {
                offset: 3,
                ..stream
            },
        ];
        assert_eq!(
            wined3d_device_context_set_stream_sources(ctx, 2, 2, ptr(&invalid)),
            INVALID
        );
        let (mut id, mut offset, mut stride) = (0usize, 0u32, 0u32);
        assert_eq!(
            wined3d_device_context_get_stream_source(
                ctx,
                2,
                dst(&mut id),
                dst(&mut offset),
                dst(&mut stride)
            ),
            S_OK
        );
        assert_eq!((id, offset, stride), (vb, 8, 24));
        assert_eq!(wined3d_buffer_decref(vb), 1);
        assert_eq!(wined3d_device_decref(dev), 0);
        assert!(!is::<Resource>(vb));
        assert!(!is::<Sampler>(state));
    }
}

unsafe fn pixel32(res: usize, level: u32, x: u32, y: u32) -> u32 {
    let mut m = Mapped::default();
    assert_eq!(
        wined3d_resource_map(res, level, dst(&mut m), 0, MAP_READ),
        S_OK
    );
    let value = read::<u32>(m.data + (y * m.row + x * 4) as usize).unwrap();
    assert_eq!(wined3d_resource_unmap(res, level), S_OK);
    value
}

#[test]
fn clipped_clears_depth_stencil_and_mip_readback() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let tex = texture(
            dev,
            Desc {
                usage: 8,
                bind: 0x28,
                access: 13,
                ..bgra(4, 4)
            },
            1,
            3,
            0,
            0,
        );
        let depth = texture(
            dev,
            Desc {
                format: 75,
                bind: 0x40,
                access: 13,
                ..bgra(4, 4)
            },
            1,
            1,
            0,
            0,
        );
        let (mut rtv, mut dsv) = (0usize, 0usize);
        assert_eq!(
            wined3d_rendertarget_view_create_from_sub_resource(tex, 0, 0, 0, dst(&mut rtv)),
            S_OK
        );
        assert_eq!(
            wined3d_rendertarget_view_create_from_sub_resource(depth, 0, 0, 0, dst(&mut dsv)),
            S_OK
        );
        assert_eq!(
            wined3d_device_context_set_rendertarget_views(ctx, 0, 1, ptr(&rtv), 1),
            S_OK
        );
        assert_eq!(
            wined3d_device_context_set_depth_stencil_view(ctx, dsv),
            S_OK
        );
        let red = [1.0f32, 0., 0., 1.];
        assert_eq!(
            clear_device(dev, 1, ptr(&[-1, 0, 2, 5]), 7, ptr(&red), 0.5, 0xa1),
            S_OK
        );
        assert_eq!(pixel32(tex, 0, 1, 3), 0xffff0000);
        assert_eq!(pixel32(tex, 0, 2, 3), 0);
        assert_eq!(pixel32(depth, 0, 1, 1), 0xa1800000);
        assert_eq!(
            clear_target(ctx, dsv, ptr(&[1, 1, 2, 2]), 4, 0, 0.0, 0x55),
            S_OK
        );
        assert_eq!(pixel32(depth, 0, 1, 1), 0x55800000);
        assert_eq!(pixel32(depth, 0, 0, 1), 0xa1800000);
        assert_eq!(
            clear_target(ctx, rtv, ptr(&[-1, 0, 1, 1]), 1, ptr(&red), 0., 0),
            INVALID_RECT
        );
        let srv = wined3d_texture_acquire_identity_srv(tex);
        assert_ne!(srv, 0);
        wined3d_device_context_generate_mipmaps(ctx, srv);
        assert_eq!(pixel32(tex, 1, 0, 1), 0xffff0000);
        assert_eq!(pixel32(tex, 1, 1, 1), 0);
        assert_eq!(pixel32(tex, 2, 0, 0), 0x80800000);
        wined3d_device_context_reset_state(ctx);
        assert_eq!(wined3d_rendertarget_view_decref(rtv), 0);
        assert_eq!(wined3d_rendertarget_view_decref(dsv), 0);
        assert_eq!(wined3d_texture_decref(tex), 0);
        assert_eq!(wined3d_texture_decref(depth), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn color_conversion_pitched_copies_overlap_and_dirty_updates() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let src = texture(dev, bgra(3, 2), 1, 1, 0x20, 0);
        let target = texture(
            dev,
            Desc {
                access: 13,
                ..bgra(3, 2)
            },
            1,
            1,
            0,
            0,
        );
        let swapped = texture(
            dev,
            Desc {
                format: RGBA,
                ..bgra(3, 2)
            },
            1,
            1,
            0,
            0,
        );
        let red = [1.0f32, 0., 0., 1.];
        let blue = [0.0f32, 0., 1., 1.];
        assert_eq!(
            wined3d_device_context_clear_sysmem_texture(ctx, src, 0, 0, 0, ptr(&red)),
            S_OK
        );
        assert_eq!(wined3d_device_update_texture(dev, src, target), S_OK);
        assert_eq!(
            wined3d_device_context_clear_sysmem_texture(
                ctx,
                src,
                0,
                ptr(&[1, 0, 2, 1]),
                0,
                ptr(&blue)
            ),
            S_OK
        );
        assert_eq!(wined3d_device_update_texture(dev, src, target), S_OK);
        assert_eq!(pixel32(target, 0, 1, 0), 0xff0000ff);
        assert_eq!(pixel32(target, 0, 1, 1), 0xffff0000);
        assert_eq!(wined3d_device_update_texture(dev, target, src), INVALID);
        let rect = [0, 0, 3, 2];
        assert_eq!(
            wined3d_device_context_blt(ctx, swapped, 0, ptr(&rect), src, 0, ptr(&rect), 0, 0, 1),
            S_OK
        );
        assert_eq!(pixel32(swapped, 0, 0, 0), 0xff0000ff);
        assert_eq!(pixel32(swapped, 0, 1, 0), 0xffff0000);
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                src,
                0,
                ptr(&[1, 0, 3, 1]),
                src,
                0,
                ptr(&[0, 0, 2, 1]),
                0,
                0,
                1
            ),
            S_OK
        );
        assert_eq!(pixel32(src, 0, 2, 0), 0xff0000ff);
        assert_eq!(pixel32(src, 0, 1, 0), 0xffff0000);
        let payload = [11u32, 12, 13, 0xcafed00d, 21, 22, 23];
        wined3d_device_context_update_sub_resource(ctx, target, 0, 0, ptr(&payload), 16, 0, 0);
        assert_eq!(pixel32(target, 0, 0, 1), 21);
        assert_eq!(pixel32(target, 0, 2, 1), 23);
        assert_eq!(
            wined3d_device_context_copy_sub_resource_region(
                ctx,
                src,
                0,
                2,
                1,
                0,
                target,
                0,
                ptr(&[0u32, 0, 2, 1, 0, 1]),
                0
            ),
            INVALID
        );
        assert_eq!(
            wined3d_device_context_copy_sub_resource_region(ctx, src, 0, 2, 1, 0, target, 0, 0, 0),
            S_OK
        );
        assert_eq!(pixel32(src, 0, 2, 1), 11);
        for tex in [src, target, swapped] {
            assert_eq!(wined3d_texture_decref(tex), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn deferred_snapshot_uav_counter_and_nonzero_buffer_range() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let buf = buffer(dev, [32, 0, 0x80, 13, 0, 4], 0);
        let mut view = 0usize;
        let desc = [0u32, 4, 1, 3, 0, 0];
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&desc), buf, 0, 0, dst(&mut view)),
            S_OK
        );
        let mut deferred = 0usize;
        assert_eq!(
            wined3d_deferred_context_create(dev, dst(&mut deferred)),
            S_OK
        );
        let mut data = [0x1234u32; 8];
        wined3d_device_context_update_sub_resource(deferred, buf, 0, 0, ptr(&data), 0, 0, 0);
        data.fill(0xa5);
        wined3d_device_context_set_unordered_access_views(
            deferred,
            1,
            0,
            1,
            ptr(&view),
            ptr(&9u32),
        );
        wined3d_device_context_clear_uav_uint(deferred, view, ptr(&[0x7badu32, 2, 3, 4]));
        wined3d_device_context_copy_uav_counter(deferred, buf, 24, view);
        let mut list = 0usize;
        assert_eq!(
            wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)),
            S_OK
        );
        wined3d_deferred_context_destroy(deferred);
        assert_eq!(pixel32(buf, 0, 0, 0), 0);
        wined3d_device_context_execute_command_list(ctx, list, 1);
        assert_eq!(pixel32(buf, 0, 0, 0), 0x1234);
        assert_eq!(pixel32(buf, 0, 1, 0), 0x7bad);
        assert_eq!(pixel32(buf, 0, 3, 0), 0x7bad);
        assert_eq!(pixel32(buf, 0, 4, 0), 0x1234);
        assert_eq!(pixel32(buf, 0, 6, 0), 9);
        assert_eq!(wined3d_command_list_decref(list), 0);
        assert_eq!(wined3d_unordered_access_view_decref(view), 0);
        assert_eq!(wined3d_buffer_decref(buf), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

unsafe fn state_block(dev: usize, source: usize, kind: u32) -> usize {
    let mut handle = 0usize;
    assert_eq!(
        wined3d_stateblock_create(dev, source, kind, dst(&mut handle)),
        S_OK
    );
    handle
}
#[test]
fn selective_stateblock_capture_offset_retention_and_stable_reset() {
    unsafe {
        let dev = device();
        let primary = state_block(dev, 0, 5);
        let address = wined3d_stateblock_get_state(primary);
        assert_eq!(read::<u32>(address + 8744 + 7 * 4), Some(1));
        assert_eq!(read::<u32>(address + 9752 + 6 * 4), Some(1));
        assert_eq!(read::<f32>(address + 11448 + 256 * 64 + 60), Some(1.));
        let stream = buffer(dev, [128, 0, 1, 14, 0, 0], 0);
        assert_eq!(
            wined3d_stateblock_set_stream_source(primary, 0, stream, 4, 16),
            S_OK
        );
        assert_eq!(
            wined3d_stateblock_set_stream_source_freq(primary, 0, 0x80000001),
            INVALID
        );
        assert_eq!(
            wined3d_stateblock_set_stream_source_freq(primary, 1, 0x80000001),
            S_OK
        );
        assert_eq!(
            wined3d_stateblock_set_stream_source_freq(primary, 16, 1),
            INVALID
        );
        let all = state_block(dev, primary, 1);
        assert_eq!(
            wined3d_stateblock_set_stream_source(primary, 0, stream, 12, 24),
            S_OK
        );
        wined3d_stateblock_capture(all, primary);
        wined3d_stateblock_set_stream_source(primary, 0, 0, 0, 0);
        wined3d_stateblock_apply(all, primary);
        assert_eq!(read::<usize>(address + 8), Some(stream));
        assert_eq!(read::<[u32; 2]>(address + 16), Some([4, 24]));
        let recorded = state_block(dev, 0, 4);
        wined3d_stateblock_set_render_state(recorded, 7, 0);
        wined3d_stateblock_set_render_state(recorded, 154, u32::from_le_bytes(*b"A2M1"));
        wined3d_stateblock_set_stream_source(recorded, 0, stream, 0, 0);
        wined3d_stateblock_init_contained_states(recorded);
        wined3d_stateblock_apply(recorded, primary);
        assert_eq!(read::<u32>(address + 9584), Some(1));
        let pixel = state_block(dev, primary, 2);
        wined3d_stateblock_set_render_state(primary, 7, 1);
        wined3d_stateblock_set_render_state(primary, 137, 0);
        wined3d_stateblock_apply(pixel, primary);
        assert_eq!(read::<u32>(address + 8744 + 7 * 4), Some(0));
        assert_eq!(read::<u32>(address + 8744 + 137 * 4), Some(0));
        wined3d_stateblock_set_stream_source(primary, 0, stream, 8, 32);
        wined3d_stateblock_capture(recorded, primary);
        assert_eq!(
            read::<u32>(wined3d_stateblock_get_state(recorded) + 16),
            Some(8)
        );
        let vp = [1f32, 2., 3., 4., 0., 1.];
        wined3d_stateblock_set_viewport(primary, ptr(&vp));
        wined3d_device_apply_stateblock(dev, primary);
        let ctx = wined3d_device_get_immediate_context(dev);
        let mut got = [0f32; 6];
        wined3d_device_context_get_viewports(ctx, 0, dst(&mut got));
        assert_eq!(got, vp);
        let (mut handle, mut offset, mut step) = (0usize, 0u32, 0u32);
        assert_eq!(
            wined3d_device_context_get_stream_source(
                ctx,
                0,
                dst(&mut handle),
                dst(&mut offset),
                dst(&mut step)
            ),
            S_OK
        );
        assert_eq!((handle, offset, step), (stream, 8, 32));
        wined3d_stateblock_reset(primary);
        assert_eq!(wined3d_stateblock_get_state(primary), address);
        assert_eq!(read::<usize>(address + 8), Some(0));
        assert_eq!(read::<u32>(address + 8744 + 7 * 4), Some(1));
        for id in [pixel, all, recorded, primary] {
            assert_eq!(wined3d_stateblock_decref(id), 0);
        }
        assert_eq!(wined3d_buffer_decref(stream), 1);
        assert_eq!(wined3d_device_decref(dev), 0);
        assert!(!is::<Resource>(stream));
    }
}

#[test]
fn stateblock_constant_boundaries_lights_and_transform_order() {
    unsafe {
        let dev = device();
        let sb = state_block(dev, 0, 5);
        let raw = wined3d_stateblock_get_state(sb);
        let mut passes = usize::MAX;
        assert_eq!(
            wined3d_device_validate_device(dev, raw, dst(&mut passes)),
            S_OK
        );
        assert_eq!(passes as u32, 1);
        wined3d_stateblock_set_sampler_state(sb, 19, 5, 0);
        passes = 99;
        assert_eq!(
            wined3d_device_validate_device(dev, raw, dst(&mut passes)),
            0x88760822u32 as i32
        );
        assert_eq!(passes, 99);
        let bits = [0x7fc01234u32, 0x80000000, 3, 4];
        assert_eq!(
            wined3d_stateblock_set_vs_consts_f(sb, 255, 1, ptr(&bits)),
            S_OK
        );
        assert_eq!(
            wined3d_stateblock_set_vs_consts_f(sb, 255, 2, ptr(&bits)),
            INVALID
        );
        assert_eq!(
            wined3d_stateblock_set_ps_consts_f(sb, 224, 1, ptr(&bits)),
            INVALID
        );
        let mut out = [0x11u8; 18];
        assert_eq!(
            wined3d_stateblock_get_vs_consts_f(sb, 255, 1, dst(&mut out) + 1),
            S_OK
        );
        assert_eq!(read::<[u32; 4]>(ptr(&out) + 1), Some(bits));
        assert_eq!((out[0], out[17]), (0x11, 0x11));
        assert_eq!(
            wined3d_stateblock_set_vs_consts_i(sb, 15, u32::MAX, ptr(&bits)),
            S_OK
        );
        assert_eq!(
            wined3d_stateblock_get_vs_consts_i(sb, 15, 2, dst(&mut out) + 1),
            S_OK
        );
        assert_eq!(read::<[u32; 4]>(ptr(&out) + 1), Some(bits));
        let mut light = [0u32; 26];
        let mut enabled = -1i32;
        assert_eq!(
            wined3d_stateblock_get_light(sb, 1234, dst(&mut light), dst(&mut enabled)),
            INVALID
        );
        assert_eq!(enabled, -1);
        assert_eq!(wined3d_stateblock_set_light_enable(sb, 1234, 1), S_OK);
        assert_eq!(
            wined3d_stateblock_get_light(sb, 1234, dst(&mut light), dst(&mut enabled)),
            S_OK
        );
        assert_eq!((light[0], light[18], enabled), (3, 1f32.to_bits(), 128));
        light[0] = 1;
        light[21] = (-1f32).to_bits();
        assert_eq!(wined3d_stateblock_set_light(sb, 1234, ptr(&light)), INVALID);
        let mut scale = read::<Matrix>(raw + 11448 + 2 * 64).unwrap();
        let mut shift = scale;
        scale[0][0] = 3.;
        shift[3][0] = 2.;
        wined3d_stateblock_set_transform(sb, 256, ptr(&scale));
        wined3d_stateblock_multiply_transform(sb, 256, ptr(&shift));
        assert_eq!(read::<f32>(raw + 11448 + 256 * 64 + 48), Some(6.));
        assert_eq!(wined3d_stateblock_decref(sb), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

unsafe fn chain_desc_for(dev: usize) -> ChainDesc {
    let root = wined3d_device_get_wined3d(dev);
    ChainDesc {
        output: wined3d_adapter_get_output(wined3d_get_adapter(root, 0), 0),
        width: 16,
        height: 8,
        count: 2,
        format: BGRA,
        bind: 0x20,
        flags: IMPLICIT | WAITABLE | 1,
        windowed: 1,
        ..Default::default()
    }
}
#[test]
fn implicit_swapchain_pins_resources_and_replaces_only_unmapped_buffers() {
    unsafe {
        let dev = device();
        let mut d = chain_desc_for(dev);
        let mut chain = 0xbeefusize;
        let ctx = wined3d_device_get_immediate_context(dev);
        assert_eq!(wined3d_device_reset(dev, ptr(&d), 0, 0, 1), INVALID);
        d.samples = 4;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&d), 0, 0, 0, dst(&mut chain)),
            INVALID
        );
        assert_eq!(chain, 0xbeef);
        d.samples = 0;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&d), 0, 0x17, 0, dst(&mut chain)),
            S_OK
        );
        assert_eq!(wined3d_device_get_swapchain_count(dev), 1);
        assert_eq!(wined3d_device_get_swapchain(dev, 0), chain);
        assert_eq!(wined3d_swapchain_get_device(chain), dev);
        assert_eq!(wined3d_swapchain_get_parent(chain), 0x17);
        let mut out = ChainDesc::default();
        wined3d_swapchain_get_desc(chain, dst(&mut out));
        assert_eq!(out, d);
        let view = wined3d_device_context_get_rendertarget_view(ctx, 0);
        assert_ne!(view, 0);
        let back = wined3d_swapchain_get_back_buffer(chain, 0);
        assert_ne!(back, 0);
        assert_eq!(wined3d_texture_get_swapchain(back), chain);
        assert_ne!(wined3d_swapchain_get_front_buffer(chain), back);
        assert_ne!(wined3d_swapchain_get_back_buffer(chain, 1), back);
        assert_eq!(wined3d_swapchain_get_back_buffer(chain, 2), 0);
        let mut map = Mapped::default();
        assert_eq!(
            wined3d_resource_map(back, 0, dst(&mut map), 0, MAP_WRITE),
            S_OK
        );
        assert_eq!(map.row, d.width * 4);
        assert_eq!(
            wined3d_swapchain_resize_buffers(chain, 0, 4, 2, BGRA, 0, 0, 0),
            SURFACE_BUSY
        );
        assert_eq!(wined3d_swapchain_get_back_buffer(chain, 0), back);
        assert_eq!(wined3d_resource_unmap(back, 0), S_OK);
        assert_eq!(
            wined3d_swapchain_resize_buffers(chain, 0, 4, 2, BGRA, 2, 0, 0),
            INVALID
        );
        assert!(wined3d_texture_incref(back) > 1);
        assert_eq!(
            wined3d_swapchain_resize_buffers(chain, 0, 4, 2, BGRA, 0, 0, 0),
            S_OK
        );
        assert_eq!(wined3d_texture_get_swapchain(back), 0);
        assert_eq!(wined3d_texture_decref(back), 0);
        let current = wined3d_swapchain_get_back_buffer(chain, 0);
        assert_ne!(current, back);
        assert_eq!(wined3d_texture_get_swapchain(current), chain);
        let mut size = [0u32; 2];
        let state = wined3d_swapchain_get_state(chain);
        wined3d_swapchain_state_get_size(state, dst(&mut size[0]), dst(&mut size[1]));
        assert_eq!(size, [4, 2]);
        assert_eq!(wined3d_swapchain_state_is_windowed(state), 1);
        wined3d_swapchain_state_destroy(state);
        assert_eq!(wined3d_device_reset(dev, ptr(&d), 0, 0, 1), S_OK);
        assert_eq!(wined3d_swapchain_state_is_windowed(state), 1);
        assert_eq!(wined3d_swapchain_decref(chain), 0);
        assert_eq!(wined3d_device_get_swapchain_count(dev), 0);
        assert_eq!(wined3d_device_context_get_rendertarget_view(ctx, 0), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn waitable_chain_uses_duplicate_counted_semaphores() {
    use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
    unsafe {
        let dev = device();
        let d = chain_desc_for(dev);
        let mut chain = 0usize;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&d), 0, 0, 0, dst(&mut chain)),
            S_OK
        );
        let first = wined3d_swapchain_get_frame_latency_waitable_object(chain);
        let second = wined3d_swapchain_get_frame_latency_waitable_object(chain);
        assert_ne!(first, 0);
        assert_ne!(second, 0);
        assert_eq!(WaitForSingleObject(first as _, 0), 0);
        assert_eq!(WaitForSingleObject(second as _, 0), 258);
        assert_eq!(wined3d_swapchain_set_max_frame_latency(chain, 0), INVALID);
        wined3d_device_set_max_frame_latency(dev, 3);
        let mut n = 42u32;
        assert_eq!(
            wined3d_swapchain_get_max_frame_latency(chain, dst(&mut n)),
            S_OK
        );
        assert_eq!(n, 3);
        assert_eq!(WaitForSingleObject(second as _, 0), 0);
        assert_ne!(CloseHandle(first as _), 0);
        assert_eq!(wined3d_swapchain_decref(chain), 0);
        assert_eq!(WaitForSingleObject(second as _, 0), 0);
        assert_eq!(WaitForSingleObject(second as _, 0), 258);
        assert_ne!(CloseHandle(second as _), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn decoder_checks_capability_frame_order_and_h264_nv12_readback() {
    unsafe {
        let dev = device();
        let adapter = wined3d_get_adapter(wined3d_device_get_wined3d(dev), 0);
        let mut desc = DecoderDesc {
            codec: [0xa9; 16],
            width: 64,
            height: 64,
            format: 100,
            long: 0,
        };
        let mut decoder = 0x91usize;
        assert_eq!(
            wined3d_decoder_create(dev, ptr(&desc), dst(&mut decoder)),
            E_INVALIDARG
        );
        assert_eq!(decoder, 0x91);
        let count = wined3d_adapter_get_decode_profile_count(adapter);
        assert_eq!(
            wined3d_adapter_get_decode_profile(adapter, count, dst(&mut desc.codec)),
            E_INVALIDARG
        );
        assert_eq!(desc.codec, [0xa9; 16]);
        if count == 0 {
            assert_eq!(wined3d_device_decref(dev), 0);
            return;
        }
        assert_eq!(
            wined3d_adapter_get_decode_profile(adapter, 0, dst(&mut desc.codec)),
            S_OK
        );
        assert_eq!(&desc.codec[..4], &0x1b81be68u32.to_le_bytes());
        assert_eq!(
            wined3d_decoder_create(dev, ptr(&desc), dst(&mut decoder)),
            S_OK
        );
        assert_eq!(wined3d_decoder_end_frame(decoder), E_INVALIDARG);
        assert_eq!(wined3d_decoder_get_buffer(decoder, 1), 0);
        let tex = texture(
            dev,
            Desc {
                kind: 3,
                format: 100,
                bind: 0x200,
                access: 14,
                width: 64,
                height: 64,
                depth: 1,
                ..Default::default()
            },
            1,
            1,
            0,
            0,
        );
        let mut view = 0usize;
        assert_eq!(
            wined3d_decoder_output_view_create(
                ptr(&[100u32, 0, 0, 1, 0, 1]),
                tex,
                0,
                0,
                dst(&mut view)
            ),
            S_OK
        );
        assert_eq!(wined3d_decoder_begin_frame(decoder, view), S_OK);
        assert_eq!(wined3d_decoder_begin_frame(decoder, view), E_INVALIDARG);
        assert_eq!(wined3d_decoder_output_view_decref(view), 1);
        let mut feedback = [0xa9u8; 14];
        assert_eq!(
            wined3d_decoder_extension(decoder, 7, 0, 0, dst(&mut feedback) + 1, 12),
            E_FAIL
        );
        assert_eq!(feedback, [0xa9; 14]);
        let mut params = [0u8; 1040];
        params[..8].copy_from_slice(&[3, 0, 3, 0, 7, 0, 0x50, 0x98]);
        params[12..16].copy_from_slice(&529u32.to_le_bytes());
        params[217] = 2;
        params[220] = 1;
        params[225] = 1;
        // Original 64x64 solid (#20cd81) IDR from x264 at QP 26.
        // Independent software decoder reference: Y=140, U=120, V=57.
        let slice = [
            0u8, 0, 1, 0x65, 0x88, 0x84, 0x3a, 0x11, 0x8a, 0, 2, 1, 0x11, 0xc0, 6, 0x38, 0, 8,
            0x2e, 0xc9, 0xc9, 0xc9, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xd7, 0x5d, 0x75, 0xe0,
        ];
        let controls = [0u8, 0, 0, 0, 32, 0, 0, 0, 0, 0];
        let matrix = [16u8; 224];
        for (kind, data, capacity) in [
            (0, &params[..], 1040),
            (4, &matrix[..], 224),
            (5, &controls[..], 4096),
            (6, &slice[..], 4096),
        ] {
            let res = wined3d_decoder_get_buffer(decoder, kind);
            let mut map = Mapped::default();
            assert_eq!(
                wined3d_resource_map(res, 0, dst(&mut map), 0, MAP_WRITE),
                S_OK
            );
            assert_eq!(map.row, capacity);
            assert!(store::<u8>(map.data, data));
            assert_eq!(wined3d_resource_unmap(res, 0), S_OK);
        }
        assert_eq!(wined3d_decoder_decode(decoder, 31, 10), E_INVALIDARG);
        assert_eq!(wined3d_decoder_decode(decoder, 32, 9), E_INVALIDARG);
        assert_eq!(wined3d_decoder_decode(decoder, 32, 10), S_OK);
        assert_eq!(
            wined3d_decoder_extension(decoder, 7, 0, 0, dst(&mut feedback) + 1, 11),
            E_FAIL
        );
        assert_eq!(feedback, [0xa9; 14]);
        assert_eq!(
            wined3d_decoder_extension(decoder, 7, 0, 0, dst(&mut feedback) + 1, 12),
            S_OK
        );
        assert_eq!(
            feedback,
            [0xa9, 0x11, 2, 0, 0, 7, 0, 1, 0xff, 0, 0, 0xff, 0xff, 0xa9]
        );
        assert_eq!(wined3d_decoder_end_frame(decoder), S_OK);
        assert_eq!(wined3d_decoder_decode(decoder, 32, 10), E_INVALIDARG);
        let image = capture(tex, 0, [0, 0, 64, 64, 0, 1]).unwrap();
        let pixels = std::slice::from_raw_parts(image.addr() as *const u8, image.size as usize);
        assert_eq!(pixels.len(), 6144);
        assert!(pixels[..4096].iter().all(|&p| p == 140));
        assert!(pixels[4096..].chunks_exact(2).all(|p| p == [120, 57]));
        assert_eq!(wined3d_decoder_decref(decoder), 0);
        assert_eq!(wined3d_texture_decref(tex), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn vkd3d_dxbc_signed_padded_sections_borrow_input_and_check_bounds() {
    unsafe {
        assert_eq!(vkd3d_get_vk_format(27), 37);
        assert_eq!(vkd3d_get_vk_format(28), 37);
        assert_eq!(vkd3d_get_dxgi_format(37), 28);
        assert_eq!(vkd3d_get_vk_format(40), 126);
        assert_eq!(vkd3d_get_vk_format(u32::MAX), 0);
        assert_eq!(vkd3d_get_dxgi_format(u32::MAX), 0);
        let data = [9u8, 8, 7, 6, 5, 4];
        let sections = [
            Section {
                tag: *b"ALFA",
                data: Code {
                    addr: ptr(&data),
                    len: 3,
                },
            },
            Section {
                tag: *b"BETA",
                data: Code {
                    addr: ptr(&data) + 3,
                    len: 2,
                },
            },
        ];
        let mut messages = 3usize;
        let mut storage = [0xc3u8; 18];
        let code = dst(&mut storage) + 1;
        assert_eq!(
            vkd3d_shader_serialize_dxbc(2, ptr(&sections), code, dst(&mut messages)),
            S_OK
        );
        assert_eq!(messages, 0);
        assert_eq!((storage[0], storage[17]), (0xc3, 0xc3));
        let binary = read::<Code>(code).unwrap();
        let bytes = binary.bytes().unwrap();
        assert_eq!(bytes.len(), 62);
        assert_eq!(&bytes[48..52], &[9, 8, 7, 0]);
        assert_eq!(&bytes[52..56], b"BETA");
        assert!(dxil_metal::dxbc::verify_checksum(bytes));
        let mut parsed = DxbcDesc::default();
        assert_eq!(
            vkd3d_shader_parse_dxbc(code, 0, dst(&mut parsed), dst(&mut messages)),
            S_OK
        );
        assert_eq!(parsed.count, 2);
        let sec = read::<Section>(parsed.sections + 24).unwrap();
        assert_eq!(sec.tag, *b"BETA");
        assert_eq!(sec.data.addr, binary.addr + 60);
        vkd3d_shader_free_dxbc(ptr(&parsed));
        assert_eq!(sec.data.bytes(), Some(&[6u8, 5][..]));
        let mut corrupt = bytes.to_vec();
        corrupt[4] ^= 1;
        let desc = Code {
            addr: ptr(&corrupt[0]),
            len: corrupt.len(),
        };
        parsed.count = 0xcafe;
        assert_eq!(
            vkd3d_shader_parse_dxbc(ptr(&desc), 0, dst(&mut parsed), dst(&mut messages)),
            BAD_ARGUMENT
        );
        assert_ne!(messages, 0);
        assert_eq!(parsed.count, 0xcafe);
        vkd3d_shader_free_messages(messages);
        assert_eq!(
            vkd3d_shader_parse_dxbc(ptr(&desc), 1, dst(&mut parsed), dst(&mut messages)),
            S_OK
        );
        assert_eq!(messages, 0);
        vkd3d_shader_free_dxbc(ptr(&parsed));
        corrupt[32..36].fill(0xff);
        assert_eq!(
            vkd3d_shader_parse_dxbc(ptr(&desc), 1, dst(&mut parsed), 0),
            BAD_ARGUMENT
        );
        vkd3d_shader_free_shader_code(code);
    }
}

#[test]
fn vkd3d_root_table_versions_round_trip_and_reject_mixed_heaps() {
    unsafe {
        let mut ranges = [0u32, 4, 7, 2, u32::MAX, 1, 1, 0, 1, 5];
        let mut params = [0usize, 2, ptr(&ranges), 5, 2, 6 | (3 << 32), 0, 0];
        let original = [1usize, 2, ptr(&params), 0, 0, 1];
        let mut v11 = [0usize; 6];
        assert_eq!(
            vkd3d_shader_convert_root_signature(dst(&mut v11), 1, ptr(&original)),
            BAD_ARGUMENT
        );
        assert_eq!(
            vkd3d_shader_convert_root_signature(dst(&mut v11), 2, ptr(&original)),
            S_OK
        );
        assert_eq!(v11[0], 2);
        let p = read::<[usize; 8]>(v11[2]).unwrap();
        assert_eq!(p[6], 2);
        let v11_ranges = read::<[u32; 12]>(p[2]).unwrap();
        assert_eq!(v11_ranges, [0, 4, 7, 2, 3, u32::MAX, 1, 1, 0, 1, 3, 5]);
        let mut code = Code::default();
        assert_eq!(
            vkd3d_shader_serialize_root_signature(ptr(&v11), dst(&mut code), 0),
            S_OK
        );
        vkd3d_shader_free_root_signature(dst(&mut v11));
        assert_eq!(v11, [0; 6]);
        assert!(dxil_metal::dxbc::verify_checksum(code.bytes().unwrap()));
        let mut parsed = [0usize; 6];
        assert_eq!(
            vkd3d_shader_parse_root_signature(ptr(&code), dst(&mut parsed), 0),
            S_OK
        );
        vkd3d_shader_free_shader_code(ptr(&code));
        let mut converted = [0usize; 6];
        assert_eq!(
            vkd3d_shader_convert_root_signature(dst(&mut converted), 1, ptr(&parsed)),
            S_OK
        );
        vkd3d_shader_free_root_signature(dst(&mut parsed));
        let converted_params = read::<[usize; 8]>(converted[2]).unwrap();
        assert_eq!(converted_params[3..], params[3..]);
        assert_eq!(read::<[u32; 10]>(converted_params[2]), Some(ranges));
        vkd3d_shader_free_root_signature(dst(&mut converted));
        ranges[5] = 3;
        let mut msg = 0usize;
        assert_eq!(
            vkd3d_shader_serialize_root_signature(ptr(&original), dst(&mut code), dst(&mut msg)),
            BAD_ARGUMENT
        );
        assert_ne!(msg, 0);
        vkd3d_shader_free_messages(msg);
        params[2] = 1;
        assert_eq!(
            vkd3d_shader_serialize_root_signature(ptr(&original), dst(&mut code), 0),
            BAD_ARGUMENT
        );
        assert_eq!(
            vkd3d_serialize_versioned_root_signature(ptr(&original), dst(&mut msg), 0),
            E_INVALIDARG
        );
        assert_eq!(msg, 0);
        std::hint::black_box((ranges, params));
    }
}

#[test]
fn vkd3d_instance_chain_and_native_device_lifetimes() {
    use crate::d3d12::{
        com::{com_release, DXGI_ERROR_UNSUPPORTED},
        vtables::*,
    };
    use d3d12_metal::types::{CommandQueueDesc, HeapProperties, ResourceDesc};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};
    // Inject a tiny in-process loader to observe requested extension names
    // and handle ownership independently of installed Vulkan drivers.
    static DESTROYED: AtomicU32 = AtomicU32::new(0);
    unsafe extern "win64" fn signal(_: usize) -> i32 {
        S_OK
    }
    unsafe extern "win64" fn enumerate(_: usize, count: usize, out: usize) -> i32 {
        if out != 0 {
            if read::<u32>(count) != Some(1) {
                return -3;
            }
            write(
                out,
                crate::misc::vulkan_1::VkExtensionProperties::new("VK_test_required", 1),
            );
        }
        write(count, 1u32);
        0
    }
    unsafe extern "win64" fn open(info: usize, alloc: usize, out: usize) -> i32 {
        use crate::misc::vulkan_1::VkInstanceCreateInfo;
        let Some(info) = read::<VkInstanceCreateInfo>(info) else {
            return -3;
        };
        if info.s_type != 1 || info.enabled_extension_count != 1 || alloc != 0 {
            return -3;
        }
        let name = info.pp_enabled_extension_names.read_unaligned();
        if std::ffi::CStr::from_ptr(name) != c"VK_test_required" {
            return -3;
        }
        let app = info.p_application_info.read_unaligned();
        if app.api_version != 0x400000 {
            return -3;
        }
        write(out, 0xaa55usize);
        0
    }
    unsafe extern "win64" fn close(instance: usize, alloc: usize) {
        if instance == 0xaa55 && alloc == 0 {
            DESTROYED.fetch_add(1, Ordering::Relaxed);
        }
    }
    unsafe extern "win64" fn load(instance: usize, name: *const std::ffi::c_char) -> usize {
        match (instance, std::ffi::CStr::from_ptr(name).to_bytes()) {
            (0, b"vkEnumerateInstanceExtensionProperties") => enumerate as *const () as usize,
            (0, b"vkCreateInstance") => open as *const () as usize,
            (0xaa55, b"vkDestroyInstance") => close as *const () as usize,
            _ => 0,
        }
    }
    unsafe {
        let required = [c"VK_test_required".as_ptr()];
        let optional = [c"VK_test_optional".as_ptr()];
        let mut chain = [3usize, 0, ptr(&optional), 1];
        let mut ii = InstanceInfo {
            next: ptr(&chain),
            signal: signal as *const () as usize,
            wchar: 2,
            proc: load as *const () as usize,
            names: ptr(&required),
            count: 1,
            ..Default::default()
        };
        let mut instance = 123usize;
        chain[1] = ptr(&chain);
        assert_eq!(
            vkd3d_create_instance(ptr(&ii), dst(&mut instance)),
            E_INVALIDARG
        );
        chain[1] = 0;
        ii.next = ptr(&chain);
        ii.names = ptr(&optional);
        assert_eq!(vkd3d_create_instance(ptr(&ii), dst(&mut instance)), E_FAIL);
        assert_eq!(instance, 123);
        ii.names = ptr(&required);
        assert_eq!(vkd3d_create_instance(ptr(&ii), dst(&mut instance)), S_OK);
        assert_eq!(vkd3d_instance_get_vk_instance(instance), 0xaa55);
        assert_eq!(vkd3d_instance_incref(instance), 2);
        assert_eq!(vkd3d_instance_decref(instance), 1);
        let mut device = 123usize;
        let mut di = DeviceInfo {
            kind: 1,
            level: 0xb000,
            instance,
            physical: 1,
            ..Default::default()
        };
        let iid = ptr(&IID_ID3D12Device);
        assert_eq!(
            vkd3d_create_device(ptr(&di), iid, dst(&mut device)),
            DXGI_ERROR_UNSUPPORTED
        );
        assert_eq!(device, 123);
        di.physical = 0;
        match vkd3d_create_device(ptr(&di), iid, 0) {
            DXGI_ERROR_UNSUPPORTED => {
                assert_eq!(vkd3d_instance_decref(instance), 0);
            }
            crate::types::S_FALSE => {
                assert_eq!(vkd3d_create_device(ptr(&di), iid, dst(&mut device)), S_OK);
                assert_eq!(vkd3d_instance_decref(instance), 1);
                assert_eq!(vkd3d_instance_from_device(device), instance);
                assert_eq!(vkd3d_get_device_parent(device), 0);
                assert_eq!(vkd3d_get_vk_device(device), 0);
                assert_eq!(vkd3d_get_vk_physical_device(device), 0);
                let image = ImageInfo {
                    kind: 2,
                    image: 1,
                    desc: ResourceDesc {
                        Dimension: 3,
                        Width: 64,
                        Height: 64,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: 28,
                        SampleCount: 1,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut imported = 42usize;
                assert_eq!(
                    vkd3d_create_image_resource(device, ptr(&image), dst(&mut imported)),
                    DXGI_ERROR_UNSUPPORTED
                );
                assert_eq!(imported, 42);
                let mut resource = null_mut();
                let props = HeapProperties {
                    Type: 1,
                    CreationNodeMask: 1,
                    VisibleNodeMask: 1,
                    ..Default::default()
                };
                assert_eq!(
                    crate::d3d12::resource::create_committed(
                        &props,
                        0,
                        &image.desc,
                        0,
                        null(),
                        &IID_ID3D12Resource,
                        &mut resource
                    ),
                    S_OK
                );
                assert_eq!(vkd3d_resource_incref(resource as usize), 2);
                assert_eq!(vkd3d_resource_decref(resource as usize), 1);
                assert_eq!(com_release(resource), 0);
                let mut queue = null_mut();
                assert_eq!(
                    crate::d3d12::queue::create(
                        &CommandQueueDesc::default(),
                        &IID_ID3D12CommandQueue,
                        &mut queue
                    ),
                    S_OK
                );
                let cf = ID3D12Device14
                    .iter()
                    .position(|&s| s == "CreateFence")
                    .unwrap();
                let create_fence = read::<usize>(read::<usize>(device).unwrap() + cf * 8).unwrap();
                let mut fence = 0usize;
                assert_eq!(
                    crate::call_guest8(
                        create_fence,
                        device as u64,
                        0,
                        0,
                        ptr(&IID_ID3D12Fence) as u64,
                        dst(&mut fence) as u64,
                        0,
                        0,
                        0
                    ) as i32,
                    S_OK
                );
                assert_eq!(
                    vkd3d_queue_signal_on_cpu(queue as usize, device, 1),
                    E_INVALIDARG
                );
                assert_eq!(vkd3d_queue_signal_on_cpu(queue as usize, fence, 123), S_OK);
                assert_eq!(
                    crate::d3d12::fence::from_ptr(fence as _)
                        .unwrap()
                        .f
                        .completed(),
                    123
                );
                assert_eq!(com_release(fence as _), 0);
                assert_eq!(com_release(queue), 0);
                assert_eq!(com_release(device as _), 0);
            }
            hr => panic!("D3D12 capability probe returned {hr:#x}"),
        }
        assert_eq!(DESTROYED.load(Ordering::Relaxed), 1);
        assert_eq!(vkd3d_instance_get_vk_instance(instance), 0);
    }
}

#[test]
fn partial_planar_nv12_and_yv12_copy_blit_and_update() {
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let nv_desc = Desc {
            kind: 3,
            format: NV12,
            width: 8,
            height: 6,
            depth: 1,
            access: 13,
            ..Default::default()
        };
        let nv_src = texture(dev, nv_desc, 1, 1, 0, 0);
        let nv_dst = texture(dev, nv_desc, 1, 1, 0, 0);
        let mut patch = [0u8; 24];
        patch[..16].fill(0x31);
        for uv in patch[16..].chunks_exact_mut(2) {
            uv.copy_from_slice(&[0x82, 0x93]);
        }
        let area = [2u32, 2, 6, 6, 0, 1];
        wined3d_device_context_update_sub_resource(
            ctx,
            nv_src,
            0,
            ptr(&area),
            ptr(&patch),
            4,
            24,
            0,
        );
        let snap = capture(nv_src, 0, [0, 0, 8, 6, 0, 1]).unwrap();
        let bytes = std::slice::from_raw_parts(snap.addr() as *const u8, snap.size as usize);
        assert_eq!(bytes[0], 0);
        assert_eq!(bytes[2 * 8 + 1], 0);
        assert_eq!(bytes[2 * 8 + 2], 0x31);
        assert_eq!(bytes[5 * 8 + 5], 0x31);
        assert_eq!(&bytes[48 + 2..48 + 4], &[0, 0]);
        assert_eq!(&bytes[48 + 8 + 2..48 + 8 + 4], &[0x82, 0x93]);
        assert_eq!(
            wined3d_device_context_copy_sub_resource_region(
                ctx,
                nv_dst,
                0,
                4,
                0,
                0,
                nv_src,
                0,
                ptr(&area),
                0
            ),
            S_OK
        );
        let snap = capture(nv_dst, 0, [0, 0, 8, 6, 0, 1]).unwrap();
        let bytes = std::slice::from_raw_parts(snap.addr() as *const u8, snap.size as usize);
        assert_eq!(bytes[3], 0);
        assert_eq!(bytes[4], 0x31);
        assert_eq!(bytes[3 * 8 + 7], 0x31);
        assert_eq!(&bytes[48 + 4..48 + 6], &[0x82, 0x93]);
        assert_eq!(&bytes[48 + 16 + 4..48 + 16 + 6], &[0, 0]);
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                nv_dst,
                0,
                ptr(&[2i32, 2, 6, 6]),
                nv_dst,
                0,
                ptr(&[4i32, 0, 8, 4]),
                0,
                0,
                1
            ),
            S_OK
        );
        let snap = capture(nv_dst, 0, [0, 0, 8, 6, 0, 1]).unwrap();
        let bytes = std::slice::from_raw_parts(snap.addr() as *const u8, snap.size as usize);
        assert_eq!(bytes[2 * 8 + 2], 0x31);
        assert_eq!(bytes[5 * 8 + 5], 0x31);
        assert_eq!(&bytes[48 + 8 + 2..48 + 8 + 4], &[0x82, 0x93]);
        assert_eq!(&bytes[48 + 16 + 4..48 + 16 + 6], &[0x82, 0x93]);
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                nv_dst,
                0,
                ptr(&[1i32, 0, 5, 4]),
                nv_src,
                0,
                ptr(&[0i32, 0, 4, 4]),
                0,
                0,
                1
            ),
            INVALID
        );
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                nv_dst,
                0,
                ptr(&[0i32, 0, 8, 6]),
                nv_src,
                0,
                ptr(&[0i32, 0, 4, 4]),
                0,
                0,
                1
            ),
            NOT_AVAILABLE
        );
        let yv_desc = Desc {
            format: YV12,
            ..nv_desc
        };
        let yv_src = texture(dev, yv_desc, 1, 1, 0, 0);
        let yv_dst = texture(dev, yv_desc, 1, 1, 0, 0);
        let mut yv_patch = [0u8; 24];
        yv_patch[..16].fill(0x44);
        yv_patch[16..20].fill(0x55);
        yv_patch[20..24].fill(0x66);
        wined3d_device_context_update_sub_resource(
            ctx,
            yv_src,
            0,
            ptr(&area),
            ptr(&yv_patch),
            4,
            24,
            0,
        );
        assert_eq!(
            wined3d_device_context_copy_sub_resource_region(
                ctx,
                yv_dst,
                0,
                4,
                0,
                0,
                yv_src,
                0,
                ptr(&area),
                0
            ),
            S_OK
        );
        let snap = capture(yv_dst, 0, [0, 0, 8, 6, 0, 1]).unwrap();
        let bytes = std::slice::from_raw_parts(snap.addr() as *const u8, snap.size as usize);
        assert_eq!(bytes[0], 0);
        assert_eq!(bytes[4], 0x44);
        assert_eq!(bytes[48 + 1], 0);
        assert_eq!(bytes[48 + 2], 0x55);
        assert_eq!(bytes[48 + 4 + 3], 0x55);
        assert_eq!(bytes[60 + 2], 0x66);
        assert_eq!(bytes[60 + 8 + 2], 0);
        for tex in [nv_src, nv_dst, yv_src, yv_dst] {
            assert_eq!(wined3d_texture_decref(tex), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn gdi_dc_supports_16bit_24bit_shadow_sync_and_rejects_non_ddi_and_p8() {
    use crate::misc::gdi32;
    unsafe {
        let dev = device();
        let tex565 = texture(
            dev,
            Desc {
                format: RGB565,
                ..bgra(4, 2)
            },
            1,
            1,
            8,
            0,
        );
        let mut map = Mapped::default();
        assert_eq!(
            wined3d_resource_map(tex565, 0, dst(&mut map), 0, MAP_WRITE),
            S_OK
        );
        write(map.data, 0xf800u16);
        assert_eq!(wined3d_resource_unmap(tex565, 0), S_OK);
        let mut dc = 0usize;
        assert_eq!(wined3d_texture_get_dc(tex565, 0, dst(&mut dc)), S_OK);
        assert_ne!(dc, 0);
        assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x000000ff);
        assert_eq!(gdi32::SetPixel(dc, 1, 0, 0x00ff0000), 0x00ff0000);
        assert_eq!(wined3d_texture_release_dc(tex565, 0, dc), S_OK);
        assert_eq!(
            wined3d_resource_map(tex565, 0, dst(&mut map), 0, MAP_READ),
            S_OK
        );
        assert_eq!(read::<u16>(map.data), Some(0xf800));
        assert_eq!(read::<u16>(map.data + 2), Some(0x001f));
        assert_eq!(wined3d_resource_unmap(tex565, 0), S_OK);
        let tex24 = texture(
            dev,
            Desc {
                format: 1,
                ..bgra(2, 2)
            },
            1,
            1,
            8,
            0,
        );
        dc = 0;
        assert_eq!(wined3d_texture_get_dc(tex24, 0, dst(&mut dc)), S_OK);
        assert_eq!(gdi32::SetPixel(dc, 1, 0, 0x00112233), 0x00112233);
        assert_eq!(wined3d_texture_release_dc(tex24, 0, dc), S_OK);
        assert_eq!(
            wined3d_resource_map(tex24, 0, dst(&mut map), 0, MAP_READ),
            S_OK
        );
        assert_eq!(read::<[u8; 3]>(map.data + 3), Some([0x11, 0x22, 0x33]));
        assert_eq!(wined3d_resource_unmap(tex24, 0), S_OK);
        let tex_p8 = texture(
            dev,
            Desc {
                format: P8,
                ..bgra(2, 2)
            },
            1,
            1,
            8,
            0,
        );
        let tex_rgba = texture(
            dev,
            Desc {
                format: RGBA,
                ..bgra(2, 2)
            },
            1,
            1,
            8,
            0,
        );
        assert_eq!(
            wined3d_texture_get_dc(tex_p8, 0, dst(&mut dc)),
            NOT_AVAILABLE
        );
        assert_eq!(wined3d_texture_get_dc(tex_rgba, 0, dst(&mut dc)), INVALID);
        for tex in [tex565, tex24, tex_p8, tex_rgba] {
            assert_eq!(wined3d_texture_decref(tex), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn r11g11b10_float_r10g10b10a2_snorm_clears_uav_and_mipmaps() {
    unsafe {
        let uf = Codec::new(56).unwrap();
        let encoded = uf.encode([1.0, 0.5, 1.5, 0.25]);
        assert_eq!(uf.decode(encoded), [1.0, 0.5, 1.5, 1.0]);
        assert_eq!(uf.encode([-2.0, -0.5, -1.0, 0.0]), 0);
        let sn = Codec::new(54).unwrap();
        let sn_raw = sn.encode([-1.0, 0.0, 1.0, -1.0]);
        assert_eq!(sn.decode(sn_raw), [-1.0, 0.0, 1.0, -1.0]);
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let tex = texture(
            dev,
            Desc {
                format: 56,
                usage: 8,
                bind: 0xa8,
                access: 13,
                ..bgra(4, 4)
            },
            1,
            2,
            0,
            0,
        );
        let mut uav = 0usize;
        assert_eq!(
            wined3d_unordered_access_view_create(
                ptr(&[56u32, 0, 0, 1, 0, 1]),
                tex,
                0,
                0,
                dst(&mut uav)
            ),
            S_OK
        );
        let clear_val = [1.0f32.to_bits(), 0.5f32.to_bits(), 1.5f32.to_bits(), 0];
        wined3d_device_context_clear_uav_float(ctx, uav, ptr(&clear_val));
        assert_eq!(pixel32(tex, 0, 0, 0), encoded as u32);
        let srv = wined3d_texture_acquire_identity_srv(tex);
        assert_ne!(srv, 0);
        wined3d_device_context_generate_mipmaps(ctx, srv);
        assert_eq!(pixel32(tex, 1, 0, 0), encoded as u32);
        let depth = texture(
            dev,
            Desc {
                format: 75,
                access: 14,
                ..bgra(4, 4)
            },
            1,
            1,
            0,
            0,
        );
        let bc1 = texture(
            dev,
            Desc {
                format: u32::from_le_bytes(*b"DXT1"),
                access: 14,
                ..bgra(4, 4)
            },
            1,
            1,
            0,
            0,
        );
        let red = [1.0f32, 0.0, 0.0, 1.0];
        assert_eq!(
            wined3d_device_context_clear_sysmem_texture(ctx, depth, 0, 0, 0, ptr(&red)),
            INVALID
        );
        assert_eq!(
            wined3d_device_context_clear_sysmem_texture(ctx, bc1, 0, 0, 0, ptr(&red)),
            NOT_AVAILABLE
        );
        let uint_tex = texture(
            dev,
            Desc {
                format: 60,
                usage: 8,
                bind: 8,
                access: 13,
                ..bgra(4, 4)
            },
            1,
            2,
            0,
            0,
        );
        let mut map = Mapped::default();
        assert_eq!(
            wined3d_resource_map(uint_tex, 0, dst(&mut map), 0, MAP_WRITE),
            S_OK
        );
        write(map.data, 0x01020304u32);
        assert_eq!(wined3d_resource_unmap(uint_tex, 0), S_OK);
        let uint_srv = wined3d_texture_acquire_identity_srv(uint_tex);
        wined3d_device_context_generate_mipmaps(ctx, uint_srv);
        assert_eq!(pixel32(uint_tex, 1, 0, 0), 0);
        assert_eq!(wined3d_unordered_access_view_decref(uav), 0);
        for t in [tex, depth, bc1, uint_tex] {
            assert_eq!(wined3d_texture_decref(t), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn no3d_capability_boundaries_validation_and_deferred_error_continuation() {
    fn dummy_sw_init() {}
    unsafe {
        let dev = device();
        let root = wined3d_device_get_wined3d(dev);
        let ctx = wined3d_device_get_immediate_context(dev);
        let mut out = usize::MAX;
        assert_eq!(
            wined3d_buffer_create(dev, ptr(&[64u32, 1, 1, 14, 0, 0]), 0, 0, 0, dst(&mut out)),
            E_NOTIMPL
        );
        assert_eq!(
            wined3d_texture_create(
                dev,
                ptr(&Desc {
                    usage: 1,
                    ..bgra(4, 4)
                }),
                1,
                1,
                0,
                0,
                0,
                0,
                dst(&mut out)
            ),
            E_NOTIMPL
        );
        assert_eq!(wined3d_register_software_device(root, 0), INVALID);
        assert_eq!(
            wined3d_register_software_device(root, dummy_sw_init as *const () as usize),
            NOT_AVAILABLE
        );
        assert_eq!(set_npatch(dev, -1.0), INVALID);
        assert_eq!(set_npatch(dev, f32::NAN), INVALID);
        assert_eq!(set_npatch(dev, 0.0), S_OK);
        assert_eq!(set_npatch(dev, 0.5), S_OK);
        assert_eq!(set_npatch(dev, 1.0), NOT_AVAILABLE);
        assert_eq!(wined3d_device_get_npatch_mode(dev), 0.0);
        assert_eq!(wined3d_device_set_dialog_box_mode(0, 1), INVALID);
        assert_eq!(wined3d_device_set_dialog_box_mode(dev, 1), S_OK);
        assert_eq!(wined3d_device_set_dialog_box_mode(dev, 0), NOT_AVAILABLE);
        let mut chain_d = chain_desc_for(dev);
        chain_d.flags = 1;
        chain_d.format = 38;
        let mut chain = 0usize;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&chain_d), 0, 0, 0, dst(&mut chain)),
            S_OK
        );
        assert_eq!(wined3d_swapchain_decref(chain), 0);
        chain_d.format = 0xdead;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&chain_d), 0, 0, 0, dst(&mut chain)),
            INVALID
        );
        chain_d.format = u32::from_le_bytes(*b"DXT1");
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&chain_d), 0, 0, 0, dst(&mut chain)),
            NOT_AVAILABLE
        );
        chain_d.format = BGRA;
        chain_d.flags = 0;
        chain_d.samples = 4;
        assert_eq!(
            wined3d_swapchain_create(dev, ptr(&chain_d), 0, 0, 0, dst(&mut chain)),
            NOT_AVAILABLE
        );
        let unsupported_sm = [0xfffe0400u32, 0xffff];
        let sm_desc = [ptr(&unsupported_sm), usize::MAX];
        assert_eq!(
            wined3d_shader_create_vs(dev, ptr(&sm_desc), 0, 0, dst(&mut out)),
            NOT_AVAILABLE
        );
        let bad_so = StreamOutputDesc {
            elements: 0,
            element_count: 1,
            buffer_strides: [0; 4],
            buffer_stride_count: 0,
            rasterizer_stream_idx: 0,
        };
        assert_eq!(
            wined3d_shader_create_gs(dev, ptr(&sm_desc), ptr(&bad_so), 0, 0, dst(&mut out)),
            INVALID
        );
        let bad_stream = StreamOutputDesc {
            elements: 0,
            element_count: 0,
            buffer_strides: [0; 4],
            buffer_stride_count: 0,
            rasterizer_stream_idx: 4,
        };
        assert_eq!(
            wined3d_shader_create_gs(dev, ptr(&sm_desc), ptr(&bad_stream), 0, 0, dst(&mut out)),
            INVALID
        );
        let pos_name = c"POSITION";
        let elem = StreamOutputElement {
            stream_idx: 0,
            semantic_name: pos_name.as_ptr() as usize,
            semantic_idx: 0,
            component_idx: 0,
            component_count: 4,
            output_slot: 0,
        };
        let valid_so = StreamOutputDesc {
            elements: ptr(&elem),
            element_count: 1,
            buffer_strides: [16, 0, 0, 0],
            buffer_stride_count: 1,
            rasterizer_stream_idx: 0,
        };
        assert_eq!(
            wined3d_shader_create_gs(dev, ptr(&sm_desc), ptr(&valid_so), 0, 0, dst(&mut out)),
            NOT_AVAILABLE
        );
        let color_a = texture(dev, bgra(4, 4), 1, 1, 0, 0);
        let color_b = texture(dev, bgra(4, 4), 1, 1, 0, 0);
        let depth = texture(
            dev,
            Desc {
                format: 75,
                ..bgra(4, 4)
            },
            1,
            1,
            0,
            0,
        );
        let full = [0i32, 0, 4, 4];
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                depth,
                0,
                ptr(&full),
                color_a,
                0,
                ptr(&full),
                0,
                0,
                1
            ),
            INVALID
        );
        let bad_rot = [0x30u32, 0, 0, 0, 0, 0];
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                color_b,
                0,
                ptr(&full),
                color_a,
                0,
                ptr(&full),
                0x800,
                ptr(&bad_rot),
                1
            ),
            INVALID
        );
        let zfx = [0x80u32, 0, 0, 0, 0, 0];
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                color_b,
                0,
                ptr(&full),
                color_a,
                0,
                ptr(&full),
                0x800,
                ptr(&zfx),
                1
            ),
            NOT_AVAILABLE
        );
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                color_b,
                0,
                ptr(&full),
                color_a,
                0,
                ptr(&full),
                1,
                0,
                1
            ),
            NOT_AVAILABLE
        );
        let mirror_x = [2u32, 0, 0, 0, 0, 0];
        assert_eq!(
            wined3d_device_context_blt(
                ctx,
                color_b,
                0,
                ptr(&full),
                color_a,
                0,
                ptr(&full),
                0x800,
                ptr(&mirror_x),
                2
            ),
            S_OK
        );
        let overlay = texture(
            dev,
            Desc {
                usage: 0x0800_0000,
                ..bgra(4, 4)
            },
            1,
            1,
            0,
            0,
        );
        assert_eq!(
            wined3d_texture_update_overlay(overlay, 0, 0, color_a, 0, 0, 0x4200),
            INVALID
        );
        assert_eq!(
            wined3d_texture_update_overlay(overlay, 0, 0, color_a, 0, 0, 0x0004_0000),
            INVALID
        );
        assert_eq!(
            wined3d_texture_update_overlay(overlay, 0, ptr(&[0i32, 0, 5, 4]), color_a, 0, 0, 0x4000),
            INVALID_RECT
        );
        assert_eq!(
            wined3d_texture_update_overlay(overlay, 0, 0, color_a, 0, 0, 0x1),
            NOT_AVAILABLE
        );
        assert_eq!(
            wined3d_texture_update_overlay(
                overlay,
                0,
                0,
                color_a,
                0,
                ptr(&[2i32, 3, 6, 7]),
                0x4000
            ),
            S_OK
        );
        let (mut ox, mut oy) = (0i32, 0i32);
        assert_eq!(
            wined3d_texture_get_overlay_position(overlay, 0, dst(&mut ox), dst(&mut oy)),
            S_OK
        );
        assert_eq!((ox, oy), (2, 3));
        assert_eq!(
            wined3d_texture_update_overlay(overlay, 0, 0, color_a, 0, 0, 0x200),
            S_OK
        );
        assert_eq!(
            wined3d_texture_get_overlay_position(overlay, 0, dst(&mut ox), dst(&mut oy)),
            0x88760241u32 as i32
        );
        let mut deferred = 0usize;
        assert_eq!(
            wined3d_deferred_context_create(dev, dst(&mut deferred)),
            S_OK
        );
        assert_eq!(
            wined3d_device_context_copy_sub_resource_region(
                deferred, color_b, 0, 0, 0, 0, color_a, 0, 0, 0
            ),
            S_OK
        );
        let mut q = 0usize;
        assert_eq!(wined3d_query_create(dev, 8, 0, 0, dst(&mut q)), S_OK);
        assert_eq!(wined3d_query_issue(q, 2), S_OK);
        wined3d_device_context_issue_query(deferred, q, 1);
        let mut list = 0usize;
        assert_eq!(
            wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)),
            S_OK
        );
        wined3d_deferred_context_destroy(deferred);
        let mut map = Mapped::default();
        assert_eq!(
            wined3d_resource_map(color_b, 0, dst(&mut map), 0, MAP_WRITE),
            S_OK
        );
        wined3d_device_context_execute_command_list(ctx, list, 1);
        assert_eq!(wined3d_resource_unmap(color_b, 0), S_OK);
        let mut done = 0u32;
        assert_eq!(wined3d_query_get_data(q, dst(&mut done), 4, 0), S_OK);
        assert_eq!(done, 1);
        assert_eq!(wined3d_command_list_decref(list), 0);
        assert_eq!(wined3d_query_decref(q), 0);
        for t in [color_a, color_b, depth, overlay] {
            assert_eq!(wined3d_texture_decref(t), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

fn cs_dxbc(body: &[u32]) -> Vec<u8> {
    let mut shex = Vec::with_capacity((body.len() + 2) * 4);
    shex.extend_from_slice(&0x0005_0050u32.to_le_bytes());
    shex.extend_from_slice(&((body.len() + 2) as u32).to_le_bytes());
    for &w in body {
        shex.extend_from_slice(&w.to_le_bytes());
    }
    dxil_metal::dxbc::build_container(&[(*b"SHEX", &shex)])
}

unsafe fn read_buf_u32(buf: usize, count: usize) -> Vec<u32> {
    let mut map = Mapped::default();
    assert_eq!(
        wined3d_resource_map(buf, 0, dst(&mut map), 0, MAP_READ),
        S_OK
    );
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(read::<u32>(map.data + i * 4).unwrap());
    }
    assert_eq!(wined3d_resource_unmap(buf, 0), S_OK);
    out
}

unsafe fn write_buf_u32(buf: usize, values: &[u32]) {
    let mut map = Mapped::default();
    assert_eq!(
        wined3d_resource_map(buf, 0, dst(&mut map), 0, MAP_WRITE),
        S_OK
    );
    for (i, &v) in values.iter().enumerate() {
        write(map.data + i * 4, v);
    }
    assert_eq!(wined3d_resource_unmap(buf, 0), S_OK);
}

#[test]
fn compute_dispatch_structured_cb_srv_uav_and_pipeline_stats() {
    // [numthreads(2, 2, 1)]
    // idx = vThreadID.y * cb0[0].x + vThreadID.x
    // (a, b) = t0[idx]
    // u0[idx] = { a * cb0[0].y + b + cb0[1].x,
    //             (a ^ cb0[0].z) + (idx << 1),
    //             (vThreadGroupID.y << 16) | vThreadGroupID.x,
    //             (vThreadIDInGroupFlattened << 8) | (vThreadIDInGroup.y << 4) | vThreadIDInGroup.x }
    let dxbc = cs_dxbc(&[
        0x0100_086a, // dcl_globalFlags refactoringAllowed
        0x0400_0059, 0x0020_8000, 0, 2, // dcl_constantbuffer cb0[2], immediateIndexed
        0x0400_00a2, 0x0010_7000, 0, 8, // dcl_resource_structured t0, 8
        0x0400_009e, 0x0011_e000, 0, 16, // dcl_uav_structured u0, 16
        0x0200_005f, 0x0002_0032, // dcl_input vThreadID.xy
        0x0200_005f, 0x0002_1032, // dcl_input vThreadGroupID.xy
        0x0200_005f, 0x0002_2032, // dcl_input vThreadIDInGroup.xy
        0x0200_005f, 0x0002_4001, // dcl_input vThreadIDInGroupFlattened
        0x0200_0068, 3, // dcl_temps 3
        0x0400_009b, 2, 2, 1, // dcl_thread_group 2, 2, 1
        0x0800_0023, 0x0010_0012, 0, 0x0002_001a, 0x0020_800a, 0, 0, 0x0002_000a,
        0x0900_00a7, 0x0010_0032, 1, 0x0010_000a, 0, 0x0000_4001, 0, 0x0010_7e46, 0,
        0x0a00_0023, 0x0010_0012, 2, 0x0010_000a, 1, 0x0020_801a, 0, 0, 0x0010_001a, 1,
        0x0800_001e, 0x0010_0012, 2, 0x0010_000a, 2, 0x0020_800a, 0, 1,
        0x0800_0057, 0x0010_0022, 0, 0x0010_000a, 1, 0x0020_802a, 0, 0,
        0x0700_0029, 0x0010_0042, 0, 0x0010_000a, 0, 0x0000_4001, 1,
        0x0700_001e, 0x0010_0022, 2, 0x0010_001a, 0, 0x0010_002a, 0,
        0x0600_0029, 0x0010_0082, 0, 0x0002_101a, 0x0000_4001, 16,
        0x0600_003c, 0x0010_0042, 2, 0x0010_003a, 0, 0x0002_100a,
        0x0600_0029, 0x0010_0022, 0, 0x0002_4001, 0x0000_4001, 8,
        0x0600_0029, 0x0010_0042, 0, 0x0002_201a, 0x0000_4001, 4,
        0x0700_003c, 0x0010_0022, 0, 0x0010_001a, 0, 0x0010_002a, 0,
        0x0600_003c, 0x0010_0082, 2, 0x0010_001a, 0, 0x0002_200a,
        0x0900_00a8, 0x0011_e0f2, 0, 0x0010_000a, 0, 0x0000_4001, 0, 0x0010_0e46, 2,
        0x0100_003e, // ret
    ]);
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let desc = [dxbc.as_ptr() as usize, dxbc.len()];
        let mut cs = 0usize;
        assert_eq!(wined3d_shader_create_cs(dev, ptr(&desc), 0, 0, dst(&mut cs)), S_OK);
        // 64-byte CB: first 16 bytes are decoy; bind sub-range at offset=16, size=32.
        let width = 6u32;
        let scale = 7u32;
        let xor_mask = 0x55aau32;
        let bias = 19u32;
        let cb_words = [
            999, 999, 999, 999, // decoy vec4 (must be skipped by offset=16)
            width, scale, xor_mask, 0, // cb0[0]
            bias, 0, 0, 0, // cb0[1]
            777, 777, 777, 777, // trailing decoy (outside size=32)
        ];
        let cb_init = Initial { data: ptr(&cb_words), row: 0, slice: 0 };
        let cb = buffer(dev, [64, 0, 4, 14, 0, 0], ptr(&cb_init));
        let mut src_words = Vec::with_capacity(24 * 2);
        for i in 0..24u32 {
            src_words.push(i.wrapping_mul(13).wrapping_add(5));
            src_words.push(i.wrapping_mul(3).wrapping_add(11));
        }
        let src_init = Initial { data: ptr(&src_words[0]), row: 0, slice: 0 };
        let src_buf = buffer(dev, [24 * 8, 0, 8, 14, 0, 8], ptr(&src_init));
        let dst_init_words = vec![0xcccc_ccccu32; 26 * 4];
        let dst_init = Initial { data: ptr(&dst_init_words[0]), row: 0, slice: 0 };
        let dst_buf = buffer(dev, [26 * 16, 0, 0x80, 14, 0, 16], ptr(&dst_init));
        let mut srv = 0usize;
        let mut uav = 0usize;
        assert_eq!(
            wined3d_shader_resource_view_create(ptr(&[0u32, 0, 0, 24, 0, 0]), src_buf, 0, 0, dst(&mut srv)),
            S_OK
        );
        // Bind UAV starting at first_element=1, count=24 so element 0 and element 25 stay sentinels.
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&[0u32, 0, 1, 24, 0, 0]), dst_buf, 0, 0, dst(&mut uav)),
            S_OK
        );
        let cb_range = Range { buffer: cb, offset: 16, size: 32 };
        wined3d_device_context_set_shader(ctx, 5, cs);
        wined3d_device_context_set_constant_buffers(ctx, 5, 0, 1, ptr(&cb_range));
        wined3d_device_context_set_shader_resource_views(ctx, 5, 0, 1, ptr(&srv));
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 1, ptr(&uav), 0);

        let mut stats_q = 0usize;
        assert_eq!(wined3d_query_create(dev, 20, 0, 0, dst(&mut stats_q)), S_OK);
        assert_eq!(wined3d_query_issue(stats_q, 2), S_OK);
        wined3d_device_context_dispatch(ctx, 3, 2, 1);
        assert_eq!(wined3d_query_issue(stats_q, 1), S_OK);
        let mut stats = [0u64; 11];
        assert_eq!(wined3d_query_get_data(stats_q, dst(&mut stats), 88, 0), S_OK);
        assert_eq!(stats[10], 24);

        let got = read_buf_u32(dst_buf, 26 * 4);
        assert_eq!(&got[0..4], &[0xcccc_cccc; 4]);
        assert_eq!(&got[25 * 4..26 * 4], &[0xcccc_cccc; 4]);
        for gy in 0..2u32 {
            for gx in 0..3u32 {
                for ty in 0..2u32 {
                    for tx in 0..2u32 {
                        let x = gx * 2 + tx;
                        let y = gy * 2 + ty;
                        let idx = (y * width + x) as usize;
                        let a = src_words[idx * 2];
                        let b = src_words[idx * 2 + 1];
                        let flat = ty * 2 + tx;
                        let expected = [
                            a.wrapping_mul(scale).wrapping_add(b).wrapping_add(bias),
                            (a ^ xor_mask).wrapping_add((idx as u32) << 1),
                            (gy << 16) | gx,
                            (flat << 8) | (ty << 4) | tx,
                        ];
                        let base = (idx + 1) * 4;
                        assert_eq!(&got[base..base + 4], &expected);
                    }
                }
            }
        }
        wined3d_device_context_reset_state(ctx);
        assert_eq!(wined3d_query_decref(stats_q), 0);
        assert_eq!(wined3d_unordered_access_view_decref(uav), 0);
        assert_eq!(wined3d_shader_resource_view_decref(srv), 0);
        assert_eq!(wined3d_buffer_decref(dst_buf), 0);
        assert_eq!(wined3d_buffer_decref(src_buf), 0);
        assert_eq!(wined3d_buffer_decref(cb), 0);
        assert_eq!(wined3d_shader_decref(cs), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn compute_tgsm_barrier_typed_texture_indirect_deferred_and_predication() {
    // Shader A: [numthreads(4, 1, 1)], TGSM reverse + TGSM atomic_iadd + sync_g_t.
    let tgsm_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0300_00a1, 0x0010_7000, 0, // dcl_resource_raw t0
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0400_009f, 0x0011_f000, 0, 20, // dcl_tgsm_raw g0, 20
        0x0200_005f, 0x0002_0012, // dcl_input vThreadID.x
        0x0200_005f, 0x0002_4001, // dcl_input vThreadIDInGroupFlattened
        0x0200_0068, 2, // dcl_temps 2
        0x0400_009b, 4, 1, 1, // dcl_thread_group 4, 1, 1
        0x0600_0029, 0x0010_0012, 0, 0x0002_000a, 0x0000_4001, 2,
        0x0700_00a5, 0x0010_0022, 0, 0x0010_000a, 0, 0x0010_700a, 0,
        0x0600_0029, 0x0010_0042, 0, 0x0002_4001, 0x0000_4001, 2,
        0x0700_00a6, 0x0011_f012, 0, 0x0010_002a, 0, 0x0010_001a, 0,
        0x0700_00ad, 0x0011_f000, 0, 0x0000_4001, 16, 0x0010_001a, 0,
        0x0100_18be, // sync_g_t
        0x0400_0028, 0x0010_0082, 0, 0x0002_4001,
        0x0700_001e, 0x0010_0082, 0, 0x0010_003a, 0, 0x0000_4001, 3,
        0x0700_0029, 0x0010_0082, 0, 0x0010_003a, 0, 0x0000_4001, 2,
        0x0700_00a5, 0x0010_0012, 1, 0x0010_003a, 0, 0x0011_f00a, 0,
        0x0700_00a5, 0x0010_0022, 1, 0x0000_4001, 16, 0x0011_f00a, 0,
        0x0900_0023, 0x0010_0042, 1, 0x0010_000a, 1, 0x0000_4001, 100, 0x0010_001a, 1,
        0x0700_00a6, 0x0011_e012, 0, 0x0010_000a, 0, 0x0010_002a, 1,
        0x0100_003e,
    ]);
    // Shader B: [numthreads(2, 2, 1)], RWTexture2D<uint> read-modify-write + resinfo_uint.
    let tex_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0400_189c, 0x0011_e000, 0, 0x4444, // dcl_uav_typed_texture2d (uint) u0
        0x0200_005f, 0x0002_0032, // dcl_input vThreadID.xy
        0x0200_0068, 2,
        0x0400_009b, 2, 2, 1,
        0x0700_103d, 0x0010_0032, 0, 0x0000_4001, 0, 0x0011_ee46, 0,
        0x0600_00a3, 0x0010_0012, 1, 0x0002_0046, 0x0011_e00a, 0,
        0x0700_0023, 0x0010_0022, 1, 0x0002_001a, 0x0010_000a, 0, 0x0002_000a,
        0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x0010_001a, 1,
        0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x0010_001a, 0,
        0x0600_00a4, 0x0011_e0f2, 0, 0x0002_0046, 0x0010_000a, 1,
        0x0100_003e,
    ]);
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let mut cs_tgsm = 0usize;
        let mut cs_tex = 0usize;
        let d_a = [tgsm_dxbc.as_ptr() as usize, tgsm_dxbc.len()];
        let d_b = [tex_dxbc.as_ptr() as usize, tex_dxbc.len()];
        assert_eq!(wined3d_shader_create_cs(dev, ptr(&d_a), 0, 0, dst(&mut cs_tgsm)), S_OK);
        assert_eq!(wined3d_shader_create_cs(dev, ptr(&d_b), 0, 0, dst(&mut cs_tex)), S_OK);

        let inputs = [3u32, 5, 7, 11, 2, 4, 8, 16];
        let src_init = Initial { data: ptr(&inputs), row: 0, slice: 0 };
        let src_buf = buffer(dev, [32, 0, 8, 14, 0, 0], ptr(&src_init));
        let dst_buf = buffer(dev, [32, 0, 0x80, 14, 0, 0], 0);
        let ind_words = [0u32, 0, 0, 1, 1, 1]; // offset 12 initially [1, 1, 1]
        let ind_init = Initial { data: ptr(&ind_words), row: 0, slice: 0 };
        let ind_buf = buffer(dev, [24, 0, 0x100, 14, 0, 0], ptr(&ind_init));
        let mut srv = 0usize;
        let mut uav = 0usize;
        assert_eq!(
            wined3d_shader_resource_view_create(ptr(&[69u32, 1, 0, 8, 0, 0]), src_buf, 0, 0, dst(&mut srv)),
            S_OK
        );
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&[69u32, 1, 0, 8, 0, 0]), dst_buf, 0, 0, dst(&mut uav)),
            S_OK
        );

        // Record deferred indirect dispatch, drop caller refs before execution.
        let mut deferred = 0usize;
        assert_eq!(wined3d_deferred_context_create(dev, dst(&mut deferred)), S_OK);
        wined3d_device_context_set_shader(deferred, 5, cs_tgsm);
        wined3d_device_context_set_shader_resource_views(deferred, 5, 0, 1, ptr(&srv));
        wined3d_device_context_set_unordered_access_views(deferred, 1, 0, 1, ptr(&uav), 0);
        wined3d_device_context_dispatch_indirect(deferred, ind_buf, 12);
        // Nothing executed yet during recording.
        assert_eq!(read_buf_u32(dst_buf, 8), vec![0; 8]);
        let mut list = 0usize;
        assert_eq!(wined3d_deferred_context_record_command_list(deferred, 0, dst(&mut list)), S_OK);
        wined3d_deferred_context_destroy(deferred);
        assert_eq!(wined3d_shader_decref(cs_tgsm), 1);
        assert_eq!(wined3d_shader_resource_view_decref(srv), 1);
        assert_eq!(wined3d_unordered_access_view_decref(uav), 1);
        assert_eq!(wined3d_buffer_decref(src_buf), 1);

        // Update indirect args to [2, 1, 1] AFTER recording, BEFORE executing.
        write_buf_u32(ind_buf, &[0, 0, 0, 2, 1, 1]);
        wined3d_device_context_execute_command_list(ctx, list, 1);
        // Group 0 sum = 3+5+7+11 = 26; Group 1 sum = 2+4+8+16 = 30.
        assert_eq!(
            read_buf_u32(dst_buf, 8),
            vec![1126, 726, 526, 326, 1630, 830, 430, 230]
        );

        // Replay the same command list with updated indirect args [1, 1, 1].
        write_buf_u32(dst_buf, &[0; 8]);
        write_buf_u32(ind_buf, &[0, 0, 0, 1, 1, 1]);
        wined3d_device_context_execute_command_list(ctx, list, 1);
        assert_eq!(
            read_buf_u32(dst_buf, 8),
            vec![1126, 726, 526, 326, 0, 0, 0, 0]
        );
        assert_eq!(wined3d_buffer_decref(ind_buf), 1);
        assert_eq!(wined3d_buffer_decref(dst_buf), 1);
        assert_eq!(wined3d_command_list_decref(list), 0);
        assert!(!is::<Resource>(dst_buf));

        // Typed 2D uint texture UAV read-modify-write + predication.
        let tex = texture(
            dev,
            Desc {
                kind: 3,
                format: 72, // R32_UINT
                bind: 0x80,
                width: 4,
                height: 2,
                depth: 1,
                access: 14,
                ..Default::default()
            },
            1,
            1,
            0,
            0,
        );
        let mut tex_uav = 0usize;
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&[72u32, 0, 0, 1, 0, 1]), tex, 0, 0, dst(&mut tex_uav)),
            S_OK
        );
        let seed = [100u32, 0, 0, 0];
        wined3d_device_context_clear_uav_uint(ctx, tex_uav, ptr(&seed));
        wined3d_device_context_set_shader(ctx, 5, cs_tex);
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 1, ptr(&tex_uav), 0);

        let mut pred = 0usize;
        assert_eq!(wined3d_query_create(dev, 9, 0, 0, dst(&mut pred)), S_OK);
        assert_eq!(wined3d_query_issue(pred, 2), S_OK);
        assert_eq!(wined3d_query_issue(pred, 1), S_OK); // signalled count = 0
        wined3d_device_context_set_predication(ctx, pred, 0); // skip when count == 0
        wined3d_device_context_dispatch(ctx, 2, 1, 1);
        assert_eq!(pixel32(tex, 0, 0, 0), 100);
        wined3d_device_context_set_predication(ctx, pred, 1); // run when count == 0
        wined3d_device_context_dispatch(ctx, 2, 1, 1);
        for y in 0..2u32 {
            for x in 0..4u32 {
                assert_eq!(pixel32(tex, 0, x, y), 100 + y * 4 + x + 2);
            }
        }
        wined3d_device_context_reset_state(ctx);
        assert_eq!(wined3d_query_decref(pred), 0);
        assert_eq!(wined3d_unordered_access_view_decref(tex_uav), 0);
        assert_eq!(wined3d_texture_decref(tex), 0);
        assert_eq!(wined3d_shader_decref(cs_tex), 0);
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}

#[test]
fn compute_dispatch_negative_controls_reject_without_partial_writes() {
    // Shader 1: simple raw write u0[0] = 0xdeadbeef.
    let write_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0300_009d, 0x0011_e000, 0,
        0x0400_009b, 1, 1, 1,
        0x0700_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 0xdead_beef,
        0x0100_003e,
    ]);
    // Shader 2: two raw UAVs u0, u1 (tests overlapping UAV aliasing rejection).
    let alias_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0300_009d, 0x0011_e000, 0,
        0x0300_009d, 0x0011_e000, 1,
        0x0400_009b, 1, 1, 1,
        0x0700_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 1,
        0x0700_00a6, 0x0011_e012, 1, 0x0000_4001, 0, 0x0000_4001, 2,
        0x0100_003e,
    ]);
    // Shader 3: valid CS using sample_l after store_raw (must reject with zero writes).
    let sample_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0400_1858, 0x0010_7000, 0, 0x5555, // dcl_resource_texture2d (float) t0
        0x0300_005a, 0x0010_6000, 0, // dcl_sampler s0
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0700_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 0xdead_beef,
        0x0e00_0048, 0x0010_00f2, 0, 0x0000_4002, 0, 0, 0, 0, 0x0010_7e46, 0, 0x0010_6000, 0,
        0x0000_4001, 0,
        0x0100_003e,
    ]);
    // Shader 4: [numthreads(2, 1, 1)] thread 0 writes u0[0] then returns early; thread 1 syncs.
    let non_uniform_dxbc = cs_dxbc(&[
        0x0100_086a,
        0x0300_009d, 0x0011_e000, 0,
        0x0200_005f, 0x0002_2012, // dcl_input vThreadIDInGroup.x
        0x0400_009b, 2, 1, 1,
        0x0200_001f, 0x0002_200a, // if_z vThreadIDInGroup.x
        0x0700_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 0xdead_beef,
        0x0100_003e, // ret
        0x0100_0015, // endif
        0x0100_18be, // sync_g_t
        0x0100_003e, // ret
    ]);
    unsafe {
        let dev = device();
        let ctx = wined3d_device_get_immediate_context(dev);
        let mk_cs = |bytes: &[u8]| {
            let d = [bytes.as_ptr() as usize, bytes.len()];
            let mut h = 0usize;
            assert_eq!(wined3d_shader_create_cs(dev, ptr(&d), 0, 0, dst(&mut h)), S_OK);
            h
        };
        let cs_write = mk_cs(&write_dxbc);
        let cs_alias = mk_cs(&alias_dxbc);
        let cs_sample = mk_cs(&sample_dxbc);
        let cs_non_uniform = mk_cs(&non_uniform_dxbc);

        let sentinel: Vec<u32> = (0..8u32).map(|i| 0x5a5a_0000 + i).collect();
        let s_init = Initial { data: ptr(&sentinel[0]), row: 0, slice: 0 };
        let raw_buf = buffer(dev, [32, 0, 0x80, 14, 0, 0], ptr(&s_init));
        let struct_buf = buffer(dev, [32, 0, 0x80, 14, 0, 8], ptr(&s_init));
        let ind_ok_words = [1u32, 1, 1, 0];
        let ind_init = Initial { data: ptr(&ind_ok_words), row: 0, slice: 0 };
        let ind_ok = buffer(dev, [16, 0, 0x100, 14, 0, 0], ptr(&ind_init));
        let ind_nobind = buffer(dev, [16, 0, 0, 14, 0, 0], ptr(&ind_init));
        let mut raw_uav = 0usize;
        let mut struct_uav = 0usize;
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&[69u32, 1, 0, 8, 0, 0]), raw_buf, 0, 0, dst(&mut raw_uav)),
            S_OK
        );
        assert_eq!(
            wined3d_unordered_access_view_create(ptr(&[0u32, 0, 0, 4, 0, 0]), struct_buf, 0, 0, dst(&mut struct_uav)),
            S_OK
        );

        let mut stats_q = 0usize;
        assert_eq!(wined3d_query_create(dev, 20, 0, 0, dst(&mut stats_q)), S_OK);
        assert_eq!(wined3d_query_issue(stats_q, 2), S_OK);

        // 1. No CS bound.
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 1, ptr(&raw_uav), 0);
        wined3d_device_context_dispatch(ctx, 1, 1, 1);

        // 2. Zero and out-of-bounds group counts.
        wined3d_device_context_set_shader(ctx, 5, cs_write);
        wined3d_device_context_dispatch(ctx, 0, 1, 1);
        wined3d_device_context_dispatch(ctx, 1, 0, 1);
        wined3d_device_context_dispatch(ctx, 1, 1, 0);
        wined3d_device_context_dispatch(ctx, 65536, 1, 1);
        wined3d_device_context_dispatch(ctx, 1025, 1024, 1);

        // 3. Indirect buffer negative controls: null, missing bind flag, unaligned, OOB, busy.
        wined3d_device_context_dispatch_indirect(ctx, 0, 0);
        wined3d_device_context_dispatch_indirect(ctx, ind_nobind, 0);
        wined3d_device_context_dispatch_indirect(ctx, ind_ok, 2);
        wined3d_device_context_dispatch_indirect(ctx, ind_ok, 8);
        wined3d_device_context_dispatch_indirect(ctx, ind_ok, u32::MAX);
        let mut map = Mapped::default();
        assert_eq!(wined3d_resource_map(ind_ok, 0, dst(&mut map), 0, MAP_READ), S_OK);
        wined3d_device_context_dispatch_indirect(ctx, ind_ok, 0);
        assert_eq!(wined3d_resource_unmap(ind_ok, 0), S_OK);

        // 4. Mismatched view kind (structured UAV bound to raw UAV shader).
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 1, ptr(&struct_uav), 0);
        wined3d_device_context_dispatch(ctx, 1, 1, 1);

        // 5. Overlapping UAV aliasing across u0 and u1.
        wined3d_device_context_set_shader(ctx, 5, cs_alias);
        let aliased = [raw_uav, raw_uav];
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 2, ptr(&aliased), 0);
        wined3d_device_context_dispatch(ctx, 1, 1, 1);

        // 6. Unsupported instruction (sample_l) after store_raw.
        wined3d_device_context_set_shader(ctx, 5, cs_sample);
        wined3d_device_context_set_unordered_access_views(ctx, 1, 0, 1, ptr(&raw_uav), 0);
        wined3d_device_context_dispatch(ctx, 1, 1, 1);

        // 7. Non-uniform barrier after thread 0 stores to u0[0].
        wined3d_device_context_set_shader(ctx, 5, cs_non_uniform);
        wined3d_device_context_dispatch(ctx, 1, 1, 1);

        // Zero partial writes and zero counted compute invocations across all 7 controls.
        assert_eq!(wined3d_query_issue(stats_q, 1), S_OK);
        let mut stats = [0u64; 11];
        assert_eq!(wined3d_query_get_data(stats_q, dst(&mut stats), 88, 0), S_OK);
        assert_eq!(stats[10], 0);
        assert_eq!(read_buf_u32(raw_buf, 8), sentinel);
        assert_eq!(read_buf_u32(struct_buf, 8), sentinel);

        wined3d_device_context_reset_state(ctx);
        assert_eq!(wined3d_query_decref(stats_q), 0);
        for u in [raw_uav, struct_uav] {
            assert_eq!(wined3d_unordered_access_view_decref(u), 0);
        }
        for b in [raw_buf, struct_buf, ind_ok, ind_nobind] {
            assert_eq!(wined3d_buffer_decref(b), 0);
        }
        for s in [cs_write, cs_alias, cs_sample, cs_non_uniform] {
            assert_eq!(wined3d_shader_decref(s), 0);
        }
        assert_eq!(wined3d_device_decref(dev), 0);
    }
}
