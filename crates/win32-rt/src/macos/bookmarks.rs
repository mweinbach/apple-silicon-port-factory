//! Native macOS security-scoped bookmarks, `NSOpenPanel` folder selection,
//! and native `NSAlert` dialogs (zero `osascript` / AppleEvents).
//!
//! When a packaged `.app` references an external game directory outside the
//! bundle, macOS TCC/Powerbox grants scoped access via an explicit user-chosen
//! `NSOpenPanel` selection persisted as a security-scoped `NSURL` bookmark
//! (`NSURLBookmarkCreationWithSecurityScope` / `NSURLBookmarkResolutionWithSecurityScope`)
//! rather than requesting Full Disk Access or broad folder grants.
//!
//! Persisted bookmarks are stored inside `<translator_root>/Bookmarks/` so the
//! runtime's touched host paths stay strictly bounded to the bundle itself,
//! `~/Translator`, `~/Library/Caches`, and `~/Library/Logs`.

use std::fs;
use std::path::{Path, PathBuf};

/// RAII guard holding an active `NSURL::startAccessingSecurityScopedResource`
/// lease. Balances the start call with `stopAccessingSecurityScopedResource` on
/// drop so kernel security-scope resources are never leaked.
pub struct SecurityScopedAccess {
    #[cfg(target_os = "macos")]
    url: Option<objc2::rc::Retained<objc2_foundation::NSURL>>,
    #[cfg(target_os = "macos")]
    active: bool,
    path: PathBuf,
}

#[cfg(target_os = "macos")]
// SAFETY: `NSURL` is an immutable, `NS_SWIFT_SENDABLE` Foundation value type
// and `stopAccessingSecurityScopedResource` is safe to call from any thread
// once balanced with `startAccessingSecurityScopedResource`.
unsafe impl Send for SecurityScopedAccess {}

impl SecurityScopedAccess {
    /// Path covered by this active security-scoped resource lease.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SecurityScopedAccess {
    fn drop(&mut self) {
        #[cfg(target_os = "macos")]
        if self.active {
            if let Some(ref url) = self.url {
                unsafe {
                    url.stopAccessingSecurityScopedResource();
                }
            }
            self.active = false;
        }
    }
}

/// Sanitize a bookmark key into a safe single filename component (`[A-Za-z0-9._-]`).
pub fn sanitize_bookmark_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', '_']);
    if trimmed.is_empty() {
        "default-game".to_string()
    } else {
        let safe = trimmed.replace("..", "_");
        let safe = safe.trim_matches(['.', '_']);
        if safe.is_empty() {
            "default-game".to_string()
        } else {
            safe.chars().take(96).collect()
        }
    }
}

/// Return the bookmark file path `<translator_root>/Bookmarks/<sanitized_key>.bookmark`.
pub fn bookmark_file_path(translator_root: &Path, key: &str) -> PathBuf {
    translator_root
        .join("Bookmarks")
        .join(format!("{}.bookmark", sanitize_bookmark_key(key)))
}

/// If `path` sits inside a macOS `.app` bundle (i.e. has an ancestor ending in
/// `.app` with a `Contents` directory or `Contents/MacOS` layout), return the
/// `.app` bundle root path.
pub fn enclosing_app_bundle(path: &Path) -> Option<PathBuf> {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    for anc in resolved.ancestors() {
        let is_app = anc
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("app"));
        if is_app && anc.join("Contents").is_dir() {
            return Some(anc.to_path_buf());
        }
    }
    None
}

/// True when `target` resolves inside the same enclosing `.app` bundle as `exe_path`.
pub fn is_path_inside_enclosing_app_bundle(exe_path: &Path, target: &Path) -> bool {
    let Some(app_root) = enclosing_app_bundle(exe_path) else {
        return false;
    };
    let canon_target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    canon_target.starts_with(&app_root)
}

