//! Exact, short, independently enterable successors for native AOT regions.

use super::*;

const MAX_OPS: usize = 6;

pub(super) struct Block {
    pub(super) ops: [FastOp; MAX_OPS],
    pub(super) k: usize,
    pub(super) term: Term,
}

/// Read only forward successors inside the same immutable text mapping.
/// Decode an exact, bounded slice here. The general block cache assumes
/// space for 32 maximally long instructions, even at the end of a section.
pub(super) unsafe fn successor(
    bc: *mut BlockCache,
    root: u64,
    addr: u64,
    text: &[(usize, usize)],
) -> Option<Block> {
    use iced_x86::{Decoder, DecoderOptions, FlowControl};

    let mapped = to_mapped_addr(root);
    let &(_, hi) = text.iter().find(|&&(lo, hi)| (lo..hi).contains(&mapped))?;
    let next = mapped.checked_add(usize::try_from(addr.checked_sub(root)?).ok()?)?;
    let span = hi.checked_sub(next)?.min(MAX_OPS * 15);
    if span == 0
        || to_mapped_addr(addr) != next
        || to_mapped_addr(addr.checked_add(span as u64 - 1)?) != next + span - 1
        || !win32_rt::kernel32::memory::is_speculative_read_safe(next, span)
        || mem::jit_overlaps(mapped, next + span)
        || crate::emu::jit::is_chkstk(addr)
        || unsafe { resolved_host(bc, addr) }
    {
        return None;
    }
    // SAFETY: the caller holds the module mapping. Check the complete
    // slice before creating it, and reject any truncated last instruction.
    let bytes = unsafe { core::slice::from_raw_parts(next as *const u8, span) };
    let mut decoder = Decoder::with_ip(64, bytes, addr, DecoderOptions::NONE);
    let mut ops = [FastOp::default(); MAX_OPS];
    for i in 0..MAX_OPS {
        let ins = decoder.decode();
        if ins.is_invalid() {
            return None;
        }
        ops[i] = fast::lower(&ins);
        if ins.flow_control() != FlowControl::Next {
            let k = i + 1;
            fast::fuse(&mut ops[..k]);
            let term = crate::emu::jit::translate::classify(&ops[..k]);
            return Some(Block { ops, k, term });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_successors_stop_at_text_end_and_record_resolution() {
        let mut cache = Box::new(BlockCache::new());
        let mut code = [0xccu8; 40];
        code[4..9].copy_from_slice(&[0x83, 0xe9, 1, 0x75, 0xf7]);
        let start = code.as_ptr() as usize;
        let root = start as u64;
        RESOLVE_REC.with(|r| *r.borrow_mut() = Some(Vec::new()));
        // SAFETY: all trial text ranges are slices of the live array above.
        let mut read =
            |size| unsafe { successor(&mut *cache, root, root + 4, &[(start, start + size)]) };
        for size in 0..9 {
            assert!(read(size).is_none(), "{size}");
        }
        let block = read(9).unwrap();
        assert_eq!(block.k, 2);
        assert!(matches!(block.term, Term::Jcc { cc: 6, target, .. } if target == root));
        let deps = RESOLVE_REC.with(|r| r.borrow_mut().take().unwrap());
        assert_eq!(deps, [(root + 4, false)]);
    }
}
