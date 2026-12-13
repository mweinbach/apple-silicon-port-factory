//! One CAB folder's LZX stream. The D3D SDK encoder uses a 21-bit window.
//! Decoding rules adapted from Wine 12.0-rc2 dlls/cabinet/fdi.c,
//! LZXfdi_init, fdi_lzx_read_lens and LZXfdi_decomp. LGPL-2.1-or-later.
//! Copyright 2000–2002 Stuart Caie, 2002 Patrik Stridvall, 2003 Greg Turner.
//!
//! History and lengths span CFDATA records. Bit input is word-aligned at
//! frame boundaries. Reverse the optional x86 E8 transformation only after
//! finishing the entire folder, so matches see the original history.

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    word: usize,
    left: usize,
}
impl<'a> Bits<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let data = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(data)
    }
    fn read(&mut self, mut n: usize) -> Option<usize> {
        let mut value = 0;
        while n > 0 {
            if self.left == 0 {
                self.word = u16::from_le_bytes(self.bytes(2)?.try_into().ok()?) as usize;
                self.left = 16;
            }
            let take = self.left.min(n);
            self.left -= take;
            value = (value << take) | ((self.word >> self.left) & ((1 << take) - 1));
            n -= take;
        }
        Some(value)
    }
}

#[derive(Default)]
struct Tree {
    symbols: Vec<usize>,
    first: [usize; 17],
    count: [usize; 17],
    offset: [usize; 17],
}
impl Tree {
    fn build(widths: &[u8]) -> Option<Self> {
        let mut t = Self::default();
        // Canonical Huffman codes sorted by length, then by symbol.
        let mut code = 0;
        for bits in 1..=16 {
            let start = t.symbols.len();
            t.symbols.extend(
                widths
                    .iter()
                    .enumerate()
                    .filter_map(|(s, &v)| (v as usize == bits).then_some(s)),
            );
            t.first[bits] = code;
            t.offset[bits] = start;
            t.count[bits] = t.symbols.len() - start;
            code += t.count[bits];
            if code > 1 << bits {
                return None;
            }
            code *= 2;
        }
        (code == 0 || code == (1 << 17)).then_some(t)
    }
    fn symbol(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let mut code = 0;
        for n in 1..=16 {
            code = code * 2 + bits.read(1)?;
            let delta = code.checked_sub(self.first[n])?;
            if delta < self.count[n] {
                return self.symbols.get(self.offset[n] + delta).copied();
            }
        }
        None
    }
}

fn lengths(bits: &mut Bits<'_>, previous: &mut [u8]) -> Option<()> {
    let mut lens = [0; 20];
    for len in &mut lens {
        *len = bits.read(4)? as u8;
    }
    let tree = Tree::build(&lens)?;
    let mut at = 0;
    while at < previous.len() {
        let (n, delta) = match tree.symbol(bits)? {
            17 => (bits.read(4)? + 4, None),
            18 => (bits.read(5)? + 20, None),
            19 => (bits.read(1)? + 4, Some(tree.symbol(bits)?)),
            d => (1, Some(d)),
        };
        let value = match delta {
            None => 0,
            Some(d @ 0..=16) => (previous[at] + 17 - d as u8) % 17,
            Some(_) => return None,
        };
        previous.get_mut(at..at + n)?.fill(value);
        at += n;
    }
    Some(())
}

pub(super) struct Lzx {
    window: usize,
    main_lengths: Vec<u8>,
    length_lengths: [u8; 249],
    main: Tree,
    length: Tree,
    alignment: Tree,
    recent: [usize; 3],
    remaining: usize,
    kind: usize,
    image_size: Option<usize>,
    frames: Vec<std::ops::Range<usize>>,
}

impl Lzx {
    pub(super) fn new(log_size: usize) -> Option<Self> {
        let slots = match log_size {
            15..=19 => 2 * log_size,
            20 => 42,
            21 => 50,
            _ => return None,
        };
        Some(Self {
            window: 1 << log_size,
            main_lengths: vec![0; 256 + slots * 8],
            length_lengths: [0; 249],
            main: Tree::default(),
            length: Tree::default(),
            alignment: Tree::default(),
            recent: [1; 3],
            remaining: 0,
            kind: 0,
            image_size: None,
            frames: Vec::new(),
        })
    }

