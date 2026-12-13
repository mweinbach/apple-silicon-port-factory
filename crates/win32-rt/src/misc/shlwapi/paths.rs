//! SHLWAPI path manipulation. Adapted from Wine 12.0-rc2
//! dlls/kernelbase/path.c, dlls/shlwapi/path.c and dlls/shlwapi/ordinal.c.
//! Copyright 2018 Nikolay Sivov, 2018 Zhiyi Zhang, 2021–2023 Zebediah Figura
//! Copyright 1997 Marcus Meissner, 1998–2000 Juergen Schmied, 2001–2003 Jon Griffiths
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::file;
use crate::strings::{self, wlower, wupper};
use crate::types::{
    BOOL, E_INVALIDARG, FALSE, HRESULT, LPCSTR, LPCWSTR, LPSTR, LPWSTR, S_FALSE, S_OK, TRUE,
};
use std::ptr::{null, null_mut};

const MAX_PATH: usize = 260;

// Keep code-unit offsets for APIs that return pointers into the caller's string.
// Mutable operations snapshot the input before writing, including aliased inputs.
// Both WCHARs and pointer arrays may be unaligned.
trait Unit: Copy + Eq + From<u8> + Into<u16> {
    fn lower(self) -> Self;
    fn is_lower(self) -> bool;
    fn upper(self) -> Self;
}

impl Unit for u8 {
    fn lower(self) -> Self {
        self.to_ascii_lowercase()
    }
    fn is_lower(self) -> bool {
        self.is_ascii_lowercase()
    }
    fn upper(self) -> Self {
        self.to_ascii_uppercase()
    }
}

impl Unit for u16 {
    fn lower(self) -> Self {
        wlower(self)
    }
    fn is_lower(self) -> bool {
        char::from_u32(self as u32).is_some_and(char::is_lowercase)
    }
    fn upper(self) -> Self {
        wupper(self)
    }
}

unsafe fn units<T: Unit>(s: *const T) -> Vec<T> {
    let mut v = Vec::new();
    if !s.is_null() {
        loop {
            let ch = s.add(v.len()).read_unaligned();
            if ch == T::from(0) {
                break;
            }
            v.push(ch);
        }
    }
    v
}

unsafe fn put<T: Unit>(dst: *mut T, data: &[T]) {
    for (i, &v) in data.iter().enumerate() {
        dst.add(i).write_unaligned(v);
    }
    dst.add(data.len()).write_unaligned(T::from(0));
}

unsafe fn build_root<T: Unit>(out: *mut T, drive: i32) -> *mut T {
    if !out.is_null() && (0..26).contains(&drive) {
        put(
            out,
            &[T::from(b'A' + drive as u8), T::from(b':'), T::from(b'\\')],
        );
    }
    out
}

pub unsafe extern "win64" fn PathBuildRootA(out: LPSTR, drive: i32) -> LPSTR {
    build_root(out, drive)
}

pub unsafe extern "win64" fn PathBuildRootW(out: LPWSTR, drive: i32) -> LPWSTR {
    build_root(out, drive)
}

// File specs may contain wildcards and forward slashes. Only a drive /
// stream separator or backslash disqualifies a string in kernelbase/path.c.
pub unsafe extern "win64" fn PathIsFileSpecA(path: LPCSTR) -> BOOL {
    let Ok(mut bytes) = crate::misc::shell32::checked_units(path, strings::DEFAULT_MAX_STR_LEN)
    else {
        return FALSE;
    };
    if bytes.len() == strings::DEFAULT_MAX_STR_LEN {
        return FALSE;
    }
    bytes.push(0);
    let mut p = bytes.as_ptr();
    while p.read() != 0 {
        if matches!(p.read(), b':' | b'\\') {
            return FALSE;
        }
        p = crate::user32::misc::CharNextA(p);
    }
    TRUE
}

pub unsafe extern "win64" fn PathIsFileSpecW(path: LPCWSTR) -> BOOL {
    crate::misc::shell32::checked_units(path, strings::DEFAULT_MAX_STR_LEN).is_ok_and(|units| {
        units.len() < strings::DEFAULT_MAX_STR_LEN
            && !units.iter().any(|&unit| matches!(unit, 58 | 92))
    }) as BOOL
}

fn drive_number<T: Unit>(s: &[T]) -> i32 {
    if s.len() >= 2 && s[1] == T::from(b':') {
        let c = s[0].into();
        if c <= 127 && (c as u8).is_ascii_alphabetic() {
            return ((c as u8).to_ascii_uppercase() - b'A') as i32;
        }
    }
    -1
}

