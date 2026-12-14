//! Shell handler enumeration. Wine 12.0-rc2 dlls/shell32/assoc.c and
//! include/shobjidl.idl provide the ABI and interface identities.
//! Copyright 2002 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Registry discovery follows the Microsoft "Application Registration",
//! "Default Programs" and "How to Exclude an Application from the Open
//! With Dialog Box" contracts. Only the guest registry and VFS participate.
//! Enumeration and inspection never activate a command or class factory.

use super::*;
use crate::com::private::PrivateComTable;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;

mod invoker;

const IID_ENUM: Guid = guid("973810ae-9599-4b88-9e4d-6ee98c9552da");
const IID_HANDLER: Guid = guid("f04061ac-1659-4a3f-a954-775aa57fc083");
const IID_PROGID: Guid = guid("71e806fb-8dee-46fc-bf8c-7748a8a1ae13");
const MAX_CANDIDATES: usize = 16_384;

impl Key {
    fn has_value(&self, name: &str) -> bool {
        let mut bytes = 0;
        unsafe {
            reg::RegQueryValueExW(
                self.raw(),
                to_wide_z(name).as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut bytes,
            ) == 0
        }
    }

    fn value_names(&self) -> Result<Vec<String>, HRESULT> {
        let mut names = Vec::new();
        let mut name = vec![0u16; 256];
        loop {
            let mut cap = name.len() as u32;
            let code = unsafe {
                reg::RegEnumValueW(
                    self.raw(),
                    names.len() as u32,
                    name.as_mut_ptr(),
                    &mut cap,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            match code {
                err::ERROR_NO_MORE_ITEMS => return Ok(names),
                err::ERROR_MORE_DATA if name.len() < 16_384 => name.resize(16_384, 0),
                0 if names.len() >= MAX_CANDIDATES => return Err(E_OUTOFMEMORY),
                0 => {
                    let raw = name.get(..cap as usize).ok_or(E_FAIL)?;
                    names.push(String::from_utf16(raw).map_err(|_| E_FAIL)?);
                }
                _ => return Err(win32(code)),
            }
        }
    }
}

struct Handler {
    subject: Arc<str>,
    protocol: bool,
    progid: Option<String>,
    exe: String,
    label: String,
    icon: (String, i32),
    delegate: Option<Guid>,
    max_items: usize,
}

fn icon_location(value: String) -> Option<(String, i32)> {
    let mut path = to_wide_z(&value);
    let index = unsafe { super::super::PathParseIconLocationW(path.as_mut_ptr()) };
    let path = String::from_utf16(&path[..path.iter().position(|&u| u == 0)?]).ok()?;
    if path.starts_with('%') {
        return None;
    }
    find_file(&path).map(|path| (path, index))
}

fn delegate_id(value: &str) -> Option<Guid> {
    if value.len() != 38 || !value.starts_with('{') || !value.ends_with('}') {
        return None;
    }
    let mut bytes = [0; 16];
    let hr = unsafe {
        crate::misc::ole32::CLSIDFromString(to_wide_z(value).as_ptr(), bytes.as_mut_ptr())
    };
    (hr >= 0 && bytes != [0; 16]).then(|| Guid::from_bytes(bytes))
}

fn selection_limit(model: Option<&str>, delegated: bool) -> usize {
    // Microsoft's verb selection model distinguishes a legacy command from
    // COM. Both Document kinds cap at 15, Player caps only the legacy kind.
    match model.map(str::to_ascii_lowercase).as_deref() {
        Some("single") => 1,
        Some("document") => 15,
        Some("player") if !delegated => 100,
        Some("player") => usize::MAX,
        None if delegated => usize::MAX,
        None => 15,
        _ => 1,
    }
}

struct Catalog {
    subject: Arc<str>,
    protocol: bool,
    recommended_only: bool,
    paths: HashSet<String>,
    rows: Vec<Arc<Handler>>,
}

impl Catalog {
    fn include(&mut self, assoc: &Association, caps: Option<&Key>) -> Result<(), HRESULT> {
        let Ok(root) = assoc.root() else {
            return Ok(());
        };
        if root.has_value("NoOpenWith") {
            return Ok(());
        }
        let Ok(verb) = assoc.verb(None) else {
            return Ok(());
        };
        let Some(command) = verb.text("command", None) else {
            return Ok(());
        };
        let Ok((exe, _)) = command_image(&command) else {
            return Ok(());
        };
        if !self.paths.insert(exe.to_lowercase()) {
            return Ok(());
        }
        if self.rows.len() >= MAX_CANDIDATES {
            return Err(E_OUTOFMEMORY);
        }
        let leaf = application_name(&exe);
        let app = Key::class(&format!(r"Applications\{leaf}"), 0);
        let label = caps
            .and_then(|c| c.text("", Some("ApplicationName")))
            .or_else(|| root.text("Application", Some("ApplicationName")))
            .or_else(|| app.as_ref()?.text("", Some("FriendlyAppName")))
            .and_then(localized)
            .filter(|s| !s.is_empty())
            .or_else(|| file_description(&exe))
            .unwrap_or_else(|| leaf.rsplit_once('.').map_or(leaf, |(s, _)| s).to_owned());
        let icon = caps
            .and_then(|c| c.text("", Some("ApplicationIcon")))
            .or_else(|| app.as_ref()?.text("DefaultIcon", None))
            .or_else(|| root.text("Application", Some("ApplicationIcon")))
            .or_else(|| root.text("DefaultIcon", None))
            .and_then(icon_location)
            .unwrap_or_else(|| (exe.clone(), 0));
        let delegate = verb
            .text("command", Some("DelegateExecute"))
            .and_then(|id| delegate_id(&id));
        let max_items = selection_limit(
            verb.text("", Some("MultiSelectModel")).as_deref(),
            delegate.is_some(),
        );
        let progid = assoc
            .progid
            .clone()
            .filter(|id| !id.starts_with(r"Applications\"));
        self.rows.push(Arc::new(Handler {
            subject: self.subject.clone(),
            protocol: self.protocol,
            progid,
            exe,
            label,
            icon,
            delegate,
            max_items,
        }));
        Ok(())
    }

    fn progid(&mut self, id: &str, caps: Option<&Key>) -> Result<(), HRESULT> {
        if valid_component(id) && !id.starts_with('.') {
            self.include(&Association::by_name(0, id)?, caps)?;
        }
        Ok(())
    }

    fn application(&mut self, exe: &str, explicit: bool) -> Result<(), HRESULT> {
        if !valid_component(exe) || !exe.to_ascii_lowercase().ends_with(".exe") {
            return Ok(());
        }
        let assoc = Association::by_name(BY_EXE, exe)?;
        let Ok(app) = assoc.root() else { return Ok(()) };
        if !explicit {
            // A SupportedTypes key restricts this application to named
            // extensions. A plain application remains a non-recommended
            // option when the caller requested the full Open With list.
            match app.child("SupportedTypes") {
                Ok(types) if !types.has_value(&self.subject) => return Ok(()),
                Err(_) if self.recommended_only => return Ok(()),
                _ => {}
            }
        }
        self.include(&assoc, None)
    }

    fn open_with(&mut self, root: Key) -> Result<(), HRESULT> {
        if let Ok(ids) = root.child("OpenWithProgids") {
            for name in ids.value_names()? {
                self.progid(&name, None)?;
            }
        }
        if let Ok(list) = root.child("OpenWithList") {
            for name in list.value_names()? {
                if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() {
                    if let Some(exe) = list.text("", Some(&name)) {
                        self.application(&exe, true)?;
                    }
                }
            }
            for idx in 0..=MAX_CANDIDATES {
                let Some(exe) = list.subkey_name(idx as u32) else {
                    break;
                };
                if idx == MAX_CANDIDATES {
                    return Err(E_OUTOFMEMORY);
                }
                self.application(&exe, true)?;
            }
        }
        Ok(())
    }

    fn registered(&mut self, hive: HANDLE) -> Result<(), HRESULT> {
        let Ok(applications) = Key::open(hive, r"Software\RegisteredApplications") else {
            return Ok(());
        };
        let kind = if self.protocol {
            "URLAssociations"
        } else {
            "FileAssociations"
        };
        for name in applications.value_names()? {
            let Some(key) = applications.text("", Some(&name)) else {
                continue;
            };
            if key.is_empty() {
                continue;
            }
            let Ok(caps) = Key::open(hive, &key) else {
                continue;
            };
            if let Some(id) = caps.text(kind, Some(&self.subject)) {
                self.progid(&id, Some(&caps))?;
            }
        }
        Ok(())
    }

    fn collect(
        subject: &str,
        protocol: bool,
        recommended_only: bool,
    ) -> Result<Vec<Arc<Handler>>, HRESULT> {
        let mut result = Self {
            subject: Arc::from(subject),
            protocol,
            recommended_only,
            paths: HashSet::new(),
            rows: Vec::new(),
        };
        let default = Association::by_name(if protocol { IS_PROTOCOL } else { 0 }, subject)?;
        result.include(&default, None)?;
        if !protocol {
            if let Ok(k) = Key::open(
                HKCU,
                &format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{subject}"),
            ) {
                result.open_with(k)?;
            }
            for (root, prefix) in [
                (HKCU, "Software\\Classes\\"),
                (HKCR, ""),
                (HKLM, "Software\\Classes\\"),
            ] {
                if let Ok(k) = Key::open(root, &format!("{prefix}{subject}")) {
                    result.open_with(k)?;
                }
            }
        }
        for root in [HKCU, HKLM] {
            result.registered(root)?;
        }
        if !protocol {
            for (root, path) in [
                (HKCU, r"Software\Classes\Applications"),
                (HKCR, "Applications"),
                (HKLM, r"Software\Classes\Applications"),
            ] {
                let Ok(apps) = Key::open(root, path) else {
                    continue;
                };
                for idx in 0..=MAX_CANDIDATES {
                    let Some(app) = apps.subkey_name(idx as u32) else {
                        break;
                    };
                    if idx == MAX_CANDIDATES {
                        return Err(E_OUTOFMEMORY);
                    }
                    result.application(&app, false)?;
                }
            }
        }
        Ok(result.rows)
    }
}

struct Enumerator {
    entries: Vec<Arc<Handler>>,
    next: AtomicUsize,
}

type Enum = *mut ComObj<Enumerator>;
type Item = LPVOID;
static ITEMS: LazyLock<PrivateComTable<Handler>> =
    LazyLock::new(|| PrivateComTable::new(MAX_CANDIDATES * 2));
static VIEWS: LazyLock<PrivateComTable<ProgIdView>> =
    LazyLock::new(|| PrivateComTable::new(MAX_CANDIDATES));

fn valid_out<T>(out: *mut T) -> bool {
    let size = std::mem::size_of::<T>();
    accessible(out, 1, true)
        && !ITEMS.overlaps_any(out as usize, size)
        && !VIEWS.overlaps_any(out as usize, size)
}

unsafe extern "win64" fn item_add_ref(this: Item) -> u32 {
    ITEMS.add_ref(this)
}

unsafe extern "win64" fn item_release(this: Item) -> u32 {
    ITEMS.release(this).0
}

unsafe extern "win64" fn enum_qi(this: Enum, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM])
}

struct ProgIdView {
    owner: usize,
}

impl Drop for ProgIdView {
    fn drop(&mut self) {
        unsafe {
            item_release(self.owner as Item);
        }
    }
}

type ProgIdObj = LPVOID;

unsafe extern "win64" fn progid_add_ref(this: ProgIdObj) -> u32 {
    VIEWS.add_ref(this)
}

unsafe extern "win64" fn progid_release(this: ProgIdObj) -> u32 {
    VIEWS.release(this).0
}

unsafe extern "win64" fn progid_qi(
    this: ProgIdObj,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(view) = VIEWS.pin(this) else {
        return E_INVALIDARG;
    };
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let target = iid.read_unaligned();
    if target == IID_PROGID {
        if progid_add_ref(this) == 0 {
            return E_INVALIDARG;
        }
        out.write_unaligned(this.cast());
        return S_OK;
    }
    if target == IID_IUnknown || target == IID_HANDLER {
        let owner = view.owner as Item;
        if item_add_ref(owner) == 0 {
            return E_INVALIDARG;
        }
        out.write_unaligned(owner.cast());
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn progid_set(_this: ProgIdObj, _progid: LPCWSTR) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn progid_get(this: ProgIdObj, out: *mut LPWSTR) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(view) = VIEWS.pin(this) else {
        return E_INVALIDARG;
    };
    let Some(item) = ITEMS.pin(view.owner as Item) else {
        return E_INVALIDARG;
    };
    let Some(progid) = item.progid.as_deref() else {
        return E_FAIL;
    };
    copy_text(progid, out)
}

unsafe fn new_progid_view(owner: Item) -> Result<LPVOID, HRESULT> {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            progid_qi as *const () as usize,
            progid_add_ref as *const () as usize,
            progid_release as *const () as usize,
            progid_set as *const () as usize,
            progid_get as *const () as usize,
        ]
    });
    register_host_vtable(IID_PROGID, vt.as_ptr(), vt.len());
    if item_add_ref(owner) == 0 {
        return Err(E_INVALIDARG);
    }
    VIEWS.alloc(vt.as_ptr(), Arc::new(ProgIdView { owner: owner as usize }))
}

