// Process-local .propdesc registration per Microsoft Learn, "Understanding
// the Property Description Schema", PSRegisterPropertySchema and related
// interfaces. The pinned Wine 12.0-rc2 DLL has stubs for registration.
// ABI from include/propsys.idl, Copyright 2009 Maarten Lankhorst.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::{
    file::{CreateFileW, GetFileSizeEx, GetFullPathNameW, ReadFile},
    process::{ExpandEnvironmentStringsW, GetLastError},
    threads::CloseHandle,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ptr::null_mut;

pub(super) mod enumeration;
mod reader;

const INPLACE_S_TRUNCATED: HRESULT = 0x0004_01a0;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as HRESULT;
const ERROR_RETRY_HR: HRESULT = 0x8007_04d5u32 as HRESULT;
const INVALID_DATA: HRESULT = 0x8007_000du32 as HRESULT;
const MISSING: HRESULT = 0x8007_0002u32 as HRESULT;
const MAX_SCHEMA_BYTES: usize = 16 * 1024 * 1024;

// Display rules are separate from canonical values. Formatting an
// enumerated number, a media duration or a file name must not change the
// stored PROPVARIANT or affect PropVariantChangeType.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Format {
    #[default]
    General,
    File,
    Boolean(&'static str, &'static str),
    Percentage,
    ByteSize,
    KBSize,
    SampleSize,
    Bitrate,
    SampleRate,
    FrameRate,
    Pixels,
    Dpi,
    Duration(Duration),
    DateTime(DateStyle, TimeStyle),
    Month,
    YearMonth,
    Year,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Duration {
    Minutes,
    Seconds,
    Millis,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum DateStyle {
    Short,
    Long,
    Hide,
    RelativeShort,
    RelativeLong,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) enum TimeStyle {
    Short,
    Long,
    Hide,
}

pub(super) struct Metadata {
    pub label: Option<String>,
    pub sort_alias: Option<String>,
    pub extra_aliases: Option<String>,
    pub related: BTreeMap<String, String>,
    pub invitation: Option<String>,
    pub type_flags: u32,
    pub view_flags: u32,
    pub search_flags: u32,
    pub column_index: u32,
    pub max_size: u32,
    pub width: u32,
    pub display: Option<i32>,
    pub format: Format,
    pub group: Option<u32>,
    pub sort: Option<u32>,
    pub relative: Option<u32>,
    pub aggregate: u32,
    pub condition: Option<u32>,
    pub operation: Option<u32>,
    pub enumeration: Option<Arc<enumeration::Enumeration>>,
    pub any: bool,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            label: None,
            sort_alias: None,
            extra_aliases: None,
            related: BTreeMap::new(),
            invitation: None,
            type_flags: 0x200,
            view_flags: 0,
            search_flags: 0,
            column_index: 0,
            max_size: 512,
            width: 20,
            display: None,
            format: Format::General,
            group: None,
            sort: None,
            relative: None,
            aggregate: 0,
            condition: None,
            operation: None,
            enumeration: None,
            any: true,
        }
    }
}

// The catalog retains one copy. A handed-out description or list owns a
// snapshot so replacing or unloading a schema cannot invalidate its names.
#[derive(Clone)]
pub(super) struct Description {
    pub canonical_name: Cow<'static, str>,
    pub fmtid: Guid,
    pub pid: u32,
    pub vt: u16,
    pub meta: Option<Arc<Metadata>>,
}

impl Description {
    pub fn builtin(desc: &BuiltinProperty) -> Self {
        Self {
            canonical_name: Cow::Borrowed(desc.canonical_name),
            fmtid: desc.fmtid,
            pid: desc.pid,
            vt: desc.vt,
            meta: None,
        }
    }

    pub fn accepts_any(&self) -> bool {
        self.meta.as_ref().is_some_and(|m| m.any)
    }

    pub fn view_flags(&self) -> u32 {
        self.meta.as_ref().map_or(0, |m| m.view_flags)
    }
}

struct File {
    path: String,
    entries: Vec<Description>,
}

#[derive(Default)]
struct Catalog {
    generation: u64,
    files: BTreeMap<String, File>,
}

fn catalog() -> std::sync::MutexGuard<'static, Catalog> {
    static CATALOG: OnceLock<Mutex<Catalog>> = OnceLock::new();
    CATALOG
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn find(predicate: impl Fn(&Description) -> bool) -> Option<Description> {
    catalog()
        .files
        .values()
        .flat_map(|file| &file.entries)
        .find(|d| predicate(d))
        .cloned()
}

