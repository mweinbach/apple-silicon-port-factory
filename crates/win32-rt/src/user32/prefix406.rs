//! Private ordinal-only USER32 mnemonic-prefix scanner and stripper
//! (`user32::prefix406`), replacing Wine 12 `-noname` stub slot `#2555`:
//! - `#2555` (`0x3d70`) `GetPrefixCount(lpstr: LPCWSTR, cb: i32, lpstr_copy: LPWSTR, charcopy: i32) -> i32`
//!
//! # Primary factual ABI & semantics evidence (static retail PE analysis)
//! Verified against Microsoft retail Windows 11 `10.0.26100.712` x64
//! `user32.dll` (ImageBase `0x180000000`, `.pdata` `0x3d70..0x3e5d`, unwind
//! `0xb11e8`, export ordinal `#2555`, unnamed; no ordinal aliases exist in
//! `user32.dll`'s export directory; internal callers at `0x3cb1` and
//! `0x79caa` (`UserLpkPSMTextOut`)):
//! - Pure leaf function (zero calls, zero global state, zero locks, never
//!   modifies `TEB.LastErrorValue` on valid inputs).
//! - Return value packs `MAKELONG(low16 = mnemonic_pos, high16 = prefix_count)`
//!   (`((prefix_count as u16) as u32) << 16 | ((mnemonic_pos as u16) as u32)`
//!   as `i32`), where `mnemonic_pos` initializes to `-1` (`0xFFFF`) and
//!   `prefix_count` initializes to `0`, yielding `0x0000_FFFF` when no prefix
//!   is found.
//! - If `cb <= 0`: skips the scan loop without reading `lpstr`, still writes
//!   a NUL terminator (`0u16`) to `lpstr_copy[0]` whenever `lpstr_copy` is
//!   non-null (even if `charcopy <= 0`), and returns `0x0000_FFFF`.
//! - If `lpstr_copy` is null: `charcopy` is ignored and the loop limit equals
//!   `cb`.
//! - If `lpstr_copy` is non-null: `charcopy` bounds loop iterations (checked
//!   after reading `*lpstr` and testing for NUL, exiting when the pre-decrement
//!   count `<= 0`). On exit, a trailing NUL (`0u16`) is always written at
//!   `lpstr_copy[written]` (at most `charcopy + 1` WCHARs total when
//!   `charcopy >= 0`, or `1` WCHAR when `charcopy <= 0`).
//! - Prefix handling:
//!   - `CH_PREFIX` (`0x0026`, `'&'`): increments `prefix_count`; inspects the
//!     next WCHAR `*lpstr` unconditionally (even when `cb` just reached `0`):
//!     - if `'&'`, writes literal `'&'` when copying, decrements `cb` a second
//!       time, advances `lpstr`, increments `chpos`, preserves `mnemonic_pos`,
//!       and consumes only one `charcopy` iteration;
//!     - otherwise, records `mnemonic_pos = chpos` (last single prefix wins).
//!   - `CH_ENGLISHPREFIX` (`0x001E`): increments `prefix_count` and sets
//!     `mnemonic_pos = chpos` with no double-escape and no output character.
//!   - `CH_KANJIPREFIX` (`0x001F`): increments `prefix_count`; if remaining
//!     `cb == 0`, breaks immediately (`+1` total); otherwise increments
//!     `prefix_count` a second time (`+2` total), advances `lpstr` past the
//!     following WCHAR without reading or NUL-checking it, decrements `cb`,
//!     preserves `mnemonic_pos`, and consumes only one `charcopy` iteration.
//!   - All other non-NUL WCHARs: increment `chpos` and copy to `lpstr_copy`
//!     when non-null.
//! - Buffer aliasing: `lpstr_copy == lpstr` (in-place), backward overlap
//!   (`lpstr_copy < lpstr`), and forward overlap (`lpstr_copy > lpstr`,
//!   including odd-byte offsets) reproduce retail live read/write semantics
//!   while staging writes so inaccessible/read-only guest memory fails
//!   atomically with `ERROR_NOACCESS` (`998`) and returns `0` without
//!   partially mutating `lpstr_copy`.
//!
//! Declared `pub(super)` so `win32-rt/build.rs` keeps it out of USER32's PE
//! export name table; parent wires it strictly by ordinal (`#2555`) in
//! `user32::EXTRA_EXPORTS` and `user32::ORDINALS`.

