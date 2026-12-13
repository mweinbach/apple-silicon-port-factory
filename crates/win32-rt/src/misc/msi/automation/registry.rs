// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer.RegistryValue adapted from Wine 12.0-rc2 dlls/msi/automation.c,
// copyright 2007 Misha Koshelev and Mike McCormack. See LICENSE-LGPL-2.1
// and THIRD_PARTY_NOTICES.md.
//! Late-bound registry reads and environment access use the guest process
//! exclusively. No remote registry, inherited host variable or persistence.
//! https://learn.microsoft.com/windows/win32/msi/installer-registryvalue
//! https://learn.microsoft.com/windows/win32/msi/installer-environment

use super::*;
use crate::advapi32::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
};
use crate::kernel32::process::{ExpandEnvironmentStringsW, SetEnvironmentVariableW};
use dispatch::Args;

pub(super) unsafe fn environment(args: &Args) -> Call<Output> {
    let variable = args.text(0)?;
    let name = String::from_utf16(&variable[..variable.len() - 1]).map_err(|_| args.mismatch(0))?;
    if name.is_empty() || name.contains('=') {
        return Err(DISP_E_EXCEPTION);
    }
    if args.put {
        let value = args.text(1)?;
        if SetEnvironmentVariableW(variable.as_ptr(), value.as_ptr()) == FALSE {
            return Err(DISP_E_EXCEPTION);
        }
        Ok(Output::Void)
    } else {
        let value = crate::process::get_env(&name).unwrap_or_default();
        Ok(Output::Text(value.encode_utf16().collect()))
    }
}

struct OpenKey(HANDLE);
impl Drop for OpenKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

pub(super) unsafe fn read(args: &Args) -> Call<Output> {
    // A string root means a remote machine, even if it looks numeric.
    if args.ty(0) == VT_BSTR {
        log::warn!("Installer.RegistryValue does not access remote machines");
        return Err(DISP_E_BADINDEX);
    }
    let root = match args.int(0)? as u32 {
        index @ 0..=6 => index | 0x8000_0000,
        predefined @ 0x8000_0000..=0x8000_0006 => predefined,
        _ => return Err(DISP_E_BADINDEX),
    };
    let mut raw = null_mut();
    let status = RegOpenKeyExW(
        root as usize as HANDLE,
        args.text(1)?.as_ptr(),
        0,
        0x20019,
        &mut raw,
    );
    if status != ERROR_SUCCESS {
        return if args.ty(2) == VT_EMPTY {
            Ok(Output::Bool(false))
        } else {
            Err(DISP_E_BADINDEX)
        };
    }
    let key = OpenKey(raw);
    match args.ty(2) {
        VT_EMPTY => Ok(Output::Bool(true)),
        VT_BSTR => value(key.0, &args.text(2)?),
        _ => enumerate(key.0, args.int(2)?),
    }
}

unsafe fn enumerate(key: HANDLE, selector: i32) -> Call<Output> {
    let mut name = vec![0u16; 32768];
    let mut n = name.len() as u32;
    let out = name.as_mut_ptr();
    let status = if selector > 0 {
        RegEnumValueW(
            key,
            selector as u32 - 1,
            out,
            &mut n,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    } else if selector < 0 {
        RegEnumKeyExW(
            key,
            selector.unsigned_abs() - 1,
            out,
            &mut n,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    } else {
        RegQueryInfoKeyW(
            key,
            out,
            &mut n,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    match status {
        ERROR_SUCCESS if (n as usize) < name.len() => {
            name.truncate(n as usize);
            Ok(Output::Text(name))
        }
        ERROR_NO_MORE_ITEMS => Ok(Output::Void),
        _ => Err(DISP_E_BADINDEX),
    }
}

unsafe fn value(key: HANDLE, name: &[u16]) -> Call<Output> {
    let mut n = 0;
    if RegQueryValueExW(
        key,
        name.as_ptr(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut n,
    ) != ERROR_SUCCESS
    {
        return Err(DISP_E_BADINDEX);
    }
    if n > 16 * 1024 * 1024 {
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = vec![0u8; n as usize];
    let mut ty = 0;
    if RegQueryValueExW(
        key,
        name.as_ptr(),
        null_mut(),
        &mut ty,
        bytes.as_mut_ptr(),
        &mut n,
    ) != ERROR_SUCCESS
        || n as usize > bytes.len()
    {
        return Err(DISP_E_BADINDEX);
    }
    decode(ty, &bytes[..n as usize])
}

fn decode(ty: u32, bytes: &[u8]) -> Call<Output> {
    match ty {
        0 => Ok(Output::Void), // REG_NONE
        1 | 2 | 7 if bytes.len().is_multiple_of(2) => {
            let mut units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            if ty == 7 {
                for unit in &mut units {
                    if *unit == 0 {
                        *unit = b'\n' as u16;
                    }
                }
            }
            if ty == 2 {
                if units.len() >= 32767 || units.contains(&0) {
                    return Err(DISP_E_BADINDEX);
                }
                units.push(0);
                let mut expanded = vec![0u16; 32767];
                let n = unsafe {
                    ExpandEnvironmentStringsW(
                        units.as_ptr(),
                        expanded.as_mut_ptr(),
                        expanded.len() as u32,
                    )
                };
                if n == 0 || n as usize > expanded.len() {
                    return Err(DISP_E_BADINDEX);
                }
                expanded.truncate(n as usize - 1);
                units = expanded;
            }
            Ok(Output::Text(units))
        }
        4 => Ok(Output::Number(i32::from_le_bytes(
            bytes.try_into().map_err(|_| DISP_E_BADINDEX)?,
        ))),
        // These markers are part of the original Automation interface.
        // In particular, REG_QWORD does not silently truncate to VT_I4.
        3 => Ok(Output::Text("(REG_BINARY)".encode_utf16().collect())),
        11 => Ok(Output::Text("(REG_??)".encode_utf16().collect())),
        _ => Err(DISP_E_BADINDEX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_result_types_and_invalid_lengths() {
        let text = |kind, b: &[u8]| match decode(kind, b) {
            Ok(Output::Text(units)) => String::from_utf16(&units).unwrap(),
            _ => panic!("expected a string"),
        };
        assert_eq!(text(1, &[65, 0]), "A");
        assert_eq!(text(7, &[65, 0, 0, 0, 66, 0, 0, 0, 0, 0]), "A\nB");
        assert_eq!(text(3, &[0; 4]), "(REG_BINARY)");
        assert_eq!(text(11, &[0; 8]), "(REG_??)");
        assert!(matches!(decode(0, &[]), Ok(Output::Void)));
        assert!(matches!(decode(4, &[255; 4]), Ok(Output::Number(-1))));
        for (ty, bytes) in [(1, &[0u8][..]), (4, &[0; 3]), (2, &[0, 0, 1, 0]), (7, &[1])] {
            assert!(matches!(decode(ty, bytes), Err(DISP_E_BADINDEX)));
        }
    }
}
