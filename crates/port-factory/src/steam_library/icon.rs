//! PE resource offsets are relative to the resource directory, except for
//! the data entries, which point at image RVAs. Never cast guest pointers.
use pe_image::Pe;

fn word(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn dword(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}
fn entry(data: &[u8], at: usize, id: Option<u32>, directory: bool) -> Option<usize> {
    let count = word(data, at + 12)? + word(data, at + 14)?;
    data.get(at + 16..at + 16 + 8 * count)?
        .chunks_exact(8)
        .find_map(|row| {
            let dest = dword(row, 4)?;
            (id.is_none_or(|n| dword(row, 0) == Some(n)) && (dest >> 31 != 0) == directory)
                .then_some((dest & 0x7fffffff) as usize)
        })
}

pub(super) fn extract(pe: &Pe<'_>) -> Option<Vec<u8>> {
    let dir = pe.headers.dir(2);
    if dir.rva == 0 {
        return None;
    }
    let data = pe.bytes_at(dir.rva, dir.size as usize).ok()?;
    let resource = |kind, id| {
        let ty = entry(data, 0, Some(kind), true)?;
        let lang = entry(data, ty, id, true)?;
        let descriptor = entry(data, lang, None, false)?;
        pe.bytes_at(
            dword(data, descriptor)?,
            dword(data, descriptor + 4)? as usize,
        )
        .ok()
    };
    let group = resource(14, None)?;
    if dword(group, 0)? != 0x10000 {
        return None;
    }
    let rows = group.get(6..6 + word(group, 4)? * 14)?;
    let (size, png) = rows
        .chunks_exact(14)
        .filter_map(|row| {
            let png = resource(3, Some(word(row, 12)? as u32))?;
            if !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                || !png.ends_with(b"IEND\xaeB`\x82")
            {
                return None;
            }
            let size = u32::from_be_bytes(png.get(16..20)?.try_into().ok()?);
            (matches!(size, 16 | 32 | 64 | 128 | 256 | 512 | 1024)
                && png.get(16..20) == png.get(20..24))
            .then_some((size, png))
        })
        .max_by_key(|(size, _)| *size)?;
    let len = u32::try_from(png.len()).ok()?.checked_add(16)?;
    let mut out = b"icns".to_vec();
    out.extend(len.to_be_bytes());
    out.extend(match size {
        16 => b"icp4",
        32 => b"icp5",
        64 => b"icp6",
        128 => b"ic07",
        256 => b"ic08",
        512 => b"ic09",
        _ => b"ic10",
    });
    out.extend((len - 8).to_be_bytes());
    out.extend(png);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_group_and_missing_icon() {
        let mut image =
            crate::win32_db::test_pe_fixture::build_synthetic_pe(false, &[0xc3], &[], false);
        assert!(extract(&Pe::parse(&image).unwrap()).is_none());
        let put = |b: &mut [u8], i: usize, v: u32| b[i..i + 4].copy_from_slice(&v.to_le_bytes());
        let dd = 0x80 + 24 + 112 + 16;
        put(&mut image, dd, 0x2000);
        put(&mut image, dd + 4, 512);
        let data = &mut image[0x400..];
        for (at, id, child) in [
            (0, 14, 32),
            (32, 1, 56),
            (56, 0, 128),
            (80, 7, 104),
            (104, 0, 144),
        ] {
            data[at + 14] = if at == 0 { 2 } else { 1 };
            put(data, at + 16, id);
            put(
                data,
                at + 20,
                if child < 128 {
                    child | 0x80000000
                } else {
                    child
                },
            );
        }
        put(data, 24, 3);
        put(data, 28, 0x80000050);
        put(data, 128, 0x20a0);
        put(data, 132, 20);
        data[162] = 1;
        data[164] = 1;
        data[178] = 7;
        let png: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 2, 0, 0, 0, 2, 0,
            1, 0, 0, 0, 0, 220, 3, 233, 87, 0, 0, 0, 54, 73, 68, 65, 84, 120, 156, 237, 193, 1, 1,
            0, 0, 0, 130, 32, 255, 175, 110, 72, 64, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 124, 27, 130, 0, 0, 1, 210, 120,
            137, 240, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
        ];
        put(data, 144, 0x20c0);
        put(data, 148, png.len() as u32);
        data[192..192 + png.len()].copy_from_slice(png);
        let icon = extract(&Pe::parse(&image).unwrap()).unwrap();
        assert_eq!(&icon[..4], b"icns");
        assert_eq!(&icon[8..12], b"ic09");
        assert_eq!(&icon[16..], png);
    }
}