unsafe extern "win64" fn item_qi(this: Item, iid: *const Guid, out: *mut LPVOID) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if ITEMS.pin(this).is_none() {
        return E_INVALIDARG;
    }
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let target = iid.read_unaligned();
    if target == IID_IUnknown || target == IID_HANDLER {
        if item_add_ref(this) == 0 {
            return E_INVALIDARG;
        }
        out.write_unaligned(this.cast());
        return S_OK;
    }
    if target == IID_PROGID {
        return match new_progid_view(this) {
            Ok(view) => {
                out.write_unaligned(view);
                S_OK
            }
            Err(hr) => hr,
        };
    }
    E_NOINTERFACE
}

unsafe fn copy_text(text: &str, out: *mut LPWSTR) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    crate::misc::shcore::SHStrDupW(to_wide_z(text).as_ptr(), out)
}

unsafe extern "win64" fn name(this: Item, out: *mut LPWSTR) -> HRESULT {
    ITEMS.pin(this).map_or(E_INVALIDARG, |item| copy_text(&item.exe, out))
}

unsafe extern "win64" fn ui_name(this: Item, out: *mut LPWSTR) -> HRESULT {
    ITEMS.pin(this).map_or(E_INVALIDARG, |item| copy_text(&item.label, out))
}

unsafe extern "win64" fn icon(this: Item, out: *mut LPWSTR, index: *mut i32) -> HRESULT {
    if !valid_out(out) {
        return E_POINTER;
    }
    write_null_out(out);
    if !valid_out(index) {
        return E_POINTER;
    }
    let Some(item) = ITEMS.pin(this) else { return E_INVALIDARG };
    let (path, resource) = &item.icon;
    let hr = copy_text(path, out);
    index.write_unaligned(if hr < 0 { 0 } else { *resource });
    hr
}