/// Create macOS security-scoped bookmark bytes for `dir` (`NSURLBookmarkCreationWithSecurityScope`,
/// plus `NSURLBookmarkCreationSecurityScopeAllowOnlyReadAccess` when `read_only` is `true`).
#[cfg(target_os = "macos")]
pub fn create_security_scoped_bookmark(dir: &Path, read_only: bool) -> Result<Vec<u8>, String> {
    use objc2::rc::{autoreleasepool, Retained};
    use objc2_foundation::{
        NSData, NSError, NSString, NSURL, NSURLBookmarkCreationOptions,
    };

    let canon = fs::canonicalize(dir).map_err(|e| format!("canonicalize {}: {e}", dir.display()))?;
    if !canon.is_dir() {
        return Err(format!("not a directory: {}", canon.display()));
    }
    let path_str = canon
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 path: {}", canon.display()))?;

    autoreleasepool(|_| {
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath_isDirectory(&ns_path, true);
        let mut opts = NSURLBookmarkCreationOptions::WithSecurityScope;
        if read_only {
            opts |= NSURLBookmarkCreationOptions::SecurityScopeAllowOnlyReadAccess;
        }
        let data: Result<Retained<NSData>, Retained<NSError>> =
            url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                opts,
                None,
                None,
            );
        match data {
            Ok(d) => Ok(d.to_vec()),
            Err(err) => Err(format!(
                "bookmarkDataWithOptions failed for {}: {}",
                canon.display(),
                err.localizedDescription()
            )),
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub fn create_security_scoped_bookmark(_dir: &Path, _read_only: bool) -> Result<Vec<u8>, String> {
    Err("security-scoped bookmarks are only supported on macOS".to_string())
}

/// Resolve persisted security-scoped bookmark bytes and start accessing the
/// target resource. Returns `(resolved_path, active_guard, is_stale)`.
#[cfg(target_os = "macos")]
pub fn resolve_security_scoped_bookmark(
    data: &[u8],
) -> Result<(PathBuf, SecurityScopedAccess, bool), String> {
    use objc2::rc::{autoreleasepool, Retained};
    use objc2::runtime::Bool;
    use objc2_foundation::{
        NSData, NSError, NSURL, NSURLBookmarkResolutionOptions,
    };

    if data.is_empty() {
        return Err("empty security-scoped bookmark data".to_string());
    }

    autoreleasepool(|_| {
        let ns_data = NSData::with_bytes(data);
        let mut stale = Bool::NO;
        let resolved: Result<Retained<NSURL>, Retained<NSError>> = unsafe {
            NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
                &ns_data,
                NSURLBookmarkResolutionOptions::WithSecurityScope,
                None,
                &mut stale,
            )
        };
        let url = resolved.map_err(|err| {
            format!(
                "URLByResolvingBookmarkData failed: {}",
                err.localizedDescription()
            )
        })?;
        let Some(ns_path) = url.path() else {
            return Err("resolved bookmark URL has no filesystem path".to_string());
        };
        let path = PathBuf::from(ns_path.to_string());
        let started = unsafe { url.startAccessingSecurityScopedResource() };
        let guard = SecurityScopedAccess {
            url: Some(url),
            active: started,
            path: path.clone(),
        };
        Ok((path, guard, stale.as_bool()))
    })
}

#[cfg(not(target_os = "macos"))]
pub fn resolve_security_scoped_bookmark(
    _data: &[u8],
) -> Result<(PathBuf, SecurityScopedAccess, bool), String> {
    Err("security-scoped bookmarks are only supported on macOS".to_string())
}

/// Atomically persist a security-scoped bookmark for `dir` under
/// `<translator_root>/Bookmarks/<sanitized_key>.bookmark`.
pub fn save_persisted_bookmark(
    translator_root: &Path,
    key: &str,
    dir: &Path,
    read_only: bool,
) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let bytes = create_security_scoped_bookmark(dir, read_only)?;
    let dst = bookmark_file_path(translator_root, key);
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("creating bookmark dir {}: {e}", parent.display()))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dst.with_extension(format!("bookmark.tmp.{}.{seq}", std::process::id()));
    fs::write(&tmp, &bytes).map_err(|e| format!("writing temp bookmark {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("committing bookmark {}: {e}", dst.display())
    })?;
    Ok(dst)
}

