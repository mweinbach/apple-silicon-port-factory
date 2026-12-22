//! Block translator core (`Tr`), flag/liveness state, memory access emission, and inline host calls.

mod atomics;
mod integer;
mod packed_fp;
mod packed_power;
mod recurrence;
mod unroll;

use super::aot::AotReloc;
use super::cache::TrScratch;
use super::emit::{enc_logic_imm, Asm};
use super::lazy::{Edges, PF_NONE};
use super::x87::{X87Cold, FCMOV_CC};
use super::xmm::{xmm_class, ColdNan, XClass};
use super::*;
use crate::emu::fast::{self, FastOp, RNONE};
use crate::emu::features::{host, HostFeatures};
use crate::emu::{mem, BLK_MAX_INSNS};

pub(in crate::emu) fn supported(op: &FastOp) -> bool {
    use fast::*;
    match op.kind {
        K_VAES_RR | K_VAES_RM => return host().has(HostFeatures::AES),
        K_VSHA_RR | K_VSHA_RM => {
            return host().has(if op.x & 63 < 4 { HostFeatures::SHA1 } else { HostFeatures::SHA256 })
        }
        K_VINT_RR | K_VINT_RM if op.x & 63 == VI_PCLMULQDQ => return host().has(HostFeatures::PMULL),
        K_BMI_RR | K_BMI_RM if op.x & 63 == 13 => return host().has(HostFeatures::CRC32),
        _ => {}
    }
    matches!(
        op.kind,
        K_NOP
            | K_MOV_RR
            | K_MOV_RM
            | K_MOV_MR
            | K_MOV_RI
            | K_MOV_MI
            | K_MOVZX_RR
            | K_MOVZX_RM
            | K_MOVSX_RR
            | K_MOVSX_RM
            | K_LEA
            | K_ALU_RR
            | K_ALU_RI
            | K_ALU_RM
            | K_ALU_MR
            | K_ALU_MI
            | K_INC_R
            | K_DEC_R
            | K_SHIFT_RI
            | K_SHIFT_RCL
            | K_PUSH_R
            | K_POP_R
            | K_RET
            | K_JCC
            | K_JMP
            | K_CMOV_RR
            | K_CMOV_RM
            | K_SETCC_R
            | K_CALL
            | K_CALL_M
            | K_CALL_R
            | K_JMP_M
            | K_JMP_R
            | K_CMPJ_RR
            | K_CMPJ_RI
            | K_CMPJ_RM
            | K_VSHUF_RR..=K_MMX_MISC
            | K_X87
            | K_AVX512
    )
}

#[derive(Clone, Copy)]
pub(in crate::emu) enum Term {
    /// Straight-line code continues at this IP.
    Fall(u64),
    Jcc { cc: u8, target: u64, fall: u64, near: bool },
    /// Fused `ucomiss/comiss + jp/jnp t1; je/jne t2; fall2`.
    JccPair { cc1: u8, t1: u64, cc2: u8, t2: u64, fall2: u64 },
    Loop { sub: u8, target: u64, fall: u64 },
    Jmp(u64),
    Call(u64),
    CallR,
    CallM,
    JmpR,
    JmpM,
    Ret,
}

pub(super) fn classify(ops: &[FastOp]) -> Term {
    use fast::*;
    let last = ops[ops.len() - 1];
    let next = last.ip.wrapping_add(last.len as u64);
    match last.kind {
        K_JCC => Term::Jcc { cc: last.x & 0x3F, target: last.imm, fall: next, near: last.len > 2 },
        K_LOOP => Term::Loop { sub: last.x & 0x3F, target: last.imm, fall: next },
        K_JMP => Term::Jmp(last.imm),
        K_CALL => Term::Call(last.imm),
        K_CALL_R => Term::CallR,
        K_CALL_M => Term::CallM,
        K_JMP_R => Term::JmpR,
        K_JMP_M => Term::JmpM,
        K_RET => Term::Ret,
        _ => Term::Fall(next),
    }
}

/// Which x86 flags the host NZCV currently encodes, and how.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Src {
    None,
    /// `subs`-style: C = !CF.
    Sub,
    /// `adds`-style: C = CF.
    Add,
    /// Logic op: CF = OF = 0.
    Logic,
    /// inc/dec: N, Z, V valid; CF is not in NZCV.
    IncDec,
    /// `fcmp` (`comiss`/`ucomiss`/`comisd`/`ucomisd`): CF = LT, ZF = EQ | VS, PF = VS, SF = OF = 0.
    Fcmp,
}

#[derive(Clone, Copy)]
pub(super) struct FlagState {
    pub(super) src: Src,
    /// Flags (subset of FNZCV) currently valid in host NZCV.
    pub(super) host: u8,
    /// Flags currently valid in the `Cpu` flag bytes.
    pub(super) mem: u8,
}

pub(super) enum Cond {
    Host(u32),
    /// Boolean in a register; `inv` = branch/select on zero.
    Reg(u32, bool),
    Const(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Chk {
    /// Range + alignment.
    Full,
    /// Alignment only (address already range-checked).
    Align,
    /// rsp-relative stack access (push/pop/call, `[rsp+disp]`): like `Align`, but with
    /// `AW2_JIT_STACK_TSO=0` a plain `ldr`/`str` without acquire/release or alignment check.
    Stack,
    /// Inside read-only image data (`AW2_JIT_RO_PLAIN`): the address is valid and the data
    /// never changes, so loads are a plain `ldr` (no range/alignment check, no acquire);
    /// stores (never expected) are treated like `Align`.
    Ro,
    /// Translation-time constant address (absolute / rip-relative operand) inside
    /// `[0x10000, 2^47)` (`AW2_JIT_MEMCHK` bit 1): no range check; carries the low 4 bits
    /// (`addr & 15`) so natural alignment (`& (bytes - 1)`) and 16-byte granule crossing
    /// (`align16 + bytes > 16`) are resolved statically at translation time.
    Abs(u8),
}

#[cfg(test)]
std::thread_local! {
    /// Test-only override for `PORT_JIT_STACK_TSO` on this thread.
    pub(in crate::emu) static TEST_STACK_TSO: core::cell::Cell<Option<bool>> = const { core::cell::Cell::new(None) };
}

/// `PORT_JIT_STACK_TSO` / `AW2_JIT_STACK_TSO` (default 0 in production, 1 in unit tests):
/// TSO ordering (`ldapr`/`stlr`) for rsp-relative stack accesses in translated code.
/// Stack slots are thread-private (and any cross-thread publication happens through a heap/
/// global release store or syscall), matching `push`/`pop` (`AW2_JIT_PUSHPOP`). Set `=1`
/// for strict acquire/release ordering on `[rsp+disp]`.
pub(super) fn stack_tso() -> bool {
    #[cfg(test)]
    {
        if let Some(v) = TEST_STACK_TSO.with(|c| c.get()) {
            return v;
        }
        if let Ok(s) = std::env::var("PORT_JIT_STACK_TSO").or_else(|_| std::env::var("AW2_JIT_STACK_TSO")) {
            return s.trim() != "0";
        }
        return true;
    }
    #[cfg(not(test))]
    {
        static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *V.get_or_init(|| {
            let on = std::env::var("PORT_JIT_STACK_TSO")
                .or_else(|_| std::env::var("AW2_JIT_STACK_TSO"))
                .map_or(false, |s| s.trim() != "0");
            log::info!("emu jit: stack TSO {}", if on { "on" } else { "off (plain [rsp+disp])" });
            on
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SysColdKind {
    /// `#GP(0)` at `ops[k].ip` (`xgetbv` with `ecx != 0`, `ldmxcsr` with reserved bits set).
    FaultGp,
    /// Non-AFP `ldmxcsr` installed mixed FTZ/DAZ (`Cpu::jx.mxcsr` written; `T1` holds target FPCR).
    SoftFlushExit,
    /// `jit_helper_xstate` returned non-zero (`1` = soft_flush exit at next_ip, `2` = fault).
    XstateAbnormal,
}

pub(super) struct SysCold {
    pub(super) fix: usize,
    pub(super) k: usize,
    pub(super) kind: SysColdKind,
    pub(super) fs: FlagState,
    pub(super) lb: [u8; 16],
    pub(super) xd: u16,
    pub(super) pf: u8,
    pub(super) ymm_dirty_pending: u16,
}

/// Out-of-line split-lock shard-spinlock slow path for `K_ATOMIC` ops crossing a 16-byte granule.
pub(super) struct AtomicCold {
    pub(super) fix: usize,
    pub(super) back: usize,
    pub(super) sub: u8,
    pub(super) wb: u32,
    /// LSE source, still live at the split before either path writes the result.
    pub(super) src: u32,
}

/// Out-of-line `MXCSR.DAZ` denormal-flush tail for one or two `min`/`max` result registers.
pub(super) struct DenormCold {
    pub(super) fix: usize,
    pub(super) back: usize,
    pub(super) reg: u32,
    pub(super) reg2: Option<u32>,
    pub(super) double: bool,
}

pub(super) struct SideExit {
    pub(super) fix: usize,
    pub(super) k: usize,
    pub(super) fs: FlagState,
    pub(super) lb: [u8; 16],
    /// Dirty cached XMM registers (`AW2_JIT_XMMREG`) to store before leaving.
    pub(super) xd: u16,
    /// Pending parity byte (`Tr::pf`).
    pub(super) pf: u8,
    /// Pending `ymm_dirty` bits written earlier in this block (not yet flushed to `Cpu::jx.ymm_dirty`).
    pub(super) ymm_dirty_pending: u16,
    /// Static x87 TOP state at this side exit (flushed before leaving to interpreter).
    pub(super) x87_top_known: Option<u8>,
    pub(super) x87_top_dirty: bool,
    pub(super) x87_sw_top_dirty: bool,
    /// Deferred zero-branch `(host_reg, is_64bit)` whose `ZF` must be materialized on exit.
    pub(super) zero_branch: Option<(u32, bool)>,
}

pub(super) struct SlowMem {
    pub(super) fix: usize,
    pub(super) back: usize,
    pub(super) ld: bool,
    pub(super) reg: u32,
    pub(super) addr: u32,
    pub(super) bits: u32,
    /// Side exit to take if the range check fails (None: range already known good).
    pub(super) exit: Option<usize>,
    /// Range-check `addr + lo` instead of `addr` (lead of a base-register group, `<= 0`).
    pub(super) lo: i32,
}

/// Out-of-line 2-way inline-cache miss / plain-dispatch / budget / RAS-miss tails for indirect branches.
#[derive(Clone, Copy)]
pub(super) enum IcCold {
    /// Indirect `jmp` or non-RAS `ret`: probes way 1 at `[XA, #16]`, dispatches cached `DF_PLAIN`/fast
    /// entries via `plain_stub` (`Some(plain_jmp_ic)` for `jmp`, `None` for `ret`), else populates via `lookup_stub`.
    Branch {
        miss_ne: usize,
        miss_tag: Option<usize>,
        hot_hit: usize,
        bud_fix: Option<usize>,
        lookup_stub: usize,
        plain_stub: Option<usize>,
    },
    /// Indirect `call`: probe way 1 out of line only if the hot path
    /// checked a single target. Both layouts share the lookup miss.
    Call {
        miss_ne: usize,
        hot_hit: Option<usize>,
        bud_fix: Option<usize>,
        unal_fix: Option<usize>,
        hot_landing: Option<usize>,
    },
    /// RAS-enabled `ret` miss: loads `&ic_table[slot_idx]` into `T4` and branches to `ras_miss_ic`.
    RetRasMiss {
        miss_fix: usize,
        slot_idx: u32,
    },
}

/// Region within a translated block's native ARM64 code.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeSpanSection {
    /// Hot main path (`[0, block.main * 4)`).
    Hot = 0,
    /// Cold out-of-line path (`[0, (block.words - block.main) * 4)` relative to `block.cold_off`).
    Cold = 1,
}

impl NativeSpanSection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "hot",
            Self::Cold => "cold",
        }
    }
}

/// Semantic role of a native ARM64 code span within a translated block.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeSpanKind {
    /// Block entry prologue (budget check, lazy XMM reload / YMM zero check).
    Prologue = 0,
    /// Body guest instruction(s) (`guest_count >= 1`, `> 1` when paired e.g. push/pop or mov pair).
    GuestOp = 1,
    /// Block epilogue (XMM barrier, ymm_dirty/x87 flush, backedge budget test) before terminator.
    Epilogue = 2,
    /// Block terminator (`Jcc`, `JccPair`, `Loop`, `Jmp`, `Call`, `Ret`, `Fall`).
    Terminator = 3,
    /// Out-of-line slow path or shared block-local helper trampoline.
    ColdPath = 4,
    /// Literal pool data words (`[cold_code_end, words)`).
    LiteralPool = 5,
}

impl NativeSpanKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prologue => "prologue",
            Self::GuestOp => "guest_op",
            Self::Epilogue => "epilogue",
            Self::Terminator => "terminator",
            Self::ColdPath => "cold_path",
            Self::LiteralPool => "literal_pool",
        }
    }
}

/// One contiguous native ARM64 byte range `[start_byte, end_byte)` within a translated
/// block's hot or cold section, mapped back to its guest instruction IP/length/op index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeInsnSpan {
    pub section: NativeSpanSection,
    pub kind: NativeSpanKind,
    /// Byte offset from the start of the block's hot (or cold) section.
    pub start_byte: u32,
    /// Exclusive byte offset from the start of the block's hot (or cold) section.
    pub end_byte: u32,
    /// Guest instruction virtual address (`0` for shared helpers and literal pool data).
    pub guest_ip: u64,
    /// Guest instruction byte length (combined length when `guest_count > 1`).
    pub guest_len: u16,
    /// Index `k` into the block's `ops[0..guest]` (`u16::MAX` when not op-specific).
    pub op_index: u16,
    /// Number of guest instructions covered (`1` normal, `2` paired/fused, `0` prologue/epilogue/litpool).
    pub guest_count: u8,
}

pub(super) struct Tr<'a> {
    pub(super) opt: u8,
    pub(super) a: Asm,
    pub(super) ops: &'a [FastOp],
    /// `live[k]`: flags live before op `k`; `live[ops.len()]` = live-out.
    pub(super) live: [u8; BLK_MAX_INSNS + 1],
    pub(super) fs: FlagState,
    pub(super) lb: [u8; 16],
    pub(super) side_exits: Vec<SideExit>,
    pub(super) slow: Vec<SlowMem>,
    pub(super) links: Vec<(usize, u64)>,
    /// Hot conditional branches `(cond_site, target)` emitted with a cold `b` trampoline.
    pub(super) cond_links: Vec<(usize, u64)>,
    /// Pairs `(cold_b_site, hot_cond_site)` recorded when materializing `cond_links`.
    pub(super) link_conds: Vec<(usize, usize)>,
    /// Word offset right before the literal pool (`emit_lits`); set at the end of `translate`.
    pub(super) cold_code_end: usize,
    pub(super) exit: usize,
    pub(super) lookup_rip: usize,
    pub(super) lookup_jmp: usize,
    pub(super) lookup_call: usize,
    pub(super) lookup_rip_ic: usize,
    pub(super) lookup_jmp_ic: usize,
    pub(super) lookup_call_ic: usize,
    pub(super) plain_call_ic: usize,
    pub(super) plain_jmp_ic: usize,
    pub(super) ras_miss_ic: usize,
    /// See `JitCache::host_xfer`.
    pub(super) host_xfer: usize,
    /// Shared XMM spill/reload stubs (0 when `PORT_JIT_XMM_PIN=0`) and `clear_ymm_hi` stub.
    pub(super) spill_xmm: usize,
    pub(super) reload_xmm: usize,
    pub(super) clear_ymm_hi: usize,
    pub(super) rdtsc_slow: usize,
    pub(super) rdtscp_slow: usize,
    /// Static terminator target needs host dispatch (or is 0 / `__chkstk`).
    pub(super) target_host: bool,
    /// Register-only callee proved inside the current immutable AOT text.
    pub(super) inline_leaf: Option<region::leaf::Leaf>,
    /// Immutable bounds of a private read/write PE section, when proved.
    pub(super) aot_ram: Option<(usize, usize)>,
    /// Optional PE `IMAGE_VOLATILE_METADATA` table for the module containing this block
    /// (`PORT_JIT_VOLATILE_META=1`), enabling safe TSO elision for non-volatile accesses
    /// inside compiler-certified covered ranges.
    pub(super) vol_meta: Option<std::sync::Arc<crate::emu::aot::ModuleVolatileMeta>>,
    /// True when this block contains an IP recorded as crossing a 16-byte granule under `FEAT_LSE2`,
    /// forcing inline alignment checks even when `PORT_JIT_LSE2_TRAP=1`.
    pub(super) block_lse2_unaligned: bool,
    /// `JitCache::ras_miss`: non-zero = shadow return-address stack on (`AW2_JIT_RAS`).
    pub(super) ras_miss: usize,
    /// Guest GPRs each op may write (`gpr_writes`; all zero unless `has_wr` is set).
    pub(super) wr: [u16; BLK_MAX_INSNS],
    /// True when `wr` was populated by `prep_block_with` (false in synthetic unit-test `Prep`s).
    pub(super) has_wr: bool,
    /// Bitmask of guest GPRs currently known to point within the current thread's stack frame
    /// (always includes bit 4 = `rsp`; tracks MSVC frame-pointer aliases like `mov rax, rsp`).
    pub(super) rsp_alias: u16,
    /// Base-register check groups (`AW2_JIT_MEMCHK` bit 2), see [`Tr::plan_groups`].
    pub(super) grp: [Grp; BLK_MAX_INSNS],
    /// Groups whose lead range check has been emitted (bit = group id).
    pub(super) grp_ok: u64,
    /// Op whose first range-checked access already took its group role.
    pub(super) grp_k: usize,
    /// Number of ops before the terminator (all of them for `Term::Fall`).
    pub(super) body: usize,
    /// Following ops already translated together with the current one (push/pop pairs).
    pub(super) skip: usize,
    /// rsp is known 8-aligned here (tested in this block and only moved by multiples of 8).
    pub(super) rsp_al: bool,
    /// `AW2_JIT_XMMREG` (see `xmm.rs`).
    pub(super) xon: bool,
    /// `PORT_JIT_XMM_PIN` (see `xmm.rs`): `xmm0..15` pinned in `v16..v31`.
    pub(super) xpin: bool,
    /// Bitmask of `Cpu::ymm_hi[0..16]` known zero at the current translation point.
    pub(super) ymm_clean: u16,
    /// Bitmask of `Avx512State::zmm_hi[0..16]` known zero at the current translation point.
    pub(super) zmm_clean: u16,
    /// Bitmask of `ymm_hi[0..16]` written by 256-bit ops in this block whose `Cpu::jx.ymm_dirty`
    /// and `XBUD` bit-0 update is coalesced until block exit / `vzeroupper` / side exit.
    pub(super) ymm_dirty_pending: u16,
    /// True once any op in this block writes a 256-bit YMM register (setting `XBUD` bit 0).
    pub(super) ymm_dirty_written: bool,
    /// True once an inline `plain_call` is emitted (may leave `XBUD` bit 2 set).
    pub(super) plain_call_emitted: bool,
    /// Deferred cold call to `reload_xmm` when `xpin` is active and this block executes vector/XMM
    /// instructions while `XBUD` bit 2 (`xmm_spilled`) may be 1: `Some((tbnz_site, resume_pos))`.
    pub(super) xmm_reload_cold: Option<(usize, usize)>,
    /// First integer host call after vector work. Later calls fall through.
    pub(super) plain_spill_cold: Option<(usize, usize)>,
    /// Deferred cold calls to `clear_ymm_hi`: `(tbnz_site, resume_pos, (zmm_mask << 16) | ymm_mask)`.
    pub(super) ymm_colds: Vec<(usize, usize, u32)>,
    /// Deferred cold unaligned-fallback paths for 128/256-bit `stlur` vector stores:
    /// `(cbnz_site, resume_pos, base_reg, off, v_lo, v_hi)`.
    pub(super) vec_st_colds: Vec<(usize, usize, u32, i32, u32, Option<u32>)>,
    /// (branch to fallback, resume after counter sample, ordered read).
    pub(super) tsc_colds: Vec<(usize, usize, bool)>,
    /// Deferred cold paths for system/state ops (`#GP(0)`, non-AFP `ldmxcsr`, XSTATE abnormal exit).
    pub(super) sys_colds: Vec<SysCold>,
    /// Deferred cold split-lock slow paths for `K_ATOMIC` ops crossing a 16-byte granule.
    pub(super) atomic_colds: Vec<AtomicCold>,
    /// Deferred cold paths for per-site indirect-branch inline caches.
    pub(super) ic_colds: Vec<IcCold>,
    /// Bitmasks of guest `xmm0..15` whose upper bits `[127:32]` / `[127:64]` are known 0.
    pub(super) xmm_hi32_zero: u16,
    pub(super) xmm_hi64_zero: u16,
    /// At exactly this emission position, v2 also contains the low lane
    /// of the named XMM register, at the indicated precision.
    pub(super) scalar_result: Option<(usize, u32, bool)>,
    /// `xmm_hi32_live[k]` / `xmm_hi64_live[k]`: guest `xmm0..15` whose bits `[127:32]` /
    /// `[127:64]` may be read at/after op `k`.
    pub(super) xmm_hi32_live: [u16; BLK_MAX_INSNS + 1],
    pub(super) xmm_hi64_live: [u16; BLK_MAX_INSNS + 1],
    /// Single-entry address cache for `XA` (`x16`): `Some((base, idx, scale, hi_disp))`.
    pub(super) xa_key: Option<(u8, u8, u8, i64)>,
    /// Set by `try_batch_epilogue` when `T0` (`x0`) and RAS `(x1, x2)` are already preloaded for `Term::Ret`.
    pub(super) ret_preloaded: bool,
    /// True when the block ends in `Term::Ret` with `imm == 0`.
    pub(super) term_is_plain_ret: bool,
    /// True when the terminator is `Term::Jcc { cc: 5 | 6, .. }` with `live_out == 0`,
    /// allowing trailing `test r, r` / `cmp r, 0` -> `cbz`/`cbnz` (including backedges: the
    /// cold pre-terminator budget `SideExit` materializes `ZF` from `zero_branch` when needed).
    pub(super) term_zero_jcc: bool,
    /// Fused zero-branch operand `(host_reg, is_64bit)` set by trailing `test r, r` / `cmp r, 0`.
    pub(super) zero_branch: Option<(u32, bool)>,
    /// Live-out flags for the block's terminator.
    pub(super) term_live_out: u8,
    /// Whether this block decremented `XBUD` at entry (`PORT_JIT_BUDGET_LIGHT`).
    pub(super) bud_dec: bool,
    /// Guest instructions charged by this block under the active budget policy.
    pub(super) budget_len: usize,
    /// `PORT_JIT_FAST_NAN`: native IEEE-754 ARM64 FP without per-op x86 NaN checks.
    pub(super) fast_nan: bool,
    /// `PORT_JIT_LAST_BITS`: maintain `Cpu::last_bits` for `DF_GAME_REPL` hooks.
    pub(super) lb_on: bool,
    /// Guest XMM registers with a valid copy in their cache register `v(16 + i)`.
    pub(super) xv: u16,
    /// Cached guest XMM registers newer than `Cpu::xmm`.
    pub(super) xd: u16,
    /// Out-of-line NaN fixups.
    pub(super) cold: Vec<ColdNan>,
    /// Out-of-line `MXCSR.DAZ` denormal-flush tails for `min`/`max` results.
    pub(super) denorm_colds: Vec<DenormCold>,
    /// Static x87 TOP tracking within the block (`None` = dynamic from `X87State::top`).
    pub(super) x87_top_known: Option<u8>,
    /// True when `x87_top_known` is newer than `X87State::top` in memory.
    pub(super) x87_top_dirty: bool,
    /// True when `X87State::sw[13:11]` needs to be synced with `top`.
    pub(super) x87_sw_top_dirty: bool,
    /// Deferred out-of-line x87 soft-float80 / exception / transcendental stubs.
    pub(super) x87_colds: Vec<X87Cold>,
    /// Sites of `bl x87_trampoline` to be patched once the block-local trampoline is emitted.
    pub(super) x87_tramp_calls: Vec<usize>,
    /// Sites of `bl avx512_trampoline` to be patched once the block-local trampoline is emitted.
    pub(super) avx512_tramp_calls: Vec<usize>,
    /// `AW2_JIT_RETLIT`.
    pub(super) retlit: bool,
    /// `ldr` literal sites and their values (pool emitted after the out-of-line code).
    pub(super) lits: Vec<(usize, u64)>,
    /// 16-byte `ldr qt, <literal>` sites `(site_word, lo64, hi64)` (16B-aligned pool).
    pub(super) lits128: Vec<(usize, u64, u64)>,
    /// Reusable deduplication pools for `emit_lits`.
    pub(super) pool: Vec<(u64, usize)>,
    pub(super) pool128: Vec<(u64, u64, usize)>,
    /// `AW2_JIT_FLAGLAZY` (see `lazy.rs`).
    pub(super) lazy: bool,
    /// Per-edge successor flag needs and `last_bits` kills.
    pub(super) edge: Edges,
    /// Pending parity byte: guest GPR whose low byte is `Cpu::pfv` but not stored yet
    /// (`PF_NONE`: nothing pending).
    pub(super) pf: u8,
    /// AOT emission mode (`new_tr`): host function pointers always come from the literal
    /// pool (one private slot each) and are recorded in `relocs`.
    pub(super) aot: bool,
    /// Emit `adrp; ldr` GOT relocations (`RELOC_GOT_FLAG`) for static signed Mach-O `.aot.o`.
    pub(super) static_got: bool,
    /// AOT mode: relocated `ldr` literal sites `(site, value, relocation)` (host function
    /// pointers and import-slot values; `AotReloc::word` is set by `emit_lits`).
    pub(super) rlits: Vec<(usize, u64, AotReloc)>,
    /// AOT mode: relocated pool slots (filled by `emit_lits`).
    pub(super) relocs: Vec<AotReloc>,
    /// Opt-in native PC range -> guest instruction span recorder (`None` on all normal paths).
    pub(super) pc_map: Option<Vec<NativeInsnSpan>>,
}

