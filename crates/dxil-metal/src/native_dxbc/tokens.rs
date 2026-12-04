//! Word offsets include the profile and size words of SHDR/SHEX. See Microsoft's
//! DirectX-Headers D3D12TokenizedProgramFormat.hpp for the bit fields.
use super::Error;
use crate::{dxbc, ShaderStage};

/// Container::parse checks all slice bounds. Also reject overlapping parts
/// and a stale nonzero digest before deciding whether fallback is legal.
/// Some programmatic producers leave the optional digest entirely zero.
pub(super) fn container(bytes: &[u8]) -> Result<dxbc::Container<'_>, Error> {
    let c = dxbc::Container::parse(bytes).map_err(|e| Error::Invalid(e.to_string()))?;
    let read = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    if read(20) != 1 {
        return Err(Error::Invalid("unexpected DXBC container version".into()));
    }
    if c.digest != [0; 16] && crate::hash::dxbc_checksum(&bytes[20..read(24)]) != c.digest {
        return Err(Error::Invalid("DXBC checksum mismatch".into()));
    }
    let mut regions = Vec::with_capacity(c.parts.len());
    for (i, p) in c.parts.iter().enumerate() {
        let start = read(32 + i * 4);
        regions.push((start, start + 8 + p.data.len()));
    }
    regions.sort_unstable();
    let mut end = 32 + 4 * c.parts.len();
    for (start, next) in regions {
        if start < end {
            return Err(Error::Invalid("overlapping DXBC parts or header".into()));
        }
        end = next;
    }
    if c.parts.iter().filter(|p| p.fourcc == dxbc::FOURCC_RTS0).count() > 1 {
        return Err(Error::Invalid("duplicate embedded root signature".into()));
    }
    Ok(c)
}

pub(super) fn program(
    c: &dxbc::Container<'_>,
    expected: Option<ShaderStage>,
) -> Result<(ShaderStage, Vec<u32>), Error> {
    let mut parts = c.parts.iter().filter(|p| matches!(p.fourcc, dxbc::FOURCC_SHDR | dxbc::FOURCC_SHEX));
    let bytes = parts.next().ok_or_else(|| Error::Invalid("missing SHDR/SHEX".into()))?.data;
    if parts.next().is_some() || c.part(dxbc::FOURCC_DXIL).is_some() {
        return Err(Error::Invalid("multiple shader programs".into()));
    }
    if bytes.len() < 8 || bytes.len() % 4 != 0 {
        return Err(Error::Invalid("truncated token stream".into()));
    }
    let words: Vec<_> = bytes.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    if words[1] as usize != words.len() {
        return Err(Error::Invalid(format!("declared {} words, found {}", words[1], words.len())));
    }
    let stage = match words[0] >> 16 {
        0 => ShaderStage::Fragment,
        1 => ShaderStage::Vertex,
        2 => ShaderStage::Geometry,
        3 => ShaderStage::Hull,
        4 => ShaderStage::Domain,
        5 => ShaderStage::Compute,
        n => return Err(Error::Invalid(format!("unknown program type {n}"))),
    };
    if let Some(want) = expected {
        if want != stage {
            return Err(Error::Invalid(format!("expected {want:?}, found {stage:?}")));
        }
    }
    match words[0] & 0xffff {
        0x40 | 0x41 | 0x50 => (),
        0x51 => {
            instructions(&words)?;
            return Err(Error::Unsupported("SM5.1 register spaces".into()));
        }
        version => return Err(Error::Invalid(format!("legacy profile {version:#x}"))),
    }
    Ok((stage, words))
}

pub(super) struct Instruction<'a> {
    pub word: usize,
    pub words: &'a [u32],
}

impl Instruction<'_> {
    pub fn opcode(&self) -> u32 {
        self.words[0] & 0x7ff
    }
}

// Frame the whole stream first. An unsupported instruction must never hide
// malformed lengths later in the same program and trigger reference fallback.
pub(super) fn instructions(words: &[u32]) -> Result<Vec<Instruction<'_>>, Error> {
    let mut result = vec![];
    let mut word = 2;
    while let Some(&token) = words.get(word) {
        let opcode = token & 0x7ff;
        // Gaps and end markers in D3D12TokenizedProgramFormat.hpp are
        // malformed, even if another instruction would require fallback.
        if matches!(opcode, 107 | 112 | 209 | 218 | 235..) {
            return Err(Error::Invalid("reserved opcode".into()).at(word, opcode));
        }
        // Custom data and long interface instructions carry a separate
        // length. Frame these even if their semantics require fallback.
        let long = opcode == 53 || (token >> 31 != 0 && matches!(opcode, 120 | 144..=146 | 155));
        let len = if long { words.get(word + 1).copied().unwrap_or(0) } else { (token >> 24) & 127 } as usize;
        if len < 1 + usize::from(long) || len > words.len() - word {
            return Err(Error::Invalid(format!("instruction length {len}")).at(word, opcode));
        }
        result.push(Instruction { word, words: &words[word..word + len] });
        word += len;
    }
    if result.last().map(Instruction::opcode) != Some(62) {
        return Err(Error::Invalid("missing final ret".into()));
    }
    Ok(result)
}

pub(super) fn group_size([x, y, z]: [u32; 3]) -> Result<[u32; 3], Error> {
    if x == 0 || y == 0 || z == 0 || x > 1024 || y > 1024 || z > 64 || x * y * z > 1024 {
        return Err(Error::Invalid(format!("invalid thread group [{x}, {y}, {z}]")));
    }
    Ok([x, y, z])
}

#[cfg(test)]
mod tests {
    use crate::{dxbc, native_dxbc::translate, CompileOptions, CompileRequest, ShaderStage};

    #[test]
    fn implicit_entry_and_failure_categories() {
        let opts = CompileOptions::default();
        let run = |body: &[u32], stage| {
            let bytes: Vec<_> =
                [0x50050, body.len() as u32 + 2].iter().chain(body).flat_map(|w| w.to_le_bytes()).collect();
            let b = dxbc::build_container(&[(*b"SHEX", &bytes)]);
            let mut req = CompileRequest::new(&b, None, &opts);
            req.expected_stage = stage;
            translate(&req)
        };
        let noop = [0x0400009b, 4, 8, 1, 0x0100003e];
        let t = run(&noop, None).unwrap();
        assert_eq!(t.reflection.threadgroup_size(), Some([4, 8, 1]));
        assert!(t.reflection.json.is_empty());
        assert!(t.msl.contains(&t.reflection.function_name));
        assert!(!run(&noop, Some(ShaderStage::Vertex)).unwrap_err().is_unsupported());
        let device_sync = [0x0400009b, 1, 1, 1, 0x010040be, 0x0100003e];
        assert!(run(&device_sync, None).unwrap_err().is_unsupported());
        let bad = run(&[0x010040be, 0x0400009b], None).unwrap_err();
        assert!(!bad.is_unsupported());
        assert!(bad.to_string().contains("word 3"));
    }
}
