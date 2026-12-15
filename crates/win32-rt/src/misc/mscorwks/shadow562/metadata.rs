//! Pure, checked, restricted .NET 2.0 Fusion download/shadow-copy cache metadata parser.
//!
//! Independently verified against retail AMD64 `mscorwks.dll` (ImageBase `0x6427f330000`)
//! and `mscorwks.pdb`:
//! - Leaf directory parser `?ParseDLAsmDir@@YAJPEBGPEAU_FILETIME@@PEAPEAG@Z`
//!   (RVA `0x527190`, VA `0x6427f857190`) and writer
//!   `?GetDLAsmDir@@YAJPEAU_FILETIME@@PEBGPEAGK@Z` (RVA `0x29868c`):
//!   `8hex_8hex` (`FILETIME` low/high bytes via `BinToUnicodeHex` RVA `0x133470` /
//!   `UnicodeHexToBin` RVA `0x1135ec`), failing with `0x8007000b` (`ERROR_BAD_FORMAT`)
//!   on invalid syntax. Optional trailing `_modifier` suffixes (`len > 17`) are rejected
//!   as unsupported.
//! - `__AssemblyInfo__.ini` reader `?GetFusionInfo@@YAJPEAVCTransCache@@PEBG@Z`
//!   (RVA `0x24e834`, VA `0x6427f57e834`) and writer
//!   `?StoreFusionInfoToDownloadCache@@YAJPEAUIAssemblyName@@PEBGPEAK@Z`
//!   (RVA `0x28eee4`, VA `0x6427f5beee4`):
//!   two back-to-back UTF-16LE NUL-terminated strings with no BOM —
//!   custom display name (`<= 0x824` WCHARs incl. NUL) followed immediately by
//!   `CodebaseURL` (`<= 0x824` WCHARs incl. NUL).
//! - Custom display name parser `?ParseCustomDisplayName@CAssemblyName@@SAJPEBGPEAPEAUIAssemblyName@@@Z`
//!   (RVA `0x1cb8fc`, VA `0x6427f4fb8fc`), writer
//!   `?GetCustomDisplayName@CAssemblyName@@SAJPEAUIAssemblyName@@PEAGPEAKK@Z`
//!   (RVA `0x13e800`), and architecture mapper
//!   `?MapProcessorArchitectureToPEKIND@@YAJPEBGPEAW4__MIDL___MIDL_itf_fusion_0000_0002@@@Z`
//!   (RVA `0xf428c`):
//!   `Name,Major.Minor.Build.Revision,Culture,PublicKeyToken[,ProcessorArchitecture]`
//!   where `Culture` is empty for neutral, `PublicKeyToken` is empty or 16 hex chars,
//!   and optional `ProcessorArchitecture` is one of `MSIL`, `x86`, `IA64`, `AMD64`.
//! - Parent hash directory `?GetDLParentDir@@YAJPEBGPEAGK0@Z`
//!   (RVA `0x27f048`, VA `0x6427f5af048`) and `?CanonicalizeIdentity@@YAJPEAG@Z`
//!   (RVA `0x2a2c68`):
//!   formats `L"%ws%ws"` with `app_dir` (`%r9`) FIRST and `CodebaseURL` (`%rcx`) SECOND
//!   into a `0x929`-WCHAR buffer, lowercases ASCII (`A-Z` -> `a-z`), hashes the UTF-16LE
//!   bytes INCLUDING the trailing UTF-16LE NUL (`2 * len + 2` bytes) with SHA-1
//!   (`CALG_SHA1 = 0x8004`), and formats the first 4 digest bytes as 8 lowercase hex
//!   characters via `BinToUnicodeHex`.

use crate::misc::bcrypt::Digest;

const BAD_FORMAT: i32 = 0x8007_000bu32 as i32;

