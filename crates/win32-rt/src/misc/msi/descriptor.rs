//! Read-only Windows Installer advertised shortcut and descriptor support.
//! Adapted from Wine 12.0-rc2 dlls/msi/registry.c, dlls/msi/msi.c and
//! dlls/shell32/shelllink.c. Copyright 2002-2005 Mike McCormack for CodeWeavers,
//! 2005 Aric Stewart for CodeWeavers, 1997 Marcus Meissner, 1998 Juergen
//! Schmied. LGPL-2.1-or-later.
use super::*;
use crate::strings::read_wide_units_z;
use std::io::{Read, Seek, SeekFrom};

const GUID_CHARS: usize = 20;
const MAX_FEATURE: usize = 38;
const MAX_DESCRIPTOR: usize = GUID_CHARS * 2 + MAX_FEATURE + 1;
const ALPHABET: &[u8; 85] =
    b"!$%&'()*+,-.0123456789=?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_\x60abcdefghijklmnopqrstuvwxyz{}~";

// MSI encodes the four little-endian DWORDs independently, least significant
// base-85 digit first. Arithmetic is unsigned DWORD arithmetic as in Wine.
pub(super) fn decode_guid(text: &[u16]) -> Option<String> {
    let mut bytes = [0u8; 16];
    for (src, dst) in text
        .get(..GUID_CHARS)?
        .chunks_exact(5)
        .zip(bytes.chunks_exact_mut(4))
    {
        let mut value = 0u32;
        for &unit in src.iter().rev() {
            let ch = u8::try_from(unit).ok()?;
            let digit = ALPHABET.iter().position(|&n| n == ch)?;
            value = value.wrapping_mul(85).wrapping_add(digit as u32);
        }
        dst.copy_from_slice(&value.to_le_bytes());
    }
    Some(format!("{:?}", Guid::from_bytes(bytes).to_win_guid()))
}

/// Component identifiers in UserData Features are concatenated base-85
/// words. Use exactly the same byte and digit order as decode_guid above.
pub(super) fn encode_guid(code: &str) -> Option<String> {
    if !is_valid_guid_braced(code) {
        return None;
    }
    let mut result = String::with_capacity(GUID_CHARS);
    for bytes in guid(&code[1..37]).to_bytes().chunks_exact(4) {
        let mut n = u32::from_le_bytes(bytes.try_into().ok()?);
        for _ in 0..5 {
            result.push(ALPHABET[(n % 85) as usize] as char);
            n /= 85;
        }
    }
    Some(result)
}

#[derive(Debug)]
struct Descriptor {
    product: String,
    feature: Vec<u16>,
    component: String,
    used: u32,
}

fn parse(input: &[u16], need_feature: bool) -> Result<Descriptor, u32> {
    let product = decode_guid(input).ok_or(ERROR_INVALID_PARAMETER)?;
    let tail = &input[GUID_CHARS..];
    let split = tail
        .iter()
        .position(|&c| c == b'>' as u16 || c == b'<' as u16)
        .filter(|&n| n <= MAX_FEATURE)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let mut used = GUID_CHARS + split + 1;
    let component = if tail[split] == b'>' as u16 {
        let code = decode_guid(&input[used..]).ok_or(ERROR_INVALID_PARAMETER)?;
        used += GUID_CHARS;
        code
    } else {
        String::new()
    };
    let feature = if split == 0 && need_feature {
        // When the single feature is elided, MSI resolves it against the
        // existing product registration. An unknown product cannot supply it.
        let (feature, _) =
            registration::feature(&product, 0).map_err(|_| ERROR_INVALID_PARAMETER)?;
        if feature.encode_utf16().count() > MAX_FEATURE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        feature.encode_utf16().collect()
    } else {
        tail[..split].to_vec()
    };
    Ok(Descriptor {
        product,
        feature,
        component,
        used: used as u32,
    })
}

pub(super) fn advertised_target(input: &[u16]) -> Result<(String, String, String, u32), u32> {
    let target = parse(input, true)?;
    let feature = String::from_utf16(&target.feature).map_err(|_| ERROR_INVALID_PARAMETER)?;
    Ok((target.product, feature, target.component, target.used))
}

