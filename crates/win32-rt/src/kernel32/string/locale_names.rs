//! Locale name lookup and fallback follow Wine 12.0-rc2 kernelbase/locale.c.
//! Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio César
//! Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2002, 2019 Alexandre
//! Julliard for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use std::collections::BTreeMap;

pub(super) struct Entry {
    pub name: String,
    pub id: u32,
    pub specific: bool,
}

fn key(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn canonical(name: &str) -> &str {
    locale_data::alias(&key(name)).unwrap_or(name)
}

fn inventory() -> &'static BTreeMap<String, Entry> {
    // The numeric language-group registry also includes specific LCIDs
    // with direct ICU data but no row in uloc_getAvailable. Conversely,
    // ICU can assign a neutral LCID to a regional locale that has no
    // numeric Windows ID. Keep the latter as LOCALE_CUSTOM_UNSPECIFIED.
    static ENTRIES: OnceLock<BTreeMap<String, Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let mut rows = BTreeMap::new();
        let Some(api) = icu::api() else {
            rows.insert(
                key(LOCALE_NAME),
                Entry {
                    name: LOCALE_NAME.into(),
                    id: LCID_EN_US,
                    specific: true,
                },
            );
            return rows;
        };
        let specific = language_group_lcids().filter(|&id| id < 0x10000 && id != 0x040a);
        let neutral = (1..=u16::MAX as u32).filter(|&id| locale_data::specific_lcid(id) != id);
        for id in specific.chain(neutral) {
            let Some(loc) = resolve_lcid(id) else { continue };
            let name = if id == 9 { "en".into() } else { loc.bcp47 };
            rows.insert(
                key(&name),
                Entry {
                    name,
                    id,
                    specific: locale_data::specific_lcid(id) == id,
                },
            );
        }
        unsafe {
            for index in 0..(api.uloc_count_available)() {
                let p = (api.uloc_get_available)(index);
                if p.is_null() {
                    continue;
                }
                let name = icu_to_bcp47(&CStr::from_ptr(p).to_string_lossy());
                let name = canonical(&name).to_owned();
                let k = key(&name);
                if rows.contains_key(&k) || name.is_empty() || resolve_locale_tag(&name).is_none() {
                    continue;
                }
                let specific = icu::call_ascii_str(|b, cap, st| (api.uloc_get_country)(p, b, cap, st))
                    .is_some_and(|country| !country.is_empty());
                rows.insert(
                    k,
                    Entry {
                        name,
                        id: 0x1000,
                        specific,
                    },
                );
            }
        }
        // ICU lists the regional data under the default script and can
        // omit the intermediate language-script name. Recognize the
        // corresponding Windows parent when that child is present.
        let mut parents = Vec::new();
        for row in rows.values().filter(|row| row.specific) {
            let parent = locale_data::parent(&row.name);
            if matches!(
                parent,
                "bgc-Deva"
                    | "bho-Deva"
                    | "bm-Latn"
                    | "ccp-Cakm"
                    | "ceb-Latn"
                    | "cv-Cyrl"
                    | "doi-Deva"
                    | "jv-Latn"
                    | "kgp-Latn"
                    | "kr-Latn"
                    | "pcm-Latn"
                    | "raj-Deva"
                    | "sc-Latn"
                    | "sn-Latn"
                    | "yrl-Latn"
                    | "zgh-Tfng"
            ) && !rows.contains_key(&key(parent))
                && resolve_locale_tag(parent).is_some()
            {
                parents.push(parent.to_owned());
            }
        }
        for name in parents {
            rows.insert(
                key(&name),
                Entry {
                    name,
                    id: 0x1000,
                    specific: false,
                },
            );
        }
        // The default for pap has no numeric ID. Keep it addressable by
        // name for SSORTLOCALE and ResolveLocaleName round trips.
        if rows.contains_key("pap") && resolve_locale_tag("pap-CW").is_some() {
            rows.entry(key("pap-CW")).or_insert_with(|| Entry {
                name: "pap-CW".into(),
                id: 0x1000,
                specific: true,
            });
        }
        rows
    })
}

pub(super) fn entries() -> impl Iterator<Item = &'static Entry> {
    inventory().values()
}

type AlternateSort = (u32, &'static str, &'static str);

