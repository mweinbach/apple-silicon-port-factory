use super::*;
use d3d12_metal::metal::{
    descriptor::{self, heap_kind, DescriptorHeap, RESOURCE_DESCRIPTOR_SIZE},
    views::{self, Entry},
};
use std::{collections::BTreeMap, fs, path::Path};

fn srv_desc<const N: usize>(words: [u32; N]) -> [u8; 40] {
    assert!(N <= 10);
    let mut bytes = [0u8; 40];
    for (word, value) in bytes.chunks_exact_mut(4).zip(words) {
        word.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

// A typeless resource, depth attachment and R32_FLOAT SRV exercise the same
// view validation as a comparison sample in a captured fragment program.
pub(crate) fn sampled_depth(value: f32) -> (Resource, Entry) {
    assert!((0.0..=1.).contains(&value));
    let tex = Resource::new_committed_default(
        &ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: SIZE.into(),
            Height: SIZE,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 39, // R32_TYPELESS
            SampleCount: 1,
            Flags: resource_flags::ALLOW_DEPTH_STENCIL,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        "probe sampled depth",
    )
    .unwrap();
    let dsv = TargetView::dsv(&tex, None).unwrap();
    run(|l| unsafe { l.clear_dsv(&dsv, true, value, false, 0, &[]).unwrap() });
    let view = views::srv_entry(Some(&tex), Some(&srv_desc([41, 4, 0x1688, 0, 0, 1]))).unwrap();
    (tex, view)
}

// Repeat one four-component texel throughout the resource, including pitch padding.
// Use the same footprint math and view creation as a runtime upload.
fn texture(kind: &str, data: &[u8]) -> (Resource, Entry) {
    let (array_layers, data) = if matches!(kind, "array" | "uarray") && data.len() == 18 {
        let n = u16::from_le_bytes(data[..2].try_into().unwrap());
        assert!((2..=2048).contains(&n));
        (n, &data[2..])
    } else {
        (2, data)
    };
    assert_eq!(data.len(), 16);
    let (dimension, width, layers) = match kind {
        "line" => (dim::TEXTURE1D, 1, 1),
        "rgba" => (dim::TEXTURE2D, 1, 1),
        "image" | "uint" => (dim::TEXTURE2D, SIZE, 1),
        "array" | "uarray" => (dim::TEXTURE2D, SIZE, array_layers),
        "cube" => (dim::TEXTURE2D, 1, 6),
        "cubes" => (dim::TEXTURE2D, 1, 12),
        "volume" => (dim::TEXTURE3D, 1, 2),
        _ => unreachable!(),
    };
    let format = match kind {
        "uint" | "uarray" => 3, // R32G32B32A32_UINT
        _ => DXGI_FORMAT_R32G32B32A32_FLOAT,
    };
    let tex = Resource::new_committed(
        &ResourceDesc {
            Dimension: dimension,
            Width: u64::from(width),
            Height: width,
            DepthOrArraySize: layers,
            MipLevels: 1,
            Format: format,
            SampleCount: 1,
            ..Default::default()
        },
        &HeapProperties {
            Type: heap_type::DEFAULT,
            ..Default::default()
        },
        MTLTextureUsage::ShaderRead | MTLTextureUsage::PixelFormatView,
        "probe texture",
    )
    .unwrap();
    let (layout, size) = d3d12_metal::layout::copyable_footprints(&tex.desc, 0, 1, 0).unwrap();
    let src = upload_buf(&data.repeat(size as usize / data.len()), "probe texels");
    run(|l| {
        for layer in 0..if dimension == dim::TEXTURE3D {
            1
        } else {
            layers
        } {
            l.copy_texture_region(
                CopyLoc::Subresource(&tex, u32::from(layer)),
                [0; 3],
                CopyLoc::Footprint(&src, layout[0].footprint),
                None,
            )
            .unwrap();
        }
    });
    let desc = match kind {
        "cube" => Some(srv_desc([format, 9, 0x1688, 0, 0, 1])),
        "cubes" => Some(srv_desc([format, 10, 0x1688, 0, 0, 1, 0, 2])),
        "line" => Some(srv_desc([format, 2, 0x1688, 0, 0, 1])),
        _ => None,
    };
    let view = views::srv_entry(Some(&tex), desc.as_ref()).unwrap();
    (tex, view)
}

pub(crate) fn sampled_texel(rgba: [f32; 4]) -> (Resource, Entry) {
    texture(
        "rgba",
        &rgba
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

pub(crate) fn sampler() -> Entry {
    point_sampler(false)
}

pub(crate) fn comparison_sampler() -> Entry {
    point_sampler(true)
}

fn point_sampler(compare: bool) -> Entry {
    views::sampler_entry(&views::SamplerDesc {
        filter: if compare { 0x80 } else { 0 },
        address: [3; 3],
        max_anisotropy: 1,
        comparison: if compare { 4 } else { 1 }, // LESS_EQUAL for comparison
        max_lod: f32::MAX,
        ..Default::default()
    })
    .unwrap()
}

pub(super) struct Tables {
    heaps: [DescriptorHeap; 2],
    bases: Vec<(u32, u64)>,
    constants: BTreeMap<u32, Vec<u32>>,
    _resources: Vec<Resource>,
}

impl Tables {
    pub(super) fn load(dir: &Path) -> Self {
        let mut resources = Vec::new();
        // Direct slots occupy the prefix of each heap. Table descriptors
        // follow in parameter order, independently of directory enumeration.
        let mut tables = BTreeMap::<(Option<u32>, usize), BTreeMap<u32, Entry>>::new();
        let mut constants = BTreeMap::new();
        for file in fs::read_dir(dir).unwrap() {
            let file = file.unwrap();
            let name = file.file_name();
            let fields = name.to_str().unwrap().split('.').collect::<Vec<_>>();
            let data = fs::read(file.path()).unwrap();
            if let &[param, "constants"] = fields.as_slice() {
                assert!(!data.is_empty() && data.len() % 4 == 0);
                let words = data
                    .chunks_exact(4)
                    .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
                    .collect();
                assert!(constants.insert(param.parse().unwrap(), words).is_none());
                continue;
            }
            let &[param, slot, kind] = fields.as_slice() else {
                panic!("expected parameter.slot.kind")
            };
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
                "line" | "rgba" | "image" | "array" | "cube" | "cubes" | "volume" | "uint"
                | "uarray" | "depth" => {
                    let (r, view) = if kind == "depth" {
                        sampled_depth(f32::from_le_bytes(data.as_slice().try_into().unwrap()))
                    } else {
                        texture(kind, &data)
                    };
                    resources.push(r);
                    view
                }
                "sampler" if data.is_empty() => sampler(),
                "compare" if data.is_empty() => comparison_sampler(),
                _ => panic!("unknown probe descriptor {name:?}"),
            };
            let heap = usize::from(matches!(kind, "sampler" | "compare"));
            let param = (param != "heap").then(|| param.parse().unwrap());
            let entries = tables.entry((param, heap)).or_default();
            assert!(entries.insert(slot.parse().unwrap(), entry).is_none());
        }
        let mut sizes = [0u32; 2];
        for ((_, heap), entries) in &tables {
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
        let mut next = [0u32; 2];
        for ((param, which), entries) in tables {
            let heap = &heaps[which];
            let start = next[which];
            next[which] += entries.keys().next_back().unwrap() + 1;
            if let Some(param) = param {
                assert!(!constants.contains_key(&param) && !bases.iter().any(|&(p, _)| p == param));
                bases.push((
                    param,
                    heap.gpu_base + u64::from(start) * u64::from(RESOURCE_DESCRIPTOR_SIZE),
                ));
            }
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
            constants,
            _resources: resources,
        }
    }
}

impl Tables {
    pub(super) fn bind(&self, l: &mut CommandList) {
        l.set_descriptor_heaps(self.heaps[0].gpu_base, self.heaps[1].gpu_base);
        for (&param, words) in &self.constants {
            l.gfx_root.set_constants(param, 0, words).unwrap();
        }
        for &(param, va) in &self.bases {
            l.gfx_root.set_table(param, va).unwrap();
        }
    }
}
