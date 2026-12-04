//! Optional external input. The caller supplies a trusted, deterministic
//! single-UAV compute recipe and the expected words for one threadgroup.
use super::*;
use dxil_metal::{
    native::NativeBindings,
    native_dxil::{Binding, ResourceKind},
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    translate_native, CompileOptions, CompileRequest, ShaderStage,
};

#[test]
#[ignore = "requires a supplied manifest, key and expected words, and MSC"]
fn captured_reference() {
    let q = Queue::new(ListType::Direct, "captured reference").unwrap();
    run(&q, false);
}

pub(super) fn run(q: &Queue, native: bool) {
    let manifest =
        PortablePsoManifest::load(env::var_os("PORT_TEST_UAV_MANIFEST").unwrap()).unwrap();
    let key = u128::from_str_radix(&env::var("PORT_TEST_UAV_KEY").unwrap(), 16).unwrap();
    let expected = env::var("PORT_TEST_UAV_WORDS")
        .unwrap()
        .split(',')
        .map(|s| s.parse::<u32>().unwrap())
        .collect::<Vec<_>>();
    assert!(!expected.is_empty());
    let entry = manifest.entries.iter().find(|e| e.key == key).unwrap();
    let PsoRecipe::Compute {
        rs_hash, cs_hash, ..
    } = entry.recipe
    else {
        panic!("expected compute recipe");
    };
    let rs = RootSignature::new_deferred(
        RootSignatureDesc::from_blob(&manifest.read_blob(rs_hash).unwrap()).unwrap(),
    );
    let cs = manifest.read_blob(cs_hash).unwrap();
    let p = Arc::new(ComputePipeline::new(rs.clone(), &cs, "captured compute").unwrap());
    let producer = if native {
        ShaderProducer::NativeDxil
    } else {
        ShaderProducer::Msc
    };
    assert_eq!(p.shader.producer, producer);
    // MSC does not publish the access list. Decode only to locate the input
    // for that independent dispatch. Cache-only uses the persisted contract.
    let decoded;
    let bindings = if native {
        p.shader.native_bindings.as_ref().unwrap()
    } else {
        decoded = translate_native(
            &CompileRequest::new(&cs, Some(&rs), &CompileOptions::default())
                .stage(ShaderStage::Compute),
        )
        .unwrap();
        &decoded.bindings
    };
    let NativeBindings::Dxil(access) = bindings else {
        panic!("expected DXIL")
    };
    let [a] = access.as_slice() else {
        panic!("expected one access")
    };
    assert!(a.class == Class::Uav && a.write && a.count == Some(1));
    let Binding::Table { offset, index } = a.binding else {
        panic!("expected a table UAV")
    };
    let param = rs
        .layout()
        .parameters
        .iter()
        .position(|p| p.offset == offset)
        .unwrap();
    let (format, stride, raw) = match a.kind {
        ResourceKind::Structured { stride: 4 } => (0, 4, 0),
        ResourceKind::Raw => (39, 0, 1),
        _ => panic!("expected raw or word-structured UAV"),
    };
    let heap =
        DescriptorHeap::new(heap_kind::CBV_SRV_UAV, index + 1, true, "captured table").unwrap();
    let mut words = vec![GUARD; expected.len() + 2];
    let out = buffer(&words);
    let slot = views::uav_entry(
        Some(&out),
        Some(&desc(&[
            format,
            1,
            1,
            0,
            u32::try_from(expected.len()).unwrap(),
            stride,
            0,
            0,
            raw,
        ])),
    )
    .unwrap();
    put(&heap, index as usize, slot);
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_compute_pipeline(p);
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.compute_root.set_root_signature(rs).unwrap();
    list.compute_root
        .set_table(param as u32, heap.gpu_base)
        .unwrap();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    if native {
        let bad = buffer(&[GUARD; 4]);
        let wrong = views::uav_entry(Some(&bad), Some(&desc(&[0, 1, 0, 0, 1, 8]))).unwrap();
        put(&heap, index as usize, wrong);
        rejected(q, &list, "incompatible live view");
        put(&heap, index as usize, slot);
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    words[1..=expected.len()].copy_from_slice(&expected);
    for (i, word) in words.iter().enumerate() {
        assert_eq!(
            unsafe { out.cpu_ptr().unwrap().cast::<u32>().add(i).read_unaligned() },
            *word,
            "word {i}"
        );
    }
    eprintln!("{producer:?} recipe {key:032x}, {words:x?}");
}