use super::{e, set_error};
use crate::kernel32::memory;
use crate::types::{LPCWSTR, LPWSTR};
use std::ffi::c_void;

const CH_PREFIX: u16 = 0x0026; // '&'
const CH_ENGLISHPREFIX: u16 = 0x001E;
const CH_KANJIPREFIX: u16 = 0x001F;

/// Upper bound on scanned WCHAR iterations per call so pathological inputs
/// (e.g. `cb = i32::MAX` with self-propagating forward overlap) stay bounded.
const MAX_PREFIX_UNITS: usize = 1 << 20;

#[inline]
fn pack_result(mnemonic_pos: i32, prefix_count: u32) -> i32 {
    ((((prefix_count as u16) as u32) << 16) | ((mnemonic_pos as u16) as u32)) as i32
}

struct GuestCursor {
    base: usize,
    limit: usize,
    write: bool,
    checked_start: usize,
    checked_end: usize,
}

impl GuestCursor {
    fn empty() -> Self {
        Self {
            base: 0,
            limit: 0,
            write: false,
            checked_start: 0,
            checked_end: 0,
        }
    }

    unsafe fn new(ptr: usize, write: bool) -> Self {
        let limit = if ptr > u16::MAX as usize {
            crate::heap::size(ptr as *mut c_void).unwrap_or(usize::MAX)
        } else {
            0
        };
        Self {
            base: ptr,
            limit,
            write,
            checked_start: 0,
            checked_end: 0,
        }
    }

    unsafe fn ensure(&mut self, byte_off: usize, len: usize) -> bool {
        if self.base <= u16::MAX as usize {
            return false;
        }
        let Some(total) = byte_off.checked_add(len) else {
            return false;
        };
        if total > self.limit {
            return false;
        }
        let Some(addr) = self.base.checked_add(byte_off) else {
            return false;
        };
        let Some(end) = addr.checked_add(len) else {
            return false;
        };
        if end > isize::MAX as usize {
            return false;
        }
        if addr >= self.checked_start && end <= self.checked_end {
            return true;
        }
        // Fast path: probe to the end of the current 4 KiB guest page (clamped
        // to the heap allocation bound) so sequential scans avoid per-WCHAR
        // Mach VM queries.
        let page_rem = 4096 - (addr & 4095);
        let max_rem = self.limit - byte_off;
        let span = page_rem.min(max_rem).max(len);
        if span > len {
            if let Some(span_end) = addr.checked_add(span) {
                if span_end <= isize::MAX as usize
                    && memory::guest_io_accessible(addr, span, self.write)
                {
                    self.checked_start = addr;
                    self.checked_end = span_end;
                    return true;
                }
            }
        }
        // Exact fallback: handles unaligned PE sub-page boundaries and accesses
        // immediately preceding an inaccessible/read-only page.
        if memory::guest_io_accessible(addr, len, self.write) {
            self.checked_start = addr;
            self.checked_end = end;
            true
        } else {
            false
        }
    }

    unsafe fn read_u16(&mut self, byte_off: usize) -> Option<u16> {
        if !self.ensure(byte_off, 2) {
            return None;
        }
        let mut raw = [0u8; 2];
        memory::read_guest_io_bytes((self.base + byte_off) as *const u8, &mut raw).ok()?;
        Some(u16::from_le_bytes(raw))
    }

    unsafe fn read_u8(&mut self, byte_off: usize) -> Option<u8> {
        if !self.ensure(byte_off, 1) {
            return None;
        }
        let mut raw = [0u8; 1];
        memory::read_guest_io_bytes((self.base + byte_off) as *const u8, &mut raw).ok()?;
        Some(raw[0])
    }
}

