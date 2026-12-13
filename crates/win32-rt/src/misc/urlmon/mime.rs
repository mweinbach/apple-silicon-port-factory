// Buffer matching, proposed MIME precedence and extension lookup adapted from
// Wine 12.0-rc2 dlls/urlmon/mimefilter.c (Copyright 2009 Jacek Caban for
// CodeWeavers), LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.
//
// Keep this path free of file opens and activation. A URL or proposed type
// is a hint to the detector, never authorization to dispatch a handler.

use super::*;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const PLAIN: &str = "text/plain";
const BINARY: &str = "application/octet-stream";
const HTML: &str = "text/html";
const XML: &str = "text/xml";

fn registered_type(extension: &str) -> Option<String> {
    // Accept one extension, never a path through the class registry.
    if extension.len() > 255
        || extension.len() < 2
        || extension.contains(['/', '\\'])
        || extension.chars().any(char::is_control)
    {
        return None;
    }
    let mut value = [0u16; 64];
    let mut size = std::mem::size_of_val(&value) as u32;
    let status = unsafe {
        crate::advapi32::RegGetValueW(
            HKCR,
            strings::to_wide_z(extension).as_ptr(),
            strings::to_wide_z("Content Type").as_ptr(),
            2, // RRF_RT_REG_SZ
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 || size < 4 || size % 2 != 0 {
        return None;
    }
    let (nul, data) = value.get(..size as usize / 2)?.split_last()?;
    if *nul != 0 || data.contains(&0) {
        return None;
    }
    let name = String::from_utf16(data).ok()?;
    media::canonical(&name).ok()?;
    Some(name)
}

pub(super) fn sniff_mime_from_url(url: &str) -> Option<String> {
    let no_qf = url.split(['?', '#']).next().unwrap_or(url);
    let dot = no_qf.rfind('.')?;
    let ext = no_qf[dot..].to_ascii_lowercase();
    if let Some(mime) = registered_type(&ext) {
        return Some(mime);
    }
    // Built-in associations for a guest without a populated Classes hive.
    let mime = match ext.as_str() {
        ".html" | ".htm" => "text/html",
        ".xml" => "text/xml",
        ".txt" | ".log" | ".ini" | ".cfg" => "text/plain",
        ".css" => "text/css",
        ".js" | ".mjs" => "application/javascript",
        ".json" => "application/json",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".bmp" => "image/bmp",
        ".webp" => "image/webp",
        ".ico" => "image/x-icon",
        ".tif" | ".tiff" => "image/tiff",
        ".pdf" => "application/pdf",
        ".zip" => "application/x-zip-compressed",
        ".gz" => "application/x-gzip-compressed",
        ".wav" => "audio/wav",
        ".mp3" => "audio/mpeg",
        ".ogg" => "audio/ogg",
        ".mp4" => "video/mp4",
        ".avi" => "video/avi",
        ".wasm" => "application/wasm",
        ".exe" | ".dll" => "application/x-msdownload",
        _ => return None,
    };
    Some(mime.to_string())
}

fn plain_char(byte: u8) -> bool {
    byte >= b' ' || matches!(byte, b'\t' | b'\r' | b'\n')
}

// HTML and XML are position-independent. A matching proposal wins even
// when the other signature occurs first. The tests require at least one
// byte beyond the tag prefix. The prefix itself is ASCII case-insensitive.
fn markup(buf: &[u8], preferred: Option<&str>, plain_prefix: bool) -> Option<&'static str> {
    let mut first = None;
    for (i, &byte) in buf.iter().enumerate() {
        if plain_prefix && !plain_char(byte) {
            break;
        }
        if byte != b'<' {
            continue;
        }
        let rest = &buf[i..];
        let found = if rest.len() >= 6
            && [b"<html", b"<head", b"<body"]
                .iter()
                .any(|tag| rest[..5].eq_ignore_ascii_case(*tag))
        {
            HTML
        } else if rest.len() >= 7 && rest[..6].eq_ignore_ascii_case(b"<?xml ") {
            XML
        } else {
            continue;
        };
        if preferred.is_none() || preferred == Some(found) {
            return Some(found);
        }
        first.get_or_insert(found);
    }
    first
}

// One table for ordinary byte signatures and for testing which MIME
// proposals are subject to verification.
type Signature = (&'static str, fn(&[u8]) -> bool);
const SIGNATURES: &[Signature] = &[
    ("text/richtext", |b| b.len() > 5 && b.starts_with(b"{\\rtf")),
    ("audio/basic", |b| b.len() > 4 && b.starts_with(b".snd")),
    ("audio/wav", |b| {
        b.len() > 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WAVE"
    }),
    ("image/gif", |b| {
        b.len() >= 6
            && (b[..6].eq_ignore_ascii_case(b"GIF87a") || b[..6].eq_ignore_ascii_case(b"GIF89a"))
    }),
    ("image/pjpeg", |b| b.len() > 2 && b.starts_with(b"\xff\xd8")),
    ("image/tiff", |b| {
        b.starts_with(b"MM\0*") || b.starts_with(b"II*\xff")
    }),
    ("image/x-png", |b| {
        b.len() > 8 && b.starts_with(b"\x89PNG\r\n\x1a\n")
    }),
    ("image/bmp", |b| {
        b.len() >= 14 && b.starts_with(b"BM") && b[6..10] == [0; 4]
    }),
    ("video/avi", |b| {
        b.len() > 12 && b.starts_with(b"RIFF") && &b[8..12] == b"AVI "
    }),
    ("video/mpeg", |b| {
        b.len() > 4 && b.starts_with(b"\0\0\x01") && matches!(b[3], 0xb3 | 0xba)
    }),
    ("application/postscript", |b| {
        b.len() > 2 && b.starts_with(b"%!")
    }),
    ("application/pdf", |b| b.len() > 4 && b.starts_with(b"%PDF")),
    ("application/x-zip-compressed", |b| {
        b.len() > 2 && b.starts_with(b"PK")
    }),
    ("application/x-gzip-compressed", |b| {
        b.len() > 2 && b.starts_with(b"\x1f\x8b")
    }),
    ("application/java", |b| {
        b.len() > 4 && b.starts_with(b"\xca\xfe\xba\xbe")
    }),
    ("application/x-msdownload", |b| {
        b.len() > 2 && b.starts_with(b"MZ")
    }),
    (PLAIN, |b| {
        b[..b.len().saturating_sub(1)]
            .iter()
            .copied()
            .all(plain_char)
    }),
];

fn known(name: &str) -> bool {
    matches!(name, HTML | XML | BINARY)
        || SIGNATURES.iter().any(|(candidate, _)| *candidate == name)
}

fn sniff<'a>(buf: &[u8], proposed: Option<&'a str>) -> &'a str {
    let proposed = proposed.filter(|mime| !matches!(*mime, PLAIN | BINARY));
    let markup_hint = proposed.filter(|mime| matches!(*mime, HTML | XML));
    if proposed.is_none() || markup_hint.is_some() {
        if let Some(mime) = markup(buf, markup_hint, false) {
            return mime;
        }
    } else if let Some(name) = proposed {
        // URLMON trusts types outside its own set. A mismatched known
        // non-markup type skips normal HTML/XML detection.
        if !known(name) {
            return name;
        }
    }
    if let Some((name, _)) = SIGNATURES.iter().find(|(_, matches)| matches(buf)) {
        return if *name == PLAIN {
            markup_hint.unwrap_or(PLAIN)
        } else {
            name
        };
    }
    match proposed {
        Some(_) if markup(buf, None, true).is_some() => PLAIN,
        Some(hint) => hint,
        None => BINARY,
    }
}

