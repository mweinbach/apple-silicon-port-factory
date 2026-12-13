// SPDX-License-Identifier: LGPL-2.1-or-later
//! Patch source registration. MsiSourceListAddSourceEx may introduce a
//! source-only patch, and removing the last source retires that registration
//! only when no installed client remains. Never delete a cache or product.

use super::*;
use crate::advapi32::RegDeleteKeyW;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Owner {
    patch: String,
    sid: String,
    // Managed and unmanaged users share storage but not enumeration cursors.
    managed: bool,
}

impl Owner {
    pub(super) fn new(mode: Context, sid: &str, patch: &str) -> Self {
        Self {
            patch: patch.to_owned(),
            sid: sid.to_owned(),
            managed: matches!(mode, Context::Managed),
        }
    }
}

impl Location {
    pub(super) fn open_for_add(&self) -> ResultCode<Key> {
        match self.open(true) {
            Err(ERROR_UNKNOWN_PATCH) => {
                let mut key = null_mut();
                status(unsafe {
                    RegCreateKeyExW(
                        self.root as HANDLE,
                        to_wide_z(&format!(r"{}\SourceList", self.name)).as_ptr(),
                        0,
                        null_mut(),
                        0,
                        0x2001f,
                        null_mut(),
                        &mut key,
                        null_mut(),
                    )
                })?;
                Ok(Key(key))
            }
            opened => opened,
        }
    }

    pub(super) fn remove_unowned_patch(
        &self,
        root: &Key,
        flags: u32,
        source: Option<&str>,
    ) -> ResultCode<bool> {
        let Some(owner) = &self.patch else {
            return Ok(false);
        };
        let mut removing_last = false;
        let mut branches = Vec::new();
        for (kind, branch, slash) in [
            (NETWORK, "Net", '\\'),
            (URL, "URL", '/'),
            (MEDIA, "Media", '\\'),
        ] {
            let key = match Key::open_source(root.0, branch, true) {
                Ok(key) => key,
                Err(ERROR_FILE_NOT_FOUND) => continue,
                Err(e) => return Err(e),
            };
            let entries = key.numbered(kind)?;
            if !entries.is_empty() {
                if flags & !PATCH != kind {
                    return Ok(false);
                }
                if let Some(raw) = source {
                    let value = normalize(raw, slash)?;
                    if entries.len() != 1 || !entries.values().any(|v| same(v, &value, slash)) {
                        return Ok(false);
                    }
                }
                removing_last = true;
            }
            branches.push((kind, branch, key));
        }
        if !removing_last || patch::source_has_client(&owner.sid, &owner.patch)? {
            return Ok(false);
        }
        // Check the entire shape before changing any value. Refuse unknown
        // metadata and nested children, and never recursively delete a tree.
        let patch = Key::open_source(self.root as HANDLE, &self.name, true)?;
        check_key(&patch, &["SourceList"], &[], None)?;
        check_key(root, &["Net", "URL", "Media"], &["PackageName", LAST], None)?;
        for (kind, _, key) in &branches {
            let names: &[&str] = if *kind == MEDIA {
                &["DiskPrompt", "MediaPackage"]
            } else {
                &[]
            };
            check_key(key, &[], names, Some(*kind))?;
        }
        for (_, name, key) in branches {
            drop(key);
            status(unsafe { RegDeleteKeyW(root.0, to_wide_z(name).as_ptr()) })?;
        }
        status(unsafe { RegDeleteKeyW(patch.0, to_wide_z("SourceList").as_ptr()) })?;
        drop(patch);
        status(unsafe { RegDeleteKeyW(self.root as HANDLE, to_wide_z(&self.name).as_ptr()) })?;
        Ok(true)
    }
}

