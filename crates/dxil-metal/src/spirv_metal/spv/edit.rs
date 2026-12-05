//! Small checked writer for importer normalizations. Original bytes and IDs
//! stay untouched in the binary optimizer and in the request identity.

use super::{invalid, unsupported, Error, Op};

pub(in crate::spirv_metal) struct Writer(Vec<u32>);

impl Writer {
    pub fn new(words: &[u32]) -> Self {
        Self(words[..5].to_vec())
    }

    pub fn id(&mut self) -> Result<u32, Error> {
        let id = self.0[3];
        if id >= super::super::MAX_ID_BOUND {
            return Err(unsupported(
                "SPIR-V ID bound exhausted during normalization",
            ));
        }
        self.0[3] += 1;
        Ok(id)
    }

    pub fn push(&mut self, op: Op, operands: &[u32]) -> Result<(), Error> {
        let len = u16::try_from(operands.len() + 1)
            .map_err(|_| unsupported(format!("expanded SPIR-V {op:?} is too long")))?;
        self.0.push((u32::from(len) << 16) | op as u32);
        self.0.extend_from_slice(operands);
        Ok(())
    }

    pub fn value(&mut self, op: Op, ty: u32, operands: &[u32]) -> Result<u32, Error> {
        let id = self.id()?;
        let mut args = Vec::with_capacity(operands.len() + 2);
        args.extend([ty, id]);
        args.extend_from_slice(operands);
        self.push(op, &args)?;
        Ok(id)
    }

    pub fn copy(&mut self, inst: &[u32]) {
        self.0.extend_from_slice(inst);
    }

    pub fn finish(self) -> Vec<u32> {
        self.0
    }
}

/// First word after a null-terminated SPIR-V literal string.
pub fn string_end(words: &[u32]) -> Result<usize, Error> {
    words
        .iter()
        .position(|w| w.to_le_bytes().contains(&0))
        .map(|i| i + 1)
        .ok_or_else(|| invalid("unterminated literal string"))
}

pub fn string(words: &[u32]) -> Result<String, Error> {
    let end = string_end(words)?;
    let bytes = words[..end]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .take_while(|&b| b != 0)
        .collect();
    String::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 literal string"))
}
