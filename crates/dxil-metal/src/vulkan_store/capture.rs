//! Write each request before live translation. Only a successful whole
//! Vulkan batch earns a link record. A crash can leave unlinked inputs for
//! diagnosis, but the builder refuses to publish them.

use super::*;

const REQUEST: &str = "request-v1.json";
const BATCH: &str = "linked-v1.json";

fn module(root: &Path, id: &str) -> io::Result<Vec<u32>> {
    let data = read_blob(root, id, "spv")?;
    if !data.len().is_multiple_of(4)
        || data.len() < 20
        || data.len() > 64 * 1024 * 1024
        || !data.starts_with(&0x0723_0203u32.to_le_bytes())
    {
        return Err(invalid(format!("invalid original SPIR-V framing {id}")));
    }
    Ok(data
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}

fn writable(root: &Path) -> io::Result<()> {
    if crate::cache::source_compilation_disabled() {
        return Err(invalid(
            "Vulkan capture disabled in read-only shader execution",
        ));
    }
    crate::precompiled::ensure_unsealed_destination(root)?;
    fs::create_dir_all(root)?;
    if !fs::symlink_metadata(root)?.is_dir() || root.join(INDEX).try_exists()? {
        return Err(invalid("Vulkan capture needs its own writable directory"));
    }
    Ok(())
}

/// Preserve private inputs while all guest data is available. Identical
/// requests and shared modules coalesce across threads and runs.
pub fn record_request(root: &Path, request: &ProgramRequest) -> io::Result<String> {
    writable(root)?;
    let recipe = map_modules(request, |words| {
        let data = bytes(words);
        let id = digest(&data);
        put(root, &format!("{id}.spv"), &data)?;
        Ok(id)
    })?;
    let data = json(&recipe)?;
    let id = digest(&data);
    check_recipe(&id, &recipe)?;
    put(root, &format!("{id}.{REQUEST}"), &data)?;
    Ok(id)
}

/// Call only after a successful original driver batch using direct source
/// with a non-null pipeline in every position. Commit the entire ordered list
/// with one rename. Individual stage files cannot establish this evidence.
pub fn record_linked(root: &Path, requests: &[&ProgramRequest]) -> io::Result<()> {
    writable(root)?;
    let keys = batch_keys(requests)?;
    for key in &keys {
        read_blob(root, key, REQUEST)?;
    }
    let data = json(&keys)?;
    put(root, &format!("{}.{BATCH}", digest(&data)), &data)
}

#[derive(Debug)]
pub struct Capture {
    pub(super) root: PathBuf,
    pub(super) requests: BTreeMap<String, Recipe>,
    pub(super) batches: BTreeSet<Vec<String>>,
}

impl Capture {
    /// Read a stopped capture, rejecting damaged, missing and extraneous
    /// files. Inspect unlinked requests separately before rebuilding.
    pub fn open(root: &Path) -> io::Result<Self> {
        let files = names(root)?;
        let mut requests = BTreeMap::new();
        let mut batches = BTreeSet::new();
        let mut modules = BTreeSet::new();
        for name in &files {
            let (id, kind) = name
                .split_once('.')
                .ok_or_else(|| invalid(format!("unexpected capture file {name}")))?;
            match kind {
                REQUEST => {
                    let recipe: Recipe = parse(&read_blob(root, id, REQUEST)?)?;
                    check_recipe(id, &recipe)?;
                    for stage in &recipe.stages {
                        modules.insert(stage.words.clone());
                    }
                    requests.insert(id.to_owned(), recipe);
                }
                BATCH => {
                    batches.insert(parse::<Vec<String>>(&read_blob(root, id, BATCH)?)?);
                }
                "spv" => {}
                _ => return Err(invalid(format!("unexpected capture file {name}"))),
            }
        }
        if requests.is_empty() {
            return Err(invalid("empty Vulkan capture"));
        }
        linked_keys(&requests, &batches)?;
        for id in &modules {
            module(root, id)?;
        }
        if files.len() != modules.len() + requests.len() + batches.len() {
            return Err(invalid("orphan file in Vulkan capture"));
        }
        Ok(Self {
            root: root.canonicalize()?,
            requests,
            batches,
        })
    }

    pub fn requests(&self) -> &BTreeMap<String, Recipe> {
        &self.requests
    }

    /// Each distinct ordered batch whose direct source pipelines all linked.
    pub fn batches(&self) -> &BTreeSet<Vec<String>> {
        &self.batches
    }

    pub fn unlinked(&self) -> Vec<&str> {
        let linked: BTreeSet<_> = self.batches.iter().flatten().collect();
        self.requests
            .keys()
            .filter(|key| !linked.contains(key))
            .map(String::as_str)
            .collect()
    }

    /// Restore the exact original program for another target or compiler.
    pub fn request(&self, key: &str) -> io::Result<ProgramRequest> {
        let recipe = self
            .requests
            .get(key)
            .ok_or_else(|| invalid(format!("missing captured Vulkan request {key}")))?;
        map_modules(recipe, |id| module(&self.root, id))
    }
}
