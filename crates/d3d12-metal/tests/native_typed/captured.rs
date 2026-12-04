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

fn records_view(r: &Resource, pad: usize, bytes: usize) -> Entry {
    assert_eq!((pad % 4, bytes % 4), (0, 0));
    let mut d = [0u8; 40];
    d[4..8].copy_from_slice(&1u32.to_le_bytes()); // BUFFER, unknown format
    d[8..16].copy_from_slice(&((pad / 4) as u64).to_le_bytes());
    d[16..20].copy_from_slice(&u32::try_from(bytes / 4).unwrap().to_le_bytes());
    d[20..24].copy_from_slice(&4u32.to_le_bytes());
    slot(views::uav_entry(Some(r), Some(&d)).unwrap())
}

// Atomic reservations may arrive in any wave order. Only the explicitly
// specified record interval may be permuted. Count, duplicates, untouched
// elements on both sides and allocation guards are still checked exactly.
fn sort_records(data: &mut [u8], interval: &str) {
    let mut bounds = interval
        .split_whitespace()
        .map(|s| s.parse::<usize>().unwrap());
    let first = bounds.next().unwrap();
    let count = bounds.next().unwrap();
    assert!(bounds.next().is_none());
    let start = first.checked_mul(4).unwrap();
    let end = first.checked_add(count).unwrap().checked_mul(4).unwrap();
    let window = &mut data[start..end];
    let mut records: Vec<[u8; 4]> = window
        .chunks_exact(4)
        .map(|w| w.try_into().unwrap())
        .collect();
    records.sort_unstable();
    window.copy_from_slice(records.as_flattened());
}

// Only explicitly inspected cases have a known grid and suitable buffers.
// Keep the original one-group convention when there is no grid file.
fn parse_groups(text: &str) -> Option<[u32; 3]> {
    let mut fields = text.split_whitespace();
    let mut groups = [0; 3];
    for n in &mut groups {
        *n = fields
            .next()?
            .parse()
            .ok()
            .filter(|v| (1..=65535).contains(v))?;
    }
    fields.next().is_none().then_some(groups)
}

#[test]
fn explicit_dispatch_dimensions() {
    assert_eq!(parse_groups("2 3\t65535\n"), Some([2, 3, 65535]));
    for bad in ["", "2 2", "1 1 1 1", "0 1 1", "1 65536 1", "1 1 x"] {
        assert_eq!(parse_groups(bad), None);
    }
}

pub(super) fn dispatch_case(dir: &Path, producer: ShaderProducer, defer_views: bool) -> Vec<u8> {
    let [x, y, z] = match fs::read_to_string(dir.join("groups.txt")) {
        Ok(s) => parse_groups(&s).expect("groups.txt requires three counts in 1..=65535"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => [1; 3],
        Err(e) => panic!("reading groups.txt in {}: {e}", dir.display()),
    };
    let read = |file: &str| fs::read(dir.join(file)).unwrap();
    let dxil = read("shader.dxil");
    let rs = RootSignature::new_deferred(RootSignatureDesc::from_blob(&read("root.bin")).unwrap());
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

    let mut buffers = vec![];
    let mut deferred = vec![];
    let mut outputs = vec![];
    let mut inputs = std::collections::HashSet::new();
    for a in &access {
        assert_eq!(a.count, Some(1), "single descriptor required");
        assert!(a.index_value.is_none(), "dynamic vector binding");
        let (name, pad) = match (a.class, a.kind) {
            (DescriptorRangeType::Cbv, ResourceKind::ConstantBuffer { .. }) => ("cbv", 0),
            (DescriptorRangeType::Srv, ResourceKind::TypedBuffer { .. }) => ("srv", 16),
            (DescriptorRangeType::Uav, ResourceKind::TypedBuffer { .. }) => ("uav", 16),
            (DescriptorRangeType::Uav, ResourceKind::Structured { stride: 4 }) => ("records", 16),
            _ => panic!("unsupported vector binding {a:?}"),
        };
        let file = if name == "cbv" && !dir.join("cbv.bin").exists() {
            format!("cbv-{}-{}.bin", a.space, a.register)
        } else {
            format!("{name}.bin")
        };
        let initial = read(&file);
        assert!(
            inputs.insert(file),
            "each vector binding needs its own input"
        );
        assert!(!initial.is_empty());
        if let ResourceKind::ConstantBuffer { bytes } = a.kind {
            assert!(initial.len() >= bytes as usize && initial.len() % 256 == 0);
        }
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
                let base = bases[param(offset)];
                let slot_index = base.checked_add(index).unwrap();
                let entry = if name == "cbv" {
                    slot(views::cbv_entry(r.gpu_va, len.try_into().unwrap()))
                } else if name == "records" {
                    records_view(&r, pad, initial.len())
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
                    // Defer creation itself. Publishing an ID allocated before
                    // recording would miss failures in Metal's late view lookup.
                    if defer_views && a.flags & flags::DESCRIPTORS_VOLATILE != 0 {
                        deferred.push((a, slot_index, view, buffers.len()));
                        Entry::NULL
                    } else {
                        view.entry(&r, name == "uav")
                    }
                };
                a.check_descriptor(&entry).unwrap();
                write_slot(&heap, slot_index, entry);
                list.compute_root
                    .set_table(param(offset) as u32, heap.gpu_base + u64::from(base) * 24)
                    .unwrap();
            }
            _ => panic!("unsupported vector binding {a:?}"),
        }
        if a.class == DescriptorRangeType::Uav {
            let expected = read(if name == "uav" {
                "expected.bin"
            } else {
                "expected-records.bin"
            });
            assert_eq!(initial.len(), expected.len());
            outputs.push((name, buffers.len(), expected));
        }
        buffers.push(r);
    }
    assert!(inputs.contains("uav.bin"), "one typed output required");
    let unordered = dir.join("unordered.txt");
    assert!(!unordered.exists() || inputs.contains("records.bin"));
    list.dispatch(x, y, z).unwrap();
    list.close().unwrap();
    let mut native = 0;
    let total = deferred.len();
    for (a, index, view, buffer) in deferred {
        let entry = view.entry(&buffers[buffer], a.class == DescriptorRangeType::Uav);
        assert_ne!(entry, Entry::NULL);
        a.check_descriptor(&entry).unwrap();
        native += usize::from(entry.texture_view_id != 0);
        write_slot(&heap, index, entry);
    }
    if defer_views {
        eprintln!("Created volatile typed views after close ({native}/{total} native)");
    }
    q.try_submit(&[&list.cb]).unwrap();
    q.wait_idle();
    alloc.reset();
    let mut result = vec![];
    for (name, index, mut expected) in outputs {
        let data = bytes(&mut buffers[index], 0, expected.len() + 32);
        assert_eq!(&data[..16], &[GUARD; 16]);
        assert_eq!(&data[16 + expected.len()..], &[GUARD; 16]);
        let mut actual = data[16..16 + expected.len()].to_vec();
        if name == "records" && unordered.exists() {
            let interval = fs::read_to_string(&unordered).unwrap();
            sort_records(&mut actual, &interval);
            sort_records(&mut expected, &interval);
        }
        assert_eq!(actual, expected, "{name} in {}", dir.display());
        result.extend(actual);
    }
    eprintln!(
        "Checked {} bytes for {} with {producer:?}",
        result.len(),
        dir.display()
    );
    result
}
