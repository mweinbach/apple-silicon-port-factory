use super::*;
use d3d12_metal::{layout::PlacedFootprint, metal::cmdlist::CopyLoc};

#[test]
#[ignore = "physical Metal 4 and PORT_SHADER_LINEAR=1"]
fn control_texture_store_buffer_dimensions_and_late_data() {
    let q = gpu();
    let dxil = signed(include_bytes!(
        "../../../dxil-metal/tests/fixtures/linear_texture.cs.dxil"
    ));
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&dxil).unwrap());
    let p = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "texture and size").unwrap());
    let trial = p.linear_trial().unwrap();
    let flat = trial.wait().unwrap();
    let tex = |flags| {
        resource(ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 10,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 42,
            SampleCount: 1,
            Flags: flags,
            ..Default::default()
        })
    };
    let src = tex(0);
    let dst = tex(resource_flags::ALLOW_UNORDERED_ACCESS);
    let staging = buffer(64, false);
    let fp = PlacedFootprint {
        format: 42,
        width: 10,
        height: 1,
        depth: 1,
        row_pitch: 256,
        ..Default::default()
    };
    let copy = |tex: &Resource, to_texture| {
        record(
            &q,
            |l| {
                let a = CopyLoc::Subresource(tex, 0);
                let b = CopyLoc::Footprint(&staging, fp);
                let (dest, from) = if to_texture { (a, b) } else { (b, a) };
                l.copy_texture_region(dest, [0; 3], from, None).unwrap();
            },
            || {},
        );
    };
    fill(&staging, |i| 11 * i as u32);
    copy(&src, true);
    let cb = buffer(64, false);
    let data = buffer(16, false);
    fill(&data, |i| 100 + i as u32);
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 4, true, "permuted ranges").unwrap();
    put(&heap, 0, views::uav_entry(Some(&dst), None).unwrap());
    put(&heap, 1, views::cbv_entry(cb.gpu_va, 256));
    put(&heap, 2, Entry::buffer(data.gpu_va + 16, 32).to_bytes());
    let bind = |root: &mut RootState| {
        root.set_root_signature(rs.clone()).unwrap();
        root.set_table(0, heap.gpu_base).unwrap();
    };
    let mut root = RootState::default();
    bind(&mut root);
    let mut ring = UploadRing::default();
    // Never submit invalid bindings. Test the same guards the renderer runs.
    let mut decline = || {
        flat.encoder
            .upload_live(&mut ring, &root, [heap.gpu_base, 0])
            .unwrap_err()
    };
    assert!(decline().contains("null"));
    put(&heap, 3, views::srv_entry(Some(&dst), None).unwrap());
    assert!(decline().contains("more than once"));
    put(&heap, 3, views::srv_entry(Some(&src), None).unwrap());
    put(&heap, 0, views::srv_entry(Some(&src), None).unwrap());
    assert!(decline().contains("2D view"));
    put(&heap, 0, views::uav_entry(Some(&dst), None).unwrap());
    put(&heap, 1, Entry::buffer(cb.gpu_va, 8).to_bytes());
    assert!(decline().contains("CBV size"));
    put(&heap, 1, views::cbv_entry(cb.gpu_va, 256));

    let reset = || {
        fill(&staging, |_| GUARD);
        copy(&dst, true)
    };
    let check = || {
        copy(&dst, false);
        let mut expected = [GUARD; 10];
        for x in 1..=8 {
            expected[x as usize] = 11 * x + (100 + x + 3) + 31 + 10 + 1 + 32;
        }
        assert_eq!(words(&staging)[..10], expected);
    };
    reset();
    fill(&cb, |_| 31);
    dispatch(&q, &p.pso, root.flush(&mut ring).unwrap(), p.threadgroup);
    check();
    reset();
    fill(&cb, |_| 7);
    // DATA_VOLATILE leaves the address stable. Both buffers and textures must
    // still be read by the GPU at execution, including this post-close change.
    record(
        &q,
        |l| {
            l.set_compute_pipeline(p.clone());
            l.set_descriptor_heaps(heap.gpu_base, 0);
            bind(&mut l.compute_root);
            l.dispatch(1, 1, 1).unwrap();
        },
        || fill(&cb, |_| 31),
    );
    assert_eq!(
        trial.stats().encoded,
        1,
        "{:?}",
        trial.first_guard_failure()
    );
    check();
}
