//! FTP directory records. RFC 3659 MLSD is unambiguous. Older servers
//! commonly support only the Unix or NT LIST forms accepted by Wine's
//! FTP_ParseNextFile and FTP_FtpFindFirstFileW (ftp.c, see parent notice).

use super::*;
use crate::kernel32::{
    file::wildcard_match,
    time::{GetLocalTime, SystemTimeToFileTime},
};
use crate::types::{FILETIME, SYSTEMTIME};

pub(in crate::misc::winhttp::service) struct Entry {
    name: String,
    directory: bool,
    size: u64,
    modified: u64,
}

impl Entry {
    pub(in crate::misc::winhttp::service) unsafe fn copy(
        &self,
        output: *mut u8,
        wide: bool,
    ) -> Result<(), u32> {
        let chars = if wide {
            self.name.encode_utf16().count()
        } else {
            self.name.len()
        };
        if chars >= 260 {
            return Err(206);
        }
        // WIN32_FIND_DATA includes two reserved DWORDs and an empty DOS
        // short name. Like WinINet, reflect the single server timestamp in
        // all three FILETIME fields. Build the record before publication.
        let mut bytes = [0u8; 592];
        if self.directory {
            bytes[0] = 0x10;
        }
        for start in [4, 12, 20] {
            bytes[start..start + 8].copy_from_slice(&self.modified.to_le_bytes());
        }
        bytes[28..32].copy_from_slice(&((self.size >> 32) as u32).to_le_bytes());
        bytes[32..36].copy_from_slice(&(self.size as u32).to_le_bytes());
        if wide {
            crate::strings::write_wide_z(bytes.as_mut_ptr().add(44).cast(), 260, &self.name);
        } else {
            bytes[44..44 + chars].copy_from_slice(self.name.as_bytes());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, if wide { 592 } else { 320 });
        Ok(())
    }
}

fn timestamp(
    year: u16,
    month: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
) -> Result<u64, u32> {
    let st = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: second,
        ..SYSTEMTIME::default()
    };
    let mut time = FILETIME::default();
    if unsafe { SystemTimeToFileTime(&st, &mut time) } == FALSE {
        return Err(BAD_REPLY);
    }
    Ok(time.to_u64())
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T, u32> {
    if !value.bytes().all(|c| c.is_ascii_digit()) {
        return Err(BAD_REPLY);
    }
    value.parse().map_err(|_| BAD_REPLY)
}

fn machine_date(time: &str) -> Result<u64, u32> {
    let (main, frac) = time.split_once('.').unwrap_or((time, ""));
    if main.len() != 14 || !main.is_ascii() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BAD_REPLY);
    }
    let seconds = timestamp(
        number(&main[0..4])?,
        number(&main[4..6])?,
        number(&main[6..8])?,
        number(&main[8..10])?,
        number(&main[10..12])?,
        number(&main[12..14])?,
    )?;
    let ticks = frac
        .bytes()
        .take(7)
        .enumerate()
        .map(|(i, b)| (b - b'0') as u64 * 10u64.pow(6 - i as u32))
        .sum::<u64>();
    seconds.checked_add(ticks).ok_or(BAD_REPLY)
}

fn machine(record: &str) -> Result<Option<Entry>, u32> {
    let (facts, name) = record.split_once(' ').ok_or(BAD_REPLY)?;
    let mut kind = None;
    let (mut size, mut modified) = (0, 0);
    for fact in facts.strip_suffix(';').ok_or(BAD_REPLY)?.split(';') {
        let (key, value) = fact.split_once('=').ok_or(BAD_REPLY)?;
        match key.to_ascii_lowercase().as_str() {
            "type" => kind = Some(value.to_ascii_lowercase()),
            "size" => size = number(value)?,
            "modify" => modified = machine_date(value)?,
            _ => (),
        }
    }
    let directory = match kind.as_deref() {
        Some("file") => false,
        Some("dir") => true,
        Some(_) => return Ok(None), // cdir, pdir and unrepresentable OS-specific types
        None => return Err(BAD_REPLY),
    };
    Ok(Some(Entry {
        name: name.into(),
        directory,
        size,
        modified,
    }))
}

fn word<'a>(rest: &mut &'a str) -> Result<&'a str, u32> {
    let (word, tail) = rest
        .trim_start()
        .split_once(char::is_whitespace)
        .ok_or(BAD_REPLY)?;
    *rest = tail;
    Ok(word)
}

