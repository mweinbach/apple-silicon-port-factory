//! Structural inspection uses the validated snapshot and the same capture
//! identity as replay. No device, conversion, or comparison is involved.

use anyhow::{anyhow, Result};
use d3d12_replay::dispatch::{
    Binding, Class, Descriptor, ResourceImage, Slot, Snapshot, Source, ViewDesc,
};
use dxil_metal::hash::hash128;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};
use std::io::{self, Write};

const SCHEMA: &str = "dispatch-inspection.v1";

pub(super) fn run(file: &str) -> Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let result = load(file);
    match &result {
        Ok((snapshot, checksum, slots, capture)) => {
            let report = Inspection::new(snapshot, *checksum, slots, capture);
            serde_json::to_writer(&mut out, &report)?;
        }
        Err(e) => {
            serde_json::to_writer(
                &mut out,
                &json!({
                    "schema": SCHEMA, "status": "error", "error": format!("{e:#}"),
                    "executed": false, "capture": null,
                }),
            )?;
        }
    }
    writeln!(out)?;
    out.flush()?;
    result.map(|_| ())
}

fn load(file: &str) -> Result<(Snapshot, u128, Vec<Slot>, Value)> {
    let (s, checksum) = Snapshot::load_with_checksum(file).map_err(|e| anyhow!("{file}: {e}"))?;
    let slots = s.slots().map_err(|e| anyhow!(e))?;
    let mut report = super::Report::new(true, "inspect");
    super::describe(&s, &mut report)?;
    let mut doc = report.json.expect("machine-readable capture");
    Ok((s, checksum, slots, doc["capture"].take()))
}

#[derive(Serialize)]
struct Inspection<'a> {
    schema: &'static str,
    status: &'static str,
    executed: bool,
    snapshot_checksum: String,
    capture: &'a Value,
    root_bytes: usize,
    root_hash: String,
    specialization_generation: u64,
    pin_tg: bool,
    immutable: bool,
    bindings: Bindings<'a>,
    resources: Resources<'a>,
}

impl<'a> Inspection<'a> {
    fn new(s: &'a Snapshot, checksum: u128, slots: &'a [Slot], capture: &'a Value) -> Self {
        Self {
            schema: SCHEMA,
            status: "inspected",
            executed: false,
            snapshot_checksum: format!("{checksum:032x}"),
            capture,
            root_bytes: s.root.len(),
            root_hash: format!("{:032x}", hash128(&s.root)),
            specialization_generation: s.identity.specialization_generation,
            pin_tg: s.identity.pin_tg,
            immutable: s.identity.immutable,
            bindings: Bindings(slots, &s.bindings),
            resources: Resources(&s.resources),
        }
    }
}

// Stream one entry at a time. A large bindless table need not become a
// second, substantially larger tree of JSON values in memory.
struct Bindings<'a>(&'a [Slot], &'a [Binding]);
struct Resources<'a>(&'a [ResourceImage]);

impl Serialize for Bindings<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        debug_assert_eq!(self.0.len(), self.1.len());
        serializer.collect_seq(self.0.iter().zip(self.1).enumerate().map(
            |(id, (slot, binding))| {
                let class = match slot.class {
                    Class::Cbv => "cbv",
                    Class::Srv => "srv",
                    Class::Uav => "uav",
                    Class::Sampler => "sampler",
                };
                let source = match slot.source {
                    Source::Root(i) => json!({"kind":"root", "parameter":i}),
                    Source::Constants(i) => json!({"kind":"constants", "parameter":i}),
                    Source::StaticSampler(i) => json!({"kind":"static_sampler", "sampler":i}),
                    Source::Table { parameter, offset } => {
                        json!({"kind":"table", "parameter":parameter, "offset":offset})
                    }
                };
                let (index, relocation) = match binding {
                    Binding::Embedded => (None, json!({"kind":"embedded"})),
                    Binding::Root { resource, offset } => (
                        None,
                        json!({"kind":"root", "resource":resource, "offset":offset}),
                    ),
                    Binding::Table { index, descriptor } => {
                        (Some(*index), descriptor_json(descriptor))
                    }
                };
                json!({
                    "id":id, "class":class, "space":slot.space, "register":slot.register,
                    "first_register":slot.first_register, "count":slot.count,
                    "psv_type":slot.psv_type, "psv_kind":slot.psv_kind,
                    "source":source, "heap_index":index, "binding":relocation,
                })
            },
        ))
    }
}

fn origin(desc: &Option<ViewDesc>) -> Value {
    match desc {
        None => Value::Null,
        Some(ViewDesc::Default) => json!({"kind":"default"}),
        Some(ViewDesc::Explicit(words)) => json!({"kind":"explicit", "words":words}),
    }
}