/// Load and activate a persisted security-scoped bookmark from
/// `<translator_root>/Bookmarks/<sanitized_key>.bookmark`. If macOS marks the
/// bookmark stale, refreshes and atomically re-persists it.
pub fn load_persisted_bookmark(
    translator_root: &Path,
    key: &str,
    read_only: bool,
) -> Option<(PathBuf, SecurityScopedAccess)> {
    const MAX_BOOKMARK_BYTES: u64 = 256 * 1024;
    let file = bookmark_file_path(translator_root, key);
    let meta = fs::symlink_metadata(&file).ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_BOOKMARK_BYTES {
        return None;
    }
    let data = fs::read(&file).ok()?;
    let (path, guard, is_stale) = match resolve_security_scoped_bookmark(&data) {
        Ok(res) => res,
        Err(e) => {
            log::warn!(
                "bookmarks: ignoring unreadable/invalid bookmark {}: {e}",
                file.display()
            );
            return None;
        }
    };
    if is_stale {
        if let Err(e) = save_persisted_bookmark(translator_root, key, &path, read_only) {
            log::warn!(
                "bookmarks: failed to refresh stale bookmark {}: {e}",
                file.display()
            );
        }
    }
    Some((path, guard))
}

/// Present a native macOS `NSOpenPanel` folder picker so the user can
/// explicitly grant scoped access to an external game directory without Full
/// Disk Access or broad TCC prompts.
#[cfg(target_os = "macos")]
pub fn choose_directory_with_open_panel(
    title: &str,
    message: &str,
    prompt: &str,
    initial_dir: Option<&Path>,
) -> Option<PathBuf> {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSModalResponseOK, NSOpenPanel,
    };
    use objc2_foundation::{MainThreadMarker, NSString, NSURL};

    let title_owned = title.to_string();
    let msg_owned = message.to_string();
    let prompt_owned = prompt.to_string();
    let init_owned = initial_dir.map(Path::to_path_buf);

    let run_panel = move |mtm: MainThreadMarker| -> Option<PathBuf> {
        autoreleasepool(|_| {
            let app = NSApplication::sharedApplication(mtm);
            let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            let panel = NSOpenPanel::openPanel(mtm);
            panel.setTitle(Some(&NSString::from_str(&title_owned)));
            panel.setMessage(Some(&NSString::from_str(&msg_owned)));
            panel.setPrompt(Some(&NSString::from_str(&prompt_owned)));
            panel.setCanChooseFiles(false);
            panel.setCanChooseDirectories(true);
            panel.setAllowsMultipleSelection(false);
            panel.setCanCreateDirectories(false);
            panel.setResolvesAliases(true);

            if let Some(ref init) = init_owned {
                if init.is_dir() {
                    if let Some(s) = init.to_str() {
                        let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(s), true);
                        panel.setDirectoryURL(Some(&url));
                    }
                }
            }

            if panel.runModal() == NSModalResponseOK {
                panel
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
            } else {
                None
            }
        })
    };

    if let Some(mtm) = MainThreadMarker::new() {
        run_panel(mtm)
    } else if super::active() {
        super::run_sync(move || {
            MainThreadMarker::new().and_then(run_panel)
        })
        .flatten()
    } else {
        log::warn!("bookmarks: cannot show NSOpenPanel off the main thread before AppKit init");
        None
    }
}

#[cfg(not(target_os = "macos"))]
pub fn choose_directory_with_open_panel(
    _title: &str,
    _message: &str,
    _prompt: &str,
    _initial_dir: Option<&Path>,
) -> Option<PathBuf> {
    None
}

