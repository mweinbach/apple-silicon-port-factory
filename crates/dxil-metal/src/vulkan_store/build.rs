//! Offline production is all-or-nothing. Work in a fresh sibling directory,
//! verify it through the ordinary reader and only then publish it by rename.

use super::*;
use crate::{
    spirv_metal::{MetalTarget, MetalToolchain},
    vulkan_shader::{compile_program, DirectStage, MSL_SOURCE},
};
use std::sync::atomic::{AtomicU64, Ordering};

fn source(stage: &DirectStage) -> io::Result<String> {
    if stage.words.first() != Some(&MSL_SOURCE) {
        return Err(invalid(
            "expected a direct MSL translation for every Vulkan stage",
        ));
    }
    let mut data = bytes(&stage.words[1..]);
    let nul = data
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| invalid("unterminated direct MSL"))?;
    if nul == 0 || data.len() - nul > 4 || data[nul..].iter().any(|&b| b != 0) {
        return Err(invalid("empty or incorrectly padded direct MSL"));
    }
    data.truncate(nul);
    String::from_utf8(data).map_err(invalid)
}

#[allow(dead_code)]
fn compile(
    tools: &MetalToolchain,
    emit: &mut impl FnMut(&str, &[u8]) -> io::Result<()>,
    request: &ProgramRequest,
    cache: &mut BTreeMap<String, String>,
) -> io::Result<Vec<Artifact>> {
    let stages = compile_program(request).map_err(invalid)?;
    if stages.len() != request.stages.len() {
        return Err(invalid("Vulkan compiler returned a partial stage group"));
    }
    stages
        .into_iter()
        .map(|stage| {
            let source = source(&stage)?;
            let msl_sha256 = digest(source.as_bytes());
            // Reuse identical translation units within this single resolved SDK
            // build. Keep the ABI and request approval local to each group.
            let metallib_sha256 = if let Some(id) = cache.get(&msl_sha256) {
                id.clone()
            } else {
                let data = tools.compile(&source).map_err(invalid)?;
                let id = digest(&data);
                emit(&id, &data)?;
                cache.insert(msl_sha256.clone(), id.clone());
                id
            };
            Ok(Artifact {
                info: stage.info,
                msl_sha256,
                metallib_sha256,
            })
        })
        .collect()
}

pub(super) fn check_inputs(capture: &Capture, target: MetalTarget) -> io::Result<()> {
    if crate::cache::source_compilation_disabled() {
        return Err(invalid("offline Vulkan build requires source compilation"));
    }
    let pending = capture.unlinked();
    if !pending.is_empty() {
        return Err(invalid(format!("unlinked Vulkan requests {pending:?}")));
    }
    let name = playback::target_name(target);
    if crate::native::parse_target(&name).map_err(invalid)? != target {
        return Err(invalid(
            "expected the standard explicit Metal 4.0 safe math profile",
        ));
    }
    Ok(())
}

