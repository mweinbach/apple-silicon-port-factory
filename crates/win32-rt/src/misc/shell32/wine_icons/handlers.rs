//! Registered shell icon handlers and IShellFolder-supplied extractors.
//!
//! Based on Wine 12.0-rc2 dlls/shell32/{iconcache,shell32_main,folders}.c,
//! include/shlobj.h and the shell icon handler contract documented at
//! https://learn.microsoft.com/windows/win32/shell/how-to-create-icon-handlers.
//! Copyright 1998–2000 Juergen Schmied and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later.

use super::*;
use std::cell::Cell;

// A shell item token is meaningful only to the extractor which issued it.
// Keep it separate both from ordinary file cache keys and from a second
// handler returning the same token for a different document.
#[derive(Clone, Eq, PartialEq)]
pub(super) enum Identity {
    Item(Vec<u8>),
    Handler {
        class: [u8; 16],
        // Reopening a handler must use both the original document name
        // and the original GIL_OPENICON / GIL_FORSHORTCUT request.
        file: String,
        request: u32,
    },
}

#[derive(Clone, Eq, PartialEq)]
pub(super) enum Token {
    File(String),
    Opaque {
        wide: bool,
        raw: Box<[u16; MAX_PATH]>,
    },
}

struct Location {
    // Preserve exactly the bytes returned to the A or W interface. An
    // opaque token must go back to the matching Extract method unchanged.
    raw: [u16; MAX_PATH],
    wide: bool,
    name: String,
    index: i32,
    flags: u32,
}

impl Location {
    unsafe fn get(object: &ComPtr, wide: bool, request: u32) -> Result<Option<Self>, HRESULT> {
        if !readable_method(object.as_ptr(), 3) {
            return Err(E_NOINTERFACE);
        }
        let mut raw = [0u16; MAX_PATH];
        let mut index = 0i32;
        let mut flags = 0u32;
        let hr = com_call_slot_raw(
            object.as_ptr(),
            3,
            &[
                request as u64,
                raw.as_mut_ptr() as u64,
                MAX_PATH as u64,
                &mut index as *mut _ as u64,
                &mut flags as *mut _ as u64,
            ],
        )
        .ok_or(E_FAIL)? as HRESULT;
        match hr {
            S_FALSE => return Ok(None),
            S_OK => (),
            _ => return Err(if hr < 0 { hr } else { E_FAIL }),
        }
        let name = if flags & GIL_NOTFILENAME != 0 {
            // A private identifier need not be valid UTF-8 or UTF-16.
            // Never convert its bytes into a path.
            String::new()
        } else {
            icon_path(raw.as_ptr().cast(), wide, MAX_PATH)
                .filter(|name| !name.is_empty())
                .ok_or(E_FAIL)?
        };
        Ok(Some(Self {
            raw,
            wide,
            name,
            index,
            flags,
        }))
    }

    fn style(&self) -> IconStyle {
        IconStyle::from_gil(self.flags)
    }

    fn opaque(&self) -> bool {
        self.flags & GIL_NOTFILENAME != 0
    }

