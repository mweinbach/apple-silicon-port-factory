//! An offline branch can land inside another translated block without
//! consulting the dispatcher. Signed text cannot be unlinked or patched, so
//! reject an affected module as a unit if any host/guest decision changes.

use std::sync::Arc;

use super::{host_now, HostCheckCtx};
use crate::emu::exec_mem::{StaticAotEntry, STATIC_AOT_FLAG_HOST_CALLABLE};
use crate::exe::VaDelta;

#[derive(Clone, Debug)]
pub(in crate::emu) struct StaticRouteChecks {
    extra: Arc<[(u64, bool)]>,
    // VA, expected host-callable, and whether this is a block entry.
    watch: Vec<(u64, bool, bool)>,
    seq: u64,
}

#[inline]
fn matches(va: u64, host: bool, entry: bool) -> bool {
    // A routed helper requires emulation even if the previous route also
    // classified the address as a host call.
    if host
        && entry
        && (crate::emu::is_routed_dll_chkstk(va)
            || crate::emu::is_routed_dll_stack_pos(va)
            || crate::emu::is_routed_regfile(va)
            || crate::emu::is_routed_dll_stub(va))
    {
        return false;
    }
    host_now(va) == host
}

impl StaticRouteChecks {
    pub(in crate::emu) fn new(extra: Arc<[(u64, bool)]>) -> Self {
        Self {
            extra,
            watch: Vec::new(),
            seq: 0,
        }
    }

    /// The loader verified the mapped module before accepting the descriptor.
    /// A structural change, a lost delta or an in-module hook requires a full
    /// check. For other changes only host, import and external targets can flip.
    pub(in crate::emu) fn validate(
        &mut self,
        base: usize,
        size: usize,
        entries: &[StaticAotEntry],
    ) -> Result<(), u64> {
        let (seq, _, _, delta) = crate::exe::va_delta_since(self.seq);
        if seq == self.seq {
            return Ok(());
        }
        let ctx = HostCheckCtx::snapshot();
        let full = match delta {
            VaDelta::Full => true,
            VaDelta::ChangedVas(vas) => vas
                .into_iter()
                .any(|va| ctx.range_affected_by_va(base, size, va)),
        };
        if full {
            let gate = ctx.range_gate(base, size);
            self.watch.clear();
            let primary = entries.iter().map(|e| {
                (
                    (base as u64).wrapping_add(u64::from(e.rva)),
                    (e.flags & STATIC_AOT_FLAG_HOST_CALLABLE) != 0,
                    true,
                )
            });
            let extra = self.extra.iter().map(|&(va, host)| (va, host, false));
            for (va, host, entry) in primary.chain(extra) {
                let in_module = (gate.m_lo..gate.m_hi).contains(&va);
                if entry && !in_module {
                    return Err(va);
                }
                // SAFETY: same mapped-image and IAT bounds as the disk AOT
                // checker. Never use the fast path on an external target.
                if in_module && unsafe { ctx.is_plain_guest_in_module(va, &gate) } {
                    if host {
                        return Err(va);
                    }
                    continue;
                }
                if !matches(va, host, entry) {
                    return Err(va);
                }
                if host || !in_module || unsafe { ctx.may_flip_on_external_va(va, &gate) } {
                    self.watch.push((va, host, entry));
                }
            }
        } else {
            for &(va, host, entry) in &self.watch {
                if !matches(va, host, entry) {
                    return Err(va);
                }
            }
        }
        self.seq = seq;
        Ok(())
    }
}
