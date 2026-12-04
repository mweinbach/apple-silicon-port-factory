use super::*;

fn entry(a: &ResourceAccess, r: &Resource) -> views::Entry {
    let (fmt, stride, raw) = match a.kind {
        Kind::Structured { stride } => (0, stride, 0),
        Kind::Raw => (39, 0, 1),
        _ => panic!("expected a structured or raw probe buffer"),
    };
    let width = u32::try_from(r.desc.Width).unwrap();
    let size = stride.max(4);
    assert_eq!(width % size, 0);
    let n = width / size;
    let words = match a.class {
        Class::Srv => [fmt, 1, 0x1688, 0, 0, 0, n, stride, raw],
        Class::Uav => [fmt, 1, 0, 0, n, stride, 0, 0, raw],
        _ => panic!("expected an SRV or UAV"),
    };
    let mut desc = [0; 40];
    for (dst, v) in desc.chunks_exact_mut(4).zip(words) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
    if a.class == Class::Srv {
        views::srv_entry(Some(r), Some(&desc)).unwrap()
    } else {
        views::uav_entry(Some(r), Some(&desc)).unwrap()
    }
}

fn upload(file: &Path, uav: bool) -> Resource {
    let bytes = fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    assert!(!bytes.is_empty(), "empty probe input {}", file.display());
    let r = buffer(heap_type::UPLOAD, bytes.len(), uav);
    // The fresh shared allocation has exactly the input length.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.cpu_ptr().unwrap(), bytes.len()) };
    r
}

pub(super) struct Inputs {
    heap: Option<DescriptorHeap>,
    _buffers: Vec<Resource>,
    // Heap slot and table-relative slot at the end of each array.
    tails: Vec<(usize, usize)>,
}

impl Inputs {
    /// Even when the supplied data culls the entire group, admission must
    /// consider the last possible descriptor. Restore it before real work.
    pub(super) fn check_tails(&mut self, q: &Queue, list: &CommandList) {
        for &(absolute, relative) in &self.tails {
            let h = self.heap.as_ref().unwrap();
            assert!(absolute < h.count as usize);
            // The probe owns this heap. There is no in-flight GPU access.
            let slot = unsafe { (h.cpu_base as *mut views::Entry).add(absolute) };
            let saved = unsafe { slot.read_unaligned() };
            let mut bad = saved;
            // Keep the address intact but invalidate the buffer view metadata.
            bad[16..].fill(0xff);
            unsafe { slot.write_unaligned(bad) };
            descriptor::bump_desc_heap_gen();
            let error = q.try_submit(&[&list.cb]).unwrap_err();
            unsafe { slot.write_unaligned(saved) };
            descriptor::bump_desc_heap_gen();
            assert!(error.contains(&format!("slot {relative}:")), "{error}");
        }
    }
}

/// Use a separate span for every table. Repeated shader accesses can name
/// the same range. Require an explicit default image for every such range,
/// with optional per-element overrides. Every candidate slot is populated.
pub(super) fn bind(
    list: &mut CommandList,
    p: &MeshPipeline,
    access: &[ResourceAccess],
    dir: &Path,
) -> Inputs {
    let mut tables = BTreeMap::<u32, u32>::new();
    for a in access {
        if let Binding::Table { offset, index } = a.binding {
            let count = a.count.expect("probe needs a finite descriptor range");
            assert!(count > 0);
            let end = index.checked_add(count).unwrap();
            let len = tables.entry(offset).or_default();
            *len = (*len).max(end);
        }
    }
    let mut slots = 0u32;
    for n in tables.values_mut() {
        let base = slots;
        slots = slots.checked_add(*n).unwrap();
        *n = base;
    }
    let heap = (slots > 0)
        .then(|| DescriptorHeap::new(heap_kind::CBV_SRV_UAV, slots, true, "mesh inputs").unwrap());
    list.gfx_root.set_root_signature(p.rs.clone()).unwrap();
    let param = |offset| {
        p.rs.layout()
            .parameters
            .iter()
            .position(|x| x.offset == offset)
            .unwrap() as u32
    };
    if let Some(h) = &heap {
        list.set_descriptor_heaps(h.gpu_base, 0);
        for (&offset, &base) in &tables {
            let address = h.gpu_base + u64::from(base) * size_of::<views::Entry>() as u64;
            list.gfx_root.set_table(param(offset), address).unwrap();
        }
    }
    let mut used = BTreeMap::new();
    let mut occupied = vec![false; slots as usize];
    let mut inputs = Vec::new();
    let mut tails = Vec::new();
    for a in access {
        let slot = match a.binding {
            Binding::Root { offset } => (offset, None),
            Binding::Table { offset, index } => (offset, Some(index)),
            _ => panic!("unsupported probe binding"),
        };
        let identity = (a.class, a.kind, a.register, a.space, a.count);
        if let Some(previous) = used.insert(slot, identity) {
            assert_eq!(previous, identity, "conflicting probe bindings");
            continue;
        }
        let class = match a.class {
            Class::Cbv => "b",
            Class::Srv => "t",
            Class::Uav => "u",
            _ => panic!("unsupported probe class"),
        };
        let name = format!("{class}{}_{}", a.register, a.space);
        let uav = a.class == Class::Uav;
        let r = upload(&dir.join(format!("{name}.raw")), uav);
        if let Some(index) = slot.1 {
            let h = heap.as_ref().unwrap();
            let start = (tables[&slot.0] + index) as usize;
            let count = a.count.unwrap() as usize;
            if count > 1 {
                tails.push((start + count - 1, index as usize + count - 1));
            }
            let mut entries = vec![entry(a, &r); count];
            let prefix = format!("{name}+");
            for file in fs::read_dir(dir).unwrap() {
                let file = file.unwrap();
                let filename = file.file_name();
                let Some(n) = filename
                    .to_str()
                    .and_then(|s| s.strip_prefix(&prefix))
                    .and_then(|s| s.strip_suffix(".raw"))
                else {
                    continue;
                };
                let n: usize = n.parse().unwrap();
                assert_eq!(filename, std::ffi::OsStr::new(&format!("{prefix}{n}.raw")));
                assert!(n < count, "probe override outside descriptor range");
                let override_buffer = upload(&file.path(), uav);
                entries[n] = entry(a, &override_buffer);
                inputs.push(override_buffer);
            }
            for (i, value) in (start..start + count).zip(entries) {
                assert!(
                    !std::mem::replace(&mut occupied[i], true),
                    "overlapping probe ranges"
                );
                // The occupancy check bounds the slot in the new, private heap.
                unsafe {
                    (h.cpu_base as *mut views::Entry)
                        .add(i)
                        .write_unaligned(value)
                };
            }
            descriptor::bump_desc_heap_gen();
        } else {
            assert_eq!(a.count, Some(1));
            let Kind::ConstantBuffer { bytes } = a.kind else {
                panic!("expected a root CBV")
            };
            assert!(r.desc.Width >= u64::from(bytes));
            list.gfx_root
                .set_descriptor(param(slot.0), r.gpu_va)
                .unwrap();
        }
        inputs.push(r);
    }
    Inputs {
        heap,
        _buffers: inputs,
        tails,
    }
}
