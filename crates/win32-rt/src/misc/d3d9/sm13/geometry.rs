//! Normalize Draw[Indexed]Primitive[UP] to a checked, zero-based window.
//! No guest address survives this call, including addresses passed to UP.
use super::{c_void, gpu};
use std::{collections::BTreeMap, sync::Mutex};

// Match the shim's bounded CPU storage and reject arithmetic overflow or
// excessive UP snapshots before allocating or touching guest memory.
const MAX_BYTES: usize = 64 * 1024 * 1024;

pub struct Vertices<'a> {
    pub bytes: &'a Mutex<Vec<u8>>,
    pub offset: u32,
    pub stride: u32,
}
pub struct Indices<'a> {
    pub bytes: &'a Mutex<Vec<u8>>,
    pub format: u32,
    pub base: i64,
}

#[derive(Clone, Copy)]
pub enum Source {
    Bound {
        start: u32,
    },
    Indexed {
        base: i32,
        min: u32,
        num: u32,
        start: u32,
    },
    Up {
        data: *const c_void,
        stride: u32,
    },
    IndexedUp {
        min: u32,
        num: u32,
        indices: *const c_void,
        format: u32,
        data: *const c_void,
        stride: u32,
    },
}
pub struct Draw {
    pub primitive: u32,
    pub count: u32,
    pub source: Source,
}

fn guest(ptr: *const c_void, offset: u64, size: usize) -> Result<Vec<u8>, String> {
    if ptr.is_null() || size == 0 || size > MAX_BYTES {
        return Err("invalid UP data or upload size".into());
    }
    let addr = (ptr as u64)
        .checked_add(offset)
        .ok_or("UP address overflow")?;
    addr.checked_add(size as u64).ok_or("UP range overflow")?;
    let mut data = vec![0; size];
    if !crate::crash::safe_read(addr, &mut data) {
        return Err(format!("unreadable {size}-byte UP range"));
    }
    Ok(data)
}

fn bound(bytes: &Mutex<Vec<u8>>, offset: u64, size: usize) -> Result<Vec<u8>, String> {
    let start = usize::try_from(offset).map_err(|_| "buffer offset overflow")?;
    let end = start.checked_add(size).ok_or("buffer range overflow")?;
    let guard = bytes.lock().unwrap_or_else(|e| e.into_inner());
    guard.get(start..end).map(<[u8]>::to_vec).ok_or_else(|| {
        format!(
            "draw needs bytes {start}..{end}, buffer length {}",
            guard.len()
        )
    })
}

fn index_width(format: u32) -> Result<usize, String> {
    match format {
        101 => Ok(2),
        102 => Ok(4),
        _ => Err(format!(
            "expected INDEX16 or INDEX32, got D3DFORMAT {format}"
        )),
    }
}

fn rebase(
    data: &[u8],
    width: usize,
    base: i64,
    min: u32,
    num: u32,
) -> Result<(u32, u32, Vec<u32>), String> {
    let mut indices = Vec::with_capacity(data.len() / width);
    let (mut lo, mut hi) = (u32::MAX, 0);
    for b in data.chunks_exact(width) {
        let i = if width == 2 {
            u16::from_le_bytes([b[0], b[1]]) as u32
        } else {
            u32::from_le_bytes(b.try_into().unwrap())
        };
        if i < min || i - min >= num {
            return Err(format!(
                "index {i} outside declared minimum {min}, count {num}"
            ));
        }
        let absolute = u32::try_from(base + i64::from(i))
            .map_err(|_| "base vertex plus index out of range")?;
        lo = lo.min(absolute);
        hi = hi.max(absolute);
        indices.push(absolute);
    }
    let count = hi
        .checked_sub(lo)
        .and_then(|n| n.checked_add(1))
        .ok_or("invalid indexed vertex span")?;
    for i in &mut indices {
        *i -= lo;
    }
    Ok((lo, count, indices))
}

