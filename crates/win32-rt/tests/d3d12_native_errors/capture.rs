//! Same optional, caller-audited input as gpu_native_bindings. Use the
//! original root and bytecode at the COM boundary. No bundle is modified.
use super::*;
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, ResourceKind},
    pso_manifest::{PortablePsoManifest, PsoRecipe},
};
use std::env;

pub(super) fn optional() {
    let Some(dir) = env::var_os("PORT_TEST_UAV_MANIFEST") else {
        return;
    };
    let manifest = PortablePsoManifest::load(dir).unwrap();
    let key = u128::from_str_radix(&env::var("PORT_TEST_UAV_KEY").unwrap(), 16).unwrap();
    let entry = manifest.entries.iter().find(|e| e.key == key).unwrap();
    let PsoRecipe::Compute { rs_hash, cs_hash, .. } = entry.recipe else {
        panic!("expected a compute recipe");
    };
    let root = manifest.read_blob(rs_hash).unwrap();
    let shader = manifest.read_blob(cs_hash).unwrap();
    let expected: Vec<u32> = env::var("PORT_TEST_UAV_WORDS")
        .unwrap()
        .split(',')
        .map(|word| word.parse().unwrap())
        .collect();
    for reject in [false, true] {
        let d = device();
        let q = d.queue();
        let a = d.alloc();
        let f = d.fence();
        let (signature, pso) = from_bytes(&d, d.root_blob(&root), &shader, ShaderProducer::NativeDxil);
        let pso::PipelineKind::Compute(p) = &unsafe { pso::pso_from_ptr(pso.0) }.unwrap().kind else {
            unreachable!()
        };
        let Some(NativeBindings::Dxil(access)) = &p.shader.native_bindings else {
            panic!("missing DXIL access information")
        };
        let [uav] = access.as_slice() else {
            panic!("expected one UAV")
        };
        assert!(uav.class == DescriptorRangeType::Uav && uav.write && uav.count == Some(1));
        let Binding::Table { offset, index } = uav.binding else {
            panic!("expected a table UAV")
        };
        let param =
            p.rs.layout()
                .parameters
                .iter()
                .position(|x| x.offset == offset)
                .unwrap();
        let (format, stride, raw) = match uav.kind {
            ResourceKind::Structured { stride: 4 } => (0, 4, 0),
            ResourceKind::Raw => (39, 0, 1),
            _ => panic!("expected a raw or word-structured view"),
        };
        let mut words = vec![G; expected.len() + 2];
        let seed = d.upload(&words);
        let setup = d.list(&a, null_mut());
        let stage = Dispatch::resources(&d, (signature, pso), &setup, &seed, words.len(), index + 1);
        assert_eq!(setup.close(), S_OK);
        q.execute(&[&setup]);
        q.sync(&f, 1);
        let inc = call!(d, GetDescriptorHandleIncrementSize(0 => u32) -> u32) as usize;
        let slot = stage.cpu + index as usize * inc;
        let put = |out: &Com, desc: [u32; 10]| {
            call!(d, CreateUnorderedAccessView(out.0 => P, null_mut() => P,
                desc.as_ptr().cast() => *const [u8; 40], slot => usize) -> ());
        };
        put(
            &stage.out,
            [
                format,
                1,
                1,
                0,
                expected.len().try_into().unwrap(),
                stride,
                0,
                0,
                raw,
                0,
            ],
        );
        let l = d.list(&a, stage.pso.0);
        stage.dispatch(&l, param as u32, words.len());
        assert_eq!(l.close(), S_OK);
        if reject {
            let wrong = d.buffer(2, heap_type::DEFAULT, resource_flags::ALLOW_UNORDERED_ACCESS, UAV);
            put(&wrong, [0, 1, 0, 0, 1, 8, 0, 0, 0, 0]);
            q.execute(&[&l]);
            assert_eq!(d.reason(), DXGI_ERROR_DRIVER_INTERNAL_ERROR);
            assert!(
                d.diagnostic().contains("incompatible live view"),
                "{}",
                d.diagnostic()
            );
            assert_eq!(f.completed(), u64::MAX);
            q.metal_queue().wait_idle();
        } else {
            q.execute(&[&l]);
            q.sync(&f, 2);
            assert_eq!(d.reason(), S_OK);
            words[1..=expected.len()].copy_from_slice(&expected);
        }
        stage.read.check_words(&words);
        eprintln!(
            "guest capture {key:032x}, reject={reject}, matched {} words and guards",
            expected.len()
        );
    }
}