pub unsafe extern "win64" fn PathGetDriveNumberA(path: LPCSTR) -> i32 {
    drive_number(&strings::read_ansi_bytes_z(path, 2))
}

pub unsafe extern "win64" fn PathGetDriveNumberW(path: LPCWSTR) -> i32 {
    // Only the wide API accepts the extended drive prefix.
    let s = strings::read_wide_units_z(path, 6);
    drive_number(s.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&s))
}

fn skip_root<T: Unit>(s: &[T]) -> Option<usize> {
    let slash = T::from(b'\\');
    if s.starts_with(&[slash, slash]) {
        let server = s[2..].iter().position(|&c| c == slash)? + 3;
        Some(server + s[server..].iter().position(|&c| c == slash)? + 1)
    } else if s.len() >= 3 && s[1] == T::from(b':') && s[2] == slash {
        Some(3)
    } else {
        None
    }
}

pub unsafe extern "win64" fn PathSkipRootA(path: LPCSTR) -> LPSTR {
    skip_root(&units(path)).map_or(null_mut(), |n| path.add(n).cast_mut())
}

pub unsafe extern "win64" fn PathSkipRootW(path: LPCWSTR) -> LPWSTR {
    skip_root(&units(path)).map_or(null_mut(), |n| path.add(n).cast_mut())
}

pub unsafe extern "win64" fn PathSkipLeadingSlashesA(path: LPCSTR) -> LPCSTR {
    if !path.is_null() && path.read_unaligned() == b'/' && path.add(1).read_unaligned() == b'/' {
        path.add(2)
    } else {
        path
    }
}

fn is_server<T: Unit>(s: &[T]) -> bool {
    let slash = T::from(b'\\');
    s.starts_with(&[slash, slash]) && !s[2..].contains(&slash)
}

pub unsafe extern "win64" fn PathIsUNCServerA(path: LPCSTR) -> BOOL {
    is_server(&units(path)) as BOOL
}

pub unsafe extern "win64" fn PathIsUNCServerW(path: LPCWSTR) -> BOOL {
    is_server(&units(path)) as BOOL
}

fn network_path<T: Unit>(s: &[T]) -> BOOL {
    if s.starts_with(&[T::from(b'\\'), T::from(b'\\')]) {
        return TRUE;
    }
    let drive = drive_number(s);
    if drive < 0 {
        return FALSE;
    }
    let mut root = [0u16; 4];
    unsafe {
        PathBuildRootW(root.as_mut_ptr(), drive);
        (file::GetDriveTypeW(root.as_ptr()) == 4) as BOOL // DRIVE_REMOTE
    }
}

pub unsafe extern "win64" fn PathIsNetworkPathA(path: LPCSTR) -> BOOL {
    network_path(&strings::read_ansi_bytes_z(path, 2))
}

pub unsafe extern "win64" fn PathIsNetworkPathW(path: LPCWSTR) -> BOOL {
    network_path(&strings::read_wide_units_z(path, 2))
}

// SHLWAPI compares complete components. A common drive alone includes its
// separator in the count, while a shared directory normally excludes it.
fn prefix_len<T: Unit>(a: &[T], b: &[T]) -> usize {
    let slash = T::from(b'\\');
    let unc = [slash, slash];
    if a.starts_with(&unc) != b.starts_with(&unc) {
        return 0;
    }
    let mut i = if a.starts_with(&unc) { 2 } else { 0 };
    let mut len = 0;
    loop {
        let (x, y) = (a.get(i).copied(), b.get(i).copied());
        if x.unwrap_or(slash) == slash && y.unwrap_or(slash) == slash {
            len = i;
        }
        match (x, y) {
            (Some(x), Some(y)) if x.upper() == y.upper() => i += 1,
            _ => break,
        }
    }
    if len == 2 {
        3
    } else {
        len
    }
}

unsafe fn is_prefix<T: Unit>(prefix: *const T, path: *const T) -> BOOL {
    if prefix.is_null() || path.is_null() {
        return FALSE;
    }
    let prefix = units(prefix);
    (prefix_len(&units(path), &prefix) == prefix.len()) as BOOL
}

pub unsafe extern "win64" fn PathIsPrefixA(prefix: LPCSTR, path: LPCSTR) -> BOOL {
    is_prefix(prefix, path)
}

pub unsafe extern "win64" fn PathIsPrefixW(prefix: LPCWSTR, path: LPCWSTR) -> BOOL {
    is_prefix(prefix, path)
}

