//! Read-only Windows REGF binary hive parser for `.pow` power scheme files.
//!
//! Windows `powercfg /export` serializes `HKLM\SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\<GUID>`
//! as a standard Windows Registry File (`regf`) hive. This parser validates the
//! base block, XOR-32 checksum, `hbin` containers, and `nk`/`lf`/`lh`/`li`/`ri`/`vk`
//! cells strictly within memory bounds without touching host OS configuration.

use crate::misc::powrprof::scheme::{parse_guid_bare, Id};
use crate::types::err;

const BASE_BLOCK_SIZE: usize = 4096;
const MAX_HIVE_BYTES: usize = 1024 * 1024; // 1 MiB cap for guest .pow imports
const MAX_SUBKEYS: usize = 256;
const MAX_VALUES: usize = 256;
const MAX_STRING_BYTES: usize = 65_536;
const MAX_RI_DEPTH: usize = 2;

const ERROR_BADDB: u32 = 1009;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

const KEY_COMP_NAME: u16 = 0x0020;
const VALUE_COMP_NAME: u16 = 0x0001;
const INLINE_DATA_FLAG: u32 = 0x8000_0000;
const BIG_DATA_THRESHOLD: usize = 16_344;

/// Decoded contents of a single Windows `.pow` scheme hive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedPowScheme {
    /// NUL-terminated UTF-16LE bytes for `FriendlyName`, if present.
    pub(super) friendly_name: Option<Vec<u8>>,
    /// NUL-terminated UTF-16LE bytes for `Description`, if present.
    pub(super) description: Option<Vec<u8>>,
    /// `(subgroup_guid, setting_guid, ac_index, dc_index)` records.
    pub(super) settings: Vec<(Id, Id, Option<u32>, Option<u32>)>,
}

fn le_u16(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(off..off + 2)?.try_into().ok()?))
}

fn le_u32(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?))
}

fn le_i32(bytes: &[u8], off: usize) -> Option<i32> {
    Some(i32::from_le_bytes(bytes.get(off..off + 4)?.try_into().ok()?))
}

pub(super) fn regf_checksum(block: &[u8; 512]) -> u32 {
    let mut sum = 0u32;
    for chunk in block[..508].chunks_exact(4) {
        sum ^= u32::from_le_bytes(chunk.try_into().unwrap());
    }
    match sum {
        0xffff_ffff => 0xffff_fffe,
        0 => 1,
        v => v,
    }
}

fn valid_regf_base_block(block: &[u8; 512]) -> bool {
    u32::from_le_bytes(block[508..512].try_into().unwrap()) == regf_checksum(block)
}

fn cell(bins: &[u8], rel_offset: u32) -> Result<&[u8], u32> {
    if rel_offset == u32::MAX || (rel_offset & 7) != 0 {
        return Err(ERROR_BADDB);
    }
    let off = rel_offset as usize;
    let raw_size = le_i32(bins, off).ok_or(ERROR_BADDB)?;
    // Allocated cells carry a negative 32-bit length; positive/zero means free.
    if raw_size >= 0 {
        return Err(ERROR_BADDB);
    }
    let total = raw_size.unsigned_abs() as usize;
    if total < 8 {
        return Err(ERROR_BADDB);
    }
    let end = off.checked_add(total).ok_or(ERROR_BADDB)?;
    bins.get(off + 4..end).ok_or(ERROR_BADDB)
}

fn decode_name(raw: &[u8], compressed: bool) -> Result<String, u32> {
    if compressed {
        // Windows REGF compressed names use ASCII / Windows-1252 single bytes.
        Ok(raw.iter().map(|&b| b as char).collect())
    } else {
        if raw.len() % 2 != 0 {
            return Err(ERROR_BADDB);
        }
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).map_err(|_| ERROR_BADDB)
    }
}

struct NkKey<'a> {
    name: String,
    subkey_count: u32,
    subkey_list_off: u32,
    value_count: u32,
    value_list_off: u32,
    _marker: std::marker::PhantomData<&'a [u8]>,
}

