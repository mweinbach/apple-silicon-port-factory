//! Restartable C11 character conversion. Microsoft's UCRT keeps these four
//! APIs UTF-8 even when LC_CTYPE selects a different Windows code page.
//!
//! Wine 12.0-rc2 dlls/ucrtbase/ucrtbase.spec lists them as stubs. The ABI is
//! declared by its public-domain include/msvcrt/uchar.h. State layout follows
//! the Windows SDK corecrt.h, not the older MSVCRT integer mbstate_t.

use super::errno::{self, EILSEQ};
use std::cell::Cell;
use std::ptr;
use std::thread::LocalKey;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MbState {
    value: u32,     // _Wchar
    width: u16,     // _Byte
    remaining: u16, // _State
}
const _: () = assert!(std::mem::size_of::<MbState>() == 8);

const INITIAL: MbState = MbState { value: 0, width: 0, remaining: 0 };
const TRAIL_SURROGATE: u16 = u16::MAX;
const INCOMPLETE: usize = usize::MAX - 1;
const SURROGATE: usize = usize::MAX - 2;

thread_local! {
    static READ16: Cell<MbState> = const { Cell::new(INITIAL) };
    static READ32: Cell<MbState> = const { Cell::new(INITIAL) };
    static WRITE16: Cell<MbState> = const { Cell::new(INITIAL) };
    static WRITE32: Cell<MbState> = const { Cell::new(INITIAL) };
}

// Never borrow guest storage as a Rust reference. The UCRT state is a value
// that may be copied, moved to an odd address and resumed in another buffer.
unsafe fn convert(
    guest: *mut MbState,
    implicit: &'static LocalKey<Cell<MbState>>,
    operation: impl FnOnce(&mut MbState) -> Result<usize, ()>,
) -> usize {
    let mut state = if guest.is_null() { implicit.get() } else { guest.read_unaligned() };
    let result = operation(&mut state).unwrap_or_else(|()| {
        state = INITIAL;
        errno::set(EILSEQ);
        usize::MAX
    });
    if guest.is_null() {
        implicit.set(state);
    } else {
        guest.write_unaligned(state);
    }
    result
}

unsafe fn encode(dst: *mut u8, value: u32, state: &mut MbState) -> Result<usize, ()> {
    *state = INITIAL;
    if dst.is_null() {
        // Equivalent to encoding the null character into private storage.
        return Ok(1);
    }
    let scalar = char::from_u32(value).ok_or(())?;
    let mut buf = [0u8; 4];
    let n = scalar.encode_utf8(&mut buf).len();
    ptr::copy_nonoverlapping(buf.as_ptr(), dst, n);
    Ok(n)
}

pub unsafe extern "win64" fn c32rtomb(dst: *mut u8, value: u32, ps: *mut MbState) -> usize {
    convert(ps, &WRITE32, |state| encode(dst, value, state))
}

pub unsafe extern "win64" fn c16rtomb(dst: *mut u8, unit: u16, ps: *mut MbState) -> usize {
    convert(ps, &WRITE16, |state| {
        let unit = if dst.is_null() { 0 } else { unit };
        if state.remaining != 0 || state.width != 0 {
            return Err(());
        }
        if state.value != 0 {
            // A saved high surrogate contributes the upper scalar bits and
            // the supplementary-plane offset. Only a low surrogate can follow.
            if !(0x10000..=0x10fc00).contains(&state.value)
                || state.value & 0x3ff != 0
                || !(0xdc00..=0xdfff).contains(&unit)
            {
                return Err(());
            }
            return encode(dst, state.value | u32::from(unit - 0xdc00), state);
        }
        if (0xd800..=0xdbff).contains(&unit) {
            state.value = 0x10000 + (u32::from(unit - 0xd800) << 10);
            return Ok(0);
        }
        encode(dst, unit.into(), state)
    })
}