unsafe extern "win64" fn recommended(this: Item) -> HRESULT {
    // IsRecommended is a live query: OpenWith settings can change after
    // the caller acquired the handler or released the enumerator.
    let Some(item) = ITEMS.pin(this) else { return E_INVALIDARG };
    match Catalog::collect(&item.subject, item.protocol, true) {
        Ok(rows)
            if rows
                .iter()
                .any(|row| row.exe.eq_ignore_ascii_case(&item.exe)) =>
        {
            S_OK
        }
        Ok(_) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn make_default(_this: Item, description: LPCWSTR) -> HRESULT {
    if !matches!(input(description.cast(), true), Ok(Some(s)) if !s.is_empty()) {
        return E_INVALIDARG;
    }
    // Changing a user's default requires a user-mediated default-app
    // picker. A guest cannot satisfy that requirement by editing UserChoice.
    log::warn!("IAssocHandler::MakeDefault requires user selection in a default-app picker");
    win32(err::ERROR_ACCESS_DENIED)
}

unsafe fn new_item(item: Arc<Handler>) -> Result<LPVOID, HRESULT> {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            item_qi as *const () as usize,
            item_add_ref as *const () as usize,
            item_release as *const () as usize,
            name as *const () as usize,
            ui_name as *const () as usize,
            icon as *const () as usize,
            recommended as *const () as usize,
            make_default as *const () as usize,
            invoker::invoke as *const () as usize,
            invoker::create as *const () as usize,
        ]
    });
    register_host_vtable(IID_HANDLER, vt.as_ptr(), vt.len());
    ITEMS.alloc(vt.as_ptr(), item)
}