fn descriptor_json(descriptor: &Descriptor) -> Value {
    match descriptor {
        Descriptor::ZeroFixedSrv { untouched } => {
            json!({"kind":"zero_fixed_srv", "untouched":untouched})
        }
        Descriptor::NullOtherSrv(words) => json!({"kind":"null_other_srv", "words":words}),
        Descriptor::OmittedTextures(count) => json!({"kind":"omitted_textures", "count":count}),
        Descriptor::UnwrittenTexture => json!({"kind":"unwritten_texture"}),
        Descriptor::NullTextureSrv(words) => json!({"kind":"null_texture_srv", "words":words}),
        Descriptor::NullFixedTextureSrv(words) => {
            json!({"kind":"null_fixed_texture_srv", "words":words})
        }
        Descriptor::NullTextureUav(words) => json!({"kind":"null_texture_uav", "words":words}),
        Descriptor::UnwrittenRaw => json!({"kind":"unwritten_raw"}),
        Descriptor::NullBufferSrv(words) => json!({"kind":"null_buffer_srv", "words":words}),
        Descriptor::Sampler(words) => json!({"kind":"sampler", "words":words}),
        Descriptor::Buffer {
            resource,
            offset,
            metadata,
            texture,
            origin: desc,
        } => {
            let texture = texture.as_ref().map(|t| {
                let v = t.view;
                json!({
                    "resource":t.resource, "format":v.format, "offset":v.offset,
                    "elements":v.elements, "writable":v.writable, "swizzle":v.swizzle,
                })
            });
            json!({
                "kind":"buffer", "resource":resource, "offset":offset,
                "metadata":format!("{metadata:016x}"), "texture":texture, "origin":origin(desc),
            })
        }
        Descriptor::Texture {
            resource,
            view,
            metadata,
            origin: desc,
        } => json!({
            "kind":"texture", "resource":resource, "metadata":format!("{metadata:016x}"),
            "origin":origin(desc), "metal_format":view.format, "metal_texture_type":view.ty,
            "mips":view.mips, "slices":view.slices, "swizzle":view.swizzle, "min_lod_bits":view.min_lod_bits,
        }),
    }
}

/// Each plane contains every array slice. Within a slice mips vary first.
/// Rows and Z planes are tightly packed, unlike GPU staging footprints.
/// One copy of the mip layout describes all the slices in its plane.
fn packed_layout(d: &d3d12_replay::dispatch::ResourceDesc, bytes: usize) -> Result<Value> {
    if d.is_buffer() {
        anyhow::ensure!(
            d.Width == bytes as u64,
            "buffer length disagrees with its description"
        );
        return Ok(json!({"kind":"buffer"}));
    }
    let info = d3d12_metal::format::info(d.Format);
    let mips = d.mip_levels();
    let slices = d.array_size();
    let mut planes = Vec::new();
    let mut start = 0u64;
    for plane in 0..info.planes.max(1) {
        let first = plane * mips * slices;
        let (levels, _) = d3d12_metal::layout::copyable_footprints(d, first, mips, 0)
            .ok_or_else(|| anyhow!("invalid subresource footprints"))?;
        let mut offset = 0u64;
        let mut rows = Vec::with_capacity(levels.len());
        for (mip, l) in levels.iter().enumerate() {
            let fp = l.footprint;
            let blocks = (d.Width >> mip).max(1).div_ceil(u64::from(info.block_w));
            rows.push(json!({
                "offset":offset, "rows":l.num_rows, "row_bytes":l.row_size,
                "block_bytes":l.row_size / blocks, "depth":fp.depth, "format":fp.format,
            }));
            offset += l.row_size * u64::from(l.num_rows) * u64::from(fp.depth);
        }
        planes.push(json!({"offset":start, "slice_bytes":offset, "mips":rows}));
        start += u64::from(slices) * offset;
    }
    anyhow::ensure!(
        start == bytes as u64,
        "packed texture size disagrees with the capture"
    );
    Ok(json!({
        "kind":"texture", "block_width":info.block_w, "block_height":info.block_h,
        "array_size":slices, "planes":planes,
    }))
}

