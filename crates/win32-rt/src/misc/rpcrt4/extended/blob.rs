//! Private, versioned serialization for the opaque RpcErrorSaveErrorInfo
//! blob. Interoperability is limited to this runtime. Neither guest nor host
//! pointers are serialized for string storage. eeptPointerVal is an opaque
//! scalar and is never dereferenced.

use super::*;
use crate::misc::rpcrt4::{accessible, outputs, MAX_STRING};

const TAG: &[u8; 8] = b"PFEEI\x01\0\0";
const RECORD_BYTES: usize = 20;
const MAX_RECORDS: usize = 65536;

fn encode(records: &[Arc<Record>]) -> Result<Vec<u8>> {
    if records.is_empty() || records.len() > MAX_RECORDS {
        return Err(OUT_OF_MEMORY);
    }
    let mut size = TAG.len() + 4 + RECORD_BYTES * records.len();
    for record in records {
        for param in &record.params {
            let bytes = match param {
                Parameter::Ansi(v) => 4 + v.len(),
                Parameter::Wide(v) => 4 + v.len() * 2,
                Parameter::Long(_) => 4,
                Parameter::Short(_) => 2,
                Parameter::Pointer(_) => 8,
                Parameter::None => 0,
            };
            size = size
                .checked_add(1 + bytes)
                .filter(|n| *n <= ndr::LIMIT)
                .ok_or(OUT_OF_MEMORY)?;
        }
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| OUT_OF_MEMORY)?;
    bytes.extend(TAG);
    bytes.extend((records.len() as u32).to_le_bytes());
    for record in records {
        bytes.extend(record.status.to_le_bytes());
        bytes.extend(record.pid.to_le_bytes());
        bytes.extend(record.timestamp.to_le_bytes());
        bytes.extend((record.params.len() as u32).to_le_bytes());
        for param in &record.params {
            match param {
                Parameter::Ansi(units) => {
                    bytes.push(1);
                    bytes.extend((units.len() as u32).to_le_bytes());
                    bytes.extend(units);
                }
                Parameter::Wide(units) => {
                    bytes.push(2);
                    bytes.extend((units.len() as u32).to_le_bytes());
                    for u in units {
                        bytes.extend(u.to_le_bytes());
                    }
                }
                Parameter::Long(v) => {
                    bytes.push(3);
                    bytes.extend(v.to_le_bytes());
                }
                Parameter::Short(v) => {
                    bytes.push(4);
                    bytes.extend(v.to_le_bytes());
                }
                Parameter::Pointer(v) => {
                    bytes.push(5);
                    bytes.extend(v.to_le_bytes());
                }
                Parameter::None => bytes.push(6),
            }
        }
    }
    debug_assert_eq!(bytes.len(), size);
    Ok(bytes)
}

fn field_bytes<const N: usize>(input: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = input.split_first_chunk::<N>().ok_or(INVALID_ARG)?;
    *input = rest;
    Ok(*value)
}

fn count(input: &mut &[u8]) -> Result<usize> {
    Ok(u32::from_le_bytes(field_bytes(input)?) as usize)
}

fn string_units<T: Copy + Default + Eq, const N: usize>(
    input: &mut &[u8],
    read: fn([u8; N]) -> T,
) -> Result<Vec<T>> {
    let length = count(input)?;
    if !(1..=MAX_STRING).contains(&length) || input.len() / N < length {
        return Err(INVALID_ARG);
    }
    let mut units = Vec::new();
    units.try_reserve_exact(length).map_err(|_| OUT_OF_MEMORY)?;
    for index in 0..length {
        let unit = read(field_bytes(input)?);
        if (unit == T::default()) != (index + 1 == length) {
            return Err(INVALID_ARG);
        }
        units.push(unit);
    }
    Ok(units)
}

