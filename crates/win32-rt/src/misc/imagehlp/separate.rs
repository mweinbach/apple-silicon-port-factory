//! Separate DBG files. The public layout is IMAGE_SEPARATE_DEBUG_HEADER
//! and IMAGE_DEBUG_DIRECTORY (winnt.h). Path rules and the checksum
//! mismatch flag follow Microsoft's SplitSymbols and UpdateDebugInfoFileEx.
//! Only a local symbol file is created. PDBs are never edited here.

use super::disk::{
    buffer, checksum, dword, finish, set_dword, word, Layout, Result, Snapshot, BAD_IMAGE,
    MAX_BYTES, TOO_LARGE,
};
use crate::misc::dbghelp::paths_local::{absolute_local, create_symbol_file, local_file, Unit};
use crate::types::*;
use pe_image::consts::{
    IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR, IMAGE_DIRECTORY_ENTRY_DEBUG,
    IMAGE_DIRECTORY_ENTRY_EXPORT, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_I386,
    IMAGE_SCN_CNT_CODE, IMAGE_SCN_MEM_EXECUTE,
};
use std::ops::Range;

const REMOVE_PRIVATE: u32 = 1;
const EXTRACT_ALL: u32 = 2;
const PATH_IS_SRC: u32 = 4;
const STRIPPED: u16 = 0x200;
const MISMATCH: u16 = 0x8000;
const HEADER: usize = 48;
const ROW: usize = 28;
const CODEVIEW: u32 = 2;
const FPO: u32 = 3;
const MISC: u32 = 4;
const INVALID: u32 = err::ERROR_INVALID_DATA;