impl Serialize for Resources<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error, SerializeSeq};
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (id, r) in self.0.iter().enumerate() {
            let d = &r.desc;
            let placement = r
                .placement
                .map(|p| json!({"heap":p.heap, "start":p.start, "end":p.end}));
            let changed = r
                .before
                .iter()
                .zip(&r.after)
                .filter(|(a, b)| a != b)
                .count();
            let layout = packed_layout(d, r.before.len()).map_err(S::Error::custom)?;
            seq.serialize_element(&json!({
                "id":id, "placement":placement, "bytes":r.before.len(), "packed_layout":layout,
                "before_hash":format!("{:032x}", hash128(&r.before)),
                "after_hash":format!("{:032x}", hash128(&r.after)), "changed_in_capture":changed,
                "desc":{
                    "dimension":d.Dimension, "alignment":d.Alignment, "width":d.Width, "height":d.Height,
                    "depth_or_array_size":d.DepthOrArraySize, "mip_levels":d.MipLevels,
                    "format":d.Format, "sample_count":d.SampleCount, "sample_quality":d.SampleQuality,
                    "layout":d.Layout, "flags":d.Flags,
                },
            }))?;
        }
        seq.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d3d12_replay::dispatch::{BufferTexture, BufferViewKey, ResourceDesc};

    #[test]
    fn missing_and_written_nulls_keep_distinct_provenance() {
        let cases = [
            Descriptor::UnwrittenTexture,
            Descriptor::NullTextureSrv([0; 10]),
            Descriptor::NullTextureUav([0; 10]),
            Descriptor::NullFixedTextureSrv([0; 10]),
            Descriptor::NullOtherSrv([0; 10]),
            Descriptor::NullBufferSrv([0; 10]),
            Descriptor::UnwrittenRaw,
            Descriptor::ZeroFixedSrv { untouched: false },
            Descriptor::ZeroFixedSrv { untouched: true },
            Descriptor::OmittedTextures(7),
        ];
        let values: Vec<_> = cases.iter().map(descriptor_json).collect();
        for (i, value) in values.iter().enumerate() {
            assert!(!values[..i].contains(value));
            assert!(value.get("resource").is_none());
        }
        assert_eq!(values.last().unwrap()["count"], 7);
        assert_ne!(origin(&None), origin(&Some(ViewDesc::Default)));
        assert_ne!(
            origin(&Some(ViewDesc::Explicit([0; 10]))),
            origin(&Some(ViewDesc::Default))
        );
    }

    #[test]
    fn binding_provenance_keeps_distinct_resources_and_exact_bits() {
        let slots = [Slot {
            class: Class::Uav,
            space: 4,
            register: 10,
            first_register: 9,
            count: 3,
            psv_type: 6,
            psv_kind: 10,
            source: Source::Table {
                parameter: 2,
                offset: 7,
            },
        }];
        let bindings = [Binding::Table {
            index: 17,
            descriptor: Descriptor::Buffer {
                resource: 2,
                offset: 8,
                metadata: u64::MAX - 1,
                texture: Some(BufferTexture {
                    resource: 3,
                    view: BufferViewKey {
                        format: 12,
                        offset: 4,
                        elements: 16,
                        writable: true,
                        swizzle: 0x0504_0302,
                    },
                }),
                origin: Some(ViewDesc::Explicit([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])),
            },
        }];
        let doc = serde_json::to_value(Bindings(&slots, &bindings)).unwrap();
        let row = &doc[0];
        assert_eq!(row["source"]["offset"], 7);
        assert_eq!(row["heap_index"], 17);
        assert_eq!(row["register"], 10);
        assert_eq!(row["binding"]["texture"]["resource"], 3);
        assert_eq!(row["binding"]["resource"], 2);
        assert_eq!(row["binding"]["origin"]["words"][9], 10);
        assert_eq!(row["binding"]["metadata"], "fffffffffffffffe");
        assert!(row.get("matched").is_none());
    }

    #[test]
    fn packed_positions_exclude_staging_padding_and_unused_stencil_bits() {
        use d3d12_metal::types::dim;
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 7,
            Height: 5,
            DepthOrArraySize: 2,
            Format: 20,
            SampleCount: 1,
            MipLevels: 2,
            ..ResourceDesc::default()
        };
        // Each slice has 35+6 texels. Four bytes for depth, one for stencil.
        let layout = packed_layout(&d, 410).unwrap();
        let planes = &layout["planes"];
        assert_eq!(planes[0]["slice_bytes"], 164);
        assert_eq!(planes[0]["mips"][1]["offset"], 140);
        assert_eq!(planes[1]["offset"], 328);
        assert_eq!(planes[1]["mips"][0]["row_bytes"], 7);
        assert_eq!(planes[1]["mips"][1]["offset"], 35);
        assert!(packed_layout(&d, 411).is_err());

        let v = ResourceDesc {
            Dimension: dim::TEXTURE3D,
            Format: 95,
            DepthOrArraySize: 3,
            ..d
        };
        // BC6H: 2*2 blocks in each z slice, then one sub-block mip.
        let layout = packed_layout(&v, 208).unwrap();
        assert_eq!(layout["array_size"], 1);
        let mips = &layout["planes"][0]["mips"];
        assert_eq!(mips[0]["row_bytes"], 32);
        assert_eq!(mips[0]["rows"], 2);
        assert_eq!(mips[0]["depth"], 3);
        assert_eq!(mips[1]["offset"], 192);
        assert_eq!(mips[1]["block_bytes"], 16);
        assert_eq!(mips[1]["depth"], 1);
    }

    #[test]
    fn resource_changes_are_observations_only() {
        let mut images = [ResourceImage {
            desc: ResourceDesc {
                Dimension: d3d12_metal::types::dim::BUFFER,
                Width: 4,
                ..Default::default()
            },
            placement: None,
            before: vec![1, 2, 3, 4],
            after: vec![0, 2, 3, 5],
        }];
        for expected in [2, 0] {
            let doc = serde_json::to_value(Resources(&images)).unwrap();
            assert_eq!(doc[0]["changed_in_capture"], expected);
            assert_eq!(doc[0]["before_hash"] == doc[0]["after_hash"], expected == 0);
            assert!(doc[0].get("before").is_none());
            images[0].after = images[0].before.clone();
        }
    }
}
