//! Minimal streaming POSIX ustar / PAX tar reader (plus test writer) for Runtime SDK archives.
use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

fn read_exact_or_eof(r: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut got = 0;
    while got < buf.len() {
        let n = r.read(&mut buf[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated tar header",
            ));
        }
        got += n;
    }
    Ok(true)
}

fn parse_number(field: &[u8]) -> Result<u64> {
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        ensure!(field[0] & 0x40 == 0, "negative tar base-256 field");
        let mut v = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            v = v
                .checked_shl(8)
                .ok_or_else(|| anyhow::anyhow!("tar base-256 overflow"))?
                | u64::from(b);
        }
        return Ok(v);
    }
    let nul = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..nul])
        .context("non-UTF-8 tar octal field")?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).with_context(|| format!("invalid tar octal field: {s:?}"))
}

fn verify_checksum(hdr: &[u8; 512]) -> Result<()> {
    let expected = parse_number(&hdr[148..156])?;
    let mut unsigned = 0u64;
    let mut signed = 0i64;
    for (i, &b) in hdr.iter().enumerate() {
        let v = if (148..156).contains(&i) { b' ' } else { b };
        unsigned += u64::from(v);
        signed += i64::from(v as i8);
    }
    ensure!(
        expected == unsigned || (signed >= 0 && expected == signed as u64),
        "invalid tar header checksum (expected {expected}, got {unsigned})"
    );
    Ok(())
}

fn cstr_utf8(field: &[u8]) -> Result<String> {
    let nul = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    Ok(std::str::from_utf8(&field[..nul])
        .context("non-UTF-8 tar path")?
        .to_owned())
}

#[derive(Default, Clone)]
struct PaxOverrides {
    path: Option<String>,
    size: Option<u64>,
}

fn parse_pax(data: &[u8], out: &mut PaxOverrides) -> Result<()> {
    let mut pos = 0usize;
    while pos < data.len() {
        let sp = data[pos..]
            .iter()
            .position(|&b| b == b' ')
            .context("malformed PAX record")?;
        let len: usize = std::str::from_utf8(&data[pos..pos + sp])
            .context("invalid PAX length")?
            .parse()
            .context("invalid PAX length")?;
        ensure!(
            len > sp + 1 && pos.checked_add(len).is_some_and(|e| e <= data.len()),
            "PAX record length out of bounds"
        );
        let rec = &data[pos + sp + 1..pos + len];
        ensure!(rec.last() == Some(&b'\n'), "PAX record missing newline");
        if let Some((k, v)) = std::str::from_utf8(&rec[..rec.len() - 1])
            .ok()
            .and_then(|s| s.split_once('='))
        {
            match k {
                "path" => out.path = Some(v.to_owned()),
                "size" => out.size = Some(v.parse().context("invalid PAX size")?),
                _ => {}
            }
        }
        pos += len;
    }
    Ok(())
}

fn skip_padding(r: &mut impl Read, size: u64) -> io::Result<()> {
    let rem = (size % 512) as usize;
    if rem != 0 {
        let mut pad = [0u8; 512];
        r.read_exact(&mut pad[..512 - rem])?;
    }
    Ok(())
}

