//! Translate the packed Win64 CM_RESOURCE_LIST and
//! IO_RESOURCE_REQUIREMENTS_LIST layouts (ddk/wdm.h) into the ConfigMgr
//! MEM_DES, MEM_LARGE_DES, IO_DES, DMA_DES, IRQ_DES and BUSNUMBER_DES
//! records defined in cfgmgr32.h. No host C ABI casts are involved.
use super::*;

fn take<'a>(source: &mut &'a [u8], size: usize) -> Api<&'a [u8]> {
    let (item, rest) = source.split_at_checked(size).ok_or(CR_INVALID_DATA)?;
    *source = rest;
    Ok(item)
}
fn word(bytes: &[u8], offset: usize) -> u32 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()).into()
}
pub(super) fn dword(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
pub(super) fn qword(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn put(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn layout(kind: u32) -> Api<(usize, usize)> {
    Ok(match kind {
        1 => (32, 36),
        2 => (28, 40),
        3 => (16, 12),
        4 => (24, 12),
        6 => (20, 16),
        7 => (32, 40),
        _ => return Err(CR_CALL_NOT_IMPLEMENTED),
    })
}

pub(super) fn validate(kind: u32, data: &[u8]) -> Api<()> {
    let (header, unit) = layout(kind)?;
    if data.len() < header || dword(data, 4) as usize != unit {
        return Err(CR_INVALID_DATA);
    }
    let count = dword(data, 0) as usize;
    if count > MAX_DESCRIPTORS
        || (data.len() != header + unit * count && !(count == 0 && data.len() == header + unit))
    {
        return Err(CR_INVALID_DATA);
    }
    if count == 0 {
        let valid = match kind {
            1 | 2 | 7 => qword(data, 8) <= qword(data, 16),
            6 => dword(data, 12) <= dword(data, 16),
            _ => true,
        };
        if !valid {
            return Err(CR_INVALID_DATA);
        }
    } else {
        for range in data[header..].chunks_exact(unit) {
            match kind {
                1 | 2 => bounds(qword(range, 12), qword(range, 20), dword(range, 8) as u64)?,
                7 => bounds(qword(range, 16), qword(range, 24), qword(range, 8))?,
                6 => bounds(
                    dword(range, 0) as u64,
                    dword(range, 4) as u64,
                    dword(range, 8) as u64,
                )?,
                _ => bounds(dword(range, 0) as u64, dword(range, 4) as u64, 1)?,
            }
        }
    }
    Ok(())
}

fn bounds(low: u64, high: u64, length: u64) -> Api<()> {
    if length == 0 || low > high || length - 1 > high - low {
        Err(CR_INVALID_DATA)
    } else {
        Ok(())
    }
}

fn kind(raw: u8) -> Api<u32> {
    Ok(match raw {
        1 => 2, // CmResourceTypePort
        2 => 4, // CmResourceTypeInterrupt
        3 => 1, // CmResourceTypeMemory
        4 => 3, // CmResourceTypeDma
        6 | 7 => raw as u32,
        _ => return Err(CR_CALL_NOT_IMPLEMENTED),
    })
}

// The kernel and ConfigMgr flags are not interchangeable.
fn flags(kind: u32, shared: u8, raw: u32) -> Api<u32> {
    if shared > 3 {
        return Err(CR_INVALID_DATA);
    }
    Ok(match kind {
        1 | 7 => {
            if raw & 3 == 3 {
                return Err(CR_INVALID_DATA);
            }
            u32::from(raw & 1 == 0)
                | u32::from(raw & 16 == 0) * 2
                | (raw & 2) * 4
                | (raw & 8) * 2
                | (raw & 0xe4)
        }
        2 => raw & 0x1fd,
        3 => {
            let width = match raw & 7 {
                0 => 0,
                1 => 1,
                2 => 2,
                4 => 3,
                _ => return Err(CR_INVALID_DATA),
            };
            let dma_type = match raw & 0x70 {
                0 => 0,
                16 => 8,
                32 => 16,
                64 => 24,
                _ => return Err(CR_INVALID_DATA),
            };
            width | dma_type | ((raw & 8) >> 1)
        }
        4 => {
            // This ABI cannot represent message-signaled IRQs.
            if raw & 2 != 0 {
                return Err(CR_CALL_NOT_IMPLEMENTED);
            }
            u32::from(shared == 3) | ((raw & 1) << 1)
        }
        _ => raw,
    })
}

fn large_size(value: u32, flags: u32) -> Api<u64> {
    let shift = match flags & 0xe00 {
        0x200 => 8,
        0x400 => 16,
        0x800 => 32,
        _ => return Err(CR_INVALID_DATA),
    };
    Ok(u64::from(value) << shift)
}

fn blank(kind: u32, flags: u32) -> Api<Descriptor> {
    let (size, unit) = layout(kind)?;
    let mut bytes = vec![0; size];
    put(&mut bytes, 4, unit as u32);
    let position = if matches!(kind, 1 | 2 | 7) { 24 } else { 8 };
    put(&mut bytes, position, flags);
    Ok(Descriptor { kind, bytes })
}

fn assigned(raw: &[u8]) -> Api<Descriptor> {
    let kind = kind(raw[0])?;
    let mut item = blank(kind, flags(kind, raw[1], word(raw, 2))?)?;
    let b = &mut item.bytes;
    match kind {
        1 | 2 | 7 => {
            let base = qword(raw, 4);
            let length = if kind == 7 {
                large_size(dword(raw, 12), word(raw, 2))?
            } else {
                u64::from(dword(raw, 12))
            };
            bounds(base, u64::MAX, length)?;
            put64(b, 8, base);
            put64(b, 16, base + (length - 1));
        }
        3 => put(b, 12, dword(raw, 4)),
        4 => {
            put(b, 12, dword(raw, 8));
            put64(b, 16, qword(raw, 12));
        }
        6 => {
            let base = dword(raw, 4);
            let count = dword(raw, 8);
            bounds(base.into(), u32::MAX.into(), count.into())?;
            put(b, 12, base);
            put(b, 16, base + (count - 1));
        }
        _ => return Err(INVALID_TYPE),
    }
    Ok(item)
}

pub(super) fn allocated(mut bytes: &[u8], list_type: u32) -> Api<Vec<Logical>> {
    let n = dword(take(&mut bytes, 4)?, 0) as usize;
    if n > MAX_DESCRIPTORS {
        return Err(CR_INVALID_DATA);
    }
    let mut config = Logical {
        priority: match list_type {
            3 => 1,
            4 => 0,
            _ => 0x3000,
        },
        descriptors: Vec::new(),
    };
    let mut total = 0;
    for _ in 0..n {
        let header = take(&mut bytes, 16)?;
        let count = dword(header, 12) as usize;
        total += count;
        if total > MAX_DESCRIPTORS {
            return Err(CR_INVALID_DATA);
        }
        for _ in 0..count {
            let raw = take(&mut bytes, 20)?;
            if raw[0] != 0 {
                config.descriptors.push(assigned(raw)?);
            }
        }
    }
    if !bytes.is_empty() {
        return Err(CR_INVALID_DATA);
    }
    Ok(if n == 0 { Vec::new() } else { vec![config] })
}

fn requirement(kind: u32, raw: &[u8], mapped_flags: u32) -> Api<Vec<u8>> {
    let mut bytes = vec![0u8; layout(kind)?.1];
    match kind {
        1 | 2 | 7 => {
            let mut length = u64::from(dword(raw, 8));
            let mut alignment = u64::from(dword(raw, 12));
            if kind == 7 {
                length = large_size(dword(raw, 8), word(raw, 4))?;
                alignment = large_size(dword(raw, 12), word(raw, 4))?;
            }
            if alignment > 0 && !alignment.is_power_of_two() {
                return Err(CR_INVALID_DATA);
            }
            put64(&mut bytes, 0, alignment.max(1).wrapping_neg());
            let offset = if kind == 7 {
                put64(&mut bytes, 8, length);
                16
            } else {
                put(&mut bytes, 8, length as u32);
                12
            };
            let (low, high) = (qword(raw, 16), qword(raw, 24));
            bounds(low, high, length)?;
            put64(&mut bytes, offset, low);
            put64(&mut bytes, offset + 8, high);
            put(&mut bytes, offset + 16, mapped_flags);
            if kind == 2 {
                let alias = match mapped_flags & 0x3c {
                    4 => 4,
                    8 => 16,
                    32 => 255,
                    _ => 0,
                };
                put64(&mut bytes, 32, alias);
            }
        }
        3 | 4 => {
            let (low, high) = (dword(raw, 8), dword(raw, 12));
            bounds(low.into(), high.into(), 1)?;
            put(&mut bytes, 0, low);
            put(&mut bytes, 4, high);
            put(&mut bytes, 8, mapped_flags);
        }
        6 => {
            let (length, low, high) = (dword(raw, 8), dword(raw, 12), dword(raw, 16));
            bounds(low.into(), high.into(), length.into())?;
            put(&mut bytes, 0, low);
            put(&mut bytes, 4, high);
            put(&mut bytes, 8, length);
            put(&mut bytes, 12, mapped_flags);
        }
        _ => return Err(INVALID_TYPE),
    }
    Ok(bytes)
}

pub(super) fn requirements(mut bytes: &[u8]) -> Api<Vec<Logical>> {
    let size = bytes.len();
    let prefix = take(&mut bytes, 32)?;
    let lists = dword(prefix, 28) as usize;
    if dword(prefix, 0) as usize != size || lists > MAX_DESCRIPTORS {
        return Err(CR_INVALID_DATA);
    }
    let mut total = 0;
    let mut configs = Vec::new();
    for _ in 0..lists {
        let header = take(&mut bytes, 8)?;
        let count = dword(header, 4) as usize;
        total += count;
        if total > MAX_DESCRIPTORS {
            return Err(CR_INVALID_DATA);
        }
        let mut list = Logical {
            priority: 0x3000,
            descriptors: Vec::new(),
        };
        for n in 0..count {
            let raw = take(&mut bytes, 32)?;
            if raw[1] == 128 {
                let p = dword(raw, 8);
                if n != 0 || !priority_valid(p) {
                    return Err(INVALID_PRIORITY);
                }
                list.priority = p;
                continue;
            }
            if raw[1] == 0 {
                continue;
            }
            let id = kind(raw[1])?;
            let flags = flags(id, raw[2], word(raw, 4))?;
            let range = requirement(id, raw, flags)?;
            // IO_RESOURCE_ALTERNATIVE adds one possible range to the
            // previous requirement, not another mandatory resource.
            if raw[0] & 8 == 0 {
                list.descriptors.push(blank(id, flags)?);
            }
            let item = list
                .descriptors
                .last_mut()
                .filter(|d| d.kind == id)
                .ok_or(CR_INVALID_DATA)?;
            let count = dword(&item.bytes, 0) + 1;
            put(&mut item.bytes, 0, count);
            item.bytes.extend_from_slice(&range);
        }
        configs.push(list);
    }
    if !bytes.is_empty() {
        return Err(CR_INVALID_DATA);
    }
    configs.sort_by_key(|c| c.priority);
    Ok(configs)
}
