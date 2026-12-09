//! Read only an explicitly pinned set of standalone artifacts during a strict
//! native library build. The index is a trust input supplied by the build host.
//! It never authorizes an application cache hit, a binding or a pipeline.
use super::msl::MslReuse;
use crate::{
    air_tbuf::sha256,
    cache::{decode_entry, source_compilation_disabled, ShaderPipeline},
    pso_manifest::open_regular_file_nofollow,
    spirv_metal::MetalTarget,
    Error, NativeTranslation,
};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

const INDEX_LIMIT: u64 = 8 << 20;
const ARTIFACT_LIMIT: u64 = 64 << 20;
// A row is 293 bytes, so the file limit also bounds the number of entries.
const MAX_ENTRIES: usize = (INDEX_LIMIT / 293) as usize;

type Digest = [u8; 32];

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct StandaloneReuseStats {
    pub indexed: usize,
    pub imports: u64,
    pub failures: u64,
}

#[derive(Debug)]
struct Entry {
    input: Digest,
    source: Digest,
    artifact: Digest,
    library: Digest,
}

pub(super) struct Index {
    root: PathBuf,
    dir: PathBuf,
    entries: BTreeMap<u128, Entry>,
    imports: AtomicU64,
    failures: AtomicU64,
}

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::Load(format!("standalone shader import: {reason}"))
}

// Check the pin on the very bytes we parse. Never read an index-supplied
// filename. The directory layout and the hexadecimal key determine the path.
fn read(root: &Path, rel: &Path, limit: u64, pin: Digest) -> Result<Vec<u8>, Error> {
    let file = open_regular_file_nofollow(root, rel).map_err(invalid)?;
    let info = file.metadata().map_err(invalid)?;
    if info.len() == 0 || info.len() > limit {
        return Err(invalid("expected a bounded regular file"));
    }
    let mut bytes = Vec::with_capacity(info.len() as usize);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(invalid)?;
    if bytes.len() as u64 != info.len() || sha256(&bytes) != pin {
        return Err(invalid("file size or SHA-256 mismatch"));
    }
    Ok(bytes)
}

fn hex<const N: usize>(s: &str) -> Result<[u8; N], Error> {
    if s.len() != 2 * N
        || !s
            .as_bytes()
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid("invalid hexadecimal field"));
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(invalid)?;
    }
    Ok(out)
}

fn parse(bytes: &[u8], namespace: &str) -> Result<BTreeMap<u128, Entry>, Error> {
    let text = std::str::from_utf8(bytes).map_err(invalid)?;
    let mut lines = text
        .strip_suffix('\n')
        .ok_or_else(|| invalid("incomplete index"))?
        .split('\n');
    if lines.next() != Some(format!("PFSTAGE1\t{namespace}").as_str()) {
        return Err(invalid("index version or compiler namespace mismatch"));
    }
    let mut entries = BTreeMap::new();
    for line in lines {
        let mut fields = line.split('\t');
        let mut next = || fields.next().ok_or_else(|| invalid("incomplete row"));
        let key = u128::from_be_bytes(hex(next()?)?);
        let entry = Entry {
            input: hex(next()?)?,
            source: hex(next()?)?,
            artifact: hex(next()?)?,
            library: hex(next()?)?,
        };
        if fields.next().is_some()
            || entries.len() >= MAX_ENTRIES
            || entries
                .last_key_value()
                .is_some_and(|(&prev, _)| prev >= key)
        {
            return Err(invalid(
                "unexpected field, excess, duplicate or unsorted row",
            ));
        }
        entries.insert(key, entry);
    }
    if entries.is_empty() {
        return Err(invalid("empty index"));
    }
    Ok(entries)
}

impl Index {
    fn open(file: &Path, expected: &str, namespace: &str) -> Result<Self, Error> {
        let fingerprint = namespace
            .strip_prefix("pf2-native-")
            .ok_or_else(|| invalid("not a native namespace"))?;
        hex::<16>(fingerprint)?;
        let root = file.parent().ok_or_else(|| invalid("missing parent"))?;
        let leaf = file
            .file_name()
            .ok_or_else(|| invalid("missing index name"))?;
        let entries = parse(
            &read(root, Path::new(leaf), INDEX_LIMIT, hex(expected)?)?,
            namespace,
        )?;
        let libraries = Path::new("libraries");
        let dir = libraries.join(namespace);
        for p in [root.join(libraries), root.join(&dir)] {
            if !p.symlink_metadata().map_err(invalid)?.is_dir() {
                return Err(invalid("missing real library directory"));
            }
        }
        Ok(Self {
            root: root.to_owned(),
            dir,
            entries,
            imports: AtomicU64::new(0),
            failures: AtomicU64::new(0),
        })
    }