/// Display a native AppKit critical alert dialog on macOS without spawning
/// `/usr/bin/osascript` (avoids AppleEvents / Automation surface).
#[cfg(target_os = "macos")]
pub fn show_critical_alert(title: &str, body: &str) {
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy};
    use objc2_foundation::{MainThreadMarker, NSString};

    let title_owned = title.to_string();
    let body_owned = body.to_string();

    let run_alert = move |mtm: MainThreadMarker| {
        autoreleasepool(|_| {
            let app = NSApplication::sharedApplication(mtm);
            let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);

            let alert = NSAlert::new(mtm);
            alert.setAlertStyle(NSAlertStyle::Critical);
            alert.setMessageText(&NSString::from_str(&title_owned));
            alert.setInformativeText(&NSString::from_str(&body_owned));
            alert.addButtonWithTitle(&NSString::from_str("OK"));
            alert.runModal();
        });
    };

    if let Some(mtm) = MainThreadMarker::new() {
        run_alert(mtm);
    } else if super::active() {
        super::run_sync(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                run_alert(mtm);
            }
        });
    }
}

#[cfg(not(target_os = "macos"))]
pub fn show_critical_alert(_title: &str, _body: &str) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TmpGuard(PathBuf);
    impl Drop for TmpGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(tag: &str) -> TmpGuard {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "win32_rt_bookmarks_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        TmpGuard(p)
    }

    #[test]
    fn sanitize_bookmark_key_strips_traversal_and_separators() {
        assert_eq!(sanitize_bookmark_key("alan-wake-2"), "alan-wake-2");
        assert_eq!(sanitize_bookmark_key("../../etc/passwd"), "etc_passwd");
        assert_eq!(sanitize_bookmark_key("..."), "default-game");
        assert_eq!(sanitize_bookmark_key(""), "default-game");
        assert_eq!(sanitize_bookmark_key("My Game: v1.0"), "My_Game__v1.0");
    }

    #[test]
    fn enclosing_app_bundle_and_inside_check() {
        let tmp = temp_dir("bundle");
        let app = tmp.0.join("Sample.app");
        let macos = app.join("Contents/MacOS");
        let game_inside = app.join("Contents/Resources/Game");
        let game_outside = tmp.0.join("ExternalGame");
        fs::create_dir_all(&macos).unwrap();
        fs::create_dir_all(&game_inside).unwrap();
        fs::create_dir_all(&game_outside).unwrap();
        let runner = macos.join("port-runner");
        fs::write(&runner, b"").unwrap();

        assert_eq!(
            enclosing_app_bundle(&runner),
            Some(fs::canonicalize(&app).unwrap())
        );
        assert!(is_path_inside_enclosing_app_bundle(&runner, &game_inside));
        assert!(!is_path_inside_enclosing_app_bundle(&runner, &game_outside));
        assert_eq!(enclosing_app_bundle(&game_outside), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn security_scoped_bookmark_round_trip_and_persistence() {
        let tmp = temp_dir("ssb");
        let translator = tmp.0.join("Translator");
        let game_dir = tmp.0.join("ExternalGame");
        fs::create_dir_all(&translator).unwrap();
        fs::create_dir_all(&game_dir).unwrap();
        let sentinel = game_dir.join("game.exe");
        fs::write(&sentinel, b"MZ").unwrap();

        let saved_path = save_persisted_bookmark(&translator, "sample-game", &game_dir, true)
            .expect("save read-only security-scoped bookmark");
        assert!(saved_path.is_file());
        assert!(saved_path.starts_with(translator.join("Bookmarks")));

        let (resolved_dir, guard) =
            load_persisted_bookmark(&translator, "sample-game", true)
                .expect("load persisted security-scoped bookmark");
        assert_eq!(
            fs::canonicalize(&resolved_dir).unwrap(),
            fs::canonicalize(&game_dir).unwrap()
        );
        assert_eq!(guard.path(), resolved_dir.as_path());
        assert_eq!(fs::read(resolved_dir.join("game.exe")).unwrap(), b"MZ");
        drop(guard);

        // Corrupt bookmark bytes must fail cleanly rather than panicking.
        assert!(resolve_security_scoped_bookmark(&[]).is_err());
        assert!(resolve_security_scoped_bookmark(b"not-a-valid-bookmark").is_err());
    }
}