/// `StoreFusionInfoToDownloadCache` (RVA `0x28eee4`) caps each UTF-16LE string at
/// `0x824` WCHARs including its NUL terminator (`0x823` content code units).
const MAX_ENTRY_WCHARS: usize = 0x823;
pub(super) const MAX_METADATA_BYTES: usize = (MAX_ENTRY_WCHARS + 1) * 2 * 2;

/// `GetDLParentDir` (RVA `0x27f048`) formats `L"%ws%ws", app_dir, codebase_url` into
/// a `0x929`-WCHAR buffer (`0x928` content code units plus trailing UTF-16LE NUL).
const MAX_HASH_INPUT_WCHARS: usize = 0x928;

/// Safe length bounds for restricted simple components.
const MAX_SIMPLE_NAME_LEN: usize = 200;
const MAX_CULTURE_LEN: usize = 32;

/// Validate a Fusion download/shadow-copy cache entry's directory components and
/// `__AssemblyInfo__.ini` bytes, returning the verified safe ASCII assembly simple
/// name and whether the parent matches the `GetDLParentDir` SHA-1 prefix.
/// The caller checks for a payload before acting on a mismatched hash.
pub(super) fn entry(
    app_dir: &str,
    parent: &str,
    leaf: &str,
    metadata: &[u8],
) -> Result<(String, bool), i32> {
    validate_app_dir(app_dir)?;
    validate_parent_syntax(parent)?;
    validate_leaf_syntax(leaf)?;

    let (display_name, codebase_url) = parse_metadata_strings(metadata)?;
    let simple_name = parse_custom_display_name(&display_name)?;
    validate_codebase_url(&codebase_url)?;

    let combined_len = app_dir
        .len()
        .checked_add(codebase_url.len())
        .ok_or(BAD_FORMAT)?;
    if combined_len > MAX_HASH_INPUT_WCHARS {
        return Err(BAD_FORMAT);
    }

    let expected_parent = compute_parent_hash(app_dir, &codebase_url)?;
    Ok((
        simple_name,
        parent.as_bytes().eq_ignore_ascii_case(&expected_parent),
    ))
}

fn is_printable_ascii(b: u8) -> bool {
    (0x20..=0x7e).contains(&b)
}

