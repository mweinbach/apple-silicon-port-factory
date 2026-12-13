//! Use the same validated private transform engine for advertisement,
//! maintenance and patch sequencing. Standalone transforms are cached in
//! Installer-owned immutable memory with the advertised product and SID.
//! Embedded transforms are always resolved from the original MSI image.
//! See Microsoft Learn, TRANSFORMS property and Secured Transforms.

use super::*;
use crate::misc::bcrypt::Digest;
use product::Scope;

const FAILURE: u32 = 1624; // ERROR_INSTALL_TRANSFORM_FAILURE
const MAX_BYTES: usize = 512 << 20;

pub(super) type Store = Arc<BTreeMap<Instance, Arc<Cached>>>;

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) names: String,
    hashes: Vec<Vec<u8>>,
}

pub(super) struct Cached {
    base: Vec<u8>,
    identity: Identity,
    // Index in the complete transform list, including embedded entries.
    external: BTreeMap<usize, Arc<[u8]>>,
}

pub(super) fn registered(scope: &Scope, code: &str) -> Result<String, u32> {
    scope
        .product(code)
        .ok_or(ERROR_UNKNOWN_PRODUCT)?
        .text("Transforms")
        .map(Option::unwrap_or_default)
}

fn source_for(name: &str, root: Option<&str>, absolute: bool) -> Result<String, u32> {
    if absolute && filelist::valid_cache_path(name) && !name.contains('%') {
        return Ok(name.to_owned());
    }
    if !absolute && interchange::valid_leaf(name) && !name.contains('%') {
        let dir = root.filter(|dir| !dir.contains('%')).ok_or(FAILURE)?;
        return Ok(format!("{}\\{name}", dir.trim_end_matches(['\\', '/'])));
    }
    Err(FAILURE)
}

impl Cached {
    fn capture(
        db: &mut MsiDatabase,
        bytes: &[u8],
        spec: &str,
        root: Option<&str>,
        budget: &mut usize,
        cached: Option<&Cached>,
    ) -> Result<Self, u32> {
        let base = Digest::Sha256.hash(bytes);
        if cached.is_some_and(|old| old.base != base || old.identity.names != spec) {
            return Err(FAILURE);
        }
        let (list, mut absolute) = match spec.as_bytes().first() {
            Some(b'@') => (&spec[1..], Some(false)),
            Some(b'|') => (&spec[1..], Some(true)),
            _ => (spec, None),
        };
        let mut captured = Self {
            base,
            identity: Identity {
                names: spec.into(),
                hashes: Vec::new(),
            },
            external: BTreeMap::new(),
        };
        // TRANSFORMS requires all external entries to use the same form.
        // There is no secure-cache path supplied by or returned to callers.
        for (index, entry) in list.split(';').enumerate() {
            if index >= 256 {
                return Err(FAILURE);
            }
            let image: Arc<[u8]> = if let Some(name) = entry.strip_prefix(':') {
                let image = filelist::stored_transform(bytes, name, compound::DATABASE)
                    .map_err(|_| FAILURE)?;
                *budget = budget.checked_sub(image.len()).ok_or(ERROR_OUTOFMEMORY)?;
                image.into()
            } else {
                let image = if let Some(old) = cached {
                    let data = old.external.get(&index).ok_or(FAILURE)?;
                    *budget = budget.checked_sub(data.len()).ok_or(ERROR_OUTOFMEMORY)?;
                    data.clone()
                } else {
                    let full = *absolute.get_or_insert_with(|| filelist::valid_cache_path(entry));
                    let path = source_for(entry, root, full)?;
                    Arc::<[u8]>::from(filelist::package_bytes(&path, budget, FAILURE)?)
                };
                captured.external.insert(index, image.clone());
                image
            };
            let hash = Digest::Sha256.hash(&image);
            if cached.is_some_and(|old| old.identity.hashes.get(index) != Some(&hash)) {
                return Err(FAILURE);
            }
            captured.identity.hashes.push(hash);
            let read_only = db.read_only;
            db.read_only = false;
            let result = interchange::apply_embedded(db, &image, 0);
            db.read_only = read_only;
            result.map_err(|_| FAILURE)?;
        }
        Ok(captured)
    }
}

pub(super) fn advertise(
    db: &mut MsiDatabase,
    bytes: &[u8],
    spec: &str,
    root: &str,
    budget: &mut usize,
) -> Result<Option<Arc<Cached>>, u32> {
    if spec.is_empty() {
        return Ok(None);
    }
    let saved = Cached::capture(db, bytes, spec, Some(root), budget, None)?;
    Ok((!saved.external.is_empty()).then(|| Arc::new(saved)))
}

pub(super) fn update(
    before: &Store,
    key: Instance,
    transforms: Option<Arc<Cached>>,
) -> Result<Store, u32> {
    let Some(transforms) = transforms else {
        if before.contains_key(&key) {
            return Err(FAILURE);
        }
        return Ok(before.clone());
    };
    if let Some(previous) = before.get(&key) {
        if transforms.base != previous.base || transforms.identity != previous.identity {
            return Err(FAILURE);
        }
        return Ok(before.clone());
    }
    let mut available = MAX_BYTES;
    for cache in before.values().chain(std::iter::once(&transforms)) {
        for item in cache.external.values() {
            available = available.checked_sub(item.len()).ok_or(ERROR_OUTOFMEMORY)?;
        }
    }
    let mut after = before.clone();
    Arc::make_mut(&mut after).insert(key, transforms);
    Ok(after)
}

pub(super) fn installed(
    scope: &Scope,
    code: &str,
    db: &mut MsiDatabase,
    bytes: &[u8],
    budget: &mut usize,
    cached: Option<&Cached>,
) -> Result<Identity, u32> {
    let list = registered(scope, code)?;
    if list.is_empty() {
        return if cached.is_some() {
            Err(FAILURE)
        } else {
            Ok(Identity::default())
        };
    }
    let root = state::install_source(&scope.sid, code).ok().flatten();
    Ok(Cached::capture(db, bytes, &list, root.as_deref(), budget, cached)?.identity)
}
