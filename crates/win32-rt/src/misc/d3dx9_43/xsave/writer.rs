//! XOF 0303 writer for the subset of templates used by D3DX9 meshes.
//! Binary numbers use INTEGER_LIST / FLOAT_LIST records. MSZIP frames
//! exclude the 16-byte XOF header and may be decompressed independently.

use super::*;
use crate::misc::cabinet::{mszip_compress_block, CB_MAX_CHUNK};

pub(super) struct Writer {
    data: Vec<u8>,
    text: bool,
    compressed: bool,
    nodes: usize,
}

impl Writer {
    pub(super) fn new(format: u32) -> Hr<Self> {
        let tag = match format {
            0 => b"bin ",
            1 => b"txt ",
            2 => b"bzip",
            3 => b"tzip",
            _ => return Err(D3DERR_INVALIDCALL),
        };
        let mut data = b"xof 0303bin 0032".to_vec();
        data[8..12].copy_from_slice(tag);
        if format & 1 != 0 {
            data.push(b'\n');
        }
        Ok(Self {
            data,
            text: format & 1 != 0,
            compressed: format & 2 != 0,
            nodes: 0,
        })
    }

    fn raw(&mut self, src: &[u8]) -> Hr {
        if self.data.len() + src.len() > LIMIT {
            return Err(E_OUTOFMEMORY);
        }
        self.data
            .try_reserve(src.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        self.data.extend_from_slice(src);
        Ok(())
    }

    fn tag(&mut self, token: u16) -> Hr {
        self.raw(&token.to_le_bytes())
    }
    fn word(&mut self, n: u32) -> Hr {
        self.raw(&n.to_le_bytes())
    }

    fn identifier(&mut self, name: &[u8]) -> Hr {
        if name.is_empty()
            || name.len() > 1024
            || name[0].is_ascii_digit()
            || name[0] == b'-'
            || !name
                .iter()
                .all(|&u| u >= 128 || u.is_ascii_alphanumeric() || matches!(u, b'_' | b'-' | b'$'))
        {
            return Err(INVALID);
        }
        if self.text {
            self.raw(name)?;
            self.raw(b" ")
        } else {
            self.tag(1)?;
            self.word(name.len() as u32)?;
            self.raw(name)
        }
    }

    pub(super) fn string(&mut self, value: &[u8]) -> Hr {
        if value.contains(&0) || value.len() > LIMIT {
            return Err(INVALID);
        }
        if self.text {
            if value.contains(&b'"') {
                return Err(INVALID);
            }
            self.raw(b"\"")?;
            self.raw(value)?;
            self.raw(b"\";")
        } else {
            self.tag(2)?;
            self.word(value.len() as u32)?;
            self.raw(value)?;
            self.word(20)
        }
    }

    pub(super) fn block(&mut self, kind: &[u8], name: &[u8]) -> Hr {
        self.nodes += 1;
        if self.nodes > 65536 {
            return Err(E_OUTOFMEMORY);
        }
        self.identifier(kind)?;
        if !name.is_empty() {
            self.identifier(name)?;
        }
        if self.text {
            self.raw(b"{\n")
        } else {
            self.tag(10)
        }
    }

    pub(super) fn reference(&mut self, name: &[u8]) -> Hr {
        if self.text {
            self.raw(b"{ ")?;
        } else {
            self.tag(10)?;
        }
        self.identifier(name)?;
        self.end()
    }

    pub(super) fn end(&mut self) -> Hr {
        if self.text {
            self.raw(b"}\n")
        } else {
            self.tag(11)
        }
    }
    pub(super) fn delimiter(&mut self, end: &[u8]) -> Hr {
        if self.text {
            self.raw(end)
        } else {
            Ok(())
        }
    }

    pub(super) fn value(&mut self, n: u32) -> Hr {
        if self.text {
            self.raw(n.to_string().as_bytes())?;
            self.raw(b";")
        } else {
            self.tag(3)?;
            self.word(n)
        }
    }
    pub(super) fn integers(&mut self, values: &[u32], end: &[u8]) -> Hr {
        if self.text {
            for (i, &u) in values.iter().enumerate() {
                if i != 0 {
                    self.raw(b",")?;
                }
                self.raw(u.to_string().as_bytes())?;
            }
            self.raw(end)
        } else {
            self.tag(6)?;
            self.word(values.len() as u32)?;
            for &u in values {
                self.word(u)?;
            }
            Ok(())
        }
    }
    pub(super) fn floats(&mut self, values: &[f32], separator: u8, end: &[u8]) -> Hr {
        if !values.iter().all(|x| x.is_finite()) {
            return Err(INVALID);
        }
        if self.text {
            for (i, &x) in values.iter().enumerate() {
                if i != 0 {
                    self.raw(&[separator])?;
                }
                self.raw(format!("{x:?}").as_bytes())?;
            }
            self.raw(end)
        } else {
            self.tag(7)?;
            self.word(values.len() as u32)?;
            for &f in values {
                self.word(f.to_bits())?;
            }
            Ok(())
        }
    }
    pub(super) fn finish(self) -> Hr<Vec<u8>> {
        if !self.compressed {
            return Ok(self.data);
        }
        let mut data = self.data[..16].to_vec();
        data.extend((self.data.len() as u32).to_le_bytes());
        for chunk in self.data[16..].chunks(CB_MAX_CHUNK) {
            let encoded = mszip_compress_block(chunk).map_err(|_| INVALID)?;
            if encoded.len() > CB_MAX_CHUNK + 12 || data.len() + 4 + encoded.len() > LIMIT {
                return Err(E_OUTOFMEMORY);
            }
            data.extend((chunk.len() as u16).to_le_bytes());
            data.extend((encoded.len() as u16).to_le_bytes());
            data.extend(encoded);
        }
        Ok(data)
    }
}