pub(super) fn inventory(
    capture: &Capture,
    target: MetalTarget,
    mut emit: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<Inventory> {
    let tools = MetalToolchain::discover(target).map_err(invalid)?;
    let items: Vec<(&String, &Recipe)> = capture.requests.iter().collect();
    let compiled_stages: Vec<io::Result<(String, Vec<DirectStage>)>> = if items.len() >= 2 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(2, 8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<io::Result<(String, Vec<DirectStage>)>>>> =
            (0..items.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let (key, _) = items[i];
                    let res = capture.request(key).and_then(|request| {
                        let stages = compile_program(&request).map_err(invalid)?;
                        if stages.len() != request.stages.len() {
                            return Err(invalid("Vulkan compiler returned a partial stage group"));
                        }
                        Ok((key.clone(), stages))
                    });
                    *slots[i].lock().unwrap() = Some(res);
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
    } else {
        items
            .iter()
            .map(|(key, _)| {
                let request = capture.request(key)?;
                let stages = compile_program(&request).map_err(invalid)?;
                if stages.len() != request.stages.len() {
                    return Err(invalid("Vulkan compiler returned a partial stage group"));
                }
                Ok(((*key).clone(), stages))
            })
            .collect()
    };
    let mut decoded_groups = Vec::with_capacity(items.len());
    let mut unique_sources: BTreeMap<String, String> = BTreeMap::new();
    for res in compiled_stages {
        let (key, stages) = res?;
        let mut parsed = Vec::with_capacity(stages.len());
        for stage in stages {
            let src = source(&stage).map_err(|e| invalid(format!("Vulkan group {key}: {e}")))?;
            let msl_sha256 = digest(src.as_bytes());
            unique_sources.entry(msl_sha256.clone()).or_insert(src);
            parsed.push((stage.info, msl_sha256));
        }
        decoded_groups.push((key, parsed));
    }
    let unique_list: Vec<(String, String)> = unique_sources.into_iter().collect();
    let built_libs: Vec<io::Result<(String, String, Vec<u8>)>> = if unique_list.len() >= 2 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(2, 8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<io::Result<(String, String, Vec<u8>)>>>> =
            (0..unique_list.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= unique_list.len() {
                        break;
                    }
                    let (msl_sha, src) = &unique_list[i];
                    let res = tools.compile(src).map_err(invalid).map(|data| {
                        let id = digest(&data);
                        (msl_sha.clone(), id, data)
                    });
                    *slots[i].lock().unwrap() = Some(res);
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
    } else {
        unique_list
            .iter()
            .map(|(msl_sha, src)| {
                let data = tools.compile(src).map_err(invalid)?;
                let id = digest(&data);
                Ok((msl_sha.clone(), id, data))
            })
            .collect()
    };
    let mut cache = BTreeMap::new();
    for res in built_libs {
        let (msl_sha, id, data) = res?;
        emit(&id, &data)?;
        cache.insert(msl_sha, id);
    }
    let mut groups = BTreeMap::new();
    for (key, parsed) in decoded_groups {
        let recipe = &capture.requests[&key];
        let stages = parsed
            .into_iter()
            .map(|(info, msl_sha256)| Artifact {
                info,
                metallib_sha256: cache[&msl_sha256].clone(),
                msl_sha256,
            })
            .collect();
        groups.insert(
            key,
            Group {
                request: recipe.clone(),
                stages,
            },
        );
    }
    Ok(Inventory {
        schema: playback::SCHEMA.into(),
        compiler: env!("PORT_SHADER_BUILD").into(),
        target: playback::target_name(target),
        toolchain: tools.identity().into(),
        source_batches: capture.batches.clone(),
        groups,
    })
}

struct Staging {
    dir: PathBuf,
    published: bool,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// Rebuild every original group through the live translator and the checked
/// Apple offline toolchain. No input directory is modified. The destination
/// must be new. The returned store has passed offline verification only.
pub fn rebuild(capture: &Capture, output: &Path, target: MetalTarget) -> io::Result<Store> {
    check_inputs(capture, target)?;
    let output = std::path::absolute(output)?;
    crate::precompiled::ensure_outside_bundle(&capture.root, &output)?;
    crate::precompiled::ensure_unsealed_destination(&output)?;
    if output.try_exists()? || output.is_symlink() {
        return Err(invalid(format!(
            "output already exists: {}",
            output.display()
        )));
    }
    let parent = output
        .parent()
        .ok_or_else(|| invalid("missing output parent"))?;
    fs::create_dir_all(parent)?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = parent.join(format!(
        ".vulkan-build-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir)?;
    let mut staging = Staging {
        dir,
        published: false,
    };

    let inventory = inventory(capture, target, |id, data| {
        put(&staging.dir, &format!("{id}.metallib"), data)
    })?;
    let index = playback::Index {
        sha256: digest(&json(&inventory)?),
        inventory,
    };
    put(&staging.dir, INDEX, &json(&index)?)?;
    let verified = Store::open(&staging.dir)?;
    verified.require_target(target)?;
    verified.verify_capture(&Capture::open(&capture.root)?)?;
    if output.try_exists()? || output.is_symlink() {
        return Err(invalid(format!(
            "output already exists: {}",
            output.display()
        )));
    }
    fs::rename(&staging.dir, &output)?;
    staging.published = true;
    Store::open(&output)
}
