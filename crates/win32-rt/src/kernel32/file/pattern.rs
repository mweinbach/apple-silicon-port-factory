//! DOS filename masks adapted from Wine 12.0-rc2 dlls/kernelbase/file.c
//! (fixup_mask) and dlls/ntdll/unix/file.c (match_filename_part).
//! Copyright 1993 Erik Bos and John Burton, 1996, 2004 Alexandre Julliard,
//! 2003 Eric Pouech, 2008 Jeff Zaroyko. SPDX-License-Identifier: LGPL-2.1-or-later

const ANY: u16 = b'*' as u16;
const ONE: u16 = b'?' as u16;
const DOT: u16 = b'.' as u16;
const DOS_STAR: u16 = b'<' as u16;
const DOS_QM: u16 = b'>' as u16;
const DOS_DOT: u16 = b'"' as u16;

fn units(text: &str, sensitive: bool) -> Vec<u16> {
    text.encode_utf16()
        .map(|u| {
            if sensitive {
                return u;
            }
            // Directory matching compares UTF-16 code units. Keep surrogate
            // pairs and letters with multi-character expansions intact.
            if let Some(c) = char::from_u32(u as u32) {
                let mut upper = c.to_uppercase();
                if let Some(first) = upper.next() {
                    if upper.next().is_none() && first.len_utf16() == 1 {
                        return first as u16;
                    }
                }
            }
            u
        })
        .collect()
}

pub(super) struct Mask {
    pattern: Vec<u16>,
    sensitive: bool,
}

