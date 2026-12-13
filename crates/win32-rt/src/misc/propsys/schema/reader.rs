// Microsoft Learn property description XML, schemaVersion 1.0. Attribute
// mappings per Wine 12.0-rc2 include/propsys.idl (Copyright 2009 Maarten
// Lankhorst) and include/structuredquerycondition.idl.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::enumeration::{Entry, Enumeration, Rule, Scalar};
use super::*;
use crate::misc::webservices::xml::{decode_xml_bytes, parse_xml_events, ParsedAttr, XmlEvent};

const NAMESPACE: &str = "http://schemas.microsoft.com/windows/2006/propertydescription";

type Attrs = BTreeMap<String, String>;

fn attributes(source: Vec<ParsedAttr>) -> Option<Attrs> {
    let mut attrs = Attrs::new();
    for a in source {
        if a.is_xmlns {
            continue;
        }
        if !a.prefix.is_empty()
            || !a.ns.is_empty()
            || a.value.contains('\0')
            || attrs.insert(a.local_name, a.value).is_some()
        {
            return None;
        }
    }
    Some(attrs)
}

fn boolean(attrs: &mut Attrs, name: &str, default: bool) -> Option<bool> {
    Some(match attrs.remove(name).as_deref() {
        Some("true" | "1") => true,
        Some("false" | "0") => false,
        None => default,
        _ => return None,
    })
}

fn number(attrs: &mut Attrs, name: &str, default: u32) -> Option<u32> {
    match attrs.remove(name) {
        Some(value) => value.parse().ok(),
        None => Some(default),
    }
}

fn enumeration(attrs: &mut Attrs, name: &str, names: &[&str]) -> Option<Option<u32>> {
    match attrs.remove(name) {
        None => Some(None),
        Some(value) => names
            .iter()
            .position(|s| *s == value)
            .map(|i| Some(i as u32)),
    }
}

fn label(value: String) -> Option<String> {
    if !value.starts_with('@') {
        return Some(value);
    }
    let source = strings::to_wide_z(&value);
    let mut resolved = vec![0u16; 65536];
    let hr = unsafe {
        crate::misc::shlwapi::SHLoadIndirectString(
            source.as_ptr(),
            resolved.as_mut_ptr(),
            resolved.len() as u32,
            null_mut(),
        )
    };
    if hr < 0 {
        return None;
    }
    String::from_utf16(&resolved[..resolved.iter().position(|&c| c == 0)?]).ok()
}

fn type_info(meta: &mut Metadata, a: &mut Attrs) -> Option<u16> {
    let kind = a.remove("type");
    let kind = kind.as_deref().unwrap_or("Any");
    meta.any = kind == "Any";
    let mut vt = match kind {
        "Any" | "Null" => VT_NULL,
        "String" => VT_LPWSTR,
        "Boolean" => VT_BOOL,
        "Byte" => VT_UI1,
        "Buffer" => VT_VECTOR | VT_UI1,
        "Int16" => VT_I2,
        "UInt16" => VT_UI2,
        "Int32" => VT_I4,
        "UInt32" => VT_UI4,
        "Int64" => VT_I8,
        "UInt64" => VT_UI8,
        "Double" => VT_R8,
        "DateTime" => VT_FILETIME,
        "Guid" => VT_CLSID,
        "Blob" => VT_BLOB,
        "Stream" => 66,
        "Clipboard" => 71,
        "Object" => 13,
        _ => return None,
    };
    let innate = boolean(a, "isInnate", false)?;
    let purge = boolean(a, "canBePurged", !innate)?;
    if !innate && !purge {
        return None;
    }
    meta.type_flags = if innate { PDTF_ISINNATE } else { 0 };
    if purge {
        meta.type_flags |= 0x200;
    }
    if boolean(a, "multipleValues", false)? {
        if matches!(vt, VT_NULL | VT_BLOB | 13 | 66) || vt & VT_VECTOR != 0 {
            return None;
        }
        vt |= VT_VECTOR;
        meta.type_flags |= PDTF_MULTIPLEVALUES;
    }
    for (attr, bit) in [
        ("isGroup", 4),
        ("isTreeProperty", 0x20),
        ("includeInFullTextQuery", 0x40),
        ("isViewable", 0x80),
        ("isQueryable", 0x100),
        ("searchRawValue", 0x400),
    ] {
        if boolean(a, attr, false)? {
            meta.type_flags |= bit;
        }
    }
    if meta.type_flags & 0x80 == 0 {
        meta.type_flags &= !0x100;
    }
    meta.group = enumeration(
        a,
        "groupingRange",
        &[
            "Discrete",
            "Alphanumeric",
            "Size",
            "Dynamic",
            "Date",
            "Percent",
            "Enumerated",
        ],
    )?;
    meta.aggregate = enumeration(
        a,
        "aggregationType",
        &[
            "Default",
            "First",
            "Sum",
            "Average",
            "DateRange",
            "Union",
            "Maximum",
            "Minimum",
        ],
    )?
    .unwrap_or(0);
    meta.condition = enumeration(
        a,
        "conditionType",
        &["None", "String", "Size", "DateTime", "Boolean", "Number"],
    )?;
    meta.operation = enumeration(
        a,
        "defaultOperation",
        &["Equal", "NotEqual", "LessThan", "GreaterThan", "Contains"],
    )?
    .map(|index| [1, 2, 3, 4, 9][index as usize]);
    Some(vt)
}