pub(super) fn alternate_sorts() -> &'static [AlternateSort] {
    // ucol_open can successfully fall back to a different collation. Check
    // ULOC_ACTUAL_LOCALE before using a keyword or returning its sort ID.
    // Only strings are cached. No mutable ICU collator crosses threads.
    static SORTS: OnceLock<Vec<AlternateSort>> = OnceLock::new();
    SORTS.get_or_init(|| {
        let Some(api) = icu::api() else { return Vec::new() };
        let Some(actual_locale) = api.ucol_locale else {
            return Vec::new();
        };
        locale_data::ALTERNATE_SORTS
            .iter()
            .copied()
            .filter(|&(_, _, id)| unsafe {
                let Some((locale, keyword)) = id.split_once('@') else {
                    return false;
                };
                let language = locale.split('_').next().unwrap_or_default();
                let mut status = 0;
                let col = (api.ucol_open)(icu::c_str(id).as_ptr(), &mut status);
                if col.is_null() {
                    return false;
                }
                let data = actual_locale(col, 0, &mut status);
                let matches = status <= 0
                    && !data.is_null()
                    && CStr::from_ptr(data)
                        .to_str()
                        .ok()
                        .and_then(|s| s.split_once('@'))
                        .is_some_and(|(base, name)| name == keyword && base.split('_').next() == Some(language));
                (api.ucol_close)(col);
                matches
            })
            .collect()
    })
}

fn alternate(name: &str) -> Option<(u32, &'static str)> {
    alternate_sorts()
        .iter()
        .find(|(_, tag, _)| locale_data::same_name(tag, name))
        .map(|&(id, tag, _)| (id, tag))
}

pub(super) fn by_name(name: &str) -> Option<u32> {
    id_for_name(name, true)
}

pub(super) fn id_for_name(name: &str, allow_neutral: bool) -> Option<u32> {
    if name.is_empty() {
        return Some(LOCALE_INVARIANT);
    }
    if name.len() >= 85 {
        return None;
    }
    let name = canonical(name);
    if let Some((id, _)) = alternate(name) {
        return Some(id);
    }
    let row = inventory().get(&key(name))?;
    if allow_neutral || row.specific {
        return Some(row.id);
    }
    if row.id == 0x1000 {
        // A shared custom neutral LCID does not tell us the default
        // language. Some, e.g. dz, have a numbered regional locale.
        let tag = specific_name(row);
        if let Some(specific) = inventory().get(&key(tag)) {
            return Some(specific.id);
        }
    }
    Some(locale_data::specific_lcid(row.id))
}

// Resolve only entries visible in the locale catalog. ICU's parser also
// accepts arbitrary regions for known languages and can assign their
// neutral LCID to a custom locale. Use the catalog's Windows name and ID
// while retaining the actual ICU data locale for formatting.
pub(super) fn named(name: &str) -> Option<ResolvedLocale> {
    if name.is_empty() {
        return Some(ResolvedLocale::invariant_loc());
    }
    if name.eq_ignore_ascii_case("!x-sys-default-locale") {
        return Some(ResolvedLocale::en_us());
    }
    if name.len() >= 85 {
        return None;
    }
    let name = canonical(name);
    if let Some((id, _)) = alternate(name) {
        return resolve_lcid(id);
    }
    let entry = inventory().get(&key(name))?;
    if !matches!(entry.id, 9 | 0x1000) {
        return resolve_lcid(entry.id);
    }
    let mut loc = resolve_locale_tag(&entry.name)?;
    loc.lcid = entry.id;
    loc.bcp47.clone_from(&entry.name);
    Some(loc)
}

// Sort-related calls retain the original neutral or alternate name,
// rejecting unknown sort IDs instead of truncating them to a LANGID.
pub(super) fn sort_by_id(id: u32) -> Option<ResolvedLocale> {
    if matches!(id, 0 | LCID_EN_US | LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT) {
        return Some(ResolvedLocale::en_us());
    }
    if !valid_id(id) {
        return None;
    }
    if id == 9 {
        return named("en");
    }
    resolve_lcid(id)
}

