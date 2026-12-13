//! Inline a non-faulting register leaf of a forward direct call. The
//! actual guest push and pop remain. Even a mismatched return must
//! dispatch to the value read from the stack.

use super::*;
use crate::emu::jit::{
    budget_light_enabled, g, pushpop_enabled, ras_enabled, stubs::ras_push, translate::Tr, T0, T1,
    T2, T3, XBUD,
};

#[derive(Clone, Copy)]
pub(in crate::emu::jit) struct Leaf {
    dst: u8,
    src: u8,
    wide: bool,
    disp: i64,
}

pub(in crate::emu::jit) unsafe fn analyze(
    bc: *mut BlockCache,
    p: &Prep,
    text: &[(usize, usize)],
) -> Option<Leaf> {
    let Term::Call(target) = p.term else {
        return None;
    };
    if p.host
        || p.target_host
        || target < end_ip(p)?
        || !budget_backedge_enabled()
        || !pushpop_enabled()
        || !ras_enabled()
    {
        return None;
    }
    // SAFETY: the owner of the immutable text holds the cache. The
    // direct call already records its target as a host assumption.
    let callee = unsafe { bounded::successor(bc, p.ops[0].ip, target, text) }?;
    if callee.k != 2 || !matches!(callee.term, Term::Ret) || callee.ops[1].imm != 0 {
        return None;
    }
    let op = callee.ops[0];
    let (src, disp) = match op.kind {
        fast::K_LEA if op.index == fast::RNONE => (op.base, op.disp),
        fast::K_MOV_RR => (op.r1, 0),
        _ => return None,
    };
    if !matches!(op.w, 32 | 64) || [src, op.r0].iter().any(|&reg| reg == 4 || reg >= 16) {
        return None;
    }
    Some(Leaf {
        dst: op.r0,
        src,
        wide: op.w == 64,
        disp,
    })
}

impl Leaf {
    /// Called immediately after the ordinary push, with the guest
    /// continuation in T0. A false result leaves a budget bailout to
    /// complete using the original shadow-stack push and native BL.
    pub(in crate::emu::jit) fn emit(self, tr: &mut Tr<'_>, fall: u64) -> bool {
        let short = (!budget_light_enabled()).then(|| {
            if tr.ops.len() != 1 {
                tr.a.add_imm(true, XBUD, XBUD, -2 * 8);
            }
            tr.a.tbnz(XBUD, 63)
        });
        tr.a.add_imm(self.wide, g(self.dst), g(self.src), self.disp);
        tr.lb_store_now(self.dst, 64);
        // Restore the saved stack pointer only after the pop load. This
        // breaks the chain of pre/post-index writebacks across calls.
        tr.a.ldr(64, T1, g(4), 0);
        tr.a.mov_rr(true, g(4), T3);
        tr.a.logic_rr(true, 2, T2, T1, T0, 0, 0);
        let mismatch = tr.a.cbnz(true, T2);
        let landing = tr.a.pos;
        tr.exit_to(fall);

        // Hot push/pop cancel only when the actual return address
        // matches. Recreate the usual pending frame before a RAS miss.
        tr.a.bind(mismatch);
        let adr = tr.a.adr(T2);
        tr.a.patch_adr(adr, landing);
        ras_push(&mut tr.a, T0, T2);
        tr.a.mov_rr(true, T0, T1);
        tr.a.b_to(tr.ras_miss);

        if let Some(low) = short {
            // The separate callee must handle its original RET side
            // exit. Refund the speculative debit before entering it.
            tr.a.bind(low);
            tr.a.add_imm(true, XBUD, XBUD, 2 * 8);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::emu::{exec_mem, jit::*, jit_tests::arena_alloc, BlockCache, Cpu};

    #[test]
    fn changed_leaf_return_dispatches_the_actual_stack_target() {
        // Model a stack slot changed between push and pop deterministically.
        // In the private, uninstalled instruction buffer only, source the
        // push from RDX. Leave the expected address and pop untouched.
        let guest = arena_alloc(512, 16);
        let ip = guest as u64;
        let bytes = [
            0x4c, 0x89, 0xc0, // mov rax,r8
            0xe8, 4, 0, 0, 0, // call ip+12
            0xcc, 0xcc, 0xcc, 0xcc, 0x48, 0x8d, 0x40, 3, 0xc3, // lea rax,[rax+3]; ret
        ];
        let len = (AOT_STUBS_BYTES + 0x7fff) & !0x3fff;
        let mut words = vec![0u32; len / 4];
        let mut bc = Box::new(BlockCache::new());
        let mut scratch = cache::TrScratch::new();
        scratch.aot_text.push((ip as usize, ip as usize + 512));
        let saved = test_knobs();
        test_set_knobs(TestKnobs {
            aot_opt: Some(true),
            budget_be: Some(true),
            budget_light: Some(false),
            ras: Some(true),
            pushpop: Some(true),
            ..saved
        });
        // SAFETY: guest and stub buffers both cover the complete inputs.
        let (stubs, mut block) = unsafe {
            core::ptr::write_bytes(guest, 0xcc, 512);
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), guest, bytes.len());
            let stubs = aot_emit_stubs(words.as_mut_ptr(), 0).unwrap();
            let block = aot_translate(
                &mut *bc,
                ip,
                AOT_STUBS_BYTES,
                0,
                &stubs,
                &mut Vec::new(),
                &mut scratch,
            )
            .unwrap();
            (stubs, block)
        };
        test_set_knobs(saved);
        let mut stores = [0u32; 2];
        let mut a = emit::Asm::new(stores.as_mut_ptr(), 0, stores.len());
        a.str_pre(T0, g(4), -8);
        a.str_pre(g(2), g(4), -8);
        let hot = &mut block.words[..block.main as usize];
        assert_eq!(hot.iter().filter(|&&w| w == stores[0]).count(), 1);
        *hot.iter_mut().find(|w| **w == stores[0]).unwrap() = stores[1];
        let first = AOT_STUBS_BYTES / 4;
        words[first..first + block.words.len()].copy_from_slice(&block.words);

        let mut cache = JitCache::new();
        let mut cpu = Cpu::new_zeroed();
        let mut stack = [0u64; 16];
        let rsp = stack.as_mut_ptr() as u64 + 64;
        cpu.rip = ip;
        cpu.gpr[2] = ip + 32;
        cpu.gpr[4] = rsp;
        cpu.gpr[8] = u64::MAX;
        // SAFETY: install the completed block once under W^X. Only guest
        // data is writable during execution, and no entry escapes the test.
        unsafe {
            let buf = exec_mem::alloc_jit(len).unwrap();
            exec_mem::jit_write_protect(false);
            core::ptr::copy_nonoverlapping(words.as_ptr(), buf.cast::<u32>(), words.len());
            exec_mem::jit_write_protect(true);
            exec_mem::icache_invalidate(buf, len);
            let enter = buf as usize + stubs[0] as usize * 4;
            let code = buf as usize + AOT_STUBS_BYTES;
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 32);
            exec_mem::free_jit(buf, len);
        }
        assert_eq!(cpu.rip, ip + 32);
        assert_eq!(cpu.gpr[0], 2);
        assert_eq!(cpu.gpr[4], rsp);
        assert_eq!(stack[7], ip + 32);
    }
}