unsafe fn read_src_u16(
    src: &mut GuestCursor,
    src_byte_off: usize,
    dst_base: usize,
    staged_dst: &[u8],
) -> Option<u16> {
    // When lpstr_copy is null or starts at/before lpstr (including exact
    // in-place aliasing lpstr_copy == lpstr), every write falls strictly
    // before the current read pointer, so staged writes never alter future
    // reads from lpstr.
    if dst_base == 0 || staged_dst.is_empty() || dst_base <= src.base {
        return src.read_u16(src_byte_off);
    }
    // Forward overlap (dst_base > src.base): retail writes live into lpstr_copy
    // before subsequent iterations read from lpstr. Synthesize any bytes
    // already covered by staged_dst while enforcing src's allocation limit.
    let total = src_byte_off.checked_add(2)?;
    if total > src.limit {
        return None;
    }
    let addr = src.base.checked_add(src_byte_off)?;
    let end = addr.checked_add(2)?;
    if addr <= u16::MAX as usize || end > isize::MAX as usize {
        return None;
    }
    let staged_end = dst_base.checked_add(staged_dst.len())?;
    if end <= dst_base || addr >= staged_end {
        return src.read_u16(src_byte_off);
    }
    let mut raw = [0u8; 2];
    for (i, slot) in raw.iter_mut().enumerate() {
        let b_addr = addr + i;
        if b_addr >= dst_base && b_addr < staged_end {
            *slot = staged_dst[b_addr - dst_base];
        } else {
            *slot = src.read_u8(src_byte_off + i)?;
        }
    }
    Some(u16::from_le_bytes(raw))
}

unsafe fn stage_dst_u16(dst: &mut GuestCursor, staged_dst: &mut Vec<u8>, unit: u16) -> bool {
    if !dst.ensure(staged_dst.len(), 2) {
        return false;
    }
    staged_dst.extend_from_slice(&unit.to_le_bytes());
    true
}

