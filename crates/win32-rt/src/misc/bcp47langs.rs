// Ported from Wine 11.23 dlls/bcp47langs/ (LGPL-2.1-or-later)
//! `bcp47langs.dll`: Windows BCP-47 language tag normalization, NLS conversion,
//! font fallback list, user preferred language profile, and language-distance
//! matching (`GetUserLanguages`, `Bcp47GetNlsForm`, `GetFontFallbackLanguageList`,
//! `GetDistanceOfClosestLanguageInList`, etc.).

use crate::com::{write_null_out, Guid};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::types::*;
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "GetUnIsoRegionCode")];

// ---------------------------------------------------------------------------
// HRESULTs
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_ERROR_NO_MATCH: HRESULT = 0x8007_0491u32 as i32; // HRESULT_FROM_WIN32(ERROR_NO_MATCH)

// BCP47 directionality constants
const DIR_LTR: u32 = 0;
const DIR_RTL: u32 = 1;

// ---------------------------------------------------------------------------
// Unaligned UTF-16 helpers (safe for arbitrary guest pointers)
// ---------------------------------------------------------------------------

unsafe fn read_wide_z_unaligned(p: LPCWSTR) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = 0usize;
    loop {
        let u = std::ptr::read_unaligned(p.add(i));
        if u == 0 {
            break;
        }
        units.push(u);
        i += 1;
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn read_wide_multi_sz_unaligned(p: LPCWSTR) -> Vec<String> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    let mut i = 0usize;
    loop {
        let first = std::ptr::read_unaligned(p.add(i));
        if first == 0 {
            break;
        }
        let mut units = Vec::new();
        loop {
            let u = std::ptr::read_unaligned(p.add(i));
            i += 1;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        out.push(String::from_utf16_lossy(&units));
    }
    out
}

unsafe fn write_wide_bytes_unaligned(dst: LPWSTR, units: &[u16]) {
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(
            units.as_ptr() as *const u8,
            dst as *mut u8,
            units.len() * 2,
        );
    }
    std::ptr::write_unaligned(dst.add(units.len()), 0u16);
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// BCP-47 parser, normalizer, likely-subtags resolver, and distance engine
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct Bcp47Tag {
    language: String,
    extlang: Option<String>,
    script: Option<String>,
    region: Option<String>,
    variants: Vec<String>,
    extensions: Vec<(char, Vec<String>)>,
    private_use: Vec<String>,
}

fn is_ascii_alpha(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_ascii_digit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_ascii_alnum(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn titlecase_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, ch) in s.chars().enumerate() {
        if i == 0 {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn canonicalize_legacy_language(lang: &str) -> &str {
    match lang {
        "iw" => "he",
        "in" => "id",
        "ji" => "yi",
        "mo" => "ro",
        "jw" => "jv",
        _ => lang,
    }
}

fn canonicalize_legacy_region(region: &str) -> &str {
    match region {
        "BU" => "MM",
        "DD" => "DE",
        "FX" => "FR",
        "TP" => "TL",
        "YD" => "YE",
        "ZR" => "CD",
        _ => region,
    }
}

/// Parse and validate a BCP-47 language tag (accepts `_` or `-` as subtag separator).
fn parse_bcp47(raw: &str) -> Option<Bcp47Tag> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let normalized_sep = trimmed.replace('_', "-");
    let lower_full = normalized_sep.to_ascii_lowercase();

    // Common grandfathered / legacy tags used on Windows.
    let rewritten = match lower_full.as_str() {
        "zh-chs" | "zh-guoyu" | "zh-cmn" => "zh-Hans",
        "zh-cht" => "zh-Hant",
        "zh-cmn-hans" => "zh-Hans",
        "zh-cmn-hant" => "zh-Hant",
        "i-default" | "x-default" => "en-US",
        "no-bok" => "nb",
        "no-nyn" => "nn",
        "sr-sp-latn" => "sr-Latn-RS",
        "sr-sp-cyrl" => "sr-Cyrl-RS",
        _ => normalized_sep.as_str(),
    };

    let parts: Vec<&str> = rewritten.split('-').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty() || p.len() > 8 || !is_ascii_alnum(p)) {
        return None;
    }

    // Pure private-use tag "x-..."
    if parts[0].eq_ignore_ascii_case("x") {
        if parts.len() < 2 {
            return None;
        }
        return Some(Bcp47Tag {
            language: "und".to_string(),
            extlang: None,
            script: None,
            region: None,
            variants: Vec::new(),
            extensions: Vec::new(),
            private_use: parts[1..].iter().map(|s| s.to_ascii_lowercase()).collect(),
        });
    }

    // Primary language subtag: 2..=3 ASCII letters (strict RFC 5646 rejects 4-8 char non-ISO words
    // such as "deadbeef", matching Windows GetFontFallbackLanguageList validation).
    let primary = parts[0];
    if !is_ascii_alpha(primary) || !(2..=3).contains(&primary.len()) {
        return None;
    }
    let mut language = canonicalize_legacy_language(&primary.to_ascii_lowercase()).to_string();
    let mut idx = 1usize;

    // Optional extlang (3 letters, immediately following a 2- or 3-letter language)
    let mut extlang = None;
    if idx < parts.len() && parts[idx].len() == 3 && is_ascii_alpha(parts[idx]) {
        // Distinguish extlang from region (3 digits) and script (4 letters).
        let ext_low = parts[idx].to_ascii_lowercase();
        if language == "zh" && (ext_low == "cmn" || ext_low == "yue") {
            if ext_low == "yue" {
                language = "yue".to_string();
            }
        } else {
            extlang = Some(ext_low);
        }
        idx += 1;
    }

    // Optional script (4 letters)
    let mut script = None;
    if idx < parts.len() && parts[idx].len() == 4 && is_ascii_alpha(parts[idx]) {
        script = Some(titlecase_ascii(parts[idx]));
        idx += 1;
    }

    // Optional region (2 letters or 3 digits)
    let mut region = None;
    if idx < parts.len()
        && ((parts[idx].len() == 2 && is_ascii_alpha(parts[idx]))
            || (parts[idx].len() == 3 && is_ascii_digit(parts[idx])))
    {
        let upper = parts[idx].to_ascii_uppercase();
        region = Some(canonicalize_legacy_region(&upper).to_string());
        idx += 1;
    }

    // Optional variants: 5..=8 alnum, or 4 chars starting with a digit
    let mut variants = Vec::new();
    while idx < parts.len() {
        let p = parts[idx];
        let is_variant = (5..=8).contains(&p.len())
            || (p.len() == 4 && p.as_bytes()[0].is_ascii_digit());
        if is_variant {
            variants.push(p.to_ascii_lowercase());
            idx += 1;
        } else {
            break;
        }
    }

    // Optional singleton extensions (1 alnum char except 'x', followed by >=1 subtags of 2..=8 chars)
    let mut extensions: Vec<(char, Vec<String>)> = Vec::new();
    let mut private_use: Vec<String> = Vec::new();
    while idx < parts.len() {
        let p = parts[idx];
        if p.len() != 1 {
            return None;
        }
        let singleton = p.as_bytes()[0].to_ascii_lowercase() as char;
        idx += 1;
        if singleton == 'x' {
            if idx >= parts.len() {
                return None;
            }
            while idx < parts.len() {
                private_use.push(parts[idx].to_ascii_lowercase());
                idx += 1;
            }
            break;
        }
        if extensions.iter().any(|(s, _)| *s == singleton) {
            return None; // duplicate singleton
        }
        let mut subtags = Vec::new();
        while idx < parts.len() && parts[idx].len() >= 2 {
            subtags.push(parts[idx].to_ascii_lowercase());
            idx += 1;
        }
        if subtags.is_empty() {
            return None;
        }
        extensions.push((singleton, subtags));
    }

    extensions.sort_by_key(|(s, _)| *s);

    Some(Bcp47Tag {
        language,
        extlang,
        script,
        region,
        variants,
        extensions,
        private_use,
    })
}

impl Bcp47Tag {
    fn normalized(&self) -> String {
        let mut parts = Vec::new();
        parts.push(self.language.clone());
        if let Some(ref e) = self.extlang {
            parts.push(e.clone());
        }
        if let Some(ref s) = self.script {
            parts.push(s.clone());
        }
        if let Some(ref r) = self.region {
            parts.push(r.clone());
        }
        for v in &self.variants {
            parts.push(v.clone());
        }
        for (s, subs) in &self.extensions {
            parts.push(s.to_string());
            parts.extend(subs.iter().cloned());
        }
        if !self.private_use.is_empty() {
            parts.push("x".to_string());
            parts.extend(self.private_use.iter().cloned());
        }
        parts.join("-")
    }

    /// Windows NLS locale name form: canonical language[-Script][-Region] without extensions/private-use,
    /// omitting redundant default scripts (e.g. `en-Latn-US` -> `en-US`) while preserving meaningful
    /// scripts (`zh-Hans-CN`, `sr-Latn-RS`, `az-Cyrl-AZ`).
    fn nls_form(&self) -> String {
        let mut parts = vec![self.language.clone()];
        let default_script = likely_script(&self.language, self.region.as_deref());
        let needs_explicit_script = matches!(
            self.language.as_str(),
            "zh" | "sr" | "uz" | "az" | "bs" | "ha" | "iu" | "mn" | "tg" | "tzm" | "pa" | "sd"
        );
        if let Some(ref sc) = self.script {
            if needs_explicit_script || Some(sc.as_str()) != default_script {
                parts.push(sc.clone());
            }
        }
        if let Some(ref r) = self.region {
            parts.push(r.clone());
        }
        parts.join("-")
    }

    /// Neutral form: language (plus script for multi-script languages like `zh-Hans` / `zh-Hant` / `sr-Latn`).
    fn neutral_form(&self) -> String {
        let multi_script = matches!(
            self.language.as_str(),
            "zh" | "sr" | "uz" | "az" | "bs" | "ha" | "iu" | "mn" | "tg" | "tzm" | "pa" | "sd"
        );
        if multi_script {
            if let Some(sc) = self
                .script
                .as_deref()
                .or_else(|| likely_script(&self.language, self.region.as_deref()))
            {
                return format!("{}-{sc}", self.language);
            }
        }
        self.language.clone()
    }

    fn effective_script(&self) -> &'static str {
        if let Some(ref sc) = self.script {
            // Map well-known scripts back to &'static str for fast comparison.
            match sc.as_str() {
                "Latn" => "Latn",
                "Hans" => "Hans",
                "Hant" => "Hant",
                "Cyrl" => "Cyrl",
                "Arab" => "Arab",
                "Hebr" => "Hebr",
                "Jpan" => "Jpan",
                "Kore" => "Kore",
                "Deva" => "Deva",
                "Grek" => "Grek",
                "Thai" => "Thai",
                "Armn" => "Armn",
                "Geor" => "Geor",
                "Ethi" => "Ethi",
                "Beng" => "Beng",
                "Taml" => "Taml",
                "Telu" => "Telu",
                "Knda" => "Knda",
                "Mlym" => "Mlym",
                _ => "Zzzz",
            }
        } else {
            likely_script(&self.language, self.region.as_deref()).unwrap_or("Latn")
        }
    }

    fn effective_region(&self) -> Option<&str> {
        self.region
            .as_deref()
            .or_else(|| likely_region(&self.language, self.script.as_deref()))
    }

    fn is_rtl(&self) -> bool {
        matches!(
            self.effective_script(),
            "Arab" | "Hebr" | "Syrc" | "Thaa" | "Nkoo"
        ) || matches!(
            self.language.as_str(),
            "ar" | "he" | "fa" | "ur" | "ps" | "sd" | "yi" | "dv" | "syr" | "ug" | "ckb"
        )
    }
}

fn likely_script(lang: &str, region: Option<&str>) -> Option<&'static str> {
    match (lang, region) {
        ("zh", Some("TW") | Some("HK") | Some("MO")) => Some("Hant"),
        ("zh", _) => Some("Hans"),
        ("sr", Some("BA") | Some("ME") | Some("RS")) | ("sr", None) => Some("Cyrl"),
        ("ru" | "uk" | "bg" | "be" | "mk" | "kk" | "ky" | "mn" | "tg", _) => Some("Cyrl"),
        ("ar" | "fa" | "ur" | "ps" | "ug" | "ckb", _) => Some("Arab"),
        ("he" | "yi", _) => Some("Hebr"),
        ("ja", _) => Some("Jpan"),
        ("ko", _) => Some("Kore"),
        ("el", _) => Some("Grek"),
        ("hi" | "mr" | "ne" | "sa", _) => Some("Deva"),
        ("th", _) => Some("Thai"),
        ("hy", _) => Some("Armn"),
        ("ka", _) => Some("Geor"),
        ("am" | "ti", _) => Some("Ethi"),
        ("bn", _) => Some("Beng"),
        ("ta", _) => Some("Taml"),
        ("te", _) => Some("Telu"),
        ("kn", _) => Some("Knda"),
        ("ml", _) => Some("Mlym"),
        _ => Some("Latn"),
    }
}