unsafe extern "win64" fn next(
    this: Enum,
    requested: u32,
    out: *mut LPVOID,
    fetched: *mut u32,
) -> HRESULT {
    if !fetched.is_null() {
        if !accessible(fetched, 1, true) {
            return E_POINTER;
        }
        fetched.write_unaligned(0);
    } else if requested != 1 {
        return E_POINTER;
    }
    if requested == 0 {
        return S_OK;
    }
    let requested = requested as usize;
    if !accessible(out, requested, true) {
        return E_POINTER;
    }
    let data = ComObj::inner(this);
    let end = |start: usize| (start + requested).min(data.entries.len());
    let start = data
        .next
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |i| Some(end(i)))
        .unwrap();
    let entries = &data.entries[start..end(start)];
    let mut created = Vec::with_capacity(entries.len());
    for item in entries {
        match new_item(item.clone()) {
            Ok(raw) => created.push(raw),
            Err(hr) => {
                for raw in created {
                    item_release(raw);
                }
                return hr;
            }
        }
    }
    for (index, raw) in created.into_iter().enumerate() {
        out.add(index).write_unaligned(raw);
    }
    if !fetched.is_null() {
        fetched.write_unaligned(entries.len() as u32);
    }
    if entries.len() == requested {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn enumerate(subject: LPCWSTR, protocol: bool, filter: u32, out: *mut LPVOID) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    let Ok(Some(subject)) = input(subject.cast(), true) else {
        return E_INVALIDARG;
    };
    if filter > 1 || !valid_component(&subject) {
        return E_INVALIDARG;
    }
    if protocol {
        if subject.contains(':') || scheme(&format!("{subject}:")).is_err() {
            return E_INVALIDARG;
        }
    } else if !subject.starts_with('.') || subject.len() <= 1 || subject.contains(['*', '?', ':']) {
        return E_INVALIDARG;
    }
    let entries = match Catalog::collect(&subject, protocol, filter == 1) {
        Ok(rows) => rows,
        Err(hr) => return hr,
    };
    static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
    let vt = TABLE.get_or_init(|| {
        [
            enum_qi as *const () as usize,
            com_add_ref::<Enumerator> as *const () as usize,
            com_release::<Enumerator> as *const () as usize,
            next as *const () as usize,
        ]
    });
    register_host_vtable(IID_ENUM, vt.as_ptr(), vt.len());
    out.write_unaligned(
        ComObj::new(
            vt.as_ptr(),
            Enumerator {
                entries,
                next: AtomicUsize::new(0),
            },
        )
        .cast(),
    );
    S_OK
}