unsafe fn same_root<T: Unit>(a: *const T, b: *const T) -> BOOL {
    if a.is_null() || b.is_null() {
        return FALSE;
    }
    let a = units(a);
    skip_root(&a).is_some_and(|n| n <= prefix_len(&a, &units(b)) + 1) as BOOL
}

pub unsafe extern "win64" fn PathIsSameRootA(a: LPCSTR, b: LPCSTR) -> BOOL {
    same_root(a, b)
}

pub unsafe extern "win64" fn PathIsSameRootW(a: LPCWSTR, b: LPCWSTR) -> BOOL {
    same_root(a, b)
}

fn long_name<T: Unit>(path: &[T]) -> bool {
    let mut split = path.split(|&u| u == T::from(b'.'));
    path.contains(&T::from(b' '))
        || split.next().is_some_and(|s| s.len() > 8)
        || split.next().is_some_and(|s| s.len() > 3)
        || split.next().is_some()
}

pub unsafe extern "win64" fn PathIsLFNFileSpecA(path: LPCSTR) -> BOOL {
    long_name(&units(path)) as BOOL
}

pub unsafe extern "win64" fn PathIsLFNFileSpecW(path: LPCWSTR) -> BOOL {
    long_name(&units(path)) as BOOL
}

pub unsafe extern "win64" fn PathGetCharTypeW(ch: u16) -> u32 {
    const GCT_LFNCHAR: u32 = 1;
    const GCT_SHORTCHAR: u32 = 2;
    const GCT_WILD: u32 = 4;
    const GCT_SEPARATOR: u32 = 8;
    if ch >= 126 {
        return GCT_LFNCHAR | GCT_SHORTCHAR;
    }
    let c = ch as u8;
    match c {
        0..=31 | b'<' | b'>' | b'"' | b'|' | b'/' => 0,
        b'*' | b'?' => GCT_WILD,
        b'\\' | b':' => GCT_SEPARATOR,
        // Win32's short-name classification also admits odd punctuation
        // except semicolon (after removing wildcard and invalid characters).
        _ if c.is_ascii_alphanumeric()
            || (c & 1 != 0 && c != b';')
            || b"$&(.@^'".contains(&c)
            || c == 0x60 =>
        {
            GCT_LFNCHAR | GCT_SHORTCHAR
        }
        _ => GCT_LFNCHAR,
    }
}

pub unsafe extern "win64" fn PathGetCharTypeA(ch: u8) -> u32 {
    PathGetCharTypeW(ch.into())
}

pub unsafe extern "win64" fn PathIsValidCharW(ch: u16, class: u32) -> BOOL {
    // Ordinals 455/456 return the intersected mask, not a normalized BOOL.
    let classes = match ch {
        0..=31 => 0,
        32..=126 => match ch as u8 {
            b'/' | b'<' | b'>' | b'|' => 0,
            b'A'..=b'Z' | b'a'..=b'z' => u32::MAX,
            b'?' => 1,
            b'*' => 2,
            b'.' => 4,
            b'\\' => 8,
            b':' => 16,
            b';' => 32,
            b',' => 64,
            b' ' => 128,
            b'"' => 512,
            _ => 256,
        },
        _ => 256,
    };
    (classes & class) as BOOL
}

pub unsafe extern "win64" fn PathIsValidCharA(ch: u8, class: u32) -> BOOL {
    PathIsValidCharW(ch.into(), class)
}

unsafe fn args<T: Unit>(mut s: *const T) -> *mut T {
    if s.is_null() {
        return null_mut();
    }
    let mut quoted = false;
    loop {
        let c = s.read_unaligned();
        if c == T::from(0) {
            return s.cast_mut();
        }
        if c == T::from(b' ') && !quoted {
            return s.add(1).cast_mut();
        }
        if c == T::from(b'"') {
            quoted = !quoted;
        }
        s = s.add(1);
    }
}

pub unsafe extern "win64" fn PathGetArgsA(path: LPCSTR) -> LPSTR {
    args(path)
}

pub unsafe extern "win64" fn PathGetArgsW(path: LPCWSTR) -> LPWSTR {
    args(path)
}

unsafe fn remove_args<T: Unit>(path: *mut T) {
    let tail = args(path);
    if tail != path && tail.sub(1).read_unaligned() == T::from(b' ') {
        tail.sub(1).write_unaligned(T::from(0));
    }
}

pub unsafe extern "win64" fn PathRemoveArgsA(path: LPSTR) {
    remove_args(path)
}

