use crate::{device::Device, report::*};
use dxil_metal::{
    dxbc::{self, Container},
    formats::decode_aw2s,
    manifest::{Manifest, ManifestEntry, ManifestInventory, ManifestKind},
    native::translate_for_dispatch,
    spirv_metal::MetalTarget,
    CompileRequest, CompiledShader, NativeTranslation, RootSignature, RootSignatureDesc,
    ShaderPipeline, ShaderProducer,
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    sync::{Arc, Mutex},
    thread,
};

struct Input {
    bytes: Vec<u8>,
    sha256: String,
    profile: String,
    producer: ShaderProducer,
}

fn load_input(manifest: &Manifest, e: &ManifestEntry) -> Result<Input, String> {
    let bytes = manifest.dxil(e).map_err(|e| local(manifest, e))?;
    let c = Container::parse(&bytes).map_err(|e| e.to_string())?;
    let profile = c.program().ok_or("missing program header")?.profile();
    if !dxbc::verify_checksum(&bytes) {
        return Err("DXBC checksum mismatch".into());
    }
    let producer = if c.is_sm4_bytecode() {
        ShaderProducer::NativeDxbc
    } else {
        ShaderProducer::NativeDxil
    };
    Ok(Input {
        sha256: digest(&bytes),
        bytes,
        profile,
        producer,
    })
}

fn local(manifest: &Manifest, e: dxil_metal::Error) -> String {
    e.to_string()
        .replace(&format!("{}/", manifest.dir().display()), "<manifest>/")
}

type Roots = BTreeMap<u128, Result<Arc<RootSignature>, String>>;

fn load_root(manifest: &Manifest, h: u128) -> Result<Arc<RootSignature>, String> {
    let bytes = manifest
        .root_signature_blob(h)
        .map_err(|e| local(manifest, e))?;
    let desc = RootSignatureDesc::from_blob(&bytes).map_err(|e| e.to_string())?;
    Ok(RootSignature::new_deferred(desc))
}

struct Audit<'a> {
    manifest: &'a Manifest,
    roots: Roots,
    phase: Phase,
    target: MetalTarget,
    pipeline: Option<&'a ShaderPipeline>,
    baseline: Option<&'a Baseline>,
    device: Option<&'a Device>,
}

fn translation(t: &NativeTranslation) -> Translation {
    Translation {
        producer: t.producer.as_str(),
        source_entry: t.source_entry.clone(),
        metal_entry: t.reflection.function_name.clone(),
        stage: format!("{:?}", t.reflection.stage),
        msl_sha256: digest(t.msl.as_bytes()),
        source_notes: t.source_notes(),
        required_ordered_link: ordered_link(&t.reflection.info),
    }
}

