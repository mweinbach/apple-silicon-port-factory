// SPDX-License-Identifier: LGPL-2.1-or-later
//! MSI stores a run-from-source component as a two-digit Media.DiskId
//! followed by its path relative to the original media. See Wine 12.0-rc2
//! dlls/msi/action.c ACTION_ProcessComponents, copyright 2002-2005 Mike
//! McCormack and 2004-2005 Aric Stewart for CodeWeavers.
//! See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;

pub(super) struct Media<'a> {
    root: &'a str,
    sequence: HashMap<String, i32>,
    disks: BTreeMap<i32, (u8, bool)>,
}

impl<'a> Media<'a> {
    pub(super) fn load(inst: &MsiInstall, source: Option<&'a str>) -> Result<Self, u32> {
        let root = source.ok_or(ERROR_INSTALL_SOURCE_ABSENT)?;
        let db = inst.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut sequence = HashMap::new();
        for row in rows(&db, "File") {
            let id = row.required("File")?;
            let n = row
                .number("Sequence")
                .filter(|&n| n > 0)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            if sequence.insert(id.to_owned(), n).is_some() {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
        }
        let mut media = BTreeMap::new();
        for row in rows(&db, "Media") {
            // Source is reserved for patch media. It must not affect
            // an unrelated file on an ordinary installation disk.
            let patch = row.text("Source").is_some();
            let disk = row
                .number("DiskId")
                .filter(|n| (1..=99).contains(n))
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            let last = row
                .number("LastSequence")
                .filter(|&n| n >= 0)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            if media.insert(disk as u8, (last, patch)).is_some() {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
        }
        let mut disks = BTreeMap::new();
        let mut previous = 0;
        for (disk, (last, patch)) in media {
            if last < previous {
                return Err(ERROR_INSTALL_PACKAGE_INVALID);
            }
            disks.entry(last).or_insert((disk, patch));
            previous = last;
        }
        Ok(Self {
            root,
            sequence,
            disks,
        })
    }

    pub(super) fn component(
        &self,
        inst: &MsiInstall,
        c: &Component,
        drives: &Drives,
    ) -> Result<(String, String), u32> {
        if c.compressed || c.assembly || c.attrs & (4 | 0x20) != 0 {
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
        let guid = c
            .guid
            .as_ref()
            .filter(|s| is_valid_guid_braced(s))
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        let id = c.key.as_deref().ok_or(ERROR_BAD_CONFIGURATION)?;
        let dir = session::resolve(inst, &c.directory, true)?;
        let mut key = None;
        for file in &c.files {
            let seq = *self
                .sequence
                .get(&file.id)
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            let (_, &(disk, patch)) = self
                .disks
                .range(seq..)
                .next()
                .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
            if patch {
                return Err(ERROR_INSTALL_SOURCE_ABSENT);
            }
            let filename = file.media_name.as_deref().unwrap_or(&file.name);
            let full = format!("{dir}{filename}");
            let relative = full
                .strip_prefix(self.root)
                .ok_or(ERROR_BAD_CONFIGURATION)?;
            if full.contains('%') || !registration::filelist::valid_cache_path(&full) {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            verify(&full, file, drives)?;
            if file.id == id {
                let value = format!("{disk:02}\\{relative}");
                if value.encode_utf16().count() >= 260 {
                    return Err(ERROR_BAD_CONFIGURATION);
                }
                key = Some(value);
            }
        }
        Ok((guid.clone(), key.ok_or(ERROR_BAD_CONFIGURATION)?))
    }
}

fn verify(name: &str, file: &PackageFile, drives: &Drives) -> Result<(), u32> {
    let source = drives
        .existing(name)
        .and_then(|host| drive::open(name, &host))
        .ok_or(ERROR_INSTALL_SOURCE_ABSENT)?;
    let meta = source.metadata().map_err(|_| ERROR_INSTALL_SOURCE_ABSENT)?;
    if !meta.is_file() || meta.len() != file.size as u64 {
        return Err(ERROR_INSTALL_SOURCE_ABSENT);
    }
    if file.checksum
        && !crate::misc::imagehlp::file_checksums(&source)
            .is_some_and(|(expected, actual)| expected != 0 && expected == actual)
    {
        return Err(ERROR_INSTALL_SOURCE_ABSENT);
    }
    let matches = match &file.rule {
        files::Rule::Plain(Some(hash)) => {
            installer_file_hash(source).is_ok_and(|actual| &actual == hash)
        }
        files::Rule::Version(version, languages) => drive::version(&source).is_ok_and(|actual| {
            &actual.numbers == version
                && languages.iter().all(|lang| actual.languages.contains(lang))
        }),
        files::Rule::Plain(None) | files::Rule::Companion(_) => true,
    };
    if matches {
        Ok(())
    } else {
        Err(ERROR_INSTALL_SOURCE_ABSENT)
    }
}