    fn library(
        &self,
        key: u128,
        row: &Entry,
        dx: &[u8],
        t: &NativeTranslation,
        target: MetalTarget,
    ) -> Result<Vec<u8>, Error> {
        if source_compilation_disabled() {
            return Err(invalid(
                "cannot import a standalone stage in cache-only mode",
            ));
        }
        if sha256(dx) != row.input || sha256(t.msl.as_bytes()) != row.source {
            return Err(invalid("bytecode or generated MSL changed"));
        }
        let name = format!("{key:032x}");
        let shard = self.dir.join(&name[..2]);
        let data = read(
            &self.root,
            &shard.join(format!("{name}.aw2s")),
            ARTIFACT_LIMIT,
            row.artifact,
        )?;
        let shader = decode_entry(&data, key).map_err(invalid)?;
        if shader.producer != t.producer
            || shader.stage != t.reflection.stage
            || shader.function_name != t.reflection.function_name
            || shader.reflection != t.reflection
            || shader.native_bindings.as_ref() != Some(&t.bindings)
            || sha256(&shader.metallib) != row.library
        {
            return Err(invalid("compiled library or native contract differs"));
        }
        target.check_deployment(&shader.metallib).map_err(invalid)?;
        Ok(shader.metallib)
    }
}

impl MslReuse {
    /// Only an unlisted key may proceed to the ordinary Metal compiler.
    /// Check listed entries before the MSL memo, even for duplicate sources.
    pub(crate) fn standalone_library(
        &self,
        key: u128,
        dx: &[u8],
        t: &NativeTranslation,
        target: MetalTarget,
    ) -> Option<Result<Vec<u8>, Error>> {
        let index = self.standalone.get()?;
        let entry = index.entries.get(&key)?;
        let result = index.library(key, entry, dx, t, target);
        if result.is_ok() {
            index.imports.fetch_add(1, Relaxed);
        } else {
            index.failures.fetch_add(1, Relaxed);
        }
        Some(result.map_err(|e| invalid(format!("{key:032x}: {e}"))))
    }
}

impl ShaderPipeline {
    /// Opt in before the workers start. Supply a trusted SHA-256 from the
    /// standalone build. This is only available on a memory-only build host
    /// already configured for strict, in-process native MSL reuse.
    pub fn reuse_standalone_libraries(&self, file: &Path, sha256: &str) -> Result<(), Error> {
        if source_compilation_disabled()
            || self.cache().config().disk_dir.is_some()
            || self.cache().fallback_dir().is_some()
            || self.manifest().is_some()
        {
            return Err(invalid("expected a memory-only native build"));
        }
        let reuse = self
            .cache
            .msl_reuse
            .get()
            .ok_or_else(|| invalid("MSL reuse not configured"))?;
        let index = Index::open(file, sha256, self.converter_fingerprint())?;
        reuse
            .standalone
            .set(index)
            .map_err(|_| invalid("index already configured"))
    }