impl Audit<'_> {
    fn artifact(
        &self,
        req: &CompileRequest<'_>,
        input: &Input,
        t: Option<&NativeTranslation>,
    ) -> Result<(Artifact, Arc<CompiledShader>), String> {
        let p = self.pipeline.expect("library phase");
        let k = req.cache_key(p.converter_fingerprint());
        let file = p
            .cache()
            .entry_path(k)
            .ok_or("missing exact artifact path")?;
        let read = || {
            let bytes = fs::read(&file).map_err(|e| format!("reading {k:032x}.aw2s: {e}"))?;
            let shader = decode_aw2s(&bytes).map_err(|e| e.to_string())?;
            if shader.key != k {
                return Err("persisted record has the wrong key".into());
            }
            Ok::<_, String>((digest(&bytes), shader))
        };
        // Inspect existing records before normal lookup can evict corrupt
        // bytes. Missing files must exercise the real cache-only miss path.
        let before =
            if self.phase == Phase::CacheOnly && file.try_exists().map_err(|e| e.to_string())? {
                Some(read()?)
            } else {
                None
            };
        let s = p.compile(req).map_err(|e| e.to_string())?;
        let (aw2s_sha256, disk) = match before {
            Some(v) => v,
            None if self.phase == Phase::CacheOnly => {
                return Err("hit without the exact persisted record".into())
            }
            None => read()?,
        };
        if disk != *s
            || s.key != k
            || s.producer != input.producer
            || req.expected_stage.is_some_and(|stage| stage != s.stage)
        {
            return Err("native library, producer or exact disk key mismatch".into());
        }
        self.target
            .check_deployment(&s.metallib)
            .map_err(|e| e.to_string())?;
        if let Some(t) = t {
            if t.producer != s.producer
                || t.reflection != s.reflection
                || s.native_bindings.as_ref() != Some(&t.bindings)
            {
                return Err("built native contract differs from translation".into());
            }
        }
        let artifact = Artifact {
            key: key(k),
            producer: s.producer.as_str().into(),
            stage: format!("{:?}", s.stage),
            metal_entry: s.function_name.clone(),
            metallib_sha256: digest(&s.metallib),
            aw2s_sha256,
            required_ordered_link: ordered_link(&s.reflection.info),
        };
        Ok((artifact, s))
    }

    fn check_library(
        &self,
        row: &mut Row,
        req: &CompileRequest<'_>,
        input: &Input,
        translation: Option<&NativeTranslation>,
    ) {
        let (artifact, shader) = match self.artifact(req, input, translation) {
            Ok(pair) => pair,
            Err(e) if self.phase == Phase::CacheOnly => return row.fail("cache_only", e),
            Err(e) => return row.fail("metallib", e),
        };
        if self.phase == Phase::CacheOnly {
            let Some(baseline) = self.baseline else {
                return row.fail("cache_only", "missing build report");
            };
            if let Err(e) = baseline.check(row, &artifact) {
                return row.fail("cache_only", e);
            }
        }
        row.outcome.artifact = Some(artifact);
        if let Some(device) = self.device {
            let kind = match device.load(req.options, &shader) {
                Ok(kind) => kind,
                Err(e) => return row.fail("device", e),
            };
            row.outcome.loaded_as = Some(kind);
            if let Some(previous) = self.baseline.and_then(|b| b.loaded_as(row.index)) {
                if kind != previous {
                    row.fail("device", "function class differs from the build report");
                }
            }
        }
    }

    fn inspect(
        &self,
        row: &mut Row,
        entry: &ManifestEntry,
        input: &Input,
        memo: &mut HashMap<ManifestEntry, Outcome>,
    ) {
        let request = row.request.as_mut().unwrap();
        request.profile = Some(input.profile.clone());
        request.input_sha256 = Some(input.sha256.clone());
        let root = |h| self.roots[&h].as_ref().map(Arc::as_ref);
        let (global, local) = match (
            entry.root_signature.map(root).transpose(),
            entry.local_root_signature.map(root).transpose(),
        ) {
            (Ok(g), Ok(l)) => (g, l),
            (Err(e), _) | (_, Err(e)) => return row.fail("input", e),
        };
        let req = CompileRequest {
            dxil: &input.bytes,
            root_signature: global,
            local_root_signature: local,
            entry_point: entry.entry_point.as_deref(),
            expected_stage: entry.expected_stage,
            options: &entry.options,
        };
        let current = req.cache_key("");
        request.request_key = Some(key(current));
        request.recorded_revision = req.manifest_key_version(entry.key);
        if request.recorded_revision.is_none() {
            return row.fail("input", "recorded key disagrees with original request");
        }

        if self.phase == Phase::CacheOnly {
            // Exercise the actual player for every occurrence, including older
            // recorded salts. No import, memoized success or tool discovery.
            return self.check_library(row, &req, input, None);
        }
        // Scope sharing to one verified blob. Compare every request field,
        // including expected stage (outside the cache key) and entry spelling.
        let mut normalized = entry.clone();
        normalized.key = current;
        if let Some(outcome) = memo.get(&normalized) {
            row.outcome = outcome.clone();
            return;
        }
        match translate_for_dispatch(&req) {
            Err(e) => row.fail("translation", e),
            Ok(t) if t.producer != input.producer => row.fail("translation", "unexpected producer"),
            Ok(t) => {
                row.outcome.translation = Some(translation(&t));
                if self.phase == Phase::Metallib {
                    self.check_library(row, &req, input, Some(&t));
                }
            }
        }
        memo.insert(normalized, row.outcome.clone());
    }

    fn group(&self, rows: Vec<(usize, Row)>, out: &mut Vec<Row>) {
        let input = load_input(self.manifest, &self.manifest.entries[rows[0].0]);
        let mut memo = HashMap::new();
        for (index, mut row) in rows {
            match &input {
                Ok(input) => {
                    self.inspect(&mut row, &self.manifest.entries[index], input, &mut memo)
                }
                Err(e) => row.fail("input", e),
            }
            out.push(row);
        }
    }
}

