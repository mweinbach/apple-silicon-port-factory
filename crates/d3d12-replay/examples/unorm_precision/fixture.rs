//! Make a four-texel snapshot through the live recorder from authored HLSL.
use d3d12_metal::{
    metal::{
        cmdlist::{CommandAllocator, CommandList},
        descriptor::{self, DescriptorHeap},
        pipeline::ComputePipeline,
        queue::{ListType, Queue},
        resource::Resource,
        views,
    },
    types::{dim, heap_type, resource_flags, HeapProperties, ResourceDesc},
};
use d3d12_replay::dispatch::{wait_for_capture, Snapshot};
use dxil_metal::{
    DescriptorRange, DescriptorRangeType, RootParameter, RootParameterKind, RootSignature, RootSignatureDesc,
    RootSignatureVersion,
};
use std::{path::Path, sync::Arc, time::Duration};

const DXIL: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/unorm_precision.cs.dxil");
const DELTA: f32 = 1. / 8192.;

// Only called at CLI startup, before starting Metal or worker threads.
pub(super) fn record(file: &Path) -> Result<(), String> {
    std::env::set_var("PORT_D3D12_DISPATCH_CAPTURE", file);
    std::env::set_var("PORT_D3D12_DISPATCH_INDEX", "0");
    std::env::remove_var("PORT_D3D12_DISPATCH_RECIPE");
    submit(DELTA)
}

fn submit(d: f32) -> Result<(), String> {
    let rs = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        static_samplers: vec![],
        parameters: vec![
            RootParameter {
                visibility: 0,
                kind: RootParameterKind::Constants {
                    shader_register: 0,
                    register_space: 0,
                    num_32bit_values: 8,
                },
            },
            RootParameter {
                visibility: 0,
                kind: RootParameterKind::DescriptorTable(vec![DescriptorRange {
                    range_type: DescriptorRangeType::Uav,
                    num_descriptors: 1,
                    base_shader_register: 0,
                    register_space: 0,
                    flags: 1,
                    offset_in_descriptors_from_table_start: 0,
                }]),
            },
        ],
    });
    let mut dxil = DXIL.to_vec();
    dxil_metal::dxbc::sign_container(&mut dxil).map_err(|e| e.to_string())?;
    let pso = Arc::new(ComputePipeline::new(rs.clone(), &dxil, "UNORM arithmetic")?);
    if !dxil_metal::CompilerPolicy::Msc.accepts(pso.shader.producer) {
        return Err("record the fixture with PORT_SHADER_COMPILER=msc".into());
    }
    let texture = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE3D,
            Width: 2,
            Height: 1,
            DepthOrArraySize: 2,
            MipLevels: 1,
            Format: 24,
            SampleCount: 1,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        },
        &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
        "UNORM volume",
    )
    .map_err(|e| format!("creating volume {e:?}"))?;
    let texture = Arc::new(texture);
    let heap = DescriptorHeap::new(0, 1, true, "UNORM view")?;
    let entry = views::uav_entry(Some(&texture), None)?;
    if entry.len() != heap.descriptor_size() as usize {
        return Err("unexpected UAV descriptor size".into());
    }
    // The single CPU-visible descriptor is sized by this heap and unused
    // until submission. Both the heap and texture live through completion.
    unsafe { std::ptr::copy_nonoverlapping(entry.as_ptr(), heap.cpu_base as *mut u8, entry.len()) };
    descriptor::bump_desc_heap_gen();

    let inputs = [1. + d, 1. - d, -1., 0.5 + 1. / 131072., 0.25, f32::from_bits(0x3ac0_300c), 1024., 0.5];
    let q = Queue::new(ListType::Direct, "UNORM capture").ok_or("creating queue")?;
    let a = CommandAllocator::new(ListType::Direct).ok_or("creating allocator")?;
    let mut l = CommandList::new_for_queue(ListType::Direct).ok_or("creating command list")?;
    l.begin(&a)?;
    l.set_compute_pipeline(pso);
    l.compute_root.set_root_signature(rs)?;
    l.set_descriptor_heaps(heap.gpu_base, 0);
    l.compute_root.set_constants(0, 0, &inputs.map(f32::to_bits))?;
    l.compute_root.set_table(1, heap.gpu_base)?;
    l.dispatch(1, 1, 2)?;
    l.close()?;
    if q.try_execute_command_lists(&mut [&mut l])?.submitted_cbs == 0 {
        return Err("fixture did not submit".into());
    }
    q.wait_idle();
    let file = wait_for_capture(Duration::from_secs(30))?;
    let s = Snapshot::load(&file)?;
    check(&s.resources[0].after, d == 0.)?;
    println!("Recorded {}", file.display());
    Ok(())
}

