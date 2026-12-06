//! Run the same DXIL and physical descriptor images through both native
//! optimization modes and optionally the reference producer. Check legally
//! unordered results by their exact sets, never by lane scheduling order.
use super::super::uav as fixtures;
use super::*;
use crate::runtime::BufferView;
mod capture;
mod coherence;
mod mip;

const GUARD: u32 = 0xdad0_fade;
const N: usize = 128;
const RW: MTLTextureUsage = MTLTextureUsage::ShaderRead.union(MTLTextureUsage::ShaderWrite);

fn counter_texture(b: &Buffer, offset: usize, words: usize) -> (Texture, CounterView) {
    let usage = RW | MTLTextureUsage::ShaderAtomic;
    let td = unsafe {
        MTLTextureDescriptor::textureBufferDescriptorWithPixelFormat_width_resourceOptions_usage(
            MTLPixelFormat::R32Uint,
            words,
            b.resourceOptions(),
            usage,
        )
    };
    let t = b
        .newTextureWithDescriptor_offset_bytesPerRow(&td, offset, words * 4)
        .unwrap();
    assert!(CounterView::from_metal(&t, RW).is_err());
    let view = CounterView::from_metal(&t, td.usage()).unwrap();
    (t, view)
}

fn counter_slot(data: &Buffer, start: u64, words: u64, texture: &Texture, bias: u32) -> Slot {
    Slot::buffer_view(&BufferView {
        gpu_va: data.gpuAddress() + start * 4,
        size: words * 4,
        texture_buffer_view_id: rid(texture.gpuResourceID()),
        texture_view_offset_in_elements: bias,
        typed_buffer: false,
    })
}

fn transfer(g: &Gpu, reference: bool) {
    let rs = fixtures::table_root(5);
    let l = rs.layout();
    for dxil in fixtures::COUNTERS {
        let opts = CompileOptions::default();
        let t = translate(&CompileRequest::new(dxil, Some(&rs), &opts)).unwrap();
        for k in g.kernels(dxil, &rs, reference) {
            // Compare every producer on D3D-aligned placements. Also exercise
            // the internal nonzero element bias on native alone. The tested
            // converter always updated word zero of its counter texture.
            for biased in [false, true] {
                if biased && k.reference {
                    continue;
                }
                let bias = |i: usize| if biased { i } else { 0 };
                let word = |i: usize| 1024 * i + bias(i);
                // Deliberately wrap both unsigned ticket streams. Append and
                // consume use separate, in-bounds streams with a nonzero base.
                let up = u32::MAX - 47;
                let down = 53u32;
                let mut counters = vec![GUARD; 4 * 1024];
                let mut src = vec![GUARD; 2 * (N + 4)];
                for i in 0..N {
                    src[2 * i + 4] = i as u32;
                    src[2 * i + 5] = i as u32 * 11;
                }
                let source = g.buffer(&bytes(&src));
                let target = g.buffer(&bytes(&vec![GUARD; src.len()]));
                let unused = g.buffer(&bytes(&[GUARD; 14]));
                let result = g.buffer(&bytes(&[GUARD; 4 * N + 2]));
                let starts = [N as u32 + 1, 1, up, down];
                for (i, start) in starts.into_iter().enumerate() {
                    counters[word(i)] = start;
                }
                let words = g.buffer(&bytes(&counters));
                let mut slots = vec![];
                let mut textures = vec![];
                for (i, (data, size)) in [
                    (&source, 2 * N + 2),
                    (&target, 2 * N + 2),
                    (&unused, 9),
                    (&unused, 9),
                ]
                .into_iter()
                .enumerate()
                {
                    let (texture, view) = counter_texture(&words, 4096 * i, bias(i) + 1);
                    let slot = counter_slot(
                        data,
                        if i < 2 { 2 } else { 1 },
                        size as u64,
                        &texture,
                        bias(i) as u32,
                    );
                    let check = |s: Slot| t.access[i].check_counter_descriptor(&s, view);
                    assert_eq!(
                        check(slot).unwrap(),
                        words.gpuAddress() + 4 * word(i) as u64
                    );
                    assert!(check(Slot::NULL).is_err());
                    assert!(check(Slot {
                        texture_view_id: 0,
                        ..slot
                    })
                    .is_err());
                    assert!(check(Slot {
                        metadata: slot.metadata + (1u64 << 32),
                        ..slot
                    })
                    .is_err());
                    assert!(check(Slot {
                        metadata: slot.metadata | (1u64 << 63),
                        ..slot
                    })
                    .is_err());
                    slots.push(slot);
                    textures.push(texture);
                }
                slots.push(Slot::buffer(result.gpuAddress() + 4, (16 * N) as u64));
                let table = g.table(&slots);
                let mut root = l.new_argument_buffer();
                root.set_descriptor_table(l, 0, table.gpuAddress());
                g.dispatch(
                    &k,
                    &root.bytes,
                    &[&table, &source, &target, &unused, &result, &words],
                    &[],
                    [4, 1, 1],
                );
                counters[0] = 1;
                counters[word(1)] = 1 + N as u32;
                counters[word(2)] = up.wrapping_add(N as u32 + 1);
                counters[word(3)] = down.wrapping_sub(N as u32);
                assert_eq!(read(&words), counters, "reference={}", k.reference);
                assert_eq!(read(&source), src);
                assert_eq!(read(&unused), [GUARD; 14]);
                let output = read(&target);
                assert_eq!(&output[..4], &[GUARD; 4]);
                assert_eq!(&output[4 + 2 * N..], &[GUARD; 4]);
                let mut items: Vec<_> = output[4..4 + 2 * N]
                    .chunks_exact(2)
                    .map(|p| (p[0] ^ 0xabcddcba, p[1]))
                    .collect();
                items.sort_unstable();
                assert!(items
                    .into_iter()
                    .eq((0..N as u32).map(|i| (i, 11 * i + 37))));
                let tickets = read(&result);
                assert_eq!((tickets[0], tickets[4 * N + 1]), (GUARD, GUARD));
                let mut increments = [false; N + 1];
                let mut decrements = [false; N];
                for p in tickets[1..=4 * N].chunks_exact(4) {
                    let a = p[0].wrapping_sub(up) as usize;
                    let b = down.wrapping_sub(1).wrapping_sub(p[1]) as usize;
                    assert!(!std::mem::replace(&mut increments[a], true));
                    assert!(!std::mem::replace(&mut decrements[b], true));
                    assert_eq!(&p[2..], &[9, 4]);
                }
                // The one missing increment is the deliberately discarded
                // result in lane zero, sequenced after that lane's first ticket.
                assert!(
                    increments.iter().position(|&v| !v).unwrap()
                        > tickets[1].wrapping_sub(up) as usize
                );
            }
        }
    }
}