pub fn target_name(t: MetalTarget) -> String {
    format!("{}-{}.{}", t.platform.sdk(), t.min_os.0, t.min_os.1)
}

pub fn scan(
    input: ManifestInventory,
    phase: Phase,
    target: MetalTarget,
    pipeline: Option<&ShaderPipeline>,
    baseline: Option<&Baseline>,
    device: Option<&Device>,
    jobs: usize,
) -> Report {
    let manifest = &input.manifest;
    let mut report = Report {
        schema: 1,
        scope: SCOPE,
        phase,
        records_sha256: hex(&input.records_sha256),
        target: target_name(target),
        namespace: pipeline.map(|p| p.converter_fingerprint().into()),
        device: device.map(|d| d.name.clone()),
        complete: false,
        summary: Summary::default(),
        cache: None,
        errors: vec![],
        options: vec![],
        requests: Vec::with_capacity(input.frames.len()),
    };
    let mut roots = Roots::new();
    let mut groups = BTreeMap::<u128, Vec<_>>::new();
    let mut option_ids = HashMap::new();
    for (i, frame) in input.frames.iter().enumerate() {
        let mut row = Row::new(i, frame);
        match &frame.entry {
            Err(e) => row.fail("frame", e),
            Ok(index) => {
                let e = &manifest.entries[*index];
                let id = *option_ids.entry(&e.options).or_insert_with(|| {
                    report.options.push(options(&e.options));
                    report.options.len() - 1
                });
                row.request = Some(Request::new(e, id));
                if e.kind == ManifestKind::Direct3D {
                    for h in [e.root_signature, e.local_root_signature]
                        .into_iter()
                        .flatten()
                    {
                        roots.entry(h).or_insert_with(|| load_root(manifest, h));
                    }
                    groups.entry(e.dxil_hash).or_default().push((*index, row));
                    continue;
                }
                row.fail("input", format!("unsupported standalone kind {:?}", e.kind));
            }
        }
        report.requests.push(row);
    }
    let audit = Audit {
        manifest,
        roots,
        phase,
        target,
        pipeline,
        baseline,
        device,
    };
    let count = groups.len();
    let next = Mutex::new(groups.into_values().enumerate());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs.min(count))
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let job = next.lock().unwrap().next();
                        let Some((i, group)) = job else { break };
                        if phase == Phase::Metallib && i % 100 == 0 {
                            eprintln!("Building input {} of {count}", i + 1);
                        }
                        audit.group(group, &mut out);
                    }
                    out
                })
            })
            .collect();
        for worker in workers {
            report
                .requests
                .extend(worker.join().expect("inventory worker"));
        }
    });
    report.requests.sort_unstable_by_key(|r| r.index);
    report.summary.msl_reuse = pipeline.and_then(ShaderPipeline::msl_reuse_stats);
    report.finish(pipeline.map(ShaderPipeline::stats));
    report
}