fn parse_nk(bins: &[u8], offset: u32) -> Result<NkKey<'_>, u32> {
    let data = cell(bins, offset)?;
    if data.len() < 76 || &data[0..2] != b"nk" {
        return Err(ERROR_BADDB);
    }
    let flags = le_u16(data, 2).ok_or(ERROR_BADDB)?;
    let subkey_count = le_u32(data, 20).ok_or(ERROR_BADDB)?;
    let subkey_list_off = le_u32(data, 28).ok_or(ERROR_BADDB)?;
    let value_count = le_u32(data, 36).ok_or(ERROR_BADDB)?;
    let value_list_off = le_u32(data, 40).ok_or(ERROR_BADDB)?;
    let name_len = le_u16(data, 72).ok_or(ERROR_BADDB)? as usize;
    let name_end = 76usize.checked_add(name_len).ok_or(ERROR_BADDB)?;
    let name_bytes = data.get(76..name_end).ok_or(ERROR_BADDB)?;
    let name = decode_name(name_bytes, (flags & KEY_COMP_NAME) != 0)?;
    Ok(NkKey {
        name,
        subkey_count,
        subkey_list_off,
        value_count,
        value_list_off,
        _marker: std::marker::PhantomData,
    })
}

fn collect_subkeys(
    bins: &[u8],
    list_off: u32,
    depth: usize,
    out: &mut Vec<u32>,
) -> Result<(), u32> {
    if depth > MAX_RI_DEPTH {
        return Err(ERROR_BADDB);
    }
    let data = cell(bins, list_off)?;
    if data.len() < 4 {
        return Err(ERROR_BADDB);
    }
    let sig = &data[0..2];
    let count = le_u16(data, 2).ok_or(ERROR_BADDB)? as usize;
    match sig {
        b"lf" | b"lh" => {
            if out.len().saturating_add(count) > MAX_SUBKEYS {
                return Err(ERROR_BADDB);
            }
            for i in 0..count {
                let off = 4 + i * 8;
                let nk_off = le_u32(data, off).ok_or(ERROR_BADDB)?;
                // Verify the 4-byte hash/hint field is also within cell bounds.
                le_u32(data, off + 4).ok_or(ERROR_BADDB)?;
                out.push(nk_off);
            }
            Ok(())
        }
        b"li" => {
            if out.len().saturating_add(count) > MAX_SUBKEYS {
                return Err(ERROR_BADDB);
            }
            for i in 0..count {
                let nk_off = le_u32(data, 4 + i * 4).ok_or(ERROR_BADDB)?;
                out.push(nk_off);
            }
            Ok(())
        }
        b"ri" => {
            for i in 0..count {
                let sub_off = le_u32(data, 4 + i * 4).ok_or(ERROR_BADDB)?;
                collect_subkeys(bins, sub_off, depth + 1, out)?;
            }
            Ok(())
        }
        _ => Err(ERROR_BADDB),
    }
}

fn subkey_offsets(bins: &[u8], key: &NkKey<'_>) -> Result<Vec<u32>, u32> {
    if key.subkey_count == 0 {
        return Ok(Vec::new());
    }
    if key.subkey_count as usize > MAX_SUBKEYS || key.subkey_list_off == u32::MAX {
        return Err(ERROR_BADDB);
    }
    let mut out = Vec::new();
    collect_subkeys(bins, key.subkey_list_off, 0, &mut out)?;
    if out.len() != key.subkey_count as usize {
        return Err(ERROR_BADDB);
    }
    Ok(out)
}

struct VkValue<'a> {
    name: String,
    data_type: u32,
    data: &'a [u8],
}