pub unsafe extern "win64" fn PathRemoveArgsW(path: LPWSTR) {
    remove_args(path)
}

unsafe fn remove_blanks<T: Unit>(path: *mut T) {
    if path.is_null() {
        return;
    }
    let s = units(path);
    let space = T::from(b' ');
    let start = s.iter().position(|&c| c != space).unwrap_or(s.len());
    let end = s.iter().rposition(|&c| c != space).map_or(start, |i| i + 1);
    if start != 0 || end != s.len() {
        put(path, &s[start..end]);
    }
}

pub unsafe extern "win64" fn PathRemoveBlanksA(path: LPSTR) {
    remove_blanks(path)
}

pub unsafe extern "win64" fn PathRemoveBlanksW(path: LPWSTR) {
    remove_blanks(path)
}

unsafe fn quote_spaces<T: Unit>(path: *mut T) {
    let s = units(path);
    if s.len() + 3 < MAX_PATH && s.contains(&T::from(b' ')) {
        path.write_unaligned(T::from(b'"'));
        put(path.add(1), &s);
        path.add(s.len() + 1).write_unaligned(T::from(b'"'));
        path.add(s.len() + 2).write_unaligned(T::from(0));
    }
}

pub unsafe extern "win64" fn PathQuoteSpacesA(path: LPSTR) {
    quote_spaces(path)
}

pub unsafe extern "win64" fn PathQuoteSpacesW(path: LPWSTR) {
    quote_spaces(path)
}

unsafe fn unquote_spaces<T: Unit>(path: *mut T) {
    let s = units(path);
    let quote = T::from(b'"');
    if s.first() == Some(&quote) && s.last() == Some(&quote) {
        put(path, &s[1..(s.len() - 1).max(1)]);
    }
}

pub unsafe extern "win64" fn PathUnquoteSpacesA(path: LPSTR) {
    unquote_spaces(path)
}

pub unsafe extern "win64" fn PathUnquoteSpacesW(path: LPWSTR) {
    unquote_spaces(path)
}

unsafe fn make_pretty<T: Unit>(path: *mut T) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let s = units(path);
    if s.iter().any(|&c| c.is_lower()) {
        return FALSE;
    }
    for (i, c) in s.into_iter().enumerate().skip(1) {
        path.add(i).write_unaligned(c.lower());
    }
    TRUE
}

pub unsafe extern "win64" fn PathMakePrettyA(path: LPSTR) -> BOOL {
    make_pretty(path)
}

pub unsafe extern "win64" fn PathMakePrettyW(path: LPWSTR) -> BOOL {
    make_pretty(path)
}

fn extension<T: Unit>(s: &[T]) -> usize {
    match s
        .iter()
        .rposition(|&c| c == T::from(b'.') || c == T::from(b' ') || c == T::from(b'\\'))
    {
        Some(i) if s[i] == T::from(b'.') => i,
        _ => s.len(),
    }
}

unsafe fn change_extension<T: Unit>(path: *mut T, ext: *const T, replace: bool) -> BOOL {
    if path.is_null() || ext.is_null() {
        return FALSE;
    }
    let s = units(path);
    let offset = extension(&s);
    if !replace && offset != s.len() {
        return FALSE;
    }
    let ext = units(ext);
    if offset + ext.len() >= MAX_PATH {
        return FALSE;
    }
    put(path.add(offset), &ext);
    TRUE
}

pub unsafe extern "win64" fn PathAddExtensionA(path: LPSTR, ext: LPCSTR) -> BOOL {
    change_extension(path, ext, false)
}

pub unsafe extern "win64" fn PathAddExtensionW(path: LPWSTR, ext: LPCWSTR) -> BOOL {
    change_extension(path, ext, false)
}

pub unsafe extern "win64" fn PathRenameExtensionA(path: LPSTR, ext: LPCSTR) -> BOOL {
    change_extension(path, ext, true)
}

pub unsafe extern "win64" fn PathRenameExtensionW(path: LPWSTR, ext: LPCWSTR) -> BOOL {
    change_extension(path, ext, true)
}

unsafe fn undecorate<T: Unit>(path: *mut T) {
    let s = units(path);
    let end = extension(&s);
    if end < 3 || s[end - 1] != T::from(b']') {
        return;
    }
    let mut open = end - 2;
    while open > 0 && (48..=57).contains(&s[open].into()) {
        open -= 1;
    }
    if open > 0 && s[open] == T::from(b'[') && s[open - 1] != T::from(b'\\') {
        put(path.add(open), &s[end..]);
    }
}