// Returns the scalar and bytes consumed *in this call*, or None if more
// bytes are needed. Never read beyond the first character, even for SIZE_MAX.
unsafe fn decode(src: *const u8, n: usize, state: &mut MbState) -> Result<Option<(char, usize)>, ()> {
    if src.is_null() {
        // A synthetic NUL is not a legal UTF-8 continuation byte.
        if state.remaining != 0 {
            return Err(());
        }
        *state = INITIAL;
        return Ok(Some(('\0', 0)));
    }
    if n == 0 {
        return Ok(None);
    }
    let mut used = 0;
    if state.remaining == 0 {
        let lead = src.read_unaligned();
        if lead.is_ascii() {
            *state = INITIAL;
            return Ok(Some((char::from(lead), usize::from(lead != 0))));
        }
        // The width is part of the saved state. Overlong forms, surrogate
        // scalars and out-of-range values are rejected on completion.
        let width = lead.leading_ones() as u16;
        if !(2..=4).contains(&width) {
            return Err(());
        }
        *state = MbState { value: u32::from(lead & (0x7f >> width)), width, remaining: width - 1 };
        used = 1;
    } else {
        if !(2..=4).contains(&state.width) || state.remaining >= state.width {
            return Err(());
        }
        let bits = (7 - state.width) + 6 * (state.width - state.remaining - 1);
        if state.value >> bits != 0 {
            return Err(());
        }
    }
    while used < n && state.remaining > 0 {
        let byte = src.add(used).read_unaligned();
        if byte & 0xc0 != 0x80 {
            return Err(());
        }
        state.value = (state.value << 6) | u32::from(byte & 0x3f);
        state.remaining -= 1;
        used += 1;
    }
    if state.remaining != 0 {
        return Ok(None);
    }
    let scalar = char::from_u32(state.value).ok_or(())?;
    if scalar.len_utf8() != usize::from(state.width) {
        return Err(());
    }
    *state = INITIAL;
    Ok(Some((scalar, used)))
}

pub unsafe extern "win64" fn mbrtoc32(dst: *mut u32, src: *const u8, n: usize, ps: *mut MbState) -> usize {
    convert(ps, &READ32, |state| {
        let Some((scalar, used)) = decode(src, n, state)? else {
            return Ok(INCOMPLETE);
        };
        if !dst.is_null() && !src.is_null() {
            dst.write_unaligned(scalar as u32);
        }
        Ok(used)
    })
}

