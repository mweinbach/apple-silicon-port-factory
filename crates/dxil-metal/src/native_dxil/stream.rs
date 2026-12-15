//! LLVM bitstream framing. Keep BLOCKINFO abbreviations, block boundaries and
//! allocation limits local to an import. In particular a malformed abbreviation
//! count must never become a Vec capacity before its bytes have been read.
use super::{invalid, unsupported, Result};
use crate::bitcode::{Abbrev, Bits, Op, BLOCKINFO, FUNCTION_BLOCK, MODULE_BLOCK};
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug)]
pub(super) struct Record {
    pub code: u64,
    pub data: Vec<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Block {
    pub records: Vec<Record>,
    children: Vec<(u64, Block)>,
}

impl Block {
    pub fn children(&self, id: u64) -> impl Iterator<Item = &Self> {
        self.children
            .iter()
            .filter_map(move |(n, b)| (*n == id).then_some(b))
    }

    pub fn one(&self, id: u64) -> Result<&Self> {
        let mut it = self.children(id);
        it.next()
            .filter(|_| it.next().is_none())
            .ok_or_else(|| invalid(format!("expected one bitcode block {id}")))
    }
}

pub(super) fn string(words: &[u64]) -> Result<String> {
    let bytes = words
        .iter()
        .map(|&x| u8::try_from(x))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| invalid("non-byte in bitcode string"))?;
    String::from_utf8(bytes).map_err(|_| invalid("invalid UTF-8 in bitcode name"))
}

struct Reader<'a> {
    bits: Bits<'a>,
    inherited: BTreeMap<u64, Vec<Rc<Abbrev>>>,
    budget: usize,
    constants_only: bool,
}