pub unsafe extern "win64" fn PathUndecorateA(path: LPSTR) {
    undecorate(path)
}

pub unsafe extern "win64" fn PathUndecorateW(path: LPWSTR) {
    undecorate(path)
}

unsafe fn suffix<T: Unit>(path: *const T, choices: *const *const T, count: i32) -> *const T {
    if path.is_null() || choices.is_null() || count <= 0 {
        return null();
    }
    let s = units(path);
    for i in 0..count as usize {
        let p = choices.add(i).read_unaligned();
        if p.is_null() {
            continue;
        }
        let suffix = units(p);
        if suffix.len() < s.len() && s.ends_with(&suffix) {
            return p;
        }
    }
    null()
}

pub unsafe extern "win64" fn PathFindSuffixArrayA(
    path: LPCSTR,
    choices: *const LPCSTR,
    count: i32,
) -> LPCSTR {
    suffix(path, choices, count)
}

pub unsafe extern "win64" fn PathFindSuffixArrayW(
    path: LPCWSTR,
    choices: *const LPCWSTR,
    count: i32,
) -> LPCWSTR {
    suffix(path, choices, count)
}

unsafe fn icon_location<T: Unit>(path: *mut T) -> i32 {
    let s = units(path);
    let mut value = 0i32;
    if let Some(i) = s.iter().position(|&c| c == T::from(b',')) {
        path.add(i).write_unaligned(T::from(0));
        let mut digits = &s[i + 1..];
        // StrToInt rejects initial whitespace and '+' (unlike StrToIntEx).
        let negative = digits.first() == Some(&T::from(b'-'));
        if negative {
            digits = &digits[1..];
        }
        for &c in digits {
            let d: u16 = c.into();
            if !(48..=57).contains(&d) {
                break;
            }
            value = value.wrapping_mul(10).wrapping_add((d - 48) as i32);
        }
        if negative {
            value = value.wrapping_neg();
        }
    }
    unquote_spaces(path);
    remove_blanks(path);
    value
}

pub unsafe extern "win64" fn PathParseIconLocationA(path: LPSTR) -> i32 {
    icon_location(path)
}

pub unsafe extern "win64" fn PathParseIconLocationW(path: LPWSTR) -> i32 {
    icon_location(path)
}

// Compact in code units, reserving space for the NUL. Keep the separator
// preceding the filename even when both the directory and filename elide.
fn compact<T: Unit>(s: &[T], max: usize) -> Vec<T> {
    let dot = T::from(b'.');
    let room = max.saturating_sub(1);
    if s.len() < room {
        return s.to_vec();
    }
    if room <= 3 {
        return vec![dot; room];
    }
    let slash = T::from(b'\\');
    let forward = T::from(b'/');
    let separator = s.windows(2).rposition(|w| {
        (w[0] == slash || w[0] == forward || w[0] == T::from(b':'))
            && w[1] != slash
            && w[1] != forward
    });
    let Some(i) = separator else {
        let mut out = s[..room - 3].to_vec();
        out.extend([dot; 3]);
        return out;
    };
    if s.len() - i + 3 <= room {
        let mut out = s[..room - (s.len() - i) - 3].to_vec();
        out.extend([dot; 3]);
        out.extend_from_slice(&s[i..]);
        return out;
    }
    let mut out = vec![dot, dot, dot, s[i]];
    let keep = room.saturating_sub(7);
    out.extend_from_slice(&s[i + 1..i + 1 + keep]);
    out.resize(room, dot);
    out
}

pub unsafe extern "win64" fn PathCompactPathExW(
    out: LPWSTR,
    path: LPCWSTR,
    max: u32,
    _flags: u32,
) -> BOOL {
    if out.is_null() || path.is_null() || max == 0 {
        return FALSE;
    }
    put(out, &compact(&units(path), max as usize));
    TRUE
}

pub unsafe extern "win64" fn PathCompactPathExA(
    out: LPSTR,
    path: LPCSTR,
    max: u32,
    _flags: u32,
) -> BOOL {
    if out.is_null() || path.is_null() || max == 0 {
        return FALSE;
    }
    let text = strings::from_ansi(path);
    let compacted = compact(&strings::to_wide(&text), max as usize);
    let result = String::from_utf16_lossy(&compacted);
    // The runtime uses UTF-8 for ACP. A code-unit limit must never cause a
    // multibyte result to overflow the caller's byte budget.
    if !result.is_empty() && result.len() >= max as usize {
        return FALSE;
    }
    put(out, result.as_bytes());
    TRUE
}