    fn next_block(&mut self, bits: &mut Bits<'_>) -> Option<()> {
        self.kind = bits.read(3)?;
        self.remaining = bits.read(24)?;
        if self.remaining == 0 {
            return None;
        }
        match self.kind {
            1 | 2 => {
                if self.kind == 2 {
                    let mut lens = [0; 8];
                    for len in &mut lens {
                        *len = bits.read(3)? as u8;
                    }
                    self.alignment = Tree::build(&lens)?;
                }
                lengths(bits, &mut self.main_lengths[..256])?;
                lengths(bits, &mut self.main_lengths[256..])?;
                lengths(bits, &mut self.length_lengths)?;
                self.main = Tree::build(&self.main_lengths)?;
                self.length = Tree::build(&self.length_lengths)?;
            }
            3 => {
                if bits.left == 0 {
                    bits.bytes(2)?;
                }
                bits.left = 0;
                for distance in &mut self.recent {
                    *distance = u32::from_le_bytes(bits.bytes(4)?.try_into().ok()?) as usize;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn distance(&mut self, bits: &mut Bits<'_>, slot: usize) -> Option<usize> {
        if slot < self.recent.len() {
            self.recent.swap(0, slot);
        } else {
            let extra = (slot / 2 - 1).min(17);
            let base = if slot < 36 {
                (2 + slot % 2) << extra
            } else {
                (slot - 34) << 17
            };
            let value = if self.kind == 2 && extra >= 3 {
                bits.read(extra - 3)? * 8 + self.alignment.symbol(bits)?
            } else {
                bits.read(extra)?
            };
            self.recent = [base + value - 2, self.recent[0], self.recent[1]];
        }
        (1..=self.window)
            .contains(&self.recent[0])
            .then_some(self.recent[0])
    }

    // out contains only this folder, including all earlier frames.
    pub(super) fn frame(&mut self, bytes: &[u8], n: usize, out: &mut Vec<u8>) -> Option<()> {
        let mut bits = Bits {
            bytes,
            at: 0,
            word: 0,
            left: 0,
        };
        if self.image_size.is_none() {
            self.image_size = Some(if bits.read(1)? == 0 {
                0
            } else {
                bits.read(32)?
            });
        }
        let first = out.len();
        let end = first.checked_add(n)?;
        while out.len() < end {
            if self.remaining == 0 {
                self.next_block(&mut bits)?;
            }
            let run = self.remaining.min(end - out.len());
            self.remaining -= run;
            if self.kind == 3 {
                out.extend_from_slice(bits.bytes(run)?);
                if self.remaining == 0 && bits.at % 2 == 1 && bits.at < bytes.len() {
                    bits.bytes(1)?;
                }
                continue;
            }
            let stop = out.len() + run;
            while out.len() < stop {
                let element = self.main.symbol(&mut bits)?;
                if element < 256 {
                    out.push(element as u8);
                    continue;
                }
                let code = element - 256;
                let mut length = (code & 7) + 2;
                if length == 9 {
                    length += self.length.symbol(&mut bits)?;
                }
                let distance = self.distance(&mut bits, code >> 3)?;
                if distance > out.len() || length > stop - out.len() {
                    return None;
                }
                for _ in 0..length {
                    out.push(out[out.len() - distance]);
                }
            }
        }
        self.frames.push(first..end);
        (bytes.len() - bits.at <= 2).then_some(())
    }

    pub(super) fn finish(self, out: &mut [u8]) -> Option<()> {
        if self.remaining != 0 {
            return None;
        }
        let image_size = self.image_size.unwrap_or(0) as i64;
        if image_size == 0 {
            return Some(());
        }
        for range in self.frames.into_iter().take(32768) {
            let mut at = range.start;
            while at + 10 < range.end {
                if out[at] != 0xe8 {
                    at += 1;
                    continue;
                }
                let field = &mut out[at + 1..at + 5];
                let address = i32::from_le_bytes(field[..].try_into().ok()?) as i64;
                if address >= -(at as i64) && address < image_size {
                    let relative = if address >= 0 {
                        address - at as i64
                    } else {
                        address + image_size
                    };
                    field.copy_from_slice(&(relative as i32).to_le_bytes());
                }
                at += 5;
            }
        }
        Some(())
    }
}
