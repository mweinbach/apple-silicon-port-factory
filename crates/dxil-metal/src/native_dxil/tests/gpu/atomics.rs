use super::super::atomics::{texture_root, uav_root, PUBLISH, SHARED, TEXTURE, UAV};
use super::*;

mod views;

const GUARD: u32 = 0xcdcd_cdcd;
const NONE: u32 = u32::MAX;

/// Each exchange writes its unique lane ID and observes its predecessor.
/// Following those links backwards from the final value must visit every
/// lane exactly once, ending at the initial sentinel. No scheduling assumption.
fn exchange_chain(mut last: u32, previous: &[u32]) {
    let mut visited = vec![false; previous.len()];
    for _ in previous {
        let i = last as usize;
        assert!(!visited[i]);
        visited[i] = true;
        last = previous[i];
    }
    assert_eq!(last, NONE);
}

fn tickets(mut old: Vec<u32>, start: u32) {
    for x in &mut old {
        *x = x.wrapping_sub(start);
    }
    old.sort_unstable();
    assert!(old.iter().copied().eq(0..old.len() as u32));
}

// A single permutation spans all SIMD groups. Check both payloads on
// every edge, including transitions between SIMD groups in either order.
fn publication(g: &Gpu, reference: bool) {
    let rs = root(vec![super::super::storage::uav(0)]);
    let l = rs.layout();
    for k in g.kernels(PUBLISH, &rs, reference) {
        let dst = g.buffer(&bytes(&[GUARD; 8 * 516]));
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, dst.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&dst], &[], [8, 1, 1]);
        for (group, row) in read(&dst).chunks_exact(516).enumerate() {
            let bits = |i: u32| (group as u32 * 128 + i) ^ 0xf125_67bd;
            let mut links = [NONE; 128];
            for (lane, seen) in row[128..512].chunks_exact(3).enumerate() {
                assert_eq!(row[lane], !bits(lane as u32));
                links[lane] = seen[0];
                if seen[0] == NONE {
                    assert_eq!(&seen[1..], &[0, 0]);
                } else {
                    assert!(seen[0] < 128);
                    let word = bits(seen[0]);
                    assert_eq!(&seen[1..], &[word, !word]);
                }
            }
            exchange_chain(row[512], &links);
            assert_eq!(&row[513..], &[GUARD; 3]);
        }
    }
}

#[test]
#[ignore = "requires physical Metal 4"]
fn dispatch_publication_native() {
    publication(&Gpu::new(), false);
}

#[test]
#[ignore = "requires physical Metal 4 and the reference converter"]
fn dispatch_publication_reference() {
    publication(&Gpu::new(), true);
}

fn shared(g: &Gpu, kernels: impl FnOnce(&RootSignature) -> Vec<Kernel>) {
    let rs = root(vec![super::super::storage::uav(0)]);
    let l = rs.layout();
    for k in kernels(&rs) {
        let out = g.buffer(&bytes(&[GUARD; 4 * 268 + 7]));
        let mut root = l.new_argument_buffer();
        root.set_root_descriptor(l, 0, out.gpuAddress());
        g.dispatch(&k, &root.bytes, &[&out], &[], [4, 1, 1]);
        let data = read(&out);
        assert_eq!(&data[4 * 268..], &[GUARD; 7]);
        for group in 0..4u32 {
            let row = &data[group as usize * 268..];
            let items = &row[..256];
            let summary = &row[256..268];
            let winner = summary[1];
            assert!(winner < 64);
            let start = 0xffff_ffe0 + group;
            tickets(items.iter().step_by(4).copied().collect(), start);
            exchange_chain(
                summary[2],
                &items[2..].iter().step_by(4).copied().collect::<Vec<_>>(),
            );
            for (lane, item) in items.chunks_exact(4).enumerate() {
                assert_eq!(item[1], if lane as u32 == winner { NONE } else { winner });
                assert_eq!(item[3], winner);
            }
            let xor = (0..64).fold(0, |acc, i| acc ^ (i * 13 + group));
            // Lane 31 contributes INT_MIN instead of -1. The largest
            // unsigned input is therefore -2. The minimum unsigned is 0.
            assert_eq!(
                summary,
                &[
                    start.wrapping_add(64),
                    winner,
                    summary[2],
                    0xffff_0000,
                    0,
                    0xffff,
                    (-2i32) as u32,
                    xor,
                    992,
                    1024,
                    i32::MIN as u32,
                    31,
                ]
            );
        }
    }
}