fn put_word(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

struct Info {
    machine: u16,
    characteristics: u16,
    timestamp: u32,
    checksum: u32,
    base: u32,
    size: u32,
    count: u32,
    alignment: u32,
}

impl Info {
    fn from_nt(bytes: &[u8]) -> Result<Self> {
        if !bytes.starts_with(b"PE\0\0") || word(bytes, 20)? < 68 {
            return Err(BAD_IMAGE);
        }
        let machine = word(bytes, 4)?;
        match (machine, word(bytes, 24)?) {
            (IMAGE_FILE_MACHINE_I386, 0x10b) => (),
            (IMAGE_FILE_MACHINE_AMD64, 0x20b) => {
                // The separate-file header only has a 32-bit ImageBase.
                if dword(bytes, 52)? != 0 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
            }
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
        let count = u32::from(word(bytes, 6)?);
        let size = dword(bytes, 80)?;
        let alignment = dword(bytes, 56)?;
        if count > 96 || size == 0 || !alignment.is_power_of_two() {
            return Err(BAD_IMAGE);
        }
        Ok(Self {
            machine,
            characteristics: word(bytes, 22)?,
            timestamp: dword(bytes, 8)?,
            checksum: dword(bytes, 88)?,
            base: dword(
                bytes,
                if machine == IMAGE_FILE_MACHINE_I386 {
                    52
                } else {
                    48
                },
            )?,
            size,
            count,
            alignment,
        })
    }

    fn write(&self, bytes: &mut [u8]) -> Result<()> {
        bytes[..2].copy_from_slice(b"DI");
        put_word(bytes, 4, self.machine);
        put_word(bytes, 6, self.characteristics);
        for (at, value) in [
            (8, self.timestamp),
            (12, self.checksum),
            (16, self.base),
            (20, self.size),
            (24, self.count),
            (36, self.alignment),
        ] {
            set_dword(bytes, at, value)?;
        }
        Ok(())
    }

    fn validate_dbg(&self, bytes: &[u8]) -> Result<()> {
        if bytes.len() < HEADER
            || !bytes.starts_with(b"DI")
            || word(bytes, 4)? != self.machine
            || dword(bytes, 24)? != self.count
        {
            return Err(INVALID);
        }
        let start = HEADER + self.count as usize * 40 + dword(bytes, 28)? as usize;
        let size = dword(bytes, 32)? as usize;
        let end = start + size;
        if end > bytes.len() || size == 0 || size % ROW != 0 || size / ROW > 65536 {
            return Err(INVALID);
        }
        for row in bytes[start..end].chunks_exact(ROW) {
            let length = dword(row, 16)? as usize;
            let raw = dword(row, 24)? as usize;
            if length != 0 && (raw < end || raw + length > bytes.len()) {
                return Err(INVALID);
            }
        }
        Ok(())
    }
}

struct Names {
    image: String,
    folder: String,
    leaf: String,
    extension: String,
}

impl Names {
    unsafe fn from_guest(image: LPCSTR) -> Result<Self> {
        Self::from_absolute(absolute_local(&u8::input(image)?)?)
    }

    fn from_absolute(image: String) -> Result<Self> {
        let pos = image.rfind('\\').ok_or(err::ERROR_INVALID_NAME)?;
        let (stem, ext) = image[pos + 1..]
            .rsplit_once('.')
            .ok_or(err::ERROR_INVALID_NAME)?;
        if stem.is_empty() || ext.is_empty() || ext.eq_ignore_ascii_case("dbg") || ext.contains(';')
        {
            return Err(err::ERROR_INVALID_NAME);
        }
        Ok(Self {
            leaf: format!("{stem}.dbg"),
            extension: ext.to_ascii_lowercase(),
            folder: image[..=pos].to_string(),
            image,
        })
    }

    fn destination(&self, symbols: &str) -> Result<(String, String)> {
        if symbols.contains(';') {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if symbols.is_empty() {
            return Ok((
                self.folder.clone(),
                absolute_local(&format!("{}{}", self.folder, self.leaf))?,
            ));
        }
        let root = absolute_local(symbols)?;
        let name = absolute_local(&format!(r"{root}\{}\{}", self.extension, self.leaf))?;
        Ok((root, name))
    }

    fn find(&self, paths: &str) -> Result<String> {
        if paths.is_empty() {
            return self.destination("").map(|(_, name)| name);
        }
        for root in paths.split(';').filter(|s| !s.is_empty()) {
            let (root, preferred) = self.destination(root)?;
            for candidate in [
                preferred,
                absolute_local(&format!(r"{root}\{}", self.leaf))?,
            ] {
                match local_file(&candidate) {
                    Ok(_) => return Ok(candidate),
                    Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => (),
                    Err(error) => return Err(error),
                }
            }
        }
        Err(err::ERROR_FILE_NOT_FOUND)
    }
}

/// Only an already detached image can be edited without rewriting
/// embedded debugger records. A MISC/EXENAME link is verified against
/// the derived .dbg leaf. It is never used as a caller-supplied path.
pub(super) fn companion_path(
    image: &str,
    symbols: &str,
    layout: &Layout,
    before: &[u8],
    after: &[u8],
) -> Result<Option<String>> {
    let (rva, size) = layout.directory(before, IMAGE_DIRECTORY_ENTRY_DEBUG)?;
    if word(before, layout.nt + 22)? & STRIPPED == 0 {
        if (rva, size) != (0, 0) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        return Ok(None);
    }
    let names = Names::from_absolute(image.to_owned())?;
    if (rva, size) != (0, 0) {
        if size as usize != ROW {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let at = layout.offset(rva, ROW)?;
        if at < layout.headers || dword(before, at + 12)? != MISC {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let len = dword(before, at + 16)? as usize;
        let address = dword(before, at + 20)?;
        let raw = dword(before, at + 24)? as usize;
        let link = before.get(raw..raw + len).ok_or(BAD_IMAGE)?;
        if raw < layout.headers
            || len < 13
            || len > 272
            || (address != 0 && layout.offset(address, len)? != raw)
            || overlap(&(at..at + ROW), &(raw..raw + len))
            || dword(link, 0)? != 1
            || dword(link, 4)? as usize != len
            || before[at..at + ROW] != after[at..at + ROW]
            || link != &after[raw..raw + len]
        {
            return Err(BAD_IMAGE);
        }
        if link[8] != 0 || !link[12..].starts_with(&u8::encode(&names.leaf)) {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
    }
    match names
        .find(symbols)
        .and_then(|name| local_file(&name).map(|_| name))
    {
        Ok(name) => Ok(Some(name)),
        // As documented by ReBaseImage64, a missing search path need
        // not prevent rebasing an otherwise supported image.
        Err(err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Stage both sides of a change before taking the guest byte locks. A
/// coincidentally named .dbg must match the original, including the section
/// table. ERROR_INVALID_DATA identifies a checksum mismatch to the binder.
pub(super) fn companion_edit(
    name: &str,
    layout: &Layout,
    before: &[u8],
    after: &[u8],
    budget: usize,
) -> Result<(Snapshot, Vec<u8>)> {
    let prior = Info::from_nt(&before[layout.nt..])?;
    let next = Info::from_nt(&after[layout.nt..])?;
    let file = Snapshot::open(name, true)?;
    if file.bytes.len() > budget {
        return Err(TOO_LARGE);
    }
    let data = &file.bytes;
    prior.validate_dbg(data).map_err(|_| BAD_IMAGE)?;
    if word(data, 2)? & MISMATCH != 0
        || dword(data, 8)? != prior.timestamp
        || dword(data, 16)? != prior.base
        || dword(data, 20)? != prior.size
        || dword(data, 36)? != prior.alignment
        || data[HEADER..HEADER + layout.table.len()] != before[layout.table.clone()]
    {
        return Err(BAD_IMAGE);
    }
    if dword(data, 12)? != prior.checksum {
        return Err(INVALID);
    }
    let mut updated = file.stage()?;
    next.write(&mut updated)?;
    Ok((file, updated))
}

fn output_name(out: LPSTR, value: &str) -> Result<Vec<u8>> {
    let name = u8::output(value)?;
    if name.len() > 260 {
        return Err(206);
    }
    buffer(out, name.len(), true)?;
    Ok(name)
}

unsafe fn update(
    image: LPCSTR,
    symbols: LPCSTR,
    output: LPSTR,
    headers: LPCVOID,
    old_checksum: Option<u32>,
) -> Result<()> {
    buffer(headers, 92, false)?;
    let header = headers.cast::<[u8; 92]>().read_unaligned();
    let info = Info::from_nt(&header)?;
    let names = Names::from_guest(image)?;
    let name = names.find(&u8::read(symbols, 32768)?)?;
    let encoded = output_name(output, &name)?;
    let snapshot = Snapshot::open(&name, true)?;
    info.validate_dbg(&snapshot.bytes)?;
    let mut data = snapshot.stage()?;
    let mismatch = old_checksum.is_some_and(|old| dword(&data, 12) != Ok(old));
    if mismatch {
        let flags = word(&data, 2)? | MISMATCH;
        put_word(&mut data, 2, flags);
    }
    info.write(&mut data)?;
    snapshot.commit(&data)?;
    std::ptr::copy_nonoverlapping(encoded.as_ptr(), output, encoded.len());
    if mismatch {
        crate::teb::set_last_error(INVALID);
    }
    Ok(())
}

pub unsafe extern "win64" fn UpdateDebugInfoFile(
    image: LPCSTR,
    symbols: LPCSTR,
    output: LPSTR,
    headers: LPCVOID,
) -> BOOL {
    finish(update(image, symbols, output, headers, None))
}

pub unsafe extern "win64" fn UpdateDebugInfoFileEx(
    image: LPCSTR,
    symbols: LPCSTR,
    output: LPSTR,
    headers: LPCVOID,
    old: DWORD,
) -> BOOL {
    finish(update(image, symbols, output, headers, Some(old)))
}

fn exported_names(layout: &Layout, bytes: &[u8]) -> Result<Vec<u8>> {
    let (rva, size) = layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_EXPORT)?;
    if (rva, size) == (0, 0) {
        return Ok(Vec::new());
    }
    let start = layout.offset(rva, size as usize)?;
    if start < layout.headers || size < 40 {
        return Err(BAD_IMAGE);
    }
    let count = dword(bytes, start + 24)? as usize;
    if count > 65536 {
        return Err(TOO_LARGE);
    }
    let pointers = layout.offset(dword(bytes, start + 32)?, count * 4)?;
    let mut result = Vec::new();
    for n in 0..count {
        let tail = layout.tail(dword(bytes, pointers + n * 4)?)?;
        let name = &bytes[tail.start..tail.start + tail.len().min(4096)];
        let len = name.iter().position(|&c| c == 0).ok_or(BAD_IMAGE)?;
        if len == 0 || result.len() + len + 1 > bytes.len() {
            return Err(BAD_IMAGE);
        }
        result.extend_from_slice(&name[..=len]);
    }
    if !result.is_empty() {
        result.push(0);
        result.resize(result.len().next_multiple_of(4), 0);
    }
    Ok(result)
}

struct Debug {
    directory: Range<usize>,
    payloads: Vec<Range<usize>>,
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Debug {
    fn records(layout: &Layout, data: &[u8]) -> Result<Self> {
        let (rva, length) = layout.directory(data, IMAGE_DIRECTORY_ENTRY_DEBUG)?;
        if (rva, length) == (0, 0) {
            return Err(err::ERROR_NOT_FOUND);
        }
        let size = length as usize;
        if size == 0 || size % ROW != 0 || size / ROW > 4096 {
            return Err(BAD_IMAGE);
        }
        let at = layout.offset(rva, size)?;
        let directory = at..at + size;
        let mut payloads = Vec::new();
        let mut spans = vec![directory.clone()];
        for entry in data[directory.clone()].chunks_exact(ROW) {
            let len = dword(entry, 16)? as usize;
            let rva = dword(entry, 20)?;
            let raw = dword(entry, 24)? as usize;
            if len == 0
                || raw < layout.headers
                || raw + len > data.len()
                || (rva != 0 && layout.offset(rva, len)? != raw)
            {
                return Err(BAD_IMAGE);
            }
            match dword(entry, 12)? {
                CODEVIEW if len >= 8 => (),
                FPO if len % 16 == 0 => (),
                _ => return Err(err::ERROR_NOT_SUPPORTED),
            }
            let span = raw..raw + len;
            spans.push(span.clone());
            payloads.push(span);
        }
        spans.sort_unstable_by_key(|r| r.start);
        if spans[0].start < layout.headers || spans.windows(2).any(|r| overlap(&r[0], &r[1])) {
            return Err(BAD_IMAGE);
        }
        // Insist on non-code extents, with no other PE directory claiming
        // any part of the data which is to be stripped.
        for span in &spans {
            if span.start >= layout.raw_end {
                continue;
            }
            let section = layout
                .sections
                .iter()
                .find(|s| s.raw.contains(&span.start))
                .ok_or(BAD_IMAGE)?;
            if span.end > section.raw.end
                || section.flags & (IMAGE_SCN_CNT_CODE | IMAGE_SCN_MEM_EXECUTE) != 0
            {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        }
        for i in 0.. {
            if layout.field(i).is_err() {
                break;
            }
            if i == IMAGE_DIRECTORY_ENTRY_DEBUG {
                continue;
            }
            let (rva, len) = layout.directory(data, i)?;
            if rva != 0 && len != 0 {
                let start = layout.offset(rva, len as usize)?;
                let other = start..start + len as usize;
                if spans.iter().any(|span| overlap(span, &other)) {
                    return Err(BAD_IMAGE);
                }
            }
        }
        Ok(Self {
            directory,
            payloads,
        })
    }

    fn detach(&self, layout: &Layout, bytes: &mut [u8], link: Option<&str>) -> Result<()> {
        let directory = layout.field(IMAGE_DIRECTORY_ENTRY_DEBUG)?;
        let mut replacement = None;
        if let Some(leaf) = link {
            let name = u8::encode(leaf);
            let length = (name.len() + 12).next_multiple_of(4);
            let (n, range) = self
                .payloads
                .iter()
                .enumerate()
                .find(|(_, range)| range.len() >= length)
                .ok_or(err::ERROR_INSUFFICIENT_BUFFER)?;
            let rva = dword(bytes, self.directory.start + n * ROW + 20)?;
            replacement = Some((range.start, rva, length, name));
        }
        for span in &self.payloads {
            bytes[span.clone()].fill(0);
        }
        bytes[self.directory.clone()].fill(0);
        if let Some((raw, rva, length, name)) = replacement {
            let row = self.directory.start;
            let timestamp = dword(bytes, layout.nt + 8)?;
            set_dword(bytes, row + 4, timestamp)?;
            set_dword(bytes, row + 12, MISC)?;
            set_dword(bytes, row + 16, length as u32)?;
            set_dword(bytes, row + 20, rva)?;
            set_dword(bytes, row + 24, raw as u32)?;
            set_dword(bytes, raw, 1)?; // IMAGE_DEBUG_MISC_EXENAME
            set_dword(bytes, raw + 4, length as u32)?;
            bytes[raw + 12..raw + 12 + name.len()].copy_from_slice(&name);
            set_dword(bytes, directory + 4, ROW as u32)?;
        } else {
            bytes[directory..directory + 8].fill(0);
        }
        let flags = word(bytes, layout.nt + 22)? | STRIPPED;
        put_word(bytes, layout.nt + 22, flags);
        checksum(bytes, layout.nt)
    }

    fn separate(
        &self,
        layout: &Layout,
        original: &[u8],
        info: &Info,
        private: bool,
    ) -> Result<Vec<u8>> {
        let names = exported_names(layout, original)?;
        let start = HEADER + layout.table.len() + names.len();
        let total = start
            + self.directory.len()
            + self
                .payloads
                .iter()
                .map(|r| r.len().next_multiple_of(4))
                .sum::<usize>();
        if total > MAX_BYTES {
            return Err(TOO_LARGE);
        }
        let mut result = Vec::new();
        result
            .try_reserve_exact(total)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        result.resize(HEADER, 0);
        info.write(&mut result)?;
        set_dword(&mut result, 28, names.len() as u32)?;
        set_dword(&mut result, 32, self.directory.len() as u32)?;
        result.extend_from_slice(&original[layout.table.clone()]);
        result.extend_from_slice(&names);
        result.extend_from_slice(&original[self.directory.clone()]);
        for (n, span) in self.payloads.iter().enumerate() {
            let row = start + n * ROW;
            let payload = &original[span.clone()];
            let public;
            let payload = if private && dword(&result, row + 12)? == CODEVIEW {
                public = super::codeview::strip(payload)?;
                &public[..]
            } else {
                payload
            };
            let position = result.len();
            if position + payload.len().next_multiple_of(4) > MAX_BYTES {
                return Err(TOO_LARGE);
            }
            set_dword(&mut result, row + 16, payload.len() as u32)?;
            set_dword(&mut result, row + 20, 0)?;
            set_dword(&mut result, row + 24, position as u32)?;
            result.extend_from_slice(payload);
            result.resize(result.len().next_multiple_of(4), 0);
        }
        info.validate_dbg(&result)?;
        Ok(result)
    }
}

unsafe fn split(image: LPSTR, symbols: LPCSTR, output: LPSTR, flags: DWORD) -> Result<()> {
    if flags & !(REMOVE_PRIVATE | EXTRACT_ALL | PATH_IS_SRC) != 0 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    if flags & PATH_IS_SRC != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let names = Names::from_guest(image)?;
    let (root, destination) = names.destination(&u8::read(symbols, 260)?)?;
    let name = output_name(output, &destination)?;
    let snapshot = Snapshot::open(&names.image, true)?;
    let bytes = &snapshot.bytes;
    let layout = Layout::parse(bytes)?;
    layout.require_unsigned(bytes)?;
    layout.image_size(bytes)?;
    if word(bytes, layout.nt + 22)? & (STRIPPED | 0x1000) != 0
        || layout.directory(bytes, IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR)? != (0, 0)
        || dword(bytes, layout.nt + 12)? != 0
    {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let records = Debug::records(&layout, bytes)?;
    let mut stripped = snapshot.stage()?;
    let link = (flags & EXTRACT_ALL == 0).then_some(names.leaf.as_str());
    records.detach(&layout, &mut stripped, link)?;
    let info = Info::from_nt(&stripped[layout.nt..])?;
    let separate = records.separate(&layout, bytes, &info, flags & REMOVE_PRIVATE != 0)?;
    create_symbol_file(&root, &destination, &separate, || {
        snapshot.commit(&stripped)
    })?;
    std::ptr::copy_nonoverlapping(name.as_ptr(), output, name.len());
    Ok(())
}

pub unsafe extern "win64" fn SplitSymbols(
    image: LPSTR,
    symbols: LPCSTR,
    output: LPSTR,
    flags: DWORD,
) -> BOOL {
    finish(split(image, symbols, output, flags))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dbghelp::SymSrvGetFileIndexInfo;
    use crate::misc::imagehlp::disk::tests::{image, put, Fixture, IMAGE, NT, OPT, ROOT};
    use crate::{strings, teb};
    use std::{fs, ptr::null};

    fn records(pe64: bool) -> Vec<u8> {
        let mut data = image(pe64);
        let layout = Layout::parse(&data).unwrap();
        let index = layout.field(IMAGE_DIRECTORY_ENTRY_DEBUG).unwrap();
        put(&mut data, index, 0x2000);
        put(&mut data, index + 4, 56);
        put(&mut data, 0x40c, CODEVIEW);
        put(&mut data, 0x410, 36);
        put(&mut data, 0x414, 0x2060);
        put(&mut data, 0x418, 0x460);
        put(&mut data, 0x428, FPO);
        put(&mut data, 0x42c, 16);
        put(&mut data, 0x430, 0x20a0);
        put(&mut data, 0x434, 0x4a0);
        data[0x460..0x464].copy_from_slice(b"RSDS");
        data[0x464..0x474].fill(0x57);
        put(&mut data, 0x474, 9);
        data[0x478..0x483].copy_from_slice(b"sample.pdb\0");
        data[0x4a0..0x4b0].fill(0x69);
        data
    }

    #[test]
    fn linked_split_roundtrip_and_dbg_checksum_mismatch_indication() {
        let f = Fixture::new();
        let before = records(true);
        f.put(&before);
        let mut out = [0x55u8; 260];
        unsafe {
            assert_eq!(
                SplitSymbols(IMAGE.cast_mut(), null(), out.as_mut_ptr(), 0),
                TRUE
            );
            let name = format!(r"{ROOT}\sample.dbg");
            assert_eq!(strings::from_ansi(out.as_ptr()), name);
            assert_eq!(out[name.len() + 1], 0x55);
            let after = f.get();
            let layout = Layout::parse(&after).unwrap();
            assert_ne!(word(&after, NT + 22).unwrap() & STRIPPED, 0);
            assert_eq!(
                layout.directory(&after, IMAGE_DIRECTORY_ENTRY_DEBUG),
                Ok((0x2000, 28))
            );
            assert_eq!(&after[0x4a0..0x4b0], &[0; 16]);
            assert_eq!(&after[0x200..0x400], &before[0x200..0x400]);
            // Read both generated records through DbgHelp's independent
            // file index reader instead of trusting the writer's offsets.
            let mut index = [0u8; 828];
            put(&mut index, 0, 828);
            assert_eq!(
                SymSrvGetFileIndexInfo(IMAGE, index.as_mut_ptr().cast(), 0),
                TRUE
            );
            assert_eq!(dword(&index, 268), Ok(1));
            assert_eq!(strings::from_ansi(index.as_ptr().add(280)), "sample.dbg");
            assert_eq!(
                SymSrvGetFileIndexInfo(out.as_ptr(), index.as_mut_ptr().cast(), 0),
                TRUE
            );
            assert_eq!(strings::from_ansi(index.as_ptr().add(541)), "sample.pdb");
            assert_eq!(&index[804..820], &[0x57; 16]);
            assert_eq!(dword(&index, 824), Ok(9));
            let dbg = f.dir.join("sample.dbg");
            let original = fs::read(&dbg).unwrap();
            assert_eq!(dword(&original, 12), dword(&after, OPT + 64));
            assert_eq!(&original[184..220], &before[0x460..0x484]);
            assert_eq!(&original[220..236], &before[0x4a0..0x4b0]);
            let mut header = vec![0x77];
            header.extend_from_slice(&after[NT..NT + 264]);
            put(&mut header, 9, 456);
            put(&mut header, 89, 123);
            let ptr = header.as_ptr().add(1).cast();
            out.fill(0x66);
            assert_eq!(
                UpdateDebugInfoFile(IMAGE, null(), out.as_mut_ptr(), ptr),
                TRUE
            );
            assert_eq!(strings::from_ansi(out.as_ptr()), name);
            let updated = fs::read(&dbg).unwrap();
            assert_eq!(dword(&updated, 8), Ok(456));
            assert_eq!(dword(&updated, 12), Ok(123));
            assert_eq!(&updated[HEADER..], &original[HEADER..]);
            put(&mut header, 89, 789);
            assert_eq!(
                UpdateDebugInfoFileEx(
                    IMAGE,
                    null(),
                    out.as_mut_ptr(),
                    header.as_ptr().add(1).cast(),
                    99
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), INVALID);
            let mismatch = fs::read(&dbg).unwrap();
            assert_eq!(word(&mismatch, 2), Ok(MISMATCH));
            assert_eq!(dword(&mismatch, 12), Ok(789));
            assert_eq!(after, f.get());
        }
    }

    #[test]
    fn standalone_split_uses_extension_subdirectory_and_refuses_second_writer() {
        let f = Fixture::new();
        let original = records(false);
        f.put(&original);
        let root = u8::encode(ROOT);
        let mut out = [0xccu8; 260];
        unsafe {
            assert_eq!(
                SplitSymbols(
                    IMAGE.cast_mut(),
                    root.as_ptr(),
                    out.as_mut_ptr(),
                    EXTRACT_ALL
                ),
                TRUE
            );
            assert_eq!(
                strings::from_ansi(out.as_ptr()),
                format!(r"{ROOT}\dll\sample.dbg")
            );
            let after = f.get();
            let layout = Layout::parse(&after).unwrap();
            assert_eq!(
                layout.directory(&after, IMAGE_DIRECTORY_ENTRY_DEBUG),
                Ok((0, 0))
            );
            assert!(after[0x400..].iter().all(|&b| b == 0));
            let stored = f.dir.join("dll/sample.dbg");
            let before = fs::read(&stored).unwrap();
            let sum = dword(&after, OPT + 64).unwrap();
            assert_eq!(
                UpdateDebugInfoFileEx(
                    IMAGE,
                    root.as_ptr(),
                    out.as_mut_ptr(),
                    after.as_ptr().add(NT).cast(),
                    sum
                ),
                TRUE
            );
            assert_eq!(before, fs::read(&stored).unwrap());
            f.put(&original);
            out.fill(0xcc);
            assert_eq!(
                SplitSymbols(IMAGE.cast_mut(), root.as_ptr(), out.as_mut_ptr(), 0),
                FALSE
            );
            assert_eq!(out, [0xcc; 260]);
            assert_eq!(original, f.get());
            assert_eq!(before, fs::read(&stored).unwrap());
        }
    }

    #[test]
    fn refuse_invalid_or_overlapping_extents_and_clean_up_a_failed_finalize() {
        let f = Fixture::new();
        let mut out = [0x33u8; 260];
        for (at, value) in [
            (0x418, 0x402),
            (0x410, 0x500),
            (0x414, 0x1000),
            (0x430, 0x2060),
            (OPT + 112 + 48 + 4, 55),
            (OPT + 28, 1),
        ] {
            let mut before = records(true);
            put(&mut before, at, value);
            f.put(&before);
            unsafe {
                assert_eq!(
                    SplitSymbols(IMAGE.cast_mut(), null(), out.as_mut_ptr(), 0),
                    FALSE
                );
            }
            assert_eq!(out, [0x33; 260]);
            assert_eq!(f.get(), before);
            assert!(!f.dir.join("sample.dbg").exists());
        }
        let name = format!(r"{ROOT}\sample.dbg");
        assert_eq!(
            create_symbol_file(ROOT, &name, b"never publish", || Err(12345)),
            Err(12345)
        );
        assert!(!f.dir.join("sample.dbg").exists());
    }
}