impl Mask {
    pub(super) fn win32(text: &str, sensitive: bool) -> Self {
        let has_pattern = text.contains(['*', '?', '<', '>']);
        let no_extension = text.ends_with('.');
        let text = if has_pattern {
            text.trim_end_matches(['.', ' '])
        } else {
            text
        };
        let mut pattern = units(text, sensitive);
        if has_pattern {
            for i in 0..pattern.len() {
                if pattern[i] == DOT && matches!(pattern.get(i + 1).copied(), Some(ANY | ONE)) {
                    pattern[i] = DOS_DOT;
                } else if pattern[i] == ONE {
                    pattern[i] = DOS_QM;
                }
            }
            if no_extension {
                if let Some(last) = pattern.last_mut().filter(|c| **c == ANY) {
                    *last = DOS_STAR;
                }
            }
        }
        Self { pattern, sensitive }
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        if self.pattern == [ANY] || self.pattern == [ANY, DOS_DOT, ANY] {
            return true;
        }
        let name = units(if text == ".." { "." } else { text }, self.sensitive);
        let len = name.len();
        if !self
            .pattern
            .iter()
            .any(|&u| matches!(u, ANY | ONE | DOS_STAR | DOS_QM | DOS_DOT))
        {
            return name == self.pattern;
        }

        // Row j answers whether the current mask suffix accepts name[j..].
        // Work backwards, keeping just the previous row and the suffix
        // beyond a run of DOS_QM. No recursion or exponential star retries.
        let last_dot = name.iter().rposition(|&u| u == DOT);
        let mut suffix = vec![false; len + 1];
        let mut row = vec![false; len + 1];
        let mut after_questions = Vec::new();
        let mut questions_at_end = false;
        suffix[len] = true;
        for (i, &item) in self.pattern.iter().enumerate().rev() {
            if item == DOS_QM && self.pattern.get(i + 1) != Some(&DOS_QM) {
                after_questions.clone_from(&suffix);
                questions_at_end = i + 1 == self.pattern.len();
            }
            row[len] = suffix[len] && matches!(item, ANY | DOS_STAR | DOS_QM | DOS_DOT);
            for j in (0..len).rev() {
                row[j] = match item {
                    ANY => suffix[j] || row[j + 1],
                    // DOS_STAR may consume the final dot, but cannot
                    // continue into its extension from the left.
                    DOS_STAR if last_dot == Some(j) => suffix[j] || suffix[j + 1],
                    DOS_STAR => suffix[j] || row[j + 1],
                    ONE => suffix[j + 1],
                    DOS_QM if name[j] == DOT => {
                        if questions_at_end {
                            j + 1 == len
                        } else {
                            after_questions[j]
                        }
                    }
                    DOS_QM => suffix[j + 1],
                    DOS_DOT => name[j] == DOT && suffix[j + 1],
                    c => name[j] == c && suffix[j + 1],
                };
            }
            std::mem::swap(&mut row, &mut suffix);
        }
        suffix[0]
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::Mask;
    use std::ptr::null_mut;

    #[test]
    fn dos_masks_preserve_dots_optional_suffixes_and_utf16_unit_counts() {
        for (mask, name, expected) in [
            ("*.", "folder", true),
            ("*.", "x.log", false),
            ("*. ", "x.log", true),
            (".*", "..", true),
            ("foo.*", "FOO", true),
            ("file?.ext", "file.ext", true),
            ("file?.ext", "fileA.ext", true),
            ("file?.ext", "fileAB.ext", false),
            ("file??.ext", "file😀.ext", true),
            ("file?.ext", "file😀.ext", false),
            ("A<.txt", "a.b.txt", true),
            ("x>>\"*", "x", true),
            ("x>>\"*", "x.txt", true),
            ("x>>\"*", "x234.txt", false),
            ("x??", "x.", true),
            ("*..*", "a..b", true),
            ("*..*", "a.b", false),
            ("*.*.*", "folder", true),
        ] {
            assert_eq!(
                Mask::win32(mask, false).matches(name),
                expected,
                "{mask} against {name}"
            );
        }
        assert!(Mask::win32("file*.TXT", true).matches("file.TXT"));
        assert!(!Mask::win32("file*.TXT", true).matches("file.txt"));
        let repeated = "*a".repeat(512) + "b";
        assert!(!Mask::win32(&repeated, false).matches(&"a".repeat(512)));
    }

    #[test]
    fn directory_search_obeys_filter_case_and_reparse_information() {
        let dir = std::env::temp_dir().join(format!("port-dos-mask-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\dos-mask", &dir);
        std::fs::create_dir(dir.join("EntryDir")).unwrap();
        std::fs::write(dir.join("entry.txt"), b"abc").unwrap();
        let glob = to_wide_z(r"Q:\dos-mask\Entry*");
        let link = to_wide_z(r"Q:\dos-mask\EntryLink");
        let what = to_wide_z("missing");
        let mut raw = [0xadu8; 594];
        let out = unsafe { raw.as_mut_ptr().add(1) };
        unsafe {
            assert_eq!(CreateSymbolicLinkW(link.as_ptr(), what.as_ptr(), 0), 1);
            let h = FindFirstFileExW(glob.as_ptr(), 1, out, 1, null_mut(), 0);
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(from_wide(out.add(44).cast()), "EntryDir");
            assert_eq!(FindNextFileW(h, out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(FindClose(h), TRUE);
            let h = FindFirstFileExW(glob.as_ptr(), 1, out, 0, null_mut(), 1);
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(from_wide(out.add(44).cast()), "EntryDir");
            assert_eq!(FindNextFileW(h, null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(FindNextFileW(h, out), TRUE);
            assert_eq!(from_wide(out.add(44).cast()), "EntryLink");
            assert_ne!(
                out.cast::<u32>().read_unaligned() & FILE_ATTRIBUTE_REPARSE_POINT,
                0
            );
            assert_eq!(out.add(28).cast::<u64>().read_unaligned(), 0);
            assert_eq!(out.add(36).cast::<u32>().read_unaligned(), 0xa000_000c);
            assert_eq!(FindNextFileW(h, out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(FindClose(h), TRUE);
            assert_eq!(
                FindFirstFileExW(glob.as_ptr(), 1, out, 2, null_mut(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((raw[0], raw[593]), (0xad, 0xad));
            assert_eq!(DeleteFileW(link.as_ptr()), TRUE);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