impl Reader<'_> {
    #[inline]
    fn read(&mut self, n: u32) -> Result<u64> {
        self.bits
            .read(n)
            .ok_or_else(|| invalid("truncated bitstream"))
    }

    #[inline]
    fn vbr(&mut self, n: u32) -> Result<u64> {
        if !(2..=32).contains(&n) {
            return Err(invalid("bad VBR width"));
        }
        let high = 1 << (n - 1);
        let first = self.read(n)?;
        if first < high {
            return Ok(first);
        }
        let mut result = first & (high - 1);
        for shift in (n - 1..64).step_by((n - 1) as usize) {
            let part = self.read(n)?;
            let low = part & (high - 1);
            if low > (u64::MAX >> shift) {
                break;
            }
            result |= low << shift;
            if part & high == 0 {
                return Ok(result);
            }
        }
        Err(invalid("VBR overflow"))
    }

    fn charge(&mut self, count: usize) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(count)
            .ok_or_else(|| unsupported("bitcode expansion limit"))?;
        Ok(())
    }

    fn abbrev(&mut self) -> Result<Abbrev> {
        let n = self.vbr(5)? as usize;
        self.charge(n)?;
        let mut a = Vec::new();
        for _ in 0..n {
            a.push(if self.read(1)? != 0 {
                Op::Literal(self.vbr(8)?)
            } else {
                match self.read(3)? {
                    1 => {
                        Op::Fixed(u32::try_from(self.vbr(5)?).map_err(|_| invalid("fixed width"))?)
                    }
                    2 => Op::Vbr(u32::try_from(self.vbr(5)?).map_err(|_| invalid("VBR width"))?),
                    3 => Op::Array,
                    4 => Op::Char6,
                    5 => Op::Blob,
                    _ => return Err(invalid("unknown abbreviation encoding")),
                }
            });
        }
        Ok(a)
    }

    fn scalar(&mut self, op: &Op) -> Result<u64> {
        match *op {
            Op::Literal(x) => Ok(x),
            Op::Fixed(n) => self.read(n),
            Op::Vbr(n) => self.vbr(n),
            Op::Char6 => Ok(
                b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._"
                    [self.read(6)? as usize] as u64,
            ),
            _ => Err(invalid("expected scalar abbreviation operand")),
        }
    }

    fn record(&mut self, a: &[Op]) -> Result<Record> {
        let (first, mut rest) = a
            .split_first()
            .ok_or_else(|| invalid("empty abbreviation"))?;
        let code = self.scalar(first)?;
        let mut data = Vec::new();
        self.charge(rest.len())?;
        while let Some((op, tail)) = rest.split_first() {
            rest = tail;
            match op {
                Op::Array | Op::Blob => {
                    let n = self.vbr(6)? as usize;
                    self.charge(n)?;
                    match (op, tail) {
                        (Op::Array, [elt]) => {
                            for _ in 0..n {
                                data.push(self.scalar(elt)?);
                            }
                        }
                        (Op::Blob, []) => {
                            self.bits.align32();
                            for _ in 0..n {
                                data.push(self.read(8)?);
                            }
                            self.bits.align32();
                        }
                        _ => return Err(invalid("malformed array/blob abbreviation")),
                    }
                    break;
                }
                _ => data.push(self.scalar(op)?),
            }
        }
        Ok(Record { code, data })
    }

    fn block(&mut self, id: Option<u64>, width: u32, end: usize, depth: usize) -> Result<Block> {
        if depth > 32 {
            return Err(unsupported("bitcode nesting limit"));
        }
        let mut block = Block::default();
        let mut local = Vec::new();
        let mut target = None;
        while self.bits.pos < end {
            self.charge(4)?;
            let tag = self.read(width)?;
            if self.constants_only
                && id == Some(FUNCTION_BLOCK)
                && tag >= 3
                && !block.records.is_empty()
            {
                // DXC places local constants between DECLAREBLOCKS and the
                // first instruction. The enclosing block length was checked
                // on entry. Only use this shortcut to inspect a cache key.
                self.bits.pos = end;
                return Ok(block);
            }
            let rec = match tag {
                0 => {
                    self.bits.align32();
                    if id.is_none() || self.bits.pos != end {
                        return Err(invalid("premature END_BLOCK"));
                    }
                    return Ok(block);
                }
                1 => {
                    let child = self.vbr(8)?;
                    let w = self.vbr(4)?;
                    self.bits.align32();
                    let words = self.read(32)? as usize;
                    let limit = self.bits.pos + words * 32;
                    if limit > end || !(2..=32).contains(&w) {
                        return Err(invalid("invalid subblock extent or width"));
                    }
                    let nested = self.block(Some(child), w as u32, limit, depth + 1)?;
                    block.children.push((child, nested));
                    continue;
                }
                2 => {
                    let a = self.abbrev()?;
                    if id == Some(BLOCKINFO) {
                        let which = target.ok_or_else(|| invalid("BLOCKINFO without SETBID"))?;
                        self.inherited.entry(which).or_default().push(Rc::new(a));
                    } else {
                        local.push(a);
                    }
                    continue;
                }
                3 => {
                    let code = self.vbr(6)?;
                    let n = self.vbr(6)? as usize;
                    self.charge(n)?;
                    let mut data = Vec::new();
                    for _ in 0..n {
                        data.push(self.vbr(6)?);
                    }
                    Record { code, data }
                }
                n => {
                    let index = (n - 4) as usize;
                    let inherited = id
                        .and_then(|i| self.inherited.get(&i))
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    if let Some(a) = inherited.get(index) {
                        let a = Rc::clone(a);
                        self.record(&a)?
                    } else {
                        let a = local
                            .get(index - inherited.len())
                            .ok_or_else(|| invalid("unknown abbreviation"))?;
                        self.record(a)?
                    }
                }
            };
            if id == Some(BLOCKINFO) && rec.code == 1 {
                let [bid] = rec.data[..] else {
                    return Err(invalid("malformed SETBID"));
                };
                target = Some(bid);
            } else {
                block.records.push(rec);
            }
        }
        if id.is_some() || self.bits.pos != end {
            return Err(invalid("missing END_BLOCK"));
        }
        Ok(block)
    }
}

pub(super) fn module(bytes: &[u8]) -> Result<Block> {
    read_module(bytes, false)
}

/// Retain module declarations and the prefix of each function. This is
/// insufficient to import or validate instructions. The full importer
/// cross-checks any otherwise unflagged ordering against this same prefix.
pub(super) fn constant_prefix(bytes: &[u8]) -> Result<Block> {
    read_module(bytes, true)
}

fn read_module(bytes: &[u8], constants_only: bool) -> Result<Block> {
    if !bytes.starts_with(b"BC\xc0\xde") {
        return Err(invalid("missing LLVM bitcode magic"));
    }
    let mut reader = Reader {
        bits: Bits {
            data: bytes,
            pos: 32,
        },
        inherited: BTreeMap::new(),
        budget: 8 * 1024 * 1024,
        constants_only,
    };
    let mut top = reader.block(None, 2, bytes.len() * 8, 0)?;
    top.one(MODULE_BLOCK)?;
    Ok(top
        .children
        .swap_remove(
            top.children
                .iter()
                .position(|(id, _)| *id == MODULE_BLOCK)
                .unwrap(),
        )
        .1)
}