// NlsValidateLocale with flags zero resolves a neutral LCID to its
// preferred specific locale. Several such locales share 0x1000, which
// passed directly as an LCID would instead select the user default.
pub(super) fn specific_by_id(id: u32) -> Option<ResolvedLocale> {
    if let Some(tag) = locale_data::specific_name(id) {
        return named(tag);
    }
    sort_by_id(locale_data::specific_lcid(id))
}

pub(super) fn valid_id(id: u32) -> bool {
    match id {
        0 | LOCALE_USER_DEFAULT | LOCALE_SYSTEM_DEFAULT => false,
        LOCALE_INVARIANT | LOCALE_CUSTOM_DEFAULT | 0x1000 | 0x1400 => true,
        _ if id == 0x040a || id > 0xffff => alternate_sorts().iter().any(|entry| entry.0 == id),
        _ => locale_data::specific_lcid(id) != id || language_group_lcids().any(|value| value == id),
    }
}

fn specific_name(entry: &Entry) -> &str {
    if entry.specific {
        return &entry.name;
    }
    if let Some(tag) = locale_data::specific_name(entry.id) {
        return tag;
    }
    let id = locale_data::specific_lcid(entry.id);
    if id != 0x1000 {
        return entries().find(|other| other.id == id).map_or("", |other| &other.name);
    }
    if let Some(tag) = locale_data::custom_specific_name(&entry.name) {
        return inventory().get(&key(tag)).map_or("", |row| &row.name);
    }
    // An unnumbered neutral locale may still have an unambiguous region.
    let prefix = format!("{}-", entry.name);
    let start = key(&prefix);
    let mut children = inventory()
        .range(start.clone()..)
        .take_while(|(k, _)| k.starts_with(&start))
        .map(|(_, row)| row)
        .filter(|row| row.specific);
    match (children.next(), children.next()) {
        (Some(only), None) => &only.name,
        _ => "",
    }
}

pub(super) fn neutral_default(loc: &ResolvedLocale) -> Option<&'static str> {
    if loc.lcid != 0x1000 && locale_data::specific_lcid(loc.lcid) == loc.lcid {
        return None;
    }
    let entry = inventory().get(&key(&loc.bcp47))?;
    (!entry.specific).then(|| specific_name(entry))
}