fn uav(g: &Gpu, kernels: impl FnOnce(&RootSignature) -> Vec<Kernel>) {
    let rs = uav_root();
    let l = rs.layout();
    for k in kernels(&rs) {
        // The null and shortened table tests exercise the native backend's
        // bounds policy without exposing out-of-view memory to the reference.
        for visible in [12usize, 11, 0] {
            if k.reference && visible != 12 {
                continue;
            }
            let mut raw = [GUARD; 19];
            let start = 0xffff_ff80u32;
            raw[1..8].copy_from_slice(&[start, NONE, 0, 0, NONE, 0, NONE]);
            let buf = g.buffer(&bytes(&raw));
            let mut records = [GUARD; 16];
            for n in [4, 8] {
                records[n + 1..n + 4].copy_from_slice(&[i32::MAX as u32, i32::MIN as u32, NONE]);
            }
            let rec = g.buffer(&bytes(&records));
            let dst = g.buffer(&bytes(&[GUARD; 1033]));
            let slot = if visible == 0 {
                Slot::NULL
            } else {
                Slot::buffer(buf.gpuAddress(), visible as u64 * 4)
            };
            let table = g.table(&[slot]);
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            root.set_root_descriptor(l, 1, rec.gpuAddress());
            root.set_root_descriptor(l, 2, dst.gpuAddress());
            g.dispatch(&k, &root.bytes, &[&table, &buf, &rec, &dst], &[], [4, 1, 1]);
            let data = read(&dst);
            let words = read(&buf);
            let observed = read(&rec);
            assert_eq!(&data[1028..], &[GUARD; 5]);
            let lanes = data[..1024].chunks_exact(4);
            if visible != 0 {
                tickets(lanes.clone().map(|v| v[0]).collect(), start);
                exchange_chain(words[7], &lanes.clone().map(|v| v[1]).collect::<Vec<_>>());
                let xor = (0..256).fold(0, |acc, t| acc ^ (t * 37));
                raw[1..8].copy_from_slice(&[
                    start.wrapping_add(256),
                    0xffff_0000,
                    0xffff,
                    xor,
                    0,
                    NONE,
                    words[7],
                ]);
            }
            for (t, item) in lanes.enumerate() {
                if visible == 0 {
                    assert_eq!(&item[..2], &[0, 0]);
                }
                let group = t / 64;
                let n = 4 * ((group & 1) + 1);
                let winner = observed[n + 3];
                assert!(winner < 256 && (winner / 64) % 2 == (group & 1) as u32);
                assert_eq!(item[2], if t as u32 == winner { NONE } else { winner });
                let x = if t == 97 { i32::MIN } else { t as i32 - 99 };
                records[n + 1] = (records[n + 1] as i32).min(x) as u32;
                records[n + 2] = (records[n + 2] as i32).max(x) as u32;
                records[n + 3] = winner;
                let addr = 8 + group;
                if addr < visible {
                    let initial = group as u32 + 1;
                    // Each failed CAS precedes this thread's own increment.
                    assert!((initial..initial + 64).contains(&item[3]));
                    raw[addr] = initial + 64;
                    assert_eq!(data[1024 + group], raw[addr]);
                } else {
                    assert_eq!(item[3], 0);
                    assert_eq!(data[1024 + group], 0);
                }
            }
            assert_eq!(observed, records);
            assert_eq!(words, raw);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device"]
fn dispatch_atomics_native() {
    let g = Gpu::new();
    shared(&g, |rs| g.kernels(SHARED, rs, false));
    uav(&g, |rs| g.kernels(UAV, rs, false));
}

#[test]
#[ignore = "requires a physical Metal 4 device and the reference converter"]
fn dispatch_atomics_reference() {
    let g = Gpu::new();
    shared(&g, |rs| g.kernels(SHARED, rs, true));
    uav(&g, |rs| g.kernels(UAV, rs, true));
}

fn texture(g: &Gpu, kernels: impl FnOnce(&RootSignature) -> Vec<Kernel>) {
    let rs = texture_root();
    let l = rs.layout();
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(TEXTURE, Some(&rs), &opts)).unwrap();
    let access = |reg| t.access.iter().find(|r| r.register == reg).unwrap();
    let ordinary = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
    let usage = ordinary | MTLTextureUsage::ShaderAtomic;
    let counters = g.texture(MTLPixelFormat::R32Uint, 9, 4, usage);
    let extrema = g.texture(MTLPixelFormat::R32Sint, 3, 4, usage);
    let missing = g.texture(MTLPixelFormat::R32Uint, 9, 4, ordinary);
    let slot = |tex: &Texture| Slot::texture(rid(tex.gpuResourceID()), 0., 0);
    // Matching ID with wrong usage, matching ID with wrong format, and
    // matching format/usage with the wrong ID must all fail admission.
    assert!(access(0)
        .check_atomic_texture(&slot(&missing), &missing, ordinary)
        .is_err());
    assert!(access(0)
        .check_atomic_texture(&slot(&extrema), &extrema, usage)
        .is_err());
    assert!(access(0)
        .check_atomic_texture(&slot(&missing), &counters, usage)
        .is_err());
    access(0)
        .check_atomic_texture(&slot(&counters), &counters, usage)
        .unwrap();
    access(1)
        .check_atomic_texture(&slot(&extrema), &extrema, usage)
        .unwrap();
    for k in kernels(&rs) {
        for null in [false, true] {
            if null && k.reference {
                continue;
            }
            upload(&counters, &[GUARD; 36]);
            upload(&extrema, &[GUARD; 12]);
            let table = g.table(&[
                if null { Slot::NULL } else { slot(&counters) },
                slot(&extrema),
            ]);
            let dst = g.buffer(&bytes(&[GUARD; 3 * 256 + 5]));
            let mut root = l.new_argument_buffer();
            root.set_descriptor_table(l, 0, table.gpuAddress());
            root.set_root_descriptor(l, 1, dst.gpuAddress());
            g.dispatch(
                &k,
                &root.bytes,
                &[&table, &dst],
                &[&counters, &extrema],
                [3, 1, 1],
            );
            let output = read(&dst);
            assert_eq!(&output[768..], &[GUARD; 5]);
            let words = read_texture(&counters);
            let mut expected = [GUARD; 36];
            let mut signed = [GUARD; 12];
            for group in 0..3 {
                signed[3 * group..3 * group + 2].copy_from_slice(&[i32::MIN as u32, 20]);
                let data = &output[group * 256..(group + 1) * 256];
                if null {
                    assert!(data.iter().all(|&x| x == 0));
                    continue;
                }
                let row = group * 9;
                let winner = words[row + 1];
                assert!(winner < 64);
                let previous: Vec<_> = data.chunks_exact(4).map(|v| v[2]).collect();
                exchange_chain(words[row + 2], &previous);
                tickets(data.chunks_exact(4).map(|v| v[0]).collect(), 0xffff_ffe0);
                for (lane, v) in data.chunks_exact(4).enumerate() {
                    assert_eq!(v[1], if lane as u32 == winner { NONE } else { winner });
                    assert_eq!(v[3], 32);
                }
                let xor = (0..64).fold(0, |acc, i| acc ^ (i + group as u32));
                expected[row..row + 8].copy_from_slice(&[
                    32,
                    winner,
                    words[row + 2],
                    0xffff,
                    xor,
                    0xffff_0000,
                    0,
                    NONE,
                ]);
            }
            assert_eq!(read_texture(&extrema), signed);
            assert_eq!(words, expected);
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device with texture atomics"]
fn dispatch_texture_atomics_native() {
    let g = Gpu::new();
    texture(&g, |rs| g.kernels(TEXTURE, rs, false));
}

#[test]
#[ignore = "requires a physical Metal 4 device with texture atomics and the reference converter"]
fn dispatch_texture_atomics_reference() {
    let g = Gpu::new();
    texture(&g, |rs| g.kernels(TEXTURE, rs, true));
}

#[test]
#[ignore = "requires Metal 4 tools, the reference converter and no recipe selection"]
fn automatic_atomic_admission_reference() {
    use super::super::atomics::{texture_root, TEXTURE};
    use crate::{native::NativeBindings, runtime::DescriptorTableEntry as Slot};
    use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderProducer};
    // Selection and compilation carry the atomic view contract. Only
    // submission can validate the allocation usage of a live texture.
    let pipeline = |policy| {
        ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: None,
                memory_limit_bytes: 1 << 20,
            },
            BackendKind::InProcess,
            policy,
        )
        .unwrap()
    };
    let opts = CompileOptions {
        min_macos: None,
        ..Default::default()
    };
    let build = |pipeline: &ShaderPipeline, input: &[u8], rs: &RootSignature| {
        let mut signed = input.to_vec();
        dxbc::sign_container(&mut signed).unwrap();
        pipeline
            .compile(&CompileRequest::new(&signed, Some(rs), &opts))
            .unwrap()
    };
    let mixed = pipeline(CompilerPolicy::PreferNative);
    let buffer = build(&mixed, UAV, &uav_root());
    assert_eq!(buffer.producer, ShaderProducer::NativeDxil);
    assert!(buffer.native_bindings.is_some());
    let rs = texture_root();
    let texture = build(&mixed, TEXTURE, &rs);
    assert_eq!(texture.producer, ShaderProducer::NativeDxil);
    let Some(NativeBindings::Dxil(rows)) = &texture.native_bindings else {
        panic!("missing DXIL binding contract");
    };
    let mut checked = 0;
    for row in rows.iter().filter(|r| r.register < 2) {
        assert!(row.atomic && row.read && row.write);
        row.check_descriptor(&Slot::NULL).unwrap();
        let error = row.check_descriptor(&Slot::texture(7, 0., 0)).unwrap_err();
        assert!(error.is_unsupported() && error.to_string().contains("ShaderAtomic"));
        checked += 1;
    }
    assert_eq!(checked, 2);
    let reference = build(&pipeline(CompilerPolicy::Msc), TEXTURE, &rs);
    assert_eq!(reference.producer, ShaderProducer::Msc);
    assert!(reference.native_bindings.is_none());
}

#[test]
#[ignore = "requires macOS Metal 4 tools and hardware, with an isolated native cache"]
fn dispatch_cached_memory() {
    use crate::{BackendKind, CacheConfig, CompilerPolicy, ShaderPipeline, ShaderProducer};
    let g = Gpu::new();
    let dir = std::env::temp_dir().join(format!("native-memory-cache-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let open = |kind| {
        ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: Some(dir.clone()),
                memory_limit_bytes: 1 << 20,
            },
            kind,
            CompilerPolicy::Native,
        )
        .unwrap()
    };
    let opts = CompileOptions {
        min_macos: None, // Use the native toolchain's explicit deployment target.
        ..Default::default()
    };
    let build = open(BackendKind::InProcess);
    let rs = root(vec![super::super::storage::uav(0)]);
    let a = build
        .compile(&CompileRequest::new(SHARED, Some(&rs), &opts))
        .unwrap();
    let rs = uav_root();
    let req = CompileRequest::new(UAV, Some(&rs), &opts);
    let b = build.compile(&req).unwrap();
    assert_eq!(
        b.native_bindings,
        Some(crate::native::NativeBindings::Dxil(
            translate(&req).unwrap().access
        ))
    );
    assert_eq!(
        (a.producer, b.producer),
        (ShaderProducer::NativeDxil, ShaderProducer::NativeDxil)
    );
    let rs = texture_root();
    let req = CompileRequest::new(TEXTURE, Some(&rs), &opts);
    let c = build.compile(&req).unwrap();
    assert_eq!(c.producer, ShaderProducer::NativeDxil);
    assert_eq!(
        c.native_bindings,
        Some(crate::native::NativeBindings::Dxil(
            translate(&req).unwrap().access
        ))
    );
    drop(build);

    // Exercise the actual serialized contract, reflection and metallib on a
    // new reader. In particular the UAV access flags must survive the disk.
    let player = open(BackendKind::CacheOnly);
    let load = |dxil, rs: &RootSignature, original: &crate::CompiledShader| {
        let cached = player
            .compile(&CompileRequest::new(dxil, Some(rs), &opts))
            .unwrap();
        assert_eq!(&*cached, original);
        vec![g.metallib(&cached)]
    };
    shared(&g, |rs| load(SHARED, rs, &a));
    uav(&g, |rs| load(UAV, rs, &b));
    texture(&g, |rs| load(TEXTURE, rs, &c));
    assert_eq!((player.stats().disk_hits, player.stats().compiles), (3, 0));
    drop(player);
    std::fs::remove_dir_all(dir).unwrap();
}