impl Descriptor {
    unsafe fn write_w(
        &self,
        product: LPWSTR,
        feature: LPWSTR,
        component: LPWSTR,
        used: *mut u32,
    ) -> u32 {
        write_wide_z(product, 39, &self.product);
        write_wide_z(component, 39, &self.component);
        if !feature.is_null() {
            for (i, &unit) in self.feature.iter().enumerate() {
                feature.add(i).write_unaligned(unit);
            }
            feature.add(self.feature.len()).write_unaligned(0);
        }
        if !used.is_null() {
            used.write_unaligned(self.used);
        }
        ERROR_SUCCESS
    }

    unsafe fn write_a(
        &self,
        product: LPSTR,
        feature: LPSTR,
        component: LPSTR,
        used: *mut u32,
    ) -> u32 {
        let name = String::from_utf16_lossy(&self.feature);
        if !feature.is_null() && name.len() > MAX_FEATURE {
            return ERROR_MORE_DATA;
        }
        write_ansi_z(product, 39, &self.product);
        write_ansi_z(feature, 39, &name);
        write_ansi_z(component, 39, &self.component);
        if !used.is_null() {
            used.write_unaligned(self.used);
        }
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn MsiDecomposeDescriptorW(
    input: LPCWSTR,
    product: LPWSTR,
    feature: LPWSTR,
    component: LPWSTR,
    used: *mut u32,
) -> u32 {
    let text = read_wide_units_z(input, MAX_DESCRIPTOR);
    match parse(&text, !feature.is_null()) {
        Ok(d) => d.write_w(product, feature, component, used),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiDecomposeDescriptorA(
    input: LPCSTR,
    product: LPSTR,
    feature: LPSTR,
    component: LPSTR,
    used: *mut u32,
) -> u32 {
    let text: Vec<_> = read_ansi_z(input, 2 * GUID_CHARS + MAX_FEATURE * 3 + 1)
        .encode_utf16()
        .take(MAX_DESCRIPTOR)
        .collect();
    match parse(&text, !feature.is_null()) {
        Ok(d) => d.write_a(product, feature, component, used),
        Err(e) => e,
    }
}

fn read_array<const N: usize>(reader: &mut impl Read) -> Option<[u8; N]> {
    let mut data = [0u8; N];
    reader.read_exact(&mut data).ok()?;
    Some(data)
}

fn skip(reader: &mut impl Seek, count: u32) -> Option<()> {
    reader.seek(SeekFrom::Current(i64::from(count))).ok()?;
    Some(())
}

// Locate the advertised component block by walking the Shell Link layout,
// never by scanning strings or resolving/executing the target. Size-delimited
// fields are skipped by seeking; no allocation depends on a file-supplied size.
fn shortcut_descriptor(mut reader: impl Read + Seek) -> Option<Vec<u16>> {
    const SHELL_LINK: [u8; 16] = guid("00021401-0000-0000-c000-000000000046").to_bytes();
    const HAS_DARWIN_ID: u32 = 0x1000;
    const DARWIN_ID_SIG: u32 = 0xa000_0006;
    let header = read_array::<76>(&mut reader)?;
    if header[..4] != 76u32.to_le_bytes() || header[4..20] != SHELL_LINK {
        return None;
    }
    let flags = u32::from_le_bytes(header[20..24].try_into().ok()?);
    if flags & HAS_DARWIN_ID == 0 {
        return None;
    }
    if flags & 1 != 0 {
        let size = u16::from_le_bytes(read_array(&mut reader)?);
        skip(&mut reader, u32::from(size))?;
    }
    if flags & 2 != 0 {
        let size = u32::from_le_bytes(read_array(&mut reader)?);
        if size < 0x1c {
            return None;
        }
        skip(&mut reader, size - 4)?;
    }
    let unit_size = if flags & 0x80 != 0 { 2 } else { 1 };
    for field in [4, 8, 16, 32, 64] {
        if flags & field != 0 {
            let count = u16::from_le_bytes(read_array(&mut reader)?);
            skip(&mut reader, u32::from(count) * unit_size)?;
        }
    }
    loop {
        let size = u32::from_le_bytes(read_array(&mut reader)?);
        // Includes the terminal block. A non-terminal block must have a
        // size and signature, so every iteration advances by at least 8 bytes.
        if size < 8 {
            return None;
        }
        let signature = u32::from_le_bytes(read_array(&mut reader)?);
        if signature != DARWIN_ID_SIG {
            skip(&mut reader, size - 8)?;
            continue;
        }
        if size != 8 + 260 + 520 {
            return None;
        }
        let ansi = read_array::<260>(&mut reader)?;
        let wide = read_array::<520>(&mut reader)?;
        let mut units = Vec::new();
        for word in wide.chunks_exact(2) {
            let unit = u16::from_le_bytes([word[0], word[1]]);
            if unit == 0 {
                if units.is_empty() {
                    let end = ansi.iter().position(|&x| x == 0)?;
                    units.extend(std::str::from_utf8(&ansi[..end]).ok()?.encode_utf16());
                }
                return Some(units);
            }
            units.push(unit);
        }
        return None;
    }
}

fn read_shortcut(path: &str, need_feature: bool) -> Result<Descriptor, u32> {
    if path.is_empty() {
        return Err(ERROR_FUNCTION_FAILED);
    }
    let file = storage::Location::open(path, false)
        .and_then(|location| location.read_file())
        .ok_or(ERROR_FUNCTION_FAILED)?;
    let text = shortcut_descriptor(file).ok_or(ERROR_FUNCTION_FAILED)?;
    parse(&text, need_feature)
}

pub unsafe extern "win64" fn MsiGetShortcutTargetW(
    path: LPCWSTR,
    product: LPWSTR,
    feature: LPWSTR,
    component: LPWSTR,
) -> u32 {
    match read_shortcut(&read_wide_z(path, 32768), !feature.is_null()) {
        Ok(d) => d.write_w(product, feature, component, std::ptr::null_mut()),
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn MsiGetShortcutTargetA(
    path: LPCSTR,
    product: LPSTR,
    feature: LPSTR,
    component: LPSTR,
) -> u32 {
    match read_shortcut(&read_ansi_z(path, 32768), !feature.is_null()) {
        Ok(d) => d.write_a(product, feature, component, std::ptr::null_mut()),
        Err(e) => e,
    }
}

#[cfg(test)]
pub(super) use self::tests::advertised_shortcut_fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::ptr::{null, null_mut};

    const PRODUCT: &str = "{AF108F34-7E61-439D-A70D-367C9C73D50D}";
    const COMPONENT: &str = "{B91A458E-E80C-4661-B71E-88395125AA80}";
    const DESCRIPTOR: &str = "ViX=a=c2g96NBwOqUwM'Core>{vlQdpRj]=khdQ6uv{EQ";

    #[test]
    fn msi_descriptor_failed_decode_leaves_guest_buffers_unchanged() {
        unsafe {
            let mut used = 0xcafef00d;
            let mut out = [0xcd; 39];
            for text in [
                "",
                "not-a-descriptor",
                "ViX=a=c2g96NBwOqUwM'Core>short",
                "ViX=a=c2g96NBwOqUwM'Core",
                "ViX=a=c2g96NBwOqUwM'<",
                "ViX=a=c2g96NBwOqUwM'123456789012345678901234567890123456789<",
                "/iX=a=c2g96NBwOqUwM'Core<",
            ] {
                let text = format!("{text}\0");
                assert_eq!(
                    MsiDecomposeDescriptorA(
                        text.as_ptr(),
                        null_mut(),
                        out.as_mut_ptr(),
                        null_mut(),
                        &mut used
                    ),
                    ERROR_INVALID_PARAMETER,
                    "{text:?}"
                );
                assert_eq!(out, [0xcd; 39]);
                assert_eq!(used, 0xcafef00d);
            }
            assert_eq!(
                MsiDecomposeDescriptorW(null(), null_mut(), null_mut(), null_mut(), &mut used),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn msi_descriptor_counts_consumed_units_and_preserves_unaligned_outputs() {
        unsafe {
            let mut output = [0xccu8; 240];
            let product = output.as_mut_ptr().add(1).cast::<u16>();
            let feature = output.as_mut_ptr().add(79).cast::<u16>();
            let component = output.as_mut_ptr().add(157).cast::<u16>();
            let used = output.as_mut_ptr().add(235).cast::<u32>();
            let wide = to_wide_z(&format!("{DESCRIPTOR} trailing command"));
            let mut input = vec![0xcc; wide.len() * 2 + 1];
            std::ptr::copy_nonoverlapping(
                wide.as_ptr().cast::<u8>(),
                input.as_mut_ptr().add(1),
                wide.len() * 2,
            );
            assert_eq!(
                MsiDecomposeDescriptorW(
                    input.as_ptr().add(1).cast(),
                    product,
                    feature,
                    component,
                    used
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(product, 39), PRODUCT);
            assert_eq!(read_wide_z(component, 39), COMPONENT);
            assert_eq!(read_wide_z(feature, 39), "Core");
            assert_eq!(used.read_unaligned(), DESCRIPTOR.len() as u32);
            assert_eq!((output[0], output[239]), (0xcc, 0xcc));
            let mut name = [0xccu8; 39];
            let mut code = [0xccu8; 39];
            let short = "ViX=a=c2g96NBwOqUwM'Été< trailing\0";
            assert_eq!(
                MsiDecomposeDescriptorA(
                    short.as_ptr(),
                    null_mut(),
                    name.as_mut_ptr(),
                    code.as_mut_ptr(),
                    used
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(name.as_ptr(), 39), "Été");
            assert_eq!(code[0], 0);
            assert_eq!(used.read_unaligned(), 24);
        }
    }

    pub(in crate::misc::msi) fn advertised_shortcut_fixture() -> (Vec<u8>, [&'static str; 3]) {
        (link_fixture(), [PRODUCT, "Core", COMPONENT])
    }

    fn link_fixture() -> Vec<u8> {
        let mut data = vec![0u8; 76];
        data[..4].copy_from_slice(&76u32.to_le_bytes());
        data[4..20].copy_from_slice(&guid("00021401-0000-0000-c000-000000000046").to_bytes());
        data[20..24].copy_from_slice(&0x1087u32.to_le_bytes());
        data.extend(2u16.to_le_bytes()); // IDListSize with a terminal ITEMID
        data.extend([0, 0]);
        data.extend(28u32.to_le_bytes()); // minimal LinkInfo
        data.extend([0; 24]);
        data.extend(1u16.to_le_bytes()); // Unicode NameString
        data.extend([b'x', 0]);
        data.extend(8u32.to_le_bytes());
        data.extend(0xa000_0042u32.to_le_bytes()); // unrelated extra data
        data.extend(788u32.to_le_bytes());
        data.extend(0xa000_0006u32.to_le_bytes());
        data.extend([0; 260]);
        let wide = data.len();
        data.extend(DESCRIPTOR.encode_utf16().flat_map(u16::to_le_bytes));
        data.resize(wide + 520, 0);
        data.extend([0; 4]);
        data
    }

    #[test]
    fn advertised_link_reads_only_a_well_formed_darwin_block() {
        let mut data = link_fixture();
        assert_eq!(
            shortcut_descriptor(Cursor::new(&data)).unwrap(),
            DESCRIPTOR.encode_utf16().collect::<Vec<_>>()
        );
        for length in [0, 75, 79, 84, 115, 122, data.len() - 5] {
            assert!(shortcut_descriptor(Cursor::new(&data[..length])).is_none());
        }
        let dir = std::env::temp_dir().join(format!("pf-msi-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"M:\MsiLinkTest", &dir);
        let file = dir.join("advertised.lnk");
        std::fs::write(&file, &data).unwrap();
        unsafe {
            let mut result = [0u8; 39];
            let name = b"M:\\MsiLinkTest\\advertised.lnk\0";
            assert_eq!(
                MsiGetShortcutTargetA(name.as_ptr(), result.as_mut_ptr(), null_mut(), null_mut()),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(result.as_ptr(), 39), PRODUCT);
            let mut component = [0u16; 39];
            let name = to_wide_z(r"M:\MsiLinkTest\advertised.lnk");
            assert_eq!(
                MsiGetShortcutTargetW(
                    name.as_ptr(),
                    null_mut(),
                    null_mut(),
                    component.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(component.as_ptr(), 39), COMPONENT);
            data[20..24].copy_from_slice(&0x87u32.to_le_bytes());
            std::fs::write(&file, &data).unwrap();
            assert_eq!(
                MsiGetShortcutTargetW(
                    name.as_ptr(),
                    null_mut(),
                    null_mut(),
                    component.as_mut_ptr()
                ),
                ERROR_FUNCTION_FAILED
            );
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