impl Draw {
    pub fn name(&self) -> &'static str {
        match self.source {
            Source::Bound { .. } => "DrawPrimitive",
            Source::Indexed { .. } => "DrawIndexedPrimitive",
            Source::Up { .. } => "DrawPrimitiveUP",
            Source::IndexedUp { .. } => "DrawIndexedPrimitiveUP",
        }
    }

    pub fn up(&self) -> bool {
        matches!(self.source, Source::Up { .. } | Source::IndexedUp { .. })
    }
    pub fn indexed_up(&self) -> bool {
        matches!(self.source, Source::IndexedUp { .. })
    }

    pub fn geometry<'a>(
        &self,
        attributes: Vec<gpu::Attribute>,
        ib: impl FnOnce() -> Result<Indices<'a>, String>,
        vb: impl Fn(u16) -> Result<Vertices<'a>, String>,
    ) -> Result<gpu::Geometry, String> {
        if self.count == 0 || self.count as usize > MAX_BYTES / 12 {
            return Err("empty or oversized primitive count".into());
        }
        let n = match self.primitive {
            4 => self.count * 3,     // TRIANGLELIST
            5 | 6 => self.count + 2, // TRIANGLESTRIP, TRIANGLEFAN
            p => {
                return Err(format!(
                    "unsupported D3DPRIMITIVETYPE {p}, expected triangles"
                ))
            }
        };
        let (first, vertex_count, mut indices) = match self.source {
            Source::Bound { start } => (start, n, None),
            Source::Up { .. } => (0, n, None),
            Source::Indexed {
                base,
                min,
                num,
                start,
            } => {
                let b = ib()?;
                let width = index_width(b.format)?;
                let data = bound(b.bytes, start as u64 * width as u64, n as usize * width)?;
                let (first, count, ix) = rebase(&data, width, b.base + i64::from(base), min, num)?;
                (first, count, Some(ix))
            }
            Source::IndexedUp {
                min,
                num,
                indices,
                format,
                ..
            } => {
                let width = index_width(format)?;
                let data = guest(indices, 0, n as usize * width)?;
                let (first, count, ix) = rebase(&data, width, 0, min, num)?;
                (first, count, Some(ix))
            }
        };
        first
            .checked_add(vertex_count - 1)
            .ok_or("vertex range overflow")?;
        if self.primitive == 6 {
            let index = |i: u32| indices.as_ref().map_or(i, |v| v[i as usize]);
            let mut list = Vec::with_capacity(self.count as usize * 3);
            for i in 1..n - 1 {
                list.extend([index(0), index(i), index(i + 1)]);
            }
            indices = Some(list);
        }
        let mut widths = BTreeMap::<u16, u32>::new();
        for &a in &attributes {
            let end = a
                .offset
                .checked_add(a.size()?)
                .ok_or("attribute offset overflow")?;
            let width = widths.entry(a.stream).or_default();
            *width = (*width).max(end);
        }
        let mut streams = Vec::new();
        for (slot, width) in widths {
            let span = |stride: u32| {
                if stride < width || stride > 2048 || stride % 4 != 0 {
                    return Err(format!(
                        "stream {slot} stride {stride} cannot fetch {width} bytes"
                    ));
                }
                let offset = u64::from(first) * u64::from(stride);
                let len = u64::from(vertex_count - 1) * u64::from(stride) + u64::from(width);
                if len > MAX_BYTES as u64 {
                    return Err("vertex upload exceeds 64 MiB".into());
                }
                Ok((offset, len as usize))
            };
            let (stride, bytes) = match self.source {
                Source::Up { data, stride } | Source::IndexedUp { data, stride, .. } => {
                    if slot != 0 {
                        return Err("UP draws require stream 0 only".into());
                    }
                    let (offset, len) = span(stride)?;
                    (stride, guest(data, offset, len)?)
                }
                _ => {
                    let b = vb(slot)?;
                    let (offset, len) = span(b.stride)?;
                    (b.stride, bound(b.bytes, offset + u64::from(b.offset), len)?)
                }
            };
            streams.push(gpu::Stream {
                slot,
                stride,
                bytes,
            });
        }
        Ok(gpu::Geometry {
            strip: self.primitive == 5,
            vertex_count,
            indices,
            attributes,
            streams,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_base_and_fan_preserve_source_order_and_bounds() {
        let ib = Mutex::new(vec![2, 0, 3, 0, 5, 0, 4, 0]);
        let vb = Mutex::new((0..36).collect());
        let make = |base| {
            Draw {
                primitive: 6,
                count: 2,
                source: Source::Indexed {
                    base,
                    min: 2,
                    num: 4,
                    start: 0,
                },
            }
            .geometry(
                vec![gpu::Attribute {
                    register: 0,
                    stream: 3,
                    offset: 0,
                    format: 1,
                }],
                || {
                    Ok(Indices {
                        bytes: &ib,
                        format: 101,
                        base: 0,
                    })
                },
                |_| {
                    Ok(Vertices {
                        bytes: &vb,
                        offset: 4,
                        stride: 8,
                    })
                },
            )
        };
        let g = make(-2).unwrap();
        assert_eq!(g.indices.unwrap(), [0, 1, 3, 0, 3, 2]);
        assert_eq!(g.streams[0].bytes, (4..36).collect::<Vec<_>>());
        assert!(make(-3).is_err());
        assert!(make(0).is_err());
        ib.lock().unwrap()[0] = 1;
        assert!(make(-1).is_err());
    }
    #[test]
    fn unaligned_indexed_up_copies_only_the_addressed_window() {
        let mut idx = vec![0];
        for n in [3u32, 1, 2] {
            idx.extend(n.to_le_bytes());
        }
        let data = [0u8; 33];
        let source = Source::IndexedUp {
            min: 1,
            num: 3,
            indices: idx[1..].as_ptr().cast(),
            format: 102,
            data: data[1..].as_ptr().cast(),
            stride: 8,
        };
        let g = Draw {
            primitive: 4,
            count: 1,
            source,
        }
        .geometry(
            vec![gpu::Attribute {
                register: 1,
                stream: 0,
                offset: 0,
                format: 1,
            }],
            || unreachable!(),
            |_| unreachable!(),
        )
        .unwrap();
        assert_eq!(g.indices.unwrap(), [2, 0, 1]);
        assert_eq!(g.streams[0].bytes.len(), 24);
        assert!(Draw {
            primitive: 4,
            count: u32::MAX,
            source
        }
        .geometry(vec![], || unreachable!(), |_| unreachable!())
        .is_err());
    }
}