pub unsafe extern "win64" fn PathFileExistsAndAttributesA(path: LPCSTR, attrs: *mut u32) -> BOOL {
    let value = if path.is_null() {
        file::INVALID_FILE_ATTRIBUTES
    } else {
        file::GetFileAttributesA(path)
    };
    if !attrs.is_null() {
        attrs.write_unaligned(value);
    }
    (value != file::INVALID_FILE_ATTRIBUTES) as BOOL
}

pub unsafe extern "win64" fn PathFileExistsAndAttributesW(path: LPCWSTR, attrs: *mut u32) -> BOOL {
    if path.is_null() {
        return FALSE;
    }
    let value = file::GetFileAttributesW(path);
    if !attrs.is_null() {
        attrs.write_unaligned(value);
    }
    (value != file::INVALID_FILE_ATTRIBUTES) as BOOL
}

fn system_folder(attrs: u32) -> BOOL {
    const FILE_ATTRIBUTE_SYSTEM: u32 = 4;
    (attrs != file::INVALID_FILE_ATTRIBUTES
        && attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0
        && attrs & (file::FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_SYSTEM) != 0) as BOOL
}

pub unsafe extern "win64" fn PathIsSystemFolderA(path: LPCSTR, attrs: u32) -> BOOL {
    system_folder(if !path.is_null() && path.read_unaligned() != 0 {
        file::GetFileAttributesA(path)
    } else {
        attrs
    })
}

pub unsafe extern "win64" fn PathIsSystemFolderW(path: LPCWSTR, attrs: u32) -> BOOL {
    system_folder(if !path.is_null() && path.read_unaligned() != 0 {
        file::GetFileAttributesW(path)
    } else {
        attrs
    })
}

fn directory_empty(path: &str) -> BOOL {
    let len = path.encode_utf16().count() + usize::from(!path.ends_with('\\'));
    if path.is_empty() || len > MAX_PATH - 4 {
        return FALSE;
    }
    // read_dir already omits "." and "..". Reading an inaccessible directory
    // or receiving an I/O error on the first entry must not imply emptiness.
    let Ok(host) = file::host_path(path) else {
        return FALSE;
    };
    std::fs::read_dir(host).is_ok_and(|mut entries| entries.next().is_none()) as BOOL
}

pub unsafe extern "win64" fn PathIsDirectoryEmptyA(path: LPCSTR) -> BOOL {
    directory_empty(&strings::from_ansi(path))
}

pub unsafe extern "win64" fn PathIsDirectoryEmptyW(path: LPCWSTR) -> BOOL {
    directory_empty(&strings::from_wide(path))
}

fn unexpand(s: &[u16], get: impl Fn(&str) -> Option<String>) -> Option<Vec<u16>> {
    const NAMES: [&str; 6] = [
        "ALLUSERSPROFILE",
        "APPDATA",
        "ProgramFiles",
        "SystemRoot",
        "SystemDrive",
        "USERPROFILE",
    ];
    let mut best = None;
    let mut matched = 0;
    for name in NAMES {
        let Some(value) = get(name) else {
            continue;
        };
        let prefix = strings::to_wide(&value);
        if prefix.len() > matched
            && prefix.len() < MAX_PATH
            && prefix.len() <= s.len()
            && prefix.iter().zip(s).all(|(&x, &y)| wupper(x) == wupper(y))
        {
            best = Some(name);
            matched = prefix.len();
        }
    }
    let mut result = strings::to_wide(&format!("%{}%", best?));
    result.extend_from_slice(&s[matched..]);
    Some(result)
}

pub unsafe extern "win64" fn PathUnExpandEnvStringsW(path: LPCWSTR, out: LPWSTR, len: u32) -> BOOL {
    if out.is_null() || path.is_null() {
        return FALSE;
    }
    let Some(result) = unexpand(&units(path), crate::process::get_env) else {
        return FALSE;
    };
    if result.len() >= len as usize {
        return FALSE;
    }
    put(out, &result);
    TRUE
}

pub unsafe extern "win64" fn PathUnExpandEnvStringsA(path: LPCSTR, out: LPSTR, len: u32) -> BOOL {
    if out.is_null() || path.is_null() {
        return FALSE;
    }
    let text = strings::to_wide(&strings::from_ansi(path));
    let Some(result) = unexpand(&text, crate::process::get_env) else {
        return FALSE;
    };
    if result.len() >= MAX_PATH {
        return FALSE;
    }
    let result = String::from_utf16_lossy(&result);
    // Wine's A variant probes WideCharToMultiByte including the terminator
    // and requires one further byte before it copies.
    if result.len() + 2 > len as usize {
        return FALSE;
    }
    put(out, result.as_bytes());
    TRUE
}