pub unsafe extern "win64" fn SHAssocEnumHandlers(
    extension: LPCWSTR,
    filter: u32,
    out: *mut LPVOID,
) -> HRESULT {
    enumerate(extension, false, filter, out)
}

pub unsafe extern "win64" fn SHAssocEnumHandlersForProtocolByApplication(
    protocol: LPCWSTR,
    iid: *const Guid,
    out: *mut LPVOID,
) -> HRESULT {
    if !accessible(out, 1, true) {
        return E_POINTER;
    }
    write_null_out(out);
    if !accessible(iid, 1, false) {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    if iid != IID_ENUM && iid != IID_IUnknown {
        return E_NOINTERFACE;
    }
    enumerate(protocol, true, 0, out)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{put, Keys};
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw, ComPtr};
    use crate::misc::{ole32::CoTaskMemFree, shell32};
    use crate::strings::from_wide;

    unsafe fn call(object: LPVOID, slot: usize, args: &[u64]) -> HRESULT {
        com_call_slot_raw(object, slot, args).unwrap() as HRESULT
    }

    unsafe fn string(item: LPVOID, slot: usize) -> String {
        let mut packed = [0xd5u8; 10];
        let out = packed.as_mut_ptr().add(1).cast::<LPWSTR>();
        assert_eq!(call(item, slot, &[out as u64]), S_OK);
        let name = out.read_unaligned();
        assert!(!name.is_null());
        let value = from_wide(name);
        CoTaskMemFree(name.cast());
        assert_eq!((packed[0], packed[9]), (0xd5, 0xd5));
        value
    }

    unsafe fn data(files: &[&str]) -> ComPtr {
        let pidls: Vec<_> = files
            .iter()
            .map(|path| shell32::SHSimpleIDListFromPath(to_wide_z(path).as_ptr()).cast_const())
            .collect();
        assert!(pidls.iter().all(|pidl| !pidl.is_null()));
        let mut out = null_mut();
        let iid = guid("0000010e-0000-0000-c000-000000000046").to_bytes();
        assert_eq!(
            shell32::SHCreateDataObject(
                null(),
                pidls.len() as u32,
                pidls.as_ptr(),
                null_mut(),
                iid.as_ptr(),
                &mut out
            ),
            S_OK
        );
        for pidl in pidls {
            shell32::ILFree(pidl.cast_mut());
        }
        ComPtr::from_raw(out).unwrap()
    }

    #[test]
    fn snapshot_filters_duplicates_tracks_live_recommendations_and_retains_its_selection() {
        unsafe {
            let mut keys = Keys::default();
            let ext = ".handler-test";
            let class = "Port.Handler.Test.1";
            keys.association(ext, class);
            let open = keys.create(HKCR, r".handler-test\OpenWithProgids");
            put(&open, class, "");
            put(&open, "Port.Handler.NotRegistered", "");
            // Mutate only the test-owned verb, using KEY_SET_VALUE rather
            // than the read-only handle returned by an association query.
            let mut write = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(
                    HKCR,
                    to_wide_z(r"Port.Handler.Test.1\shell\open").as_ptr(),
                    0,
                    2,
                    &mut write,
                ),
                0
            );
            put(&Key(write as usize), "MultiSelectModel", "Single");
            let text = keys.create(HKCR, r"Port.Handler.Test.1\Application");
            put(&text, "ApplicationName", "Éditeur");
            let dir =
                std::env::temp_dir().join(format!("port-shell-handlers-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AssocTest", &dir);
            let files = [
                "Editor Tool.exe",
                "one.handler-test",
                "two.handler-test",
                "three.other-ext",
            ];
            for leaf in files {
                std::fs::write(dir.join(leaf), b"fixture").unwrap();
            }
            let mut enumerator = null_mut();
            assert_eq!(
                SHAssocEnumHandlers(to_wide_z(ext).as_ptr(), 1, &mut enumerator),
                S_OK
            );
            let mut packed_handlers = [0x6au8; 18];
            let items = packed_handlers.as_mut_ptr().add(1).cast::<LPVOID>();
            let mut packed_count = [0xd3u8; 6];
            let count = packed_count.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(call(enumerator, 3, &[2, items as u64, 0]), E_POINTER);
            assert_eq!(
                call(enumerator, 3, &[2, items as u64, count as u64]),
                S_FALSE
            );
            assert_eq!(count.read_unaligned(), 1);
            assert_eq!((packed_count[0], packed_count[5]), (0xd3, 0xd3));
            assert_eq!(packed_handlers[0], 0x6a);
            assert!(packed_handlers[9..].iter().all(|&b| b == 0x6a));
            let item = items.read_unaligned();
            assert!(!item.is_null());
            assert_eq!(
                call(enumerator, 3, &[1, items as u64, count as u64]),
                S_FALSE
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(com_call_release(enumerator), 0);
            assert_eq!(string(item, 3), r"Q:\AssocTest\Editor Tool.exe");
            assert_eq!(string(item, 4), "Éditeur");
            let mut icon: LPWSTR = null_mut();
            let mut index = -1i32;
            assert_eq!(
                call(
                    item,
                    5,
                    &[&mut icon as *mut _ as u64, &mut index as *mut _ as u64]
                ),
                S_OK
            );
            assert_eq!(index, 0);
            assert_eq!(from_wide(icon), r"Q:\AssocTest\Editor Tool.exe");
            CoTaskMemFree(icon.cast());
            assert_eq!(call(item, 6, &[]), S_OK);
            assert_eq!(
                call(item, 7, &[to_wide_z("Default name").as_ptr() as u64]),
                win32(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(call(item, 8, &[0]), E_INVALIDARG);
            let one = r"Q:\AssocTest\one.handler-test";
            let two = r"Q:\AssocTest\two.handler-test";
            let other = r"Q:\AssocTest\three.other-ext";
            for (files, supported) in [
                (vec![one, two], false),
                (vec![other], false),
                (vec![one], true),
            ] {
                let selection = data(&files);
                let mut invoker: LPVOID = null_mut();
                assert_eq!(
                    call(
                        item,
                        9,
                        &[selection.as_ptr() as u64, &mut invoker as *mut _ as u64]
                    ),
                    S_OK
                );
                drop(selection);
                assert_eq!(
                    call(invoker, 3, &[]),
                    if supported { S_OK } else { S_FALSE }
                );
                assert_eq!(
                    call(invoker, 4, &[]),
                    if supported {
                        win32(err::ERROR_NOT_SUPPORTED)
                    } else {
                        NO_ASSOCIATION
                    }
                );
                assert_eq!(com_call_release(invoker), 0);
            }
            std::fs::remove_file(dir.join(files[0])).unwrap();
            assert_eq!(call(item, 6, &[]), S_FALSE);
            assert_eq!(string(item, 4), "Éditeur");
            assert_eq!(com_call_release(item), 0);
            for file in &files[1..] {
                std::fs::remove_file(dir.join(file)).unwrap();
            }
            std::fs::remove_dir(&dir).unwrap();
        }
    }

    #[test]
    fn supported_types_restrict_an_application_without_a_default_progid() {
        unsafe {
            let mut keys = Keys::default();
            let ext = ".port-app-handler";
            let exe = "port-app-tool.exe";
            let app = keys.create(HKCR, r"Applications\port-app-tool.exe");
            let cmd = keys.create(HKCR, r"Applications\port-app-tool.exe\shell\open\command");
            put(&cmd, "", r#""Q:\AssocTest\port-app-tool.exe" "%1""#);
            let dir = std::env::temp_dir()
                .join(format!("port-application-handler-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AssocTest", &dir);
            std::fs::write(dir.join(exe), b"fixture").unwrap();
            let contains = |recommended| {
                Catalog::collect(ext, false, recommended)
                    .unwrap()
                    .iter()
                    .any(|row| application_name(&row.exe).eq_ignore_ascii_case(exe))
            };
            assert!(contains(false));
            assert!(!contains(true));
            let types = keys.create(HKCR, r"Applications\port-app-tool.exe\SupportedTypes");
            put(&types, ".other", "");
            assert!(!contains(false));
            put(&types, ext, "");
            assert!(contains(true));
            put(&app, "NoOpenWith", "");
            assert!(!contains(false));
            std::fs::remove_file(dir.join(exe)).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }

    #[test]
    fn protocol_enumerator_checks_iid_and_finds_a_registered_scheme() {
        for dll in ["shell32.dll", "windows_storage.dll"] {
            assert_eq!(
                crate::lookup(dll, "SHAssocEnumHandlers"),
                Some(SHAssocEnumHandlers as *const ())
            );
            assert_eq!(
                crate::lookup(dll, "SHAssocEnumHandlersForProtocolByApplication"),
                Some(SHAssocEnumHandlersForProtocolByApplication as *const ())
            );
        }
        assert_eq!(selection_limit(Some("document"), true), 15);
        assert_eq!(selection_limit(Some("player"), false), 100);
        assert_eq!(selection_limit(Some("player"), true), usize::MAX);
        unsafe {
            let protocol = to_wide_z("test-handler2");
            let mut out = 1usize as LPVOID;
            assert_eq!(
                SHAssocEnumHandlers(protocol.as_ptr(), 0, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                SHAssocEnumHandlers(to_wide_z(".x").as_ptr(), 2, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                SHAssocEnumHandlersForProtocolByApplication(
                    protocol.as_ptr(),
                    &IID_HANDLER,
                    &mut out
                ),
                E_NOINTERFACE
            );
            assert!(out.is_null());
            let mut keys = Keys::default();
            let root = keys.create(HKCR, "test-handler2");
            put(&root, "URL Protocol", "");
            let cmd = keys.create(HKCR, r"test-handler2\shell\open\command");
            put(&cmd, "", r#""Q:\AssocTest\proto.exe" "%1""#);
            let dir =
                std::env::temp_dir().join(format!("port-protocol-handler-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AssocTest", &dir);
            std::fs::write(dir.join("proto.exe"), b"fixture").unwrap();
            assert_eq!(
                SHAssocEnumHandlersForProtocolByApplication(protocol.as_ptr(), &IID_ENUM, &mut out),
                S_OK
            );
            let mut item: LPVOID = null_mut();
            assert_eq!(call(out, 3, &[1, &mut item as *mut _ as u64, 0]), S_OK);
            assert_eq!(string(item, 3), r"Q:\AssocTest\proto.exe");
            let mut owp: LPVOID = null_mut();
            assert_eq!(
                call(
                    item,
                    0,
                    &[
                        &IID_PROGID as *const Guid as u64,
                        &mut owp as *mut LPVOID as u64
                    ]
                ),
                S_OK
            );
            assert!(!owp.is_null());
            assert_eq!(
                call(owp, 3, &[to_wide_z("Ignored.ProgId").as_ptr() as u64]),
                E_NOTIMPL
            );
            assert_eq!(string(owp, 4), "test-handler2");
            let mut unk_a: LPVOID = null_mut();
            let mut unk_b: LPVOID = null_mut();
            assert_eq!(
                call(
                    item,
                    0,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut unk_a as *mut LPVOID as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(
                call(
                    owp,
                    0,
                    &[
                        &IID_IUnknown as *const Guid as u64,
                        &mut unk_b as *mut LPVOID as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(unk_a, unk_b);
            assert_eq!(com_call_release(unk_a), 3);
            assert_eq!(com_call_release(unk_b), 2);
            assert_eq!(com_call_release(owp), 0);
            assert_eq!(com_call_release(item), 0);
            assert_eq!(com_call_release(out), 0);
            std::fs::remove_file(dir.join("proto.exe")).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }
}