pub(super) fn detected_mime(
    url: Option<&str>,
    buffer: Option<&[u8]>,
    proposed: Option<&str>,
) -> Result<String, HRESULT> {
    match (buffer, proposed) {
        (Some(bytes), _) if !bytes.is_empty() => {
            let found = sniff(bytes, proposed);
            if matches!(found, PLAIN | BINARY) {
                if let Some(mime) = url
                    .and_then(sniff_mime_from_url)
                    .filter(|mime| !known(mime))
                {
                    return Ok(mime);
                }
            }
            Ok(found.split(';').next().unwrap_or_default().into())
        }
        (_, Some(name)) => Ok(name.split(';').next().unwrap_or_default().into()),
        // A supplied zero-length buffer explicitly requests buffer
        // detection. Only an absent buffer falls back to the URL alone.
        (Some(_), None) => Err(E_FAIL),
        (None, None) => url.and_then(sniff_mime_from_url).ok_or(E_FAIL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut, read_unaligned, write_unaligned};

    #[test]
    fn proposed_type_controls_where_urlmon_looks_for_markup() {
        let tags = b"<?xml version='1.0'?><BoDy>";
        assert_eq!(sniff(tags, None), XML);
        assert_eq!(sniff(tags, Some(HTML)), HTML);
        assert_eq!(sniff(tags, Some("image/pjpeg")), PLAIN);
        assert_eq!(sniff(b"MZ<html>", Some(PLAIN)), HTML);
        assert_eq!(
            sniff(b"MZ<html>", Some("image/pjpeg")),
            "application/x-msdownload"
        );
        assert_eq!(sniff(b"\x01<html>", Some("image/pjpeg")), "image/pjpeg");
        assert_eq!(sniff(b"<html>\x01xx", Some("image/pjpeg")), PLAIN);
        assert_eq!(sniff(b"<html", None), PLAIN);
        assert_eq!(sniff(b"<html>", None), HTML);
        assert_eq!(sniff(b"<?xml ", None), PLAIN);
        assert_eq!(sniff(b"<?xml x", None), XML);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n", None), BINARY);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n\0", None), "image/x-png");
        assert_eq!(
            sniff(b"<html>", Some("application/x-guest")),
            "application/x-guest"
        );
        assert_eq!(
            detected_mime(Some("a.htm"), Some(b"text"), None).as_deref(),
            Ok(PLAIN)
        );
        assert_eq!(
            detected_mime(Some("a.css"), Some(b"text"), None).as_deref(),
            Ok("text/css")
        );
    }

    #[test]
    fn empty_and_absent_buffers_differ_and_failure_preserves_output() {
        unsafe {
            let url = strings::to_wide_z("index.htm");
            let proposal = strings::to_wide_z("text/css; charset=utf-8");
            let mut raw = [0xa5u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<*mut u16>();
            let sentinel = 0xabcd_usize as *mut u16;
            write_unaligned(out, sentinel);
            let get = |buffer, hint| {
                FindMimeFromData(null_mut(), url.as_ptr(), buffer, 0, hint, 0, out, 0)
            };
            let supplied = b"data".as_ptr().cast();
            assert_eq!(get(supplied, null()), E_FAIL);
            assert_eq!(read_unaligned(out), sentinel);
            for (buf, hint, expected) in [
                (null(), null(), HTML),
                (supplied, proposal.as_ptr(), "text/css"),
            ] {
                assert_eq!(get(buf, hint), S_OK);
                let mime = read_unaligned(out);
                assert_eq!(strings::from_wide(mime), expected);
                crate::misc::ole32::CoTaskMemFree(mime.cast());
            }
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn extension_uses_only_valid_guest_associations() {
        unsafe {
            let ext = format!(".urlmon-mime-test-{}", std::process::id());
            let name = format!("example{ext}?query=.txt");
            let key = strings::to_wide_z(&ext);
            let field = strings::to_wide_z("Content Type");
            let store = |data: &str| {
                let value = strings::to_wide_z(data);
                assert_eq!(
                    crate::advapi32::RegSetKeyValueW(
                        HKCR,
                        key.as_ptr(),
                        field.as_ptr(),
                        1,
                        value.as_ptr().cast(),
                        (value.len() * 2) as u32
                    ),
                    0
                );
            };
            assert_eq!(sniff_mime_from_url(&name), None);
            store(r"application/invalid\subkey");
            assert_eq!(sniff_mime_from_url(&name), None);
            store("application/x-guest");
            assert_eq!(
                sniff_mime_from_url(&name).as_deref(),
                Some("application/x-guest")
            );
            assert_eq!(
                detected_mime(Some(&name), Some(b"plain"), None).as_deref(),
                Ok("application/x-guest")
            );
            assert_eq!(
                detected_mime(Some(&name), Some(b"PKxxx"), None).as_deref(),
                Ok("application/x-zip-compressed")
            );
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(HKCR, key.as_ptr(), field.as_ptr()),
                0
            );
            assert_eq!(crate::advapi32::RegDeleteKeyW(HKCR, key.as_ptr()), 0);
        }
    }
}