    fn check_indexable(&self) -> Result<(), HRESULT> {
        // SHGFI_ICON, SHGFI_SYSICONINDEX and PIDL mapping require a real
        // system list index. A noncacheable icon cannot supply that index.
        if self.flags & GIL_DONTCACHE != 0 {
            log::warn!("IExtractIcon requested GIL_DONTCACHE for a system image list index");
            return Err(E_NOTIMPL);
        }
        if self.flags & (GIL_SHIELD | GIL_FORCENOSHIELD) == (GIL_SHIELD | GIL_FORCENOSHIELD) {
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    fn entry(&self, identity: Identity, shortcut: bool) -> ImageEntry {
        ImageEntry::Extracted {
            identity,
            token: if self.opaque() {
                Token::Opaque {
                    wide: self.wide,
                    raw: Box::new(self.raw),
                }
            } else {
                Token::File(self.name.clone())
            },
            index: self.index,
            style: self.style(),
            shortcut,
        }
    }

    // S_FALSE from Extract on a regular filename asks the shell to
    // perform the extraction itself. Opaque tokens have no such fallback.
    unsafe fn draw(
        &self,
        images: &ShellImages,
        extractor: &ComPtr,
        shortcut: bool,
        epoch: u64,
    ) -> Result<Option<[Icon; LIST_COUNT]>, HRESULT> {
        let sizes = images.dimensions().ok_or(E_FAIL)?;
        let mut icons: [Icon; LIST_COUNT] = std::array::from_fn(|_| Icon::default());
        for (i, &(w, h)) in sizes.iter().enumerate() {
            if let Some(prev) = sizes[..i].iter().position(|s| *s == (w, h)) {
                icons[i] = Icon(cursor::CopyIcon(icons[prev].0));
                if icons[i].0 == 0 {
                    return Err(E_OUTOFMEMORY);
                }
                continue;
            }
            if images.handlers().epoch != epoch {
                return Err(E_FAIL);
            }
            if !readable_method(extractor.as_ptr(), 4) {
                return Err(E_NOINTERFACE);
            }
            let mut token = self.raw;
            let mut handle = 0usize;
            let hr = com_call_slot_raw(
                extractor.as_ptr(),
                4,
                &[
                    token.as_mut_ptr() as u64,
                    self.index as u32 as u64,
                    &mut handle as *mut _ as u64,
                    0,
                    w as u64,
                ],
            )
            .ok_or(E_FAIL)? as HRESULT;
            if hr == S_FALSE && !self.opaque() && i == 0 {
                return Ok(None);
            }
            if hr != S_OK {
                return Err(if hr < 0 { hr } else { E_FAIL });
            }
            // A cursor is not an icon. Never destroy a caller's cursor
            // after a malformed extension response.
            let size = cursor::icon_only_dimensions(handle).ok_or(E_FAIL)?;
            let mut icon = Icon(handle);
            if size != (w as u32, h as u32) {
                icon = Icon(cursor::copy_icon_resized(icon.0, w, h));
            }
            let effects = if shortcut { SHGFI_LINKOVERLAY } else { 0 };
            if icon.0 == 0 || !decorate(&mut icon, self.style(), effects) {
                return Err(E_FAIL);
            }
            icons[i] = icon;
        }
        Ok(Some(icons))
    }

    // None is an explicit request to extract a regular file ourselves.
    unsafe fn materialize(
        &self,
        images: &ShellImages,
        extractor: &ComPtr,
        identity: Identity,
        shortcut: bool,
        epoch: u64,
    ) -> Result<Option<(i32, ImageEntry)>, HRESULT> {
        self.check_indexable()?;
        let key = self.entry(identity, shortcut);
        let ordinary =
            (!self.opaque()).then(|| CacheKey::new(&self.name, self.index, self.style(), shortcut));
        {
            let entries = images.entries.lock().unwrap_or_else(|e| e.into_inner());
            if images.handlers().epoch != epoch {
                return Err(E_FAIL);
            }
            if let Some(i) = entries.iter().position(|entry| entry == &key) {
                return Ok(Some((i as i32, key)));
            }
            if let Some(ordinary) = ordinary {
                if entries.iter().any(|entry| entry.file() == Some(&ordinary)) {
                    return Ok(None);
                }
            }
        }
        let Some(icons) = self.draw(images, extractor, shortcut, epoch)? else {
            return Ok(None);
        };
        let mut batch = images.stage(&icons).ok_or(E_FAIL)?;
        // A guest callback can synchronously invalidate the associations.
        // Discard its stale pixels before they become visible in any size.
        let mut entries = images.entries.lock().unwrap_or_else(|e| e.into_inner());
        if images.handlers().epoch != epoch {
            return Err(E_FAIL);
        }
        let index = images
            .append_locked(&mut entries, key.clone(), &mut batch, None)
            .ok_or(E_FAIL)?;
        Ok(Some((index, key)))
    }
}

pub(super) unsafe fn item_index(item: &ItemIcon, request: u32) -> Result<i32, HRESULT> {
    let shortcut = item.shortcut || request & GIL_FORSHORTCUT != 0;
    let request = request | if shortcut { GIL_FORSHORTCUT } else { 0 };
    let epoch = IMAGES.get().map_or(0, |images| images.handlers().epoch);
    let location = Location::get(&item.extractor, item.wide, request)?;
    let images = system_images().ok_or(E_OUTOFMEMORY)?;
    let Some(location) = location else {
        return images
            .resolve(&shell_dll(), 0, IconStyle::PLAIN, shortcut)
            .ok_or(E_FAIL);
    };
    location.check_indexable()?;
    if !location.opaque() {
        if item.shortcut || location.flags & GIL_PERINSTANCE != 0 {
            return links::resolve(
                images,
                &location.name,
                location.index,
                location.style(),
                shortcut,
            )
            .map(|(pos, _)| pos)
            .ok_or(E_FAIL);
        }
        // PidlToSicIndex uses the file/index pair for ordinary locations.
        return images
            .resolve(&location.name, location.index, location.style(), shortcut)
            .ok_or(E_FAIL);
    }
    location
        .materialize(
            images,
            &item.extractor,
            Identity::Item(item.pidl.clone()),
            shortcut,
            epoch,
        )?
        .map(|(pos, _)| pos)
        .ok_or(E_FAIL)
}

pub(super) fn class_id(value: &str) -> Option<[u8; 16]> {
    let value = value.trim();
    if value.len() != 38 || !value.starts_with('{') || !value.ends_with('}') {
        return None;
    }
    let mut class = [0; 16];
    let hr =
        unsafe { crate::misc::ole32::IIDFromString(to_wide_z(value).as_ptr(), class.as_mut_ptr()) };
    (hr == S_OK && class != [0; 16]).then_some(class)
}

fn registered_class(path: &str) -> Option<[u8; 16]> {
    let class = class_for_path(path)?;
    if class.contains(['\\', '/']) {
        return None;
    }
    let value = registry_text(HKCR, &format!(r"{class}\DefaultIcon"), "")?;
    if !matches!(value.trim(), "%1" | "\"%1\"") {
        return None;
    }
    let id = registry_text(HKCR, &format!(r"{class}\shellex\IconHandler"), "")?;
    // Only the textual CLSID form is accepted. An executable, ProgID or
    // arbitrary InprocServer32 path is never evaluated here.
    class_id(&id)
}

thread_local! {
    static IN_HANDLER: Cell<bool> = const { Cell::new(false) };
}

struct CallingHandler;
impl Drop for CallingHandler {
    fn drop(&mut self) {
        IN_HANDLER.set(false);
    }
}

// Wine include/propsys.idl and the Win64 SDK shobjidl.h. A handler
// implements one or more of these initialization interfaces. Initialize
// it once, in read-only mode, before requesting either IExtractIcon.
// https://learn.microsoft.com/windows/win32/shell/int-shell-exts
const IID_INIT_STREAM: Guid = guid("b824b49d-22ac-4161-ac8a-9916e8fa3f7f");
const IID_INIT_ITEM: Guid = guid("7f73be3f-fb79-493c-a6c7-7ee14e245841");
const IID_INIT_FILE: Guid = guid("b7d14566-0509-4cce-a71f-0a554233bd9b");

unsafe fn returned_interface(hr: HRESULT, raw: *mut c_void) -> Result<ComPtr, HRESULT> {
    if hr != S_OK || !readable_method(raw, 2) {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    ComPtr::from_raw(raw).ok_or(E_FAIL)
}

// Activation goes through the runtime's in-process COM dispatcher. It
// recognizes registered class objects, builtin factories and servers
// explicitly registered by the runtime. There is no host DLL lookup here.
unsafe fn create_handler(class: &[u8; 16], iid: Guid) -> Result<ComPtr, HRESULT> {
    let mut raw = null_mut();
    let hr = super::super::SHCoCreateInstance(
        std::ptr::null(),
        class.as_ptr(),
        null_mut(),
        iid.to_bytes().as_ptr(),
        &mut raw,
    );
    returned_interface(hr, raw)
}

unsafe fn query_interface(object: &ComPtr, iid: Guid) -> Result<ComPtr, HRESULT> {
    if !readable_method(object.as_ptr(), 0) {
        return Err(E_FAIL);
    }
    let mut raw = null_mut();
    let hr = com_call_slot_raw(
        object.as_ptr(),
        0,
        &[&iid as *const _ as u64, &mut raw as *mut _ as u64],
    )
    .ok_or(E_FAIL)? as HRESULT;
    returned_interface(hr, raw)
}

unsafe fn initialize(object: &ComPtr, iid: Guid, file: LPCWSTR) -> Result<(), HRESULT> {
    let slot = if iid == IID_PERSIST_FILE { 5 } else { 3 };
    if !readable_method(object.as_ptr(), slot) {
        return Err(E_NOINTERFACE);
    }
    // Both input objects are borrowed during Initialize. A handler may
    // retain one through AddRef. Opening a stream must never create a file.
    let mut raw = null_mut();
    let input = if iid == IID_INIT_STREAM {
        let hr =
            crate::misc::shcore::SHCreateStreamOnFileEx(file, 0, 0, FALSE, null_mut(), &mut raw);
        Some(returned_interface(hr, raw)?)
    } else if iid == IID_INIT_ITEM {
        let hr = super::super::SHCreateItemFromParsingName(
            file,
            null_mut(),
            crate::com::IID_IShellItem.to_bytes().as_ptr(),
            &mut raw,
        );
        Some(returned_interface(hr, raw)?)
    } else {
        None
    };
    let arg = input
        .as_ref()
        .map_or(file as u64, |object| object.as_ptr() as u64);
    let hr = com_call_slot_raw(object.as_ptr(), slot, &[arg, 0]) // STGM_READ
        .ok_or(E_FAIL)? as HRESULT;
    if hr != S_OK {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    Ok(())
}

unsafe fn activate(class: &[u8; 16], path: &str) -> Result<(ComPtr, bool), HRESULT> {
    let (initializer, iid) = match create_handler(class, IID_PERSIST_FILE) {
        Ok(persist) => (persist, IID_PERSIST_FILE),
        Err(E_NOINTERFACE) => {
            // A modern extension need not expose IPersistFile. Negotiate
            // on one instance and prefer an IStream over a path argument.
            let unknown = create_handler(class, crate::com::IID_IUnknown)?;
            let mut selected = None;
            for iid in [IID_INIT_STREAM, IID_INIT_ITEM, IID_INIT_FILE] {
                match query_interface(&unknown, iid) {
                    Ok(object) => {
                        selected = Some((object, iid));
                        break;
                    }
                    Err(E_NOINTERFACE) => continue,
                    Err(hr) => return Err(hr),
                }
            }
            selected.ok_or(E_NOINTERFACE)?
        }
        Err(hr) => return Err(hr),
    };
    // A failed Initialize is final. Do not retry on a second interface.
    initialize(&initializer, iid, to_wide_z(path).as_ptr())?;
    match query_interface(&initializer, IID_EXTRACT_W) {
        Ok(object) => Ok((object, true)),
        Err(E_NOINTERFACE) => query_interface(&initializer, IID_EXTRACT_A).map(|obj| (obj, false)),
        Err(hr) => Err(hr),
    }
}

impl Token {
    pub(super) fn matches_update(&self, name: &str, opaque: bool) -> bool {
        match self {
            Self::File(file) => !opaque && file.to_lowercase() == name.to_lowercase(),
            Self::Opaque { wide, raw } if opaque => {
                // The notification transports a NUL-terminated string.
                // Never reinterpret a binary/non-text token as a filename,
                // or accept replacement characters after a lossy decode.
                if *wide {
                    raw.starts_with(&to_wide_z(name))
                } else {
                    let bytes = raw.iter().flat_map(|unit| unit.to_le_bytes());
                    let text = name.bytes().chain(std::iter::once(0));
                    bytes.take(name.len() + 1).eq(text)
                }
            }
            _ => false,
        }
    }
}

// SHUpdateImage receives the old location and group, not an object
// pointer. Only registered handlers have enough retained information to
// safely obtain a fresh extractor for the original item.
pub(super) unsafe fn refresh(
    images: &ShellImages,
    original: &ImageEntry,
    epoch: u64,
) -> Option<[Icon; LIST_COUNT]> {
    let ImageEntry::Extracted {
        identity, shortcut, ..
    } = original
    else {
        return None;
    };
    let Identity::Handler {
        class,
        file,
        request,
    } = identity
    else {
        return None;
    };
    if IN_HANDLER.replace(true) {
        return None;
    }
    let _active = CallingHandler;
    let attrs = crate::kernel32::file::GetFileAttributesW(to_wide_z(file).as_ptr());
    if attrs == u32::MAX || attrs & 0x10 != 0 || registered_class(file)? != *class {
        return None;
    }
    let (extractor, wide) = activate(class, file).ok()?;
    let loc = Location::get(&extractor, wide, *request).ok()??;
    loc.check_indexable().ok()?;
    if &loc.entry(identity.clone(), *shortcut) != original {
        return None;
    }
    let icons = loc.draw(images, &extractor, *shortcut, epoch).ok()??;
    drop(extractor);
    // Final Release may reenter the shell or replace the class registration.
    (registered_class(file)? == *class).then_some(icons)
}

pub(super) struct Selection {
    pub(super) file: String,
    pub(super) group: i32,
    style: IconStyle,
    extracted: Option<(i32, ImageEntry)>,
    epoch: Option<u64>,
}

impl Selection {
    fn basic((file, group): (String, i32)) -> Self {
        Self {
            file,
            group,
            style: IconStyle::PLAIN,
            extracted: None,
            epoch: None,
        }
    }

    pub(super) unsafe fn position(
        &self,
        images: &ShellImages,
        shortcut: bool,
    ) -> Option<(i32, ImageEntry)> {
        if self
            .epoch
            .is_some_and(|epoch| epoch != images.handlers().epoch)
        {
            return None;
        }
        let (pos, key) = if let Some(result) = &self.extracted {
            result.clone()
        } else {
            let pos = images.resolve(&self.file, self.group, self.style, shortcut)?;
            let key = CacheKey::new(&self.file, self.group, self.style, shortcut);
            (pos, ImageEntry::File(key))
        };
        // Release and overlay membership calls may invalidate the selected
        // icon or reset the list even if only an index was requested.
        let entries = images.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(pos as usize)? != &key
            || self
                .epoch
                .is_some_and(|epoch| epoch != images.handlers().epoch)
        {
            return None;
        }
        Some((pos, key))
    }
}

pub(super) unsafe fn select_file(
    path: &str,
    directory: bool,
    flags: u32,
    shortcut: bool,
) -> Option<Selection> {
    let opened = flags & SHGFI_OPENICON != 0;
    let inspect = flags & SHGFI_USEFILEATTRIBUTES == 0 && !IN_HANDLER.get();
    let class = (inspect && !directory)
        .then(|| registered_class(path))
        .flatten();
    let Some(class) = class else {
        let (location, metadata) = selected_location(path, directory, opened, inspect);
        let mut selected = Selection::basic(location);
        if metadata && flags & (SHGFI_ICON | SHGFI_SYSICONINDEX) != 0 {
            // The icon library in a shortcut or profile is untrusted. Reopen only by
            // validated mount path and use that descriptor at every size.
            selected.extracted = Some(links::resolve(
                system_images()?,
                &selected.file,
                selected.group,
                selected.style,
                shortcut && flags & SHGFI_OVERLAYINDEX == 0,
            )?);
        }
        return Some(selected);
    };

    // The guard outlives every COM pointer. CreateInstance, Load,
    // GetIconLocation, Extract and final Release can all reenter SHELL32.
    IN_HANDLER.set(true);
    let _active = CallingHandler;
    let epoch = IMAGES.get().map_or(0, |images| images.handlers().epoch);
    let path = crate::path::absolute(path);
    let (object, wide) = activate(&class, &path).ok()?;
    let request =
        if opened { GIL_OPENICON } else { 0 } | if shortcut { GIL_FORSHORTCUT } else { 0 };
    let Some(location) = Location::get(&object, wide, request).ok()? else {
        // S_FALSE asks for the fallback, not another attempt to load %1.
        return Some(Selection::basic(file_location(
            &path, directory, opened, false,
        )));
    };
    if location.opaque() && flags & SHGFI_ICONLOCATION != 0 {
        return None;
    }
    let extracted = if flags & (SHGFI_ICON | SHGFI_SYSICONINDEX) != 0 {
        location
            .materialize(
                system_images()?,
                &object,
                Identity::Handler {
                    class,
                    file: path,
                    request,
                },
                shortcut && flags & SHGFI_OVERLAYINDEX == 0,
                epoch,
            )
            .ok()?
    } else {
        None
    };
    drop(object);
    if IMAGES
        .get()
        .is_some_and(|images| images.handlers().epoch != epoch)
    {
        return None;
    }
    let style = location.style();
    Some(Selection {
        file: location.name,
        group: location.index,
        style,
        extracted,
        epoch: Some(epoch),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    enum Received {
        Path(String),
        Object(ComPtr),
    }

    struct InitReceiver {
        iid: Guid,
        value: Mutex<Option<Received>>,
    }

    unsafe extern "win64" fn receiver_qi(
        this: *mut ComObj<InitReceiver>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_from_table(this, iid, out, &[(ComObj::inner(this).iid, this.cast())])
    }

    unsafe extern "win64" fn receive(
        this: *mut ComObj<InitReceiver>,
        input: *mut c_void,
        mode: u32,
    ) -> HRESULT {
        if input.is_null() || mode != 0 {
            return E_INVALIDARG;
        }
        let receiver = ComObj::inner(this);
        let value = if receiver.iid == IID_INIT_FILE {
            Received::Path(crate::strings::from_wide(input.cast()))
        } else {
            let Some(held) = ComPtr::retain(input) else {
                return E_FAIL;
            };
            Received::Object(held)
        };
        let mut captured = receiver.value.lock().unwrap_or_else(|e| e.into_inner());
        if captured.is_some() {
            return super::super::super::hresult_from_win32(1247); // ERROR_ALREADY_INITIALIZED
        }
        *captured = Some(value);
        S_OK
    }

    unsafe fn capture(path: LPCWSTR, iid: Guid) -> Received {
        static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
        let slots = register_vtable_once(&TABLE, || {
            [
                receiver_qi as *const () as usize,
                com_add_ref::<InitReceiver> as *const () as usize,
                com_release::<InitReceiver> as *const () as usize,
                receive as *const () as usize,
            ]
        });
        let obj = ComObj::new(
            slots,
            InitReceiver {
                iid,
                value: Mutex::new(None),
            },
        );
        let owner = ComPtr::from_raw(obj.cast()).unwrap();
        let initializer = query_interface(&owner, iid).unwrap();
        assert_eq!(initialize(&initializer, iid, path), Ok(()));
        let captured = ComObj::inner(obj).value.lock().unwrap().take().unwrap();
        drop(initializer);
        drop(owner);
        captured
    }

    #[test]
    fn modern_initializers_receive_a_path_shell_item_or_borrowed_read_only_stream() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("file.icons"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!("shell-handler-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let fixture = Fixture(root);
        let _mount =
            crate::path::tests::scoped_mount_for_test(r"Q:\shell-handler-test", &fixture.0);
        let path = r"Q:\shell-handler-test\file.icons";
        let source = fixture.0.join("file.icons");
        std::fs::write(&source, b"icon").unwrap();
        let file = to_wide_z(path);
        unsafe {
            let Received::Path(name) = capture(file.as_ptr(), IID_INIT_FILE) else {
                panic!("IInitializeWithFile received an interface")
            };
            assert_eq!(name, path);
            let Received::Object(item) = capture(file.as_ptr(), IID_INIT_ITEM) else {
                panic!("IInitializeWithItem received a string")
            };
            let mut name: LPWSTR = null_mut();
            let hr = com_call_slot_raw(
                item.as_ptr(),
                5,
                &[
                    super::super::super::SIGDN_FILESYSPATH as u64,
                    &mut name as *mut _ as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(crate::strings::from_wide(name), path);
            crate::misc::ole32::CoTaskMemFree(name.cast());

            let Received::Object(stream) = capture(file.as_ptr(), IID_INIT_STREAM) else {
                panic!("IInitializeWithStream received a string")
            };
            let mut data = [0u8; 4];
            let mut count = 0u32;
            let hr = com_call_slot_raw(
                stream.as_ptr(),
                3,
                &[data.as_mut_ptr() as u64, 4, &mut count as *mut _ as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!((data, count), (*b"icon", 4));
            let hr = com_call_slot_raw(stream.as_ptr(), 4, &[b"x".as_ptr() as u64, 1, 0]).unwrap()
                as HRESULT;
            assert_eq!(hr, STG_E_ACCESSDENIED);
            drop(stream);
            assert_eq!(std::fs::read(source).unwrap(), b"icon");
        }
    }

    #[test]
    fn handler_registration_accepts_only_a_nonzero_clsid() {
        let id = "{24B886EE-C075-456D-8CBB-0296B25228BC}";
        assert_eq!(
            class_id(id),
            Some(guid("24b886ee-c075-456d-8cbb-0296b25228bc").to_bytes())
        );
        for invalid in [
            "PortProbe.Handler",
            "24B886EE-C075-456D-8CBB-0296B25228BC",
            "{00000000-0000-0000-0000-000000000000}",
            "{ZZB886EE-C075-456D-8CBB-0296B25228BC}",
            r"C:\Windows\System32\shell32.dll",
        ] {
            assert_eq!(class_id(invalid), None);
        }
    }

    #[test]
    fn notifications_match_only_replayable_tokens_and_the_original_presentation() {
        let mut raw = [0u16; MAX_PATH];
        let units = to_wide_z("Opaque:Item");
        raw[..units.len()].copy_from_slice(&units);
        let mut location = Location {
            raw,
            wide: true,
            name: String::new(),
            index: 7,
            flags: GIL_NOTFILENAME | GIL_SHIELD,
        };
        let source = |request| Identity::Handler {
            class: [1; 16],
            file: r"Q:\sample.unit".into(),
            request,
        };
        let key = location.entry(source(GIL_OPENICON), false);
        assert!(key.matches_update("Opaque:Item", 7, GIL_NOTFILENAME));
        assert!(!key.matches_update("opaque:item", 7, GIL_NOTFILENAME));
        assert!(!key.matches_update("Opaque:Item", 8, GIL_NOTFILENAME));
        assert!(!key.matches_update("Opaque:Item", 7, 0));
        assert!(!key.matches_update("Opaque:Item", 7, GIL_NOTFILENAME | GIL_SIMULATEDOC));
        assert!(location.entry(source(0), false) != key);
        let folder = location.entry(Identity::Item(vec![0, 0]), false);
        assert!(!folder.matches_update("Opaque:Item", 7, GIL_NOTFILENAME));

        location.wide = false;
        location.raw[0] = u16::from_le_bytes(*b"ab");
        location.raw[1] = u16::from_le_bytes(*b"c\0");
        let ansi = location.entry(source(0), false);
        assert!(ansi.matches_update("abc", 7, GIL_NOTFILENAME));
        assert!(!ansi.matches_update("ab", 7, GIL_NOTFILENAME));
        location.raw[0] = 0x00ff;
        let binary = location.entry(source(0), false);
        assert!(!binary.matches_update("�", 7, GIL_NOTFILENAME));
        assert!(!binary.matches_update("ÿ", 7, GIL_NOTFILENAME));
    }

    #[test]
    fn extractor_cache_keys_include_the_provider_token_and_generation() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let images = ShellImages::initialize().unwrap();
            let start = images.entries.lock().unwrap().len();
            let epoch = images.handlers().epoch;
            let mut raw = null_mut();
            assert_eq!(
                make_extractor(IconSource::Shell(4), &IID_EXTRACT_W, &mut raw),
                S_OK
            );
            let ext = ComPtr::from_raw(raw).unwrap();
            let mut loc = Location::get(&ext, true, 0).unwrap().unwrap();
            assert_eq!((loc.name.as_str(), loc.index), (shell_dll().as_str(), -4));
            let source = Identity::Handler {
                class: [1; 16],
                file: r"Q:\one.unit".into(),
                request: 0,
            };

            loc.flags = GIL_SHIELD | GIL_FORCENOSHIELD;
            assert_eq!(loc.check_indexable(), Err(E_INVALIDARG));
            loc.flags = GIL_SHIELD;
            assert_eq!(loc.check_indexable(), Ok(()));
            assert!(loc.style().shield);
            loc.flags = GIL_DONTCACHE;
            assert!(matches!(
                loc.materialize(&images, &ext, source.clone(), false, epoch),
                Err(E_NOTIMPL)
            ));
            assert_eq!(images.entries.lock().unwrap().len(), start);
            loc.flags = 0;
            let (first, key) = loc
                .materialize(&images, &ext, source.clone(), false, epoch)
                .unwrap()
                .unwrap();
            assert_eq!(first as usize, start);
            let again = loc
                .materialize(&images, &ext, source.clone(), false, epoch)
                .unwrap()
                .unwrap();
            assert_eq!(again.0, first);
            assert!(again.1 == key);
            assert_eq!(images.entries.lock().unwrap().len(), start + 1);

            // Reuse the same valid Extract callback under distinct token
            // and provider identities. No private result can alias a file.
            loc.flags = GIL_NOTFILENAME;
            let (opaque, _) = loc
                .materialize(&images, &ext, source.clone(), false, epoch)
                .unwrap()
                .unwrap();
            assert_ne!(opaque, first);
            let (other, _) = loc
                .materialize(
                    &images,
                    &ext,
                    Identity::Handler {
                        class: [2; 16],
                        file: r"Q:\one.unit".into(),
                        request: 0,
                    },
                    false,
                    epoch,
                )
                .unwrap()
                .unwrap();
            assert_ne!(other, opaque);
            let file_index = images
                .resolve(&loc.name, loc.index, IconStyle::PLAIN, false)
                .unwrap();
            assert_ne!(file_index, first);
            let copied = images.copy_entry(first, SHGFI_SMALLICON, &key, "").unwrap();
            let (w, h) = icon_metrics(true);
            assert_eq!(
                cursor::icon_only_dimensions(copied.0),
                Some((w as u32, h as u32))
            );
            assert!(images.copy_entry(opaque, 0, &key, "").is_none());
            assert_eq!(reset_icons(&images), TRUE);
            assert!(images.copy_entry(first, 0, &key, "").is_none());
            assert!(matches!(
                loc.materialize(&images, &ext, source, false, epoch),
                Err(E_FAIL)
            ));
            assert_eq!(images.entries.lock().unwrap().len(), start);
        }
    }
}