fn likely_region(lang: &str, script: Option<&str>) -> Option<&'static str> {
    match (lang, script) {
        ("zh", Some("Hant")) => Some("TW"),
        ("zh", _) => Some("CN"),
        ("en", _) => Some("US"),
        ("fr", _) => Some("FR"),
        ("de", _) => Some("DE"),
        ("es", _) => Some("ES"),
        ("it", _) => Some("IT"),
        ("pt", _) => Some("BR"),
        ("nl", _) => Some("NL"),
        ("pl", _) => Some("PL"),
        ("ru", _) => Some("RU"),
        ("uk", _) => Some("UA"),
        ("ja", _) => Some("JP"),
        ("ko", _) => Some("KR"),
        ("tr", _) => Some("TR"),
        ("sv", _) => Some("SE"),
        ("da", _) => Some("DK"),
        ("nb" | "nn" | "no", _) => Some("NO"),
        ("fi", _) => Some("FI"),
        ("cs", _) => Some("CZ"),
        ("hu", _) => Some("HU"),
        ("ro", _) => Some("RO"),
        ("el", _) => Some("GR"),
        ("he", _) => Some("IL"),
        ("ar", _) => Some("SA"),
        ("th", _) => Some("TH"),
        ("vi", _) => Some("VN"),
        ("id", _) => Some("ID"),
        ("hi", _) => Some("IN"),
        _ => None,
    }
}