    pub fn standalone_reuse_stats(&self) -> Option<StandaloneReuseStats> {
        let index = self.cache.msl_reuse.get()?.standalone.get()?;
        Some(StandaloneReuseStats {
            indexed: index.entries.len(),
            imports: index.imports.load(Relaxed),
            failures: index.failures.load(Relaxed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn row(key: u128) -> String {
        format!("{key:032x}\t{0}\t{0}\t{0}\t{0}\n", "1f".repeat(32))
    }

    #[test]
    fn index_rejects_malformed_and_ambiguous_rows() {
        let first = row(1);
        let second = row(2);
        let good = format!("PFSTAGE1\tnative\n{first}{second}");
        let parsed = parse(good.as_bytes(), "native").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[&2].library, [31; 32]);
        assert!(parse(good.as_bytes(), "other").is_err());
        for bad in [
            String::new(),
            "PFSTAGE1\tnative\n".into(),
            good.replace("PFSTAGE1", "PFSTAGE2"),
            good.trim_end().to_owned(),
            good.replace(&first, &second),
            format!("PFSTAGE1\tnative\n{second}{first}"),
            good.replacen("1f", "1F", 1),
            good.replacen("1f", "xy", 1),
            good.replacen("1f", "1", 1),
            good.replacen("1f", "1f\t", 1),
            good.replacen("1f", "ß", 1),
            format!("{good}\n"),
        ] {
            assert!(parse(bad.as_bytes(), "native").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn untrusted_files_must_match_the_pin_and_size_limit() {
        // Use a stable source file instead of installing any partial library.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = Path::new("Cargo.toml");
        let actual = fs::read(root.join(file)).unwrap();
        let size = actual.len() as u64;
        assert_eq!(read(root, file, size, sha256(&actual)).unwrap(), actual);
        assert!(read(root, file, size - 1, sha256(&actual)).is_err());
        assert!(read(root, file, size, [0; 32]).is_err());
        assert!(read(root, Path::new("src"), size, sha256(&actual)).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the offline Metal tools and PORT_SHADER_CACHE_FALLBACK=0"]
    fn pinned_stage_rechecks_translation_and_never_repairs_corruption() {
        use crate::{
            cache::run_cache_only, native::translate_for_dispatch, BackendKind, CacheConfig,
            CompileOptions, CompileRequest, CompilerPolicy, RootSignature, RootSignatureDesc,
        };
        use std::fmt::Write;

        fn digest(data: &[u8]) -> String {
            let mut s = String::with_capacity(64);
            for byte in sha256(data) {
                write!(s, "{byte:02x}").unwrap();
            }
            s
        }

        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("stage-import-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let temp = Temp(dir);
        let bytecode = include_bytes!("../../../tests/fixtures/static_samplers.cs.dxil");
        let rs = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(bytecode).unwrap());
        let opts = CompileOptions {
            min_macos: None,
            ..Default::default()
        };
        let req = CompileRequest::new(bytecode, Some(&rs), &opts);
        let translated = translate_for_dispatch(&req).unwrap();
        let export = ShaderPipeline::for_native_export(&temp.0.join("libraries")).unwrap();
        let shader = export.compile(&req).unwrap();
        let key = shader.key;
        let file = export.cache().entry_path(key).unwrap();
        let data = fs::read(&file).unwrap();
        let index = temp.0.join("stage-index.tsv");
        let manifest = format!(
            "PFSTAGE1\t{}\n{key:032x}\t{}\t{}\t{}\t{}\n",
            export.converter_fingerprint(),
            digest(bytecode),
            digest(translated.msl.as_bytes()),
            digest(&data),
            digest(&shader.metallib),
        );
        fs::write(&index, &manifest).unwrap();
        let pin = digest(manifest.as_bytes());
        let consumer = ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: None,
                memory_limit_bytes: 0,
            },
            BackendKind::InProcess,
            CompilerPolicy::Native,
        )
        .unwrap();
        assert!(consumer.reuse_standalone_libraries(&index, &pin).is_err());
        consumer.enable_msl_reuse(1).unwrap();
        assert!(consumer
            .reuse_standalone_libraries(&index, &"0".repeat(64))
            .is_err());
        run_cache_only(|| {
            assert!(consumer.reuse_standalone_libraries(&index, &pin).is_err());
        });
        consumer.reuse_standalone_libraries(&index, &pin).unwrap();
        assert!(consumer.reuse_standalone_libraries(&index, &pin).is_err());
        assert_eq!(consumer.compile(&req).unwrap(), shader);
        assert_eq!(consumer.standalone_reuse_stats().unwrap().imports, 1);
        assert_eq!(consumer.msl_reuse_stats().unwrap().build_attempts, 0);
        assert_eq!(consumer.stats().disk_hits, 0);

        let imports = consumer.cache.msl_reuse.get().unwrap();
        let target = crate::native::native_target().unwrap();
        assert!(imports
            .standalone_library(key ^ 1, bytecode, &translated, target)
            .is_none());
        let check = |source, t: &NativeTranslation| {
            imports.standalone_library(key, source, t, target).unwrap()
        };
        assert!(run_cache_only(|| check(bytecode, &translated)).is_err());
        assert!(check(&bytecode[1..], &translated).is_err());
        let mut changed = translated.clone();
        changed.msl.push(' ');
        assert!(check(bytecode, &changed).is_err());
        let mut changed = translated.clone();
        changed.reflection.function_name.push('_');
        assert!(check(bytecode, &changed).is_err());
        // An exchange after opening the index must fail even when the
        // replacement points to exactly the same pinned bytes.
        let shard = file.parent().unwrap();
        let moved = shard.with_extension("moved");
        fs::rename(shard, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, shard).unwrap();
        assert!(check(bytecode, &translated).is_err());
        fs::remove_file(shard).unwrap();
        fs::rename(moved, shard).unwrap();
        assert!(check(bytecode, &translated).is_ok());
        fs::write(&file, &data[..data.len() - 1]).unwrap();
        assert!(consumer.compile(&req).is_err());
        assert_eq!(consumer.msl_reuse_stats().unwrap().build_attempts, 0);
        assert_eq!(fs::read(&file).unwrap(), &data[..data.len() - 1]);
        assert!(consumer.standalone_reuse_stats().unwrap().failures >= 5);
    }
}
