//! Profile-guided `FEAT_LSE2` 16-byte-granule-crossing block RVA registry.
//!
//! Static signed Mach-O `.aot.o` modules cannot self-patch faulting `ldapur`/`stlur`
//! instructions inside read-only `__TEXT`. When compiled with `PORT_JIT_STATIC_LSE2=1`,
//! rare cross-16-byte-granule accesses still emulate cleanly with exact TSO inside the
//! `SIGBUS` handler. Recording the faulting host PCs in a lock-free async-signal-safe set
//! and persisting their relocation-invariant block RVAs under
//! `<cache>/lse2/<module>-<fp>.lse2` lets subsequent static AOT emissions emit inline
//! alignment checks solely for those blocks while keeping single-instruction `ldapur`/`stlur`
//! across the remaining ~99.95% of code.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Once, RwLock};

use super::callbacks::ImageFingerprint;
use super::format::{write_atomic, H128};
use super::runtime::MAPPED;
use super::{cache_dir, fallback_cache_dirs_for};
use crate::emu::fast::FastOp;

const SET_CAP: usize = 8192;
const SET_MASK: usize = SET_CAP - 1;

static RECORDED_PCS: [AtomicUsize; SET_CAP] = [const { AtomicUsize::new(0) }; SET_CAP];
static LSE2_DIRTY: AtomicBool = AtomicBool::new(false);
static LSE2_RECORD_PATCHED: AtomicBool = AtomicBool::new(false);
static LSE2_SAW_UNPATCHED: AtomicBool = AtomicBool::new(false);

struct ModuleLse2 {
    base: u64,
    end: u64,
    /// Sorted, deduplicated guest block RVAs that previously crossed a 16-byte granule.
    rvas: Box<[u32]>,
    digest: u64,
}

static HAS_LSE2_UNALIGNED: AtomicBool = AtomicBool::new(false);
static LSE2_MODULES: RwLock<Vec<ModuleLse2>> = RwLock::new(Vec::new());

/// Initialize runtime LSE2 recording and register the process exit flush hook.
/// Must be called from normal (non-signal) context.
pub(super) fn init_runtime_recording() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let rec = std::env::var("PORT_JIT_LSE2_RECORD")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"));
        if rec {
            LSE2_RECORD_PATCHED.store(true, Ordering::Release);
        }
        win32_rt::process::register_exit_hook(flush_runtime_lse2);
    });
}

/// Async-signal-safe, lock-free recording of a faulting unaligned `ldapr`/`ldapur`/`stlr`/`stlur`
/// host PC. Always records unpatched traps (e.g. static signed `__TEXT`); records patched traps
/// when `PORT_JIT_LSE2_RECORD=1`.
#[inline]
pub fn record_unaligned_pc(pc: usize, patched: bool) {
    if pc == 0 {
        return;
    }
    if patched {
        if !LSE2_RECORD_PATCHED.load(Ordering::Relaxed) {
            return;
        }
    } else {
        LSE2_SAW_UNPATCHED.store(true, Ordering::Relaxed);
    }
    let mut idx = (pc.wrapping_mul(0x9E37_79B9_7F4A_7C15usize) >> 12) & SET_MASK;
    for _ in 0..SET_CAP {
        let cur = RECORDED_PCS[idx].load(Ordering::Relaxed);
        if cur == pc {
            return;
        }
        if cur == 0 {
            match RECORDED_PCS[idx].compare_exchange(0, pc, Ordering::AcqRel, Ordering::Relaxed) {
                Ok(_) => {
                    LSE2_DIRTY.store(true, Ordering::Release);
                    return;
                }
                Err(v) if v == pc => return,
                Err(_) => {}
            }
        }
        idx = (idx + 1) & SET_MASK;
    }
}

fn lse2_file_in(dir: &Path, norm: &str, fp: &ImageFingerprint) -> PathBuf {
    let safe = norm.replace(['/', '\\'], "_");
    dir.join("lse2").join(format!("{safe}-{}.lse2", fp.hex()))
}

