use super::{field, fs, hash128, text, Kit, RootSignatureDesc, DXIL};
use dxil_metal::{
    compiler::{CompileOptions, CompileRequest},
    manifest::{Manifest, ManifestWriter},
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, PortablePsoManifest, PsoRecipe,
    },
    root_signature::RootSignature,
};

const BOTH: &[&str] = &[
    "--shader-manifest",
    "one",
    "--shader-manifest",
    "two",
    "--pso-manifest",
    "one",
    "--pso-manifest",
    "two",
    "--out",
    "new",
];

fn record(kit: &Kit, name: &str, extra: bool) {
    let dir = kit.dir.join(name);
    let desc = RootSignatureDesc::covering_dxil(DXIL).unwrap();
    let bytes = desc.to_rts0();
    let root = RootSignature::new_deferred(desc);
    let opt = CompileOptions::default();
    let writer = ManifestWriter::open(&dir).unwrap();
    writer
        .record(&CompileRequest::new(DXIL, Some(&root), &opt))
        .unwrap();
    if extra {
        writer
            .record(&CompileRequest::new(DXIL, None, &opt))
            .unwrap();
    }
    let mut stream = Vec::new();
    for pin_tg in [false, true].into_iter().take(if extra { 2 } else { 1 }) {
        let recipe = PsoRecipe::Compute {
            rs_hash: hash128(&bytes),
            cs_hash: hash128(DXIL),
            pin_tg,
            immut_opt: true,
        };
        stream.extend(encode_framed_payload(&encode_recipe(&recipe)));
    }
    fs::write(dir.join("records.p2m"), stream).unwrap();
    for blob in [bytes.as_slice(), DXIL] {
        let file = blob_path(&dir, hash128(blob));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, blob).unwrap();
    }
}

#[test]
fn merge_preserves_order_variants_and_shared_inputs_without_tools() {
    let k = Kit::new();
    record(&k, "one", false);
    record(&k, "two", true);
    // A second recorder can reference blobs that only the first one stored.
    for folder in ["dxil", "rs", "blobs"] {
        fs::remove_dir_all(k.dir.join("two").join(folder)).unwrap();
    }
    let res = k.run("shader-merge", BOTH, 0);
    let streams = field(field(&res, "data"), "streams").as_array().unwrap();
    assert_eq!(streams.len(), 2);
    for (s, file) in streams
        .iter()
        .zip(["new/shaders/records.aw2m", "new/pso/records.p2m"])
    {
        let inputs = field(s, "inputs").as_array().unwrap();
        assert_eq!(inputs.len(), 2);
        let out = field(s, "output");
        assert_eq!(text(out, "file"), file);
        assert_eq!(field(out, "records").as_u64(), Some(2));
        assert_eq!(text(out, "sha256"), text(&inputs[1], "sha256"));
    }
    let p = PortablePsoManifest::load(k.dir.join("new/pso")).unwrap();
    assert_eq!(
        p.entries,
        PortablePsoManifest::load(k.dir.join("two"))
            .unwrap()
            .entries
    );
    assert_eq!(p.read_blob(hash128(DXIL)).unwrap(), DXIL);
    let s = Manifest::load_strict(k.dir.join("new/shaders")).unwrap();
    assert_eq!(
        s.entries,
        Manifest::load_strict(k.dir.join("two")).unwrap().entries
    );
    assert_eq!(s.input(&s.entries[1]).unwrap(), DXIL);
    s.root_signature_blob(s.entries[0].root_signature.unwrap())
        .unwrap();
    k.run("shader-merge", BOTH, 1);
    assert_eq!(k.read("new/pso/records.p2m"), k.read("two/records.p2m"));
}

#[test]
fn merge_declines_partial_exports_and_torn_streams() {
    let k = Kit::new();
    record(&k, "one", false);
    record(&k, "two", true);
    for f in ["one/records.aw2m", "two/records.p2m"] {
        let bytes = k.read(f);
        k.put(f, &bytes[..bytes.len() - 1]);
        k.run("shader-merge", BOTH, 1);
        assert!(!k.dir.join("new").exists());
        k.put(f, bytes);
    }
    for dir in ["one", "two"] {
        fs::write(blob_path(&k.dir.join(dir), hash128(DXIL)), b"damaged").unwrap();
    }
    k.run("shader-merge", BOTH, 1);
    assert!(!k.dir.join("new").exists());
    k.run(
        "shader-merge",
        &["--shader-manifest", "two", "--out", "new"],
        0,
    );
    assert!(!k.dir.join("new/pso").exists());
    fs::remove_dir_all(k.dir.join("two/dxil")).unwrap();
    k.run(
        "shader-merge",
        &["--shader-manifest", "two", "--out", "other"],
        1,
    );
    assert!(!k.dir.join("other").exists());
    k.run("shader-merge", &["--out", "other"], 2);
    k.run("shader-merge", &["--pso-manifest", "--out", "other"], 2);
}

#[test]
fn duplicate_keys_require_matching_requests() {
    let k = Kit::new();
    record(&k, "one", false);
    record(&k, "two", true);

    // Give the request without a root the key of the one with a root.
    // A valid frame checksum must not let first-wins deduplication hide it.
    let one = k.read("one/records.aw2m");
    let two = k.read("two/records.aw2m");
    let mut payload = two[one.len() + 4..two.len() - 8].to_vec();
    payload[1..17].copy_from_slice(&one[5..21]);
    k.put("two/records.aw2m", encode_framed_payload(&payload));
    let error = k.run("shader-merge", BOTH, 1);
    assert!(text(&error, "error").contains("conflicting records"));
    assert!(!k.dir.join("new").exists());

    k.run(
        "shader-merge",
        &["--pso-manifest", "two", "--out", "new"],
        0,
    );
    assert!(!k.dir.join("new/shaders").exists());
    assert_eq!(k.read("new/pso/records.p2m"), k.read("two/records.p2m"));
}