// Greedy matching with a single retry point avoids exponential recursion on
// untrusted masks while preserving '?' as one UTF-16 code unit.
fn match_mask(s: &[u16], mask: &[u16]) -> bool {
    if mask == [42, 46, 42] {
        return true;
    } // *.* also matches extensionless files
    let (mut i, mut j) = (0, 0);
    let mut star = None;
    while i < s.len() {
        if mask.get(j) == Some(&42) {
            j += 1;
            star = Some((i, j));
        } else if j < mask.len() && (mask[j] == 63 || wupper(mask[j]) == wupper(s[i])) {
            i += 1;
            j += 1;
        } else if let Some((retry, after)) = star {
            i = retry + 1;
            j = after;
            star = Some((i, j));
        } else {
            return false;
        }
    }
    mask[j..].iter().all(|&c| c == 42)
}

fn match_spec(s: &[u16], masks: &[u16], flags: u32) -> HRESULT {
    const PMSF_MULTIPLE: u32 = 1;
    const PMSF_DONT_STRIP_SPACES: u32 = 0x10000;
    if flags & !(PMSF_MULTIPLE | PMSF_DONT_STRIP_SPACES) != 0 {
        return E_INVALIDARG;
    }
    let multiple = flags & PMSF_MULTIPLE != 0;
    for mut mask in masks.split(|&c| multiple && c == 59) {
        if flags & PMSF_DONT_STRIP_SPACES == 0 {
            while mask.first() == Some(&32) {
                mask = &mask[1..];
            }
        }
        if !mask.is_empty() && match_mask(s, mask) {
            return S_OK;
        }
    }
    S_FALSE
}

pub unsafe extern "win64" fn PathMatchSpecExW(path: LPCWSTR, mask: LPCWSTR, flags: u32) -> HRESULT {
    if path.is_null() || mask.is_null() {
        return E_INVALIDARG;
    }
    match_spec(&units(path), &units(mask), flags)
}

