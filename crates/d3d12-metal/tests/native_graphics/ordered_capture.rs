//! Optional read-only survey. Select by original DXIL semantics, including
//! direct heap annotations. The production prewarmer must link every accepted
//! recipe, including its recorded options and ICB variants. This is a pipeline
//! test. A portable recipe contains no draws or live descriptor contents.
use super::*;
use d3d12_metal::metal::{
    pipeline::{self, portable_pixel_options, preflight_native_graphics, NativeGraphicsError},
    pso_manifest::blend_from_portable,
};
use dxil_metal::{
    dxbc::{Container, FOURCC_DXIL},
    native_dxil::{self, Binding},
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, PortablePsoManifest, PsoRecipe,
        RECORDS_FILE,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

fn select(subset: &Path) -> usize {
    let source = PortablePsoManifest::load(
        std::env::var_os("PORT_TEST_GRAPHICS_MANIFEST")
            .expect("set PORT_TEST_GRAPHICS_MANIFEST to a portable PSO manifest directory"),
    )
    .unwrap();
    assert!(source.clean_tail);
    fs::create_dir(subset).unwrap();
    let mut ordered = BTreeMap::new();
    let mut linked = BTreeSet::new();
    let mut vertices = BTreeSet::new();
    let mut pixels = BTreeSet::new();
    let mut selectors = BTreeSet::new();
    let mut records = vec![];
    let mut total = 0;
    for e in &source.entries {
        let PsoRecipe::Graphics {
            rs_hash,
            vs_hash,
            ps_hash: Some(ps_hash),
            blend,
            sample_mask,
            ref input_layout,
            strip_cut,
            topology_type,
            ref rtv_formats,
            dsv_format,
            sample_count,
            ..
        } = e.recipe
        else {
            continue;
        };
        let ps = source.read_blob(ps_hash).unwrap();
        if !*ordered.entry(ps_hash).or_insert_with(|| {
            let c = Container::parse(&ps).unwrap();
            c.part(FOURCC_DXIL).is_some()
                && native_dxil::requires_raster_order(&c)
                    .unwrap_or_else(|e| panic!("cannot classify pixel {ps_hash:032x}: {e}"))
        }) {
            continue;
        }
        total += 1;
        let vs = source.read_blob(vs_hash).unwrap();
        let d = GraphicsDesc {
            vs: &vs,
            ps: Some(&ps),
            blend: blend_from_portable(blend),
            sample_mask,
            raster: Default::default(),
            depth_stencil: Default::default(),
            input_layout: input_layout.clone(),
            strip_cut,
            topology_type,
            rtv_formats: rtv_formats.clone(),
            dsv_format,
            sample_count,
        };
        let decline = |reason: &str| eprintln!("declined {:032x} {reason}", e.key);
        match preflight_native_graphics(&d) {
            Ok(()) => {}
            Err(NativeGraphicsError::Unsupported(s)) => {
                decline(&s);
                continue;
            }
            Err(e) => panic!("{e}"),
        }
        let rs = RootSignature::new_deferred(
            RootSignatureDesc::from_blob(&source.read_blob(rs_hash).unwrap()).unwrap(),
        );
        let opts =
            portable_pixel_options(&d.blend, rtv_formats, sample_count, sample_mask).unwrap();
        let translate = |bytes: &[u8], options: &CompileOptions| {
            native_dxil::translate(&CompileRequest::new(bytes, Some(&rs), options))
        };
        let pixel =
            match translate(&vs, &CompileOptions::default()).and_then(|_| translate(&ps, &opts)) {
                Ok(pixel) => pixel,
                Err(native_dxil::Error::Unsupported(s)) => {
                    decline(&s);
                    continue;
                }
                Err(err) => panic!("{:032x}: {err}", e.key),
            };
        assert!(pixel.access.iter().any(|a| a.raster_ordered));
        if pixel
            .access
            .iter()
            .any(|a| matches!(a.binding, Binding::Heap { .. }) && a.root_index.is_some())
        {
            selectors.insert(ps_hash);
        }
        pixels.insert(ps_hash);
        vertices.insert(vs_hash);
        for hash in e.recipe.blob_hashes() {
            let dst = blob_path(subset, hash);
            if !dst.exists() {
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                fs::write(dst, source.read_blob(hash).unwrap()).unwrap();
            }
        }
        records.extend(encode_framed_payload(&encode_recipe(&e.recipe)));
        assert!(linked.insert(e.key));
    }
    fs::write(subset.join(RECORDS_FILE), records).unwrap();
    let selected = PortablePsoManifest::load(subset).unwrap();
    assert!(selected.clean_tail);
    assert_eq!(
        selected
            .entries
            .iter()
            .map(|e| e.key)
            .collect::<BTreeSet<_>>(),
        linked
    );
    let distinct = ordered.values().filter(|&&v| v).count();
    eprintln!(
        "source {:032x}, {} records, {total} ordered ({distinct} distinct PS), {} candidates ({} VS, {} PS, {} PS with root-indexed heap accesses), subset {:032x}",
        source.content_digest(), source.entries.len(), linked.len(), vertices.len(), pixels.len(), selectors.len(), selected.content_digest()
    );
    if let Ok(counts) = std::env::var("PORT_TEST_ORDERED_COUNTS") {
        assert_eq!(
            counts,
            format!("{total}/{}", linked.len()),
            "expected ordered/candidate counts"
        );
    }
    linked.len()
}

pub(super) fn run(dir: &Path, replay: bool) {
    let subset = dir.join("selected");
    if replay {
        let result = verify_cache_hits_in_dir(&dir.join("pso"), &[subset], 1).unwrap();
        eprintln!("sealed ordered recipes {result:?}");
        assert!(result.passed() && result.pso_total > 0 && result.archive_hits > 0);
        assert_eq!(result.pso_hits, result.pso_total);
        assert_eq!(result.archive_hits as usize, result.indexed_keys);
    } else {
        assert!(select(&subset) > 0, "no ordered recipes selected");
        let cache = pipeline::pso_cache().unwrap();
        let result = prewarm_into_cache(cache, &[subset], 1).unwrap();
        eprintln!("ordered recipe prewarm {result:?}");
        assert_eq!(result.tier1_failed + result.pso_failed, 0);
        assert_eq!(result.pso_total, result.pso_compiled);
        assert!(result.pso_new_compiles > 0);
        cache.flush().unwrap();
    }
}

#[test]
#[ignore = "CPU inventory of a supplied portable manifest, including captures without ROVs"]
fn recorded_order_inventory() {
    let dir = std::env::temp_dir().join(format!("pf-order-inventory-{}", std::process::id()));
    select(&dir);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "requires an original portable PSO manifest, Metal 4 device and Xcode"]
fn recorded_raster_order() {
    let dir = std::env::temp_dir().join(format!("pf-ordered-capture-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    child(&dir, "ordered-capture", "native", None);
    let ns = fs::read_to_string(dir.join("namespace")).unwrap();
    child(&dir, "ordered-capture", "native", Some(&ns));
    fs::remove_dir_all(dir).unwrap();
}