/// Compute Windows BCP-47 language similarity score in `[0.0, 1.0]`.
/// `1.0` = exact match, `0.0` = incompatible languages.
fn language_distance(a: &Bcp47Tag, b: &Bcp47Tag) -> f64 {
    let lang_a = if a.language == "no" { "nb" } else { a.language.as_str() };
    let lang_b = if b.language == "no" { "nb" } else { b.language.as_str() };
    if lang_a != lang_b {
        return 0.0;
    }

    let sc_a = a.script.as_deref().unwrap_or_else(|| a.effective_script());
    let sc_b = b.script.as_deref().unwrap_or_else(|| b.effective_script());
    if !sc_a.eq_ignore_ascii_case(sc_b) {
        // Same language, different script (e.g. zh-Hans vs zh-Hant, sr-Latn vs sr-Cyrl).
        return 0.25;
    }

    match (a.region.as_deref(), b.region.as_deref()) {
        (Some(ra), Some(rb)) if ra.eq_ignore_ascii_case(rb) => 1.0,
        (None, None) => 1.0,
        (Some(ra), None) => {
            if b.effective_region()
                .is_some_and(|rb| ra.eq_ignore_ascii_case(rb))
            {
                0.95
            } else {
                0.75
            }
        }
        (None, Some(rb)) => {
            if a.effective_region()
                .is_some_and(|ra| ra.eq_ignore_ascii_case(rb))
            {
                0.95
            } else {
                0.75
            }
        }
        (Some(ra), Some(rb)) => {
            // Same language & script, different regions (e.g. en-US vs en-GB, es-MX vs es-419).
            if (ra == "419" && is_latam_region(rb)) || (rb == "419" && is_latam_region(ra)) {
                0.85
            } else {
                0.5
            }
        }
    }
}

fn is_latam_region(r: &str) -> bool {
    matches!(
        r,
        "AR" | "BO" | "CL" | "CO" | "CR" | "CU" | "DO" | "EC" | "SV" | "GT" | "HN" | "MX" | "NI"
            | "PA" | "PY" | "PE" | "PR" | "UY" | "VE"
    )
}

// ---------------------------------------------------------------------------
// User / application language profile state
// ---------------------------------------------------------------------------