/// Extract a Runtime SDK tar stream, allowing only regular files and directories under `Runtime/`.
pub(crate) fn extract_runtime(mut reader: impl Read, stage: &Path) -> Result<()> {
    let mut hdr = [0u8; 512];
    let mut global_pax = PaxOverrides::default();
    let mut next_pax: Option<PaxOverrides> = None;
    let mut gnu_longname: Option<String> = None;

    while read_exact_or_eof(&mut reader, &mut hdr)? {
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        verify_checksum(&hdr)?;
        let typeflag = hdr[156];
        let raw_size = parse_number(&hdr[124..136])?;
        if matches!(typeflag, b'x' | b'g' | b'L') {
            ensure!(raw_size <= 4 * 1024 * 1024, "oversized tar extended header");
            let mut buf = vec![0u8; raw_size as usize];
            reader.read_exact(&mut buf)?;
            skip_padding(&mut reader, raw_size)?;
            match typeflag {
                b'g' => parse_pax(&buf, &mut global_pax)?,
                b'x' => {
                    let entry = next_pax.get_or_insert_with(|| global_pax.clone());
                    parse_pax(&buf, entry)?;
                }
                b'L' => gnu_longname = Some(cstr_utf8(&buf)?),
                _ => unreachable!(),
            }
            continue;
        }
        let pax = next_pax.take().unwrap_or_else(|| global_pax.clone());
        let long = gnu_longname.take();
        let size = pax.size.unwrap_or(raw_size);
        let raw_path = if let Some(p) = pax.path.or(long) {
            p
        } else {
            let name = cstr_utf8(&hdr[0..100])?;
            let prefix = if &hdr[257..262] == b"ustar" {
                cstr_utf8(&hdr[345..500])?
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };
        let path = PathBuf::from(&raw_path);
        let is_dir = typeflag == b'5' || (typeflag == b'\0' && raw_path.ends_with('/'));
        let is_file = matches!(typeflag, b'0' | b'\0') && !is_dir;
        ensure!(
            path.starts_with("Runtime")
                && path.components().all(|c| matches!(c, Component::Normal(_)))
                && (is_file || is_dir),
            "unsafe Runtime archive entry: {}",
            path.display()
        );
        let out = stage.join(&path);
        if is_dir {
            fs::create_dir_all(&out)?;
            if size > 0 {
                bail!("non-empty directory entry in tar: {}", path.display());
            }
        } else {
            let mode = parse_number(&hdr[100..108])? as u32;
            fs::create_dir_all(out.parent().context("missing archive parent")?)?;
            let mut file = fs::File::create_new(&out)?;
            let copied = io::copy(&mut reader.by_ref().take(size), &mut file)?;
            ensure!(copied == size, "truncated tar file entry: {}", path.display());
            #[cfg(unix)]
            if mode & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
        skip_padding(&mut reader, size)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn append_entry(out: &mut Vec<u8>, path: &[u8], typeflag: u8, mode: u32, data: &[u8]) {
    let mut hdr = [0u8; 512];
    if path.len() <= 100 {
        hdr[..path.len()].copy_from_slice(path);
    } else {
        let split = path
            .iter()
            .enumerate()
            .filter(|&(i, &b)| b == b'/' && i <= 155 && path.len() - i - 1 <= 100)
            .map(|(i, _)| i)
            .next_back()
            .expect("test tar path fits in ustar prefix+name");
        hdr[345..345 + split].copy_from_slice(&path[..split]);
        let name = &path[split + 1..];
        hdr[..name.len()].copy_from_slice(name);
    }
    hdr[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
    hdr[108..115].copy_from_slice(b"0000000");
    hdr[116..123].copy_from_slice(b"0000000");
    hdr[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
    hdr[136..147].copy_from_slice(b"00000000000");
    hdr[148..156].fill(b' ');
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
    hdr[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    hdr[154] = 0;
    hdr[155] = b' ';
    out.extend_from_slice(&hdr);
    out.extend_from_slice(data);
    let rem = data.len() % 512;
    if rem != 0 {
        out.resize(out.len() + (512 - rem), 0);
    }
}

#[cfg(test)]
pub(crate) fn pack_dir_gz(prefix: &str, root: &Path) -> Result<Vec<u8>> {
    fn walk(out: &mut Vec<u8>, archive_path: &str, disk_path: &Path) -> Result<()> {
        let mut entries: Vec<_> = fs::read_dir(disk_path)?.collect::<io::Result<_>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let next = format!("{archive_path}/{name}");
            let meta = fs::symlink_metadata(&p)?;
            if meta.is_dir() {
                append_entry(out, next.as_bytes(), b'5', 0o755, &[]);
                walk(out, &next, &p)?;
            } else {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode() & 0o777
                };
                #[cfg(not(unix))]
                let mode = 0o644;
                append_entry(out, next.as_bytes(), b'0', mode, &fs::read(&p)?);
            }
        }
        Ok(())
    }
    let mut tar = Vec::new();
    append_entry(&mut tar, prefix.as_bytes(), b'5', 0o755, &[]);
    walk(&mut tar, prefix, root)?;
    tar.resize(tar.len() + 1024, 0);
    Ok(crate::zlib::compress_gzip(&tar)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn extracts_system_tar_with_pax_headers_and_rejects_symlinks() -> Result<()> {
        let tmp = TempDirGuard::create_private("ustar-test")?;
        let src = tmp.path().join("src/Runtime");
        fs::create_dir_all(&src)?;
        let deep = format!("{}.txt", "a".repeat(120));
        fs::write(src.join(&deep), b"payload")?;
        let tgz = tmp.path().join("out.tar.gz");
        let st = std::process::Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .args(["-czf"])
            .arg(&tgz)
            .arg("-C")
            .arg(tmp.path().join("src"))
            .arg("Runtime")
            .status()?;
        ensure!(st.success());
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&dst)?;
        extract_runtime(crate::zlib::Decoder::new(fs::File::open(&tgz)?, crate::zlib::GZIP_WBITS)?, &dst)?;
        assert_eq!(fs::read(dst.join("Runtime").join(&deep))?, b"payload");

        let mut bad = Vec::new();
        append_entry(&mut bad, b"Runtime/link", b'2', 0o777, &[]);
        bad.resize(bad.len() + 1024, 0);
        assert!(extract_runtime(&bad[..], &dst).is_err());

        let mut corrupt = Vec::new();
        append_entry(&mut corrupt, b"Runtime/ok", b'0', 0o644, b"x");
        corrupt[0] ^= 0x01;
        assert!(extract_runtime(&corrupt[..], &dst).is_err());
        Ok(())
    }
}