// One descriptor updates two independent words. Allocation order and
// data RMW order can differ, so check the multiset of returned old values.
fn data_interlocked(g: &Gpu, reference: bool) {
    let rs = fixtures::table_root(1);
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(fixtures::DATA_RMW, Some(&rs), &opts)).unwrap();
    for k in g.kernels(fixtures::DATA_RMW, &rs, reference) {
        let mut init = [GUARD; N + 3];
        init[1] = 3;
        let data = g.buffer(&bytes(&init));
        let words = g.buffer(&bytes(&[0, GUARD]));
        let (texture, view) = counter_texture(&words, 0, 1);
        let slot = counter_slot(&data, 1, (N + 1) as u64, &texture, 0);
        assert_eq!(
            t.access[0].check_counter_descriptor(&slot, view).unwrap(),
            words.gpuAddress()
        );
        let table = g.table(&[slot]);
        let mut root = rs.layout().new_argument_buffer();
        root.set_descriptor_table(rs.layout(), 0, table.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&table, &data, &words], &[], [4, 1, 1]);
        assert_eq!(read(&words), [N as u32, GUARD]);
        let mut got = read(&data);
        assert_eq!([got[0], got[1], got[N + 2]], [GUARD, 3 + N as u32, GUARD]);
        got[2..N + 2].sort_unstable();
        assert!(got[2..N + 2].iter().copied().eq(3..3 + N as u32));
    }
}

#[test]
#[ignore = "requires Metal 4"]
fn dispatch_counters() {
    let g = Gpu::new();
    transfer(&g, false);
    data_interlocked(&g, false);
}

#[test]
#[ignore = "requires Metal 4 and the reference converter"]
fn compare_counters() {
    let g = Gpu::new();
    transfer(&g, true);
    data_interlocked(&g, true);
}
