// SPDX-License-Identifier: LGPL-2.1-or-later
//! MSP metadata, sequence and primary/companion transform execution.
//! Patch descriptions follow Wine 12.0-rc2 dlls/msi/{patch.c,tests/patch.c},
//! copyright 2004-2005 Aric Stewart and 2010-2011 Hans Leidekker for
//! CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use crate::misc::bcrypt::Digest;

#[derive(Clone)]
pub(super) struct Package {
    pub(super) id: String,
    pub(super) products: Vec<String>,
    pub(super) path: String,
    pub(super) bytes: Arc<[u8]>,
    pub(super) hash: Vec<u8>,
    pub(super) removable: bool,
    pub(super) display: Option<String>,
    pub(super) url: Option<String>,
}

pub(super) fn digest(bytes: &[u8]) -> Vec<u8> {
    Digest::Sha256.hash(bytes)
}

impl Package {
    pub(super) fn load(name: &str, budget: &mut usize) -> Result<Self, u32> {
        let bytes = filelist::package_bytes(name, budget, ERROR_PATCH_PACKAGE_OPEN_FAILED)?;
        let (id, products) = interchange::patch_identity(&bytes)?;
        let mut metadata = BTreeMap::new();
        if compound::Storage::open(&bytes).is_some_and(|s| s.has_stream("_Tables", true)) {
            let db = compound::patch_database(&bytes).ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
            for row in feature::rows(&db, "MsiPatchMetadata") {
                if row.text("Company").is_some() {
                    continue;
                }
                let key = row.text("Property").ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
                let value = row.text("Value").ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
                if metadata
                    .insert(key.to_string(), value.to_string())
                    .is_some()
                {
                    return Err(ERROR_PATCH_PACKAGE_INVALID);
                }
            }
        }
        let removable = match metadata.get("AllowRemoval").map(String::as_str) {
            Some("1") => true,
            None | Some("0") => false,
            _ => return Err(ERROR_PATCH_PACKAGE_INVALID),
        };
        let hash = digest(&bytes);
        Ok(Self {
            id,
            products,
            path: name.to_owned(),
            hash,
            bytes: bytes.into(),
            removable,
            display: metadata.remove("DisplayName"),
            url: metadata.remove("MoreInfoURL"),
        })
    }
}

fn edit(db: &mut MsiDatabase, image: &[u8]) -> Result<(), u32> {
    // PID_CHARCOUNT's low word describes suppressed transform errors.
    // The package must not request a preview in place of an actual edit.
    const VIEW: i32 = 0x100;
    let flags = match filelist::summary(image)?.get(&16) {
        Some(SummaryProp::Int(n)) if n & 0xffc0 == 0 => n & 0x3f,
        None => 0,
        _ => return Err(ERROR_PATCH_PACKAGE_INVALID),
    };
    interchange::apply_embedded(db, image, flags | VIEW)
        .map_err(|_| ERROR_PATCH_PACKAGE_INVALID)?;
    let view = db
        .tables
        .remove("_TransformView")
        .ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
    // Only property-value changes which can be reflected in both the
    // package session and the product registration are executable here.
    // Reject added/deleted tables, columns, files and unsupported actions.
    for row in view.rows {
        let [FieldVal::Str(table), FieldVal::Str(column), FieldVal::Str(key), _, _] =
            row.as_slice()
        else {
            return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
        };
        if table != "Property"
            || !matches!(column.as_str(), "INSERT" | "Value" | "DELETE")
            || !matches!(
                key.as_str(),
                "ProductVersion"
                    | "PATCHNEWPACKAGECODE"
                    | "PATCHNEWSUMMARYCOMMENTS"
                    | "PATCHNEWSUMMARYSUBJECT"
            )
        {
            return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
        }
    }
    interchange::apply_embedded(db, image, flags).map_err(|_| ERROR_PATCH_PACKAGE_INVALID)
}

pub(super) fn project(
    db: &mut MsiDatabase,
    packages: &[Package],
    retained: usize,
    removing: bool,
) -> Result<Vec<(usize, String)>, u32> {
    if packages.len() > MAX_PATCHES {
        return Err(ERROR_OUTOFMEMORY);
    }
    if db.find_table_key("_TransformView").is_some() {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    let inputs = packages
        .iter()
        .map(|p| p.bytes.as_ref())
        .collect::<Vec<_>>();
    let order = interchange::patch_plan(db, &inputs)?;
    // Keep the exact already-applied prefix. Supersedence and unapplying
    // dependencies require rollback information beyond this implementation.
    if order.len() < retained
        || order
            .iter()
            .take(retained)
            .enumerate()
            .any(|(pos, (id, _))| *id != pos)
    {
        return Err(ERROR_PATCH_NO_SEQUENCE);
    }
    if removing && order.len() != packages.len() {
        return Err(ERROR_PATCH_NO_SEQUENCE);
    }
    if order.is_empty() {
        return Ok(order);
    }
    db.read_only = false;
    for (i, name) in &order {
        let package = packages.get(*i).ok_or(ERROR_PATCH_NO_SEQUENCE)?;
        filelist::verify_pair(&package.bytes, name, Some(&package.id))?;
        for storage in [name.to_string(), format!("#{name}")] {
            let mst = filelist::embedded_transform(&package.bytes, &storage)?;
            edit(db, &mst)?;
        }
        let version = db
            .get_property("ProductVersion")
            .ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
        interchange::validation::version(&version).ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
    }
    db.read_only = true;
    Ok(order)
}