struct EnumElement {
    ranged: bool,
    attrs: Attrs,
    image: Option<String>,
}

struct EnumElements {
    attrs: Attrs,
    entries: Vec<EnumElement>,
}

impl EnumElements {
    fn compile(mut self, vt: u16) -> Option<Enumeration> {
        let default_text = match self.attrs.remove("defaultText") {
            Some(s) => Some(label(s)?),
            None => None,
        };
        let use_value = boolean(&mut self.attrs, "useValueForDefault", false)?;
        if !self.attrs.is_empty() {
            return None;
        }
        let mut entries: Vec<Entry> = Vec::with_capacity(self.entries.len());
        let mut seen = HashSet::new();
        for element in self.entries {
            let mut a = element.attrs;
            let text = match a.remove("text") {
                Some(s) => Some(label(s)?),
                None if element.ranged => None,
                _ => return None,
            };
            let previous = entries.last().map(|e| &e.rule);
            let rule = if element.ranged {
                if matches!(vt, VT_LPWSTR | VT_BOOL) {
                    return None;
                }
                // enumRange uses xs:integer boundaries, even when
                // the underlying property is a floating-point value.
                let boundary = |text: String| {
                    let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
                    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                        return None;
                    }
                    Scalar::parse(vt, text)
                };
                let min = boundary(a.remove("minValue")?)?;
                if let Some(Rule::Range { min: last, .. }) = previous {
                    if !last.less(&min) {
                        return None;
                    }
                }
                let set = match a.remove("setValue") {
                    Some(s) => Some(boundary(s)?),
                    None => None,
                };
                Rule::Range { min, set }
            } else {
                if matches!(previous, Some(Rule::Range { .. })) {
                    return None;
                }
                let value = Scalar::parse(vt, a.remove("value")?)?;
                let identity = match &value {
                    Scalar::Text(s) => s.clone(),
                    Scalar::Number(n) => n.to_string(),
                    Scalar::Double(n) if *n == 0.0 => String::from("0"),
                    Scalar::Double(n) => n.to_string(),
                };
                if !seen.insert(folded_name(&identity).collect::<Vec<_>>()) {
                    return None;
                }
                Rule::Discrete(value)
            };
            if !a.is_empty() {
                return None;
            }
            entries.push(Entry {
                rule,
                text,
                image: element.image,
            });
        }
        Some(Enumeration {
            vt,
            entries,
            default_text,
            use_value,
        })
    }
}

