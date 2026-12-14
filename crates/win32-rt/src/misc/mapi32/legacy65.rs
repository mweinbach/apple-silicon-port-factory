//! Guest system-directory MAPI repair, Windows x64 FixMAPI RVA 0x4fa0.
//! Supports missing files and ordinary MAPI clients with no existing backup.
//! Inspect DLLs as data only. Vendor migrations require additional registry work.
use crate::advapi32::{RegCloseKey, RegOpenKeyExA, RegQueryValueExA};
use crate::kernel32::file::{self, CreateFileA, DeleteFileA, GetFileSizeEx, ReadFile, WriteFile};
use crate::kernel32::sysinfo::GetSystemDirectoryA;
use crate::kernel32::threads::CloseHandle;
use crate::types::{err, DWORD, FALSE, HANDLE, INVALID_HANDLE_VALUE};
use std::ptr;
use std::sync::Mutex;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const MAX_PATH_LEN: usize = 260;
const MAX_PE_INSPECT_BYTES: usize = 16 * 1024 * 1024;

fn cstr_bytes(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 1);
    out.extend_from_slice(s.as_bytes());
    out.push(0);
    out
}

unsafe fn exchange_services_present(root: HANDLE) -> Result<bool, DWORD> {
    let subkey = cstr_bytes("Software\\Microsoft\\Exchange\\Setup");
    let mut hkey: HANDLE = ptr::null_mut();
    match RegOpenKeyExA(root, subkey.as_ptr(), 0, KEY_READ, &mut hkey) {
        err::ERROR_SUCCESS => {}
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => return Ok(false),
        status => return Err(status),
    }
    let value = cstr_bytes("Services");
    let present = RegQueryValueExA(
        hkey,
        value.as_ptr(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
    );
    RegCloseKey(hkey);
    match present {
        err::ERROR_SUCCESS => Ok(true),
        err::ERROR_FILE_NOT_FOUND => Ok(false),
        status => Err(status),
    }
}

#[derive(PartialEq, Debug)]
enum Kind {
    Stub,
    Client,
}

fn classify(bytes: &[u8]) -> Option<Kind> {
    let pe = pe_image::Pe::parse(bytes).ok()?;
    let dir = pe.headers.dir(0);
    if !pe.headers.is_dll()
        || !(1..=96).contains(&pe.sections.len())
        || dir.size < 40
        || dir.rva.checked_add(dir.size)? > pe.headers.size_of_image
    {
        return None;
    }
    // Reject tables that continue through a section's zero-fill tail, even
    // if the following file bytes would satisfy a simple offset check.
    let span = |rva: u32, len: u32| {
        let section = pe.section_for_rva(rva)?;
        let end = rva.checked_add(len)?;
        if end
            > section
                .rva
                .checked_add(section.raw_size.min(section.mem_size()))?
            || end > pe.headers.size_of_image
        {
            return None;
        }
        pe.bytes_at(rva, len as usize).ok()
    };
    span(dir.rva, dir.size)?;
    let field = |off| pe.u32_at(dir.rva + off).ok();
    let n = field(20)?;
    let names = field(24)?;
    if !(1..=65536).contains(&n) || !(1..=65536).contains(&names) {
        return None;
    }
    let functions = field(28)?;
    let strings = field(32)?;
    let indices = field(36)?;
    span(functions, n * 4)?;
    span(strings, names * 4)?;
    span(indices, names * 2)?;
    let (mut version, mut fix, mut logon) = (false, false, false);
    for i in 0..names {
        let index = pe.u16_at(indices + i * 2).ok()? as u32;
        if index >= n {
            return None;
        }
        let target = pe.u32_at(functions + index * 4).ok()?;
        span(target, 1)?;
        let rva = pe.u32_at(strings + i * 4).ok()?;
        let tail = bytes.get(pe.rva_to_offset(rva)?..)?;
        let len = tail.iter().take(256).position(|b| *b == 0)?;
        let name = &span(rva, len as u32 + 1)?[..len];
        match name {
            b"GetOutlookVersion" | b"FixMAPI" | b"MAPILogon" | b"MAPILogonEx" => {
                if !pe.section_for_rva(target)?.is_exec()
                    || (dir.rva..dir.rva + dir.size).contains(&target)
                {
                    return None;
                }
                match name {
                    b"GetOutlookVersion" => version = true,
                    b"FixMAPI" => fix = true,
                    _ => logon = true,
                }
            }
            b"IsEudoraMapiDLL" | b"MAPIGetNetscapeVersion" => return None,
            _ => {}
        }
    }
    match (version, fix, logon) {
        (true, true, _) => Some(Kind::Stub),
        (false, false, true) => Some(Kind::Client),
        _ => None,
    }
}

unsafe fn snapshot(name: &str) -> Result<Vec<u8>, DWORD> {
    let h = CreateFileA(
        cstr_bytes(name).as_ptr(),
        0x80000000,
        1,
        ptr::null_mut(),
        3,
        0x80,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(last_err_nonzero());
    }
    let result = (|| {
        let mut size = 0;
        if GetFileSizeEx(h, &mut size) == FALSE {
            return Err(last_err_nonzero());
        }
        if !(1..=MAX_PE_INSPECT_BYTES as i64).contains(&size) {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
        let mut buf = vec![0; size as usize];
        let mut read = 0;
        if ReadFile(
            h,
            buf.as_mut_ptr().cast(),
            size as u32,
            &mut read,
            ptr::null_mut(),
        ) == FALSE
        {
            return Err(last_err_nonzero());
        }
        if read as i64 != size {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(buf)
    })();
    CloseHandle(h);
    result
}

unsafe fn repair(dir: &str, root: HANDLE) -> Result<(), DWORD> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if exchange_services_present(root)? {
        return Ok(());
    }
    let src = snapshot(&format!(r"{dir}\mapistub.dll"))?;
    if classify(&src) != Some(Kind::Stub) {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let dest = format!(r"{dir}\mapi32.dll");
    let backup = format!(r"{dir}\mapi32x.dll");
    let preserve = match snapshot(&dest) {
        Ok(old) if old == src => return Ok(()),
        Ok(old) if classify(&old) == Some(Kind::Client) => true,
        Ok(_) => return Err(err::ERROR_NOT_SUPPORTED),
        Err(err::ERROR_FILE_NOT_FOUND) => false,
        Err(e) => return Err(e),
    };
    // Stage the exact verified bytes before touching the installed client.
    // CREATE_NEW and non-replacing renames never overwrite existing backups.
    let stage = format!(r"{dir}\fixmapi.tmp");
    let name = cstr_bytes(&stage);
    let h = CreateFileA(
        name.as_ptr(),
        0x40000000,
        0,
        ptr::null_mut(),
        1,
        0x80,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return Err(last_err_nonzero());
    }
    let mut written = 0;
    let ok = WriteFile(
        h,
        src.as_ptr().cast(),
        src.len() as u32,
        &mut written,
        ptr::null_mut(),
    );
    let result = if ok == FALSE {
        Err(last_err_nonzero())
    } else if written as usize != src.len() {
        Err(err::ERROR_GEN_FAILURE)
    } else {
        Ok(())
    };
    CloseHandle(h);
    let result = result.and_then(|_| {
        if preserve && file::move_file(&dest, &backup, 0) == FALSE {
            return Err(last_err_nonzero());
        }
        if file::move_file(&stage, &dest, 0) == FALSE {
            let error = last_err_nonzero();
            if preserve && file::move_file(&backup, &dest, 0) == FALSE {
                return Err(last_err_nonzero());
            }
            return Err(error);
        }
        Ok(())
    });
    if result.is_err() {
        DeleteFileA(name.as_ptr());
    }
    result
}

unsafe fn last_err_nonzero() -> DWORD {
    let code = crate::teb::last_error();
    if code == err::ERROR_SUCCESS {
        err::ERROR_GEN_FAILURE
    } else {
        code
    }
}

/// Repairs `<sysdir>\mapi32.dll` from `<sysdir>\mapistub.dll` inside the guest
/// system directory and preserves any third-party MAPI DLL (`FixMAPI`, ord
/// 252/253). Returns a Win32 error code (`ERROR_SUCCESS` = 0 on success).
pub(crate) unsafe extern "win64" fn FixMAPI() -> DWORD {
    let mut buf = [0u8; MAX_PATH_LEN];
    let len = GetSystemDirectoryA(buf.as_mut_ptr(), buf.len() as u32) as usize;
    if len == 0 {
        return last_err_nonzero();
    }
    if len >= buf.len() {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    let Ok(sys_dir) = std::str::from_utf8(&buf[..len]) else {
        return err::ERROR_INVALID_DATA;
    };
    repair(sys_dir, HKEY_LOCAL_MACHINE)
        .err()
        .unwrap_or(err::ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn build_synthetic_pe(pe32_plus: bool, exports: &[&str]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x600];
        // DOS header
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        // PE signature + COFF header at 0x80
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        let machine: u16 = if pe32_plus { 0x8664 } else { 0x014C };
        let opt_size: u16 = if pe32_plus { 0xF0 } else { 0xE0 };
        buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        buf[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        buf[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
        buf[0x96..0x98].copy_from_slice(&0x2002u16.to_le_bytes());

        // Optional header at 0x98
        let opt = 0x98usize;
        let magic: u16 = if pe32_plus { 0x020B } else { 0x010B };
        buf[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
        buf[opt + 32..opt + 36].copy_from_slice(&0x1000u32.to_le_bytes());
        buf[opt + 36..opt + 40].copy_from_slice(&0x200u32.to_le_bytes());
        buf[opt + 60..opt + 64].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
        let (num_dirs_rel, data_dir_rel) = if pe32_plus { (108, 112) } else { (92, 96) };
        buf[opt + num_dirs_rel..opt + num_dirs_rel + 4].copy_from_slice(&16u32.to_le_bytes());
        if !exports.is_empty() {
            buf[opt + data_dir_rel..opt + data_dir_rel + 4]
                .copy_from_slice(&0x1000u32.to_le_bytes());
            buf[opt + data_dir_rel + 4..opt + data_dir_rel + 8]
                .copy_from_slice(&0x300u32.to_le_bytes());
        }

        // Single .edata section header
        let sh = opt + opt_size as usize;
        buf[sh..sh + 6].copy_from_slice(b".edata");
        buf[sh + 8..sh + 12].copy_from_slice(&0x300u32.to_le_bytes()); // VirtualSize
        buf[sh + 12..sh + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
        buf[sh + 16..sh + 20].copy_from_slice(&0x400u32.to_le_bytes()); // SizeOfRawData
        buf[sh + 20..sh + 24].copy_from_slice(&0x200u32.to_le_bytes()); // PointerToRawData

        // Export directory at file offset 0x200 (RVA 0x1000)
        if !exports.is_empty() {
            let exp = 0x200usize;
            let count = exports.len() as u32;
            buf[exp + 24..exp + 28].copy_from_slice(&count.to_le_bytes());
            buf[exp + 32..exp + 36].copy_from_slice(&0x1028u32.to_le_bytes());
            buf[opt + 56..opt + 60].copy_from_slice(&0x2000u32.to_le_bytes());
            buf[sh + 36..sh + 40].copy_from_slice(&0x60000020u32.to_le_bytes());
            buf[exp + 20..exp + 24].copy_from_slice(&count.to_le_bytes());
            buf[exp + 28..exp + 32].copy_from_slice(&0x1100u32.to_le_bytes());
            buf[exp + 36..exp + 40].copy_from_slice(&0x1140u32.to_le_bytes());
            buf[opt + data_dir_rel + 4..opt + data_dir_rel + 8]
                .copy_from_slice(&0x180u32.to_le_bytes());
            let mut str_off = exp + 40 + exports.len() * 4;
            for (i, name) in exports.iter().enumerate() {
                let rva = 0x1000u32 + (str_off - exp) as u32;
                buf[0x300 + i * 4..0x304 + i * 4].copy_from_slice(&0x1200u32.to_le_bytes());
                buf[0x340 + i * 2..0x342 + i * 2].copy_from_slice(&(i as u16).to_le_bytes());
                let slot = exp + 40 + i * 4;
                buf[slot..slot + 4].copy_from_slice(&rva.to_le_bytes());
                let raw = name.as_bytes();
                buf[str_off..str_off + raw.len()].copy_from_slice(raw);
                buf[str_off + raw.len()] = 0;
                str_off += raw.len() + 1;
            }
        }
        buf
    }

    #[test]
    fn repair_preserves_the_original_on_bad_input_or_backup_collision() {
        let dir = r"C:\FixMapiTest";
        let mount = crate::path::tests::temp_mount(dir);
        let src = mount.root.join("mapistub.dll");
        let dest = mount.root.join("mapi32.dll");
        let backup = mount.root.join("mapi32x.dll");
        let run = || unsafe { repair(dir, HKEY_LOCAL_MACHINE) };
        let old = build_synthetic_pe(true, &["MAPILogon"]);
        let stub = build_synthetic_pe(true, &["FixMAPI", "GetOutlookVersion"]);
        std::fs::write(&dest, &old).unwrap();
        assert_eq!(run(), Err(err::ERROR_FILE_NOT_FOUND));
        std::fs::write(&src, &stub[..0x240]).unwrap();
        assert_eq!(run(), Err(err::ERROR_BAD_EXE_FORMAT));
        std::fs::File::create(&src).unwrap().set_len(MAX_PE_INSPECT_BYTES as u64 + 1).unwrap();
        assert_eq!(run(), Err(err::ERROR_BAD_EXE_FORMAT));
        assert_eq!(std::fs::read(&dest).unwrap(), old);
        for offset in [0x218, 0x21c, 0x220, 0x224, 0x228, 0x300, 0x340] {
            let mut bad = stub.clone();
            bad[offset..offset + 4].fill(0xff);
            std::fs::write(&src, bad).unwrap();
            assert_eq!(run(), Err(err::ERROR_BAD_EXE_FORMAT));
            assert_eq!(std::fs::read(&dest).unwrap(), old);
            assert!(!backup.exists());
        }
        std::fs::write(&src, &stub).unwrap();
        std::fs::write(&backup, b"existing").unwrap();
        assert_eq!(run(), Err(err::ERROR_ALREADY_EXISTS));
        assert_eq!(std::fs::read(&backup).unwrap(), b"existing");
        assert_eq!(std::fs::read(&dest).unwrap(), old);
        std::fs::remove_file(&backup).unwrap();
        assert_eq!(run(), Ok(()));
        assert_eq!(std::fs::read(&dest).unwrap(), stub);
        assert_eq!(std::fs::read(&backup).unwrap(), old);
        assert!(!mount.root.join("fixmapi.tmp").exists());
    }
}