fn parse_values<'a>(bins: &'a [u8], key: &NkKey<'_>) -> Result<Vec<VkValue<'a>>, u32> {
    if key.value_count == 0 {
        return Ok(Vec::new());
    }
    let count = key.value_count as usize;
    if count > MAX_VALUES || key.value_list_off == u32::MAX {
        return Err(ERROR_BADDB);
    }
    let list = cell(bins, key.value_list_off)?;
    let need = count.checked_mul(4).ok_or(ERROR_BADDB)?;
    if list.len() < need {
        return Err(ERROR_BADDB);
    }
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        let vk_off = le_u32(list, i * 4).ok_or(ERROR_BADDB)?;
        let vk = cell(bins, vk_off)?;
        if vk.len() < 20 || &vk[0..2] != b"vk" {
            return Err(ERROR_BADDB);
        }
        let name_len = le_u16(vk, 2).ok_or(ERROR_BADDB)? as usize;
        let data_len_raw = le_u32(vk, 4).ok_or(ERROR_BADDB)?;
        let data_off = le_u32(vk, 8).ok_or(ERROR_BADDB)?;
        let data_type = le_u32(vk, 12).ok_or(ERROR_BADDB)?;
        let flags = le_u16(vk, 16).ok_or(ERROR_BADDB)?;
        let name_end = 20usize.checked_add(name_len).ok_or(ERROR_BADDB)?;
        let name_bytes = vk.get(20..name_end).ok_or(ERROR_BADDB)?;
        let name = decode_name(name_bytes, (flags & VALUE_COMP_NAME) != 0)?;

        let inline = (data_len_raw & INLINE_DATA_FLAG) != 0;
        let data_len = (data_len_raw & !INLINE_DATA_FLAG) as usize;
        let payload = if data_len == 0 {
            &[][..]
        } else if inline {
            if data_len > 4 {
                return Err(ERROR_BADDB);
            }
            &vk[8..8 + data_len]
        } else {
            let data_cell = cell(bins, data_off)?;
            if data_len > BIG_DATA_THRESHOLD && data_cell.get(0..2) == Some(b"db") {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            data_cell.get(..data_len).ok_or(ERROR_BADDB)?
        };
        values.push(VkValue {
            name,
            data_type,
            data: payload,
        });
    }
    Ok(values)
}

fn decode_reg_sz_bytes(ty: u32, raw: &[u8]) -> Result<Vec<u8>, u32> {
    if !matches!(ty, REG_SZ | REG_EXPAND_SZ)
        || raw.len() % 2 != 0
        || raw.len() > MAX_STRING_BYTES
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(nul) = units.iter().position(|&u| u == 0) {
        units.truncate(nul);
    }
    units.push(0);
    let mut out = Vec::with_capacity(units.len() * 2);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    Ok(out)
}