/// Role of an op's memory operand in a base-register check group: accesses `[b+disp]` off
/// the same base register `b`, not written in between, with all displacements within
/// 4 KiB. The lead's range check covers `b + min(disp)`, so `b + disp` of every member lies
/// in `[0x10000, 2^47 + 0x11000)` — exact at the low end; the high end only adds 4 KiB to
/// the existing check's 64 KiB of never-mapped slack above 2^47.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Grp {
    None,
    /// First access: range-check `a + lo` (`lo` = lowest displacement - own, `<= 0`).
    Lead { lo: i16, id: u8 },
    /// Range already checked by the lead of group `id` (only if that check was emitted).
    Member { id: u8 },
}

/// `(reads, kills)` flag sets of a fast op.
pub(super) fn op_flags(op: &FastOp) -> (u8, u8) {
    use fast::*;
    match op.kind {
        K_ALU_RR | K_ALU_RI | K_ALU_RM | K_ALU_MR | K_ALU_MI => {
            if matches!(op.x & 0x3F, A_ADC | A_SBB) {
                (FC, FALL)
            } else {
                (0, FALL)
            }
        }
        K_CMPJ_RR | K_CMPJ_RI | K_CMPJ_RM | K_SHIFT_RI | K_SHIFT_MI | K_POPCNT_RR | K_POPCNT_RM
        | K_SHD_RI | K_XADD_RR | K_CMPXCHG_RR => (0, FALL),
        K_INC_R | K_DEC_R => (0, FZ | FS | FO | FP),
        K_JCC | K_CMOV_RR | K_CMOV_RM | K_SETCC_R | K_SETCC_M => (cc_reads(op.x & 0x3F), 0),
        // Pure SSE/AVX and flagless integer ops neither read nor write flags.
        K_VSHUF_RR..=K_CVTSI_M
        | K_CVTF2I_R
        | K_CVTF2I_M
        | K_NOT_R
        | K_CX
        | K_VZU
        | K_XCHG_RR
        | K_BSWAP_R
        | K_PUSH_I
        | K_PUSH_M
        | K_POP_M
        | K_LEAVE
        | K_MOVBE_RM..=K_VBLENDV_RM
        | K_YMM_LANE => (0, 0),
        K_COMI_RR | K_COMI_RM | K_NEG_R | K_VTEST_RR | K_VTEST_RM => (0, FALL),
        K_BMI_RR | K_BMI_RM => match op.x & 0x3F {
            0 | 9 => (0, FALL),                 // andn, bextr
            5..=7 => (0, FC | FZ | FS | FO),    // blsr, blsmsk, blsi
            8 => (0, FC | FZ | FS | FO),        // bzhi
            11 => (FC, FC),                     // adcx
            12 => (FO, FO),                     // adox
            _ => (0, 0),                        // shlx/shrx/sarx/rorx/mulx/crc32
        },
        K_INSN => (FALL, FALL),
        K_LOOP => {
            if (op.x & 0x3F) >= 3 {
                (FZ, 0)
            } else {
                (0, 0)
            }
        }
        K_VAES_RR
        | K_VAES_RM
        | K_VSHA_RR
        | K_VSHA_RM
        | K_VGFNI_RR
        | K_VGFNI_RM
        | K_VVNNI_RR
        | K_VVNNI_RM
        | K_VCVT_PH
        | K_VMASKMOV
        | K_VEXT_RR..=K_MMX_MISC => (0, 0),
        K_SYS_MISC => match op.x & 0x3F {
            0 => (FC | FZ | FS | FP, 0),
            1 => (0, FC | FZ | FS | FP),
            // `pushf` and potentially faulting/exiting system-state ops (`stmxcsr`, `ldmxcsr`,
            // `fnstcw`, `fldcw`, `xgetbv`, `fxsave*`/`xsave*`/`*rstor*`) can observe full guest
            // RFLAGS (stack push, `#GP`/`#PF` VEH dispatch, or non-AFP soft-flush exit).
            2 | 4 | 5 | 7 | 14 | 15 | 16 => (FALL, 0),
            3 | 13 => (0, FALL),
            _ => (0, 0),
        },
        K_HI8 => match op.x & 0x3F {
            0..=2 | 14 | 22 => (0, 0),
            3..=9 | 15 | 23 | 24 => (0, FALL),
            10 | 11 => (FC, FALL),
            12 | 13 => (0, FZ | FS | FO | FP),
            16..=20 => (FALL, FALL),
            21 => (cc_reads((op.imm as u8) & 0x3F), 0),
            _ => (0, 0),
        },
        K_STRING => {
            if (op.x & 7) >= 3 {
                (FALL, FALL)
            } else {
                (0, 0)
            }
        }
        K_BIT_EXT => {
            if (op.x & 0xF) >= 2 {
                (FALL, FALL)
            } else {
                (0, 0)
            }
        }
        K_ATOMIC => match op.x & 0x3F {
            0..=4 | 8 | 14 | 15 => (0, FALL),
            5 | 6 => (0, FZ | FS | FO | FP),
            9..=12 => (0, FC),
            16 | 17 => (0, FZ),
            _ => (0, 0),
        },
        K_PCMPSTR => (0, FALL),
        K_BT_RR | K_BT_RI | K_BIT_RR | K_BIT_RI => (0, FC),
        K_ROT_RI | K_ROT_MI | K_IMUL_RR..=K_IMUL_RMI => (0, FC | FO),
        K_MUL1_R | K_MUL1_M => {
            if (op.x & 0x3F) <= 1 {
                (0, FC | FO)
            } else {
                (0, 0)
            }
        }
        K_INC_M | K_DEC_M => (0, FZ | FS | FO | FP),
        K_BSF_RR | K_BSF_RM | K_TZCNT_RR | K_TZCNT_RM | K_LZCNT_RR | K_LZCNT_RM => (0, FC | FZ),
        K_BSR_RR | K_BSR_RM => (0, FZ),
        K_FLAG_OP => match op.x & 0x3F {
            0 | 1 => (0, FC),
            2 => (FC, FC),
            _ => (0, 0),
        },
        K_X87 => match op.x & 0x3F {
            X87_CMP_ST if (op.w & 16) != 0 => (0, FALL),
            X87_FCMOV => (cc_reads(FCMOV_CC[op.w as usize & 7]), 0),
            _ => (0, 0),
        },
        K_AVX512 => (0, 0),
        _ => (0, 0),
    }
}

const N: u32 = u32::MAX;
const SUBMAP: [u32; 17] = [N, VS, VC, LO, HS, EQ, NE, LS, HI, MI, PL, N, N, LT, GE, LE, GT];

/// A direct, non-parity condition after a guest comparison or logic op.
pub(super) fn compare_condition(logic: bool, cc: u8) -> Cond {
    debug_assert!(matches!(cc, 1..=10 | 13..=16));
    match (logic, cc) {
        (true, 1 | 3) => Cond::Const(false),
        (true, 2 | 4) => Cond::Const(true),
        (true, 7) => Cond::Host(EQ),
        (true, 8) => Cond::Host(NE),
        (true, 13) => Cond::Host(MI),
        (true, 14) => Cond::Host(PL),
        _ => Cond::Host(SUBMAP[cc as usize]),
    }
}

