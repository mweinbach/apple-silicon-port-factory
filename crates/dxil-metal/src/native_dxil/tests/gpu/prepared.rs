//! Run the actual compiler-generated selector walk on a private draw root.
//! Only the eight route words may change. Explicit nulls may be selected,
//! holes must decline, and neither may write a guest fault in the check.
use super::*;
use crate::native_dxil::indexed::{
    self,
    draw::{self, prepared::Route},
};

#[test]
#[ignore = "requires a physical Metal 4 GPU"]
fn checked_filter_grids() {
    let g = Gpu::new();
    let (rs, translation) = super::super::indexed_draw::prepared::linked();
    let library = g.native_library(&translation);
    let check = g
        .compiler
        .compute_pipeline_from_function(None, &library, "paint_pf_filters_v1")
        .unwrap();
    let layout = rs.layout();
    let make = |width, height| {
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::RGBA16Float,
                width,
                height,
                true,
            )
        };
        desc.setUsage(MTLTextureUsage::ShaderRead);
        g.device.newTextureWithDescriptor(&desc).unwrap()
    };
    let texture = make(4, 4);
    let small = make(2, 2);
    let rect = make(4, 2);
    let odd = make(3, 3);
    let single = make(1, 1);
    assert_eq!(texture.mipmapLevelCount(), 3);
    let view = Slot::texture(rid(texture.gpuResourceID()), 0.0, 0);
    let state = |ratio, min, max, bias| {
        let d = MTLSamplerDescriptor::new();
        d.setSupportArgumentBuffers(true);
        d.setMinFilter(MTLSamplerMinMagFilter::Linear);
        d.setMagFilter(MTLSamplerMinMagFilter::Linear);
        d.setMipFilter(MTLSamplerMipFilter::Linear);
        d.setMaxAnisotropy(ratio);
        d.setLodMinClamp(min);
        d.setLodMaxClamp(max);
        let sampler = g.device.newSamplerStateWithDescriptor(&d).unwrap();
        let mut slot = Slot::sampler(rid(sampler.gpuResourceID()), bias);
        let (spatial, word) = sampler::native_words(0x55, ratio as u32, min, max, [3; 3], false);
        slot.texture_view_id = spatial;
        slot.metadata |= u64::from(word) << 32;
        (sampler, slot)
    };
    let linear = state(1, 0., 31., -0.25);
    let pair = state(2, 0., 2., 0.);
    let wide = state(4, 0., 31., 0.);
    let low = state(2, 0.5, 31., 0.);
    let short = state(2, 0., 1., 0.);
    let negative = state(2, 0., 31., -0.25);
    let positive = state(2, 0., 31., 0.25);
    let slots = [linear.1, pair.1];
    let grid = [7, 1, 2];
    let probe = |view_bytes: Option<u64>,
                 root_present: bool,
                 jobs: &[u32],
                 views: [Slot; 2],
                 states: [Slot; 2],
                 groups: [u32; 3],
                 tag: u64,
                 marker: u64,
                 expected: u32| {
        let cbv = g.buffer(&bytes(&[jobs.len() as u32, 0, 0, 0]));
        let offsets = g.buffer(&bytes(jobs));
        let table = g.table(&[Slot::buffer(
            offsets.gpuAddress(),
            view_bytes.unwrap_or(offsets.length() as u64),
        )]);
        let samplers = g.table(&states);
        let records = g.table(&views);
        // Live slot 1 and explicit null 2. Register 64 occupies the
        // last partial page. All absent bits are real holes.
        let pages = g.buffer(&bytes(&[2, 1, 4, 0, 0, 0, 0, 0, 1]));
        let status = g.buffer(&[0; 8]);
        let mut image = layout.new_argument_buffer();
        image.set_root_descriptor(layout, 0, if root_present { cbv.gpuAddress() } else { 0 });
        image.set_descriptor_table(layout, 1, table.gpuAddress());
        image.set_descriptor_table(layout, 2, records.gpuAddress());
        image.set_descriptor_table(layout, 3, samplers.gpuAddress());
        let root = g.buffer(&image.bytes);
        let mut directory = [0u64; 5 * draw::SLOTS];
        let i = 5 * draw::slot(ShaderStage::Fragment, true);
        directory[i..i + 5].copy_from_slice(&[
            marker,
            root.gpuAddress(),
            pages.gpuAddress(),
            records.gpuAddress(),
            status.gpuAddress(),
        ]);
        let dirs = g.buffer(
            &directory
                .into_iter()
                .flat_map(u64::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        assert_eq!(dirs.gpuAddress() & 7, 0);
        image.set_descriptor_table(layout, 2, dirs.gpuAddress() | tag);
        let shadow = g.buffer(&image.bytes);
        let args = g.buffer(&bytes(&groups));
        let result = g.buffer(&[0xdb; 256 + size_of::<Route>() + 256]);
        let d = MTL4ArgumentTableDescriptor::new();
        d.setMaxBufferBindCount(5);
        let bindings = g.device.newArgumentTableWithDescriptor_error(&d).unwrap();
        // Three verified argument indices. All direct and indirect allocations
        // remain resident until submit observes GPU completion.
        unsafe {
            bindings.setAddress_atIndex(shadow.gpuAddress(), 2);
            bindings.setAddress_atIndex(result.gpuAddress() + 256, 3);
            bindings.setAddress_atIndex(args.gpuAddress(), 4);
        }
        g.submit(
            [
                &cbv, &offsets, &table, &samplers, &records, &pages, &status, &root, &dirs,
                &shadow, &args, &result,
            ],
            || {},
            &[&texture, &small, &rect, &odd, &single],
            |encoder| {
                encoder.setComputePipelineState(&check);
                encoder.setArgumentTable(Some(&bindings));
                encoder.dispatchThreadgroups_threadsPerThreadgroup(size([1; 3]), size([1; 3]));
            },
        );
        let data = read(&result);
        assert_eq!(&data[..64], &[0xdbdbdbdb; 64]);
        assert_eq!(&data[72..], &[0xdbdbdbdb; 64]);
        let result = Route {
            selected: data[64..67].try_into().unwrap(),
            reason: data[67],
            ordinary: data[68..71].try_into().unwrap(),
            version: data[71],
        };
        assert_eq!(read(&status), [0; 2]);
        assert_eq!(read(&args), groups);
        assert_eq!(read(&offsets), jobs);
        assert_eq!(result.reason, expected, "{jobs:?} {result:?}");
        assert_eq!(result.selection(groups), Some(expected == 0));
    };
    let views = [Slot::NULL, view];
    let live = &[1, 2, 64];
    if cfg!(feature = "experimental-prepared-reads") {
        // All three words exist in the allocation. The descriptor hides
        // the last byte. The last iteration is where the proof must decline.
        for size in [0, 3, 4, 7, 8, 11] {
            probe(
                Some(size),
                true,
                live,
                views,
                slots,
                grid,
                draw::TAG,
                indexed::MARKER,
                8,
            );
        }
        probe(
            Some(12),
            true,
            live,
            views,
            slots,
            grid,
            draw::TAG,
            indexed::MARKER,
            0,
        );
        probe(
            None,
            false,
            live,
            views,
            slots,
            grid,
            draw::TAG,
            indexed::MARKER,
            8,
        );
    }
    let dispatch = |jobs: &[u32], views, states, groups, tag, marker, expected| {
        probe(
            None, true, jobs, views, states, groups, tag, marker, expected,
        );
    };
    for (jobs, reason) in [
        (&live[..], 0),
        (&[1, 1, 1], 0),
        (&[2, 64], 14),
        (&[1, 32], 5),
        (&[1, 65], 4),
        (&[u32::MAX], 4),
        (&[1; 1025], 6),
    ] {
        dispatch(jobs, views, slots, grid, draw::TAG, indexed::MARKER, reason);
    }
    for (replacement, reason) in [
        (wide.1, 16),
        (linear.1, 16),
        (low.1, 16),
        (short.1, 16),
        (positive.1, 17),
        (negative.1, 18),
    ] {
        dispatch(
            live,
            views,
            [linear.1, replacement],
            grid,
            draw::TAG,
            indexed::MARKER,
            reason,
        );
    }
    dispatch(
        live,
        views,
        [pair.1; 2],
        grid,
        draw::TAG,
        indexed::MARKER,
        16,
    );
    dispatch(live, views, slots, [7, 0, 2], draw::TAG, indexed::MARKER, 9);
    dispatch(live, views, slots, grid, 0, indexed::MARKER, 1);
    dispatch(live, views, slots, grid, draw::TAG, indexed::MARKER ^ 1, 2);
    dispatch(
        live,
        [view, view],
        slots,
        grid,
        draw::TAG,
        indexed::MARKER,
        10,
    );
    dispatch(
        live,
        [Slot::NULL; 2],
        slots,
        grid,
        draw::TAG,
        indexed::MARKER,
        12,
    );
    let mut packed = view;
    packed.metadata |= 1u64 << 32;
    dispatch(
        live,
        [Slot::NULL, packed],
        slots,
        grid,
        draw::TAG,
        indexed::MARKER,
        12,
    );
    let decline = if cfg!(feature = "experimental-prepared-squares") {
        13
    } else {
        0
    };
    for (other, reason) in [
        (&small, 0),
        (&rect, decline),
        (&odd, decline),
        (&single, decline),
    ] {
        let tile = Slot::texture(rid(other.gpuResourceID()), 0., 0);
        dispatch(
            live,
            [Slot::NULL, tile],
            slots,
            grid,
            draw::TAG,
            indexed::MARKER,
            reason,
        );
    }
    dispatch(live, views, slots, grid, draw::TAG, indexed::MARKER, 0);
}