fn decode(mut input: &[u8]) -> Result<Vec<Arc<Record>>> {
    if &field_bytes::<8>(&mut input)? != TAG {
        return Err(INVALID_ARG);
    }
    let n = count(&mut input)?;
    if !(1..=MAX_RECORDS).contains(&n) || n > input.len() / RECORD_BYTES {
        return Err(INVALID_ARG);
    }
    let mut records = Vec::new();
    records.try_reserve_exact(n).map_err(|_| OUT_OF_MEMORY)?;
    for _ in 0..n {
        let status = u32::from_le_bytes(field_bytes(&mut input)?);
        let pid = u32::from_le_bytes(field_bytes(&mut input)?);
        let timestamp = u64::from_le_bytes(field_bytes(&mut input)?);
        let parameters = count(&mut input)?;
        if parameters > MAX_PARAMS {
            return Err(INVALID_ARG);
        }
        let mut params = Vec::new();
        params
            .try_reserve_exact(parameters)
            .map_err(|_| OUT_OF_MEMORY)?;
        for _ in 0..parameters {
            params.push(match field_bytes::<1>(&mut input)?[0] {
                1 => Parameter::Ansi(string_units(&mut input, u8::from_le_bytes)?),
                2 => Parameter::Wide(string_units(&mut input, u16::from_le_bytes)?),
                3 => Parameter::Long(i32::from_le_bytes(field_bytes(&mut input)?)),
                4 => Parameter::Short(i16::from_le_bytes(field_bytes(&mut input)?)),
                5 => Parameter::Pointer(u64::from_le_bytes(field_bytes(&mut input)?)),
                6 => Parameter::None,
                _ => return Err(INVALID_ARG),
            });
        }
        records.push(Arc::new(Record {
            status,
            pid,
            timestamp,
            params,
        }));
    }
    if !input.is_empty() {
        return Err(INVALID_ARG);
    }
    Ok(records)
}

pub(in super::super) unsafe fn save(handle: *mut u8, out: *mut *mut u8, size: *mut usize) -> i32 {
    let enums = thread::defer_lock(&ENUMS);
    if out.is_null()
        || size.is_null()
        || !outputs(&[(out as usize, 8), (size as usize, 8)])
        || !enums.output(out as usize, 8, false)
        || !enums.output(size as usize, 8, false)
    {
        return INVALID_ARG;
    }
    let bytes = match enums.current(handle).and_then(|s| encode(&s.records)) {
        Err(e) => return e,
        Ok(data) => data,
    };
    let data = crate::heap::alloc(bytes.len(), false).cast::<u8>();
    if data.is_null() {
        return OUT_OF_MEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    out.write_unaligned(data);
    size.write_unaligned(bytes.len());
    OK
}

pub(in super::super) unsafe fn load(data: *const u8, size: usize, handle: *mut u8) -> i32 {
    if size > ndr::LIMIT
        || size == 0
        || !accessible(data as usize, size, false)
        || !writable_slot(handle.cast::<Token>())
        || ((handle as usize) < (data as usize).saturating_add(size)
            && (data as usize) < (handle as usize).saturating_add(size_of::<Token>()))
    {
        return INVALID_ARG;
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        return OUT_OF_MEMORY;
    }
    std::ptr::copy_nonoverlapping(data, bytes.as_mut_ptr(), size);
    bytes.set_len(size);
    match decode(&bytes) {
        Err(e) => e,
        Ok(records) => publish(handle, records),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_round_trip_is_self_contained_and_rejects_truncation() {
        let records = vec![
            Arc::new(Record {
                status: 87,
                pid: 12,
                timestamp: 99,
                params: vec![
                    Parameter::Ansi(vec![0x80, 0]),
                    Parameter::Wide(vec![0xd8ff, 0]),
                    Parameter::Long(-9),
                    Parameter::Short(-3),
                ],
            }),
            Arc::new(Record {
                status: 111,
                pid: 92,
                timestamp: u64::MAX,
                params: vec![Parameter::None, Parameter::Pointer(0x11223344aabbccdd)],
            }),
        ];
        let bytes = encode(&records).unwrap();
        drop(records);
        let loaded = decode(&bytes).unwrap();
        assert_eq!(encode(&loaded).unwrap(), bytes);
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut]).is_err());
        }
        for offset in [0, 8, 28, 32, 33, 38] {
            let mut bad = bytes.clone();
            bad[offset] = 0xff;
            assert!(decode(&bad).is_err());
        }
        let mut excess = bytes.clone();
        excess.push(0);
        assert!(decode(&excess).is_err());
    }
}