fn check_key(
    key: &Key,
    children: &[&str],
    properties: &[&str],
    numbered: Option<u32>,
) -> ResultCode<()> {
    for index in 0..=u32::MAX {
        let name = match key.name(index) {
            Ok(name) => name,
            Err(ERROR_NO_MORE_ITEMS) => break,
            Err(ERROR_MORE_DATA) => return Err(ERROR_BAD_CONFIGURATION),
            Err(error) => return Err(error),
        };
        if !properties.iter().any(|&s| s.eq_ignore_ascii_case(&name))
            && numbered.and_then(|kind| entry_id(kind, &name)).is_none()
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        // A familiar name cannot make an unexpected binary value safe to remove.
        key.text(&name)?.ok_or(ERROR_BAD_CONFIGURATION)?;
    }
    for index in 0..=u32::MAX {
        let mut name = [0u16; 32];
        let mut n = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut n,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match rc {
            ERROR_NO_MORE_ITEMS => break,
            ERROR_MORE_DATA => return Err(ERROR_BAD_CONFIGURATION),
            ERROR_SUCCESS => (),
            error => return Err(error),
        }
        let name = String::from_utf16_lossy(&name[..n as usize]);
        if !children.iter().any(|&s| s.eq_ignore_ascii_case(&name)) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::Fixture;
    use super::*;
    use std::ptr::null;

    const PATCH_ID: &str = "{0ED794C5-4755-41D8-B7CB-AF253EC5E4A1}";
    const PRODUCT: &str = "{03FDF7B5-0147-4423-AA5B-2DF8091BEA56}";

    #[test]
    fn patch_sources_reindex_current_and_retire_only_the_source_only_registration() {
        let code = packed(PATCH_ID).unwrap();
        let root = format!(r"{INSTALLER}\Patches\{code}");
        let list = format!(r"{root}\SourceList");
        let patch = format!("{PATCH_ID}\0");
        let wide = to_wide_z(PATCH_ID);
        let (a, w) = (patch.as_ptr(), wide.as_ptr());
        let net = PATCH | NETWORK;
        let url = PATCH | URL;
        let first = b"D:\\First\0".as_ptr();
        let second = to_wide_z(r"D:\Second");
        let marker = || Key::open(HKLM, &list).unwrap().text(LAST).unwrap();
        unsafe {
            let other = Fixture::with_value(
                Context::Machine.key("", "Products", &code).1,
                "ProductName",
                "separate",
            );
            assert_eq!(
                MsiSourceListAddSourceExA(a, null(), 4, net, null(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert!(Key::open(HKLM, &root).is_none());
            assert_eq!(
                MsiSourceListForceResolutionExA(a, null(), 4, PATCH),
                ERROR_UNKNOWN_PATCH
            );
            assert_eq!(
                MsiSourceListAddSourceExA(a, null(), 4, net, first, 0),
                ERROR_SUCCESS
            );
            assert!(Key::open(HKLM, &list).is_some());
            assert_eq!(
                MsiSourceListSetInfoW(
                    w,
                    null(),
                    4,
                    PATCH,
                    to_wide_z("PackageName").as_ptr(),
                    to_wide_z("fix.msp").as_ptr()
                ),
                ERROR_SUCCESS
            );
            let mut n = 20;
            let mut text = [0u8; 20];
            assert_eq!(
                MsiSourceListGetInfoA(
                    a,
                    null(),
                    4,
                    PATCH,
                    b"PackageName\0".as_ptr(),
                    text.as_mut_ptr(),
                    &mut n
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(text.as_ptr(), 20), "fix.msp");
            assert_eq!(
                MsiSourceListSetInfoA(a, null(), 4, net, b"LastUsedSource\0".as_ptr(), first),
                ERROR_SUCCESS
            );
            assert_eq!(marker().as_deref(), Some(r"n;1;D:\First"));
            assert_eq!(
                MsiSourceListAddSourceExW(w, null(), 4, net, second.as_ptr(), 1),
                ERROR_SUCCESS
            );
            assert_eq!(marker().as_deref(), Some(r"n;2;D:\First"));
            assert_eq!(
                MsiSourceListClearSourceW(w, null(), 4, net, second.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(marker().as_deref(), Some(r"n;1;D:\First"));
            assert_eq!(
                MsiSourceListAddSourceExA(
                    a,
                    null(),
                    4,
                    url,
                    b"https://example.invalid/patch\0".as_ptr(),
                    0
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListAddMediaDiskW(
                    w,
                    null(),
                    4,
                    PATCH,
                    u32::MAX,
                    to_wide_z("DATA").as_ptr(),
                    null()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListClearSourceA(a, null(), 4, net, first),
                ERROR_SUCCESS
            );
            assert_eq!(marker(), None);
            assert_eq!(MsiSourceListClearAllExW(w, null(), 4, url), ERROR_SUCCESS);
            assert!(Key::open(HKLM, &list).is_some());
            assert_eq!(
                MsiSourceListClearAllExA(a, null(), 4, PATCH | MEDIA),
                ERROR_SUCCESS
            );
            assert!(Key::open(HKLM, &root).is_none());
            assert_eq!(
                MsiSourceListForceResolutionExW(w, null(), 4, PATCH),
                ERROR_UNKNOWN_PATCH
            );
            assert_eq!(
                other.key.text("ProductName").unwrap().as_deref(),
                Some("separate")
            );
        }
    }

    #[test]
    fn last_source_keeps_an_applied_patch_and_refuses_unrecognized_registration_data() {
        let code = packed(PATCH_ID).unwrap();
        let root = format!(r"{INSTALLER}\Patches\{code}");
        let list = format!(r"{root}\SourceList");
        let patch = to_wide_z(PATCH_ID);
        let w = patch.as_ptr();
        let net = PATCH | NETWORK;
        let first = to_wide_z(r"D:\First");
        unsafe {
            let _root = Fixture::new(HKLM, root.clone());
            let list_key = Fixture::with_value(list.clone(), "PackageName", "keep.msp");
            let network = Fixture::new(HKLM, format!(r"{list}\Net"));
            let _product = Fixture::machine_product(PRODUCT, r"C:\Cache\package.msi");
            let cached = Fixture::machine_patch(PRODUCT, PATCH_ID, r"C:\Cache\keep.msp");
            assert_eq!(
                MsiSourceListAddSourceExW(w, null(), 4, net, first.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert_eq!(
                MsiSourceListClearSourceW(w, null(), 4, net, first.as_ptr()),
                ERROR_SUCCESS
            );
            assert!(Key::open(HKLM, &root).is_some());
            assert_eq!(
                list_key.key.text("PackageName").unwrap().as_deref(),
                Some("keep.msp")
            );
            assert_eq!(network.key.text("1"), Ok(None));
            assert_eq!(
                patch::applied_for(PRODUCT, None, 4),
                Ok(vec![(PATCH_ID.into(), r"C:\Cache\keep.msp".into())])
            );
            drop(cached);
            assert_eq!(
                MsiSourceListAddSourceExW(w, null(), 4, net, first.as_ptr(), 0),
                ERROR_SUCCESS
            );
            for name in ["0", "01", "extra"] {
                network.set(name, 1, "keep");
                assert_eq!(
                    MsiSourceListClearAllExW(w, null(), 4, net),
                    ERROR_BAD_CONFIGURATION
                );
                assert_eq!(
                    network.key.text("1").unwrap().as_deref(),
                    Some("D:\\First\\")
                );
                assert_eq!(network.key.text(name).unwrap().as_deref(), Some("keep"));
                network.key.remove(name).unwrap();
            }
        }
    }

    #[test]
    fn user_patch_registration_is_separate_from_machine_and_uses_real_user_sid() {
        let code = packed(PATCH_ID).unwrap();
        let sid = user_sid().unwrap();
        let user_root = Context::User.key(&sid, "Patches", &code).1;
        let user = to_wide_z(&sid);
        let patch = to_wide_z(PATCH_ID);
        let url = to_wide_z("https://example.invalid/update");
        let flags = PATCH | URL;
        unsafe {
            assert!(Key::open(HKCU, &user_root).is_none());
            assert_eq!(
                MsiSourceListAddSourceExW(patch.as_ptr(), user.as_ptr(), 2, flags, url.as_ptr(), 0),
                ERROR_SUCCESS
            );
            assert!(Key::open(HKCU, &user_root).is_some());
            let mut len = 0;
            assert_eq!(
                MsiSourceListEnumSourcesW(
                    patch.as_ptr(),
                    null(),
                    4,
                    flags,
                    0,
                    null_mut(),
                    &mut len
                ),
                ERROR_UNKNOWN_PATCH
            );
            assert_eq!(
                MsiSourceListEnumSourcesW(
                    patch.as_ptr(),
                    user.as_ptr(),
                    2,
                    flags,
                    0,
                    null_mut(),
                    &mut len
                ),
                ERROR_SUCCESS
            );
            assert_eq!(len as usize, url.len());
            assert_eq!(
                MsiSourceListClearSourceW(patch.as_ptr(), user.as_ptr(), 2, flags, url.as_ptr()),
                ERROR_SUCCESS
            );
            assert!(Key::open(HKCU, &user_root).is_none());
        }
    }
}