// Microsoft Learn, property description schema displayInfo, stringFormat,
// booleanFormat, numberFormat and dateTimeFormat. Reject combinations
// whose documented property type is different from this column.
fn display_format(vt: u16, display: Option<i32>, rule: Option<(String, Attrs)>) -> Option<Format> {
    let Some((element, mut attrs)) = rule else {
        return Some(if vt == VT_BOOL && display.unwrap_or(2) == 2 {
            Format::Boolean("Yes", "No")
        } else {
            Format::General
        });
    };
    let kind = attrs.remove("formatAs");
    let kind = kind.as_deref();
    let output = match (display.unwrap_or(0), element.as_str()) {
        (0, "stringFormat") => match kind.unwrap_or("General") {
            "General" => Format::General,
            "FileName" | "FilePath" if vt == VT_LPWSTR => Format::File,
            _ => return None,
        },
        (2, "booleanFormat") if vt == VT_BOOL => match kind.unwrap_or("YesNo") {
            "YesNo" => Format::Boolean("Yes", "No"),
            "OnOff" => Format::Boolean("On", "Off"),
            "TrueFalse" => Format::Boolean("True", "False"),
            _ => return None,
        },
        (1, "numberFormat") => match (kind.unwrap_or("General"), vt) {
            ("General", _) => Format::General,
            ("Percentage", VT_UI4) => Format::Percentage,
            ("ByteSize", VT_UI8) => Format::ByteSize,
            ("KBSize", VT_UI8) => Format::KBSize,
            ("SampleSize", VT_UI4) => Format::SampleSize,
            ("Bitrate" | "BitRate", VT_UI4) => Format::Bitrate,
            ("SampleRate", VT_UI4) => Format::SampleRate,
            ("FrameRate", VT_UI4) => Format::FrameRate,
            ("Pixels", VT_UI4) => Format::Pixels,
            ("DPI", VT_UI4) => Format::Dpi,
            ("Duration", VT_UI8) => Format::Duration(
                match attrs
                    .remove("formatDurationAs")
                    .as_deref()
                    .unwrap_or("hh:mm:ss")
                {
                    "hh:mm" => Duration::Minutes,
                    "hh:mm:ss" => Duration::Seconds,
                    "hh:mm:ss.fff" => Duration::Millis,
                    _ => return None,
                },
            ),
            _ => return None,
        },
        (3, "dateTimeFormat") => match (kind.unwrap_or("General"), vt) {
            ("General", VT_FILETIME) => {
                let date = match attrs
                    .remove("formatDateAs")
                    .as_deref()
                    .unwrap_or("ShortDate")
                {
                    "ShortDate" => DateStyle::Short,
                    "LongDate" => DateStyle::Long,
                    "HideDate" => DateStyle::Hide,
                    "RelativeShortDate" => DateStyle::RelativeShort,
                    "RelativeLongDate" => DateStyle::RelativeLong,
                    _ => return None,
                };
                let time = match attrs
                    .remove("formatTimeAs")
                    .as_deref()
                    .unwrap_or("ShortTime")
                {
                    "ShortTime" => TimeStyle::Short,
                    "LongTime" => TimeStyle::Long,
                    "HideTime" => TimeStyle::Hide,
                    _ => return None,
                };
                Format::DateTime(date, time)
            }
            ("Month", VT_I4) => Format::Month,
            ("YearMonth", VT_I4) => Format::YearMonth,
            ("Year", VT_I4) => Format::Year,
            _ => return None,
        },
        _ => return None,
    };
    attrs.is_empty().then_some(output)
}