fn parse_lse2_file(content: &str, expected_name: &str, expected_fp: &ImageFingerprint) -> Option<Vec<u32>> {
    let mut ver_ok = false;
    let mut mod_ok = false;
    let mut fp_ok = false;
    let mut size_ok = false;
    let mut ts_ok = false;
    let mut entry_ok = false;
    let want_fp = expected_fp.hex();
    let mut out = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(hdr) = line.strip_prefix('#') {
            let hdr = hdr.trim();
            if hdr == "port-factory-lse2 v1" {
                ver_ok = true;
            } else if let Some(v) = hdr.strip_prefix("module=") {
                mod_ok = v.trim() == expected_name;
            } else if let Some(v) = hdr.strip_prefix("fp=") {
                fp_ok = v.trim().eq_ignore_ascii_case(&want_fp);
            } else if let Some(v) = hdr.strip_prefix("size=") {
                size_ok = u32::from_str_radix(v.trim().trim_start_matches("0x"), 16)
                    .is_ok_and(|x| x == expected_fp.size_of_image);
            } else if let Some(v) = hdr.strip_prefix("timestamp=") {
                ts_ok = u32::from_str_radix(v.trim().trim_start_matches("0x"), 16)
                    .is_ok_and(|x| x == expected_fp.timestamp);
            } else if let Some(v) = hdr.strip_prefix("entry=") {
                entry_ok = u32::from_str_radix(v.trim().trim_start_matches("0x"), 16)
                    .is_ok_and(|x| x == expected_fp.entry_rva);
            }
            continue;
        }
        let tok = line.split_whitespace().next().unwrap_or("");
        if let Ok(rva) = u32::from_str_radix(tok.trim_start_matches("0x"), 16) {
            out.push(rva);
        }
    }
    if !(ver_ok && mod_ok && fp_ok && size_ok && ts_ok && entry_ok) {
        return None;
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

fn format_lse2_file(name: &str, fp: &ImageFingerprint, rvas: &BTreeSet<u32>) -> String {
    let mut s = String::with_capacity(160 + rvas.len() * 12);
    s.push_str("# port-factory-lse2 v1\n");
    s.push_str(&format!("# module={name}\n"));
    s.push_str(&format!("# fp={}\n", fp.hex()));
    s.push_str(&format!("# size={:#x}\n", fp.size_of_image));
    s.push_str(&format!("# timestamp={:#x}\n", fp.timestamp));
    s.push_str(&format!("# entry={:#x}\n", fp.entry_rva));
    for &rva in rvas {
        s.push_str(&format!("0x{rva:08x}\n"));
    }
    s
}

/// Resolve and flush recorded faulting LSE2 PCs to `<cache>/lse2/<module>-<fp>.lse2`.
/// Uses only non-blocking `try_lock` / `try_read` so it is safe to call from the watchdog.
pub fn flush_runtime_lse2() {
    if !LSE2_DIRTY.swap(false, Ordering::AcqRel) {
        return;
    }
    let rec_patched = LSE2_RECORD_PATCHED.load(Ordering::Acquire);
    let saw_unpatched = LSE2_SAW_UNPATCHED.load(Ordering::Acquire);
    if super::disk_aot_disabled()
        || (!rec_patched && (!saw_unpatched || std::env::var_os("PORT_AOT_DIR").is_none()))
    {
        return;
    }
    let mut pcs = Vec::new();
    for slot in &RECORDED_PCS {
        let pc = slot.swap(0, Ordering::AcqRel);
        if pc != 0 {
            pcs.push(pc);
        }
    }
    if pcs.is_empty() {
        return;
    }
    let mut by_mod: HashMap<(String, u64), BTreeSet<u32>> = HashMap::new();
    let mut unresolved = Vec::new();
    for pc in pcs {
        if let Some((name, base, ip)) = super::runtime::resolve_host_pc(pc) {
            if ip >= base as u64 {
                if let Ok(rva) = u32::try_from(ip - base as u64) {
                    by_mod.entry((name, base as u64)).or_default().insert(rva);
                    continue;
                }
            }
        }
        unresolved.push(pc);
    }
    if !unresolved.is_empty() {
        for (name, base, rva) in crate::emu::exec_mem::resolve_static_aot_pcs(&unresolved) {
            by_mod.entry((name, base)).or_default().insert(rva);
        }
    }
    if by_mod.is_empty() {
        return;
    }
    let fps: Vec<(String, u64, ImageFingerprint)> = match MAPPED.try_lock() {
        Ok(v) => v
            .iter()
            .filter_map(|m| Some((m.name.clone(), m.base as u64, m.fingerprint?)))
            .collect(),
        Err(_) => return,
    };
    let primary = cache_dir();
    for ((name, base), mut rvas) in by_mod {
        let Some((_, _, fp)) = fps.iter().find(|(n, b, _)| *n == name && *b == base) else {
            continue;
        };
        let file = lse2_file_in(&primary, &name, fp);
        if let Ok(existing) = std::fs::read_to_string(&file) {
            if let Some(prev) = parse_lse2_file(&existing, &name, fp) {
                rvas.extend(prev);
            }
        }
        let data = format_lse2_file(&name, fp, &rvas);
        match write_atomic(&file, data.as_bytes()) {
            Ok(()) => log::info!(
                "emu aot: lse2 {name}: flushed {} unaligned block RVA(s) -> {}",
                rvas.len(),
                file.display()
            ),
            Err(e) => log::warn!("emu aot: lse2 {name}: write {}: {e}", file.display()),
        }
    }
}

fn digest_rvas(rvas: &[u32]) -> u64 {
    let mut h = H128::new(0x4C53_4532_5256_4131); // "LSE2RVA1"
    h.word(rvas.len() as u64);
    for &r in rvas {
        h.word(r as u64);
    }
    h.finish()[0]
}

/// Load persisted LSE2 unaligned block RVAs for `(norm, base, size, fp)` from the primary
/// and fallback AOT cache directories.
pub(super) fn register_mapped_module(
    norm: &str,
    base: usize,
    size: usize,
    fp: Option<ImageFingerprint>,
) {
    let b = base as u64;
    let e = b.saturating_add(size as u64);
    let mut merged: Vec<u32> = Vec::new();
    let mut loaded_from = None;
    if !super::disk_aot_disabled() {
        if let Some(fp) = fp {
            let primary = cache_dir();
            let fallbacks = fallback_cache_dirs_for(&primary);
            for dir in core::iter::once(primary.as_path()).chain(fallbacks.iter().map(PathBuf::as_path))
            {
                let p = lse2_file_in(dir, norm, &fp);
                let Ok(content) = std::fs::read_to_string(&p) else {
                    continue;
                };
                if let Some(rvas) = parse_lse2_file(&content, norm, &fp) {
                    if loaded_from.is_none() {
                        loaded_from = Some(p);
                    }
                    merged.extend(rvas.into_iter().filter(|&r| (r as usize) < size));
                } else {
                    log::warn!(
                        "emu aot: lse2 {norm}: {} failed fingerprint validation; ignored",
                        p.display()
                    );
                }
            }
        }
    }
    merged.sort_unstable();
    merged.dedup();
    let count = merged.len();
    if let Ok(mut g) = LSE2_MODULES.write() {
        g.retain(|m| m.end <= b || m.base >= e);
        if !merged.is_empty() {
            let digest = digest_rvas(&merged);
            g.push(ModuleLse2 {
                base: b,
                end: e,
                rvas: merged.into_boxed_slice(),
                digest,
            });
            g.sort_unstable_by_key(|m| m.base);
        }
        HAS_LSE2_UNALIGNED.store(!g.is_empty(), Ordering::Release);
    }
    if count != 0 {
        if let Some(p) = loaded_from {
            log::info!(
                "emu aot: lse2 {norm}: loaded {count} unaligned block RVA(s) (first: {})",
                p.display()
            );
        }
    }
}

/// Returns the digest of loaded unaligned block RVAs for the module mapped at `base`, if any.
pub(super) fn digest_for_base(base: u64) -> Option<u64> {
    if !HAS_LSE2_UNALIGNED.load(Ordering::Acquire) {
        return None;
    }
    let g = LSE2_MODULES.read().ok()?;
    let i = g.binary_search_by_key(&base, |m| m.base).ok()?;
    Some(g[i].digest)
}

/// Returns `true` if any instruction entry IP in `ops` matches a recorded unaligned block RVA.
#[inline]
pub(in crate::emu) fn block_has_unaligned(ops: &[FastOp]) -> bool {
    if ops.is_empty() || !HAS_LSE2_UNALIGNED.load(Ordering::Acquire) {
        return false;
    }
    let Ok(g) = LSE2_MODULES.read() else {
        return false;
    };
    let mut cached: Option<(u64, u64, usize)> = None;
    for op in ops {
        let ip = op.ip;
        let mi = match cached {
            Some((lo, hi, i)) if ip >= lo && ip < hi => i,
            _ => {
                let idx = g.partition_point(|m| m.base <= ip);
                let Some(i) = idx.checked_sub(1) else {
                    continue;
                };
                if ip >= g[i].end {
                    continue;
                }
                cached = Some((g[i].base, g[i].end, i));
                i
            }
        };
        let m = &g[mi];
        let rva = (ip - m.base) as u32;
        if rva >= m.rvas[0] && rva <= m.rvas[m.rvas.len() - 1] && m.rvas.binary_search(&rva).is_ok()
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
pub(in crate::emu) fn test_register_unaligned_rvas(base: u64, size: u64, rvas: &[u32]) {
    let mut sorted = rvas.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let digest = digest_rvas(&sorted);
    if let Ok(mut g) = LSE2_MODULES.write() {
        g.retain(|m| m.base != base);
        if !sorted.is_empty() {
            g.push(ModuleLse2 {
                base,
                end: base.saturating_add(size),
                rvas: sorted.into_boxed_slice(),
                digest,
            });
            g.sort_unstable_by_key(|m| m.base);
        }
        HAS_LSE2_UNALIGNED.store(!g.is_empty(), Ordering::Release);
    }
}

#[cfg(test)]
pub(in crate::emu) fn test_unregister_unaligned_rvas(base: u64) {
    if let Ok(mut g) = LSE2_MODULES.write() {
        g.retain(|m| m.base != base);
        HAS_LSE2_UNALIGNED.store(!g.is_empty(), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_parse_validate_fingerprint_and_dedup() {
        let fp = ImageFingerprint {
            hash: [0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00],
            size_of_image: 0x4000,
            timestamp: 0x1234_5678,
            entry_rva: 0x1000,
        };
        let mut set = BTreeSet::new();
        set.insert(0x2000);
        set.insert(0x1050);
        let text = format_lse2_file("game.exe", &fp, &set);
        assert_eq!(parse_lse2_file(&text, "game.exe", &fp), Some(vec![0x1050, 0x2000]));
        assert_eq!(parse_lse2_file(&text, "other.exe", &fp), None);
        let mut bad = fp;
        bad.timestamp ^= 1;
        assert_eq!(parse_lse2_file(&text, "game.exe", &bad), None);
    }
}
