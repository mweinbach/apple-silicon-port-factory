//! Opt-in indexed draws from a private portable manifest. The depth diagnostic
//! omits the fragment shader. Original mode retains the complete pipeline recipe.
//! Both modes supply synthetic resources and dynamic state. See the tessellation
//! README for fixture formats.
use super::*;
use d3d12_metal::metal::{pipeline::pso_cache, pso_manifest::blend_from_portable};
use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::{fs, path::Path};

#[path = "capture/depth.rs"]
mod depth;
#[path = "capture/tables.rs"]
mod tables;
pub(super) use tables::{sampled_texel, sampler};
#[path = "capture/targets.rs"]
mod targets;

pub(super) enum Mode {
    Depth,
    Original,
}

pub(super) fn verify(dir: &Path, mode: Mode) {
    let m = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_TESS_MANIFEST").expect("read-only manifest"),
    )
    .unwrap();
    let data = fs::read(dir.join("indices.u16")).unwrap();
    let size = u32::try_from(data.len()).unwrap();
    let ib = upload_buf(&data, "probe indices");
    let tables = tables::Tables::load(&dir.join("tables"));
    let mut depth = depth::Depth::load(dir);
    let keys = fs::read_to_string(dir.join("recipes")).unwrap();
    assert!(!keys.trim().is_empty());
    for key in keys.split_whitespace() {
        let id = u128::from_str_radix(key, 16).unwrap();
        let entry = m
            .entries
            .iter()
            .find(|e| e.key == id)
            .expect("requested recipe");
        let PsoRecipe::Tessellation {
            vs_hash,
            hs_hash,
            ds_hash,
            gs_hash,
            ps_hash,
            rs_hash,
            ref input_layout,
            blend,
            sample_mask,
            strip_cut,
            topology_type,
            ref rtv_formats,
            dsv_format,
            sample_count,
            immut_opt,
            pso_opt_v2,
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
        let (vs, hs, ds, gs) = (
            read(vs_hash),
            read(hs_hash),
            read(ds_hash),
            gs_hash.map(read),
        );
        let p = Arc::new(
            match mode {
                Mode::Depth => {
                    let mut d = graphics_desc(&vs, None, vec![], DXGI_FORMAT_D32_FLOAT);
                    d.input_layout.clear();
                    GraphicsPipeline::new_with_tessellation(
                        rs.clone(),
                        &d,
                        &hs,
                        &ds,
                        gs.as_deref(),
                        "original pre-raster depth probe",
                    )
                }
                Mode::Original => {
                    assert_eq!(sample_count, 1);
                    assert!(!rtv_formats.contains(&0));
                    let ps = ps_hash.map(read);
                    let d = GraphicsDesc {
                        blend: blend_from_portable(blend),
                        sample_mask,
                        input_layout: input_layout.clone(),
                        strip_cut,
                        topology_type,
                        sample_count,
                        ..graphics_desc(&vs, ps.as_deref(), rtv_formats.clone(), dsv_format)
                    };
                    GraphicsPipeline::new_tessellation_in_cache(
                        pso_cache().unwrap(),
                        rs.clone(),
                        &d,
                        &hs,
                        &ds,
                        gs.as_deref(),
                        "complete recipe probe",
                        immut_opt,
                        pso_opt_v2,
                    )
                }
            }
            .unwrap_or_else(|e| panic!("{key}: {e}")),
        );
        check_producers(&p);
        let cp = p.tess_emu.as_ref().unwrap().hs_input_control_point_count;
        assert!(size > 0 && size % (2 * cp) == 0);
        let (kind, rtvs, dsv) = match mode {
            Mode::Depth => ("original pre-raster only", &[][..], DXGI_FORMAT_D32_FLOAT),
            Mode::Original => ("complete recipe", rtv_formats.as_slice(), dsv_format),
        };
        let actual = targets::read(dir, key, rtvs, dsv, |l| {
            bind_pass(l, &p, &rs);
            tables.bind(l);
            l.gfx.ib = Some((ib.gpu_va, size, DXGI_FORMAT_R16_UINT));
            l.gfx.topology = topo::PATCHLIST_1 + cp - 1;
            l.draw_indexed(size / 2, 1, 0, 0, 0).unwrap();
        });
        depth.compare(key, &actual);
        eprintln!(
            "{key} {:?} {kind}, compared {} color target(s)",
            p.vs.producer,
            rtvs.len()
        );
    }
}