fn canonical(name: &str) -> bool {
    name.len() <= 64
        && name.contains('.')
        && name.split('.').all(|part| {
            part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

fn alias_list(text: &str) -> bool {
    if !text
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("prop:"))
    {
        return false;
    }
    let mut any = false;
    for entry in text[5..]
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Ok((name, _)) = properties::entry_flags(entry) else {
            return false;
        };
        if !canonical(name) {
            return false;
        }
        any = true;
    }
    any
}

fn description(
    mut identity: Attrs,
    fields: BTreeMap<String, Attrs>,
    choices: Option<EnumElements>,
    rule: Option<(String, Attrs)>,
    related: BTreeMap<String, String>,
) -> Option<Description> {
    let name = identity.remove("name")?;
    let id = identity.remove("formatID")?;
    let pid: u32 = identity.remove("propID")?.parse().ok()?;
    if pid < 2
        || !canonical(&name)
        || !identity.is_empty()
        || name
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("System."))
    {
        return None;
    }
    if id.len() != GUID_STR_LEN || !id.is_ascii() {
        return None;
    }
    let fmtid = parse_braced_guid_u16(&id.encode_utf16().collect::<Vec<_>>())?;
    let mut vt = VT_NULL;
    let mut meta = Metadata {
        related,
        ..Metadata::default()
    };
    for (field, mut a) in fields {
        match field.as_str() {
            "relatedPropertyInfo" => {}
            "aliasInfo" => {
                if let Some(name) = a.remove("sortByAlias") {
                    if !canonical(&name) {
                        return None;
                    }
                    meta.sort_alias = Some(name);
                }
                if let Some(list) = a.remove("additionalSortByAliases") {
                    if !alias_list(&list) {
                        return None;
                    }
                    meta.extra_aliases = Some(list);
                }
            }
            "typeInfo" => vt = type_info(&mut meta, &mut a)?,
            "labelInfo" => {
                if let Some(s) = a.remove("label") {
                    meta.label = Some(label(s)?);
                }
                if let Some(s) = a.remove("invitationText") {
                    meta.invitation = Some(label(s)?);
                }
                if boolean(&mut a, "hideLabel", false)? {
                    meta.view_flags |= 0x200;
                }
                meta.sort = enumeration(
                    &mut a,
                    "sortDescription",
                    &[
                        "General",
                        "AToZ",
                        "LowestHighest",
                        "SmallestLargest",
                        "OldestNewest",
                    ],
                )?;
            }
            "searchInfo" => {
                let column = boolean(&mut a, "isColumn", false)?;
                let sparse = boolean(&mut a, "isColumnSparse", true)?;
                let inverted = boolean(&mut a, "inInvertedIndex", false)?;
                meta.search_flags =
                    u32::from(inverted) | u32::from(column) << 1 | u32::from(column && sparse) << 2;
                meta.max_size = number(&mut a, "maxSize", 512)?;
                meta.column_index = enumeration(
                    &mut a,
                    "columnIndexType",
                    &[
                        "NotIndexed",
                        "OnDisk",
                        "OnDemand",
                        "OnDiskAll",
                        "OnDiskVector",
                    ],
                )?
                .map_or(if column { 3 } else { 0 }, |n| [0, 1, 3, 4, 5][n as usize]);
            }
            "displayInfo" => {
                meta.width = number(&mut a, "defaultColumnWidth", 20)?;
                meta.display = enumeration(
                    &mut a,
                    "displayType",
                    &["String", "Number", "Boolean", "DateTime", "Enumerated"],
                )?
                .map(|n| n as i32);
                meta.view_flags |=
                    enumeration(&mut a, "alignment", &["Left", "Center", "Right"])?.unwrap_or(0);
                meta.relative = enumeration(
                    &mut a,
                    "relativeDescriptionType",
                    &[
                        "General", "Date", "Size", "Count", "Revision", "Length", "Duration",
                        "Speed", "Rate", "Rating", "Priority",
                    ],
                )?;
                if enumeration(&mut a, "defaultSortDirection", &["Ascending", "Descending"])?
                    == Some(1)
                {
                    meta.view_flags |= 0x10;
                }
            }
            _ => return None,
        }
        // Reject unsupported metadata on this entry rather than claim that
        // Windows can retrieve an option that was silently dropped.
        if !a.is_empty() {
            return None;
        }
    }
    meta.format = display_format(vt, meta.display, rule)?;
    if let Some(choices) = choices {
        if meta.display != Some(4) {
            return None;
        }
        let element = if meta.type_flags & PDTF_MULTIPLEVALUES != 0 {
            vt & !VT_VECTOR
        } else {
            vt
        };
        meta.enumeration = Some(Arc::new(choices.compile(element)?));
    }
    Some(Description {
        canonical_name: Cow::Owned(name),
        fmtid,
        pid,
        vt,
        meta: Some(Arc::new(meta)),
    })
}