struct LangProfileState {
    user_languages: Vec<String>,
    app_override: Option<String>,
    app_manifest_languages: Vec<String>,
    user_display_override: Option<String>,
    http_opt_out: bool,
    locale_opt_out: bool,
}

fn default_user_languages() -> Vec<String> {
    let mut buf = [0u16; 85];
    let n = unsafe { crate::kernel32::string::GetUserDefaultLocaleName(buf.as_mut_ptr(), 85) };
    if n > 1 && (n as usize) <= buf.len() {
        let s = String::from_utf16_lossy(&buf[..(n as usize - 1)]);
        if let Some(tag) = parse_bcp47(&s) {
            return vec![tag.nls_form()];
        }
    }
    vec!["en-US".to_string()]
}

static PROFILE: LazyLock<Mutex<LangProfileState>> = LazyLock::new(|| {
    Mutex::new(LangProfileState {
        user_languages: default_user_languages(),
        app_override: None,
        app_manifest_languages: Vec::new(),
        user_display_override: None,
        http_opt_out: false,
        locale_opt_out: false,
    })
});

fn join_languages(langs: &[String], delim: WCHAR) -> String {
    if delim == 0 {
        langs.join("\0")
    } else {
        let ch = char::from_u32(delim as u32).unwrap_or(';');
        let mut s = String::new();
        for (i, l) in langs.iter().enumerate() {
            if i > 0 {
                s.push(ch);
            }
            s.push_str(l);
        }
        s
    }
}

fn split_language_list(list: &str, delim: WCHAR) -> Vec<String> {
    let ch = char::from_u32(delim as u32).unwrap_or(';');
    list.split(ch)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

// ---------------------------------------------------------------------------
// Primary bcp47langs.dll exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetUserLanguages(delim: WCHAR, langs: *mut usize) -> HRESULT {
    if langs.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(langs, 0);
    let list = {
        let st = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
        if st.user_languages.is_empty() {
            vec!["en-US".to_string()]
        } else {
            st.user_languages.clone()
        }
    };
    let joined = join_languages(&list, delim);
    write_hstring_out(&joined, langs)
}

