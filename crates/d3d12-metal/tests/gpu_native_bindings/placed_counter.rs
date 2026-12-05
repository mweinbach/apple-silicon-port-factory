//! A table entry names data and a separately allocated counter. Both can
//! have their own dormant aliases, including ones with the same address.
use super::*;
use d3d12_metal::metal::cmdlist::Barrier;

const STRIDE: u64 = 65536;
const WORD: u64 = 4096;
const DATA_BYTES: u64 = 36 * 4;
const COUNT_BYTES: u64 = WORD + 8;

pub(super) fn run(q: &Queue) {
    let rs = signature(
        vec![Param::DescriptorTable(vec![range(Class::Uav, 0, 0, 1, 3)])],
        vec![],
    );
    let shader = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/counter_data.dxil");
    let p = Arc::new(ComputePipeline::new(rs.clone(), shader, "placed counter").unwrap());
    let parent = Arc::new(
        Heap::new(
            &HeapDesc {
                SizeInBytes: 2 * STRIDE,
                Properties: HeapProperties {
                    Type: heap_type::DEFAULT,
                    ..Default::default()
                },
                ..Default::default()
            },
            "counter handoff",
        )
        .unwrap(),
    );
    let at = |offset, width| {
        Resource::new_placed_default(
            &parent,
            offset,
            &ResourceDesc {
                Dimension: dim::BUFFER,
                Width: width,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            },
            "counter or data",
        )
        .unwrap()
    };
    let data = [at(0, DATA_BYTES), at(0, DATA_BYTES)];
    let count = [at(STRIDE, COUNT_BYTES), at(STRIDE, COUNT_BYTES)];
    let conflict = at(0, COUNT_BYTES);
    let gone = at(STRIDE, COUNT_BYTES);
    let mut initial = [GUARD; 36];
    initial[1] = 19;
    let mut words = [GUARD; 1026];
    words[1024] = 0;
    let upload = buffer(&initial);
    let reset = buffer(&words);
    let result = [buffer(&[!GUARD; 36]), buffer(&[!GUARD; 36])];
    let counters = [buffer(&[!GUARD; 1026]), buffer(&[!GUARD; 1026])];
    let visible = tracked::new(8, true, "late counter table").unwrap();
    let stage = tracked::new(6, false, "staged counters").unwrap();
    let src = stage.cpu_base;
    let dst = visible.cpu_base + 3 * STEP;
    let write = |i: usize, d: &Resource, c: &Resource, n: u32| unsafe {
        tracked::write_uav(
            src + i * STEP,
            Some(d),
            Some((c, 0)),
            Some(&desc(&[0, 1, 1, 0, n, 4, WORD as u32, 0])),
        )
        .unwrap()
    };
    write(0, &data[0], &count[0], 33);
    write(1, &data[1], &count[1], 33);
    write(2, &data[1], &count[0], 33);
    write(3, &data[0], &conflict, 33);
    write(4, &data[0], &gone, 33);
    write(5, &data[0], &count[0], 99);
    let equal = bytes(src) == bytes(src + 2 * STEP);
    assert_eq!(equal, data[0].gpu_va == data[1].gpu_va);

    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let state = |r: &Resource, from, to| Barrier::Transition(r as *const _ as usize, from, to);
    let mut seed = CommandList::new(ListType::Direct).unwrap();
    seed.begin(&alloc).unwrap();
    seed.copy_buffer(&data[0], 0, &upload, 0, DATA_BYTES)
        .unwrap();
    seed.copy_buffer(&count[0], 0, &reset, 0, COUNT_BYTES)
        .unwrap();
    seed.barrier_list(&[state(&data[0], 0x400, 8), state(&count[0], 0x400, 8)]);
    seed.close().unwrap();
    q.try_submit(&[&seed.cb]).unwrap();
    q.wait_idle();

    let record = |order_counter: bool| {
        let mut list = CommandList::new(ListType::Direct).unwrap();
        list.begin(&alloc).unwrap();
        list.set_compute_pipeline(p.clone());
        list.set_descriptor_heaps(visible.gpu_base, 0);
        list.compute_root.set_root_signature(rs.clone()).unwrap();
        for i in 0..2 {
            if i == 1 {
                list.aliasing_barrier(Some(&data[0]), Some(&data[1]));
                if order_counter {
                    list.aliasing_barrier(Some(&count[0]), Some(&count[1]));
                }
                // Only reset the counter word. The second dispatch inherits
                // the first one's data and the untouched counter padding.
                list.barrier_list(&[state(&count[1], 0, 0x400)]);
                list.copy_buffer(&count[1], WORD, &reset, WORD, 4).unwrap();
                list.barrier_list(&[state(&data[1], 0, 8), state(&count[1], 0x400, 8)]);
            }
            list.compute_root
                .set_table(0, visible.gpu_base + (4 * i * STEP) as u64)
                .unwrap();
            list.dispatch(1, 1, 1).unwrap();
            list.barrier_list(&[state(&data[i], 8, 0x800), state(&count[i], 8, 0x800)]);
            list.copy_buffer(&result[i], 0, &data[i], 0, DATA_BYTES)
                .unwrap();
            list.copy_buffer(&counters[i], 0, &count[i], 0, COUNT_BYTES)
                .unwrap();
        }
        list.close().unwrap();
        list
    };
    let missing = record(false);
    let mut valid = record(true);
    let mut batch = q.begin_prepare(0);
    q.prepare_list(&mut batch, &mut valid, 0);
    let select = |i: usize| unsafe { tracked::copy(dst, src + i * STEP, 1) };
    unsafe { tracked::copy(dst + 4 * STEP, src + STEP, 1) };
    let reject_switch = |list: &CommandList| {
        let e = q.try_submit(&[&list.cb]).unwrap_err();
        assert!(e.contains("without a matching aliasing barrier"), "{e}");
    };
    select(0);
    reject_switch(&missing);
    select(2);
    reject_switch(&valid);
    select(3);
    rejected(q, &valid, "overlapping placed allocations in one operation");
    select(4);
    gone.retire_native_access();
    rejected(q, &valid, "D3D owner was released");
    select(5);
    rejected(q, &valid, "truncated");
    unsafe {
        assert!(tracked::write_uav(
            dst,
            Some(&data[0]),
            Some((&count[0], 0)),
            Some(&desc(&[0, 1, 1, 0, 33, 4, 8192, 0]))
        )
        .is_err());
    }
    rejected(q, &valid, "descriptor creation failed");
    for i in 0..2 {
        assert_eq!(read::<36>(&result[i]), [!GUARD; 36]);
        assert_eq!(read::<1026>(&counters[i]), [!GUARD; 1026]);
    }
    select(0);
    drop(stage);
    let gate = Fence::new(0).unwrap();
    q.wait(&gate, 1);
    let submitted = q.try_submit_prepared(batch);
    drop((data, count, gone, conflict, parent, visible));
    gate.signal_cpu(1);
    submitted.unwrap();
    q.wait_idle();

    words[1024] = 32;
    for i in 0..2 {
        let start = 19 + 32 * i as u32;
        let mut got = read::<36>(&result[i]);
        // IncrementCounter and InterlockedAdd are separate atomics. The
        // source fixes the returned values as a set but leaves their order open.
        got[2..34].sort_unstable();
        let mut expected = [GUARD; 36];
        expected[1] = start + 32;
        for j in 0..32 {
            expected[2 + j] = start + j as u32;
        }
        assert_eq!(got, expected);
        assert_eq!(read::<1026>(&counters[i]), words);
    }
    eprintln!(
        "placed table UAV data and counter handoffs passed, identical data alias bytes={equal}"
    );
}
