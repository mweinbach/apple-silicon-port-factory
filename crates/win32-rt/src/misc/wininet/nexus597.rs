//! WinINet 14393.479 AMD64, 144660/1446b0 -> GetDAInfoFromPPNexus
//! (179f5c). The bodyless secure GET at 17a28d permits a fresh cache hit.
//! Only process-local public discovery metadata, never a transport request.
use crate::{
    advapi32::machine_value_transaction,
    kernel32::guest::OutputBatch,
    misc::winhttp,
    types::{err, BOOL, FALSE},
};
use std::ptr::null_mut;

const URL: &str = "https://nexus.passport.com/rdr/pprdr.asp";
const KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Internet Settings\Passport";
const BAD: u32 = err::ERROR_INVALID_DATA;

struct Field {
    name: &'static str,
    data: Vec<u8>,
}

fn parse(header: &str) -> Result<Vec<Field>, u32> {
    // Keep the original order: a short result stops the scan immediately
    // after the corresponding registry write (17a694, 17ac8a).
    let mut fields = Vec::new();
    if header.len() > 4096 || !header.is_ascii() {
        return Err(BAD);
    }
    for part in header.split(',') {
        let (tag, value) = part.trim_start_matches(' ').split_once('=').ok_or(BAD)?;
        let value = value.trim_start_matches(' ');
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(BAD);
        }
        let (name, prefix) = if tag.eq_ignore_ascii_case("DALogin") {
            if value.contains("://")
                || value.contains('@')
                || !super::zones::is_https(&format!("https://{value}"))?
            {
                return Err(BAD);
            }
            ("LoginServerUrl", "https://")
        } else if tag.eq_ignore_ascii_case("DARealm") {
            ("LoginServerRealm", "")
        } else if tag.eq_ignore_ascii_case("DAReg") {
            if value.contains('@') || !super::zones::is_https(value)? {
                return Err(BAD);
            }
            ("RegistrationUrl", "")
        } else {
            return Err(err::ERROR_NOT_SUPPORTED);
        };
        if prefix.len() + value.len() > 1024 || fields.iter().any(|f: &Field| f.name == name) {
            return Err(BAD);
        }
        let data = prefix
            .encode_utf16()
            .chain(value.encode_utf16())
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        fields.push(Field { name, data });
    }
    if !fields.iter().any(|f| f.name == "LoginServerUrl") {
        return Err(BAD);
    }
    Ok(fields)
}

type Write = (OutputBatch<1>, Vec<u8>);

unsafe fn publish<const N: usize>(writes: [Write; N]) -> Result<(), u32> {
    let (pins, bytes): (Vec<_>, Vec<_>) = writes.into_iter().unzip();
    let batch = OutputBatch::<N>::join(pins.try_into().map_err(|_| BAD)?).ok_or(BAD)?;
    batch
        .publish(std::array::from_fn(|i| bytes[i].as_slice()))
        .then_some(())
        .ok_or(BAD)
}

unsafe fn lookup(reg: *mut u16, nr: *mut u32, realm: *mut u16, nc: *mut u32) -> Result<BOOL, u32> {
    let (value, lease, header) =
        winhttp::fresh_header(super::cached_response(URL)?, "PassportURLs")?;
    let fields = parse(&value)?;
    if (!reg.is_null() && !fields.iter().any(|f| f.name == "RegistrationUrl"))
        || (!realm.is_null() && !fields.iter().any(|f| f.name == "LoginServerRealm"))
    {
        return Err(BAD);
    }
    let mut entries = vec![(KEY, "NexusHost", None), (KEY, "NexusObj", None)];
    let mut writes = Vec::with_capacity(4);
    let mut success = true;
    for field in &fields {
        entries.push((KEY, field.name, Some((1, field.data.as_slice()))));
        let (dst, count) = match field.name {
            "RegistrationUrl" => (reg, nr),
            "LoginServerRealm" => (realm, nc),
            _ => continue,
        };
        if dst.is_null() {
            continue;
        }
        let pin = OutputBatch::capture([(count as usize, 4)]).ok_or(BAD)?;
        let capacity = pin.read_count(0).ok_or(BAD)?;
        let required = (field.data.len() / 2) as u32;
        writes.push((pin, required.to_le_bytes().to_vec()));
        if capacity < required {
            success = false;
            break;
        }
        let buf = OutputBatch::capture([(dst as usize, field.data.len())]).ok_or(BAD)?;
        writes.push((buf, field.data.clone()));
    }
    machine_value_transaction(&entries, |prior| {
        if prior[0].is_some() || prior[1].is_some() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        lease.commit(Some(&header), || {
            match writes.len() {
                0 => (),
                1 => publish::<1>(writes.try_into().map_err(|_| BAD)?)?,
                2 => publish::<2>(writes.try_into().map_err(|_| BAD)?)?,
                3 => publish::<3>(writes.try_into().map_err(|_| BAD)?)?,
                4 => publish::<4>(writes.try_into().map_err(|_| BAD)?)?,
                _ => return Err(BAD),
            }
            Ok(success as BOOL)
        })
    })
}

pub unsafe extern "win64" fn ForceNexusLookupExW(
    _flags: u32,
    reg: *mut u16,
    nr: *mut u32,
    realm: *mut u16,
    nc: *mut u32,
) -> BOOL {
    let saved = crate::teb::last_error();
    let result = lookup(reg, nr, realm, nc);
    crate::teb::set_last_error(saved);
    result.unwrap_or(FALSE)
}

pub unsafe extern "win64" fn ForceNexusLookup() {
    ForceNexusLookupExW(0, null_mut(), null_mut(), null_mut(), null_mut());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_requires_unique_complete_supported_fields() {
        for malformed in [
            "DAReg=x",
            "DALogin=x,dalogin=y",
            "DALogin=,DARealm=x",
            "DALogin=one,DAReg",
            "DALogin=a,More=b",
            "DALogin=http://x",
            "DALogin=?x",
            "DALogin=:443/x",
            "DALogin=\\x",
            "DALogin=x,DAReg=https://",
            "DALogin=x,DAReg=http://a.invalid",
            "DALogin=a\0b",
        ] {
            assert!(parse(malformed).is_err());
        }
        let fields = parse("dalogin= a.example.invalid, DaRealm=x").unwrap();
        assert_eq!(fields[1].data, [b'x', 0, 0, 0]);
        assert_eq!(fields[0].name, "LoginServerUrl");
    }
}