pub unsafe extern "win64" fn GetFontFallbackLanguageList(
    lang: LPCWSTR,
    buffer_length: usize,
    buffer: LPWSTR,
    required_buffer_length: *mut usize,
) -> HRESULT {
    if buffer_length == 0 || buffer.is_null() || required_buffer_length.is_null() {
        return E_INVALIDARG;
    }
    let resolved = if let Some(raw) = read_wide_z_unaligned(lang) {
        let Some(parsed) = parse_bcp47(&raw) else {
            return E_INVALIDARG;
        };
        parsed.nls_form()
    } else {
        let st = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
        st.user_languages
            .first()
            .cloned()
            .unwrap_or_else(|| "en-US".to_string())
    };
    let units: Vec<u16> = resolved.encode_utf16().collect();
    let req = units.len() + 1;
    std::ptr::write_unaligned(required_buffer_length, req);
    if buffer_length < req {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_wide_bytes_unaligned(buffer, &units);
    S_OK
}

pub unsafe extern "win64" fn Bcp47GetNlsForm(tag: usize, nls_form: *mut usize) -> HRESULT {
    if nls_form.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(nls_form, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    write_hstring_out(&parsed.nls_form(), nls_form)
}

pub unsafe extern "win64" fn GetDistanceOfClosestLanguageInList(
    psz_language: LPCWSTR,
    psz_languages_list: LPCWSTR,
    wch_list_delimiter: WCHAR,
    p_closest_distance: *mut f64,
) -> HRESULT {
    if p_closest_distance.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_closest_distance, 0.0f64);
    let Some(lang_str) = read_wide_z_unaligned(psz_language) else {
        return E_INVALIDARG;
    };
    if psz_languages_list.is_null() {
        return E_INVALIDARG;
    }
    let Some(target) = parse_bcp47(&lang_str) else {
        return E_INVALIDARG;
    };

    let candidates: Vec<String> = if wch_list_delimiter == 0 {
        read_wide_multi_sz_unaligned(psz_languages_list)
    } else {
        let Some(raw_list) = read_wide_z_unaligned(psz_languages_list) else {
            return E_INVALIDARG;
        };
        split_language_list(&raw_list, wch_list_delimiter)
    };
    if candidates.is_empty() {
        return E_INVALIDARG;
    }

    let mut best = 0.0f64;
    for cand in &candidates {
        if let Some(parsed) = parse_bcp47(cand) {
            let score = language_distance(&target, &parsed);
            if score > best {
                best = score;
            }
        }
    }

    std::ptr::write_unaligned(p_closest_distance, best);
    if best > 0.0 {
        S_OK
    } else {
        HRESULT_ERROR_NO_MATCH
    }
}

pub unsafe extern "win64" fn Bcp47IsWellFormed(tag: usize, well_formed: *mut BOOL) -> HRESULT {
    if well_formed.is_null() {
        return E_POINTER;
    }
    let raw = hstring_to_rust(tag);
    std::ptr::write_unaligned(well_formed, parse_bcp47(&raw).is_some() as BOOL);
    S_OK
}

pub unsafe extern "win64" fn Bcp47Normalize(tag: usize, normalized: *mut usize) -> HRESULT {
    if normalized.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(normalized, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    write_hstring_out(&parsed.normalized(), normalized)
}

pub unsafe extern "win64" fn Bcp47GetNeutralForm(tag: usize, neutral: *mut usize) -> HRESULT {
    if neutral.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(neutral, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    write_hstring_out(&parsed.neutral_form(), neutral)
}

pub unsafe extern "win64" fn Bcp47GetMuiForm(tag: usize, mui_form: *mut usize) -> HRESULT {
    Bcp47GetNlsForm(tag, mui_form)
}

pub unsafe extern "win64" fn Bcp47GetIsoLanguageCode(
    tag: usize,
    lang_code: *mut usize,
) -> HRESULT {
    if lang_code.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(lang_code, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    write_hstring_out(&parsed.language, lang_code)
}

pub unsafe extern "win64" fn Bcp47GetIsoScriptCode(
    tag: usize,
    script_code: *mut usize,
) -> HRESULT {
    if script_code.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(script_code, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    let sc = parsed
        .script
        .as_deref()
        .unwrap_or_else(|| parsed.effective_script());
    write_hstring_out(sc, script_code)
}

pub unsafe extern "win64" fn Bcp47GetUnIsoRegionCode(
    tag: usize,
    region_code: *mut usize,
) -> HRESULT {
    if region_code.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(region_code, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    let reg = parsed.region.as_deref().unwrap_or("");
    write_hstring_out(reg, region_code)
}

pub unsafe extern "win64" fn GetUnIsoRegionCode(tag: usize, region_code: *mut usize) -> HRESULT {
    Bcp47GetUnIsoRegionCode(tag, region_code)
}

pub unsafe extern "win64" fn Bcp47GetDistance(
    tag1: usize,
    tag2: usize,
    distance: *mut f64,
) -> HRESULT {
    if distance.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(distance, 0.0f64);
    let s1 = hstring_to_rust(tag1);
    let s2 = hstring_to_rust(tag2);
    let (Some(p1), Some(p2)) = (parse_bcp47(&s1), parse_bcp47(&s2)) else {
        return E_INVALIDARG;
    };
    let score = language_distance(&p1, &p2);
    std::ptr::write_unaligned(distance, score);
    S_OK
}

pub unsafe extern "win64" fn Bcp47GetDirectionality(tag: usize, dir: *mut u32) -> HRESULT {
    if dir.is_null() {
        return E_POINTER;
    }
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(dir, if parsed.is_rtl() { DIR_RTL } else { DIR_LTR });
    S_OK
}

pub unsafe extern "win64" fn Bcp47GetAbbreviation(tag: usize, abbrev: *mut usize) -> HRESULT {
    if abbrev.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(abbrev, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    write_hstring_out(&parsed.language.to_ascii_uppercase(), abbrev)
}

pub unsafe extern "win64" fn Bcp47GetLanguageName(tag: usize, name: *mut usize) -> HRESULT {
    Bcp47GetNlsForm(tag, name)
}

pub unsafe extern "win64" fn Bcp47GetExtensionSingletons(
    tag: usize,
    singletons: *mut usize,
) -> HRESULT {
    if singletons.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(singletons, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    let mut s = String::new();
    for (ch, _) in &parsed.extensions {
        s.push(*ch);
    }
    if !parsed.private_use.is_empty() {
        s.push('x');
    }
    write_hstring_out(&s, singletons)
}

pub unsafe extern "win64" fn Bcp47GetExtensionSubstring(
    tag: usize,
    singleton: WCHAR,
    ext_out: *mut usize,
) -> HRESULT {
    if ext_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ext_out, 0);
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    let ch = char::from_u32(singleton as u32)
        .unwrap_or('\0')
        .to_ascii_lowercase();
    if ch == 'x' {
        if parsed.private_use.is_empty() {
            return HRESULT_ERROR_NO_MATCH;
        }
        return write_hstring_out(&parsed.private_use.join("-"), ext_out);
    }
    if let Some((_, subs)) = parsed.extensions.iter().find(|(s, _)| *s == ch) {
        return write_hstring_out(&subs.join("-"), ext_out);
    }
    HRESULT_ERROR_NO_MATCH
}

pub unsafe extern "win64" fn Bcp47FromLcid(lcid: u32, tag_out: *mut usize) -> HRESULT {
    if tag_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(tag_out, 0);
    let mut buf = [0u16; 85];
    let n = crate::kernel32::string::LCIDToLocaleName(lcid, buf.as_mut_ptr(), 85, 0);
    if n <= 1 || (n as usize) > buf.len() {
        return E_INVALIDARG;
    }
    let s = String::from_utf16_lossy(&buf[..(n as usize - 1)]);
    write_hstring_out(&s, tag_out)
}

pub unsafe extern "win64" fn Bcp47BufferFromLcid(
    lcid: u32,
    buf: LPWSTR,
    cap: u32,
    written: *mut u32,
) -> HRESULT {
    if buf.is_null() || cap == 0 {
        return E_INVALIDARG;
    }
    let mut tmp = [0u16; 85];
    let n = crate::kernel32::string::LCIDToLocaleName(lcid, tmp.as_mut_ptr(), 85, 0);
    if n <= 1 || (n as usize) > tmp.len() {
        return E_INVALIDARG;
    }
    let req = n as u32;
    if !written.is_null() {
        std::ptr::write_unaligned(written, req);
    }
    if cap < req {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    write_wide_bytes_unaligned(buf, &tmp[..(n as usize - 1)]);
    S_OK
}

pub unsafe extern "win64" fn LcidFromBcp47(tag: usize, lcid_out: *mut u32) -> HRESULT {
    if lcid_out.is_null() {
        return E_POINTER;
    }
    let raw = hstring_to_rust(tag);
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    let nls = parsed.nls_form();
    let wide: Vec<u16> = nls.encode_utf16().chain(std::iter::once(0)).collect();
    let lcid = crate::kernel32::string::LocaleNameToLCID(wide.as_ptr(), 0);
    if lcid == 0 {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(lcid_out, lcid);
    S_OK
}

pub unsafe extern "win64" fn IsTransientLcid(lcid: u32, is_transient: *mut BOOL) -> HRESULT {
    if is_transient.is_null() {
        return E_POINTER;
    }
    // Windows transient LCIDs live in 0x2000..=0x4C00 with primary 0x00 / custom 0x1000.
    let transient = lcid == 0x1000 || (0x2000..=0x4C00).contains(&lcid);
    std::ptr::write_unaligned(is_transient, transient as BOOL);
    S_OK
}

pub unsafe extern "win64" fn Bcp47FindClosestLanguage(
    tag: usize,
    candidates: usize,
    delim: WCHAR,
    closest_out: *mut usize,
) -> HRESULT {
    if closest_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(closest_out, 0);
    let Some(target) = parse_bcp47(&hstring_to_rust(tag)) else {
        return E_INVALIDARG;
    };
    let list_str = hstring_to_rust(candidates);
    let mut best_score = 0.0f64;
    let mut best_tag: Option<String> = None;
    for cand in split_language_list(&list_str, delim) {
        if let Some(p) = parse_bcp47(&cand) {
            let sc = language_distance(&target, &p);
            if sc > best_score {
                best_score = sc;
                best_tag = Some(p.nls_form());
            }
        }
    }
    if let Some(best) = best_tag {
        write_hstring_out(&best, closest_out)
    } else {
        HRESULT_ERROR_NO_MATCH
    }
}

pub unsafe extern "win64" fn GetClosestMatchingUserLanguage(
    tag: usize,
    closest_out: *mut usize,
) -> HRESULT {
    if closest_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(closest_out, 0);
    let Some(target) = parse_bcp47(&hstring_to_rust(tag)) else {
        return E_INVALIDARG;
    };
    let langs = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_languages
        .clone();
    let mut best_score = 0.0f64;
    let mut best_tag: Option<String> = None;
    for cand in &langs {
        if let Some(p) = parse_bcp47(cand) {
            let sc = language_distance(&target, &p);
            if sc > best_score {
                best_score = sc;
                best_tag = Some(p.nls_form());
            }
        }
    }
    if let Some(best) = best_tag {
        write_hstring_out(&best, closest_out)
    } else {
        HRESULT_ERROR_NO_MATCH
    }
}

pub unsafe extern "win64" fn LanguageListAsMuiForm(
    langs_in: usize,
    delim: WCHAR,
    langs_out: *mut usize,
) -> HRESULT {
    if langs_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(langs_out, 0);
    let list = split_language_list(&hstring_to_rust(langs_in), delim);
    let mapped: Vec<String> = list
        .iter()
        .filter_map(|s| parse_bcp47(s).map(|p| p.nls_form()))
        .collect();
    let joined = join_languages(&mapped, delim);
    write_hstring_out(&joined, langs_out)
}

pub unsafe extern "win64" fn ResolveLanguages(
    preferred: usize,
    available: usize,
    delim: WCHAR,
    resolved_out: *mut usize,
) -> HRESULT {
    if resolved_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(resolved_out, 0);
    let pref = split_language_list(&hstring_to_rust(preferred), delim);
    let avail: Vec<Bcp47Tag> = split_language_list(&hstring_to_rust(available), delim)
        .iter()
        .filter_map(|s| parse_bcp47(s))
        .collect();
    let mut out = Vec::new();
    for p_str in &pref {
        if let Some(p_tag) = parse_bcp47(p_str) {
            let mut best: Option<(f64, String)> = None;
            for a_tag in &avail {
                let d = language_distance(&p_tag, a_tag);
                if d > 0.0 && best.as_ref().is_none_or(|(bs, _)| d > *bs) {
                    best = Some((d, a_tag.nls_form()));
                }
            }
            if let Some((_, matched)) = best {
                if !out.contains(&matched) {
                    out.push(matched);
                }
            }
        }
    }
    let joined = join_languages(&out, delim);
    write_hstring_out(&joined, resolved_out)
}

// ---------------------------------------------------------------------------
// Application & user language profile getters / setters
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetApplicationLanguageOverride(out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let val = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_override
        .clone()
        .unwrap_or_default();
    write_hstring_out(&val, out)
}

pub unsafe extern "win64" fn SetApplicationLanguageOverride(tag: usize) -> HRESULT {
    let raw = hstring_to_rust(tag);
    if raw.is_empty() {
        PROFILE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .app_override = None;
        return S_OK;
    }
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_override = Some(parsed.nls_form());
    S_OK
}

pub unsafe extern "win64" fn ClearApplicationLanguageOverride() -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_override = None;
    S_OK
}

pub unsafe extern "win64" fn GetApplicationManifestLanguages(
    delim: WCHAR,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let list = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_manifest_languages
        .clone();
    write_hstring_out(&join_languages(&list, delim), out)
}

pub unsafe extern "win64" fn SetApplicationManifestLanguages(
    langs: usize,
    delim: WCHAR,
) -> HRESULT {
    let list = split_language_list(&hstring_to_rust(langs), delim);
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_manifest_languages = list;
    S_OK
}

pub unsafe extern "win64" fn ClearApplicationManifestLanguages() -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .app_manifest_languages
        .clear();
    S_OK
}

pub unsafe extern "win64" fn GetApplicationLanguages(delim: WCHAR, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let list = {
        let st = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref ov) = st.app_override {
            vec![ov.clone()]
        } else if !st.app_manifest_languages.is_empty() {
            st.app_manifest_languages.clone()
        } else {
            st.user_languages.clone()
        }
    };
    write_hstring_out(&join_languages(&list, delim), out)
}

pub unsafe extern "win64" fn GetUserDisplayLanguageOverride(out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let val = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_display_override
        .clone()
        .unwrap_or_default();
    write_hstring_out(&val, out)
}

pub unsafe extern "win64" fn SetUserDisplayLanguageOverride(tag: usize) -> HRESULT {
    let raw = hstring_to_rust(tag);
    if raw.is_empty() {
        PROFILE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .user_display_override = None;
        return S_OK;
    }
    let Some(parsed) = parse_bcp47(&raw) else {
        return E_INVALIDARG;
    };
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_display_override = Some(parsed.nls_form());
    S_OK
}

pub unsafe extern "win64" fn ClearUserDisplayLanguageOverride() -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_display_override = None;
    S_OK
}

pub unsafe extern "win64" fn GetHttpAcceptLanguageOptOut(opt_out: *mut BOOL) -> HRESULT {
    if opt_out.is_null() {
        return E_POINTER;
    }
    let v = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .http_opt_out;
    std::ptr::write_unaligned(opt_out, v as BOOL);
    S_OK
}

pub unsafe extern "win64" fn SetHttpAcceptLanguageOptOut(opt_out: BOOL) -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .http_opt_out = opt_out != 0;
    S_OK
}

pub unsafe extern "win64" fn ClearHttpAcceptLanguageOptOut() -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .http_opt_out = false;
    S_OK
}

pub unsafe extern "win64" fn GetUserLocaleFromLanguageProfileOptOut(
    opt_out: *mut BOOL,
) -> HRESULT {
    if opt_out.is_null() {
        return E_POINTER;
    }
    let v = PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .locale_opt_out;
    std::ptr::write_unaligned(opt_out, v as BOOL);
    S_OK
}

pub unsafe extern "win64" fn SetUserLocaleFromLanguageProfileOptOut(opt_out: BOOL) -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .locale_opt_out = opt_out != 0;
    S_OK
}

pub unsafe extern "win64" fn ClearUserLocaleFromLanguageProfileOptOut() -> HRESULT {
    PROFILE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .locale_opt_out = false;
    S_OK
}

pub unsafe extern "win64" fn GetUserLanguagesForUser(
    _user: *mut c_void,
    delim: WCHAR,
    langs: *mut usize,
) -> HRESULT {
    GetUserLanguages(delim, langs)
}

pub unsafe extern "win64" fn GetUserLanguagesForAllUsers(
    delim: WCHAR,
    langs: *mut usize,
) -> HRESULT {
    GetUserLanguages(delim, langs)
}

pub unsafe extern "win64" fn GetDisplayLanguagesForAllUsers(
    delim: WCHAR,
    langs: *mut usize,
) -> HRESULT {
    GetUserLanguages(delim, langs)
}

pub unsafe extern "win64" fn AppendUserLanguages(langs: usize, delim: WCHAR) -> HRESULT {
    let added = split_language_list(&hstring_to_rust(langs), delim);
    let mut st = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
    for raw in added {
        if let Some(p) = parse_bcp47(&raw) {
            let norm = p.nls_form();
            if !st.user_languages.iter().any(|x| x.eq_ignore_ascii_case(&norm)) {
                st.user_languages.push(norm);
            }
        }
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    _class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    write_null_out(factory);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

// Remaining bcp47langs.spec exports returning honest E_NOTIMPL.
pub unsafe extern "win64" fn AppendUserLanguageInputMethods() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn AppendUserLanguageInternal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn Bcp47FromCompactTagInternal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn Bcp47FromHkl() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn Bcp47GetSubtagMapInternal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CompactTagFromBcp47Internal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetAppropriateUserLocaleForUserLanguages() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetAppropriateUserPreferredAndDisplayLanguagesForUser() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetInputMethodOverrideForUser() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetPendingUserDisplayLanguage() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetRelevantLocalesFromLanguageTags() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetSerializedUserLanguageProfile() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetSerializedUserLanguagesForUser() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetStartingUserDisplayLanguage() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetUserLanguageInputMethods() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn GetUserLanguageInputMethodsForUser() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn RemoveInputsForAllLanguagesInternal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn RemoveUserLanguageInputMethods() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetInputMethodOverride() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetPreviousUserDisplayLanguages() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetStartingUserDisplayLanguage() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetUserLanguageInputMethods() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetUserLanguagesInternal() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn SetUserLanguagesInternalCore() -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::{hstring_to_rust, rust_to_hstring, WindowsDeleteString};

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[test]
    fn get_user_languages_and_font_fallback() {
        unsafe {
            let mut h: usize = 0;
            assert_eq!(GetUserLanguages(b';' as u16, &mut h), S_OK);
            assert_ne!(h, 0);
            let s = hstring_to_rust(h);
            assert!(!s.is_empty());
            WindowsDeleteString(h);

            let mut buf = [0u16; 64];
            let mut req: usize = 0;
            assert_eq!(
                GetFontFallbackLanguageList(std::ptr::null(), buf.len(), buf.as_mut_ptr(), &mut req),
                S_OK
            );
            assert!(req >= 2);

            let en = wide_z("en-US");
            assert_eq!(
                GetFontFallbackLanguageList(en.as_ptr(), 0, buf.as_mut_ptr(), &mut req),
                E_INVALIDARG
            );
            assert_eq!(
                GetFontFallbackLanguageList(en.as_ptr(), 1, buf.as_mut_ptr(), &mut req),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!(req, 6);
            assert_eq!(
                GetFontFallbackLanguageList(en.as_ptr(), buf.len(), buf.as_mut_ptr(), &mut req),
                S_OK
            );
            assert_eq!(read_wide_z_unaligned(buf.as_ptr()).as_deref(), Some("en-US"));

            let bad = wide_z("deadbeef");
            assert_eq!(
                GetFontFallbackLanguageList(bad.as_ptr(), buf.len(), buf.as_mut_ptr(), &mut req),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn bcp47_normalization_nls_and_distance() {
        unsafe {
            let raw = rust_to_hstring("EN_latn_us-x-custom").unwrap();
            let mut nls: usize = 0;
            assert_eq!(Bcp47GetNlsForm(raw, &mut nls), S_OK);
            assert_eq!(hstring_to_rust(nls), "en-US");
            WindowsDeleteString(nls);

            let mut norm: usize = 0;
            assert_eq!(Bcp47Normalize(raw, &mut norm), S_OK);
            assert_eq!(hstring_to_rust(norm), "en-Latn-US-x-custom");
            WindowsDeleteString(norm);
            WindowsDeleteString(raw);

            let zh = rust_to_hstring("zh-chs").unwrap();
            let mut zh_nls: usize = 0;
            assert_eq!(Bcp47GetNlsForm(zh, &mut zh_nls), S_OK);
            assert_eq!(hstring_to_rust(zh_nls), "zh-Hans");
            WindowsDeleteString(zh_nls);
            WindowsDeleteString(zh);

            // Distance matching: delimiter and double-NUL multi-sz
            let target = wide_z("en-US");
            let list = wide_z("fr-FR;en-GB;en-US");
            let mut dist = 0.0f64;
            assert_eq!(
                GetDistanceOfClosestLanguageInList(
                    target.as_ptr(),
                    list.as_ptr(),
                    b';' as u16,
                    &mut dist
                ),
                S_OK
            );
            assert!((dist - 1.0).abs() < 1e-9);

            // Same language, different region
            let list_gb = wide_z("de-DE;en-GB");
            assert_eq!(
                GetDistanceOfClosestLanguageInList(
                    target.as_ptr(),
                    list_gb.as_ptr(),
                    b';' as u16,
                    &mut dist
                ),
                S_OK
            );
            assert!(dist > 0.0 && dist < 1.0);

            // Double-NUL multi-sz
            let mut multi: Vec<u16> = Vec::new();
            multi.extend("ja-JP".encode_utf16());
            multi.push(0);
            multi.extend("zh-Hans-CN".encode_utf16());
            multi.push(0);
            multi.push(0);
            let zh_cn = wide_z("zh-CN");
            assert_eq!(
                GetDistanceOfClosestLanguageInList(zh_cn.as_ptr(), multi.as_ptr(), 0, &mut dist),
                S_OK
            );
            assert!((dist - 1.0).abs() < 1e-9);

            // No match returns HRESULT_FROM_WIN32(ERROR_NO_MATCH)
            let fr = wide_z("fr-FR");
            assert_eq!(
                GetDistanceOfClosestLanguageInList(fr.as_ptr(), multi.as_ptr(), 0, &mut dist),
                HRESULT_ERROR_NO_MATCH
            );
            assert_eq!(dist, 0.0);

            // Directionality check
            let ar = rust_to_hstring("ar-SA").unwrap();
            let mut dir = 0u32;
            assert_eq!(Bcp47GetDirectionality(ar, &mut dir), S_OK);
            assert_eq!(dir, DIR_RTL);
            WindowsDeleteString(ar);

            // ISO subtag extraction & extension helpers
            let ext_tag = rust_to_hstring("sr-Cyrl-RS-u-ca-gregory-t-en").unwrap();
            let mut lang_out = 0usize;
            let mut script_out = 0usize;
            let mut region_out = 0usize;
            let mut sing_out = 0usize;
            let mut ext_out = 0usize;
            assert_eq!(Bcp47GetIsoLanguageCode(ext_tag, &mut lang_out), S_OK);
            assert_eq!(hstring_to_rust(lang_out), "sr");
            assert_eq!(Bcp47GetIsoScriptCode(ext_tag, &mut script_out), S_OK);
            assert_eq!(hstring_to_rust(script_out), "Cyrl");
            assert_eq!(Bcp47GetUnIsoRegionCode(ext_tag, &mut region_out), S_OK);
            assert_eq!(hstring_to_rust(region_out), "RS");
            assert_eq!(Bcp47GetExtensionSingletons(ext_tag, &mut sing_out), S_OK);
            assert_eq!(hstring_to_rust(sing_out), "tu");
            assert_eq!(
                Bcp47GetExtensionSubstring(ext_tag, b'u' as u16, &mut ext_out),
                S_OK
            );
            assert_eq!(hstring_to_rust(ext_out), "ca-gregory");
            for h in [ext_tag, lang_out, script_out, region_out, sing_out, ext_out] {
                WindowsDeleteString(h);
            }
        }
    }

    #[test]
    fn exports_present_in_bcp47langs_table() {
        for name in [
            "GetUserLanguages",
            "GetFontFallbackLanguageList",
            "Bcp47GetNlsForm",
            "GetDistanceOfClosestLanguageInList",
            "Bcp47Normalize",
            "Bcp47IsWellFormed",
            "Bcp47GetDistance",
            "GetUnIsoRegionCode",
        ] {
            assert!(
                crate::lookup("bcp47langs.dll", name).is_some(),
                "missing bcp47langs.dll export {name}"
            );
        }
        assert!(ORDINALS
            .iter()
            .any(|&(ord, nm)| ord == 1 && nm == "GetUnIsoRegionCode"));
    }
}