/// Precise red rounds the product to 1 before subtracting 1. Non-precise
/// green can retain -2^-26. Scaling straddles the midpoint. The native
/// baseline explicitly uses separate operations. Check full words in both
/// cases, including the two branches, the false tie in blue and exact alpha.
fn check(image: &[u8], expect_split: bool) -> Result<(), String> {
    if image.len() != 16 {
        return Err("expected four fixture texels".into());
    }
    let actual: [u32; 4] =
        std::array::from_fn(|i| u32::from_le_bytes(image[4 * i..4 * i + 4].try_into().unwrap()));
    let expected =
        |green: u32| [256u32, 1, 639, 1].map(|blue| 512 | (green << 10) | (blue << 20) | (2 << 30));
    if actual == expected(512) {
        println!("Fixture red=512 green=512 (split result)");
    } else if !expect_split && actual == expected(511) {
        println!("Fixture red=512 green=511 (fused result)");
    } else {
        return Err(format!("unexpected packed fixture image {actual:#010x?}"));
    }
    Ok(())
}

#[cfg(test)]
#[test]
#[ignore = "requires Metal 4, Metal Shader Converter and the Xcode Metal tools"]
fn precision_round_trip() {
    use d3d12_replay::dispatch::{compare, Runner};
    use std::{env, fs, process::Command};

    // The recorder and compiler read process-wide configuration once.
    const CHILD: &str = "UNORM_PRECISION_TEST_CHILD";
    if let Ok(action) = env::var(CHILD) {
        if action == "record" || action == "equal" {
            submit(if action == "equal" { 0. } else { DELTA }).unwrap();
            return;
        }
        assert_eq!(action, "verify");
        let mut s = Snapshot::load("fixture.pfd").unwrap();
        let r = Runner::new(&s).unwrap();
        let shader = r.compile_native().unwrap();
        let images = r.readback_native(&shader).unwrap();
        check(&images[0], true).unwrap();
        let exact = compare(&s, &images).unwrap();
        // MSC can legitimately use either result for green. Any difference
        // must survive diagnosis down to the original first differing byte.
        assert_eq!(super::probe::diagnose(s.clone(), true).unwrap(), exact);
        let mut read_write = (*shader).clone();
        let Some(dxil_metal::native::NativeBindings::Dxil(access)) = &mut read_write.native_bindings else {
            panic!("missing native bindings")
        };
        access.iter_mut().find(|a| a.write).unwrap().read = true;
        assert!(super::probe::output_slot(&s, &read_write).unwrap_err().contains("write-only"));
        s.resources[0].after[0] ^= 1;
        assert_eq!(super::probe::diagnose(s, false).unwrap_err(), "recorded replay failed");

        // Separate live capture with a = b = 1. Both orders are exact here.
        let equal = Snapshot::load("equal.pfd").unwrap();
        assert!(super::probe::diagnose(equal, false).unwrap().passed());
        return;
    }

    let dir = env::temp_dir().join(format!("unorm-precision-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for action in ["record", "equal", "verify"] {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.current_dir(&dir)
            .args(["--ignored", "precision_round_trip", "--test-threads=1", "--nocapture"])
            .env(CHILD, action)
            .env("MTL_DEBUG_LAYER", "1")
            .env("PORT_SHADER_COMPILER", "msc")
            .env("PORT_SHADER_CACHE", dir.join("shaders"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_PSO_CACHE", dir.join("psos"))
            .env("PORT_PSO_MANIFEST", "0")
            .env("PORT_SHADER_MANIFEST", "0")
            .env_remove("PORT_D3D12_DISPATCH_CAPTURE")
            .env_remove("PORT_D3D12_DISPATCH_GROUPS")
            .env_remove("PORT_D3D12_DISPATCH_RECIPE");
        if action != "verify" {
            let file = if action == "equal" { "equal.pfd" } else { "fixture.pfd" };
            cmd.env("PORT_D3D12_DISPATCH_CAPTURE", dir.join(file)).env("PORT_D3D12_DISPATCH_INDEX", "0");
        }
        assert!(cmd.status().unwrap().success(), "failed to {action} in {}", dir.display());
    }
    assert!(dir.join("fixture.pfd").is_file());
    fs::remove_dir_all(dir).unwrap();
}
