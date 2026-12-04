use super::*;
use native_dxil::{Binding, ResourceKind};

// Read-only survey. Build exactly the original compute recipes that translate.
// Never dispatch an arbitrary capture without independently prepared bindings.
pub(super) fn pipelines(dir: &Path) {
    use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
    let m = PortablePsoManifest::load(dir).unwrap();
    let summary = m.inspect(true);
    assert!(summary.clean_tail && summary.missing_blobs + summary.corrupt_blobs == 0);
    let mut typed = 0;
    let mut built = 0;
    let mut unknown = 0;
    for e in &m.entries {
        let PsoRecipe::Compute {
            cs_hash,
            rs_hash,
            pin_tg,
            immut_opt,
        } = e.recipe
        else {
            continue;
        };
        let dxil = m.read_blob(cs_hash).unwrap();
        let c = dxbc::Container::parse(&dxil).unwrap();
        let Some(resources) = c.psv_resources() else {
            unknown += 1;
            continue;
        };
        if !resources.iter().any(|r| r.kind == 10) {
            unknown += usize::from(resources.iter().any(|r| r.kind == 0));
            continue;
        }
        typed += 1;
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap(),
        );
        let options = CompileOptions::default();
        match native_dxil::translate(&CompileRequest::new(&dxil, Some(&rs), &options)) {
            Ok(_) => {
                let p = ComputePipeline::new_with_all_opts(
                    rs,
                    &dxil,
                    "captured typed buffers",
                    pin_tg,
                    immut_opt,
                )
                .unwrap_or_else(|err| panic!("{cs_hash:032x}: {err}"));
                assert_eq!(p.shader.producer, ShaderProducer::NativeDxil);
                built += 1;
            }
            Err(native_dxil::Error::Unsupported(err)) => eprintln!("declined {cs_hash:032x} {err}"),
            Err(e) => panic!("unexpected translation error for {cs_hash:032x}: {e}"),
        }
    }
    eprintln!("Built {built} of {typed} identified typed compute recipes from {} ({unknown} with unknown PSV kinds)", dir.display());
    assert!(built > 0, "no supported typed compute recipes in manifest");
}

// The caller has inspected this particular program and supplied inputs for
// one group. Keep these dispatches separate from the bulk compile survey.
pub(super) fn dispatch_case(dir: &Path, producer: ShaderProducer) -> Vec<u8> {
    let read = |file: &str| fs::read(dir.join(file)).unwrap();
    let dxil = read("shader.dxil");
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&read("root.bin")).unwrap());
    let expected = read("expected.bin");
    let p = ComputePipeline::new(rs.clone(), &dxil, "typed buffer vector").unwrap();
    assert_eq!(p.shader.producer, producer);
    let access = bindings(&p, &dxil);

    // Give each bounded table a disjoint span, including unused ranges.
    let mut count = 0u32;
    let mut bases = vec![];
    for param in &rs.layout().parameters {
        bases.push(count);
        if let RootParameterLayoutKind::DescriptorTable {
            sampler: false,
            ranges,
        } = &param.kind
        {
            count = count
                .checked_add(
                    ranges
                        .iter()
                        .map(|r| {
                            r.descriptor_offset
                                .checked_add(r.num_descriptors.expect("bounded range"))
                                .unwrap()
                        })
                        .max()
                        .unwrap(),
                )
                .unwrap();
        }
    }
    let heap = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, count, true, "vector table").unwrap();
    let q = Queue::new(ListType::Direct, "typed vector").unwrap();
    let alloc = CommandAllocator::new(ListType::Direct).unwrap();
    let mut list = CommandList::new(ListType::Direct).unwrap();
    list.begin(&alloc).unwrap();
    list.set_descriptor_heaps(heap.gpu_base, 0);
    list.set_compute_pipeline(Arc::new(p));
    list.compute_root.set_root_signature(rs.clone()).unwrap();

    let mut keep = vec![];
    let mut output = None;
    let mut classes = std::collections::HashSet::new();
    for a in &access {
        assert_eq!(a.count, Some(1), "single descriptor required");
        assert!(a.index_value.is_none(), "dynamic vector binding");
        assert!(classes.insert(a.class), "one binding per class");
        let (name, pad) = match (a.class, a.kind) {
            (DescriptorRangeType::Cbv, ResourceKind::ConstantBuffer { .. }) => ("cbv", 0),
            (DescriptorRangeType::Srv, ResourceKind::TypedBuffer { .. }) => ("srv", 16),
            (DescriptorRangeType::Uav, ResourceKind::TypedBuffer { .. }) => ("uav", 16),
            _ => panic!("unsupported vector binding {a:?}"),
        };
        let initial = read(&format!("{name}.bin"));
        assert!(!initial.is_empty());
        let len = initial.len() + 2 * pad;
        let mut r = buffer(len);
        bytes(&mut r, 0, len).fill(GUARD);
        bytes(&mut r, pad, initial.len()).copy_from_slice(&initial);
        let param = |offset| {
            rs.layout()
                .parameters
                .iter()
                .position(|p| p.offset == offset)
                .unwrap()
        };
        match a.binding {
            Binding::Root { offset } if name == "cbv" => {
                list.compute_root
                    .set_descriptor(param(offset) as u32, r.gpu_va)
                    .unwrap();
            }
            Binding::Table { offset, index } => {
                let entry = if name == "cbv" {
                    assert_eq!(len % 256, 0);
                    Entry::buffer(
                        r.gpu_va,
                        dxil_metal::runtime::buffer_metadata(len as u64, 0, false),
                    )
                } else {
                    let dxgi = fs::read_to_string(dir.join(format!("{name}.dxgi")))
                        .unwrap()
                        .trim()
                        .parse()
                        .unwrap();
                    let stride = SwTypedFormat::from_dxgi(dxgi).unwrap().1 as usize;
                    assert_eq!((pad % stride, initial.len() % stride), (0, 0));
                    let mut view = View::new(
                        dxgi,
                        (pad / stride) as u32,
                        (initial.len() / stride).try_into().unwrap(),
                    );
                    if name == "srv" && dir.join("srv.map").exists() {
                        view.map = fs::read_to_string(dir.join("srv.map"))
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        assert!(view.map < 0x1000);
                    }
                    view.entry(&r, name == "uav")
                };
                a.check_descriptor(&entry).unwrap();
                let base = bases[param(offset)];
                let slot = base.checked_add(index).unwrap();
                assert!(slot < count);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        entry.to_bytes().as_ptr(),
                        (heap.cpu_base as *mut u8).add(slot as usize * 24),
                        24,
                    )
                };
                list.compute_root
                    .set_table(param(offset) as u32, heap.gpu_base + u64::from(base) * 24)
                    .unwrap();
            }
            _ => panic!("unsupported vector binding {a:?}"),
        }
        if name == "uav" {
            assert_eq!(initial.len(), expected.len());
            output = Some(r);
        } else {
            keep.push(r);
        }
    }
    let mut out = output.expect("one typed output");
    descriptor::bump_desc_heap_gen();
    list.dispatch(1, 1, 1).unwrap();
    list.close().unwrap();
    q.submit(&[&list.cb]);
    q.wait_idle();
    alloc.reset();
    let data = bytes(&mut out, 0, expected.len() + 32);
    assert_eq!(&data[..16], &[GUARD; 16]);
    assert_eq!(&data[16..16 + expected.len()], expected);
    assert_eq!(&data[16 + expected.len()..], &[GUARD; 16]);
    eprintln!(
        "Checked {} bytes for {} with {producer:?}",
        expected.len(),
        dir.display()
    );
    data.to_vec()
}