pub(super) fn descriptions() -> Vec<Description> {
    let mut result: Vec<_> = SYSTEM_PROPERTIES.iter().map(Description::builtin).collect();
    result.extend(
        catalog()
            .files
            .values()
            .flat_map(|file| file.entries.iter().cloned()),
    );
    result
}

unsafe fn last_error() -> HRESULT {
    let status = GetLastError();
    if status == 0 {
        E_FAIL
    } else {
        (0x8007_0000 | (status & 0xffff)) as HRESULT
    }
}

unsafe fn path_name(path: LPCWSTR) -> Result<String, HRESULT> {
    if path.is_null() || path.read_unaligned() == 0 {
        return Err(E_INVALIDARG);
    }
    let mut expanded = vec![0u16; 32767];
    let n = ExpandEnvironmentStringsW(path, expanded.as_mut_ptr(), expanded.len() as u32);
    if n == 0 || n as usize > expanded.len() {
        return Err(E_INVALIDARG);
    }
    // A schema is a full path on a local guest volume. Do not open UNC
    // shares, device names, or a path relative to the current directory.
    if !(expanded[0] as u32 <= 0x7f && (expanded[0] as u8).is_ascii_alphabetic())
        || expanded[1] != b':' as u16
        || !matches!(expanded[2], 47 | 92)
    {
        return Err(E_INVALIDARG);
    }
    let mut absolute = vec![0u16; 32768];
    let n = GetFullPathNameW(
        expanded.as_ptr(),
        absolute.len() as u32,
        absolute.as_mut_ptr(),
        null_mut(),
    );
    if n == 0 || n as usize >= absolute.len() {
        return Err(E_INVALIDARG);
    }
    String::from_utf16(&absolute[..n as usize]).map_err(|_| E_INVALIDARG)
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

unsafe fn load(path: &str) -> Result<(Vec<Description>, bool), HRESULT> {
    let input = strings::to_wide_z(path);
    let raw = CreateFileW(input.as_ptr(), 0x8000_0000, 1, null_mut(), 3, 0, null_mut());
    if raw == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let handle = Handle(raw);
    let mut size = 0;
    if GetFileSizeEx(handle.0, &mut size) == FALSE {
        return Err(last_error());
    }
    let size = usize::try_from(size).map_err(|_| INVALID_DATA)?;
    if size > MAX_SCHEMA_BYTES {
        return Err(0x8007_00dfu32 as HRESULT); // ERROR_FILE_TOO_LARGE
    }
    let mut data = vec![0u8; size];
    let mut pos = 0;
    while pos < size {
        let mut count = 0;
        if ReadFile(
            handle.0,
            data.as_mut_ptr().add(pos).cast(),
            (size - pos) as u32,
            &mut count,
            null_mut(),
        ) == FALSE
        {
            return Err(last_error());
        }
        if count == 0 || count as usize > size - pos {
            return Err(INVALID_DATA);
        }
        pos += count as usize;
    }
    drop(handle);
    reader::parse(&data)
}

// Built-ins are immutable and take precedence. A failed entry is skipped
// without replacing another provider's description by name or PROPERTYKEY.
fn insert(
    files: &mut BTreeMap<String, File>,
    path: String,
    (mut entries, mut partial): (Vec<Description>, bool),
) -> HRESULT {
    let id = path.to_lowercase();
    let mut names = HashSet::new();
    let mut keys = HashSet::new();
    for d in SYSTEM_PROPERTIES {
        names.insert(d.canonical_name.to_ascii_lowercase());
        keys.insert((d.fmtid, d.pid));
    }
    for (other, file) in files.iter() {
        if *other == id {
            continue;
        }
        for d in &file.entries {
            names.insert(d.canonical_name.to_ascii_lowercase());
            keys.insert((d.fmtid, d.pid));
        }
    }
    entries.retain(|d| {
        let name = d.canonical_name.to_ascii_lowercase();
        let key = (d.fmtid, d.pid);
        if names.contains(&name) || keys.contains(&key) {
            partial = true;
            return false;
        }
        names.insert(name);
        keys.insert(key);
        true
    });
    if entries.is_empty() {
        return INVALID_DATA;
    }
    files.insert(id, File { path, entries });
    if partial {
        INPLACE_S_TRUNCATED
    } else {
        S_OK
    }
}

pub(super) unsafe fn register(path: LPCWSTR) -> HRESULT {
    let path = match path_name(path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let result = match load(&path) {
        Ok(v) => v,
        Err(hr) => {
            log::warn!("PSRegisterPropertySchema: could not load the guest schema ({hr:#x})");
            return hr;
        }
    };
    let hr = {
        let mut catalog = catalog();
        let hr = insert(&mut catalog.files, path, result);
        if hr >= 0 {
            catalog.generation = catalog.generation.wrapping_add(1);
        }
        hr
    };
    if hr != S_OK {
        log::warn!(
            "PSRegisterPropertySchema: duplicate or invalid property descriptions ({hr:#x})"
        );
    }
    hr
}

pub(super) unsafe fn unregister(path: LPCWSTR) -> HRESULT {
    let path = match path_name(path) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut catalog = catalog();
    if catalog.files.remove(&path.to_lowercase()).is_none() {
        return MISSING;
    }
    catalog.generation = catalog.generation.wrapping_add(1);
    S_OK
}

pub(super) unsafe fn refresh() -> HRESULT {
    if crate::misc::combase::current_apartment_id().is_none() {
        return CO_E_NOTINITIALIZED;
    }
    let (generation, paths) = {
        let c = catalog();
        (
            c.generation,
            c.files.values().map(|f| f.path.clone()).collect::<Vec<_>>(),
        )
    };
    // Never hold the catalog lock across guest file I/O. Commit the
    // snapshot only if no concurrent registration has changed the input.
    let mut files = BTreeMap::new();
    let mut hr = S_OK;
    for path in paths {
        let parsed = match load(&path) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let status = insert(&mut files, path, parsed);
        if status < 0 {
            return status;
        }
        if status != S_OK {
            hr = status;
        }
    }
    let mut c = catalog();
    if generation != c.generation {
        return ERROR_RETRY_HR;
    }
    c.files = files;
    c.generation = c.generation.wrapping_add(1);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, com_call_slot_raw, ComPtr};

    const XML: &str = r#"<schema xmlns="http://schemas.microsoft.com/windows/2006/propertydescription" schemaVersion="1.0">
        <propertyDescriptionList publisher="Example" product="Sample">
            <propertyDescription name="Example.Sample.Count" propID="37" formatID="{f9cbb9ef-f9bf-4cbb-b44a-8791b67b489a}">
                <searchInfo isColumn="true" isColumnSparse="false" columnIndexType="OnDisk" maxSize="8"/>
                <labelInfo label="Items &amp; folders" invitationText="Set count" sortDescription="LowestHighest"/>
                <typeInfo type="UInt32" isViewable="true" isQueryable="true" groupingRange="Dynamic" aggregationType="Sum"/>
                <displayInfo displayType="Number" defaultColumnWidth="17" alignment="Right" relativeDescriptionType="Count"/>
            </propertyDescription>
        </propertyDescriptionList>
    </schema>"#;

    fn listed(kind: &str, attrs: &str, entries: &str) -> String {
        XML.replace("UInt32", kind).replace(
            r#"<displayInfo displayType="Number" defaultColumnWidth="17" alignment="Right" relativeDescriptionType="Count"/>"#,
            &format!(r#"<displayInfo displayType="Enumerated">
                <enumeratedList {attrs}>{entries}</enumeratedList>
                </displayInfo>"#),
        )
    }

    #[test]
    fn schema_number_and_boolean_formats_validate_types_and_duration_precision() {
        let description = |kind: &str, display: &str, rule: &str| {
            let source = XML.replace("UInt32", kind).replace(
                r#"<displayInfo displayType="Number" defaultColumnWidth="17" alignment="Right" relativeDescriptionType="Count"/>"#,
                &format!(r#"<displayInfo displayType="{display}">{rule}</displayInfo>"#),
            );
            reader::parse(source.as_bytes())
        };
        for (kind, display, rule) in [
            ("UInt32", "Number", r#"<numberFormat formatAs="Duration"/>"#),
            (
                "UInt64",
                "Number",
                r#"<numberFormat formatAs="Duration" formatDurationAs="days"/>"#,
            ),
            ("UInt32", "Boolean", r#"<booleanFormat formatAs="YesNo"/>"#),
            (
                "DateTime",
                "DateTime",
                r#"<dateTimeFormat formatAs="Month"/>"#,
            ),
            (
                "Int32",
                "DateTime",
                r#"<dateTimeFormat formatAs="General"/>"#,
            ),
            ("Int32", "String", r#"<stringFormat formatAs="FilePath"/>"#),
        ] {
            assert!(description(kind, display, rule).is_err(), "{rule}");
        }
        unsafe {
            for (kind, display, rule, vt, n, expected) in [
                (
                    "UInt64",
                    "Number",
                    r#"<numberFormat formatAs="Duration" formatDurationAs="hh:mm:ss.fff"/>"#,
                    VT_UI8,
                    973_230_049_999u64,
                    "27:02:03.004",
                ),
                (
                    "UInt64",
                    "Number",
                    r#"<numberFormat formatAs="Duration" formatDurationAs="hh:mm"/>"#,
                    VT_UI8,
                    973_230_049_999,
                    "27:02",
                ),
                (
                    "UInt32",
                    "Number",
                    r#"<numberFormat formatAs="DPI"/>"#,
                    VT_UI4,
                    96,
                    "96 dpi",
                ),
                (
                    "Boolean",
                    "Boolean",
                    r#"<booleanFormat formatAs="OnOff"/>"#,
                    VT_BOOL,
                    0,
                    "Off",
                ),
                (
                    "Boolean",
                    "Boolean",
                    r#"<booleanFormat formatAs="TrueFalse"/>"#,
                    VT_BOOL,
                    0xffff,
                    "True",
                ),
                ("Boolean", "Boolean", "", VT_BOOL, 0xffff, "Yes"),
            ] {
                let (descs, partial) = description(kind, display, rule).unwrap();
                assert!(!partial);
                let pv = [vt as u64, n, 0];
                let mut out = null_mut();
                assert_eq!(
                    properties::format_alloc(Some(&descs[0]), pv.as_ptr().cast(), 0, &mut out),
                    S_OK
                );
                assert_eq!(strings::from_wide(out), expected);
                CoTaskMemFree(out.cast());
            }
        }
    }

    #[test]
    fn rejects_ambiguous_ranges_overflow_and_mismatched_display_information() {
        for (kind, choices) in [
            ("Byte", r#"<enum value="256" text="bad"/>"#),
            (
                "Int32",
                r#"<enum value="1" text="same"/><enum value="01" text="one"/>"#,
            ),
            ("String", r#"<enum value="unlabelled"/>"#),
            (
                "String",
                r#"<enum value="café" text="one"/><enum value="CAFÉ" text="two"/>"#,
            ),
            ("Double", r#"<enumRange minValue="0.5" text="half"/>"#),
            ("String", r#"<enumRange minValue="z" text="bad"/>"#),
            (
                "UInt32",
                r#"<enumRange minValue="4"/><enumRange minValue="3"/>"#,
            ),
            ("Int16", r#"<enumRange minValue="4" setValue="32768"/>"#),
            ("Double", r#"<enum value="NaN" text="bad"/>"#),
            ("UInt32", r#"<enum value="1" text="bad"><image/></enum>"#),
            (
                "UInt32",
                r#"<enum value="1" text="bad"><image res="a"/><image res="b"/></enum>"#,
            ),
        ] {
            assert!(
                reader::parse(listed(kind, "", choices).as_bytes()).is_err(),
                "{choices}"
            );
        }
        let unexpected =
            listed("Byte", "", r#"<enum value="1" text="one"/>"#).replace("Enumerated", "Number");
        assert!(reader::parse(unexpected.as_bytes()).is_err());
    }

    #[test]
    fn description_extensions_share_controlling_unknown_and_resolve_schema_relationships() {
        unsafe {
            let xml = listed("UInt32","",r#"<enum value="1" text="Single"><image res="Example.dll,-13"/></enum>"#)
                .replace("<labelInfo",r#"<aliasInfo sortByAlias="System.Size" additionalSortByAliases="prop:System.Title;-System.DateModified"/>
                <relatedPropertyInfo>
                    <relatedProperty relationshipName="System.RelatedProperty.Text" propertyName="System.Title"/>
                </relatedPropertyInfo>
                <labelInfo"#);
            let (mut parsed, partial) = reader::parse(xml.as_bytes()).unwrap();
            assert!(!partial);
            let alias = guid("f67104fc-2af9-46fd-b32d-243c1404f3d1");
            let related = guid("507393f4-2a3d-4a60-b59e-d9c75716c2dd");
            let image = guid("57d2eded-5062-400e-b107-5dae79fe57a6");
            let list_iid = guid("1f9fc1d0-c39b-4b26-817f-011967d3440e");
            let base = IID_IPropertyDescription;
            let mut raw = null_mut();
            assert_eq!(
                create_propdesc(parsed.pop().unwrap(), &alias, &mut raw),
                S_OK
            );
            let aliases = ComPtr::from_raw(raw).unwrap();
            let get = |source: &ComPtr, iid: &Guid| {
                let mut out = null_mut();
                assert_eq!(com_call_qi(source.as_ptr(), iid, &mut out), S_OK);
                ComPtr::from_raw(out).unwrap()
            };
            let primary = get(&aliases, &IID_IUnknown);
            let relations = get(&aliases, &related);
            let images = get(&relations, &image);
            for view in [&aliases, &relations, &images] {
                assert_eq!(get(view, &IID_IUnknown).as_ptr(), primary.as_ptr());
                assert_eq!(get(view, &base).as_ptr(), primary.as_ptr());
                assert_eq!(
                    get(view, &properties::metadata::IID_SEARCH).as_ptr(),
                    primary.as_ptr()
                );
            }
            drop(primary);
            let check_name = |source: &ComPtr, expected: &str| {
                let mut name = null_mut::<u16>();
                assert_eq!(
                    com_call_slot(source.as_ptr(), 4, (&raw mut name) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(name), expected);
                CoTaskMemFree(name.cast());
            };
            check_name(&aliases, "Example.Sample.Count");
            assert_eq!(
                com_call_slot(
                    aliases.as_ptr(),
                    24,
                    (&raw const base) as u64,
                    (&raw mut raw) as u64,
                    0
                ),
                S_OK
            );
            check_name(&ComPtr::from_raw(raw).unwrap(), "System.Size");
            assert_eq!(
                com_call_slot(
                    aliases.as_ptr(),
                    25,
                    (&raw const list_iid) as u64,
                    (&raw mut raw) as u64,
                    0
                ),
                S_OK
            );
            let list = ComPtr::from_raw(raw).unwrap();
            drop(aliases);
            assert_eq!(
                com_call_slot(
                    list.as_ptr(),
                    4,
                    1,
                    (&raw const base) as u64,
                    (&raw mut raw) as u64
                ),
                S_OK
            );
            check_name(&ComPtr::from_raw(raw).unwrap(), "System.DateModified");
            let rel = strings::to_wide_z("system.relatedproperty.text");
            assert_eq!(
                com_call_slot(
                    relations.as_ptr(),
                    24,
                    rel.as_ptr() as u64,
                    (&raw const base) as u64,
                    (&raw mut raw) as u64
                ),
                S_OK
            );
            check_name(&ComPtr::from_raw(raw).unwrap(), "System.Title");
            let absent = strings::to_wide_z("System.RelatedProperty.None");
            assert_eq!(
                com_call_slot(
                    relations.as_ptr(),
                    24,
                    absent.as_ptr() as u64,
                    (&raw const base) as u64,
                    (&raw mut raw) as u64
                ),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(raw.is_null());
            drop(relations);
            let mut reference = 1usize as *mut u16;
            let missing = [VT_UI4 as u64, 2, 0];
            assert_eq!(
                com_call_slot(
                    images.as_ptr(),
                    24,
                    missing.as_ptr() as u64,
                    (&raw mut reference) as u64,
                    0
                ),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(reference.is_null());
            let value = [VT_UI4 as u64, 1, 0];
            assert_eq!(
                com_call_slot(
                    images.as_ptr(),
                    24,
                    value.as_ptr() as u64,
                    (&raw mut reference) as u64,
                    0
                ),
                S_OK
            );
            drop(images);
            assert_eq!(strings::from_wide(reference), "Example.dll,-13");
            CoTaskMemFree(reference.cast());

            for invalid in [
                xml.replace(r#"sortByAlias="System.Size""#,r#"sortByAlias="bad""#),
                xml.replace("prop:System.Title;-System.DateModified","System.Title"),
                xml.replace("</relatedPropertyInfo>",r#"<relatedProperty relationshipName="system.relatedproperty.text" propertyName="System.Size"/></relatedPropertyInfo>"#),
            ] {
                assert!(reader::parse(invalid.as_bytes()).is_err());
            }
        }
    }

    #[test]
    fn typed_schema_lists_hold_values_images_and_labels_after_release() {
        unsafe {
            let xml = listed(
                "String",
                r#"defaultText="Other""#,
                r#"
                <enum value="A" text="Alpha"><image res="Sample.dll,-17"/></enum>
                <enum value="B" text="Bravo"/>"#,
            );
            let (mut parsed, partial) = reader::parse(xml.as_bytes()).unwrap();
            assert!(!partial);
            let mut obj = null_mut();
            assert_eq!(
                create_propdesc(parsed.remove(0), &IID_IPropertyDescription, &mut obj),
                S_OK
            );
            let owner = ComPtr::from_raw(obj).unwrap();
            let desc = owner.as_ptr();
            let mut number = 0u32;
            assert_eq!(
                com_call_slot(desc, 11, (&raw mut number) as u64, 0, 0),
                S_OK
            );
            assert_eq!(number, 4);
            let mut text = null_mut::<u16>();
            for (value, expected) in [("A", "Alpha"), ("B", "Bravo"), ("C", "Other")] {
                let units = strings::to_wide_z(value);
                let pv = [VT_LPWSTR as u64, units.as_ptr() as u64, 0];
                assert_eq!(
                    com_call_slot(desc, 22, pv.as_ptr() as u64, 0, (&raw mut text) as u64),
                    S_OK
                );
                assert_eq!(strings::from_wide(text), expected);
                CoTaskMemFree(text.cast());
            }
            let iid_list = guid("a99400f4-3d84-4557-94ba-1242fb2cc9a6");
            let iid_type = guid("9b6e051c-5ddd-4321-9070-fe2acb55e794");
            assert_eq!(
                com_call_slot(
                    desc,
                    20,
                    (&raw const iid_list) as u64,
                    (&raw mut obj) as u64,
                    0
                ),
                S_OK
            );
            drop(owner);
            let list = ComPtr::from_raw(obj).unwrap();
            assert_eq!(
                com_call_slot(list.as_ptr(), 3, (&raw mut number) as u64, 0, 0),
                S_OK
            );
            assert_eq!(number, 2);
            let b = strings::to_wide_z("B");
            let pv = [VT_LPWSTR as u64, b.as_ptr() as u64, 0];
            assert_eq!(
                com_call_slot(
                    list.as_ptr(),
                    6,
                    pv.as_ptr() as u64,
                    (&raw mut number) as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(number, 1);
            assert_eq!(
                com_call_slot(
                    list.as_ptr(),
                    4,
                    0,
                    (&raw const iid_type) as u64,
                    (&raw mut obj) as u64
                ),
                S_OK
            );
            drop(list);
            let item = ComPtr::from_raw(obj).unwrap();
            assert_eq!(
                com_call_slot(item.as_ptr(), 3, (&raw mut number) as u64, 0, 0),
                S_OK
            );
            assert_eq!(number, 0);
            for (slot, label) in [(7, "Alpha"), (8, "Sample.dll,-17")] {
                assert_eq!(
                    com_call_slot(item.as_ptr(), slot, (&raw mut text) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(text), label);
                CoTaskMemFree(text.cast());
            }
            let mut raw = [0xccu8; 25];
            let out = raw.as_mut_ptr().add(1);
            assert_eq!(
                com_call_slot(item.as_ptr(), 5, out as u64, 0, 0),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!(com_call_slot(item.as_ptr(), 4, out as u64, 0, 0), S_OK);
            assert_eq!(pv_vt(out), VT_LPWSTR);
            drop(item);
            assert_eq!(
                strings::from_wide(out.add(8).cast::<LPCWSTR>().read_unaligned()),
                "A"
            );
            assert_eq!(PropVariantClear(out), S_OK);
        }
    }

    #[test]
    fn canonical_tree_removes_ancestors_and_preserves_nonancestor_prefixes() {
        unsafe {
            let xml = XML
                .replace(
                    r#"type="UInt32""#,
                    r#"type="String" isTreeProperty="true" multipleValues="true""#,
                )
                .replace(r#"displayType="Number""#, r#"displayType="String""#);
            let (parsed, partial) = reader::parse(xml.as_bytes()).unwrap();
            assert!(!partial);
            let desc = &parsed[0];
            let mut owned = OwnedPropVariant { raw: [0; 24] };
            let value = owned.raw.as_mut_ptr();
            let input =
                strings::to_wide_z(" A / B // C ; A ; A / B; A /B/C / ; ///; AB/C; A/D; Aardvark ");
            assert_eq!(InitPropVariantFromString(input.as_ptr(), value), S_OK);
            assert_eq!(canonical::check(desc, value), S_FALSE);
            assert_eq!(canonical::coerce(Ok(desc), value), S_OK);
            assert_eq!(canonical::check(desc, value), S_OK);
            let mut result = null_mut();
            assert_eq!(PropVariantToStringAlloc(value, &mut result), S_OK);
            assert_eq!(strings::from_wide(result), "A/B/C; AB/C; A/D; Aardvark");
            CoTaskMemFree(result.cast());
        }
    }

    #[test]
    fn multivalue_enumerations_filter_and_format_scalar_elements() {
        unsafe {
            for (kind, choices, expected) in [
                (
                    "String",
                    r#"<enum value="a" text="Alpha"/><enum value="b" text="Bravo"/>"#,
                    "Alpha; Bravo",
                ),
                (
                    "UInt32",
                    r#"<enum value="2" text="Two"/><enum value="5" text="Five"/>"#,
                    "Five; Two; Five",
                ),
            ] {
                let xml = listed(kind, "", choices)
                    .replace("<typeInfo ", r#"<typeInfo multipleValues="true" "#);
                let (parsed, partial) = reader::parse(xml.as_bytes()).unwrap();
                assert!(!partial);
                let desc = &parsed[0];
                let mut owned = OwnedPropVariant { raw: [0; 24] };
                let value = owned.raw.as_mut_ptr();
                let init = if kind == "String" {
                    let input = strings::to_wide_z("A; ignored; b; b");
                    InitPropVariantFromString(input.as_ptr(), value)
                } else {
                    let numbers = [5u32, 11, 2, 5, 3];
                    InitPropVariantFromUInt32Vector(numbers.as_ptr(), numbers.len() as u32, value)
                };
                assert_eq!(init, S_OK);
                assert_eq!(canonical::check(desc, value), S_FALSE);
                assert_eq!(canonical::coerce(Ok(desc), value), S_OK);
                assert_eq!(canonical::check(desc, value), S_OK);
                let mut text = null_mut();
                assert_eq!(
                    properties::format_alloc(Some(desc), value, 0, &mut text),
                    S_OK
                );
                assert_eq!(strings::from_wide(text), expected);
                CoTaskMemFree(text.cast());
                assert_eq!(PropVariantClear(value), S_OK);
                let init = if kind == "String" {
                    let input = strings::to_wide_z("bad; unknown");
                    InitPropVariantFromString(input.as_ptr(), value)
                } else {
                    InitPropVariantFromUInt32Vector([4u32, 3].as_ptr(), 2, value)
                };
                assert_eq!(init, S_OK);
                assert_eq!(canonical::coerce(Ok(desc), value), S_OK);
                assert_eq!(pv_vt(value), VT_EMPTY);
            }
        }
    }

    #[test]
    fn enumerated_display_prefers_the_value_over_a_default_and_uses_inclusive_minima() {
        unsafe {
            let xml = listed(
                "Int16",
                r#"defaultText="Unused" useValueForDefault="true""#,
                r#"
                <enumRange minValue="-5" setValue="-4" text="Below"/>
                <enumRange minValue="0" setValue="42" text="Above"/>"#,
            );
            let (parsed, partial) = reader::parse(xml.as_bytes()).unwrap();
            assert!(!partial);
            for (v, expected) in [
                (-6, "-6"),
                (-5, "Below"),
                (-1, "Below"),
                (0, "Above"),
                (42, "Above"),
            ] {
                let value = [VT_I2 as u64, v as u64, 0];
                let mut text = null_mut();
                assert_eq!(
                    properties::format_alloc(Some(&parsed[0]), value.as_ptr().cast(), 0, &mut text),
                    S_OK
                );
                assert_eq!(strings::from_wide(text), expected);
                CoTaskMemFree(text.cast());
            }
        }
    }

    #[test]
    fn rejects_wrong_namespace_duplicate_fields_and_malformed_schema() {
        for bad in [
            XML.replace("xmlns=", "other="),
            XML.replace("schemaVersion=\"1.0\"", "schemaVersion=\"0\""),
            XML.replace("propID=\"37\"", "propID=\"1\""),
            XML.replace("UInt32", "UnsupportedType"),
            XML.replace("<labelInfo", "<labelInfo/><labelInfo"),
            XML.replace("</schema>", "</wrong>"),
            XML.replace("Example.Sample.Count", "System.Title"),
            format!("<!DOCTYPE schema>{XML}"),
        ] {
            assert!(reader::parse(bad.as_bytes()).is_err());
        }
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(XML.encode_utf16().flat_map(u16::to_le_bytes));
        let (desc, partial) = reader::parse(&utf16).unwrap();
        assert_eq!(desc.len(), 1);
        assert!(!partial);
        assert_eq!(desc[0].vt, VT_UI4);
        assert_eq!(
            desc[0].meta.as_ref().unwrap().label.as_deref(),
            Some("Items & folders")
        );
    }

    #[test]
    fn partial_schema_keeps_good_entries_and_rejects_duplicate_names_and_keys() {
        let xml = XML.replace("</propertyDescriptionList>", r#"
            <propertyDescription name="Example.Sample.Skip" propID="1" formatID="{f9cbb9ef-f9bf-4cbb-b44a-8791b67b489a}"/>
            <propertyDescription name="Example.Sample.Other" propID="37" formatID="{f9cbb9ef-f9bf-4cbb-b44a-8791b67b489a}"/>
            </propertyDescriptionList>"#);
        let parsed = reader::parse(xml.as_bytes()).unwrap();
        assert!(parsed.1);
        let mut local = BTreeMap::new();
        assert_eq!(
            insert(&mut local, "schema".into(), parsed),
            INPLACE_S_TRUNCATED
        );
        assert_eq!(local["schema"].entries.len(), 1);
        let duplicate = reader::parse(XML.replace("37", "39").as_bytes()).unwrap();
        assert_eq!(insert(&mut local, "other".into(), duplicate), INVALID_DATA);
        assert_eq!(local.len(), 1);
        assert_eq!(local["schema"].entries[0].pid, 37);
    }

    #[test]
    fn description_snapshot_survives_unload_and_serves_metadata_and_edit_invitations() {
        unsafe {
            let iid = properties::metadata::IID_SEARCH.to_bytes();
            let mut out = null_mut();
            assert_eq!(PSRegisterPropertySchema(std::ptr::null()), E_INVALIDARG);
            assert_eq!(
                PSRegisterPropertySchema(strings::to_wide_z("relative.propdesc").as_ptr()),
                E_INVALIDARG
            );
            let parsed = reader::parse(XML.as_bytes()).unwrap();
            let name = strings::to_wide_z("Example.Sample.Count");
            let file = r"C:\Properties\SchemaTest.propdesc";
            let path = strings::to_wide_z(file);
            let full = path_name(path.as_ptr()).unwrap();
            struct Cleanup(String);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    catalog().files.remove(&self.0);
                }
            }
            let _cleanup = Cleanup(full.to_lowercase());
            assert_eq!(insert(&mut catalog().files, full, parsed), S_OK);
            let mut key = [0u8; 21];
            let pk = key.as_mut_ptr().add(1);
            assert_eq!(PSGetPropertyKeyFromName(name.as_ptr(), pk), S_OK);
            assert_eq!(read_pkey(pk).unwrap().pid, 37);
            assert_eq!(PSGetPropertyDescription(pk, iid.as_ptr(), &mut out), S_OK);
            let owner = ComPtr::from_raw(out).unwrap();
            let desc = owner.as_ptr();
            assert_eq!(PSUnregisterPropertySchema(path.as_ptr()), S_OK);
            assert_eq!(PSUnregisterPropertySchema(path.as_ptr()), MISSING);
            assert_eq!(
                PSGetPropertyDescriptionByName(name.as_ptr(), iid.as_ptr(), &mut out),
                TYPE_E_ELEMENTNOTFOUND
            );
            assert!(out.is_null());

            for (slot, expected) in [
                (9, 2),
                (10, 17),
                (11, 1),
                (12, 2),
                (13, 3),
                (14, 3),
                (16, 2),
                (18, 2),
                (24, 2),
                (25, 1),
                (27, 8),
            ] {
                let mut value = u32::MAX;
                assert_eq!(
                    com_call_slot(desc, slot, (&raw mut value) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(value, expected, "slot {slot}");
            }
            let mut first = null_mut::<u16>();
            let mut second = null_mut::<u16>();
            for (slot, expected) in [
                (6, "Items & folders"),
                (7, "Set count"),
                (26, "Example.Sample.Count"),
            ] {
                assert_eq!(
                    com_call_slot(desc, slot, (&raw mut first) as u64, 0, 0),
                    S_OK
                );
                assert_eq!(strings::from_wide(first), expected);
                CoTaskMemFree(first.cast());
            }
            let width = [VT_UI4 as u64, 9, 0];
            let height = [VT_UI4 as u64, 32, 0];
            assert_eq!(
                com_call_slot_raw(
                    desc,
                    15,
                    &[
                        width.as_ptr() as u64,
                        height.as_ptr() as u64,
                        (&raw mut first) as u64,
                        (&raw mut second) as u64
                    ]
                ),
                Some(S_OK as u64)
            );
            assert_eq!(strings::from_wide(first), "Smaller");
            assert_eq!(strings::from_wide(second), "Larger");
            CoTaskMemFree(first.cast());
            CoTaskMemFree(second.cast());
            let empty = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    desc,
                    22,
                    empty.as_ptr() as u64,
                    0x800,
                    (&raw mut first) as u64
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(first), "Set count");
            CoTaskMemFree(first.cast());
            assert_eq!(
                com_call_slot(
                    desc,
                    22,
                    width.as_ptr() as u64,
                    0x2001,
                    (&raw mut first) as u64
                ),
                S_OK
            );
            assert_eq!(strings::from_wide(first), "Items & folders: 9");
            CoTaskMemFree(first.cast());
        }
    }
}