/// Ordinal `#2555` (`GetPrefixCount`, `-noname`): counts mnemonic prefixes
/// (`&`, `0x001E`, `0x001F`), optionally copies the stripped UTF-16 string
/// with a trailing NUL to `lpstr_copy`, and returns
/// `MAKELONG(mnemonic_pos, prefix_count)`.
pub(super) unsafe extern "win64" fn prefix_count(
    lpstr: LPCWSTR,
    cb: i32,
    lpstr_copy: LPWSTR,
    charcopy: i32,
) -> i32 {
    let has_copy = !lpstr_copy.is_null();
    let dst_base = lpstr_copy as usize;
    let mut dst = if has_copy {
        GuestCursor::new(dst_base, true)
    } else {
        GuestCursor::empty()
    };

    let mut count: u32 = 0;
    let mut chpos: u32 = 0;
    let mut mnemonic_pos: i32 = -1;
    let mut staged_dst: Vec<u8> = Vec::new();

    if cb > 0 {
        let mut src = GuestCursor::new(lpstr as usize, false);
        let mut remaining: i32 = cb;
        let mut copy_rem: i32 = if has_copy { charcopy } else { cb };
        let mut src_byte_off: usize = 0;
        let mut steps: usize = 0;

        loop {
            if steps >= MAX_PREFIX_UNITS {
                set_error(e::INVALID_PARAMETER);
                return 0;
            }
            steps += 1;

            let Some(ch) = read_src_u16(&mut src, src_byte_off, dst_base, &staged_dst) else {
                set_error(e::NOACCESS);
                return 0;
            };
            remaining = remaining.wrapping_sub(1);
            if ch == 0 {
                break;
            }
            let old_copy_rem = copy_rem;
            copy_rem = copy_rem.wrapping_sub(1);
            if old_copy_rem <= 0 {
                break;
            }
            let Some(next_off) = src_byte_off.checked_add(2) else {
                set_error(e::NOACCESS);
                return 0;
            };
            src_byte_off = next_off;

            match ch {
                CH_PREFIX => {
                    count = count.wrapping_add(1);
                    let Some(next_ch) = read_src_u16(&mut src, src_byte_off, dst_base, &staged_dst)
                    else {
                        set_error(e::NOACCESS);
                        return 0;
                    };
                    if next_ch == CH_PREFIX {
                        if has_copy && !stage_dst_u16(&mut dst, &mut staged_dst, CH_PREFIX) {
                            set_error(e::NOACCESS);
                            return 0;
                        }
                        remaining = remaining.wrapping_sub(1);
                        let Some(after_amp) = src_byte_off.checked_add(2) else {
                            set_error(e::NOACCESS);
                            return 0;
                        };
                        src_byte_off = after_amp;
                        chpos = chpos.wrapping_add(1);
                    } else {
                        mnemonic_pos = chpos as i32;
                    }
                }
                CH_ENGLISHPREFIX => {
                    count = count.wrapping_add(1);
                    mnemonic_pos = chpos as i32;
                }
                CH_KANJIPREFIX => {
                    count = count.wrapping_add(1);
                    if remaining == 0 {
                        break;
                    }
                    count = count.wrapping_add(1);
                    let Some(after_skip) = src_byte_off.checked_add(2) else {
                        set_error(e::NOACCESS);
                        return 0;
                    };
                    src_byte_off = after_skip;
                    remaining = remaining.wrapping_sub(1);
                }
                _ => {
                    chpos = chpos.wrapping_add(1);
                    if has_copy && !stage_dst_u16(&mut dst, &mut staged_dst, ch) {
                        set_error(e::NOACCESS);
                        return 0;
                    }
                }
            }

            if remaining <= 0 {
                break;
            }
        }
    }

    if has_copy {
        if !stage_dst_u16(&mut dst, &mut staged_dst, 0) {
            set_error(e::NOACCESS);
            return 0;
        }
        if memory::write_guest_io_bytes(lpstr_copy.cast(), &staged_dst).is_err() {
            set_error(e::NOACCESS);
            return 0;
        }
    }

    pack_result(mnemonic_pos, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::teb;
    use crate::types::TRUE;
    use std::ptr::{null, null_mut};

    const PAGE_STRIDE: usize = 0x4000;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn hi_u16(r: i32) -> u16 {
        ((r as u32) >> 16) as u16
    }

    fn lo_u16(r: i32) -> u16 {
        (r as u32) as u16
    }

    fn read_wstr_z(buf: &[u16]) -> Vec<u16> {
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        buf[..nul].to_vec()
    }

    #[test]
    fn prefix_count_basic_and_special_prefixes() {
        std::thread::spawn(|| unsafe {
            let sentinel_err = 0x1357_2468u32;
            teb::set_last_error(sentinel_err);

            // Plain text: no prefix -> count 0, pos 0xFFFF.
            let src = wide_z("Hello");
            let mut dst = [0xBEEFu16; 16];
            let r = prefix_count(src.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!(r, 0x0000_FFFF);
            assert_eq!(hi_u16(r), 0);
            assert_eq!(lo_u16(r), 0xFFFF);
            assert_eq!(read_wstr_z(&dst), wide_z("Hello")[..5]);
            assert_eq!(dst[6], 0xBEEF);
            assert_eq!(teb::last_error(), sentinel_err);

            // Single '&' at start and middle, multiple '&' (last wins).
            let s1 = wide_z("&File");
            dst.fill(0xBEEF);
            let r1 = prefix_count(s1.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r1), lo_u16(r1)), (1, 0));
            assert_eq!(read_wstr_z(&dst), wide_z("File")[..4]);

            let s2 = wide_z("A&B&C");
            dst.fill(0xBEEF);
            let r2 = prefix_count(s2.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r2), lo_u16(r2)), (2, 2));
            assert_eq!(read_wstr_z(&dst), wide_z("ABC")[..3]);

            // Escaped '&&' emits literal '&', preserves mnemonic_pos.
            let s3 = wide_z("A&&B");
            dst.fill(0xBEEF);
            let r3 = prefix_count(s3.as_ptr(), 4, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r3), lo_u16(r3)), (1, 0xFFFF));
            assert_eq!(read_wstr_z(&dst), wide_z("A&B")[..3]);

            let s4 = wide_z("&A&&B");
            dst.fill(0xBEEF);
            let r4 = prefix_count(s4.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r4), lo_u16(r4)), (2, 0));
            assert_eq!(read_wstr_z(&dst), wide_z("A&B")[..3]);

            let s5 = wide_z("&&&A");
            dst.fill(0xBEEF);
            let r5 = prefix_count(s5.as_ptr(), 4, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r5), lo_u16(r5)), (2, 1));
            assert_eq!(read_wstr_z(&dst), wide_z("&A")[..2]);

            // Trailing '&' with NUL at [cb] vs retail peek into second '&' at [cb].
            let s6 = wide_z("A&");
            dst.fill(0xBEEF);
            let r6 = prefix_count(s6.as_ptr(), 2, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r6), lo_u16(r6)), (1, 1));
            assert_eq!(read_wstr_z(&dst), wide_z("A")[..1]);

            let s7 = wide_z("A&&");
            dst.fill(0xBEEF);
            let r7 = prefix_count(s7.as_ptr(), 2, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r7), lo_u16(r7)), (1, 0xFFFF));
            assert_eq!(read_wstr_z(&dst), wide_z("A&")[..2]);

            // CH_ENGLISHPREFIX (0x001E): no double-escape, sets mnemonic_pos.
            let s8 = [b'A' as u16, CH_ENGLISHPREFIX, CH_ENGLISHPREFIX, b'B' as u16, 0];
            dst.fill(0xBEEF);
            let r8 = prefix_count(s8.as_ptr(), 4, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r8), lo_u16(r8)), (2, 1));
            assert_eq!(read_wstr_z(&dst), wide_z("AB")[..2]);

            // CH_KANJIPREFIX (0x001F): skips next WCHAR unconditionally (+2),
            // including '&' or embedded NUL, and breaks (+1) if at exact cb end.
            let s9 = [b'A' as u16, CH_KANJIPREFIX, b'&' as u16, b'B' as u16, 0];
            dst.fill(0xBEEF);
            let r9 = prefix_count(s9.as_ptr(), 4, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r9), lo_u16(r9)), (2, 0xFFFF));
            assert_eq!(read_wstr_z(&dst), wide_z("AB")[..2]);

            let s10 = [b'A' as u16, CH_KANJIPREFIX, 0, b'&' as u16, b'B' as u16, 0];
            dst.fill(0xBEEF);
            let r10 = prefix_count(s10.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r10), lo_u16(r10)), (3, 1));
            assert_eq!(read_wstr_z(&dst), wide_z("AB")[..2]);

            let s11 = [b'A' as u16, CH_KANJIPREFIX, b'X' as u16, 0];
            dst.fill(0xBEEF);
            let r11 = prefix_count(s11.as_ptr(), 2, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r11), lo_u16(r11)), (1, 0xFFFF));
            assert_eq!(read_wstr_z(&dst), wide_z("A")[..1]);

            // Normal embedded NUL stops scan before subsequent prefixes.
            let s12 = [b'&' as u16, b'A' as u16, 0, b'&' as u16, b'B' as u16, 0];
            dst.fill(0xBEEF);
            let r12 = prefix_count(s12.as_ptr(), 5, dst.as_mut_ptr(), 10);
            assert_eq!((hi_u16(r12), lo_u16(r12)), (1, 0));
            assert_eq!(read_wstr_z(&dst), wide_z("A")[..1]);

            assert_eq!(teb::last_error(), sentinel_err);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn prefix_count_truncation_null_copy_and_wraparound() {
        std::thread::spawn(|| unsafe {
            let sentinel_err = 0x2468_1357u32;
            teb::set_last_error(sentinel_err);

            // cb <= 0 skips reading lpstr (even NULL) and still NUL-terminates lpstr_copy.
            assert_eq!(prefix_count(null(), 0, null_mut(), 0), 0x0000_FFFF);
            assert_eq!(prefix_count(null(), -1, null_mut(), 0), 0x0000_FFFF);
            assert_eq!(prefix_count(null(), i32::MIN, null_mut(), 0), 0x0000_FFFF);

            let mut dst = [0xBEEFu16; 8];
            assert_eq!(prefix_count(null(), 0, dst.as_mut_ptr(), 0), 0x0000_FFFF);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xBEEF);

            dst.fill(0xBEEF);
            assert_eq!(prefix_count(null(), -5, dst.as_mut_ptr(), -3), 0x0000_FFFF);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xBEEF);

            // lpstr_copy == NULL ignores charcopy (including 0 and negative values).
            let src = wide_z("&File&&1");
            assert_eq!(prefix_count(src.as_ptr(), 8, null_mut(), 0), 0x0002_0000);
            assert_eq!(prefix_count(src.as_ptr(), 8, null_mut(), i32::MIN), 0x0002_0000);

            // charcopy <= 0 with cb > 0 writes NUL and stops before prefix processing.
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(src.as_ptr(), 8, dst.as_mut_ptr(), 0), 0x0000_FFFF);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xBEEF);

            dst.fill(0xBEEF);
            assert_eq!(prefix_count(src.as_ptr(), 8, dst.as_mut_ptr(), i32::MIN), 0x0000_FFFF);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xBEEF);

            // Exact charcopy truncation writes charcopy chars + trailing NUL.
            let plain = wide_z("ABCDE");
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(plain.as_ptr(), 5, dst.as_mut_ptr(), 3), 0x0000_FFFF);
            assert_eq!(&dst[..4], &[b'A' as u16, b'B' as u16, b'C' as u16, 0]);
            assert_eq!(dst[4], 0xBEEF);

            // Single '&' consumes 1 charcopy unit; '&&' and 0x1F+X each consume 1 unit.
            let amp = wide_z("&AB");
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(amp.as_ptr(), 3, dst.as_mut_ptr(), 1), 0x0001_0000);
            assert_eq!(dst[0], 0);
            assert_eq!(dst[1], 0xBEEF);

            dst.fill(0xBEEF);
            assert_eq!(prefix_count(amp.as_ptr(), 3, dst.as_mut_ptr(), 2), 0x0001_0000);
            assert_eq!(&dst[..2], &[b'A' as u16, 0]);

            let dbl = wide_z("&&AB");
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(dbl.as_ptr(), 4, dst.as_mut_ptr(), 1), 0x0001_FFFF);
            assert_eq!(&dst[..2], &[b'&' as u16, 0]);

            let kanji = [CH_KANJIPREFIX, b'X' as u16, b'A' as u16, 0];
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(kanji.as_ptr(), 3, dst.as_mut_ptr(), 2), 0x0002_FFFF);
            assert_eq!(&dst[..2], &[b'A' as u16, 0]);

            // Large cb = i32::MAX stops cleanly at NUL.
            let short = wide_z("&OK");
            dst.fill(0xBEEF);
            assert_eq!(prefix_count(short.as_ptr(), i32::MAX, dst.as_mut_ptr(), i32::MAX), 0x0001_0000);
            assert_eq!(read_wstr_z(&dst), wide_z("OK")[..2]);

            // 16-bit HIWORD / LOWORD wraparound matches retail movzwl packing.
            let mut many_prefixes = vec![CH_ENGLISHPREFIX; 65536];
            many_prefixes.push(b'Z' as u16);
            many_prefixes.push(0);
            assert_eq!(
                prefix_count(many_prefixes.as_ptr(), 65537, null_mut(), 0),
                0x0000_0000
            );

            let mut long_pos = vec![b'A' as u16; 65537];
            long_pos.push(CH_PREFIX);
            long_pos.push(b'B' as u16);
            long_pos.push(0);
            assert_eq!(
                prefix_count(long_pos.as_ptr(), 65539, null_mut(), 0),
                0x0001_0001
            );

            assert_eq!(teb::last_error(), sentinel_err);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn prefix_count_aliases_unaligned_and_protected_memory() {
        std::thread::spawn(|| unsafe {
            // 1. Exact in-place alias (lpstr_copy == lpstr).
            let mut inplace = wide_z("A&B&&C");
            let r_in = prefix_count(inplace.as_ptr(), 6, inplace.as_mut_ptr(), 6);
            assert_eq!((hi_u16(r_in), lo_u16(r_in)), (2, 1));
            assert_eq!(&inplace[..5], &[b'A' as u16, b'B' as u16, b'&' as u16, b'C' as u16, 0]);
            assert_eq!(inplace[5], b'C' as u16);

            // 2. Backward overlap (lpstr_copy == lpstr - 1).
            let mut back = [0xBEEFu16, b'&' as u16, b'X' as u16, b'&' as u16, b'Y' as u16, 0];
            let r_back = prefix_count(back.as_ptr().add(1), 4, back.as_mut_ptr(), 4);
            assert_eq!((hi_u16(r_back), lo_u16(r_back)), (2, 1));
            assert_eq!(&back[..3], &[b'X' as u16, b'Y' as u16, 0]);

            // 3. Forward overlap (lpstr_copy == lpstr + 1): live retail propagation.
            let mut fwd = [b'A' as u16, b'&' as u16, b'B' as u16, 0xBEEF, 0xBEEF, 0xBEEF];
            let r_fwd = prefix_count(fwd.as_ptr(), 3, fwd.as_mut_ptr().add(1), 3);
            assert_eq!(r_fwd, 0x0000_FFFF);
            assert_eq!(&fwd[..5], &[b'A' as u16, b'A' as u16, b'A' as u16, b'A' as u16, 0]);
            assert_eq!(fwd[5], 0xBEEF);

            // 4. Odd-byte unaligned source/dest and odd-byte forward overlap.
            let mut src_raw = [0xAAu8; 32];
            let mut dst_raw = [0x55u8; 32];
            let units = wide_z("F&ile&&");
            for (i, &u) in units.iter().enumerate() {
                src_raw[1 + i * 2..3 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            let r_un = prefix_count(
                src_raw.as_ptr().add(1).cast::<u16>(),
                7,
                dst_raw.as_mut_ptr().add(1).cast::<u16>(),
                10,
            );
            assert_eq!((hi_u16(r_un), lo_u16(r_un)), (2, 1));
            assert_eq!(dst_raw[0], 0x55);
            let expected = wide_z("File&");
            for (i, &u) in expected.iter().enumerate() {
                assert_eq!(&dst_raw[1 + i * 2..3 + i * 2], &u.to_le_bytes());
            }
            assert_eq!(dst_raw[1 + expected.len() * 2], 0x55);

            let mut odd_fwd = [b'A', 0, b'B', 0, b'C', 0x77, 0xCC, 0xCC];
            let r_odd_fwd = prefix_count(
                odd_fwd.as_ptr().cast::<u16>(),
                3,
                odd_fwd.as_mut_ptr().add(1).cast::<u16>(),
                3,
            );
            assert_eq!(r_odd_fwd, 0x0000_FFFF);
            assert_eq!(&odd_fwd[..6], &[b'A', b'A', 0, 0, 0, 0x77]);
            assert_eq!(odd_fwd[6], 0xCC);

            // 5. Null / low pointers fail with ERROR_NOACCESS without mutating dst.
            let mut guard = [0xCAFEu16; 4];
            teb::set_last_error(0);
            assert_eq!(prefix_count(null(), 1, guard.as_mut_ptr(), 0), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(guard[0], 0xCAFE);

            teb::set_last_error(0);
            assert_eq!(prefix_count(0x1234usize as LPCWSTR, 1, null_mut(), 0), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);

            teb::set_last_error(0);
            assert_eq!(prefix_count(null(), 0, 0x1234usize as LPWSTR, 0), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);

            // 6. Protected pages (PAGE_READONLY and PAGE_NOACCESS) and atomic rollback.
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let ro_page = pages.add(PAGE_STRIDE);

            // Seed readable string on second page before making it PAGE_READONLY.
            let ro_text = wide_z("&Read");
            for (i, &u) in ro_text.iter().enumerate() {
                ro_page.add(i * 2).cast::<u16>().write_unaligned(u);
            }
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(ro_page.cast::<c_void>(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            // Reading from PAGE_READONLY into RW destination succeeds.
            let mut rw_dst = [0xBEEFu16; 8];
            let r_ro = prefix_count(ro_page.cast_const().cast::<u16>(), 5, rw_dst.as_mut_ptr(), 8);
            assert_eq!((hi_u16(r_ro), lo_u16(r_ro)), (1, 0));
            assert_eq!(read_wstr_z(&rw_dst), wide_z("Read")[..4]);

            // Writing into PAGE_READONLY fails atomically (including straddling RW -> RO).
            let abcd = wide_z("ABCD");
            teb::set_last_error(0);
            assert_eq!(prefix_count(abcd.as_ptr(), 4, ro_page.cast::<u16>(), 4), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);

            ro_page.sub(4).cast::<u32>().write_unaligned(0xCAFE_BABE);
            teb::set_last_error(0);
            assert_eq!(prefix_count(abcd.as_ptr(), 4, ro_page.sub(4).cast::<u16>(), 4), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(ro_page.sub(4).cast::<u32>().read_unaligned(), 0xCAFE_BABE);

            // Two chars fit before RO, trailing NUL hits RO -> fails atomically.
            let ab = wide_z("AB");
            teb::set_last_error(0);
            assert_eq!(prefix_count(ab.as_ptr(), 2, ro_page.sub(4).cast::<u16>(), 2), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(ro_page.sub(4).cast::<u32>().read_unaligned(), 0xCAFE_BABE);

            // Odd unaligned write whose NUL straddles RW -> RO fails atomically.
            let single = wide_z("A");
            teb::set_last_error(0);
            assert_eq!(prefix_count(single.as_ptr(), 1, ro_page.sub(3).cast::<u16>(), 1), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(ro_page.sub(4).cast::<u32>().read_unaligned(), 0xCAFE_BABE);

            // Switch second page to PAGE_NOACCESS and test source bounds.
            assert_eq!(
                VirtualProtect(ro_page.cast::<c_void>(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );
            rw_dst.fill(0xBEEF);
            teb::set_last_error(0);
            assert_eq!(prefix_count(ro_page.cast_const().cast::<u16>(), 1, rw_dst.as_mut_ptr(), 4), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(rw_dst[0], 0xBEEF);

            // Source "A&" right before PAGE_NOACCESS: trailing '&' peek faults atomically.
            ro_page.sub(4).cast::<u16>().write_unaligned(b'A' as u16);
            ro_page.sub(2).cast::<u16>().write_unaligned(CH_PREFIX);
            teb::set_last_error(0);
            assert_eq!(
                prefix_count(ro_page.sub(4).cast_const().cast::<u16>(), 2, rw_dst.as_mut_ptr(), 4),
                0
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(rw_dst[0], 0xBEEF);

            assert_eq!(VirtualFree(pages.cast::<c_void>(), 0, MEM_RELEASE), TRUE);

            // 7. HeapAlloc exact-size bounds prevent over-read and over-write.
            let heap = GetProcessHeap();
            let h_src = HeapAlloc(heap, 0, 4).cast::<u16>();
            let h_dst = HeapAlloc(heap, 0, 4).cast::<u16>();
            assert!(!h_src.is_null() && !h_dst.is_null());
            h_src.write_unaligned(b'A' as u16);
            h_src.add(1).write_unaligned(b'B' as u16);
            h_dst.write_unaligned(0x1111);
            h_dst.add(1).write_unaligned(0x2222);

            teb::set_last_error(0);
            assert_eq!(prefix_count(h_src.cast_const(), 3, h_dst, 3), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(h_dst.read_unaligned(), 0x1111);

            // 2-char write + NUL needs 6 bytes > 4-byte HeapAlloc dst -> fails atomically.
            teb::set_last_error(0);
            assert_eq!(prefix_count(ab.as_ptr(), 2, h_dst, 2), 0);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(h_dst.read_unaligned(), 0x1111);
            assert_eq!(h_dst.add(1).read_unaligned(), 0x2222);

            assert_eq!(HeapFree(heap, 0, h_src.cast::<c_void>()), TRUE);
            assert_eq!(HeapFree(heap, 0, h_dst.cast::<c_void>()), TRUE);
        })
        .join()
        .unwrap();
    }
}