fn legacy(mut record: &str) -> Result<Option<Entry>, u32> {
    if record.starts_with("total ") {
        return Ok(None);
    }
    let first = word(&mut record)?;
    let (directory, size, modified) = if first.starts_with(['d', '-', 'l']) && first.len() >= 10 {
        if first.starts_with('l') {
            return Ok(None);
        } // no link target or traversal
        for _ in 0..3 {
            word(&mut record)?;
        } // link count, owner, group
        let size = number(word(&mut record)?)?;
        let month = word(&mut record)?;
        let month = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ]
        .iter()
        .position(|m| m.eq_ignore_ascii_case(month))
        .ok_or(BAD_REPLY)? as u16
            + 1;
        let day = number(word(&mut record)?)?;
        let stamp = word(&mut record)?;
        let (year, hour, minute) = if let Some((h, m)) = stamp.split_once(':') {
            let mut now = SYSTEMTIME::default();
            unsafe {
                GetLocalTime(&mut now);
            }
            (now.wYear, number(h)?, number(m)?)
        } else {
            (number(stamp)?, 12, 0)
        };
        (
            first.starts_with('d'),
            size,
            timestamp(year, month, day, hour, minute, 0)?,
        )
    } else {
        let (month, rest) = first.split_once('-').ok_or(BAD_REPLY)?;
        let (day, year) = rest.split_once('-').ok_or(BAD_REPLY)?;
        let year = match number(year)? {
            n @ 0..=69 => n + 2000,
            n @ 70..=99 => n + 1900,
            n => n,
        };
        let clock = word(&mut record)?;
        let (time, delta) = if let Some(t) = clock.strip_suffix("PM") {
            (t, 12)
        } else if let Some(t) = clock.strip_suffix("AM") {
            (t, 0)
        } else {
            return Err(BAD_REPLY);
        };
        let (h, m) = time.split_once(':').ok_or(BAD_REPLY)?;
        let h = number::<u16>(h)?;
        if !(1..=12).contains(&h) {
            return Err(BAD_REPLY);
        }
        let size = word(&mut record)?;
        let directory = size.eq_ignore_ascii_case("<DIR>");
        (
            directory,
            if directory { 0 } else { number(size)? },
            timestamp(
                year,
                number(month)?,
                number(day)?,
                h % 12 + delta,
                number(m)?,
                0,
            )?,
        )
    };
    Ok(Some(Entry {
        name: record.trim_start().into(),
        directory,
        size,
        modified,
    }))
}

fn parse(bytes: &[u8], machine_format: bool, mask: &str) -> Result<VecDeque<Item>, u32> {
    let mut items = VecDeque::new();
    let mut lines = io::Cursor::new(bytes);
    let mut records = 0;
    while lines.position() < bytes.len() as u64 {
        records += 1;
        if records > MAX_ITEMS {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let text = line(&mut lines, BAD_REPLY)?;
        let entry = if machine_format {
            machine(&text)?
        } else {
            legacy(&text)?
        };
        let Some(entry) = entry else {
            continue;
        };
        if entry.name.is_empty()
            || entry.name.contains(['/', '\\'])
            || entry.name.chars().any(char::is_control)
        {
            return Err(BAD_REPLY);
        }
        if !matches!(entry.name.as_str(), "." | "..") && wildcard_match(mask, &entry.name) {
            items.push_back(Item::Ftp(entry));
        }
    }
    Ok(items)
}

fn fetch(session: &Session, dir: &str) -> Result<(Vec<u8>, bool), u32> {
    let suffix = if dir.is_empty() {
        String::new()
    } else {
        format!(" {dir}")
    };
    session.command("TYPE A")?.expect(&[200])?;
    let data = session.passive()?;
    let response = session.command(&format!("MLSD{suffix}"))?;
    if matches!(response.code, 500..=502 | 504) {
        drop(data);
        return Ok((session.download(&format!("LIST{suffix}"), 1)?, false));
    }
    response.expect(&[125, 150])?;
    let bytes = read_body(data).inspect_err(|_| session.abort())?;
    session.finish()?;
    Ok((bytes, true))
}

pub(super) unsafe fn find(
    h: usize,
    pattern: *const u8,
    out: *mut u8,
    flags: u32,
    context: usize,
    wide: bool,
) -> Result<usize, u32> {
    let lease = Lease::acquire(h)?;
    if flags & !0x8400_0000 != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let path = if pattern.is_null() {
        String::new()
    } else {
        guest_text(pattern, wide)?
    };
    if path.len() > 2048 || path.chars().any(char::is_control) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let path = path.replace('\\', "/");
    let (dir, mask) = path.split_at(path.rfind('/').map_or(0, |i| i + 1));
    if !dir.is_ascii() || dir.contains(['?', '*']) {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let (bytes, format) = fetch(&lease.0, dir)?;
    let entries = parse(&bytes, format, if mask.is_empty() { "*" } else { mask })?;
    drop(lease);
    listing(h, context, Protocol::Ftp, entries, out, wide)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_directory_filters_keeps_file_size_and_utc_subticks() {
        let rows = b"type=cdir; .\r\nType=File;Size=4294967301;modify=20240229123045.1234567; a b.TXT\r\ntype=dir; empty\r\n";
        let mut entries = parse(rows, true, "*.txt").unwrap();
        assert_eq!(entries.len(), 1);
        let Some(Item::Ftp(entry)) = entries.pop_front() else {
            panic!()
        };
        assert_eq!(entry.name, "a b.TXT");
        assert_eq!(entry.size, 0x100000005);
        assert_eq!(entry.modified % 10_000_000, 1234567);
        let mut bytes = [0x55; 594];
        unsafe {
            entry.copy(bytes.as_mut_ptr().add(1), true).unwrap();
        }
        assert_eq!(
            (bytes[0], bytes[29], bytes[33], bytes[45], bytes[593]),
            (0x55, 1, 5, b'a', 0x55)
        );
        for invalid in [
            "type=file;size=invalid; bad",
            "type=file;modify=20230229120000; x",
            "missing_separator",
        ] {
            assert!(machine(invalid).is_err());
        }
    }

    #[test]
    fn legacy_directory_reads_dos_midnight_and_posix_spaces() {
        let entry = legacy("07-13-03  12:55AM       <DIR>          a folder")
            .unwrap()
            .unwrap();
        assert!(entry.directory);
        assert_eq!(entry.name, "a folder");
        assert_eq!(entry.modified, timestamp(2003, 7, 13, 0, 55, 0).unwrap());
        let entry = legacy("-rw-r--r-- 1 user users 82 May 12 2024 a file")
            .unwrap()
            .unwrap();
        assert!(!entry.directory);
        assert_eq!(entry.name, "a file");
        assert_eq!(entry.size, 82);
        assert!(parse(b"type=file; ../x\r\n", true, "*").is_err());
    }
}