fn decode_reg_dword(ty: u32, raw: &[u8]) -> Result<u32, u32> {
    if ty != REG_DWORD || raw.len() != 4 {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(u32::from_le_bytes(raw.try_into().unwrap()))
}

/// Parse a Windows `.pow` REGF binary hive into a structured guest power scheme.
pub(super) fn parse_pow_hive(bytes: &[u8]) -> Result<ParsedPowScheme, u32> {
    if bytes.len() < BASE_BLOCK_SIZE + 32 || bytes.len() > MAX_HIVE_BYTES {
        return Err(err::ERROR_INVALID_DATA);
    }
    if &bytes[0..4] != b"regf" {
        return Err(err::ERROR_INVALID_DATA);
    }
    let base512: &[u8; 512] = bytes[0..512].try_into().unwrap();
    if !valid_regf_base_block(base512) {
        return Err(ERROR_BADDB);
    }
    let primary_seq = le_u32(bytes, 4).ok_or(ERROR_BADDB)?;
    let secondary_seq = le_u32(bytes, 8).ok_or(ERROR_BADDB)?;
    let major = le_u32(bytes, 20).ok_or(ERROR_BADDB)?;
    let minor = le_u32(bytes, 24).ok_or(ERROR_BADDB)?;
    let file_type = le_u32(bytes, 28).ok_or(ERROR_BADDB)?;
    let file_format = le_u32(bytes, 32).ok_or(ERROR_BADDB)?;
    let root_off = le_u32(bytes, 36).ok_or(ERROR_BADDB)?;
    let bins_size = le_u32(bytes, 40).ok_or(ERROR_BADDB)? as usize;

    if primary_seq != secondary_seq
        || major != 1
        || !(3..=6).contains(&minor)
        || file_type != 0
        || file_format != 1
        || bins_size == 0
        || (bins_size % 4096) != 0
    {
        return Err(ERROR_BADDB);
    }
    let bins_end = BASE_BLOCK_SIZE.checked_add(bins_size).ok_or(ERROR_BADDB)?;
    let bins = bytes.get(BASE_BLOCK_SIZE..bins_end).ok_or(ERROR_BADDB)?;

    // Validate every contiguous `hbin` header in the hive bins region.
    let mut cursor = 0usize;
    while cursor < bins.len() {
        if bins.get(cursor..cursor + 4) != Some(b"hbin") {
            return Err(ERROR_BADDB);
        }
        let hbin_off = le_u32(bins, cursor + 4).ok_or(ERROR_BADDB)? as usize;
        let hbin_size = le_u32(bins, cursor + 8).ok_or(ERROR_BADDB)? as usize;
        if hbin_off != cursor || hbin_size < 4096 || (hbin_size % 4096) != 0 {
            return Err(ERROR_BADDB);
        }
        cursor = cursor.checked_add(hbin_size).ok_or(ERROR_BADDB)?;
        if cursor > bins.len() {
            return Err(ERROR_BADDB);
        }
    }

    let root = parse_nk(bins, root_off)?;
    let mut friendly_name = None;
    let mut description = None;
    for val in parse_values(bins, &root)? {
        if val.name.eq_ignore_ascii_case("FriendlyName") {
            friendly_name = Some(decode_reg_sz_bytes(val.data_type, val.data)?);
        } else if val.name.eq_ignore_ascii_case("Description") {
            description = Some(decode_reg_sz_bytes(val.data_type, val.data)?);
        }
    }

    let mut settings = Vec::new();
    let mut saw_guid_subgroup = false;
    for sub_off in subkey_offsets(bins, &root)? {
        let sub_nk = parse_nk(bins, sub_off)?;
        let Some(subgroup_id) = parse_guid_bare(&sub_nk.name) else {
            continue;
        };
        saw_guid_subgroup = true;
        for set_off in subkey_offsets(bins, &sub_nk)? {
            let set_nk = parse_nk(bins, set_off)?;
            let Some(setting_id) = parse_guid_bare(&set_nk.name) else {
                continue;
            };
            let mut ac = None;
            let mut dc = None;
            for val in parse_values(bins, &set_nk)? {
                if val.name.eq_ignore_ascii_case("ACSettingIndex") {
                    ac = Some(decode_reg_dword(val.data_type, val.data)?);
                } else if val.name.eq_ignore_ascii_case("DCSettingIndex") {
                    dc = Some(decode_reg_dword(val.data_type, val.data)?);
                }
            }
            if ac.is_some() || dc.is_some() {
                settings.push((subgroup_id, setting_id, ac, dc));
            }
        }
    }

    if friendly_name.is_none() && description.is_none() && !saw_guid_subgroup {
        return Err(err::ERROR_INVALID_DATA);
    }

    Ok(ParsedPowScheme {
        friendly_name,
        description,
        settings,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    struct HiveWriter {
        bin: Vec<u8>,
    }

    impl HiveWriter {
        fn new() -> Self {
            let mut bin = Vec::with_capacity(4096);
            bin.extend_from_slice(b"hbin");
            bin.extend_from_slice(&0u32.to_le_bytes()); // file offset
            bin.extend_from_slice(&4096u32.to_le_bytes()); // size (patched later)
            bin.extend_from_slice(&[0u8; 20]); // reserved/timestamp/spare
            Self { bin }
        }

        fn alloc_cell(&mut self, payload: &[u8]) -> u32 {
            let off = self.bin.len() as u32;
            let raw_total = 4 + payload.len();
            let aligned = (raw_total + 7) & !7;
            let size_i32 = -(aligned as i32);
            self.bin.extend_from_slice(&size_i32.to_le_bytes());
            self.bin.extend_from_slice(payload);
            self.bin.resize(self.bin.len() + (aligned - raw_total), 0);
            off
        }

        fn add_vk_sz(&mut self, name: &str, text: &str) -> u32 {
            let mut utf16 = Vec::new();
            for u in text.encode_utf16().chain([0]) {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            let data_off = self.alloc_cell(&utf16);
            let mut vk = vec![0u8; 20 + name.len()];
            vk[0..2].copy_from_slice(b"vk");
            vk[2..4].copy_from_slice(&(name.len() as u16).to_le_bytes());
            vk[4..8].copy_from_slice(&(utf16.len() as u32).to_le_bytes());
            vk[8..12].copy_from_slice(&data_off.to_le_bytes());
            vk[12..16].copy_from_slice(&REG_SZ.to_le_bytes());
            vk[16..18].copy_from_slice(&VALUE_COMP_NAME.to_le_bytes());
            vk[20..].copy_from_slice(name.as_bytes());
            self.alloc_cell(&vk)
        }

        fn add_vk_dword(&mut self, name: &str, value: u32) -> u32 {
            let mut vk = vec![0u8; 20 + name.len()];
            vk[0..2].copy_from_slice(b"vk");
            vk[2..4].copy_from_slice(&(name.len() as u16).to_le_bytes());
            vk[4..8].copy_from_slice(&(INLINE_DATA_FLAG | 4).to_le_bytes());
            vk[8..12].copy_from_slice(&value.to_le_bytes());
            vk[12..16].copy_from_slice(&REG_DWORD.to_le_bytes());
            vk[16..18].copy_from_slice(&VALUE_COMP_NAME.to_le_bytes());
            vk[20..].copy_from_slice(name.as_bytes());
            self.alloc_cell(&vk)
        }

        fn add_value_list(&mut self, vks: &[u32]) -> u32 {
            if vks.is_empty() {
                return u32::MAX;
            }
            let mut buf = Vec::with_capacity(vks.len() * 4);
            for &vk in vks {
                buf.extend_from_slice(&vk.to_le_bytes());
            }
            self.alloc_cell(&buf)
        }

        fn add_lf(&mut self, nks: &[u32]) -> u32 {
            if nks.is_empty() {
                return u32::MAX;
            }
            let mut buf = Vec::with_capacity(4 + nks.len() * 8);
            buf.extend_from_slice(b"lf");
            buf.extend_from_slice(&(nks.len() as u16).to_le_bytes());
            for &nk in nks {
                buf.extend_from_slice(&nk.to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
            self.alloc_cell(&buf)
        }

        fn add_nk(&mut self, name: &str, subkeys: &[u32], values: &[u32]) -> u32 {
            let sub_list = self.add_lf(subkeys);
            let val_list = self.add_value_list(values);
            let mut nk = vec![0u8; 76 + name.len()];
            nk[0..2].copy_from_slice(b"nk");
            nk[2..4].copy_from_slice(&KEY_COMP_NAME.to_le_bytes());
            nk[20..24].copy_from_slice(&(subkeys.len() as u32).to_le_bytes());
            nk[28..32].copy_from_slice(&sub_list.to_le_bytes());
            nk[36..40].copy_from_slice(&(values.len() as u32).to_le_bytes());
            nk[40..44].copy_from_slice(&val_list.to_le_bytes());
            nk[72..74].copy_from_slice(&(name.len() as u16).to_le_bytes());
            nk[76..].copy_from_slice(name.as_bytes());
            self.alloc_cell(&nk)
        }

        fn finish(mut self, root_off: u32) -> Vec<u8> {
            let aligned_bin = (self.bin.len() + 4095) & !4095;
            let rem = aligned_bin - self.bin.len();
            if rem >= 4 {
                self.bin.extend_from_slice(&(rem as i32).to_le_bytes());
            }
            self.bin.resize(aligned_bin, 0);
            self.bin[8..12].copy_from_slice(&(aligned_bin as u32).to_le_bytes());

            let mut header = vec![0u8; BASE_BLOCK_SIZE];
            header[0..4].copy_from_slice(b"regf");
            header[4..8].copy_from_slice(&1u32.to_le_bytes()); // primary seq
            header[8..12].copy_from_slice(&1u32.to_le_bytes()); // secondary seq
            header[20..24].copy_from_slice(&1u32.to_le_bytes()); // major
            header[24..28].copy_from_slice(&5u32.to_le_bytes()); // minor
            header[28..32].copy_from_slice(&0u32.to_le_bytes()); // file_type
            header[32..36].copy_from_slice(&1u32.to_le_bytes()); // file_format
            header[36..40].copy_from_slice(&root_off.to_le_bytes());
            header[40..44].copy_from_slice(&(aligned_bin as u32).to_le_bytes());
            let mut b512 = [0u8; 512];
            b512.copy_from_slice(&header[0..512]);
            let csum = regf_checksum(&b512);
            header[508..512].copy_from_slice(&csum.to_le_bytes());

            header.extend_from_slice(&self.bin);
            header
        }
    }

    pub(in super::super) fn build_pow(
        root_name: &str,
        friendly_name: Option<&str>,
        description: Option<&str>,
        entries: &[(&str, &str, Option<u32>, Option<u32>)],
    ) -> Vec<u8> {
        let mut w = HiveWriter::new();
        let mut root_vals = Vec::new();
        if let Some(name) = friendly_name {
            root_vals.push(w.add_vk_sz("FriendlyName", name));
        }
        if let Some(desc) = description {
            root_vals.push(w.add_vk_sz("Description", desc));
        }
        let mut by_sub: std::collections::BTreeMap<&str, Vec<u32>> =
            std::collections::BTreeMap::new();
        for &(sub, setting, ac, dc) in entries {
            let mut vals = Vec::new();
            if let Some(v) = ac {
                vals.push(w.add_vk_dword("ACSettingIndex", v));
            }
            if let Some(v) = dc {
                vals.push(w.add_vk_dword("DCSettingIndex", v));
            }
            let set_nk = w.add_nk(setting, &[], &vals);
            by_sub.entry(sub).or_default().push(set_nk);
        }
        let mut sub_nks = Vec::new();
        for (sub, set_nks) in by_sub {
            sub_nks.push(w.add_nk(sub, &set_nks, &[]));
        }
        let root_off = w.add_nk(root_name, &sub_nks, &root_vals);
        w.finish(root_off)
    }
    #[test]
    fn parses_valid_pow_hive_and_rejects_corruption() {
        let sleep_sub = "238c9fa8-0aad-41ed-83f4-97be242c8f20";
        let sleep_set = "29f6c1db-86da-48c5-9fdb-f2b67b1f44da";
        let bytes = build_pow(
            "381b4222-f694-41f0-9685-ff5bb260df2e",
            Some("Imported Plan"),
            Some("Guest description"),
            &[(sleep_sub, sleep_set, Some(600), Some(180))],
        );
        let parsed = parse_pow_hive(&bytes).expect("valid synthetic .pow hive");
        let expected_name: Vec<u8> = "Imported Plan\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let expected_desc: Vec<u8> = "Guest description\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(parsed.friendly_name.as_deref(), Some(expected_name.as_slice()));
        assert_eq!(parsed.description.as_deref(), Some(expected_desc.as_slice()));
        assert_eq!(
            parsed.settings,
            vec![(
                parse_guid_bare(sleep_sub).unwrap(),
                parse_guid_bare(sleep_set).unwrap(),
                Some(600),
                Some(180),
            )]
        );

        // Bad magic -> ERROR_INVALID_DATA.
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(parse_pow_hive(&bad_magic), Err(err::ERROR_INVALID_DATA));

        // Bad checksum -> ERROR_BADDB.
        let mut bad_csum = bytes.clone();
        bad_csum[508] ^= 0xff;
        assert_eq!(parse_pow_hive(&bad_csum), Err(ERROR_BADDB));

        // Truncated file -> ERROR_INVALID_DATA.
        assert_eq!(parse_pow_hive(&bytes[..512]), Err(err::ERROR_INVALID_DATA));

        // Empty non-power hive (no FriendlyName/Description/GUID subkeys) -> ERROR_INVALID_DATA.
        let empty = build_pow("NotAScheme", None, None, &[]);
        assert_eq!(parse_pow_hive(&empty), Err(err::ERROR_INVALID_DATA));
    }
}