pub(super) fn resolve(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("!x-sys-default-locale") {
        return Some(LOCALE_NAME);
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return None;
    }
    // ResolveLocaleName removes progressively less specific suffixes.
    // A syntactically valid but unknown language resolves to invariant.
    // LOCALE_NAME_MAX_LENGTH includes the terminator. The character set
    // check above guarantees a valid UTF-8 boundary at this byte offset.
    let mut candidate = &name[..name.len().min(84)];
    loop {
        let normalized = canonical(candidate);
        if let Some((_, tag)) = alternate(normalized) {
            return Some(tag.split_once('_').map_or(tag, |(base, _)| base));
        }
        if let Some(entry) = inventory().get(&key(normalized)) {
            return Some(specific_name(entry));
        }
        let Some((parent, _)) = candidate.rsplit_once(['-', '_']) else {
            return Some("");
        };
        candidate = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn resolve_locale_name_uses_specific_defaults_and_terminates_a_short_prefix() {
        // The cases in Wine kernel32/tests/locale.c test_ResolveLocaleName
        // distinguish parent fallback from accepting an arbitrary BCP47 tag.
        let mut raw = [0xcdu8; 148];
        unsafe {
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            for (tag, expected) in [
                ("en-US", "en-US"),
                ("en", "en-US"),
                ("en-RR", "en-US"),
                ("en-na", "en-NA"),
                ("EN-zz", "en-US"),
                ("de-DE_phoneb", "de-DE"),
                ("DE-de-phoneb", "de-DE"),
                ("fr-029", "fr-029"),
                ("fr-CH_XX", "fr-CH"),
                ("fr-CHXX", "fr-FR"),
                ("zh", "zh-CN"),
                ("zh-Hant", "zh-HK"),
                ("zh-hans", "zh-CN"),
                ("ja-jp_radstr", "ja-JP"),
                ("az", "az-Latn-AZ"),
                ("uz", "uz-Latn-UZ"),
                ("uz-cyrl", "uz-Cyrl-UZ"),
                ("ia", "ia-001"),
                ("zz", ""),
                ("zzz-ZZZ", ""),
                ("zzzz", ""),
                ("", ""),
                ("!x-sys-default-locale", "en-US"),
            ] {
                let input = to_wide_z(tag);
                let n = ResolveLocaleName(input.as_ptr(), out, 72);
                assert_eq!(from_wide(out), expected, "{tag}");
                assert_eq!(n, (expected.len() + 1) as i32);
                assert_eq!(ResolveLocaleName(input.as_ptr(), null_mut(), 0), n);
            }
            for tag in ["zz+XX", "zz.XX", "en US"] {
                assert_eq!(ResolveLocaleName(to_wide_z(tag).as_ptr(), out, 72), 0);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            raw.fill(0xcd);
            assert_eq!(ResolveLocaleName(null(), out, 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(read_wide_slice(out, 4), to_wide_z("en-"));
            assert_eq!((raw[0], raw[9]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn valid_locale_names_never_confuse_special_selectors_with_real_entries() {
        unsafe {
            assert_eq!(IsValidLocaleName(null()), FALSE);
            assert_eq!(LocaleNameToLCID(null(), 0), LCID_EN_US);
            for tag in ["", "en", "es-es", "de-DE_phoneb", "DE_de-phoneb", "DE_de_PHONEB"] {
                assert_eq!(IsValidLocaleName(to_wide_z(tag).as_ptr()), TRUE, "{tag}");
            }
            for tag in ["!x-sys-default-locale", "zz", "zzz-ZZZ", "DE_de+phoneb", "en-US ", "fr-CH_XX"] {
                assert_eq!(IsValidLocaleName(to_wide_z(tag).as_ptr()), FALSE, "{tag}");
            }
            for id in [0, LOCALE_USER_DEFAULT, LOCALE_SYSTEM_DEFAULT, 0x8813, 0xffff, u32::MAX] {
                assert_eq!(IsValidLocale(id, 0), FALSE, "{id:x}");
            }
            for id in [0x09, 0x0409, 0x04, 0x0804, 0x10407, LOCALE_INVARIANT] {
                assert_eq!(IsValidLocale(id, 0), TRUE, "{id:x}");
            }
        }
    }

    #[test]
    fn numeric_locale_names_round_trip_for_language_groups_and_neutrals() {
        let mut buf = [0; 85];
        unsafe {
            for entry in entries() {
                let encoded = to_wide_z(&entry.name);
                assert_eq!(
                    LocaleNameToLCID(encoded.as_ptr(), LOCALE_ALLOW_NEUTRAL_NAMES),
                    entry.id,
                    "{}",
                    entry.name
                );
                if entry.id == 0x1000 {
                    continue;
                }
                let count = LCIDToLocaleName(entry.id, buf.as_mut_ptr(), 85, LOCALE_ALLOW_NEUTRAL_NAMES);
                assert_eq!(count as usize, encoded.len());
                assert_eq!(&buf[..encoded.len()], encoded);
            }
            for (id, expected) in [
                (0x4c09, "en-AE"),
                (0x0804, "zh-CN"),
                (0x0c04, "zh-HK"),
                (0x0467, "ff-Latn-NG"),
                (0x048c, "prs-AF"),
                (0x046b, "quz-BO"),
                (0x0460, "ks-Arab-IN"),
            ] {
                assert!(LCIDToLocaleName(id, buf.as_mut_ptr(), 85, 0) > 0);
                assert_eq!(from_wide(buf.as_ptr()), expected);
            }
        }
    }

    fn field(tag: &str, kind: u32) -> String {
        let input = to_wide_z(tag);
        let mut buf = [0u16; 85];
        unsafe {
            let n = GetLocaleInfoEx(input.as_ptr(), kind | LOCALE_NOUSEROVERRIDE, buf.as_mut_ptr(), 85);
            assert!(n > 0, "GetLocaleInfoEx({tag:?}, 0x{kind:x})");
            assert_eq!(buf[n as usize - 1], 0);
            String::from_utf16(&buf[..n as usize - 1]).unwrap()
        }
    }

    #[test]
    fn neutral_info_preserves_name_but_selects_specific_region_and_default_language() {
        // Wine kernel32/tests/locale.c test_GetLocaleInfoEx distinguishes
        // the named neutral record from the LCID query of the same language.
        for (tag, kind, expected) in [
            ("en", 0x5c, "en"),
            ("en", 0x6d, ""),
            ("en-US", 0x6d, "en"),
            ("en", 0x03, "ENU"),
            ("en", 0x07, "USA"),
            ("en", 0x06, "United States"),
            ("en", 0x01, "0409"),
            ("en", 0x09, "0409"),
            ("en", 0x71, "1"),
            ("en-NA", 0x01, "1000"),
            ("en-NA", 0x71, "0"),
            ("en-NA", 0x03, "ZZZ"),
            ("ku-Arab", 0x7b, "ku-Arab-IQ"),
            ("pap", 0x7b, "pap-CW"),
            ("pap-CW", 0x5c, "pap-CW"),
            ("zh-Hant", 0x6e, "zh-HK"),
            ("zh-HK", 0x6d, "zh-Hant"),
            ("es", 0x01, "0c0a"),
            ("es", 0x03, "ESP"),
            ("es-ES", 0x03, "ESN"),
            ("fr-CA", 0x03, "FRC"),
            ("fr-029", 0x68, "029"),
            ("ja-JP", 0x7a, "JAN "),
            ("zh-TW", 0x7a, "ZHT "),
            ("pap", 0x7a, "PAP0"),
            ("", 0x01, "007f"),
            ("", 0x09, "0409"),
            ("", 0x7a, "dflt"),
        ] {
            assert_eq!(field(tag, kind), expected, "{tag:?} type 0x{kind:x}");
        }
        let mut buf = [0; 85];
        unsafe {
            for (id, expected) in [(9, "en-US"), (0x7c04, "zh-HK"), (0x79, "pap-CW")] {
                assert!(GetLocaleInfoW(id, 0x5c, buf.as_mut_ptr(), 85) > 0);
                assert_eq!(from_wide(buf.as_ptr()), expected);
            }
            assert_eq!(GetLocaleInfoW(0x10409, 0x5c, buf.as_mut_ptr(), 85), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for tag in ["en-RR", "de-DE_bad", "en-US ", "zz-XX"] {
                assert_eq!(GetLocaleInfoEx(to_wide_z(tag).as_ptr(), 0x5c, buf.as_mut_ptr(), 85), 0);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
        }
    }

    #[test]
    fn canonical_aliases_and_sort_names_agree_across_queries() {
        for (alias, canonical, id) in [
            ("fuv-NG", "ff-Latn-NG", 0x0467),
            ("qut-GT", "quc-Latn-GT", 0x0486),
            ("fa-AF", "prs-AF", 0x048c),
            ("de-DE-u-co-phonebk", "de-DE_phoneb", 0x10407),
            ("es-ES-u-co-trad", "es-ES_tradnl", 0x040a),
            ("zh-Hant-TW", "zh-TW", 0x0404),
        ] {
            assert_eq!(field(alias, 0x5c), canonical);
            assert_eq!(field(alias, 0x7b), canonical);
            let name = to_wide_z(alias);
            unsafe {
                assert_eq!(IsValidLocaleName(name.as_ptr()), TRUE);
                assert_eq!(LocaleNameToLCID(name.as_ptr(), LOCALE_ALLOW_NEUTRAL_NAMES), id);
            }
        }
        assert_eq!(field("de-DE_phoneb", 0x6e), "de-DE");
        assert_eq!(field("fa-AF", 0x67), "prs");
        assert_eq!(field("qu-PE", 0x67), "quz");
    }

    #[test]
    fn alternate_sort_ids_and_names_select_real_collation_weights() {
        // These pairs reverse order under the alternate collation. Using
        // the base locale after truncating the LCID would fail the test.
        for (id, alternate, left, right) in [
            (0x40411, "ja-JP-u-co-unihan", "二", "四"),
            (0x40c04, "zh-HK_radstr", "三", "二"),
            (0x41404, "zh-MO_radstr", "三", "二"),
            (0x40404, "zh-Hant-TW-u-co-unihan", "三", "二"),
            (0x30404, "zh-Hant-TW-u-co-phonetic", "爸", "怕"), // initial ㄅ precedes ㄆ
            (0x21004, "zh-Hans-SG-u-co-stroke", "一", "二"),
            (0x20804, "zh-CN_stroke", "一", "二"),
        ] {
            let (left, right) = (to_wide_z(left), to_wide_z(right));
            let name = to_wide_z(alternate);
            let key = |text: &[u16]| unsafe {
                let mut raw = [0xabu8; 48];
                let out = raw.as_mut_ptr().add(1);
                let n = LCMapStringW(id, LCMAP_SORTKEY | LOCALE_USE_CP_ACP, text.as_ptr(), -1, out.cast(), 46);
                assert!(n > 0);
                assert_eq!((raw[0], raw[n as usize + 1]), (0xab, 0xab));
                raw[1..=n as usize].to_vec()
            };
            unsafe {
                assert_eq!(LocaleNameToLCID(name.as_ptr(), 0), id);
                let a = left.as_ptr();
                let b = right.as_ptr();
                assert_eq!(CompareStringW(id & 0xffff, 0, a, -1, b, -1), CSTR_GREATER_THAN);
                assert_eq!(CompareStringW(id, 0, a, -1, b, -1), CSTR_LESS_THAN);
                assert_eq!(
                    CompareStringEx(name.as_ptr(), 0, a, -1, b, -1, null_mut(), null_mut(), 0),
                    CSTR_LESS_THAN
                );
                assert!(key(&left) < key(&right), "{alternate}");
            }
        }
        let mut buf = to_wide_z("abc");
        unsafe {
            let p = buf.as_mut_ptr();
            assert_eq!(LCMapStringW(0x409, LCMAP_SORTKEY, p, -1, p, 4), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(buf, to_wide_z("abc"));
            assert_eq!(LCMapStringW(0x409, LCMAP_UPPERCASE, p, -1, p, 4), 4);
            assert_eq!(buf, to_wide_z("ABC"));
        }
    }

    #[test]
    fn regional_fields_use_windows_digits_scripts_currency_orders_and_week_rules() {
        for (tag, kind, expected) in [
            ("hi-IN", 0x13, "०१२३४५६७८९"),
            ("ar-SA", 0x13, "٠١٢٣٤٥٦٧٨٩"),
            ("ar-DZ", 0x13, "0123456789"),
            ("ff-Adlm-GN", 0x13, "𞥐𞥑𞥒𞥓𞥔𞥕𞥖𞥗𞥘𞥙"),
            ("yue-Hant-HK", 0x13, "〇一二三四五六七八九"),
            ("ar-SA", 0x1014, "0"),
            ("ar-DZ", 0x1014, "1"),
            ("ar-SA", 0x1b, "1"),
            ("ar-SA", 0x1c, "4"),
            ("ar-SA", 0x51, "-"),
            ("ar-SA", 0x56, "0"),
            ("de-DE", 0x57, "1"),
            ("fa-IR", 0x1010, "3"),
            ("de-DE", 0x100d, "2"),
            ("en-US", 0x100d, "0"),
            ("zh-CN", 0x100c, "0"),
            ("ja-JP", 0x100c, "6"),
            ("ar-DZ", 0x100c, "5"),
            ("en-BZ", 0x0d, "1"),
            ("fr-FR", 0x0d, "0"),
            ("de-DE", 0x5e, "0409:00000409"),
            ("zh-CN", 0x6c, "Hani;Hans;"),
            ("zh-TW", 0x6c, "Hani;Hant;"),
            ("sr", 0x6c, "Cyrl;Latn;"),
            ("sr-Cyrl", 0x6c, "Cyrl;"),
            ("ja-JP", 0x6c, "Hani;Hira;Jpan;Kana;"),
            ("ko-KR", 0x70, "2"),
            ("mn-Mong", 0x70, "3"),
            ("", 0x1013, "Maths Alphanumerics"),
            ("de-DE", 0x1013, "Dictionary"),
            ("de-DE_phoneb", 0x1013, "Phone Book (DIN)"),
            ("zh-TW_pronun", 0x1013, "Bopomofo"),
            ("ja-JP_radstr", 0x1013, "Radical/Stroke"),
        ] {
            assert_eq!(field(tag, kind), expected, "{tag:?} type 0x{kind:x}");
        }
    }

    #[test]
    fn latin_number_separators_and_native_digits_are_independent() {
        for (tag, kind, expected) in [
            ("en-US", 0x0c, ","),
            ("de-DE", 0x0c, ";"),
            ("fa-IR", 0x0c, "؛"),
            ("ar-SA", 0x0e, "."),
            ("ar-SA", 0x0f, ","),
            ("ar-SA", 0x14, "ر.س.\u{200f}"),
            ("fr-FR", 0x0f, "\u{00a0}"),
            ("fr-CH", 0x0e, ","),
            ("fr-CH", 0x16, "."),
            ("de-AT", 0x0f, "\u{00a0}"),
            ("de-AT", 0x17, "."),
            ("en-001", 0x15, "XDR"),
            ("fr-029", 0x15, "XCD"),
        ] {
            assert_eq!(field(tag, kind), expected, "{tag:?} type 0x{kind:x}");
        }
        let value = to_wide_z("1234.5");
        let mut out = [0; 16];
        unsafe {
            let n = GetNumberFormatW(0x0401, LOCALE_NOUSEROVERRIDE, value.as_ptr(), null(), out.as_mut_ptr(), 16);
            assert_eq!(n, 9);
            assert_eq!(from_wide(out.as_ptr()), "1,234.50");
            let mut bytes = [0xabu8; 12];
            let n = GetNumberFormatA(
                0x040c,
                LOCALE_NOUSEROVERRIDE,
                c"1234.5".as_ptr().cast(),
                null(),
                bytes.as_mut_ptr(),
                12,
            );
            assert_eq!(n, 9);
            assert_eq!(&bytes[..10], b"1\xa0234,50\0\xab");
        }
    }

    #[test]
    fn code_page_metadata_is_numeric_across_all_three_interfaces() {
        let mut bytes = [0xcdu8; 8];
        let dst = unsafe { bytes.as_mut_ptr().add(1) };
        for (tag, lcid, expected) in [
            ("en-US", 0x0409, [1252, 437, 10000, 37]),
            ("en-GB", 0x0809, [1252, 850, 10000, 20285]),
            ("en-AE", 0x4c09, [0, 1, 2, 500]),
            ("ja-JP", 0x0411, [932, 932, 10001, 20290]),
            ("ar-SA", 0x0401, [1256, 720, 10004, 20420]),
            ("sr-Cyrl-RS", 0x281a, [1251, 855, 10007, 21025]),
            ("sr-Latn-RS", 0x241a, [1250, 852, 10029, 500]),
            ("fr-CA", 0x0c0c, [1252, 850, 10000, 20297]),
        ] {
            let name = to_wide_z(tag);
            for (kind, value) in [0x1004, 0x0b, 0x1011, 0x1012].into_iter().zip(expected) {
                let text = if kind == 0x1012 {
                    format!("{value:03}")
                } else {
                    value.to_string()
                };
                assert_eq!(field(tag, kind), text);
                let kind = kind | LOCALE_RETURN_NUMBER;
                unsafe {
                    assert_eq!(GetLocaleInfoEx(name.as_ptr(), kind, dst.cast(), 2), 2);
                    assert_eq!(dst.cast::<u32>().read_unaligned(), value);
                    dst.cast::<u32>().write_unaligned(0xffff_ffff);
                    assert_eq!(GetLocaleInfoW(lcid, kind, dst.cast(), 2), 2);
                    assert_eq!(dst.cast::<u32>().read_unaligned(), value);
                    dst.cast::<u32>().write_unaligned(0xffff_ffff);
                    assert_eq!(GetLocaleInfoA(lcid, kind, null_mut(), 0), 4);
                    assert_eq!(GetLocaleInfoA(lcid, kind, dst, 3), 0);
                    assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                    assert_eq!(dst.cast::<u32>().read_unaligned(), 0xffff_ffff);
                    assert_eq!(GetLocaleInfoA(lcid, kind, dst, 4), 4);
                    assert_eq!(dst.cast::<u32>().read_unaligned(), value);
                }
                assert_eq!((bytes[0], bytes[5]), (0xcd, 0xcd));
            }
        }
        assert_eq!(field("ko-KP", 0x1004), "0");
        assert_eq!(field("zh-Hant", 0x1011), "10002");
    }
}