fn validate_app_dir(app_dir: &str) -> Result<(), i32> {
    if app_dir.is_empty() || app_dir.len() > MAX_HASH_INPUT_WCHARS {
        return Err(BAD_FORMAT);
    }
    if !app_dir.bytes().all(is_printable_ascii) {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn validate_parent_syntax(parent: &str) -> Result<(), i32> {
    let bytes = parent.as_bytes();
    if bytes.len() != 8 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn validate_leaf_syntax(leaf: &str) -> Result<(), i32> {
    let bytes = leaf.as_bytes();
    if bytes.len() != 17 || bytes[8] != b'_' {
        return Err(BAD_FORMAT);
    }
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit)
        || !bytes[9..17].iter().all(u8::is_ascii_hexdigit)
    {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn parse_metadata_strings(metadata: &[u8]) -> Result<(String, String), i32> {
    if metadata.is_empty() || metadata.len() > MAX_METADATA_BYTES || (metadata.len() % 2) != 0 {
        return Err(BAD_FORMAT);
    }

    let mut units = Vec::with_capacity(metadata.len() / 2);
    for pair in metadata.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }

    // Explicitly reject UTF-16 BOMs (no BOM is written by StoreFusionInfoToDownloadCache).
    if matches!(units.first().copied(), Some(0xFEFF | 0xFFFE)) {
        return Err(BAD_FORMAT);
    }

    let first_nul = units.iter().position(|&u| u == 0).ok_or(BAD_FORMAT)?;
    let first_units = &units[..first_nul];
    let rest = &units[first_nul + 1..];

    let second_nul = rest.iter().position(|&u| u == 0).ok_or(BAD_FORMAT)?;
    // Must be exactly two back-to-back NUL-terminated UTF-16LE strings with no trailing data.
    if second_nul + 1 != rest.len() {
        return Err(BAD_FORMAT);
    }
    let second_units = &rest[..second_nul];

    let display_name = decode_printable_ascii_utf16(first_units)?;
    let codebase_url = decode_printable_ascii_utf16(second_units)?;
    Ok((display_name, codebase_url))
}

fn decode_printable_ascii_utf16(units: &[u16]) -> Result<String, i32> {
    if units.is_empty() || units.len() > MAX_ENTRY_WCHARS {
        return Err(BAD_FORMAT);
    }
    let mut out = String::with_capacity(units.len());
    for &u in units {
        if !(0x20..=0x7e).contains(&u) {
            return Err(BAD_FORMAT);
        }
        out.push(u as u8 as char);
    }
    Ok(out)
}

pub(in crate::misc::mscorwks) fn parse_custom_display_name(display_name: &str) -> Result<String, i32> {
    let mut parts = display_name.split(',');
    let name = parts.next().ok_or(BAD_FORMAT)?;
    let version = parts.next().ok_or(BAD_FORMAT)?;
    let culture = parts.next().ok_or(BAD_FORMAT)?;
    let public_key_token = parts.next().ok_or(BAD_FORMAT)?;
    let processor_arch = parts.next();
    if parts.next().is_some() {
        return Err(BAD_FORMAT);
    }

    validate_simple_name(name)?;
    validate_version(version)?;
    validate_culture(culture)?;
    validate_public_key_token(public_key_token)?;
    if let Some(arch) = processor_arch {
        validate_processor_architecture(arch)?;
    }

    Ok(name.to_owned())
}

fn is_windows_reserved_device_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or("");
    let bytes = stem.as_bytes();
    match bytes.len() {
        3 => {
            stem.eq_ignore_ascii_case("CON")
                || stem.eq_ignore_ascii_case("PRN")
                || stem.eq_ignore_ascii_case("AUX")
                || stem.eq_ignore_ascii_case("NUL")
        }
        4 => {
            (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
                && matches!(bytes[3], b'1'..=b'9')
        }
        _ => false,
    }
}

pub(in crate::misc::mscorwks) fn validate_simple_name(name: &str) -> Result<(), i32> {
    if name.is_empty() || name.len() > MAX_SIMPLE_NAME_LEN {
        return Err(BAD_FORMAT);
    }
    if name.starts_with('.') || name.ends_with('.') || name.contains("..") {
        return Err(BAD_FORMAT);
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(BAD_FORMAT);
    }
    if is_windows_reserved_device_name(name) {
        return Err(BAD_FORMAT);
    }
    // Simple assembly names must not carry a payload file extension.
    if ends_with_ignore_ascii_case(name, ".dll") || ends_with_ignore_ascii_case(name, ".exe") {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn ends_with_ignore_ascii_case(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.as_bytes()[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

fn validate_version(version: &str) -> Result<(), i32> {
    let mut count = 0usize;
    for part in version.split('.') {
        count += 1;
        if count > 4 || part.is_empty() || part.len() > 5 {
            return Err(BAD_FORMAT);
        }
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(BAD_FORMAT);
        }
        if part.parse::<u16>().is_err() {
            return Err(BAD_FORMAT);
        }
    }
    if count != 4 {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn validate_culture(culture: &str) -> Result<(), i32> {
    if culture.is_empty() {
        return Ok(());
    }
    if culture.len() > MAX_CULTURE_LEN {
        return Err(BAD_FORMAT);
    }
    for subtag in culture.split('-') {
        if subtag.is_empty() || subtag.len() > 8 {
            return Err(BAD_FORMAT);
        }
        if !subtag.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(BAD_FORMAT);
        }
    }
    Ok(())
}

fn validate_public_key_token(token: &str) -> Result<(), i32> {
    if token.is_empty() {
        return Ok(());
    }
    let bytes = token.as_bytes();
    if bytes.len() != 16 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn validate_processor_architecture(arch: &str) -> Result<(), i32> {
    if arch.eq_ignore_ascii_case("MSIL")
        || arch.eq_ignore_ascii_case("x86")
        || arch.eq_ignore_ascii_case("IA64")
        || arch.eq_ignore_ascii_case("AMD64")
    {
        Ok(())
    } else {
        Err(BAD_FORMAT)
    }
}

fn validate_codebase_url(url: &str) -> Result<(), i32> {
    let bytes = url.as_bytes();
    // Strict `file:///X:/...` form (rejects http(s), UNC `file://host/...`, drive-relative, etc.).
    if bytes.len() <= 11
        || !bytes[..8].eq_ignore_ascii_case(b"file:///")
        || !bytes[8].is_ascii_alphabetic()
        || bytes[9] != b':'
        || bytes[10] != b'/'
    {
        return Err(BAD_FORMAT);
    }

    let path = &url[11..];
    for segment in path.split('/') {
        validate_url_segment(segment)?;
    }
    Ok(())
}

fn validate_url_segment(segment: &str) -> Result<(), i32> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err(BAD_FORMAT);
    }
    if segment.starts_with(' ') || segment.ends_with(' ') || segment.ends_with('.') {
        return Err(BAD_FORMAT);
    }
    // Rejects `%`, `?`, `#`, `\`, `:`, quotes, wildcards, control chars, and non-ASCII.
    if !segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b' '))
    {
        return Err(BAD_FORMAT);
    }
    if is_windows_reserved_device_name(segment) {
        return Err(BAD_FORMAT);
    }
    Ok(())
}

fn compute_parent_hash(app_dir: &str, codebase_url: &str) -> Result<[u8; 8], i32> {
    // GetDLParentDir (RVA 0x27f048):
    //   StringCchPrintfW(buf, 0x929, L"%ws%ws", wzCustomPath /* app_dir */, wzCodebaseUrl);
    //   CanonicalizeIdentity(buf); // ASCII A-Z -> a-z
    //   CryptHashData(hHash, buf, (lstrlenW(buf) + 1) * 2, 0); // SHA-1 incl. UTF-16LE NUL
    //   BinToUnicodeHex(digest, 4, wzOut); // first 4 bytes -> 8 lowercase hex chars
    let total_wchars = app_dir
        .len()
        .checked_add(codebase_url.len())
        .and_then(|n| n.checked_add(1))
        .ok_or(BAD_FORMAT)?;
    let byte_len = total_wchars.checked_mul(2).ok_or(BAD_FORMAT)?;

    let mut utf16le = Vec::with_capacity(byte_len);
    for b in app_dir.bytes().chain(codebase_url.bytes()) {
        utf16le.push(b.to_ascii_lowercase());
        utf16le.push(0);
    }
    utf16le.push(0);
    utf16le.push(0);

    let digest = Digest::Sha1.hash(&utf16le);
    let prefix = digest.get(..4).ok_or(BAD_FORMAT)?;
    Ok(encode_lower_hex_4(prefix))
}

fn encode_lower_hex_4(bytes: &[u8]) -> [u8; 8] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = [0u8; 8];
    for i in 0..4 {
        let b = bytes[i];
        out[i * 2] = HEX[(b >> 4) as usize];
        out[i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::S_FALSE;

    fn payload_name(app: &str, parent: &str, leaf: &str, data: &[u8]) -> Result<String, i32> {
        let (name, matches) = entry(app, parent, leaf, data)?;
        matches.then_some(name).ok_or(S_FALSE)
    }

    fn encode_metadata(display_name: &str, codebase_url: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in display_name.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        for u in codebase_url.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn accepts_verified_vectors_four_and_five_fields() {
        let leaf = "01234567_89abcdef";

        // Vector 1: 4 fields, neutral culture, with 16-hex PublicKeyToken.
        // SHA-1(UTF-16LE("c:\\shadow\\appfile:///c:/app/sample.dll\0"))[..4] = 7f6abca9
        let meta1 = encode_metadata(
            "Sample,1.0.0.0,,b77a5c561934e089",
            "file:///C:/App/Sample.dll",
        );
        assert_eq!(
            payload_name(r"C:\Shadow\App", "7f6abca9", leaf, &meta1),
            Ok("Sample".to_owned())
        );

        // CanonicalizeIdentity lowercases both app_dir and CodebaseURL; parent/leaf hex is case-insensitive.
        assert_eq!(
            payload_name(r"c:\shadow\app", "7F6ABCA9", "01234567_89ABCDEF", &meta1),
            Ok("Sample".to_owned())
        );

        // Vector 2: 5 fields with culture, empty PublicKeyToken, and ProcessorArchitecture.
        // SHA-1(UTF-16LE("c:\\users\\test\\cache\\dl3file:///d:/bin/my.plugin.dll\0"))[..4] = f82d0954
        let meta2 = encode_metadata(
            "My.Plugin,2.3.45.6789,en-US,,MSIL",
            "file:///D:/Bin/My.Plugin.dll",
        );
        assert_eq!(
            payload_name(r"C:\Users\Test\Cache\dl3", "f82d0954", leaf, &meta2),
            Ok("My.Plugin".to_owned())
        );

        // Vector 3: trailing backslash in app_dir and space inside URL path segment, AMD64 arch.
        // SHA-1(UTF-16LE("c:\\cache\\app\\file:///c:/program files/demo/host.exe\0"))[..4] = c45525b8
        let meta3 = encode_metadata(
            "Demo_Host-1,65535.0.1.2,zh-Hans,0123456789abcdef,AMD64",
            "file:///C:/Program Files/Demo/Host.exe",
        );
        assert_eq!(
            payload_name(r"C:\Cache\App\", "c45525b8", leaf, &meta3),
            Ok("Demo_Host-1".to_owned())
        );

        // Vector 4: all remaining verified ProcessorArchitecture values (x86, IA64).
        // SHA-1(UTF-16LE("c:\\app\\shadowfile:///e:/libs/contoso.core.dll\0"))[..4] = 358140ba
        for arch in ["x86", "IA64", "msil", "amd64"] {
            let meta = encode_metadata(
                &format!("Contoso.Core,4.0.0.0,,b03f5f7f11d50a3a,{arch}"),
                "file:///E:/Libs/Contoso.Core.dll",
            );
            assert_eq!(
                payload_name(r"C:\App\Shadow", "358140ba", leaf, &meta),
                Ok("Contoso.Core".to_owned())
            );
        }
    }

    #[test]
    fn wrong_parent_hash_returns_s_false() {
        let leaf = "01234567_89abcdef";
        let meta = encode_metadata(
            "Sample,1.0.0.0,,b77a5c561934e089",
            "file:///C:/App/Sample.dll",
        );

        // Single-nibble mismatch.
        assert_eq!(
            payload_name(r"C:\Shadow\App", "7f6abca8", leaf, &meta),
            Err(S_FALSE)
        );
        // Reversed concatenation order (CodebaseURL + app_dir -> 4fd75e3d) must not match.
        assert_eq!(
            payload_name(r"C:\Shadow\App", "4fd75e3d", leaf, &meta),
            Err(S_FALSE)
        );
        // Missing UTF-16LE NUL terminator hash (d1cf6ae7) must not match.
        assert_eq!(
            payload_name(r"C:\Shadow\App", "d1cf6ae7", leaf, &meta),
            Err(S_FALSE)
        );
        // Different app_dir changes the expected hash.
        assert_eq!(
            payload_name(r"C:\Shadow\Other", "7f6abca9", leaf, &meta),
            Err(S_FALSE)
        );
    }

    #[test]
    fn rejects_invalid_parent_leaf_and_app_dir() {
        let meta = encode_metadata(
            "Sample,1.0.0.0,,b77a5c561934e089",
            "file:///C:/App/Sample.dll",
        );
        let leaf = "01234567_89abcdef";

        // Bad app_dir.
        assert_eq!(payload_name("", "7f6abca9", leaf, &meta), Err(BAD_FORMAT));
        assert_eq!(
            payload_name("C:\\Shadow\nApp", "7f6abca9", leaf, &meta),
            Err(BAD_FORMAT)
        );
        assert_eq!(
            payload_name("C:\\Shadow\\Äpp", "7f6abca9", leaf, &meta),
            Err(BAD_FORMAT)
        );

        // Bad parent syntax (must return BAD_FORMAT, not S_FALSE).
        for bad_parent in [
            "",
            "7f6abca",
            "7f6abca90",
            "7f6abcag",
            "../12345",
            "7f6a bca",
        ] {
            assert_eq!(
                payload_name(r"C:\Shadow\App", bad_parent, leaf, &meta),
                Err(BAD_FORMAT),
                "parent {bad_parent:?}"
            );
        }

        // Bad leaf syntax (including unsupported ParseDLAsmDir path modifier suffixes).
        for bad_leaf in [
            "",
            "01234567_89abcde",
            "01234567-89abcdef",
            "01234567_89abcdeg",
            "01234567_89abcdef_x86",
            "../34567_89abcdef",
        ] {
            assert_eq!(
                payload_name(r"C:\Shadow\App", "7f6abca9", bad_leaf, &meta),
                Err(BAD_FORMAT),
                "leaf {bad_leaf:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed_metadata_framing() {
        let app_dir = r"C:\Shadow\App";
        let parent = "7f6abca9";
        let leaf = "01234567_89abcdef";
        let valid = encode_metadata(
            "Sample,1.0.0.0,,b77a5c561934e089",
            "file:///C:/App/Sample.dll",
        );

        // Empty and odd byte count.
        assert_eq!(payload_name(app_dir, parent, leaf, &[]), Err(BAD_FORMAT));
        assert_eq!(
            payload_name(app_dir, parent, leaf, &valid[..valid.len() - 1]),
            Err(BAD_FORMAT)
        );

        // Missing second NUL terminator.
        assert_eq!(
            payload_name(app_dir, parent, leaf, &valid[..valid.len() - 2]),
            Err(BAD_FORMAT)
        );

        // Trailing NUL / trailing bytes after second string.
        let mut extra_nul = valid.clone();
        extra_nul.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            payload_name(app_dir, parent, leaf, &extra_nul),
            Err(BAD_FORMAT)
        );

        // UTF-16LE and UTF-16BE BOMs are rejected.
        for bom in [0xFEFFu16, 0xFFFEu16] {
            let mut with_bom = bom.to_le_bytes().to_vec();
            with_bom.extend_from_slice(&valid);
            assert_eq!(
                payload_name(app_dir, parent, leaf, &with_bom),
                Err(BAD_FORMAT)
            );
        }

        // Only one string present.
        let mut single = Vec::new();
        for u in "Sample,1.0.0.0,,b77a5c561934e089".encode_utf16() {
            single.extend_from_slice(&u.to_le_bytes());
        }
        single.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            payload_name(app_dir, parent, leaf, &single),
            Err(BAD_FORMAT)
        );

        // Non-ASCII character inside metadata.
        let non_ascii = encode_metadata(
            "Sample,1.0.0.0,,b77a5c561934e089",
            "file:///C:/App/Sämple.dll",
        );
        assert_eq!(
            payload_name(app_dir, parent, leaf, &non_ascii),
            Err(BAD_FORMAT)
        );
    }

    #[test]
    fn rejects_invalid_display_name_and_unsafe_simple_names() {
        let app_dir = r"C:\Shadow\App";
        let parent = "7f6abca9";
        let leaf = "01234567_89abcdef";
        let url = "file:///C:/App/Sample.dll";

        for bad_display in [
            // Wrong field counts.
            "Sample,1.0.0.0,",
            "Sample,1.0.0.0,,b77a5c561934e089,",
            "Sample,1.0.0.0,,b77a5c561934e089,MSIL,extra",
            // Unsafe or extension-bearing simple names.
            ",1.0.0.0,,",
            ".,1.0.0.0,,",
            "..,1.0.0.0,,",
            "Foo..Bar,1.0.0.0,,",
            ".Hidden,1.0.0.0,,",
            "Trailing.,1.0.0.0,,",
            "Dir/Sample,1.0.0.0,,",
            r"Dir\Sample,1.0.0.0,,",
            "Has Space,1.0.0.0,,",
            "\"Sample\",1.0.0.0,,",
            "CON,1.0.0.0,,",
            "nul.test,1.0.0.0,,",
            "COM1,1.0.0.0,,",
            "Sample.dll,1.0.0.0,,",
            "Sample.EXE,1.0.0.0,,",
            // Invalid versions.
            "Sample,1.0.0,,",
            "Sample,1.0.0.0.0,,",
            "Sample,1..0.0,,",
            "Sample,65536.0.0.0,,",
            "Sample,+1.0.0.0,,",
            "Sample,1.0.0.a,,",
            // Invalid cultures.
            "Sample,1.0.0.0,-en,",
            "Sample,1.0.0.0,en-,",
            "Sample,1.0.0.0,en--US,",
            "Sample,1.0.0.0,en/US,",
            "Sample,1.0.0.0,abcdefghi,",
            // Invalid PublicKeyToken ("null" is not valid in custom display names).
            "Sample,1.0.0.0,,null",
            "Sample,1.0.0.0,,b77a5c561934e08",
            "Sample,1.0.0.0,,b77a5c561934e0890",
            "Sample,1.0.0.0,,b77a5c561934e08g",
            // Invalid ProcessorArchitecture.
            "Sample,1.0.0.0,,,None",
            "Sample,1.0.0.0,,,arm64",
            "Sample,1.0.0.0,,,anycpu",
        ] {
            let meta = encode_metadata(bad_display, url);
            assert_eq!(
                payload_name(app_dir, parent, leaf, &meta),
                Err(BAD_FORMAT),
                "display_name {bad_display:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_or_unsupported_codebase_urls() {
        let app_dir = r"C:\Shadow\App";
        let parent = "7f6abca9";
        let leaf = "01234567_89abcdef";
        let display = "Sample,1.0.0.0,,b77a5c561934e089";

        for bad_url in [
            "http://example.com/Sample.dll",
            "https://example.com/Sample.dll",
            "file://server/share/Sample.dll",
            "file:////server/share/Sample.dll",
            r"C:\App\Sample.dll",
            "file:///1:/App/Sample.dll",
            "file:///C:/",
            "file:///C:/App/",
            "file:///C:/App//Sample.dll",
            "file:///C:/App/../Sample.dll",
            "file:///C:/App/./Sample.dll",
            r"file:///C:/App\Sample.dll",
            "file:///C:/App/Sample%20.dll",
            "file:///C:/App/Sample.dll?v=1",
            "file:///C:/App/Sample.dll#frag",
            "file:///C:/App/Sample.dll.",
            "file:///C:/CON/Sample.dll",
            "file:///C:/ App/Sample.dll",
        ] {
            let meta = encode_metadata(display, bad_url);
            assert_eq!(
                payload_name(app_dir, parent, leaf, &meta),
                Err(BAD_FORMAT),
                "codebase_url {bad_url:?}"
            );
        }
    }

    #[test]
    fn rejects_combined_hash_buffer_overflow() {
        let long_app_dir = "C:\\".to_owned() + &"a".repeat(MAX_HASH_INPUT_WCHARS - 10);
        let url = "file:///C:/App/Sample.dll"; // 25 chars -> total exceeds 0x928
        let meta = encode_metadata("Sample,1.0.0.0,,b77a5c561934e089", url);
        assert_eq!(
            payload_name(&long_app_dir, "00000000", "01234567_89abcdef", &meta),
            Err(BAD_FORMAT)
        );
    }
}