pub unsafe extern "win64" fn mbrtoc16(dst: *mut u16, src: *const u8, n: usize, ps: *mut MbState) -> usize {
    convert(ps, &READ16, |state| {
        let pending = state.remaining == TRAIL_SURROGATE;
        let (scalar, used) = if pending {
            if state.width != 0 || state.value <= 0xffff {
                return Err(());
            }
            let scalar = char::from_u32(state.value).ok_or(())?;
            *state = INITIAL;
            (scalar, SURROGATE)
        } else if let Some(result) = decode(src, n, state)? {
            result
        } else {
            return Ok(INCOMPLETE);
        };
        let mut pair = [0u16; 2];
        if scalar.encode_utf16(&mut pair).len() == 2 && !pending {
            state.value = scalar as u32;
            state.remaining = TRAIL_SURROGATE;
        }
        if !dst.is_null() && !src.is_null() {
            dst.write_unaligned(pair[usize::from(pending)]);
        }
        Ok(used)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_unaligned_state_resumes_with_only_the_new_byte_count() {
        unsafe {
            let bytes = [0xf0, 0x9f, 0x98, 0x80];
            let mut saved = [0xccu8; 10];
            let state = saved.as_mut_ptr().add(1).cast::<MbState>();
            state.write_unaligned(INITIAL);
            let mut output = [0xabu8; 6];
            let dst = output.as_mut_ptr().add(1).cast::<u32>();
            let saved_errno = errno::get();
            errno::set(123);
            assert_eq!(mbrtoc32(dst, bytes.as_ptr(), 0, state), INCOMPLETE);
            assert_eq!(state.read_unaligned(), INITIAL);
            assert_eq!(mbrtoc32(dst, bytes.as_ptr(), 2, state), INCOMPLETE);
            assert_eq!(saved, [0xcc, 31, 0, 0, 0, 4, 0, 2, 0, 0xcc]);
            assert_eq!(output, [0xab; 6]);
            let mut copy = state.read_unaligned();
            assert_eq!(mbrtoc32(dst, bytes.as_ptr().add(2), usize::MAX, &mut copy), 2);
            assert_eq!(output, [0xab, 0, 0xf6, 1, 0, 0xab]);
            assert_eq!(copy, INITIAL);
            assert_eq!(mbrtoc32(ptr::null_mut(), bytes.as_ptr().add(2), 1, state), INCOMPLETE);
            assert_eq!(mbrtoc32(dst, bytes.as_ptr().add(3), 1, state), 1);
            assert_eq!(dst.read_unaligned(), 0x1f600);
            assert_eq!(state.read_unaligned(), INITIAL);
            assert_eq!(mbrtoc32(dst, ptr::null(), 0, state), 0);
            assert_eq!(dst.read_unaligned(), 0x1f600);
            assert_eq!(mbrtoc32(dst, b"\0".as_ptr(), usize::MAX, state), 0);
            assert_eq!(dst.read_unaligned(), 0);
            assert_eq!(errno::get(), 123);
            errno::set(saved_errno);
        }
    }

    #[test]
    fn utf16_surrogate_pair_advances_input_once() {
        unsafe {
            let input = [0xf0, 0x9f, 0x98, 0x80, b'!'];
            let tail = input.as_ptr().add(4);
            let mut state = INITIAL;
            let mut output = [0xabu8; 4];
            let dst = output.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(mbrtoc16(dst, input.as_ptr(), 5, &mut state), 4);
            assert_eq!(dst.read_unaligned(), 0xd83d);
            assert_eq!(state, MbState { value: 0x1f600, width: 0, remaining: 0xffff });
            assert_eq!(mbrtoc16(dst, tail, 0, &mut state), SURROGATE);
            assert_eq!(dst.read_unaligned(), 0xde00);
            assert_eq!(state, INITIAL);
            assert_eq!(mbrtoc16(dst, tail, 1, &mut state), 1);
            assert_eq!(dst.read_unaligned(), b'!' as u16);
            assert_eq!(mbrtoc16(ptr::null_mut(), input.as_ptr(), 4, &mut state), 4);
            assert_eq!(mbrtoc16(ptr::null_mut(), tail, 1, &mut state), SURROGATE);
            assert_eq!(state, INITIAL);
            assert_eq!(mbrtoc16(dst, ptr::null(), 0, &mut state), 0);
            assert_eq!(output, [0xab, b'!', 0, 0xab]);
        }
    }

    #[test]
    fn encoders_require_well_formed_scalars_and_surrogate_pairs() {
        unsafe {
            let mut bytes = [0xabu8; 6];
            let dst = bytes.as_mut_ptr().add(1);
            let mut state = INITIAL;
            assert_eq!(c16rtomb(dst, 0xd83d, &mut state), 0);
            assert_eq!(state, MbState { value: 0x1f400, width: 0, remaining: 0 });
            assert_eq!(bytes, [0xab; 6]);
            assert_eq!(c16rtomb(dst, 0xde00, &mut state), 4);
            assert_eq!(bytes, [0xab, 0xf0, 0x9f, 0x98, 0x80, 0xab]);
            assert_eq!(state, INITIAL);
            assert_eq!(c16rtomb(dst, 0x20ac, &mut state), 3);
            assert_eq!(&bytes[1..4], b"\xe2\x82\xac");
            assert_eq!(c32rtomb(dst, 0x10ffff, &mut state), 4);
            assert_eq!(&bytes[1..5], b"\xf4\x8f\xbf\xbf");
            assert_eq!(c32rtomb(dst, 0, &mut state), 1);
            assert_eq!(bytes[1], 0);
            assert_eq!(c32rtomb(ptr::null_mut(), u32::MAX, &mut state), 1);
            assert_eq!(c16rtomb(ptr::null_mut(), 0xd800, &mut state), 1);
            assert_eq!(state, INITIAL);
            let saved_errno = errno::get();
            let before = bytes;
            for unit in [0xdc00, 0xdfff] {
                errno::set(0);
                assert_eq!(c16rtomb(dst, unit, &mut state), usize::MAX);
                assert_eq!(errno::get(), EILSEQ);
                assert_eq!(state, INITIAL);
            }
            for unit in [0, 0x41, 0xd800] {
                assert_eq!(c16rtomb(dst, 0xd800, &mut state), 0);
                assert_eq!(c16rtomb(dst, unit, &mut state), usize::MAX);
                assert_eq!(state, INITIAL);
            }
            for scalar in [0xd800, 0xdfff, 0x110000, u32::MAX] {
                errno::set(0);
                assert_eq!(c32rtomb(dst, scalar, &mut state), usize::MAX);
                assert_eq!(errno::get(), EILSEQ);
                assert_eq!(state, INITIAL);
            }
            assert_eq!(bytes, before);
            errno::set(saved_errno);
        }
    }

    #[test]
    fn malformed_utf8_does_not_touch_output_or_poison_the_next_call() {
        let invalid: &[&[u8]] = &[
            &[0x80],
            &[0xf8],
            &[0xc0, 0x80],
            &[0xe0, 0x80, 0x80],
            &[0xed, 0xa0, 0x80],
            &[0xf0, 0x80, 0x80, 0x80],
            &[0xf4, 0x90, 0x80, 0x80],
            &[0xe1, 0],
            &[0xe1, b'a'],
            &[0xf1, 0x80, 0xff],
        ];
        unsafe {
            let saved_errno = errno::get();
            let mut state = INITIAL;
            let mut cp = 0xccccccccu32;
            for bytes in invalid {
                errno::set(0);
                assert_eq!(mbrtoc32(&mut cp, bytes.as_ptr(), bytes.len(), &mut state), usize::MAX);
                assert_eq!(errno::get(), EILSEQ);
                assert_eq!(cp, 0xcccccccc);
                assert_eq!(state, INITIAL);
            }
            assert_eq!(mbrtoc32(&mut cp, [0xc3].as_ptr(), 1, &mut state), INCOMPLETE);
            assert_eq!(mbrtoc32(&mut cp, ptr::null(), 0, &mut state), usize::MAX);
            assert_eq!(cp, 0xcccccccc);
            assert_eq!(state, INITIAL);
            for mut bad in [
                MbState { value: 0, width: 1, remaining: 1 },
                MbState { value: 1, width: 4, remaining: 4 },
                MbState { value: u32::MAX, width: 4, remaining: 1 },
                MbState { value: 4, width: 0, remaining: 0xffff },
            ] {
                assert_eq!(mbrtoc16(ptr::null_mut(), b"\x80".as_ptr(), 1, &mut bad), usize::MAX);
                assert_eq!(bad, INITIAL);
            }
            assert_eq!(mbrtoc32(&mut cp, b"\xc3\xa9".as_ptr(), 2, &mut state), 2);
            assert_eq!(cp, 0xe9);
            errno::set(saved_errno);
        }
    }

    #[test]
    fn implicit_states_are_separate_for_each_thread_and_direction() {
        unsafe {
            let ps = ptr::null_mut();
            let mut buf = [0; 4];
            let mut unit = 0;
            let mut scalar = 0;
            assert_eq!(mbrtoc16(&mut unit, b"\xf0\x9f".as_ptr(), 2, ps), INCOMPLETE);
            assert_eq!(mbrtoc32(&mut scalar, b"\xe2".as_ptr(), 1, ps), INCOMPLETE);
            assert_eq!(c16rtomb(buf.as_mut_ptr(), 0xd83d, ps), 0);
            std::thread::spawn(|| {
                let mut dst = [0; 4];
                assert_eq!(mbrtoc16(ptr::null_mut(), b"A".as_ptr(), 1, ptr::null_mut()), 1);
                assert_eq!(mbrtoc32(ptr::null_mut(), b"B".as_ptr(), 1, ptr::null_mut()), 1);
                assert_eq!(c16rtomb(dst.as_mut_ptr(), 0x43, ptr::null_mut()), 1);
                assert_eq!(dst[0], b'C');
            })
            .join()
            .unwrap();
            assert_eq!(mbrtoc32(&mut scalar, b"\x82\xac".as_ptr(), 2, ps), 2);
            assert_eq!(scalar, 0x20ac);
            assert_eq!(mbrtoc16(&mut unit, b"\x98\x80".as_ptr(), 2, ps), 2);
            assert_eq!(unit, 0xd83d);
            assert_eq!(mbrtoc16(&mut unit, b"Z".as_ptr(), 1, ps), SURROGATE);
            assert_eq!(unit, 0xde00);
            assert_eq!(c16rtomb(buf.as_mut_ptr(), 0xde00, ps), 4);
            assert_eq!(buf, [0xf0, 0x9f, 0x98, 0x80]);
        }
    }

    #[test]
    fn registrations_have_c11_character_widths() {
        let enc16: unsafe extern "win64" fn(*mut u8, u16, *mut MbState) -> usize = c16rtomb;
        let enc32: unsafe extern "win64" fn(*mut u8, u32, *mut MbState) -> usize = c32rtomb;
        let dec16: unsafe extern "win64" fn(*mut u16, *const u8, usize, *mut MbState) -> usize = mbrtoc16;
        let dec32: unsafe extern "win64" fn(*mut u32, *const u8, usize, *mut MbState) -> usize = mbrtoc32;
        for (name, address) in [
            ("c16rtomb", enc16 as *const ()),
            ("c32rtomb", enc32 as *const ()),
            ("mbrtoc16", dec16 as *const ()),
            ("mbrtoc32", dec32 as *const ()),
        ] {
            assert_eq!(crate::lookup("ucrtbase.dll", name), Some(address));
        }
    }
}
