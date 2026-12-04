//! Optional depth comparison for a privately supplied indexed patch and
//! expected image. Preserve the original pre-raster stages, root and layout.
//! This diagnostic omits PS and writes D32. It never counts as a complete
//! captured draw. See the tessellation module README for the input format.
use super::*;
use d3d12_metal::metal::{
    descriptor::{self, heap_kind, DescriptorHeap, RESOURCE_DESCRIPTOR_SIZE},
    views::{self, Entry},
};
use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::{collections::BTreeMap, fs, path::Path};

fn texel(data: &[u8]) -> Resource {
    assert_eq!(data.len(), 16);
    let mut row = [0u8; 256];
    row[..16].copy_from_slice(data);
    let src = upload_buf(&row, "probe texel");
    let format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    let tex = Resource::new_committed(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 1,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleCount: 1,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        MTLTextureUsage::ShaderRead,
        "probe texture",
    )
    .unwrap();
    let fp = PlacedFootprint {
        offset: 0,
        format,
        width: 1,
        height: 1,
        depth: 1,
        row_pitch: 256,
        _pad: 0,
    };
    run(|l| {
        l.copy_texture_region(
            CopyLoc::Subresource(&tex, 0),
            [0; 3],
            CopyLoc::Footprint(&src, fp),
            None,
        )
        .unwrap()
    });
    tex
}

struct Tables {
    heaps: [DescriptorHeap; 2],
    bases: Vec<(u32, u64)>,
    _resources: Vec<Resource>,
}

impl Tables {
    fn load(dir: &Path) -> Self {
        let mut resources = Vec::new();
        let mut tables = BTreeMap::<u32, (usize, BTreeMap<u32, Entry>)>::new();
        for file in fs::read_dir(dir).unwrap() {
            let file = file.unwrap();
            let name = file.file_name();
            let fields = name.to_str().unwrap().split('.').collect::<Vec<_>>();
            let &[param, slot, kind] = fields.as_slice() else {
                panic!("expected parameter.slot.kind")
            };
            let data = fs::read(file.path()).unwrap();
            let entry = match kind {
                "cbv" => {
                    assert!(!data.is_empty() && data.len() <= 65536 && data.len() % 256 == 0);
                    let r = upload_buf(&data, "probe constants");
                    let view = views::cbv_entry(r.gpu_va, data.len() as u32);
                    resources.push(r);
                    view
                }
                "buffer" => {
                    // A D3D12 buffer SRV description followed by the bytes it
                    // views. Preserve the format, component map and stride.
                    let (header, bytes) = data.split_at(40);
                    assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 1);
                    assert!(!bytes.is_empty());
                    let r = upload_buf(bytes, "probe buffer");
                    let view =
                        views::srv_entry(Some(&r), Some(header.try_into().unwrap())).unwrap();
                    resources.push(r);
                    view
                }
                "rgba" => {
                    let r = texel(&data);
                    let view = views::srv_entry(Some(&r), None).unwrap();
                    resources.push(r);
                    view
                }
                "sampler" if data.is_empty() => views::sampler_entry(&views::SamplerDesc {
                    address: [3; 3],
                    max_anisotropy: 1,
                    comparison: 1,
                    max_lod: f32::MAX,
                    ..Default::default()
                })
                .unwrap(),
                _ => panic!("unknown probe descriptor {name:?}"),
            };
            let heap = usize::from(kind == "sampler");
            let (which, entries) = tables
                .entry(param.parse().unwrap())
                .or_insert_with(|| (heap, BTreeMap::new()));
            assert_eq!(*which, heap, "one heap type per table");
            assert!(entries.insert(slot.parse().unwrap(), entry).is_none());
        }
        let mut sizes = [0u32; 2];
        for (heap, entries) in tables.values() {
            let last = *entries.keys().next_back().unwrap();
            sizes[*heap] = sizes[*heap]
                .checked_add(last)
                .unwrap()
                .checked_add(1)
                .unwrap();
        }
        let heaps = [
            DescriptorHeap::new(
                heap_kind::CBV_SRV_UAV,
                sizes[0].max(1),
                true,
                "probe resources",
            )
            .unwrap(),
            DescriptorHeap::new(heap_kind::SAMPLER, sizes[1].max(1), true, "probe samplers")
                .unwrap(),
        ];
        let mut bases = Vec::new();
        for (param, (which, entries)) in tables {
            let heap = &heaps[which];
            sizes[which] -= entries.keys().next_back().unwrap() + 1;
            let start = sizes[which];
            bases.push((
                param,
                heap.gpu_base + u64::from(start) * u64::from(RESOURCE_DESCRIPTOR_SIZE),
            ));
            for (slot, entry) in entries {
                assert!(start + slot < heap.count);
                unsafe {
                    (heap.cpu_base as *mut Entry)
                        .add((start + slot) as usize)
                        .write_unaligned(entry)
                };
            }
        }
        descriptor::bump_desc_heap_gen();
        Self {
            heaps,
            bases,
            _resources: resources,
        }
    }
}