impl Tr<'_> {
    /// Map one emitted stub to the hot instruction that branches to it. Shared
    /// trampolines have no single guest owner.
    pub(super) fn record_fallback_span(&mut self, main: usize, start: usize, hot_branch: Option<usize>) {
        let Some(spans) = self.pc_map.as_mut() else { return };
        if start == self.a.pos {
            return;
        }
        let owner = hot_branch.and_then(|site| {
            let byte = (site * 4) as u32;
            // All hot spans precede the cold spans and are in emission order.
            let i = spans.partition_point(|s| s.section == NativeSpanSection::Hot && s.end_byte <= byte);
            spans.get(i).filter(|s| s.section == NativeSpanSection::Hot && s.start_byte <= byte)
        });
        let (guest_ip, guest_len, op_index, guest_count) = owner
            .map(|s| (s.guest_ip, s.guest_len, s.op_index, s.guest_count))
            .unwrap_or((0, 0, u16::MAX, 0));
        spans.push(NativeInsnSpan {
            section: NativeSpanSection::Cold,
            kind: NativeSpanKind::ColdPath,
            start_byte: ((start - main) * 4) as u32,
            end_byte: ((self.a.pos - main) * 4) as u32,
            guest_ip,
            guest_len,
            op_index,
            guest_count,
        });
    }

    /// Translate the block; returns the number of words on the main path (entry through the
    /// terminator, before the out-of-line code).
    pub(super) fn translate(&mut self, term: Term, live_out: u8) -> usize {
        self.translate_with_guards(term, live_out, None)
    }

    /// CCMP executes the second comparison on fallthrough and selects
    /// the first branch's result on the short path. The final Jcc then
    /// consumes the only flags that can be observed on either path.
    fn decision(&mut self, d: region::Decision) {
        let cmp = self.ops[d.slot + 1];
        let cc = self.ops[d.slot + 2].x & 63;
        debug_assert!(!self.bud_dec && self.term_live_out == 0);
        debug_assert_eq!(self.live[d.slot + 1], 0);
        debug_assert_eq!(self.fs.host & self.live[d.slot], self.live[d.slot]);
        self.flush_lb_edge(d.kill);
        let rhs = d.immediate.unwrap_or_else(|| g(cmp.r1));
        self.a.ccmp(cmp.w == 64, g(cmp.r0), rhs, d.immediate.is_some(), d.nzcv, d.condition);
        self.fs = FlagState { src: Src::Sub, host: cc_reads(cc), mem: 0 };
        self.pf = PF_NONE;
        self.skip = 1;
    }

    pub(super) fn translate_with_guards(&mut self, term: Term, live_out: u8, guards: Option<&region::GuardPlan>) -> usize {
        let starts = guards.map_or(0, |g| g.starts);
        let decision = guards.and_then(|g| g.decision);
        let n = self.ops.len();
        self.live[n] = live_out;
        self.term_live_out = live_out;
        self.term_is_plain_ret = matches!(term, Term::Ret) && self.ops[n - 1].imm == 0;
        for k in (0..n).rev() {
            let (mut r, kl) = op_flags(&self.ops[k]);
            if k == n - 1 && matches!(term, Term::JccPair { .. }) {
                r |= FZ | FP;
            }
            self.live[k] = (self.live[k + 1] & !kl) | r | guards.map_or(0, |g| g.flags[k]);
        }
        let entry_start = self.a.pos;
        let body = if matches!(term, Term::Fall(_)) { n } else { n - 1 };
        self.body = body;
        // Pre-debit entry guards (`XBUD = (budget << 3) | (xmm_spilled << 2) | (zmm_dirty << 1) | any_upper_dirty`).
        // Placed before `sub x8` so (a) any ZMM-dirty side exit needs no budget refund and
        // (b) self-loop backedges that preserve `XBUD[2:0]` can jump straight to `loop_entry`.
        // Lazy XMM reload (`XBUD` bit 2 = `xmm_spilled`): integer-only blocks pay zero instructions;
        // vector/XMM/system-state blocks check bit 2 once at entry (before any `clear_ymm_hi` or
        // vector op) and lazily reload `v16..v31` + `v8..v15` out of line, preserving all GPRs/NZCV.
        self.xmm_reload_cold = None;
        if self.xpin && self.reload_xmm != 0 && self.block_uses_xmm(body) {
            let fix = self.a.tbnz(XBUD, 2);
            self.xmm_reload_cold = Some((fix, self.a.pos));
        }
        // Lazy `Cpu::ymm_hi` and `Avx512State::zmm_hi` zeroing for VEX ops:
        // - Bit 0 of `XBUD` (`x8`) mirrors `(ymm_dirty | zmm_hi_dirty) != 0` (VEX-128 / `vzeroupper`).
        // - Bit 1 of `XBUD` (`x8`) mirrors `zmm_hi_dirty != 0` (pure VEX-256; never taken in AVX2 loops).
        let has_zmm_writer = self.block_has_zmm_writer(body);
        let v128_mask = self.block_v128_mask(body);
        let vex_zmm_mask = self.block_vex_zmm_mask(body);
        let all_vex_zmm_mask = if !has_zmm_writer {
            self.block_all_vex_zmm_mask(body)
        } else {
            0
        };
        let mut zmm_entry_cold_guard = false;
        let mut zmm_entry_exit_fix: Option<usize> = None;
        let use_zmm_entry_guard = !has_zmm_writer
            && hw_range_enabled()
            && vex_zmm_mask != all_vex_zmm_mask;
        if v128_mask != 0 {
            if use_zmm_entry_guard {
                // Bit 1 == 1 implies bit 0 == 1; guarding bit 1 inside the cold `v128` thunk
                // proves all 16 `zmm_hi` slots clean on entry with zero extra hot instructions
                // and removes every per-op `tbnz w8, #1` in blocks that start with memory loads.
                self.emit_ymm_zmm_clear_check(v128_mask, 0);
                zmm_entry_cold_guard = true;
                self.zmm_clean = 0xFFFF;
            } else {
                self.emit_ymm_zmm_clear_check(v128_mask, vex_zmm_mask);
                self.zmm_clean = vex_zmm_mask;
            }
            self.ymm_clean = v128_mask;
        } else if use_zmm_entry_guard && all_vex_zmm_mask != 0 {
            // Pure VEX-256 or mixed block with VEX writes after a memory op: guard `XBUD` bit 1
            // once at entry (side-exiting cleanly if AVX-512 dirtied `zmm_hi`) instead of emitting
            // a `tbnz w8, #1` after every distinct written vector register.
            zmm_entry_exit_fix = Some(self.a.tbnz(XBUD, 1));
            self.zmm_clean = 0xFFFF;
        } else if vex_zmm_mask != 0 {
            self.emit_ymm_zmm_clear_check(0, vex_zmm_mask);
            self.zmm_clean = vex_zmm_mask;
        }
        let loop_entry = self.a.pos;
        // Entry budget debit (subtract `8 * n`).
        let bud_be = budget_backedge_enabled();
        let bud_dec = !bud_be || !budget_light_enabled() || self.term_tests_budget(&term);
        self.bud_dec = bud_dec;
        self.term_zero_jcc = matches!(term, Term::Jcc { cc: 5 | 6, .. })
            && live_out == 0
            && self.live[n - 1] == FZ;
        self.zero_branch = None;
        if bud_dec {
            self.a.addsub_ri(true, true, false, XBUD, XBUD, (8 * self.budget_len) as u32, false);
        }
        let bfix = (!bud_be).then(|| self.a.tbnz(XBUD, 63));
        if self.xon {
            self.compute_xmm_hi_live(body);
        }
        self.plan_groups(starts);
        let before_rec = self.a.pos;
        let recurrence = if guards.is_none() && bud_dec && self.budget_len == n && !self.target_host {
            let plan = self.plan_recurrence(term);
            if plan.is_none() {
                self.unroll_register_loop(term);
            }
            plan
        } else {
            None
        };
        let used_rec = recurrence.is_some() || self.a.pos != before_rec;
        let record_pc = self.pc_map.is_some();
        if let Some(m) = self.pc_map.as_mut() {
            if self.a.pos > 0 {
                m.push(NativeInsnSpan {
                    section: NativeSpanSection::Hot,
                    kind: NativeSpanKind::Prologue,
                    start_byte: 0,
                    end_byte: (self.a.pos * 4) as u32,
                    guest_ip: self.ops[0].ip,
                    guest_len: self.ops[0].len as u16,
                    op_index: u16::MAX,
                    guest_count: 0,
                });
            }
        }
        for k in 0..body {
            if starts & (1 << k) != 0 {
                // Preserve the original successor's stack checks and TSO
                // classification, even if the predecessor copied RSP.
                self.rsp_alias = 1 << 4;
                self.rsp_al = false;
            }
            if self.skip != 0 {
                // Translated together with the previous op (push/pop or stack mov pair).
                self.skip -= 1;
            } else {
                let op_start = self.a.pos;
                if self.pf != PF_NONE {
                    self.pf_before_op(k);
                }
                if let Some(plan) = recurrence.as_ref().filter(|p| p.slot() == k) {
                    self.emit_recurrence(plan);
                }
                if let Some(d) = decision.filter(|d| d.slot == k) {
                    self.decision(d);
                } else {
                    self.op(k);
                }
                if (starts >> 1) & (1 << k) != 0 {
                    // Usually empty. Only values a later guard could observe
                    // and a subsequent instruction would clobber need saving.
                    let publish = self.live[k] & !self.live[k + 1];
                    if publish != 0 {
                        self.flush_flags(publish);
                    }
                }
                if let Some(m) = self.pc_map.as_mut() {
                    let op_end = self.a.pos;
                    if op_end > op_start {
                        let count = (1 + self.skip).min(body - k);
                        let guest_len: u16 = self.ops[k..k + count]
                            .iter()
                            .fold(0u16, |acc, o| acc.saturating_add(o.len as u16));
                        m.push(NativeInsnSpan {
                            section: NativeSpanSection::Hot,
                            kind: NativeSpanKind::GuestOp,
                            start_byte: (op_start * 4) as u32,
                            end_byte: (op_end * 4) as u32,
                            guest_ip: self.ops[k].ip,
                            guest_len,
                            op_index: k as u16,
                            guest_count: count as u8,
                        });
                    }
                }
            }
            if let Some((b, idx, _, _)) = self.xa_key {
                let w = self.wr[k];
                if (w & (1u16 << b)) != 0 || (idx < RNONE && (w & (1u16 << idx)) != 0) {
                    self.xa_key = None;
                }
            }
            self.track_rsp(k);
        }
        self.xa_key = None;
        // Every transfer out of the block (terminator, budget exit) sees Cpu::xmm, ymm_dirty,
        // and X87State current; terminators (inline plain calls) may write Cpu::xmm0 directly.
        let epi_start = self.a.pos;
        self.xbarrier();
        self.flush_ymm_dirty();
        self.flush_x87_top();
        if bud_be && self.term_tests_budget(&term) {
            // Leave before the terminator (the interpreter runs it) once the budget is out.
            let se = self.side_exit_here(n - 1);
            let f = self.a.tbnz(XBUD, 63);
            self.bind_side_exit(se, f);
        }
        if record_pc && self.a.pos > epi_start {
            let last_op = self.ops[n - 1];
            if let Some(m) = self.pc_map.as_mut() {
                m.push(NativeInsnSpan {
                    section: NativeSpanSection::Hot,
                    kind: NativeSpanKind::Epilogue,
                    start_byte: (epi_start * 4) as u32,
                    end_byte: (self.a.pos * 4) as u32,
                    guest_ip: last_op.ip,
                    guest_len: last_op.len as u16,
                    op_index: (n - 1) as u16,
                    guest_count: 0,
                });
            }
        }
        let term_start = self.a.pos;
        self.terminator(term, n - 1);
        let main = self.a.pos;
        if let Some(m) = self.pc_map.as_mut() {
            if main > term_start {
                let last_op = self.ops[n - 1];
                let (guest_len, guest_count) = match term {
                    Term::JccPair { fall2, .. } => (
                        fall2.wrapping_sub(last_op.ip).min(u16::MAX as u64) as u16,
                        2u8,
                    ),
                    Term::Fall(_) => (last_op.len as u16, 0u8),
                    _ => (last_op.len as u16, 1u8),
                };
                m.push(NativeInsnSpan {
                    section: NativeSpanSection::Hot,
                    kind: NativeSpanKind::Terminator,
                    start_byte: (term_start * 4) as u32,
                    end_byte: (main * 4) as u32,
                    guest_ip: last_op.ip,
                    guest_len,
                    op_index: (n - 1) as u16,
                    guest_count,
                });
            }
        }

        // Helper for recording out-of-line cold spans (offsets relative to `main`).
        let push_cold_span = |pc_map: &mut Option<Vec<NativeInsnSpan>>,
                              ops: &[FastOp],
                              kind: NativeSpanKind,
                              w0: usize,
                              w1: usize,
                              op_k: usize,
                              guest_count: u8| {
            if w1 > w0 {
                if let Some(m) = pc_map.as_mut() {
                    let (guest_ip, guest_len, op_index) = if op_k < ops.len() {
                        (ops[op_k].ip, ops[op_k].len as u16, op_k as u16)
                    } else {
                        (0, 0, u16::MAX)
                    };
                    m.push(NativeInsnSpan {
                        section: NativeSpanSection::Cold,
                        kind,
                        start_byte: ((w0 - main) * 4) as u32,
                        end_byte: ((w1 - main) * 4) as u32,
                        guest_ip,
                        guest_len,
                        op_index,
                        guest_count,
                    });
                }
            }
        };

        // Out-of-line code.
        if let Some(bfix) = bfix {
            let c0 = self.a.pos;
            self.a.bind(bfix);
            self.a.addsub_ri(true, false, false, XBUD, XBUD, (8 * n) as u32, false);
            self.exit_side(self.ops[0].ip);
            if record_pc {
                push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::ColdPath, c0, self.a.pos, 0, 1);
            }
        }
        if let Some((fix, back)) = self.plain_spill_cold.take() {
            let c0 = self.a.pos;
            self.a.bind(fix);
            self.a.bl_to(self.spill_xmm);
            let resume = self.a.b();
            self.a.patch(resume, back);
            if record_pc {
                push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::ColdPath, c0, self.a.pos, n - 1, 0);
            }
        }
        if let Some((fix, back)) = self.xmm_reload_cold.take() {
            let c0 = self.a.pos;
            self.a.bind(fix);
            self.a.bl_to(self.reload_xmm);
            let here = self.a.pos;
            self.a.b();
            self.a.patch(here, back);
            if record_pc {
                push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::Prologue, c0, self.a.pos, 0, 0);
            }
        }
        let mut slow = core::mem::take(&mut self.slow);
        for s in &slow {
            let c0 = self.a.pos;
            self.a.bind(s.fix);
            if let Some(se) = s.exit {
                if s.lo != 0 {
                    self.a.addsub_ri(true, true, false, XS, s.addr, (-s.lo) as u32, false);
                    self.range_check_to(XS, se);
                } else {
                    self.range_check_to(s.addr, se);
                }
            }
            if s.ld {
                self.a.ldr(s.bits, s.reg, s.addr, 0);
                self.a.dmb_ishld();
            } else {
                self.a.dmb_ishst();
                self.a.str(s.bits, s.reg, s.addr, 0);
            }
            let here = self.a.pos;
            self.a.b();
            self.a.patch(here, s.back);
            self.record_fallback_span(main, c0, Some(s.fix));
        }
        slow.clear();
        self.slow = slow;
        let mut zmm_cold_exit_fix: Option<usize> = None;
        let mut ymm_colds = core::mem::take(&mut self.ymm_colds);
        for (idx, &(fix, back, mask)) in ymm_colds.iter().enumerate() {
            let c0 = self.a.pos;
            self.a.bind(fix);
            if idx == 0 && zmm_entry_cold_guard {
                zmm_cold_exit_fix = Some(self.a.tbnz(XBUD, 1));
            }
            self.a.mov_imm(false, XA, mask as u64);
            self.a.bl_to(self.clear_ymm_hi);
            let here = self.a.pos;
            self.a.b();
            self.a.patch(here, back);
            self.record_fallback_span(main, c0, Some(fix));
        }
        ymm_colds.clear();
        self.ymm_colds = ymm_colds;
        let mut vec_st_colds = core::mem::take(&mut self.vec_st_colds);
        for &(fix, back, base, off, v_lo, v_hi) in &vec_st_colds {
            let c0 = self.a.pos;
            self.a.bind(fix);
            self.a.dmb_ishst();
            self.a.stur_q(v_lo, base, off);
            if let Some(vh) = v_hi {
                self.a.stur_q(vh, base, off + 16);
            }
            let here = self.a.pos;
            self.a.b();
            self.a.patch(here, back);
            self.record_fallback_span(main, c0, Some(fix));
        }
        vec_st_colds.clear();
        self.vec_st_colds = vec_st_colds;
        if zmm_entry_exit_fix.is_some() || zmm_cold_exit_fix.is_some() {
            let c0 = self.a.pos;
            if let Some(f) = zmm_entry_exit_fix {
                self.a.bind(f);
            }
            if let Some(f) = zmm_cold_exit_fix {
                self.a.bind(f);
            }
            // Executed before the entry budget debit and before any op runs, so exit
            // directly without refunding `XBUD` or flushing block-local flag/XMM state.
            self.exit_side(self.ops[0].ip);
            if record_pc {
                push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::Prologue, c0, self.a.pos, 0, 1);
            }
        }
        self.emit_timestamp_fallbacks(main);
        self.emit_cold_nan(main);
        self.emit_denorm_colds(main);
        self.emit_x87_colds(main);
        let c0 = self.a.pos;
        self.emit_avx512_trampoline();
        self.record_fallback_span(main, c0, None);
        self.emit_sys_colds(main);
        self.emit_atomic_colds(main);
        let c0 = self.a.pos;
        self.emit_ic_colds();
        if record_pc {
            push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::Terminator, c0, self.a.pos, n - 1, 1);
        }
        let mut ses = core::mem::take(&mut self.side_exits);
        for se in &ses {
            if se.fix == usize::MAX {
                continue;
            }
            let c0 = self.a.pos;
            self.a.bind(se.fix);
            let saved = (self.fs, self.lb, self.pf);
            self.fs = se.fs;
            self.lb = se.lb;
            self.pf = se.pf;
            let need = self.live[se.k];
            if let Some((reg, x64)) = se.zero_branch {
                if need & FZ != 0 {
                    self.a.addsub_ri(x64, true, true, ZR, reg, 0, false); // cmp reg, #0
                    self.fs = FlagState { src: Src::Sub, host: FZ, mem: 0 };
                }
            }
            self.flush_flags(need);
            // A cloned memory operation can exit before an overwrite that justified
            // deferring a width store at an original forward edge.
            self.flush_lb_edge(guards.map_or(0, |g| g.defer[se.k]));
            self.xstore(se.xd);
            self.flush_ymm_dirty_mask(se.ymm_dirty_pending);
            self.flush_x87_top_for_exit(se.x87_top_known, se.x87_top_dirty, se.x87_sw_top_dirty);
            if self.bud_dec {
                // Light accounting only debited the last block of a joined
                // region. A guard in a forward predecessor refunds that entire
                // debit, never the uncharged slots between it and the tail.
                let refund = (n - se.k).min(self.budget_len);
                self.a.addsub_ri(true, false, false, XBUD, XBUD, (8 * refund) as u32, false);
            }
            self.exit_side(self.ops[se.k].ip);
            (self.fs, self.lb, self.pf) = saved;
            if record_pc {
                push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::ColdPath, c0, self.a.pos, se.k, 1);
            }
        }
        ses.clear();
        self.side_exits = ses;
        let c0 = self.a.pos;
        let ip0 = self.ops[0].ip;
        // Redirect self-loop backedges past the loop-invariant entry `XBUD[2:0]` guards
        // straight to `loop_entry` (the budget debit) whenever no op in the block can set
        // a guarded bit back to 1.
        let can_self_loop = entry_start == 0
            && loop_entry > 0
            && guards.is_none()
            && bud_dec
            && (!bud_be || self.term_tests_budget(&term))
            && !used_rec
            && !has_zmm_writer
            && !self.target_host
            && !self.plain_call_emitted
            && (v128_mask == 0 || !self.ymm_dirty_written)
            && self.a.pos.saturating_sub(loop_entry) < (1 << 12);
        let mut cond_links = core::mem::take(&mut self.cond_links);
        for &(cond_site, target) in &cond_links {
            if can_self_loop && target == ip0 {
                self.a.patch(cond_site, loop_entry);
                continue;
            }
            self.a.bind(cond_site);
            let site = self.a.b();
            self.links.push((site, target));
            self.link_conds.push((site, cond_site));
        }
        cond_links.clear();
        self.cond_links = cond_links;
        let mut links = core::mem::take(&mut self.links);
        let mut kept_links = 0usize;
        for i in 0..links.len() {
            let (site, target) = links[i];
            if can_self_loop && target == ip0 && (self.a.read(site) & 0xFC00_0000) == 0x1400_0000 {
                self.a.patch(site, loop_entry);
                continue;
            }
            self.a.bind(site);
            self.a.mov_imm(true, T0, target);
            self.a.b_to(self.lookup_rip);
            links[kept_links] = (site, target);
            kept_links += 1;
        }
        links.truncate(kept_links);
        self.links = links;
        if record_pc {
            push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::Terminator, c0, self.a.pos, n - 1, 1);
        }
        self.cold_code_end = self.a.pos;
        let lit_start = self.a.pos;
        self.emit_lits();
        if record_pc {
            push_cold_span(&mut self.pc_map, self.ops, NativeSpanKind::LiteralPool, lit_start, self.a.pos, usize::MAX, 0);
        }
        main
    }

    /// Return all reusable scratch `Vec` buffers back to `sc` (cleared, preserving heap capacity).
    pub(super) fn return_scratch(mut self, sc: &mut TrScratch) {
        self.side_exits.clear();
        self.slow.clear();
        self.links.clear();
        self.cond_links.clear();
        self.link_conds.clear();
        self.ymm_colds.clear();
        self.vec_st_colds.clear();
        self.tsc_colds.clear();
        self.sys_colds.clear();
        self.atomic_colds.clear();
        self.ic_colds.clear();
        self.cold.clear();
        self.denorm_colds.clear();
        self.x87_colds.clear();
        self.x87_tramp_calls.clear();
        self.avx512_tramp_calls.clear();
        self.lits.clear();
        self.lits128.clear();
        self.pool.clear();
        self.pool128.clear();
        self.rlits.clear();
        self.relocs.clear();
        sc.side_exits = self.side_exits;
        sc.slow = self.slow;
        sc.links = self.links;
        sc.cond_links = self.cond_links;
        sc.link_conds = self.link_conds;
        sc.ymm_colds = self.ymm_colds;
        sc.vec_st_colds = self.vec_st_colds;
        sc.tsc_colds = self.tsc_colds;
        sc.sys_colds = self.sys_colds;
        sc.atomic_colds = self.atomic_colds;
        sc.ic_colds = self.ic_colds;
        sc.cold = self.cold;
        sc.denorm_colds = self.denorm_colds;
        sc.x87_colds = self.x87_colds;
        sc.x87_tramp_calls = self.x87_tramp_calls;
        sc.avx512_tramp_calls = self.avx512_tramp_calls;
        sc.lits = self.lits;
        sc.lits128 = self.lits128;
        sc.pool = self.pool;
        sc.pool128 = self.pool128;
        sc.rlits = self.rlits;
        sc.relocs = self.relocs;
    }

    /// Store `rip` and exit with `EXIT_SIDE` (interpreter runs that instruction itself).
    pub(super) fn exit_side(&mut self, rip: u64) {
        self.a.mov_imm(true, T0, rip);
        self.a.str(64, T0, XCPU, OFF_RIP);
        self.a.movz(false, T0, EXIT_SIDE as u32, 0);
        self.a.b_to(self.exit);
    }

    /// Exit with `code`, `cpu.rip = rip`, `jx.target = target`.
    pub(super) fn exit_code(&mut self, code: u64, rip: u64, target: u64) {
        self.a.mov_imm(true, T0, rip);
        self.a.str(64, T0, XCPU, OFF_RIP);
        self.a.mov_imm(true, T0, target);
        self.a.str(64, T0, XCPU, OFF_TARGET);
        self.a.movz(false, T0, code as u32, 0);
        self.a.b_to(self.exit);
    }

    /// Direct transfer to guest `target` (linked later).
    pub(super) fn exit_to(&mut self, target: u64) {
        let site = self.a.b();
        self.links.push((site, target));
    }

    /// Dynamic guest call (x0 = target) through `lookup_call`, return address `fall`. With
    /// the RAS, enter it with `bl`: x30 = the landing pad right after it (a transfer to
    /// `fall`), which `lookup_call` pushes on the RAS with `fall`.
    pub(super) fn call_lookup(&mut self, fall: u64) {
        self.mov_lit(T3, fall);
        if self.ras_miss != 0 {
            self.a.bl_to(self.lookup_call);
            self.exit_to(fall);
        } else {
            self.a.b_to(self.lookup_call);
        }
    }

    fn load_ic_slot(&mut self, dst: u32, idx: u32) {
        debug_assert!((idx as usize) < super::cache::IC_SETS);
        self.a.ldr(64, dst, XCPU, OFF_IC_TABLE);
        if idx == 0 {
            return;
        }
        if self.opt & OPT_IC != 0 {
            // AlignedIc has 16 zero low address bits. MOVK installs the
            // 32-byte set offset in one instruction, preserving the high bits.
            self.a.movk(true, dst, idx << 5, 0);
        } else {
            self.a.movz(true, XS, idx, 0);
            self.a.addsub_rr(true, false, false, dst, dst, XS, 5);
        }
    }

    /// Indirect guest call (`T0` = dynamic target, `fall` = return address) with a per-site
    /// 2-way polymorphic inline cache backed by `Cpu::jx.ic_table` (W^X & shifted-base safe).
    /// Way 0 is checked inline in the hot path (with same-cache-line `plain_call_ic` dispatch so
    /// cached COM/Win32 calls avoid the far AOT cold section). AOT with a return stack
    /// fits the way-1 probe next to the host thunk. Lookup misses stay out of line.
    pub(super) fn call_ic_or_lookup(&mut self, op_ip: u64, fall: u64) {
        if !ic_enabled() || self.lookup_call_ic == 0 || self.plain_call_ic == 0 {
            self.call_lookup(fall);
            return;
        }
        self.mov_lit(T3, fall);
        let idx = super::cache::ic_slot_idx(op_ip);
        self.load_ic_slot(XA, idx);
        // Load `ip0` into `T2` and `code0` directly into `T1` (the input register expected by
        // `plain_call_ic`), eliminating `mov T1, T2` on cached plain/fast hits.
        self.a.ldp_x(T2, T1, XA, 0);
        self.a.addsub_rr(true, true, true, ZR, T2, T0, 0); // cmp x2, x0
        let first_miss = self.a.bcond(NE);
        // AOT separates the cold tails from the guest code. Keep a second
        // target beside the host thunk so both guest hits can use the same
        // stack push and return directly to the adjacent block.
        let (miss_ne, miss_tag, plain_land, hot_hit) = if self.aot && self.ras_miss != 0 {
            let guest = self.a.tbz(T1, 0);
            let host = self.a.pos;
            self.a.bl_to(self.plain_call_ic);
            let plain = self.a.b();
            self.a.bind(first_miss);
            self.a.ldp_x(T2, T1, XA, 16);
            self.a.addsub_rr(true, true, true, ZR, T2, T0, 0);
            let miss = self.a.bcond(NE);
            // Tagged entries include the empty sentinel and must go
            // through the same checked thunk regardless of cache way.
            let tagged = self.a.tbnz(T1, 0);
            self.a.patch(tagged, host);
            self.a.bind(guest);
            (miss, None, Some(plain), None)
        } else {
            let tag = self.a.tbnz(T1, 0);
            (first_miss, Some(tag), None, Some(self.a.pos))
        };
        let unal_fix = if pushpop_enabled() {
            self.a.str_pre(T3, g(4), -8);
            None
        } else {
            self.a.addsub_ri(true, true, false, XA, g(4), 8, false);
            self.a.logic_ri(true, 0, XS, XA, enc_logic_imm(7, true).unwrap());
            let unal = self.a.cbnz(true, XS);
            if mem::tso() && stack_tso() {
                self.a.stlr(64, T3, XA);
            } else {
                self.a.str(64, T3, XA, 0);
            }
            self.a.mov_rr(true, g(4), XA);
            Some(unal)
        };
        let adr = if self.ras_miss != 0 {
            let a_pos = self.a.adr(T2);
            super::stubs::ras_push(&mut self.a, T3, T2);
            Some(a_pos)
        } else {
            None
        };
        let bud_fix = if budget_backedge_enabled() {
            if budget_light_enabled() {
                self.a.addsub_ri(true, true, false, XBUD, XBUD, 8, false);
            }
            Some(self.a.tbnz(XBUD, 63))
        } else {
            None
        };
        let hot_landing = if let Some(adr_pos) = adr {
            self.a.blr(T1);
            let land = self.a.pos;
            self.a.patch_adr(adr_pos, land);
            self.exit_to(fall);
            Some(land)
        } else {
            self.a.br(T1);
            None
        };
        if let Some(tag) = miss_tag {
            self.a.bind(tag);
            if let Some(land) = hot_landing {
                self.a.bl_to(self.plain_call_ic);
                let b_land = self.a.b();
                self.a.patch(b_land, land);
            } else {
                self.a.b_to(self.plain_call_ic);
            }
        } else if let (Some(plain), Some(land)) = (plain_land, hot_landing) {
            self.a.patch(plain, land);
        }
        self.ic_colds.push(IcCold::Call {
            miss_ne,
            hot_hit,
            bud_fix,
            unal_fix,
            hot_landing,
        });
    }

    /// Indirect guest jump (`T0` = dynamic target) with a per-site 2-way polymorphic IC.
    pub(super) fn jmp_ic_or_lookup(&mut self, op_ip: u64) {
        if !ic_enabled() || self.lookup_jmp_ic == 0 || self.plain_jmp_ic == 0 {
            self.a.b_to(self.lookup_jmp);
            return;
        }
        self.emit_branch_ic(op_ip, self.lookup_jmp_ic, Some(self.plain_jmp_ic), false);
    }

    /// Non-RAS `ret` (`T0` = return target) with a per-site 2-way polymorphic IC.
    pub(super) fn ret_no_ras_ic_or_lookup(&mut self, op_ip: u64) {
        if !ic_enabled() || self.lookup_rip_ic == 0 {
            self.a.b_to(self.lookup_rip);
            return;
        }
        self.emit_branch_ic(op_ip, self.lookup_rip_ic, None, true);
    }

    fn emit_branch_ic(
        &mut self,
        op_ip: u64,
        lookup_stub: usize,
        plain_stub: Option<usize>,
        rip_bud_light: bool,
    ) {
        let idx = super::cache::ic_slot_idx(op_ip);
        self.load_ic_slot(XA, idx);
        // Load `ip0` into `T2` and `code0` directly into `T1` (`plain_jmp_ic`'s input register).
        self.a.ldp_x(T2, T1, XA, 0);
        self.a.addsub_rr(true, true, true, ZR, T2, T0, 0); // cmp x2, x0
        let miss_ne = self.a.bcond(NE);
        let miss_tag_fix = self.a.tbnz(T1, 0);
        let hot_hit = self.a.pos;
        let bud = budget_backedge_enabled();
        let bud_light = budget_light_enabled();
        if bud_light && (rip_bud_light || bud) {
            self.a.addsub_ri(true, true, false, XBUD, XBUD, 8, false);
        }
        let bud_fix = bud.then(|| self.a.tbnz(XBUD, 63));
        self.a.br(T1);
        let miss_tag = if let Some(pstub) = plain_stub {
            // Keep way-0 cached plain/fast tail-jump dispatch in the hot section (same cache line).
            self.a.bind(miss_tag_fix);
            self.a.b_to(pstub);
            None
        } else {
            Some(miss_tag_fix)
        };
        self.ic_colds.push(IcCold::Branch {
            miss_ne,
            miss_tag,
            hot_hit,
            bud_fix,
            lookup_stub,
            plain_stub,
        });
    }

    /// Emit out-of-line 2-way IC way-1 probes, cached plain/fast dispatches, miss stub calls,
    /// and budget exits.
    pub(super) fn emit_ic_colds(&mut self) {
        let mut ic_colds = core::mem::take(&mut self.ic_colds);
        for &ic in &ic_colds {
            match ic {
                IcCold::Branch { miss_ne, miss_tag, hot_hit, bud_fix, lookup_stub, plain_stub } => {
                    self.a.bind(miss_ne);
                    self.a.ldp_x(T2, T1, XA, 16);
                    self.a.addsub_rr(true, true, true, ZR, T2, T0, 0); // cmp x2, x0
                    let miss_w1 = self.a.bcond(NE);
                    let hit_w1 = self.a.tbz(T1, 0);
                    self.a.patch(hit_w1, hot_hit);
                    if let Some(pstub) = plain_stub {
                        self.a.b_to(pstub);
                        self.a.bind(miss_w1);
                    } else {
                        if let Some(mt) = miss_tag {
                            self.a.bind(mt);
                        }
                        self.a.bind(miss_w1);
                    }
                    self.a.mov_rr(true, T4, XA);
                    self.a.b_to(lookup_stub);
                    if let Some(bf) = bud_fix {
                        self.a.bind(bf);
                        self.a.str(64, T0, XCPU, OFF_RIP);
                        self.a.movz(false, T0, EXIT_RIP as u32, 0);
                        self.a.b_to(self.exit);
                    }
                }
                IcCold::Call { miss_ne, hot_hit, bud_fix, unal_fix, hot_landing } => {
                    self.a.bind(miss_ne);
                    if let Some(hot_hit) = hot_hit {
                        self.a.ldp_x(T2, T1, XA, 16);
                        self.a.addsub_rr(true, true, true, ZR, T2, T0, 0); // cmp x2, x0
                        let miss_w1 = self.a.bcond(NE);
                        let hit_w1 = self.a.tbz(T1, 0);
                        self.a.patch(hit_w1, hot_hit);
                        if let Some(land) = hot_landing {
                            self.a.bl_to(self.plain_call_ic);
                            let b_land = self.a.b();
                            self.a.patch(b_land, land);
                        } else {
                            self.a.b_to(self.plain_call_ic);
                        }
                        self.a.bind(miss_w1);
                    }
                    self.a.mov_rr(true, T4, XA);
                    if let Some(land) = hot_landing {
                        self.a.bl_to(self.lookup_call_ic);
                        let b_land = self.a.b();
                        self.a.patch(b_land, land);
                    } else {
                        self.a.b_to(self.lookup_call_ic);
                    }
                    if let Some(uf) = unal_fix {
                        self.a.bind(uf);
                        if let Some(land) = hot_landing {
                            self.a.bl_to(self.lookup_call);
                            let b_land = self.a.b();
                            self.a.patch(b_land, land);
                        } else {
                            self.a.b_to(self.lookup_call);
                        }
                    }
                    if let Some(bf) = bud_fix {
                        self.a.bind(bf);
                        self.a.str(64, T0, XCPU, OFF_RIP);
                        self.a.movz(false, T0, EXIT_RIP as u32, 0);
                        self.a.b_to(self.exit);
                    }
                }
                IcCold::RetRasMiss { miss_fix, slot_idx } => {
                    self.a.bind(miss_fix);
                    self.load_ic_slot(T4, slot_idx);
                    self.a.b_to(self.ras_miss_ic);
                }
            }
        }
        ic_colds.clear();
        self.ic_colds = ic_colds;
    }

    /// Emit a tail-jump transfer to a statically host/routed target (`Term::Jmp` or taken
    /// `Term::Jcc` when `target_host` is true): tries inline `plain_call`, guarded IAT
    /// `plain_call`, or `host_xfer` (keeping execution in translated code instead of leaving
    /// with `EXIT_JMP`/`EXIT_JCC`).
    pub(super) fn emit_tail_target(&mut self, t: u64, fall: u64, lbk: [u8; 4], exit_code: u64) {
        if let Some((h, bail, needs_xmm)) = super::cache::inline_host_fn_kind(t) {
            self.plain_call(h, t, lbk, true, bail.then_some((t, fall)), 0, needs_xmm);
        } else if let Some((slot, v, h, bail, needs_xmm)) = super::cache::iat_slot_plain(t) {
            self.mov_lit(XA, slot);
            self.a.ldr(64, T0, XA, 0);
            self.mov_slot_val(XS, v, slot, bail);
            self.a.addsub_rr(true, true, true, ZR, T0, XS, 0); // cmp x0, x17
            let slow = self.a.bcond(NE);
            self.plain_call(h, v, lbk, true, bail.then_some((v, fall)), slot, needs_xmm);
            self.a.bind(slow);
            if self.host_xfer != 0 {
                self.xfer_to(t, fall, 1);
            } else {
                self.exit_code(exit_code, fall, t);
            }
        } else if !super::stubs::plaincall_enabled()
            && self.host_xfer != 0
            && t != 0
            && !is_chkstk(t)
            && !crate::emu::is_routed_dll_chkstk(t)
            && !crate::emu::is_routed_dll_stack_pos(t)
            && !crate::emu::is_routed_regfile(t)
            && !crate::emu::is_routed_dll_stub(t)
        {
            self.mov_lit(T0, t);
            self.a.b_to(self.lookup_jmp);
        } else if self.host_xfer != 0 {
            self.xfer_to(t, fall, 1);
        } else {
            self.exit_code(exit_code, fall, t);
        }
    }

    /// Translation-time `last_bits` codes of rcx, rdx, r8, r9 (call before `flush_lb`;
    /// `LB_NONE` = the value is in `Cpu::last_bits`).
    pub(super) fn abi_lb(&self) -> [u8; 4] {
        [self.lb[1], self.lb[2], self.lb[8], self.lb[9]]
    }

    /// Host call (`kind` 0) / tail jump (`kind` 1) to `target` through the `host_xfer` stub.
    /// Flags and last_bits must already be flushed.
    pub(super) fn xfer_to(&mut self, target: u64, fall: u64, kind: u32) {
        self.xfer_to_src(target, fall, kind, 0);
    }

    /// [`Self::xfer_to`]; `src` != 0: `target` is the value read from guest import slot `src`
    /// (AOT: relocated with the slot, see [`Self::mov_slot_val`]).
    pub(super) fn xfer_to_src(&mut self, target: u64, fall: u64, kind: u32, src: u64) {
        self.mov_lit(T0, fall);
        self.a.str(64, T0, XCPU, OFF_RIP);
        if src != 0 {
            self.mov_slot_val(T0, target, src, true);
        } else {
            self.mov_lit(T0, target);
        }
        self.a.movz(true, 2, kind, 0);
        self.a.b_to(self.host_xfer);
    }

    /// Whether any op in `ops[..body]` reads/writes pinned vector state (`v8..v31`, `Cpu::xmm`,
    /// `Cpu::ymm_hi`, `XBUD[1:0]`) or calls a helper that assumes `v8..v31` are resident.
    /// Pure-integer/stack/branch/atomic/string/MMX blocks return `false` so they emit zero
    /// lazy-XMM-reload instructions at entry.
    pub(super) fn block_uses_xmm(&self, body: usize) -> bool {
        use fast::*;
        for op in &self.ops[..body] {
            if op.kind == K_VZU
                || xmm_class(op) != XClass::Free
                || (op.kind == K_SYS_MISC && !matches!(op.x & 0x3F, 0..=3 | 6 | 8 | 10..=12))
            {
                return true;
            }
        }
        false
    }

    /// Bitmask of guest XMM registers whose upper 128-bit YMM half is cleared by a VEX-128
    /// op in `ops[..body]`, or `0` if any op in the block can read `Cpu::ymm_hi` (so a
    /// block-entry bulk clear can never clobber a live-in 256-bit YMM register before it is
    /// read, nor before a software side-exit when `!hw_range`).
    pub(super) fn block_v128_mask(&self, body: usize) -> u16 {
        use fast::*;
        let mut mask = 0u16;
        for op in &self.ops[..body] {
            let mode = op.w & 3;
            let reads_ymm = match op.kind {
                K_YMM_LANE | K_INSN | K_VMASKMOV | K_VGATHER | K_AVX512 => true,
                K_SYS_MISC if matches!(op.x & 0x3F, 4 | 5 | 7 | 14 | 15 | 16) => true,
                K_VST => (op.w >> 4) >= 5,
                K_MOVMSK => (op.x & 1) != 0,
                K_VCVT_PD => mode == VM_V256 || (op.w & 4) != 0,
                K_VCVT_PH => mode == VM_V256 || ((op.x & 0x1F) != 0 && op.w != 0),
                K_VSHUF_RR | K_VSHUF_RM | K_VINT_RR | K_VINT_RM | K_VFP_RR | K_VFP_RM
                | K_VEXT_RR | K_VEXT_RM | K_VTEST_RR | K_VTEST_RM | K_VBROADCAST | K_PMOVX
                | K_VBLENDV_RR | K_VBLENDV_RM | K_VFMA_RR | K_VFMA_RM
                | K_VAES_RR | K_VAES_RM | K_VSHA_RR | K_VSHA_RM | K_VGFNI_RR | K_VGFNI_RM
                | K_VVNNI_RR | K_VVNNI_RM => mode == VM_V256,
                _ => false,
            };
            if reads_ymm {
                return 0;
            }
            match op.kind {
                K_VSHUF_RR | K_VSHUF_RM | K_VINT_RR | K_VINT_RM | K_VFP_RR | K_VFP_RM
                | K_VEXT_RR | K_VEXT_RM | K_MOVD_XG | K_CVTSI_R | K_CVTSI_M | K_VBROADCAST
                | K_PMOVX | K_VBLENDV_RR | K_VBLENDV_RM
                    if mode == VM_V128 =>
                {
                    mask |= 1u16 << (op.r0 & 15);
                }
                K_VFMA_RR | K_VFMA_RM if mode != VM_V256 => {
                    mask |= 1u16 << (op.r0 & 15);
                }
                K_VCVT_PD if mode == VM_V128 || ((op.x & 0x1F) >= 2 && mode != VM_LEG) => {
                    mask |= 1u16 << (op.r0 & 15);
                }
                _ => {}
            }
        }
        mask
    }

    /// Backward liveness of guest `xmm0..15` upper bits (`[127:32]` and `[127:64]`): bit `r`
    /// is clear in `xmm_hi32_live[k]` (resp. `xmm_hi64_live[k]`) only if bits `[127:32]` (resp.
    /// `[127:64]`) of `xmm r` are provably overwritten before any instruction in `ops[k..body]`,
    /// side-exit, or block exit can read them.
    pub(super) fn compute_xmm_hi_live(&mut self, body: usize) {
        use fast::*;
        let hw = hw_range_enabled();
        let mut live32 = 0xFFFFu16;
        let mut live64 = 0xFFFFu16;
        self.xmm_hi32_live[body] = live32;
        self.xmm_hi64_live[body] = live64;
        for k in (0..body).rev() {
            let op = self.ops[k];
            // Ops that can raise `#GP`/`#PF` or exit to soft-flush expose full XMM registers.
            if op.kind == K_SYS_MISC && matches!(op.x & 0x3F, 4 | 5 | 7 | 14 | 15 | 16) {
                live32 = 0xFFFF;
                live64 = 0xFFFF;
                self.xmm_hi32_live[k] = live32;
                self.xmm_hi64_live[k] = live64;
                continue;
            }
            // When software range checks are active, any memory op can side-exit and expose
            // full XMM registers to the interpreter.
            if !hw && (op.base != RNONE || op.index != RNONE || Self::chk_of(&op) == Chk::Full) {
                let is_mem = matches!(
                    op.kind,
                    K_MOV_RM
                        | K_MOV_MR
                        | K_MOV_MI
                        | K_MOVZX_RM
                        | K_MOVSX_RM
                        | K_ALU_RM
                        | K_ALU_MR
                        | K_ALU_MI
                        | K_CMPJ_RM
                        | K_IMUL_RM
                        | K_IMUL_RMI
                        | K_INC_M
                        | K_DEC_M
                        | K_COMI_RM
                        | K_CVTSI_M
                        | K_CVTF2I_M
                        | K_VSHUF_RM
                        | K_VFP_RM
                        | K_VINT_RM
                        | K_VST
                        | K_MMX_VSHUF_RM
                        | K_MMX_VINT_RM
                );
                if is_mem {
                    live32 = 0xFFFF;
                    live64 = 0xFFFF;
                    self.xmm_hi32_live[k] = live32;
                    self.xmm_hi64_live[k] = live64;
                    continue;
                }
            }
            let v256 = (op.w & 3) == VM_V256;
            let sub = op.x & 0x3F;
            match xmm_class(&op) {
                XClass::Free => {}
                XClass::Aware if !v256 => match op.kind {
                    K_VFP_RR | K_VFP_RM
                        if matches!(sub, 0..=11 | VF_SQRTSS | VF_SQRTSD | VF_CVTSS2SD | VF_CVTSD2SS) =>
                    {
                        let d = op.r0 & 15;
                        let s1 = (op.imm >> 8) as u8 & 15;
                        let out_64 = matches!(sub, 6..=11 | VF_SQRTSD | VF_CVTSS2SD);
                        let in_b_64 = matches!(sub, 6..=11 | VF_SQRTSD | VF_CVTSD2SS);
                        let in_a_64 = matches!(sub, 6..=11);
                        let d_live64 = (live64 & (1u16 << d)) != 0;
                        let d_live32 = (live32 & (1u16 << d)) != 0;
                        if out_64 {
                            // Writes [63:0] of d, copies [127:64] from s1.
                            live64 &= !(1u16 << d);
                            live32 &= !(1u16 << d);
                            if d_live64 {
                                live64 |= 1u16 << s1;
                                live32 |= 1u16 << s1;
                            }
                        } else {
                            // Writes [31:0] of d, copies [127:32] from s1.
                            live64 &= !(1u16 << d);
                            live32 &= !(1u16 << d);
                            if d_live64 {
                                live64 |= 1u16 << s1;
                                live32 |= 1u16 << s1;
                            } else if d_live32 {
                                live32 |= 1u16 << s1;
                            }
                        }
                        if in_a_64 {
                            live32 |= 1u16 << s1;
                        }
                        if op.kind == K_VFP_RR && in_b_64 {
                            live32 |= 1u16 << (op.r1 & 15);
                        }
                    }
                    K_VFP_RR | K_VFP_RM if matches!(sub, 12..=23) => {
                        let d = op.r0 & 15;
                        let s1 = (op.imm >> 8) as u8 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                        live32 |= 1u16 << s1;
                        live64 |= 1u16 << s1;
                        if op.kind == K_VFP_RR {
                            let s2 = op.r1 & 15;
                            live32 |= 1u16 << s2;
                            live64 |= 1u16 << s2;
                        }
                    }
                    K_VSHUF_RM if matches!((sub, op.w >> 4), (VS_ZX32, 2) | (VS_ZX64, 3) | (VS_MOV, 4)) => {
                        let d = op.r0 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                    }
                    K_VSHUF_RR if sub == VS_ZX32 => {
                        let d = op.r0 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                    }
                    K_VSHUF_RR if sub == VS_ZX64 => {
                        let d = op.r0 & 15;
                        let s2 = op.r1 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                        // Reads bits [63:0] (includes [63:32]) of s2.
                        live32 |= 1u16 << s2;
                    }
                    K_VSHUF_RR if sub == VS_MOV => {
                        let d = op.r0 & 15;
                        let s2 = op.r1 & 15;
                        let dl32 = (live32 & (1u16 << d)) != 0;
                        let dl64 = (live64 & (1u16 << d)) != 0;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                        if dl32 {
                            live32 |= 1u16 << s2;
                        }
                        if dl64 {
                            live64 |= 1u16 << s2;
                        }
                    }
                    K_VSHUF_RR if matches!(sub, VS_MRG32 | VS_MRG64) => {
                        let d = op.r0 & 15;
                        let s1 = (op.imm >> 8) as u8 & 15;
                        let s2 = op.r1 & 15;
                        let dl32 = (live32 & (1u16 << d)) != 0;
                        let dl64 = (live64 & (1u16 << d)) != 0;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                        if sub == VS_MRG64 {
                            if dl64 {
                                live64 |= 1u16 << s1;
                                live32 |= 1u16 << s1;
                            }
                            live32 |= 1u16 << s2;
                        } else {
                            if dl64 {
                                live64 |= 1u16 << s1;
                                live32 |= 1u16 << s1;
                            } else if dl32 {
                                live32 |= 1u16 << s1;
                            }
                        }
                    }
                    K_VSHUF_RR if sub == VS_XOR && ((op.imm >> 8) as u8 & 15) == (op.r1 & 15) => {
                        let d = op.r0 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                    }
                    K_MOVD_XG => {
                        let d = op.r0 & 15;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                    }
                    K_CVTSI_R | K_CVTSI_M => {
                        let d = op.r0 & 15;
                        let s1 = (op.imm >> 8) as u8 & 15;
                        let is_sd = (op.x & 0x3F) != 0;
                        let dl32 = (live32 & (1u16 << d)) != 0;
                        let dl64 = (live64 & (1u16 << d)) != 0;
                        live32 &= !(1u16 << d);
                        live64 &= !(1u16 << d);
                        if is_sd {
                            if dl64 {
                                live64 |= 1u16 << s1;
                                live32 |= 1u16 << s1;
                            }
                        } else if dl64 {
                            live64 |= 1u16 << s1;
                            live32 |= 1u16 << s1;
                        } else if dl32 {
                            live32 |= 1u16 << s1;
                        }
                    }
                    K_COMI_RR | K_COMI_RM => {
                        if (op.x & 0x3F) != 0 {
                            live32 |= 1u16 << (op.r0 & 15);
                            if op.kind == K_COMI_RR {
                                live32 |= 1u16 << (op.r1 & 15);
                            }
                        }
                    }
                    K_CVTF2I_R => {
                        if (op.x & 1) != 0 {
                            live32 |= 1u16 << (op.r1 & 15);
                        }
                    }
                    K_CVTF2I_M => {}
                    K_MOVD_GX => {
                        if op.w == 64 {
                            live32 |= 1u16 << (op.r1 & 15);
                        }
                    }
                    K_VST if matches!(op.w >> 4, 2 | 3) => {
                        if (op.w >> 4) == 3 {
                            live32 |= 1u16 << (op.r1 & 15);
                        }
                    }
                    _ => {
                        live32 = 0xFFFF;
                        live64 = 0xFFFF;
                    }
                },
                _ => {
                    live32 = 0xFFFF;
                    live64 = 0xFFFF;
                }
            }
            self.xmm_hi32_live[k] = live32;
            self.xmm_hi64_live[k] = live64;
        }
    }

    /// True iff `op` is a pure register/immediate op that cannot read `Avx512State::zmm_hi`,
    /// access guest memory, raise an architectural fault (`#DE`/`#GP`/`#UD`), or take `EXIT_SIDE`.
    fn is_non_faulting_zmm_prefix_op(op: &fast::FastOp) -> bool {
        use fast::*;
        match op.kind {
            K_NOP | K_MOV_RR | K_MOV_RI | K_MOVZX_RR | K_MOVSX_RR | K_LEA | K_ALU_RR | K_ALU_RI
            | K_INC_R | K_DEC_R | K_SHIFT_RI | K_SHIFT_RCL | K_CMOV_RR | K_SETCC_R | K_CMPJ_RR
            | K_CMPJ_RI | K_VSHUF_RR | K_VINT_RR | K_VFP_RR | K_MOVD_XG | K_MOVD_GX | K_CVTSI_R
            | K_COMI_RR | K_CVTF2I_R | K_IMUL_RR | K_IMUL_RRI | K_NEG_R | K_NOT_R | K_CX | K_VZU
            | K_BSF_RR | K_BT_RR | K_BT_RI | K_ROT_RI | K_XCHG_RR | K_BSWAP_R | K_BSR_RR
            | K_TZCNT_RR | K_LZCNT_RR | K_POPCNT_RR | K_BIT_RR | K_BIT_RI | K_SHD_RI | K_SHD_RCL
            | K_ROT_RCL | K_XADD_RR | K_CMPXCHG_RR | K_FLAG_OP | K_MOVMSK | K_BMI_RR
            | K_VTEST_RR | K_VBLENDV_RR | K_VFMA_RR | K_VEXT_RR | K_VAES_RR | K_VSHA_RR
            | K_VGFNI_RR | K_VVNNI_RR => true,
            K_MUL1_R => (op.x & 0x3F) < 2, // mul / imul only (div/idiv can #DE side-exit)
            K_PINSR | K_PEXTR | K_VBROADCAST | K_PMOVX | K_VCVT_PD | K_VCVT_PH => {
                (op.x & 0x20) == 0
            }
            // Lane ops store the memory discriminator in w, unlike the
            // families above. A memory extract has no vector destination,
            // and all memory forms end the non-faulting prefix.
            K_YMM_LANE => (op.x & 0x3F) == 5 || op.w == 0,
            _ => false,
        }
    }

    /// True if any op in `ops[..body]` may set `XBUD` bit 1 (`zmm_hi_dirty`) or leave via an
    /// unmodelled generic/system-state path (`K_AVX512`, `K_INSN`, `K_SYS_MISC`).
    fn block_has_zmm_writer(&self, body: usize) -> bool {
        use fast::*;
        self.ops[..body]
            .iter()
            .any(|op| matches!(op.kind, K_AVX512 | K_INSN | K_SYS_MISC))
    }

    /// Bitmask of guest ZMM0..15 registers whose upper 256-bit half (`[511:256]`) is cleared by
    /// any VEX-128 / VEX-256 / `vzeroupper` / `vzeroall` / `vcvtph` op anywhere in `ops[..body]`.
    fn block_all_vex_zmm_mask(&self, body: usize) -> u16 {
        use fast::*;
        let mut mask = 0u16;
        for op in &self.ops[..body] {
            let mode = op.w & 3;
            match op.kind {
                K_VZU => mask = 0xFFFF,
                K_YMM_LANE => match op.x & 0x1F {
                    0..=4 => mask |= 1u16 << (op.r0 & 15),
                    _ => mask = 0xFFFF,
                },
                K_VSHUF_RR | K_VSHUF_RM | K_VINT_RR | K_VINT_RM | K_VFP_RR | K_VFP_RM
                | K_VEXT_RR | K_VEXT_RM | K_MOVD_XG | K_CVTSI_R | K_CVTSI_M | K_PINSR
                | K_VBROADCAST | K_PMOVX | K_VCVT_PD | K_VFMA_RR | K_VFMA_RM | K_VBLENDV_RR
                | K_VBLENDV_RM | K_VAES_RR | K_VAES_RM | K_VGFNI_RR | K_VGFNI_RM | K_VVNNI_RR
                | K_VVNNI_RM
                    if mode != VM_LEG =>
                {
                    mask |= 1u16 << (op.r0 & 15);
                }
                K_VCVT_PH | K_VMASKMOV | K_VGATHER => {
                    mask |= 1u16 << (op.r0 & 15);
                }
                _ => {}
            }
        }
        mask
    }

    /// Bitmask of guest ZMM0..15 registers whose upper 256-bit half (`[511:256]`) is cleared by
    /// non-faulting prefix VEX-128 / VEX-256 / `vzeroupper` / `vzeroall` ops in `ops[..body]`,
    /// stopping before the first op that can read `zmm_hi`, touch memory, fault, or side-exit.
    /// Any VEX ops after that barrier emit per-instruction `clear_zmm_hi` after faulting checks
    /// succeed so an earlier `EXIT_SIDE` or fault never exposes prematurely cleared `zmm_hi`.
    pub(super) fn block_vex_zmm_mask(&self, body: usize) -> u16 {
        use fast::*;
        let mut mask = 0u16;
        for op in &self.ops[..body] {
            if !Self::is_non_faulting_zmm_prefix_op(op) {
                break;
            }
            let mode = op.w & 3;
            match op.kind {
                K_VZU => mask = 0xFFFF,
                K_YMM_LANE => match op.x & 0x1F {
                    0..=4 => mask |= 1u16 << (op.r0 & 15),
                    _ => mask = 0xFFFF, // vzeroall
                },
                K_VSHUF_RR | K_VINT_RR | K_VFP_RR | K_VEXT_RR | K_MOVD_XG | K_CVTSI_R | K_PINSR
                | K_VBROADCAST | K_PMOVX | K_VCVT_PD | K_VFMA_RR | K_VBLENDV_RR | K_VAES_RR
                | K_VGFNI_RR | K_VVNNI_RR
                    if mode != VM_LEG =>
                {
                    mask |= 1u16 << (op.r0 & 15);
                }
                K_VCVT_PH => {
                    mask |= 1u16 << (op.r0 & 15);
                }
                _ => {}
            }
        }
        mask
    }

    /// Emit a single 1-cycle register-only `tbnz x8, #{0|1}, #cold` check calling `clear_ymm_hi`
    /// out-of-line with `(zmm_mask << 16) | ymm_mask`. Clobbers nothing on the fast path.
    pub(super) fn emit_ymm_zmm_clear_check(&mut self, ymm_mask: u16, zmm_mask: u16) {
        if ymm_mask != 0 {
            self.flush_ymm_dirty();
        }
        let bit = if ymm_mask != 0 { 0 } else { 1 };
        let fix = self.a.tbnz(XBUD, bit);
        let packed = ((zmm_mask as u32) << 16) | (ymm_mask as u32);
        self.ymm_colds.push((fix, self.a.pos, packed));
    }

    /// Zero `Avx512State::zmm_hi[reg]` (`ZMM[reg][511:256]`) for a VEX-128 / VEX-256 / XOP-128
    /// write: 0 instructions when already proven clean, else a single 1-cycle `tbnz XBUD, #1, #cold`
    /// that is never taken unless AVX-512 dirtied `zmm_hi`.
    pub(super) fn clear_zmm_hi(&mut self, reg: u8) {
        let r = reg & 15;
        let bit = 1u16 << r;
        if self.zmm_clean & bit != 0 {
            return;
        }
        let fix = self.a.tbnz(XBUD, 1);
        self.ymm_colds.push((fix, self.a.pos, (bit as u32) << 16));
        self.zmm_clean |= bit;
    }

    /// Flush coalesced `ymm_dirty` bitmask `m` into `Cpu::jx.ymm_dirty` and set bit 0 of `XBUD`.
    /// Preserves all guest GPRs, `T0..T6`, and NZCV (clobbers only `XS`, and `XA` if `m` is not
    /// a 32-bit ARM64 logical immediate).
    pub(super) fn flush_ymm_dirty_mask(&mut self, m: u16) {
        if m == 0 {
            return;
        }
        self.xa_key = None;
        self.a.ldr(16, XS, XCPU, OFF_YMM_DIRTY);
        if let Some(imm) = enc_logic_imm(m as u64, false) {
            self.a.logic_ri(false, 1, XS, XS, imm);
        } else {
            self.a.movz(false, XA, m as u32, 0);
            self.a.logic_rr(false, 1, XS, XS, XA, 0, 0);
        }
        self.ymm_dirty_written = true;
        self.a.str(16, XS, XCPU, OFF_YMM_DIRTY);
        self.a.logic_ri(true, 1, XBUD, XBUD, enc_logic_imm(1, true).unwrap());
    }

    /// Flush any pending coalesced `ymm_dirty` bits accumulated by 256-bit ops in this block.
    pub(super) fn flush_ymm_dirty(&mut self) {
        let m = self.ymm_dirty_pending;
        if m != 0 {
            self.ymm_dirty_pending = 0;
            self.flush_ymm_dirty_mask(m);
        }
    }

    /// Record a direct write into pinned `ymm_hi[reg]` (`v(8+reg)` for `reg < 8`): updates
    /// block-local clean/pending masks and zeroes architectural `Avx512State::zmm_hi[reg]`.
    pub(super) fn mark_ymm_hi_written(&mut self, reg: u8) {
        let r = reg & 15;
        let bit = 1u16 << r;
        self.ymm_clean &= !bit;
        self.ymm_dirty_pending |= bit;
        self.ymm_dirty_written = true;
        self.clear_zmm_hi(r);
    }

    /// Write 128-bit vector `v_src` into `ymm_hi[reg]` (pinned `v(8+reg)` for `reg < 8` when
    /// `xpin`, else `Cpu::ymm_hi[reg]`), queue `reg` in the block-coalesced `ymm_dirty` mask,
    /// and zero `Avx512State::zmm_hi[reg]` (VEX-256 clears bits `[511:256]`).
    pub(super) fn write_ymm_hi(&mut self, reg: u8, v_src: u32) {
        let r = reg & 15;
        if let Some(vy) = self.yh_reg(r) {
            self.a.v_mov(vy, v_src);
        } else {
            self.a.str(128, v_src, XCPU, OFF_YMM_HI + (r as u32) * 16);
        }
        self.mark_ymm_hi_written(r);
    }

    /// Zero `ymm_hi[reg]` and `Avx512State::zmm_hi[reg]` for a VEX-128 / XOP-128 op (0 instructions
    /// when already proven clean).
    pub(super) fn clear_ymm_hi(&mut self, reg: u8) {
        let r = reg & 15;
        let bit = 1u16 << r;
        if self.ymm_clean & bit == 0 {
            if let Some(vy) = self.yh_reg(r) {
                self.a.v_zero(vy);
            } else {
                self.a.zero128(XCPU, OFF_YMM_HI + (r as u32) * 16);
            }
            self.ymm_clean |= bit;
            self.ymm_dirty_pending &= !bit;
        }
        self.clear_zmm_hi(r);
    }

    /// Inline call of the host function `h` (`DF_PLAIN` builtin or `inline_variant`: at most
    /// 8 integer args / 4 XMM args, never re-enters guest code) with the register effects of
    /// the interpreter's `host_call` / `host_tail_call`.
    pub(super) fn plain_call(
        &mut self,
        h: usize,
        hva: u64,
        _lbk: [u8; 4],
        tail: bool,
        bail: Option<(u64, u64)>,
        src: u64,
        needs_xmm: bool,
    ) {
        self.plain_call_emitted = true;
        if tail {
            self.a.ldr(64, T3, g(4), 0);
            self.a.add_imm(true, g(4), g(4), 8);
        }
        // Zero-spill inline fast paths for the hottest Win32 leaf calls (no XMM/GPR spills,
        // no FPCR save/restore, no `blr`), falling back to the regular `plain_call` on any
        // slow-path condition (uninitialized clock/backend, contention, unaligned CS, etc.).
        let fast_done = if bail.is_none() {
            self.emit_inline_plain_fast_path(h, tail)
        } else {
            None
        };
        if tail {
            self.a.str(64, T3, XCPU, OFF_RIP);
        }
        // Ensure `XBUD` bit 0 reflects any 256-bit writes earlier in this block before `spill_xmm`
        // tests `XBUD` bit 0 to decide whether `v8..v15` (`ymm_hi[0..7]`) must be spilled.
        self.flush_ymm_dirty();
        // AAPCS64 designates `v16..v31` as caller-saved; even integer-only `DF_PLAIN` builtins
        // (e.g. NEON `memcpy`/`memset` or LLVM auto-vectorized Rust) can clobber `v16..v31`,
        // so pinned XMM registers must always be spilled before `blr` and reloaded afterward.
        let compact = self.opt & OPT_PLAIN != 0;
        if self.xpin {
            // Fall through when the previous plain call already spilled XMM.
            // Blocks using vectors reload on entry, so they always need a spill.
            if compact && !needs_xmm && self.xmm_reload_cold.is_none() && self.plain_spill_cold.is_none() {
                let fix = self.a.tbz(XBUD, 2);
                self.plain_spill_cold = Some((fix, self.a.pos));
            } else {
                self.a.bl_to(self.spill_xmm);
            }
        }
        // Preserve x7 before marshalling the eighth argument, and restore it
        // independently of the XCPU load. Like the shared indirect-call stub,
        // this is valid only for a non-reentrant plain leaf. The final 8 bytes
        // of the 16-byte aligned frame are reserved for the guest FPCR.
        let save_ras = self.ras_miss != 0;
        // An unconditional plain call replaces RAX. Borrow its callee-saved
        // host register for XCPU and preserve only the other eight registers.
        // A guarded call can bail out and still needs the original RAX.
        let borrow_rax = compact && save_ras && bail.is_none() && !needs_xmm;
        if compact {
            self.mov_host_lit(XA, h, hva, bail.is_some(), src);
            if borrow_rax {
                self.a.mov_rr(true, g(0), XCPU);
                self.a.stp_pre(XRAS, XBUD, 31, -64);
                self.a.stp_x(9, 10, 31, 16);
                self.a.stp_x(11, 12, 31, 32);
                self.a.stp_x(13, 14, 31, 48);
            } else {
                self.a.stp_pre(14, XCPU, 31, -80);
                self.a.stp_x(XBUD, 9, 31, 16);
                self.a.stp_x(10, 11, 31, 32);
                self.a.stp_x(12, 13, 31, 48);
                if save_ras {
                    self.a.str(64, XRAS, 31, 64);
                }
            }
        } else if save_ras {
            self.a.str(64, XRAS, XCPU, OFF_RAS);
        }
        // `DF_PLAIN` builtins are real Win32/CRT `extern "win64"` functions (never `DF_GAME_REPL`),
        // so pass full 64-bit guest GPRs matching real x86-64 hardware and `xfer_plain`.
        for (j, gi) in [1u8, 2, 8, 9].into_iter().enumerate() {
            self.a.mov_rr(true, j as u32, g(gi));
        }
        self.a.ldp_x(4, 5, g(4), 0x20);
        self.a.ldp_x(6, 7, g(4), 0x30);
        // q0..q3 = xmm0..3 only when the callee takes/returns float values (`inline_variant`).
        if needs_xmm {
            if compact {
                self.a.ldp_q(0, 1, XCPU, OFF_XMM as i32);
                self.a.ldp_q(2, 3, XCPU, (OFF_XMM + 32) as i32);
            } else {
                for q in 0..4 {
                    self.a.ldr(128, q, XCPU, OFF_XMM + 16 * q);
                }
            }
        }
        if !compact {
            self.a.addsub_ri(true, true, false, 31, 31, 80, false);
            self.a.stp_x(8, 9, 31, 0);
            self.a.stp_x(10, 11, 31, 16);
            self.a.stp_x(12, 13, 31, 32);
            self.a.stp_x(14, 15, 31, 48);
            self.mov_host_lit(XA, h, hva, bail.is_some(), src);
        }
        if needs_xmm {
            self.a.call_with_host_fpcr(if compact { 72 } else { 64 });
        } else {
            self.a.blr(XA);
        }
        if borrow_rax {
            self.a.mov_rr(true, XCPU, g(0));
            self.a.ldp_x(9, 10, 31, 16);
            self.a.ldp_x(11, 12, 31, 32);
            self.a.ldp_x(13, 14, 31, 48);
            self.a.ldp_post(XRAS, XBUD, 31, 64);
        } else if compact {
            // Start the budget load early. It feeds the following block and
            // the next spill decision on successive calls.
            self.a.ldp_x(XBUD, 9, 31, 16);
            if save_ras {
                self.a.ldr(64, XRAS, 31, 64);
            }
            self.a.ldp_x(10, 11, 31, 32);
            self.a.ldp_x(12, 13, 31, 48);
            self.a.ldp_post(14, XCPU, 31, 80);
        } else {
            self.a.ldp_x(8, 9, 31, 0);
            self.a.ldp_x(10, 11, 31, 16);
            self.a.ldp_x(12, 13, 31, 32);
            self.a.ldp_x(14, 15, 31, 48);
            self.a.addsub_ri(true, false, false, 31, 31, 80, false);
            if save_ras {
                self.a.ldr(64, XRAS, XCPU, OFF_RAS);
            }
        }
        if let Some((target, fall)) = bail {
            let ok = self.a.cbnz(true, 0);
            if tail {
                self.a.addsub_ri(true, true, false, g(4), g(4), 8, false); // undo the pop
            }
            self.xfer_to_src(target, fall, tail as u32, src);
            self.a.bind(ok);
        }
        self.a.mov_rr(true, g(0), 0);
        // Only write `q0` back to `Cpu::xmm[0]` and reload pinned vectors for float-ABI
        // (`needs_xmm`) callees; integer-only `DF_PLAIN` callees leave `XBUD` bit 2 (`xmm_spilled`)
        // set so back-to-back integer host calls skip all XMM spills and reloads.
        if needs_xmm {
            self.a.str(128, 0, XCPU, OFF_XMM);
            if self.xpin {
                self.a.bl_to(self.reload_xmm);
            }
        }
        self.set_lb(0, 64);
        self.flush_lb();
        if tail {
            self.emit_tail_return(None);
        }
        if let Some(d) = fast_done {
            self.a.bind(d);
        }
    }

    /// Return to the caller after an inline tail-jump `plain_call`. When `ret_ip_reg` is `Some`,
    /// that register holds the popped guest return address (skipping the `OFF_RIP` store/load on
    /// the fast path and storing it only on the cold budget exit); otherwise `cpu.rip` holds it.
    /// Pops the shadow RAS (`ret x2`) when enabled (matching `Term::Ret` and dynamic
    /// `plain_ret_jmp` in `stubs.rs`) and routes RAS misses through `ras_miss_ic` when enabled.
    fn emit_tail_return(&mut self, ret_ip_reg: Option<u32>) {
        if let Some(r) = ret_ip_reg {
            self.a.mov_rr(true, T0, r);
        } else {
            self.a.ldr(64, T0, XCPU, OFF_RIP);
        }
        if self.ras_miss != 0 {
            let bud_fix = if budget_backedge_enabled() {
                Some(self.a.tbnz(XBUD, 63))
            } else {
                None
            };
            self.a.ldp_x(1, 2, XRAS, 0);
            self.a.addsub_ri(true, true, false, XA, XRAS, 16, false);
            self.a.logic_rr(true, 2, 1, 1, T0, 0, 0); // eor x1, x1, x0
            let miss = self.a.cbnz(true, 1);
            self.a.bfxil0(XRAS, XA, 16);
            self.a.ret_r(2);
            if let Some(bf) = bud_fix {
                self.a.bind(bf);
                if ret_ip_reg.is_some() {
                    self.a.str(64, T0, XCPU, OFF_RIP);
                }
                self.a.movz(false, T0, EXIT_RIP as u32, 0);
                self.a.b_to(self.exit);
            }
            if ic_enabled() && self.ras_miss_ic != 0 {
                self.ic_colds.push(IcCold::RetRasMiss {
                    miss_fix: miss,
                    slot_idx: super::cache::ic_slot_idx(self.ops[self.ops.len() - 1].ip),
                });
            } else {
                self.a.bind(miss);
                self.a.b_to(self.ras_miss);
            }
        } else {
            self.a.b_to(self.lookup_rip);
        }
    }

    /// Emit a zero-spill inline ARM64 fast path inside [`Self::plain_call`] for the hottest
    /// Win32 leaf exports (`QueryPerformanceCounter`, `timeGetTime`/`GetTickCount*`,
    /// `EnterCriticalSection`/`LeaveCriticalSection`, `XInputGetState*`, `SwitchToThread`).
    /// Returns a branch fixup to bind at the end of `plain_call` (or `None` when not matched
    /// or `tail == true`, in which case the fast path returns directly via `emit_tail_return`).
    fn emit_inline_plain_fast_path(&mut self, h: usize, tail: bool) -> Option<usize> {
        #[derive(Clone, Copy)]
        enum InlineKind {
            Qpc,
            TimeMs32,
            TimeMs64,
            EnterCs,
            LeaveCs,
            XInput { ex: bool },
            SwitchToThread,
            ThreadId,
            LastError,
            TlsGet,
            TlsSet,
            SrwAcqExcl { try_only: bool },
            SrwAcqShared { try_only: bool },
            SrwRelExcl,
            SrwRelShared,
        }
        struct Table {
            qpc: [usize; 4],
            time_ms32: [usize; 4],
            time_ms64: [usize; 2],
            enter_cs: [usize; 4],
            leave_cs: [usize; 4],
            xinput: [usize; 2],
            xinput_ex: [usize; 2],
            switch_thread: [usize; 4],
            thread_id: [usize; 5],
            last_error: [usize; 3],
            tls_get: [usize; 3],
            tls_set: [usize; 3],
            srw_acq_excl: [usize; 5],
            srw_try_excl: [usize; 3],
            srw_acq_sh: [usize; 5],
            srw_try_sh: [usize; 3],
            srw_rel_excl: [usize; 5],
            srw_rel_sh: [usize; 5],
        }
        static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
        let t = TABLE.get_or_init(|| {
            let lk = |dll: &str, sym: &str| win32_rt::lookup(dll, sym).map_or(0, |p| p as usize);
            Table {
                qpc: [
                    win32_rt::kernel32::time::QueryPerformanceCounter as *const () as usize,
                    win32_rt::ntdll::RtlQueryPerformanceCounter as *const () as usize,
                    lk("kernel32.dll", "QueryPerformanceCounter"),
                    lk("ntdll.dll", "RtlQueryPerformanceCounter"),
                ],
                time_ms32: [
                    win32_rt::misc::winmm::timeGetTime as *const () as usize,
                    win32_rt::kernel32::time::GetTickCount as *const () as usize,
                    lk("winmm.dll", "timeGetTime"),
                    lk("kernel32.dll", "GetTickCount"),
                ],
                time_ms64: [
                    win32_rt::kernel32::time::GetTickCount64 as *const () as usize,
                    lk("kernel32.dll", "GetTickCount64"),
                ],
                enter_cs: [
                    win32_rt::sync::EnterCriticalSection as *const () as usize,
                    win32_rt::ntdll::RtlEnterCriticalSection as *const () as usize,
                    lk("kernel32.dll", "EnterCriticalSection"),
                    lk("ntdll.dll", "RtlEnterCriticalSection"),
                ],
                leave_cs: [
                    win32_rt::sync::LeaveCriticalSection as *const () as usize,
                    win32_rt::ntdll::RtlLeaveCriticalSection as *const () as usize,
                    lk("kernel32.dll", "LeaveCriticalSection"),
                    lk("ntdll.dll", "RtlLeaveCriticalSection"),
                ],
                xinput: [
                    win32_rt::misc::xinput1_4::XInputGetState as *const () as usize,
                    lk("xinput1_4.dll", "XInputGetState"),
                ],
                xinput_ex: [
                    win32_rt::misc::xinput1_4::XInputGetStateEx as *const () as usize,
                    lk("xinput1_4.dll", "XInputGetStateEx"),
                ],
                switch_thread: [
                    win32_rt::kernel32::time::SwitchToThread as *const () as usize,
                    win32_rt::misc::msvcp140::_Thrd_yield as *const () as usize,
                    lk("kernel32.dll", "SwitchToThread"),
                    lk("msvcp140.dll", "_Thrd_yield"),
                ],
                thread_id: [
                    win32_rt::kernel32::threads::GetCurrentThreadId as *const () as usize,
                    win32_rt::misc::msvcp140::_Thrd_id as *const () as usize,
                    lk("kernel32.dll", "GetCurrentThreadId"),
                    lk("kernelbase.dll", "GetCurrentThreadId"),
                    lk("msvcp140.dll", "_Thrd_id"),
                ],
                last_error: [
                    win32_rt::kernel32::process::GetLastError as *const () as usize,
                    lk("kernel32.dll", "GetLastError"),
                    lk("kernelbase.dll", "GetLastError"),
                ],
                tls_get: [
                    win32_rt::kernel32::threads::TlsGetValue as *const () as usize,
                    lk("kernel32.dll", "TlsGetValue"),
                    lk("kernelbase.dll", "TlsGetValue"),
                ],
                tls_set: [
                    win32_rt::kernel32::threads::TlsSetValue as *const () as usize,
                    lk("kernel32.dll", "TlsSetValue"),
                    lk("kernelbase.dll", "TlsSetValue"),
                ],
                srw_acq_excl: [
                    win32_rt::sync::AcquireSRWLockExclusive as *const () as usize,
                    win32_rt::ntdll::RtlAcquireSRWLockExclusive as *const () as usize,
                    lk("kernel32.dll", "AcquireSRWLockExclusive"),
                    lk("kernelbase.dll", "AcquireSRWLockExclusive"),
                    lk("ntdll.dll", "RtlAcquireSRWLockExclusive"),
                ],
                srw_try_excl: [
                    win32_rt::sync::TryAcquireSRWLockExclusive as *const () as usize,
                    lk("kernel32.dll", "TryAcquireSRWLockExclusive"),
                    lk("kernelbase.dll", "TryAcquireSRWLockExclusive"),
                ],
                srw_acq_sh: [
                    win32_rt::sync::AcquireSRWLockShared as *const () as usize,
                    win32_rt::ntdll::RtlAcquireSRWLockShared as *const () as usize,
                    lk("kernel32.dll", "AcquireSRWLockShared"),
                    lk("kernelbase.dll", "AcquireSRWLockShared"),
                    lk("ntdll.dll", "RtlAcquireSRWLockShared"),
                ],
                srw_try_sh: [
                    win32_rt::sync::TryAcquireSRWLockShared as *const () as usize,
                    lk("kernel32.dll", "TryAcquireSRWLockShared"),
                    lk("kernelbase.dll", "TryAcquireSRWLockShared"),
                ],
                srw_rel_excl: [
                    win32_rt::sync::ReleaseSRWLockExclusive as *const () as usize,
                    win32_rt::ntdll::RtlReleaseSRWLockExclusive as *const () as usize,
                    lk("kernel32.dll", "ReleaseSRWLockExclusive"),
                    lk("kernelbase.dll", "ReleaseSRWLockExclusive"),
                    lk("ntdll.dll", "RtlReleaseSRWLockExclusive"),
                ],
                srw_rel_sh: [
                    win32_rt::sync::ReleaseSRWLockShared as *const () as usize,
                    win32_rt::ntdll::RtlReleaseSRWLockShared as *const () as usize,
                    lk("kernel32.dll", "ReleaseSRWLockShared"),
                    lk("kernelbase.dll", "ReleaseSRWLockShared"),
                    lk("ntdll.dll", "RtlReleaseSRWLockShared"),
                ],
            }
        });
        let kind = if t.qpc.contains(&h) {
            InlineKind::Qpc
        } else if t.time_ms32.contains(&h) {
            InlineKind::TimeMs32
        } else if t.time_ms64.contains(&h) {
            InlineKind::TimeMs64
        } else if t.enter_cs.contains(&h) {
            InlineKind::EnterCs
        } else if t.leave_cs.contains(&h) {
            InlineKind::LeaveCs
        } else if t.xinput.contains(&h) {
            InlineKind::XInput { ex: false }
        } else if t.xinput_ex.contains(&h) {
            InlineKind::XInput { ex: true }
        } else if t.switch_thread.contains(&h) {
            InlineKind::SwitchToThread
        } else if t.thread_id.contains(&h) {
            InlineKind::ThreadId
        } else if t.last_error.contains(&h) {
            InlineKind::LastError
        } else if t.tls_get.contains(&h) {
            InlineKind::TlsGet
        } else if t.tls_set.contains(&h) {
            InlineKind::TlsSet
        } else if t.srw_acq_excl.contains(&h) {
            InlineKind::SrwAcqExcl { try_only: false }
        } else if t.srw_try_excl.contains(&h) {
            InlineKind::SrwAcqExcl { try_only: true }
        } else if t.srw_acq_sh.contains(&h) {
            InlineKind::SrwAcqShared { try_only: false }
        } else if t.srw_try_sh.contains(&h) {
            InlineKind::SrwAcqShared { try_only: true }
        } else if t.srw_rel_excl.contains(&h) {
            InlineKind::SrwRelExcl
        } else if t.srw_rel_sh.contains(&h) {
            InlineKind::SrwRelShared
        } else {
            return None;
        };

        let mut slow_branches: Vec<usize> = Vec::new();
        let mut fast_join: Vec<usize> = Vec::new();
        match kind {
            InlineKind::Qpc => {
                self.mov_qpc_lit(XA);
                self.a.ldp_x(T0, T1, XA, 0); // x0 = mode, x1 = mult
                self.a.addsub_ri(true, true, true, ZR, T0, 1, false); // cmp x0, #1
                slow_branches.push(self.a.bcond(NE));
                self.a.mrs_cntvct(T0);
                self.a.ldr(64, T2, XA, 16); // offset
                self.a.umulh(T0, T0, T1);
                self.a.addsub_rr(true, false, false, T0, T0, T2, 0);
                self.a.str(64, T0, g(1), 0); // *lpPerformanceCount = result
                self.a.movz(false, g(0), 1, 0); // return TRUE
            }
            InlineKind::TimeMs32 | InlineKind::TimeMs64 => {
                self.mov_qpc_lit(XA);
                self.a.ldp_x(T0, T1, XA, 0); // x0 = mode, x1 = mult
                self.a.addsub_ri(true, true, true, ZR, T0, 1, false);
                slow_branches.push(self.a.bcond(NE));
                self.a.mrs_cntvct(T0);
                self.a.ldr(64, T2, XA, 16); // offset
                self.a.umulh(T0, T0, T1);
                self.a.addsub_rr(true, false, false, T0, T0, T2, 0);
                // Exact for all u64: floor(x * ceil(2^75 / 10_000) / 2^75).
                self.a.mov_imm(true, T1, 0x346d_c5d6_3886_594b);
                self.a.umulh(T0, T0, T1);
                self.a.lsr_i(true, T0, T0, 11);
                let is64 = matches!(kind, InlineKind::TimeMs64);
                self.a.mov_rr(is64, g(0), T0);
            }
            InlineKind::EnterCs => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                slow_branches.push(self.a.cbz(true, XA));
                self.a.ldr(32, XA, XA, 0x48); // w16 = tid (zero-extended)
                slow_branches.push(self.a.cbz(false, XA));
                self.a.ldr(64, XS, g(1), 0x10); // owning_thread
                self.a.addsub_rr(true, true, true, ZR, XS, XA, 0);
                let rec = self.a.bcond(EQ);
                self.a.addsub_ri(true, false, false, XS, g(1), 8, false);
                self.a.movn(false, T2, 0, 0); // w2 = -1
                self.a.casa(32, T2, ZR, XS); // Acquire CAS -1 -> 0
                self.a.addsub_ri(false, false, true, ZR, T2, 1, false); // cmn w2, #1
                slow_branches.push(self.a.bcond(NE));
                self.a.str(64, XA, g(1), 0x10); // owning_thread = tid
                self.a.movz(false, T2, 1, 0);
                self.a.str(32, T2, g(1), 0x0c); // recursion_count = 1
                self.a.movz(false, g(0), 0, 0);
                fast_join.push(self.a.b());
                self.a.bind(rec);
                self.a.ldr(32, T2, g(1), 0x0c);
                self.a.addsub_ri(false, true, true, ZR, T2, 0, false);
                slow_branches.push(self.a.bcond(LE));
                self.a.addsub_ri(false, false, true, T2, T2, 1, false);
                slow_branches.push(self.a.bcond(VS));
                self.a.str(32, T2, g(1), 0x0c);
                self.a.movz(false, g(0), 0, 0);
            }
            InlineKind::LeaveCs => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.ldr(32, T2, g(1), 0x0c);
                self.a.addsub_ri(false, true, true, ZR, T2, 1, false);
                slow_branches.push(self.a.bcond(LT));
                let rec = self.a.bcond(GT);
                self.a.ldr(64, XA, g(1), 0x10); // save owning_thread
                self.a.str(32, ZR, g(1), 0x0c); // recursion_count = 0
                self.a.str(64, ZR, g(1), 0x10); // owning_thread = 0
                self.a.addsub_ri(true, false, false, XS, g(1), 8, false);
                self.a.movz(false, T2, 0, 0); // expected = 0
                self.a.movn(false, T0, 0, 0); // desired = -1
                self.a.casl(32, T2, T0, XS); // Release CAS 0 -> -1
                let contended = self.a.cbnz(false, T2);
                self.a.movz(false, g(0), 0, 0);
                fast_join.push(self.a.b());
                self.a.bind(contended);
                self.a.movz(false, T2, 1, 0);
                self.a.str(32, T2, g(1), 0x0c);
                self.a.str(64, XA, g(1), 0x10);
                slow_branches.push(self.a.b());
                self.a.bind(rec);
                self.a.addsub_ri(false, true, false, T2, T2, 1, false);
                self.a.str(32, T2, g(1), 0x0c);
                self.a.movz(false, g(0), 0, 0);
            }
            InlineKind::XInput { ex } => {
                slow_branches.push(self.a.cbz(true, g(2)));
                self.a.addsub_ri(false, true, true, ZR, g(1), 4, false);
                slow_branches.push(self.a.bcond(HS));
                self.mov_xinput_lit(XA);
                self.a.ldr(64, T2, XA, 0); // ready
                slow_branches.push(self.a.cbz(true, T2));
                self.a.addsub_ri(true, false, false, XA, XA, 32, false);
                self.a.mov_rr(false, T2, g(1)); // zero-extend u32 user
                self.a.addsub_rr(true, false, false, XA, XA, T2, 5); // &slots[user]
                self.a.ldar(32, T2, XA); // seq1
                slow_branches.push(self.a.tbnz(T2, 0));
                self.a.ldr(32, XS, XA, 4); // connected
                let conn = self.a.cbnz(false, XS);
                self.a.dmb_ishld();
                self.a.ldr(32, XS, XA, 0); // seq2
                self.a.addsub_rr(false, true, true, ZR, T2, XS, 0);
                slow_branches.push(self.a.bcond(NE));
                self.a.movz(false, g(0), 1167, 0); // ERROR_DEVICE_NOT_CONNECTED
                fast_join.push(self.a.b());
                self.a.bind(conn);
                self.a.ldp_x(T0, T1, XA, 8); // w0, w1
                self.a.dmb_ishld();
                self.a.ldr(32, XS, XA, 0); // seq2
                self.a.addsub_rr(false, true, true, ZR, T2, XS, 0);
                slow_branches.push(self.a.bcond(NE));
                if !ex {
                    self.a.logic_ri(true, 0, T0, T0, enc_logic_imm(!(1u64 << 42), true).unwrap());
                }
                self.a.str(64, T0, g(2), 0);
                self.a.str(64, T1, g(2), 8);
                self.a.movz(false, g(0), 0, 0); // ERROR_SUCCESS
            }
            InlineKind::SwitchToThread => {
                self.a.ldr(32, T2, XCPU, OFF_SWITCH_YIELD);
                self.a.addsub_ri(false, false, false, T2, T2, 1, false);
                self.a.str(32, T2, XCPU, OFF_SWITCH_YIELD);
                self.a.logic_ri(false, 3, ZR, T2, enc_logic_imm(63, false).unwrap());
                slow_branches.push(self.a.bcond(EQ));
                self.a.isb();
                self.a.movz(false, g(0), 0, 0); // FALSE
            }
            InlineKind::ThreadId => {
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                slow_branches.push(self.a.cbz(true, XA));
                self.a.ldr(32, XS, XA, 0x48);
                slow_branches.push(self.a.cbz(false, XS));
                self.a.mov_rr(false, g(0), XS);
            }
            InlineKind::LastError => {
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                slow_branches.push(self.a.cbz(true, XA));
                self.a.ldr(32, g(0), XA, 0x68);
            }
            InlineKind::TlsGet => {
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                slow_branches.push(self.a.cbz(true, XA));
                self.a.mov_rr(false, T2, g(1));
                self.a.addsub_ri(false, true, true, ZR, T2, 64, false);
                let exp = self.a.bcond(HS);
                self.a.addsub_rr(true, false, false, XS, XA, T2, 3);
                self.a.str(32, ZR, XA, 0x68);
                self.a.ldr(64, g(0), XS, 0x1480);
                fast_join.push(self.a.b());
                self.a.bind(exp);
                self.a.addsub_ri(false, true, false, T2, T2, 64, false);
                self.a.addsub_ri(false, true, true, ZR, T2, 1024, false);
                slow_branches.push(self.a.bcond(HS));
                self.a.ldr(64, XS, XA, 0x1780);
                slow_branches.push(self.a.cbz(true, XS));
                self.a.addsub_rr(true, false, false, XS, XS, T2, 3);
                self.a.str(32, ZR, XA, 0x68);
                self.a.ldr(64, g(0), XS, 0);
            }
            InlineKind::TlsSet => {
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                slow_branches.push(self.a.cbz(true, XA));
                self.a.mov_rr(false, T2, g(1));
                self.a.addsub_ri(false, true, true, ZR, T2, 64, false);
                let exp = self.a.bcond(HS);
                self.a.addsub_rr(true, false, false, XS, XA, T2, 3);
                self.a.str(64, g(2), XS, 0x1480);
                self.a.movz(false, g(0), 1, 0);
                fast_join.push(self.a.b());
                self.a.bind(exp);
                self.a.addsub_ri(false, true, false, T2, T2, 64, false);
                self.a.addsub_ri(false, true, true, ZR, T2, 1024, false);
                slow_branches.push(self.a.bcond(HS));
                self.a.ldr(64, XS, XA, 0x1780);
                slow_branches.push(self.a.cbz(true, XS));
                self.a.addsub_rr(true, false, false, XS, XS, T2, 3);
                self.a.str(64, g(2), XS, 0);
                self.a.movz(false, g(0), 1, 0);
            }
            InlineKind::SrwAcqExcl { try_only } => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.movz(true, T2, 0, 0);
                self.a.movz(true, XS, 1, 0);
                self.a.casa(64, T2, XS, g(1));
                if try_only {
                    let miss = self.a.cbnz(true, T2);
                    self.a.movz(false, g(0), 1, 0);
                    fast_join.push(self.a.b());
                    self.a.bind(miss);
                    self.a.logic_ri(true, 3, ZR, T2, enc_logic_imm(!6u64, true).unwrap());
                    slow_branches.push(self.a.bcond(EQ));
                    self.a.movz(false, g(0), 0, 0);
                } else {
                    slow_branches.push(self.a.cbnz(true, T2));
                }
            }
            InlineKind::SrwAcqShared { try_only } => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.ldr(64, T2, g(1), 0);
                if try_only {
                    let b0 = self.a.tbnz(T2, 0);
                    let b1 = self.a.tbnz(T2, 2);
                    self.a.addsub_ri(true, false, false, XS, T2, 8, false);
                    self.a.mov_rr(true, XA, T2);
                    self.a.casa(64, T2, XS, g(1));
                    self.a.addsub_rr(true, true, true, ZR, T2, XA, 0);
                    slow_branches.push(self.a.bcond(NE));
                    self.a.movz(false, g(0), 1, 0);
                    fast_join.push(self.a.b());
                    self.a.bind(b0);
                    self.a.bind(b1);
                    self.a.movz(false, g(0), 0, 0);
                } else {
                    slow_branches.push(self.a.tbnz(T2, 0));
                    slow_branches.push(self.a.tbnz(T2, 2));
                    self.a.addsub_ri(true, false, false, XS, T2, 8, false);
                    self.a.mov_rr(true, XA, T2);
                    self.a.casa(64, T2, XS, g(1));
                    self.a.addsub_rr(true, true, true, ZR, T2, XA, 0);
                    slow_branches.push(self.a.bcond(NE));
                }
            }
            InlineKind::SrwRelExcl => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.movz(true, T2, 1, 0);
                self.a.casl(64, T2, ZR, g(1));
                self.a.addsub_ri(true, true, true, ZR, T2, 1, false);
                slow_branches.push(self.a.bcond(NE));
            }
            InlineKind::SrwRelShared => {
                slow_branches.push(self.a.cbz(true, g(1)));
                self.a.logic_ri(true, 3, ZR, g(1), enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.ldr(64, T2, g(1), 0);
                slow_branches.push(self.a.cbz(true, T2));
                self.a.logic_ri(true, 3, ZR, T2, enc_logic_imm(7, true).unwrap());
                slow_branches.push(self.a.bcond(NE));
                self.a.addsub_ri(true, true, false, XS, T2, 8, false);
                self.a.mov_rr(true, XA, T2);
                self.a.casl(64, T2, XS, g(1));
                self.a.addsub_rr(true, true, true, ZR, T2, XA, 0);
                slow_branches.push(self.a.bcond(NE));
            }
        }
        for f in fast_join {
            self.a.bind(f);
        }
        self.set_lb(0, 64);
        self.flush_lb();
        let done = if tail {
            self.emit_tail_return(Some(T3));
            None
        } else {
            Some(self.a.b())
        };
        for f in slow_branches {
            self.a.bind(f);
        }
        done
    }

    pub(super) fn side_exit_here(&mut self, k: usize) -> usize {
        self.side_exits.push(SideExit {
            fix: usize::MAX,
            k,
            fs: self.fs,
            lb: self.lb,
            xd: self.xd,
            pf: self.pf,
            ymm_dirty_pending: self.ymm_dirty_pending,
            x87_top_known: self.x87_top_known,
            x87_top_dirty: self.x87_top_dirty,
            x87_sw_top_dirty: self.x87_sw_top_dirty,
            zero_branch: self.zero_branch,
        });
        self.side_exits.len() - 1
    }

    /// `if !(0x1_0000 <= a < 2^47) goto side_exit[se]`.
    pub(super) fn range_check_to(&mut self, a: u32, se: usize) {
        if hw_range_enabled() {
            return;
        }
        self.a.addsub_ri(true, true, false, XS, a, 0x10, true);
        self.a.lsr_i(true, XS, XS, 47);
        let f = self.a.cbnz(true, XS);
        self.bind_side_exit(se, f);
    }

    /// Make branch `f` (to be bound out of line) take side exit `se`.
    pub(super) fn bind_side_exit(&mut self, se: usize, f: usize) {
        // Chain multiple branches to the same side exit through per-site stubs.
        let s = &self.side_exits[se];
        let (
            k,
            fs,
            lb,
            xd,
            pf,
            ymm_dirty_pending,
            x87_top_known,
            x87_top_dirty,
            x87_sw_top_dirty,
            zero_branch,
        ) = (
            s.k,
            s.fs,
            s.lb,
            s.xd,
            s.pf,
            s.ymm_dirty_pending,
            s.x87_top_known,
            s.x87_top_dirty,
            s.x87_sw_top_dirty,
            s.zero_branch,
        );
        if s.fix == usize::MAX {
            self.side_exits[se].fix = f;
        } else {
            self.side_exits.push(SideExit {
                fix: f,
                k,
                fs,
                lb,
                xd,
                pf,
                ymm_dirty_pending,
                x87_top_known,
                x87_top_dirty,
                x87_sw_top_dirty,
                zero_branch,
            });
        }
    }

    /// Range check of op `k`'s own memory operand `a` outside [`Self::mem_access`] (ops that
    /// only validate the address): as the lead of a base-register group it covers the group.
    pub(super) fn range_check_op(&mut self, k: usize, a: u32, se: usize) {
        if hw_range_enabled() {
            return;
        }
        if self.grp_k != k {
            if let Grp::Lead { lo, id } = self.grp[k] {
                self.grp_k = k;
                if lo != 0 {
                    self.a.addsub_ri(true, true, false, XS, a, (-(lo as i32)) as u32, false);
                    self.range_check_to(XS, se);
                } else {
                    self.range_check_to(a, se);
                }
                self.grp_ok |= 1u64 << id;
                return;
            }
            if let Grp::Member { id } = self.grp[k] {
                if self.grp_ok & (1u64 << id) != 0 {
                    // Range already covered by the group's lead.
                    self.grp_k = k;
                    return;
                }
            }
        }
        self.range_check_to(a, se);
    }

    /// `AW2_JIT_MEMCHK` bit 2: group the body's `[base+disp]` accesses (no index, no GS,
    /// base not rsp, |disp| < 4096) by base register and base value (no write to the base in
    /// between, from the iced write sets), at most 4 KiB apart. Groups of two or more get a
    /// `Lead` (first access, range-checks the lowest address) and `Member`s.
    /// Only ops whose first range-checked access is unconditional and is their own memory
    /// operand take part (the lead's check must dominate every member).
    fn plan_groups(&mut self, starts: u32) {
        use fast::*;
        if hw_range_enabled() || memchk_mask() & 4 == 0 {
            return;
        }
        // (base, base version, op, disp) in program order (fixed stack arrays, zero heap allocs).
        let mut acc = [(0u8, 0u16, 0usize, 0i64); BLK_MAX_INSNS];
        let mut acc_n = 0usize;
        let mut ver = [0u16; 16];
        for k in 0..self.ops.len() {
            if starts & (1 << k) != 0 {
                // A later displacement must never pull the successor's
                // fault check in front of a predecessor's memory effects.
                for v in &mut ver {
                    *v += 1;
                }
            }
            let op = self.ops[k];
            let kind_ok = if k < self.body {
                matches!(
                    op.kind,
                    K_MOV_RM
                        | K_MOV_MR
                        | K_MOV_MI
                        | K_MOVZX_RM
                        | K_MOVSX_RM
                        | K_ALU_RM
                        | K_ALU_MR
                        | K_ALU_MI
                        | K_CMPJ_RM
                        | K_IMUL_RM
                        | K_IMUL_RMI
                        | K_INC_M
                        | K_DEC_M
                        | K_COMI_RM
                        | K_CVTSI_M
                        | K_CVTF2I_M
                        | K_VSHUF_RM
                        | K_VFP_RM
                        | K_VINT_RM
                        | K_VST
                )
            } else {
                matches!(op.kind, K_CALL_M | K_JMP_M)
            };
            let b = op.base;
            if kind_ok && b < RNONE && b != 4 && op.index == RNONE && (-4095..=4095).contains(&op.disp) {
                acc[acc_n] = (b, ver[b as usize], k, op.disp);
                acc_n += 1;
            }
            let w = self.wr[k];
            for (r, v) in ver.iter_mut().enumerate() {
                if w & (1 << r) != 0 {
                    *v = v.wrapping_add(1);
                }
            }
        }
        let mut id = 0u8;
        let mut done = [false; BLK_MAX_INSNS];
        let mut mem = [0usize; BLK_MAX_INSNS];
        for i in 0..acc_n {
            if done[i] || id >= 64 {
                continue;
            }
            let (b, v, _, _) = acc[i];
            // Members: same base value, greedily while the span stays within 4 KiB (with
            // 32 bytes for the widest 256-bit vector access).
            mem[0] = i;
            let mut mem_n = 1usize;
            let (mut lo, mut hi) = (acc[i].3, acc[i].3);
            for j in i + 1..acc_n {
                if done[j] || acc[j].0 != b || acc[j].1 != v {
                    continue;
                }
                let (nl, nh) = (lo.min(acc[j].3), hi.max(acc[j].3));
                if nh + 32 - nl > 0x1000 {
                    continue;
                }
                (lo, hi) = (nl, nh);
                mem[mem_n] = j;
                mem_n += 1;
            }
            if mem_n < 2 {
                continue;
            }
            for (n, &j) in mem[..mem_n].iter().enumerate() {
                done[j] = true;
                let k = acc[j].2;
                self.grp[k] = if n == 0 { Grp::Lead { lo: (lo - acc[j].3) as i16, id } } else { Grp::Member { id } };
            }
            id += 1;
        }
    }

    /// After op `k`: drop the "rsp 8-aligned" fact unless rsp was left alone or moved by a
    /// multiple of 8 (`and rsp, -8k` establishes it), and maintain intra-block `rsp_alias`
    /// tracking (`mov rax, rsp` / `lea rbp, [rsp + disp]` MSVC frame-pointer prologues).
    pub(super) fn track_rsp(&mut self, k: usize) {
        use fast::*;
        let w = self.wr[k];
        let op = self.ops[k];
        if self.has_wr && w != 0 {
            let keep_alias = match op.kind {
                K_MOV_RR if op.w == 64 && (self.rsp_alias & (1u16 << (op.r1 & 15))) != 0 => Some(op.r0 & 15),
                K_LEA
                    if op.w == 64
                        && op.base < RNONE
                        && op.index == RNONE
                        && (self.rsp_alias & (1u16 << op.base)) != 0
                        && (-0x10_0000..=0x10_0000).contains(&op.disp) =>
                {
                    Some(op.r0 & 15)
                }
                K_ALU_RI if op.w == 64 && (self.rsp_alias & (1u16 << (op.r0 & 15))) != 0 => {
                    match op.x & 0x3F {
                        A_ADD | A_SUB if op.imm.min(op.imm.wrapping_neg()) <= 0x10_0000 => Some(op.r0 & 15),
                        A_AND if (op.imm as i64) < 0 && (op.imm as i64) >= -4096 => Some(op.r0 & 15),
                        _ => None,
                    }
                }
                _ => None,
            };
            self.rsp_alias &= !w;
            if let Some(r) = keep_alias {
                self.rsp_alias |= 1u16 << r;
            }
            self.rsp_alias |= 1u16 << 4;
        }
        if w & (1 << 4) == 0 {
            return;
        }
        let keep = match op.kind {
            K_PUSH_R | K_POP_R => op.r0 != 4,
            K_PUSH_I | K_PUSH_M | K_POP_M => true,
            K_ALU_RI if op.r0 == 4 && op.w == 64 => match op.x & 0x3F {
                A_ADD | A_SUB => op.imm % 8 == 0,
                A_AND if op.imm & 7 == 0 => {
                    self.rsp_al = true;
                    true
                }
                _ => false,
            },
            K_LEA => op.r0 == 4 && op.w == 64 && op.base == 4 && op.index == RNONE && op.disp % 8 == 0,
            _ => false,
        };
        if !keep {
            self.rsp_al = false;
        }
    }

    /// Whether PE `IMAGE_VOLATILE_METADATA::VolatileAccessTable` explicitly marks instruction `k`
    /// as a volatile/atomic memory access.
    #[inline(always)]
    pub(super) fn is_explicit_volatile(&self, k: usize) -> bool {
        self.vol_meta
            .as_ref()
            .is_some_and(|m| m.is_volatile_access_va(self.ops[k].ip))
    }

    /// Whether PE `IMAGE_VOLATILE_METADATA` certifies that instruction `k` is a non-volatile
    /// memory access whose TSO ordering may be safely elided. Explicit `LOCK` atomics and
    /// fences never call this and remain unconditionally ordered.
    #[inline(always)]
    pub(super) fn can_elide_tso(&self, k: usize) -> bool {
        self.vol_meta
            .as_ref()
            .is_some_and(|m| m.can_elide_tso_va(self.ops[k].ip))
    }

    /// Whether a non-atomic scalar load/store at instruction `k` requires TSO ordering.
    ///
    /// Explicit `VolatileAccessTable` entries take precedence over the `PORT_JIT_STACK_TSO=0`
    /// stack-slot shortcut: Windows binaries can share the address of a stack-allocated volatile
    /// or atomic variable with another thread, and MSVC `/volatileMetadata` marks those `[rsp+disp]`
    /// accesses explicitly.
    #[inline(always)]
    pub(super) fn scalar_tso(&self, k: usize, chk: Chk, ld: bool) -> bool {
        if !mem::tso() || (chk == Chk::Ro && ld) {
            return false;
        }
        if self.is_explicit_volatile(k) {
            return true;
        }
        if chk == Chk::Stack && !stack_tso() {
            return false;
        }
        !self.can_elide_tso(k)
    }

    /// Whether a 128/256-bit vector load/store at instruction `k` requires TSO barriers.
    #[inline(always)]
    pub(super) fn vec_tso(&self, k: usize, chk: Chk, ld: bool) -> bool {
        if !mem::tso_vec() || (chk == Chk::Ro && ld) {
            return false;
        }
        if self.is_explicit_volatile(k) {
            return true;
        }
        if chk == Chk::Stack && !stack_tso() {
            return false;
        }
        !self.can_elide_tso(k)
    }

    /// Whether a bulk string/memcpy instruction (`rep movs`/`stos`/`lods`/`scas`/`cmps`) at
    /// instruction `k` requires TSO ordering.
    #[inline(always)]
    pub(super) fn memcpy_tso(&self, k: usize) -> bool {
        if !mem::tso_memcpy() {
            return false;
        }
        if self.is_explicit_volatile(k) {
            return true;
        }
        !self.can_elide_tso(k)
    }

    /// `AW2_JIT_MEMCHK` bit 3: displacement for `ldapur`/`stlur [x23, #disp]` if op `k`'s
    /// `[rsp+disp]` operand (scalar, TSO stack accesses) qualifies: `disp` fits 9 bits and
    /// `disp % 8 + size <= 8`, so with rsp 8-aligned the access stays inside one 16-byte
    /// granule (FEAT_LSE2: no alignment fault, single-copy atomic). rsp alignment is tested
    /// once (side exit at op `k`) until rsp is rewritten.
    pub(super) fn rsp_slot(&mut self, k: usize, op: &FastOp, bits: u32) -> Option<i32> {
        if !host().has(HostFeatures::LSE2 | HostFeatures::LRCPC2)
            || memchk_mask() & 8 == 0
            || !self.scalar_tso(k, Chk::Stack, true)
            || op.base != 4
            || op.index != RNONE
            || bits > 64
        {
            return None;
        }
        let d = op.disp;
        if !(-256..=255).contains(&d) || (d & 7) + (bits / 8) as i64 > 8 {
            return None;
        }
        if bits > 8 && !self.rsp_al {
            let se = self.side_exit_here(k);
            self.a.logic_ri(true, 0, XS, g(4), enc_logic_imm(7, true).unwrap());
            let f = self.a.cbnz(true, XS);
            self.bind_side_exit(se, f);
            self.rsp_al = true;
        }
        Some(d as i32)
    }

    /// `AW2_JIT_BUDGET_BACKEDGE`: whether the block tests the budget before its terminator.
    /// Every cycle of translated code passes a backward direct transfer (target <= block
    /// start: forward-only chains are finite), a RAS `ret` or a lookup stub (which tests).
    pub(super) fn term_tests_budget(&self, term: &Term) -> bool {
        let ip0 = self.ops[0].ip;
        match *term {
            Term::Fall(_) => false,
            Term::Jcc { target, .. } | Term::Loop { target, .. } => target <= ip0,
            Term::JccPair { t1, t2, .. } => t1 <= ip0 || t2 <= ip0,
            Term::Jmp(t) | Term::Call(t) => !self.target_host && t <= ip0,
            Term::Ret => self.ras_miss != 0 && !budget_light_enabled(),
            Term::CallR | Term::CallM | Term::JmpR | Term::JmpM => false,
        }
    }

    // --- memory ---

    /// Effective address of `op`'s memory operand into `dst` (or an existing register).
    pub(super) fn addr_into(&mut self, op: &FastOp, dst: u32) -> u32 {
        if dst == XA {
            self.xa_key = None;
        }
        let s = (op.x >> 6) as u32;
        let b_reg = op.base & 0x1F;
        let gs = (op.base & fast::B_GS) != 0;
        let a32 = (op.base & fast::B_ADDR32) != 0;
        let x = !a32;
        let disp = if a32 { op.disp as i32 as i64 } else { op.disp };
        let hb = b_reg != RNONE;
        let hi = op.index != RNONE;
        let r = if hb && hi {
            self.a.addsub_rr(x, false, false, dst, g(b_reg), g(op.index), s);
            if disp != 0 {
                self.a.add_imm(x, dst, dst, disp);
            }
            dst
        } else if hb {
            if disp == 0 && !a32 {
                if !gs {
                    return g(b_reg);
                }
                g(b_reg)
            } else if disp == 0 {
                self.a.mov_rr(false, dst, g(b_reg));
                dst
            } else {
                self.a.add_imm(x, dst, g(b_reg), disp);
                dst
            }
        } else if hi {
            if s == 0 {
                if disp == 0 && !a32 {
                    if !gs {
                        return g(op.index);
                    }
                    g(op.index)
                } else if disp == 0 {
                    self.a.mov_rr(false, dst, g(op.index));
                    dst
                } else {
                    self.a.add_imm(x, dst, g(op.index), disp);
                    dst
                }
            } else {
                self.a.lsl_i(x, dst, g(op.index), s);
                if disp != 0 {
                    self.a.add_imm(x, dst, dst, disp);
                }
                dst
            }
        } else {
            self.a.mov_imm(x, dst, if a32 { (disp as u32) as u64 } else { disp as u64 });
            dst
        };
        if gs {
            self.a.ldr(64, XS, XCPU, OFF_TEB);
            self.a.addsub_rr(true, false, false, dst, r, XS, 0);
            return dst;
        }
        r
    }

    pub(super) fn chk_of(op: &FastOp) -> Chk {
        if op.base == 4 && op.index == RNONE {
            Chk::Stack
        } else if op.base == RNONE
            && op.index == RNONE
            && ro_plain_enabled()
            && in_ro_data(op.ip, op.disp as u64, 32)
        {
            // (A GS prefix sets a flag bit in `base`, so `base == RNONE` excludes it.)
            Chk::Ro
        } else if op.base == RNONE
            && op.index == RNONE
            && memchk_mask() & 2 != 0
            && (0x1_0000..0x8000_0000_0000).contains(&(op.disp as u64))
        {
            // Constant address known valid at translation time (out-of-range constants keep
            // the run-time check, which always side-exits).
            Chk::Abs((op.disp as u64 & 15) as u8)
        } else {
            Chk::Full
        }
    }

    /// Context-aware [`Self::chk_of`] that also classifies accesses off intra-block `rsp`
    /// frame-pointer aliases (`mov rax, rsp; movaps [rax - 0x18], xmm6`) as [`Chk::Stack`].
    pub(super) fn chk_of_op(&self, op: &FastOp) -> Chk {
        if op.base < RNONE
            && op.index == RNONE
            && (op.base == 4
                || ((self.rsp_alias & (1u16 << op.base)) != 0
                    && (-0x10_0000..=0x10_0000).contains(&op.disp)))
        {
            Chk::Stack
        } else {
            Self::chk_of(op)
        }
    }

    /// Guest load of `bits` at host register `a` into `dst` (zero-extended).
    pub(super) fn load(&mut self, k: usize, dst: u32, a: u32, bits: u32, chk: Chk) {
        self.mem_access(k, true, dst, a, bits, chk);
    }

    pub(super) fn store(&mut self, k: usize, src: u32, a: u32, bits: u32, chk: Chk) {
        self.mem_access(k, false, src, a, bits, chk);
    }

    /// Guest load/store for bulk string/memcpy ops (`rep movs`/`stos`/`lods`/`scas`/`cmps`),
    /// gated by `PORT_JIT_TSO_MEMCPY` and PE `VolatileMetadata`.
    pub(super) fn load_memcpy(&mut self, k: usize, dst: u32, a: u32, bits: u32, chk: Chk) {
        let tso = self.memcpy_tso(k);
        self.mem_access_with_tso(k, true, dst, a, bits, chk, tso);
    }

    pub(super) fn store_memcpy(&mut self, k: usize, src: u32, a: u32, bits: u32, chk: Chk) {
        let tso = self.memcpy_tso(k);
        self.mem_access_with_tso(k, false, src, a, bits, chk, tso);
    }

    /// Guest load of `bits` from `op`'s memory operand into `dst`, using direct `[base, #disp]`
    /// addressing (`ldapur`/`ldr`/`ldur`) when possible instead of `add x16, base, #disp`.
    pub(super) fn load_op(&mut self, k: usize, dst: u32, op: &FastOp, bits: u32) {
        self.mem_access_op(k, true, dst, op, bits);
    }

    /// Guest store of `bits` from `src` to `op`'s memory operand, using direct `[base, #disp]`
    /// addressing (`stlur`/`str`/`stur`) when possible.
    pub(super) fn store_op(&mut self, k: usize, src: u32, op: &FastOp, bits: u32) {
        self.mem_access_op(k, false, src, op, bits);
    }

    pub(super) fn mem_access_op(&mut self, k: usize, ld: bool, reg: u32, op: &FastOp, bits: u32) {
        // Fast thread-private TEB access (`gs:[disp]`, e.g. `mov rax, gs:[0x58]` for TLS):
        // 2 plain instructions under `hw_range_enabled()` (or 3 + null check otherwise).
        if op.base == (RNONE | fast::B_GS)
            && op.index == RNONE
            && bits <= 64
            && op.disp >= 0
            && op.disp < 4096
            && ((op.disp as u64) & ((bits / 8) as u64 - 1)) == 0
        {
            self.xa_key = None;
            if !hw_range_enabled() {
                let se = self.side_exit_here(k);
                self.a.ldr(64, XA, XCPU, OFF_TEB);
                let f = self.a.cbz(true, XA);
                self.bind_side_exit(se, f);
            } else {
                self.a.ldr(64, XA, XCPU, OFF_TEB);
            }
            self.a.ldst_ui(ld, bits, reg, XA, op.disp as u32);
            return;
        }
        if op.base < RNONE && op.index == RNONE && bits <= 64 {
            let b = g(op.base);
            let d = op.disp;
            let mut chk = self.chk_of_op(op);
            let tso = self.scalar_tso(k, chk, ld);
            let lse2 = self.lse2_enabled();
            let bytes = (bits / 8) as u64;
            let use_plain_ui = !tso && d >= 0 && ((d as u64) & (bytes - 1)) == 0 && ((d as u64) / bytes) < 4096;
            let use_plain_ur = !tso && !use_plain_ui && (-256..=255).contains(&d);
            let unscaled_tso = host().has(HostFeatures::LRCPC2) && (lse2 || bits == 8);
            let use_tso_ur = tso && unscaled_tso && (-256..=255).contains(&d);
            if use_plain_ui || use_plain_ur || use_tso_ur {
                let mut lead_lo = 0i32;
                let mut lead = None;
                if chk == Chk::Full && self.grp_k != k {
                    match self.grp[k] {
                        Grp::Lead { lo, id } => {
                            self.grp_k = k;
                            lead_lo = lo as i32;
                            lead = Some(id);
                        }
                        Grp::Member { id } if self.grp_ok & (1u64 << id) != 0 => {
                            self.grp_k = k;
                            chk = Chk::Align;
                        }
                        _ => {}
                    }
                }
                if chk == Chk::Full && !hw_range_enabled() {
                    let se = self.side_exit_here(k);
                    let min_d = d + lead_lo as i64;
                    if (0..4096).contains(&min_d) && d < 4096 {
                        self.range_check_to(b, se);
                    } else if min_d < 0 && -min_d < 4096 {
                        self.a.addsub_ri(true, true, false, XS, b, (-min_d) as u32, false);
                        self.range_check_to(XS, se);
                    } else {
                        self.a.add_imm(true, XS, b, min_d);
                        self.range_check_to(XS, se);
                    }
                    if let Some(id) = lead {
                        self.grp_ok |= 1u64 << id;
                    }
                }
                if use_tso_ur {
                    self.a.ldapur_stlur(ld, bits, reg, b, d as i32);
                } else if use_plain_ui {
                    self.a.ldst_ui(ld, bits, reg, b, d as u32);
                } else {
                    self.a.ldur_stur(ld, bits, reg, b, d as i32);
                }
                return;
            }
            // Large displacement `[base + disp]` with `hw_range_enabled()` + `ldapur/stlur`:
            // reuse an existing `XA = base + prev_hi` window when `disp - prev_hi` fits signed
            // 9 bits, otherwise cache a 512-byte-aligned window `hi = (disp + 256) & !0x1FF`
            // (preserving exact 4 KiB-aligned windows for `±255` around 4 KiB boundaries).
            if hw_range_enabled() && (!tso || unscaled_tso) {
                let cached_lo = match self.xa_key {
                    Some((kb, RNONE, 0, prev_hi)) if kb == op.base => {
                        d.checked_sub(prev_hi).filter(|lo| (-256..=255).contains(lo))
                    }
                    _ => None,
                };
                let lo = if let Some(lo) = cached_lo {
                    Some(lo)
                } else if let Some(sum) = d.checked_add(256) {
                    let hi = sum & !0x1FF;
                    let lo = d.wrapping_sub(hi);
                    if hi != 0 && (-256..=255).contains(&lo) {
                        self.a.add_imm(true, XA, b, hi);
                        self.xa_key = Some((op.base, RNONE, 0u8, hi));
                        Some(lo)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(lo) = lo {
                    if tso {
                        self.a.ldapur_stlur(ld, bits, reg, XA, lo as i32);
                    } else {
                        self.a.ldur_stur(ld, bits, reg, XA, lo as i32);
                    }
                    return;
                }
            }
            if !lse2 {
                if let Some(slot_d) = self.rsp_slot(k, op, bits) {
                    self.a.ldapur_stlur(ld, bits, reg, g(4), slot_d);
                    return;
                }
            }
        }
        // Indexed `[base + idx*scale + disp]` under `hw_range_enabled()`: reuse `XA` when
        // `disp - prev_hi` fits signed 9 bits, else compute `XA = base + (idx << scale) + hi`
        // (512-byte-aligned window) and emit direct `ldapur/stlur/ldur/stur [XA, #lo]`.
        if hw_range_enabled() && op.base < RNONE && op.index < RNONE && bits <= 64 {
            let chk = Self::chk_of(op);
            let tso = self.scalar_tso(k, chk, ld);
            let scale = op.x >> 6;
            let d = op.disp;
            let lg = match bits {
                8 => 0u8,
                16 => 1,
                32 => 2,
                _ => 3,
            };
            if !tso && d == 0 && (scale == 0 || (lg > 0 && scale == lg)) {
                self.a.ldst_reg(ld, bits, reg, g(op.base), g(op.index), scale != 0);
                return;
            }
            let lse2 = self.lse2_enabled();
            if !tso || (host().has(HostFeatures::LRCPC2) && (lse2 || bits == 8)) {
                let (ck_b, ck_i) = if scale == 0 && op.index < op.base {
                    (op.index, op.base)
                } else {
                    (op.base, op.index)
                };
                let cached_lo = match self.xa_key {
                    Some((kb, ki, ks, prev_hi)) if kb == ck_b && ki == ck_i && ks == scale => {
                        d.checked_sub(prev_hi).filter(|lo| (-256..=255).contains(lo))
                    }
                    _ => None,
                };
                let lo = if let Some(lo) = cached_lo {
                    Some(lo)
                } else if let Some(sum) = d.checked_add(256) {
                    let hi = sum & !0x1FF;
                    let lo = d.wrapping_sub(hi);
                    if (-256..=255).contains(&lo) {
                        self.a.addsub_rr(true, false, false, XA, g(op.base), g(op.index), scale as u32);
                        if hi != 0 {
                            self.a.add_imm(true, XA, XA, hi);
                        }
                        self.xa_key = Some((ck_b, ck_i, scale, hi));
                        Some(lo)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(lo) = lo {
                    if tso {
                        self.a.ldapur_stlur(ld, bits, reg, XA, lo as i32);
                    } else {
                        self.a.ldur_stur(ld, bits, reg, XA, lo as i32);
                    }
                    return;
                }
            }
        }
        let a = self.addr_into(op, XA);
        self.mem_access(k, ld, reg, a, bits, self.chk_of_op(op));
    }

    #[inline(always)]
    pub(super) fn lse2_enabled(&self) -> bool {
        lse2_trap_enabled() && !self.block_lse2_unaligned
    }

    pub(super) fn mem_access(&mut self, k: usize, ld: bool, reg: u32, a: u32, bits: u32, chk: Chk) {
        let tso = self.scalar_tso(k, chk, ld);
        self.mem_access_with_tso(k, ld, reg, a, bits, chk, tso);
    }

    pub(super) fn mem_access_with_tso(
        &mut self,
        k: usize,
        ld: bool,
        reg: u32,
        a: u32,
        bits: u32,
        chk: Chk,
        tso: bool,
    ) {
        let lg = match bits {
            8 => 0,
            16 => 1,
            32 => 2,
            _ => 3,
        };
        let mut chk = chk;
        // Base-register group role of op `k`'s (first) range-checked access.
        let mut lo = 0i32;
        let mut lead = None;
        if chk == Chk::Full && self.grp_k != k {
            match self.grp[k] {
                Grp::Lead { lo: l, id } => {
                    self.grp_k = k;
                    lo = l as i32;
                    lead = Some(id);
                }
                Grp::Member { id } if self.grp_ok & (1u64 << id) != 0 => {
                    self.grp_k = k;
                    chk = Chk::Align;
                }
                _ => {}
            }
        }
        let lse2 = self.lse2_enabled();
        let mut fix = None;
        let mut exit = None;
        let mut slow_lo = 0;
        let amask = (bits / 8 - 1) as u64;
        let mut inline_unaligned_tso = false;
        match chk {
            Chk::Full if hw_range_enabled() => {
                if bits > 8 && tso && !lse2 {
                    self.a.logic_ri(true, 0, XS, a, enc_logic_imm(amask, true).unwrap());
                    fix = Some(self.a.cbnz(true, XS));
                }
            }
            Chk::Full => {
                let se = self.side_exit_here(k);
                let combined = memchk_mask() & 1 != 0;
                if lo != 0 {
                    // Group lead: range-check the group's lowest address a + lo.
                    self.a.addsub_ri(true, true, false, XS, a, (-lo) as u32, false);
                    if bits == 8 || !tso || lse2 || !combined || (-lo) as u64 & amask != 0 {
                        self.range_check_to(XS, se);
                        if bits > 8 && tso && !lse2 {
                            self.a.logic_ri(true, 0, XS, a, enc_logic_imm(amask, true).unwrap());
                            fix = Some(self.a.cbnz(true, XS));
                        }
                    } else {
                        // a + lo has the alignment of a: one combined test.
                        self.a.addsub_ri(true, true, false, XS, XS, 0x10, true);
                        self.a.logic_ri(true, 0, XS, XS, enc_logic_imm(0xFFFF_8000_0000_0000 | amask, true).unwrap());
                        fix = Some(self.a.cbnz(true, XS));
                        exit = Some(se);
                        slow_lo = lo;
                    }
                } else if bits == 8 || !tso || lse2 {
                    self.range_check_to(a, se);
                } else if combined {
                    // (a - 0x10000) & (bits 47..63 | alignment bits): same test as below.
                    self.a.addsub_ri(true, true, false, XS, a, 0x10, true);
                    self.a.logic_ri(true, 0, XS, XS, enc_logic_imm(0xFFFF_8000_0000_0000 | amask, true).unwrap());
                    fix = Some(self.a.cbnz(true, XS));
                    exit = Some(se);
                } else {
                    self.a.addsub_ri(true, true, false, XS, a, 0x10, true);
                    self.a.ror_i(true, XS, XS, lg);
                    self.a.lsr_i(true, XS, XS, 47 - lg);
                    fix = Some(self.a.cbnz(true, XS));
                    exit = Some(se);
                }
                if let Some(id) = lead {
                    self.grp_ok |= 1u64 << id;
                }
            }
            Chk::Abs(align16) => {
                if bits > 8 && tso {
                    let bytes = (bits / 8) as u8;
                    if lse2 {
                        // Under FEAT_LSE2, `ldapr`/`stlr` only SIGBUS when crossing a 16-byte
                        // granule. Emit inline exact-TSO `ldr+dmb` / `dmb+str` for provably
                        // crossing constants instead of trapping and consuming an LSE2 slab slot.
                        if align16 + bytes > 16 {
                            inline_unaligned_tso = true;
                        }
                    } else if (align16 & (bytes - 1)) != 0 {
                        // Without FEAT_LSE2 trap recovery, emit inline exact-TSO for any provably
                        // misaligned constant instead of a dead runtime branch + SlowMem stub.
                        inline_unaligned_tso = true;
                    }
                }
            }
            Chk::Align | Chk::Stack | Chk::Ro => {
                if bits > 8 && tso && !lse2 {
                    self.a.logic_ri(true, 0, XS, a, enc_logic_imm(amask, true).unwrap());
                    fix = Some(self.a.cbnz(true, XS));
                }
            }
        }
        if inline_unaligned_tso {
            if ld {
                self.a.ldr(bits, reg, a, 0);
                self.a.dmb_ishld();
            } else {
                self.a.dmb_ishst();
                self.a.str(bits, reg, a, 0);
            }
        } else if tso {
            if ld {
                self.a.ldapr(bits, reg, a);
            } else {
                self.a.stlr(bits, reg, a);
            }
        } else if ld {
            self.a.ldr(bits, reg, a, 0);
        } else {
            self.a.str(bits, reg, a, 0);
        }
        if let Some(f) = fix {
            let back = self.a.pos;
            self.slow.push(SlowMem { fix: f, back, ld, reg, addr: a, bits, exit, lo: slow_lo });
        }
    }

    /// Store to op `k`'s already range-checked memory operand, preserving static alignment
    /// (`Chk::Abs`) and stack TSO classification (`Chk::Stack`) while omitting any range check.
    pub(super) fn store_checked_addr(&mut self, k: usize, src: u32, a: u32, bits: u32) {
        let chk = match self.chk_of_op(&self.ops[k]) {
            Chk::Full => Chk::Align,
            c => c,
        };
        self.mem_access(k, false, src, a, bits, chk);
    }

    // --- flags ---

    pub(super) fn set_lb(&mut self, i: u8, w: u8) {
        if self.lb_on && tracked(i) {
            self.lb[i as usize] = match w {
                8 => 8,
                16 => 16,
                _ => 0,
            };
        }
    }

    pub(super) fn flush_lb_reg(&mut self, i: usize) {
        if !self.lb_on {
            return;
        }
        let v = self.lb[i];
        if v == LB_NONE {
            return;
        }
        if v == 0 {
            self.a.str(8, ZR, XCPU, OFF_LB + i as u32);
        } else {
            self.a.movz(false, XS, v as u32, 0);
            self.a.str(8, XS, XCPU, OFF_LB + i as u32);
        }
        self.lb[i] = LB_NONE;
    }

    pub(super) fn flush_lb(&mut self) {
        if !self.lb_on {
            return;
        }
        if self.lazy {
            // Merged zero stores (AW2_JIT_FLAGLAZY).
            self.flush_lb_edge(0);
            return;
        }
        for i in TRACKED {
            self.flush_lb_reg(i as usize);
        }
    }

    /// Store `code` into `last_bits[i]` right now (inside conditional code).
    pub(super) fn lb_store_now(&mut self, i: u8, w: u8) {
        if !self.lb_on || !tracked(i) {
            return;
        }
        let v = match w {
            8 => 8,
            16 => 16,
            _ => 0,
        };
        if v == 0 {
            self.a.str(8, ZR, XCPU, OFF_LB + i as u32);
        } else {
            self.a.movz(false, XS, v, 0);
            self.a.str(8, XS, XCPU, OFF_LB + i as u32);
        }
    }

    /// Materialize flag `f` (from NZCV) as 0/1 into `r`; requires `f` in `fs.host`.
    pub(super) fn host_flag(&mut self, f: u8, r: u32) {
        match (f, self.fs.src) {
            (FC, Src::Sub) => self.a.cset(r, LO),
            (FC, Src::Add) => self.a.cset(r, HS),
            (FC, Src::Fcmp) => self.a.cset(r, LT),
            (FZ, Src::Fcmp) => {
                // ZF = (Z == 1 || V == 1); Z and V are mutually exclusive after fcmp.
                self.a.cset(r, EQ);
                self.a.csinc(false, r, r, r, VC);
            }
            (FS | FO, Src::Fcmp) => self.a.movz(false, r, 0, 0),
            (FC, _) | (FO, Src::Logic) => self.a.movz(false, r, 0, 0),
            (FZ, _) => self.a.cset(r, EQ),
            (FS, _) => self.a.cset(r, MI),
            _ => self.a.cset(r, VS),
        }
    }

    pub(super) fn flag_off(f: u8) -> u32 {
        match f {
            FC => OFF_CF,
            FZ => OFF_ZF,
            FS => OFF_SF,
            _ => OFF_OF,
        }
    }

    /// Write flags in `need` that are only in NZCV to memory.
    pub(super) fn flush_flags(&mut self, need: u8) {
        if need & FP != 0 && self.pf != PF_NONE {
            self.flush_pf();
        }
        if self.fs.src == Src::Fcmp && (need & self.fs.host & !self.fs.mem & FP) != 0 {
            self.a.cset(XS, VC);
            self.a.str(8, XS, XCPU, OFF_PFV);
            self.fs.mem |= FP;
        }
        let todo = need & self.fs.host & !self.fs.mem & FNZCV;
        for f in [FC, FZ, FS, FO] {
            if todo & f != 0 {
                if f == FC && self.fs.src == Src::IncDec {
                    continue;
                }
                let const_zero = (self.fs.src == Src::Logic && (f == FC || f == FO))
                    || (self.fs.src == Src::Fcmp && (f == FS || f == FO));
                if const_zero {
                    self.a.str(8, ZR, XCPU, Self::flag_off(f));
                } else {
                    self.host_flag(f, XS);
                    self.a.str(8, XS, XCPU, Self::flag_off(f));
                }
                self.fs.mem |= f;
            }
        }
    }

    /// Flag `f` as 0/1 into `r` (from NZCV if there, else memory).
    pub(super) fn flag_reg(&mut self, f: u8, r: u32) {
        if f == FP {
            if self.fs.src == Src::Fcmp && self.fs.host & FP != 0 {
                self.a.cset(r, VS);
                return;
            }
            if self.pf != PF_NONE {
                self.flush_pf();
            }
            self.a.ldr(8, r, XCPU, OFF_PFV);
            self.a.logic_rr(false, 2, r, r, r, 1, 4);
            self.a.logic_rr(false, 2, r, r, r, 1, 2);
            self.a.logic_rr(false, 2, r, r, r, 1, 1);
            self.a.logic_ri(false, 0, r, r, enc_logic_imm(1, false).unwrap());
            self.a.logic_ri(false, 2, r, r, enc_logic_imm(1, false).unwrap());
        } else if self.fs.host & f != 0 && !(f == FC && self.fs.src == Src::IncDec) {
            self.host_flag(f, r);
        } else {
            self.a.ldr(8, r, XCPU, Self::flag_off(f));
        }
    }

    pub(super) fn cond(&mut self, cc: u8) -> Cond {
        let need = cc_reads(cc);
        if self.fs.src == Src::Fcmp && need & !self.fs.host == 0 {
            let m = match cc {
                1 | 9 | 13 => Some(Cond::Const(false)), // jo, js, jl (SF = OF = 0)
                2 | 10 | 14 => Some(Cond::Const(true)), // jno, jns, jge
                3 => Some(Cond::Host(LT)),              // jb (a < b || unordered)
                4 => Some(Cond::Host(GE)),              // jae (a >= b, ordered)
                7 => Some(Cond::Host(LE)),              // jbe (a <= b || unordered)
                8 => Some(Cond::Host(GT)),              // ja (a > b, ordered)
                11 => Some(Cond::Host(VS)),             // jp (unordered)
                12 => Some(Cond::Host(VC)),             // jnp (ordered)
                _ => None,                              // je, jne, jle, jg -> flag_reg(FZ)
            };
            if let Some(m) = m {
                return m;
            }
        }
        if need & FP == 0 && need & !self.fs.host == 0 {
            let m = match self.fs.src {
                Src::None | Src::Fcmp => None,
                Src::Sub | Src::Logic => Some(compare_condition(self.fs.src == Src::Logic, cc)),
                Src::Add => match cc {
                    3 => Some(Cond::Host(HS)),
                    4 => Some(Cond::Host(LO)),
                    7 | 8 => None,
                    _ => Some(Cond::Host(SUBMAP[cc as usize])),
                },
                Src::IncDec => match cc {
                    3 | 4 | 7 | 8 => None,
                    _ => Some(Cond::Host(SUBMAP[cc as usize])),
                },
            };
            if let Some(m) = m {
                return m;
            }
        }
        let pos = if cc % 2 == 1 { cc } else { cc - 1 };
        let inv = cc % 2 == 0;
        match pos {
            1 => self.flag_reg(FO, T5),
            3 => self.flag_reg(FC, T5),
            5 => self.flag_reg(FZ, T5),
            7 => {
                self.flag_reg(FC, T5);
                self.flag_reg(FZ, T6);
                self.a.logic_rr(false, 1, T5, T5, T6, 0, 0);
            }
            9 => self.flag_reg(FS, T5),
            11 => self.flag_reg(FP, T5),
            13 => {
                self.flag_reg(FS, T5);
                self.flag_reg(FO, T6);
                self.a.logic_rr(false, 2, T5, T5, T6, 0, 0);
            }
            _ => {
                self.flag_reg(FS, T5);
                self.flag_reg(FO, T6);
                self.a.logic_rr(false, 2, T5, T5, T6, 0, 0);
                self.flag_reg(FZ, T6);
                self.a.logic_rr(false, 1, T5, T5, T6, 0, 0);
            }
        }
        Cond::Reg(T5, inv)
    }

    /// Branch taken when the condition is FALSE; returns the fixup (None if never taken).
    pub(super) fn branch_if_false(&mut self, c: &Cond) -> Option<usize> {
        match *c {
            Cond::Host(cnd) => Some(self.a.bcond(cnd ^ 1)),
            Cond::Reg(r, inv) => Some(if inv { self.a.cbnz(false, r) } else { self.a.cbz(false, r) }),
            Cond::Const(true) => None,
            Cond::Const(false) => Some(self.a.b()),
        }
    }

    // --- register helpers ---

    /// Write `src` (value in its low `w` bits) to guest register `i` with x86 width semantics.
    pub(super) fn wr_gpr(&mut self, i: u8, w: u8, src: u32) {
        let d = g(i);
        match w {
            64 => {
                if d != src {
                    self.a.mov_rr(true, d, src);
                }
            }
            32 => self.a.mov_rr(false, d, src),
            _ => self.a.bfxil0(d, src, w as u32),
        }
        self.set_lb(i, w);
    }
}
