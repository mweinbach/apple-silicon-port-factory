//! The general container inspector tolerates missing tables and lossy strings.
//! A linker needs exact names, checked extents and resolved state subobjects.
use super::*;

pub(super) fn word(d: &[u8], off: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        d.get(off..off + 4)
            .ok_or_else(|| invalid("truncated library word"))?
            .try_into()
            .unwrap(),
    ))
}

fn strings(data: &[u8], off: u32) -> Result<&str> {
    let tail = data
        .get(off as usize..)
        .ok_or_else(|| invalid("RDAT string offset"))?;
    let n = tail
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| invalid("unterminated RDAT string"))?;
    std::str::from_utf8(&tail[..n]).map_err(|_| invalid("non-UTF8 RDAT string"))
}

fn parts(d: &[u8]) -> Result<BTreeMap<u32, &[u8]>> {
    if word(d, 0)? != 0x10 {
        return Err(unsupported("RDAT version"));
    }
    let n = word(d, 4)? as usize;
    let head = 8 + n * 4;
    if head > d.len() {
        return Err(invalid("truncated RDAT directory"));
    }
    let mut parts = BTreeMap::new();
    let mut spans = Vec::new();
    for i in 0..n {
        let off = word(d, 8 + i * 4)? as usize;
        let kind = word(d, off)?;
        let end = off + 8 + word(d, off + 4)? as usize;
        let bytes = d
            .get(off + 8..end)
            .ok_or_else(|| invalid("RDAT part extent"))?;
        if off < head || off % 4 != 0 || parts.insert(kind, bytes).is_some() {
            return Err(invalid("misplaced or duplicate RDAT part"));
        }
        spans.push((off, end));
    }
    spans.sort_unstable();
    if spans.windows(2).any(|p| p[0].1 > p[1].0) {
        return Err(invalid("overlapping RDAT parts"));
    }
    Ok(parts)
}

fn rows(d: &[u8], min: usize) -> Result<impl Iterator<Item = &[u8]>> {
    let n = word(d, 0)? as usize;
    let stride = word(d, 4)? as usize;
    if stride < min || !stride.is_multiple_of(4) || n.checked_mul(stride) != Some(d.len() - 8) {
        return Err(invalid("RDAT table count or stride"));
    }
    Ok(d[8..].chunks_exact(stride))
}

pub(super) fn read(c: &Container<'_>) -> Result<(Vec<LibraryFunction>, Option<RootSignatureDesc>)> {
    let parts = parts(
        c.part(dxbc::FOURCC_RDAT)
            .ok_or_else(|| unsupported("ray library without RDAT"))?,
    )?;
    let get = |k| {
        parts
            .get(&k)
            .copied()
            .ok_or_else(|| invalid(format!("missing RDAT part {k}")))
    };
    let names = get(1)?;
    // Validate the fields that the common inspector normally reads best-effort.
    let mut count = 0;
    for row in rows(get(4)?, 44)? {
        if strings(names, word(row, 0)?)?.is_empty() || strings(names, word(row, 4)?)?.is_empty() {
            return Err(invalid("empty RDAT export name"));
        }
        let kind = word(row, 16)?;
        if !(7..=12).contains(&kind) {
            return Err(unsupported(format!("non-ray RDAT export kind {kind}")));
        }
        if word(row, 12)? != u32::MAX {
            return Err(unsupported("external library function dependencies"));
        }
        count += 1;
    }
    let functions = c.library_functions();
    if count == 0 || functions.len() != count {
        return Err(invalid("missing or truncated RDAT functions"));
    }
    let parse_root = |data: &[u8]| {
        RootSignatureDesc::from_blob(data)
            .map_err(|e| invalid(format!("embedded global root: {e}")))
    };
    let mut root = c.part(dxbc::FOURCC_RTS0).map(parse_root).transpose()?;
    if let Some(table) = parts.get(&6) {
        for row in rows(table, 16)? {
            let kind = word(row, 0)?;
            let name = strings(names, word(row, 4)?)?;
            if kind != 1 {
                return Err(unsupported(format!(
                    "embedded state subobject {name:?} kind {kind}"
                )));
            }
            if root.is_some() {
                return Err(unsupported("multiple embedded global roots"));
            }
            let start = word(row, 8)? as usize;
            let end = start + word(row, 12)? as usize;
            root = Some(parse_root(
                get(5)?
                    .get(start..end)
                    .ok_or_else(|| invalid("RDAT global root extent"))?,
            )?);
        }
    }
    Ok((functions, root))
}