fn draw(
    m: &PortablePsoManifest,
    key: u128,
    tables: &Tables,
    ib: &Resource,
    size: u32,
) -> (dxil_metal::ShaderProducer, Resource) {
    let entry = m
        .entries
        .iter()
        .find(|e| e.key == key)
        .expect("requested recipe");
    let PsoRecipe::Tessellation {
        vs_hash,
        hs_hash,
        ds_hash,
        gs_hash,
        rs_hash,
        ref input_layout,
        ..
    } = entry.recipe
    else {
        panic!("expected a tessellation recipe")
    };
    assert!(
        input_layout.is_empty(),
        "this probe supplies only system vertex inputs"
    );
    let read = |h| m.read_blob(h).unwrap();
    let rs = ShaderPipeline::global()
        .unwrap()
        .root_signature(&read(rs_hash))
        .unwrap();
    let vs = read(vs_hash);
    let mut d = graphics_desc(&vs, None, vec![], DXGI_FORMAT_D32_FLOAT);
    d.input_layout.clear();
    let p = Arc::new(
        GraphicsPipeline::new_with_tessellation(
            rs.clone(),
            &d,
            &read(hs_hash),
            &read(ds_hash),
            gs_hash.map(read).as_deref(),
            "original pre-raster depth probe",
        )
        .unwrap(),
    );
    check_producers(&p);
    let cp = p.tess_emu.as_ref().unwrap().hs_input_control_point_count;
    assert!(size > 0 && size % (2 * cp) == 0);
    let rb = render_depth(&p, &rs, |l| {
        l.set_descriptor_heaps(tables.heaps[0].gpu_base, tables.heaps[1].gpu_base);
        for &(param, va) in &tables.bases {
            l.gfx_root.set_table(param, va).unwrap();
        }
        l.gfx.ib = Some((ib.gpu_va, size, DXGI_FORMAT_R16_UINT));
        l.gfx.topology = topo::PATCHLIST_1 + cp - 1;
        l.draw_indexed(size / 2, 1, 0, 0, 0).unwrap();
    });
    (p.vs.producer, rb)
}

pub(super) fn verify(dir: &Path) {
    use std::io::Write;
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_TESS_MANIFEST").expect("read-only manifest"),
    )
    .unwrap();
    let data = fs::read(dir.join("indices.u16")).unwrap();
    let size = u32::try_from(data.len()).unwrap();
    let ib = upload_buf(&data, "probe indices");
    let tables = Tables::load(&dir.join("tables"));
    let expected = fs::read(dir.join("depth.f32")).unwrap();
    assert_eq!(expected.len(), (SIZE * SIZE * 4) as usize);
    let tolerance: f32 = fs::read_to_string(dir.join("tolerance"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(tolerance.is_finite() && tolerance >= 0.);
    let keys = fs::read_to_string(dir.join("recipes")).unwrap();
    assert!(!keys.trim().is_empty());
    let mut dump = std::env::var_os("PORT_TEST_TESS_DEPTH_DUMP")
        .map(|file| std::io::BufWriter::new(fs::File::create_new(file).unwrap()));
    for key in keys.split_whitespace() {
        let (producer, rb) = draw(
            &m,
            u128::from_str_radix(key, 16).unwrap(),
            &tables,
            &ib,
            size,
        );
        let mut covered = 0;
        let mut max_error = 0f32;
        for (i, b) in expected.chunks_exact(4).enumerate() {
            let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
            let want = f32::from_le_bytes(b.try_into().unwrap());
            let got = read_f32(&rb, x, y);
            assert!(
                (0.0..=1.0).contains(&want)
                    && (0.0..=1.0).contains(&got)
                    && (got < 1.) == (want < 1.),
                "{key} coverage or range at {x},{y}: {got}, expected {want}"
            );
            max_error = max_error.max((got - want).abs());
            covered += usize::from(got < 1.);
            if let Some(out) = &mut dump {
                out.write_all(&got.to_le_bytes()).unwrap();
            }
        }
        assert!(covered > 0, "probe must exercise raster output");
        eprintln!("{key} {producer:?} original pre-raster depth, {covered}/{} pixels covered, max absolute error {max_error}, tolerance {tolerance}",SIZE*SIZE);
        assert!(max_error <= tolerance);
    }
    if let Some(mut out) = dump {
        out.flush().unwrap();
    }
}
