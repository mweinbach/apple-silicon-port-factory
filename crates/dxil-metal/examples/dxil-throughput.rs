//! Single-threaded, uncached DXIL to MSL benchmark. Compare stdout across builds.
use dxil_metal::{
    air_tbuf::sha256,
    manifest::{Manifest, ManifestKind},
    native_dxil::translate,
    CompileRequest, RootSignature, RootSignatureDesc,
};
use std::{collections::HashSet, env, error::Error, hint::black_box, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args_os().skip(1);
    let mut number = || -> Result<usize, Box<dyn Error>> {
        Ok(args
            .next()
            .ok_or("usage: dxil-throughput OFFSET COUNT ROUNDS MANIFEST_DIR...")?
            .to_str()
            .ok_or("expected an integer")?
            .parse()?)
    };
    let (offset, count, rounds) = (number()?, number()?, number()?);
    if rounds == 0 {
        return Err("need at least one measured round".into());
    }
    let mut inputs = Vec::new();
    let mut seen = HashSet::new();
    for dir in args {
        let manifest = Manifest::load_strict(dir)?;
        let root = |hash| -> Result<_, Box<dyn Error>> {
            let blob = manifest.root_signature_blob(hash)?;
            Ok(RootSignature::new_deferred(RootSignatureDesc::from_blob(
                &blob,
            )?))
        };
        // One original request per program, even across manifests. Sort before
        // slicing so a held-out range cannot share programs with the first.
        let mut entries: Vec<_> = manifest
            .entries
            .iter()
            .filter(|e| e.kind == ManifestKind::Direct3D && seen.insert(e.dxil_hash))
            .collect();
        entries.sort_unstable_by_key(|e| e.dxil_hash);
        for e in entries.into_iter().skip(offset).take(count) {
            let bytes = manifest.dxil(e)?;
            if dxil_metal::dxbc::Container::parse(&bytes)?.is_sm4_bytecode() {
                continue;
            }
            inputs.push((
                bytes,
                e.clone(),
                e.root_signature.map(root).transpose()?,
                e.local_root_signature.map(root).transpose()?,
            ));
        }
    }
    if inputs.is_empty() {
        return Err("no DXIL programs in the requested range".into());
    }
    let mut requests = Vec::with_capacity(inputs.len());
    for (bytes, entry, global, local) in &inputs {
        let req = CompileRequest {
            dxil: bytes,
            root_signature: global.as_deref(),
            local_root_signature: local.as_deref(),
            entry_point: entry.entry_point.as_deref(),
            expected_stage: entry.expected_stage,
            options: &entry.options,
        };
        if req.manifest_key_version(entry.key).is_none() {
            return Err("input disagrees with recorded request key".into());
        }
        // Untimed qualification. Include reflection and proof reports as well
        // as source. Debug spelling is only comparable within a given schema.
        let t = translate(&req)?;
        let digest = sha256(format!("{t:?}").as_bytes());
        println!("{:032x} {:032x} {digest:02x?}", entry.dxil_hash, entry.key);
        requests.push(req);
    }
    for _ in 0..rounds {
        let start = Instant::now();
        for req in &requests {
            black_box(translate(black_box(req))?);
        }
        let elapsed = start.elapsed();
        eprintln!("{} shaders in {} ns", requests.len(), elapsed.as_nanos());
    }
    Ok(())
}