pub unsafe extern "win64" fn PathMatchSpecExA(path: LPCSTR, mask: LPCSTR, flags: u32) -> HRESULT {
    if path.is_null() || mask.is_null() {
        return E_INVALIDARG;
    }
    match_spec(
        &strings::to_wide(&strings::from_ansi(path)),
        &strings::to_wide(&strings::from_ansi(mask)),
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn file_specs_accept_slash_and_wildcards_but_reject_colon_and_backslash() {
        unsafe {
            assert_eq!(PathIsFileSpecA(null()), FALSE);
            assert_eq!(PathIsFileSpecW(null()), FALSE);
            for (text, expected) in [
                ("", TRUE),
                ("*.txt", TRUE),
                ("a/b", TRUE),
                (r"foo\bar", FALSE),
                ("n:ads", FALSE),
                ("C:", FALSE),
                ("上🐈", TRUE),
            ] {
                let mut a = text.as_bytes().to_vec();
                a.push(0);
                let mut w = vec![0x68u8];
                for unit in to_wide_z(text) {
                    w.extend_from_slice(&unit.to_le_bytes());
                }
                assert_eq!(PathIsFileSpecA(a.as_ptr()), expected);
                assert_eq!(PathIsFileSpecW(w.as_ptr().add(1).cast()), expected);
            }
        }
    }

    #[test]
    fn roots_and_argument_pointers_preserve_guest_offsets() {
        unsafe {
            let mut packed = [0xcdu8; 91];
            let p = packed.as_mut_ptr().add(1).cast::<u16>();
            put(p, &strings::to_wide(r"\\?\z:\abc"));
            assert_eq!(PathGetDriveNumberW(p), 25);
            assert_eq!(PathSkipRootW(p), p.add(7));
            assert_eq!(PathGetDriveNumberA(b"\\\\?\\z:\\abc\0".as_ptr()), -1);
            let name = r#""C:\two words.exe" -q"#;
            put(p, &strings::to_wide(name));
            assert_eq!(PathGetArgsW(p), p.add(name.len() - 2));
            PathRemoveArgsW(p);
            PathUnquoteSpacesW(p);
            assert_eq!(strings::from_wide(p), r"C:\two words.exe");
            PathQuoteSpacesW(p);
            assert_eq!(strings::from_wide(p), r#""C:\two words.exe""#);
            assert_eq!(packed[0], 0xcd);
            assert!(PathSkipRootW(null()).is_null());
            assert_eq!(PathGetDriveNumberW(null()), -1);
            assert_eq!(PathIsUNCServerW(to_wide_z(r"\\server").as_ptr()), TRUE);
            assert_eq!(
                PathIsUNCServerW(to_wide_z(r"\\server\share").as_ptr()),
                FALSE
            );
            assert_eq!(
                PathIsSameRootW(
                    to_wide_z(r"\\server\one\a").as_ptr(),
                    to_wide_z(r"\\server\two\b").as_ptr()
                ),
                FALSE
            );
        }
    }

    #[test]
    fn icon_indexes_extensions_and_component_boundaries() {
        unsafe {
            let mut icon = *b"\"foo bar.dll\",-17\0";
            assert_eq!(PathParseIconLocationA(icon.as_mut_ptr()), -17);
            assert_eq!(strings::from_ansi(icon.as_ptr()), "foo bar.dll");
            let mut spaced = *b"abc, 2\0";
            assert_eq!(PathParseIconLocationA(spaced.as_mut_ptr()), 0);
            let mut buf = [0u8; 260];
            put(buf.as_mut_ptr(), b"foo[3].txt");
            PathUndecorateA(buf.as_mut_ptr());
            assert_eq!(strings::from_ansi(buf.as_ptr()), "foo.txt");
            assert_eq!(
                PathAddExtensionA(buf.as_mut_ptr(), b".dll\0".as_ptr()),
                FALSE
            );
            assert_eq!(
                PathRenameExtensionA(buf.as_mut_ptr(), b".dll\0".as_ptr()),
                TRUE
            );
            assert_eq!(strings::from_ansi(buf.as_ptr()), "foo.dll");
            assert_eq!(
                PathIsPrefixA(b"C:\\dir\0".as_ptr(), b"c:\\DIR\\x\0".as_ptr()),
                TRUE
            );
            assert_eq!(
                PathIsPrefixA(b"C:\\dir\0".as_ptr(), b"c:\\directory\0".as_ptr()),
                FALSE
            );
            assert_eq!(PathGetCharTypeA(b'*'), 4);
            assert_eq!(PathGetCharTypeW(92), 8);
            assert_eq!(PathIsValidCharA(b'*', 3), 2);
            assert_eq!(PathIsValidCharA(b'?', 2), 0);
            assert_eq!(PathIsSystemFolderA(null(), 0x11), TRUE);
            assert_eq!(
                PathIsSystemFolderW(null(), file::INVALID_FILE_ATTRIBUTES),
                FALSE
            );
        }
    }

    #[test]
    fn compaction_never_writes_beyond_the_advertised_capacity() {
        let path = to_wide_z(r"C:\long\deep\file.bin");
        for cap in 0..=26 {
            let mut dst = [0xccccu16; 28];
            let ret = unsafe { PathCompactPathExW(dst.as_mut_ptr(), path.as_ptr(), cap, 0) };
            assert_eq!(ret, (cap != 0) as BOOL);
            assert_eq!(dst[cap as usize], 0xcccc);
            assert!(cap == 0 || dst[..cap as usize].contains(&0));
            if cap == 14 {
                assert_eq!(
                    unsafe { strings::from_wide(dst.as_ptr()) },
                    r"C...\file.bin"
                );
            }
        }
    }

    #[test]
    fn masks_and_environment_use_the_correct_precedence() {
        unsafe {
            let name = b"readme.TXT\0".as_ptr();
            let alternatives = b"*.exe; *.t?t\0".as_ptr();
            assert_eq!(PathMatchSpecExA(name, alternatives, 1), S_OK);
            assert_eq!(PathMatchSpecExA(name, alternatives, 0), S_FALSE);
            assert_eq!(PathMatchSpecExA(name, alternatives, 0x10001), S_FALSE);
            assert_eq!(PathMatchSpecExA(name, alternatives, 2), E_INVALIDARG);
            assert_eq!(PathMatchSpecExA(null(), alternatives, 0), E_INVALIDARG);
            assert_eq!(
                PathMatchSpecExA(b"readme\0".as_ptr(), b"*.*\0".as_ptr(), 0),
                S_OK
            );
        }
        let result = unexpand(&strings::to_wide(r"C:\Windows\Temp"), |name| match name {
            "SystemDrive" => Some("C:".into()),
            "SystemRoot" => Some(r"C:\WINDOWS".into()),
            _ => None,
        });
        assert_eq!(result, Some(strings::to_wide(r"%SystemRoot%\Temp")));
    }
}