pub(super) fn parse(bytes: &[u8]) -> Result<(Vec<Description>, bool), HRESULT> {
    let source = decode_xml_bytes(bytes, 0).map_err(|_| INVALID_DATA)?;
    // Property descriptions are self-contained. Never resolve a DTD,
    // expand external entities or follow schema locations.
    if source.contains("<!DOCTYPE") || source.contains("<!ENTITY") || source.contains('\0') {
        return Err(INVALID_DATA);
    }
    let events = parse_xml_events(&source).map_err(|_| INVALID_DATA)?;
    let mut root = false;
    let mut list = false;
    let mut depth: usize = 0;
    let mut key = None;
    let mut fields = BTreeMap::new();
    let mut in_display = false;
    let mut in_related = false;
    let mut related = BTreeMap::new();
    let mut choices: Option<EnumElements> = None;
    let mut format_rule: Option<(String, Attrs)> = None;
    let mut entries = Vec::new();
    let mut partial = false;
    for event in events {
        match event {
            XmlEvent::StartElement {
                local_name,
                ns,
                attrs,
                ..
            } => {
                if ns != NAMESPACE {
                    return Err(INVALID_DATA);
                }
                let attrs = attributes(attrs).ok_or(INVALID_DATA)?;
                match (depth, local_name.as_str()) {
                    (0, "schema") if !root => {
                        root = true;
                        if attrs.len() != 1
                            || attrs.get("schemaVersion").map(String::as_str) != Some("1.0")
                        {
                            return Err(INVALID_DATA);
                        }
                    }
                    (1, "propertyDescriptionList") if !list => {
                        list = true;
                        if attrs.len() != 2
                            || !attrs.contains_key("publisher")
                            || !attrs.contains_key("product")
                        {
                            return Err(INVALID_DATA);
                        }
                    }
                    (2, "propertyDescription") => key = Some(attrs),
                    (3, _) => {
                        in_display = local_name == "displayInfo";
                        in_related = local_name == "relatedPropertyInfo";
                        if fields.insert(local_name, attrs).is_some() {
                            key = None;
                        }
                    }
                    (4, "relatedProperty") if in_related => {
                        let mut attrs = attrs;
                        match (
                            attrs.remove("relationshipName"),
                            attrs.remove("propertyName"),
                        ) {
                            (Some(rel), Some(target))
                                if attrs.is_empty() && canonical(&rel) && canonical(&target) =>
                            {
                                if related.insert(rel.to_ascii_lowercase(), target).is_some() {
                                    key = None;
                                }
                            }
                            _ => key = None,
                        }
                    }
                    (4, "stringFormat" | "numberFormat" | "dateTimeFormat" | "booleanFormat")
                        if in_display =>
                    {
                        if format_rule
                            .as_ref()
                            .is_some_and(|(tag, _)| *tag != local_name)
                        {
                            key = None;
                        }
                        format_rule = Some((local_name, attrs));
                    }
                    (4, "enumeratedList") if in_display => {
                        // The schema applies the last enumeratedList when repeated.
                        choices = Some(EnumElements {
                            attrs,
                            entries: Vec::new(),
                        });
                    }
                    (5, "enum" | "enumRange") if key.is_some() => {
                        if let Some(list) = &mut choices {
                            list.entries.push(EnumElement {
                                ranged: local_name == "enumRange",
                                attrs,
                                image: None,
                            });
                        } else {
                            key = None;
                        }
                    }
                    (6, "image") if key.is_some() => {
                        let mut attrs = attrs;
                        match (
                            choices.as_mut().and_then(|l| l.entries.last_mut()),
                            attrs.remove("res"),
                        ) {
                            (Some(entry), Some(name))
                                if attrs.is_empty()
                                    && entry.image.is_none()
                                    && !name.is_empty()
                                    && name.encode_utf16().count() <= 260 =>
                            {
                                entry.image = Some(name)
                            }
                            _ => key = None,
                        }
                    }
                    (4.., _) => key = None,
                    _ => return Err(INVALID_DATA),
                }
                depth += 1;
            }
            XmlEvent::EndElement => {
                depth = depth.checked_sub(1).ok_or(INVALID_DATA)?;
                if depth == 2 {
                    let values = std::mem::take(&mut fields);
                    let rules = choices.take();
                    let format = format_rule.take();
                    let links = std::mem::take(&mut related);
                    if let Some(desc) = key
                        .take()
                        .and_then(|identity| description(identity, values, rules, format, links))
                    {
                        entries.push(desc);
                    } else {
                        partial = true;
                    }
                }
            }
            XmlEvent::Text(s) if s.trim().is_empty() => {}
            XmlEvent::Bof | XmlEvent::Eof | XmlEvent::Comment(_) => {}
            _ => return Err(INVALID_DATA),
        }
    }
    if depth != 0 || entries.is_empty() {
        return Err(INVALID_DATA);
    }
    Ok((entries, partial))
}
