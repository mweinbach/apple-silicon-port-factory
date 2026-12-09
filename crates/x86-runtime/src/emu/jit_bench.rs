//! Offline translator micro-benchmarks and code dumps (ignored tests; diagnostic only).
//!
//! ```text
//! cargo test -p aw2-game --release --lib jit_bench -- --ignored --nocapture --test-threads=1
//! ```
//! - `jit_bench_synthetic`: small guest loops (ALU, array load/store, dependent field loads,
//!   push/pop, call/ret, register- and memory-indirect calls, flag-heavy code, a branchy
//!   loop) timed interpreted and translated with TSO emulation on and off (each config on a
//!   fresh thread, so translations are not shared). Reports ns/guest instruction and, from the
//!   captured translation of each loop's blocks, host instructions per guest instruction on
//!   the main path broken down by class (`jit::test_classify`).
//! - `jit_bench_dll`: translate-only (nothing executed) dump of real code:
//!   `AW2_JIT_BENCH_DLL=/path/cohtml.WindowsDesktop.dll AW2_JIT_BENCH_RVAS=0x4ada00,...`
//!   copies the image to host memory, walks each root's blocks (fall-through, jcc/jmp
//!   targets, return addresses after calls) and translates them; reports the same breakdown,
//!   with the default knobs, the jit6 code generation (`AW2_JIT_FLAGLAZY=0`) and the jit5
//!   one (also `AW2_JIT_XMMREG=0`, `AW2_JIT_RETLIT=0`), and the main-path word savings.
//!
//! Both write `.s` files of `.inst` words (one label per block, main path then out-of-line
//! code) to `AW2_JIT_BENCH_OUT` (default `/tmp/aw2_jit_bench`) for
//! `clang -c -arch arm64 x.s -o x.o && objdump -d x.o`.

mod joined_aot;
mod optimizing;

use super::jit_tests::arena_alloc;
use super::*;
use iced_x86::code_asm::*;
use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

const ITER: u32 = 2_000_000;
const DATA_BYTES: usize = 0x2_0000;

fn out_dir() -> std::path::PathBuf {
    let d = std::env::var_os("AW2_JIT_BENCH_OUT").map_or_else(|| "/tmp/aw2_jit_bench".into(), std::path::PathBuf::from);
    let _ = std::fs::create_dir_all(&d);
    d
}

/// One synthetic workload: guest code taking the data pointer in rcx, `per_iter` guest
/// instructions per loop iteration on average (ITER iterations), `data` bytes of data set up
/// by `init` before every run (`None`: zeroed, at most `DATA_BYTES`).
struct Work {
    name: &'static str,
    per_iter: f64,
    build: fn(&mut CodeAssembler) -> Result<(), IcedError>,
    data: usize,
    init: Option<unsafe fn(*mut u8, usize)>,
}

fn w_alu(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(r9d, ITER)?;
    a.xor(eax, eax)?;
    a.mov(edx, 1)?;
    a.set_label(&mut top)?;
    a.add(rax, rdx)?;
    a.xor(rdx, rax)?;
    a.shl(rax, 3)?;
    a.lea(rdx, ptr(rdx + rax * 2 + 7))?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

fn w_mem(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(rsi, rcx)?;
    a.lea(rdi, ptr(rcx + 0x8000))?;
    a.xor(edx, edx)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.mov(rax, qword_ptr(rsi + rdx * 8))?;
    a.add(rax, r9)?;
    a.mov(qword_ptr(rdi + rdx * 8), rax)?;
    a.add(edx, 1)?;
    a.and(edx, 1023)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

fn w_field(a: &mut CodeAssembler) -> Result<(), IcedError> {
    // [rcx+0x10] = rcx (self pointer, set up here).
    let mut top = a.create_label();
    a.mov(qword_ptr(rcx + 0x10), rcx)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.mov(rax, qword_ptr(rcx + 0x10))?;
    a.mov(edx, dword_ptr(rax + 0x28))?;
    a.add(edx, r9d)?;
    a.mov(dword_ptr(rax + 0x28), edx)?;
    a.cmp(dword_ptr(rax + 0x30), 0)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.mov(eax, edx)?;
    a.ret()
}

fn w_stack(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.push(rbx)?;
    a.push(rsi)?;
    a.mov(qword_ptr(rsp + 8), rax)?;
    a.mov(rax, qword_ptr(rsp))?;
    a.pop(rsi)?;
    a.pop(rbx)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

fn w_call(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut leaf = a.create_label();
    a.xor(eax, eax)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.call(leaf)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()?;
    a.set_label(&mut leaf)?;
    a.lea(rax, ptr(rax + 1))?;
    a.ret()
}

fn w_icall(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut leaf = a.create_label();
    a.xor(eax, eax)?;
    a.lea(r11, ptr(leaf))?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.call(r11)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()?;
    a.set_label(&mut leaf)?;
    a.lea(rax, ptr(rax + 1))?;
    a.ret()
}

fn w_vcall(a: &mut CodeAssembler) -> Result<(), IcedError> {
    // Object at rcx: [rcx] = vtable (rcx+0x100), vtable[1] = leaf.
    let mut top = a.create_label();
    let mut leaf = a.create_label();
    a.lea(rax, ptr(leaf))?;
    a.mov(qword_ptr(rcx + 0x108), rax)?;
    a.lea(rax, ptr(rcx + 0x100))?;
    a.mov(qword_ptr(rcx), rax)?;
    a.mov(rbx, rcx)?;
    a.xor(esi, esi)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.mov(rcx, rbx)?;
    a.mov(rax, qword_ptr(rcx))?;
    a.call(qword_ptr(rax + 8))?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.mov(rax, rsi)?;
    a.ret()?;
    a.set_label(&mut leaf)?;
    a.add(rsi, 1)?;
    a.ret()
}

fn w_flags(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.xor(eax, eax)?;
    a.mov(edx, 3)?;
    a.xor(ebx, ebx)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.cmp(rax, rdx)?;
    a.setl(bl)?;
    a.adc(rax, 0)?;
    a.test(al, 1)?;
    a.cmovz(rdx, rax)?;
    a.add(rdx, rbx)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

fn w_branchy(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut skip = a.create_label();
    a.xor(eax, eax)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.test(r9d, 1)?;
    a.jz(skip)?;
    a.add(rax, 3)?;
    a.set_label(&mut skip)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

/// One leaf called from 16 call sites per iteration: the return target changes on every
/// `ret` (one shared `lookup_rip` indirect branch without the RAS; host `ret` with it).
fn w_callsites(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut leaf = a.create_label();
    a.xor(eax, eax)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    for _ in 0..16 {
        a.call(leaf)?;
    }
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()?;
    a.set_label(&mut leaf)?;
    a.lea(rax, ptr(rax + 1))?;
    a.ret()
}

/// `call [rcx + idx*8]` through a 32-entry table of distinct leaves, pseudo-random index
/// (polymorphic call target; single return site).
fn w_poly(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut leaves: Vec<CodeLabel> = (0..32).map(|_| a.create_label()).collect();
    for (k, &l) in leaves.iter().enumerate() {
        a.lea(rax, ptr(l))?;
        a.mov(qword_ptr(rcx + 8 * k as i32), rax)?;
    }
    a.xor(esi, esi)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.imul_3(eax, r9d, 0x9E37_79B1u32 as i32)?;
    a.shr(eax, 27)?;
    a.call(qword_ptr(rcx + rax * 8))?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.mov(rax, rsi)?;
    a.ret()?;
    for (k, l) in leaves.iter_mut().enumerate() {
        a.set_label(l)?;
        a.add(rsi, k as i32 + 1)?;
        a.ret()?;
    }
    Ok(())
}

/// Dependent loads through a randomly linked list far larger than the caches.
fn w_chase(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(rax, rcx)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.mov(rax, qword_ptr(rax))?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

const CHASE_BYTES: usize = 64 << 20;

/// Single random cycle through all 64-byte nodes of `d` (Sattolo): node -> [node] = next.
unsafe fn init_chase(d: *mut u8, len: usize) {
    let n = len / 64;
    let mut perm: Vec<u32> = (0..n as u32).collect();
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    for i in (1..n).rev() {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        let j = (s % i as u64) as usize;
        perm.swap(i, j);
    }
    for i in 0..n {
        let next = perm[i] as usize;
        *(d.add(i * 64) as *mut u64) = d as u64 + (next * 64) as u64;
    }
}

/// Scalar SSE chain: load, mul, add, move, max, sub, convert, f64 add, store (values stay
/// finite and normal).
fn w_sse_scalar(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(dword_ptr(rcx + 0x10), 0x3F80_0000u32)?;
    a.mov(eax, 0x3F00_0000u32)?;
    a.movd(xmm1, eax)?;
    a.xorps(xmm0, xmm0)?;
    a.xorps(xmm4, xmm4)?;
    a.xorps(xmm6, xmm6)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.movss(xmm2, dword_ptr(rcx + 0x10))?;
    a.mulss(xmm2, xmm1)?;
    a.addss(xmm0, xmm2)?;
    a.movaps(xmm3, xmm0)?;
    a.maxss(xmm3, xmm4)?;
    a.subss(xmm0, xmm3)?;
    a.cvtss2sd(xmm5, xmm0)?;
    a.addsd(xmm6, xmm5)?;
    a.movss(dword_ptr(rcx + 0x20), xmm0)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.movq(rax, xmm6)?;
    a.ret()
}

/// Packed SSE: load, mulps, addps, minps, store.
fn w_sse_packed(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    a.mov(rax, 0x3F80_0000_3F00_0000u64)?;
    a.mov(qword_ptr(rcx), rax)?;
    a.mov(qword_ptr(rcx + 8), rax)?;
    a.movups(xmm1, xmmword_ptr(rcx))?;
    a.xorps(xmm0, xmm0)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.movups(xmm2, xmmword_ptr(rcx))?;
    a.mulps(xmm2, xmm1)?;
    a.addps(xmm0, xmm2)?;
    a.minps(xmm0, xmm1)?;
    a.movups(xmmword_ptr(rcx + 0x40), xmm0)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()
}

/// Scalar SSE across a guest call (cached registers stored before every transfer).
fn w_sse_call(a: &mut CodeAssembler) -> Result<(), IcedError> {
    let mut top = a.create_label();
    let mut leaf = a.create_label();
    a.mov(eax, 0x3F80_0000u32)?;
    a.movd(xmm2, eax)?;
    a.mov(eax, 0x3E80_0000u32)?;
    a.movd(xmm1, eax)?;
    a.xorps(xmm0, xmm0)?;
    a.mov(r9d, ITER)?;
    a.set_label(&mut top)?;
    a.addss(xmm0, xmm1)?;
    a.call(leaf)?;
    a.sub(r9d, 1)?;
    a.jnz(top)?;
    a.ret()?;
    a.set_label(&mut leaf)?;
    a.mulss(xmm0, xmm2)?;
    a.ret()
}

const WORKS: &[Work] = &[
    Work { name: "alu", per_iter: 6.0, build: w_alu, data: DATA_BYTES, init: None },
    Work { name: "mem array ld/st", per_iter: 7.0, build: w_mem, data: DATA_BYTES, init: None },
    Work { name: "field ld/st", per_iter: 7.0, build: w_field, data: DATA_BYTES, init: None },
    Work { name: "push/pop+stack", per_iter: 8.0, build: w_stack, data: DATA_BYTES, init: None },
    Work { name: "call/ret", per_iter: 5.0, build: w_call, data: DATA_BYTES, init: None },
    Work { name: "call reg", per_iter: 5.0, build: w_icall, data: DATA_BYTES, init: None },
    Work { name: "call [vtbl]", per_iter: 7.0, build: w_vcall, data: DATA_BYTES, init: None },
    Work { name: "flags", per_iter: 8.0, build: w_flags, data: DATA_BYTES, init: None },
    // test, jz, (add on odd iterations), sub, jnz: 4.5 average.
    Work { name: "branchy", per_iter: 4.5, build: w_branchy, data: DATA_BYTES, init: None },
    // 16 x (call, lea, ret) + sub, jnz.
    Work { name: "call 16 sites", per_iter: 50.0, build: w_callsites, data: DATA_BYTES, init: None },
    // imul, shr, call, add, ret, sub, jnz.
    Work { name: "call 32 targets", per_iter: 7.0, build: w_poly, data: DATA_BYTES, init: None },
    Work { name: "pointer chase", per_iter: 3.0, build: w_chase, data: CHASE_BYTES, init: Some(init_chase) },
    Work { name: "sse scalar", per_iter: 11.0, build: w_sse_scalar, data: DATA_BYTES, init: None },
    Work { name: "sse packed", per_iter: 7.0, build: w_sse_packed, data: DATA_BYTES, init: None },
    // addss, call, mulss, ret, sub, jnz.
    Work { name: "sse call", per_iter: 6.0, build: w_sse_call, data: DATA_BYTES, init: None },
];

/// Leaked, 64 KiB-aligned host memory outside the AW2 exe window (the arena is too small for
/// the pointer-chase list).
fn big_alloc(len: usize) -> *mut u8 {
    loop {
        let m: &'static mut [u8] = Box::leak(vec![0u8; len + 0x1_0000].into_boxed_slice());
        let p = (m.as_mut_ptr() as usize + 0xffff) & !0xffff;
        if !(p as u64 + len as u64 > 0x1_4000_0000 && (p as u64) < 0x1_4600_0000) {
            return p as *mut u8;
        }
    }
}

/// Class histogram of the main-path words of `blocks`.
fn histogram(blocks: &[jit::DumpBlock]) -> (usize, usize, BTreeMap<&'static str, usize>) {
    let mut h = BTreeMap::new();
    let (mut guest, mut host) = (0, 0);
    for b in blocks {
        guest += b.guest;
        host += b.main;
        for &w in &b.words[..b.main] {
            *h.entry(jit::test_classify(w)).or_insert(0) += 1;
        }
    }
    (guest, host, h)
}

fn fmt_hist(h: &BTreeMap<&'static str, usize>, total: usize) -> String {
    let mut v: Vec<_> = h.iter().collect();
    v.sort_by_key(|(_, &n)| core::cmp::Reverse(n));
    v.iter().map(|(k, &n)| format!("{k} {n} ({:.0}%)", n as f64 * 100.0 / total.max(1) as f64)).collect::<Vec<_>>().join(", ")
}

/// `.s` listing of `blocks` (`.inst` words; `// --- out-of-line` before the out-of-line part).
fn write_asm(name: &str, blocks: &[jit::DumpBlock]) {
    let mut s = String::from(".text\n");
    for b in blocks {
        s += &format!("// guest {:#x}: {} instrs, {} main + {} out-of-line words, host {:#x}\n", b.ip, b.guest, b.main, b.words.len() - b.main, b.code);
        s += &format!("blk_{:x}:\n", b.ip);
        for (i, w) in b.words.iter().enumerate() {
            if i == b.main {
                s += "// --- out-of-line\n";
            }
            s += &format!("  .inst 0x{w:08x}\n");
        }
    }
    let p = out_dir().join(format!("{}.s", name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")));
    let _ = std::fs::write(&p, s);
}

/// Run `w` in one config on a fresh thread: (ns per guest instr, instrs in translated code
/// per run, captured blocks).
fn run_config(w: &'static Work, jit_on: bool, tso: bool, knobs: jit::TestKnobs) -> (f64, u64, Vec<jit::DumpBlock>) {
    std::thread::spawn(move || unsafe {
        mem::TEST_NO_TSO.with(|c| c.set(!tso));
        jit::test_set_knobs(knobs);
        let c = arena_alloc(0x1000, 64);
        let d = if w.data > DATA_BYTES {
            static BIG: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            assert!(w.data <= CHASE_BYTES);
            *BIG.get_or_init(|| big_alloc(CHASE_BYTES) as usize) as *mut u8
        } else {
            arena_alloc(DATA_BYTES, 64)
        };
        let init = |d: *mut u8| match w.init {
            Some(f) => f(d, w.data),
            None => core::ptr::write_bytes(d, 0, w.data),
        };
        let mut a = CodeAssembler::new(64).unwrap();
        (w.build)(&mut a).unwrap();
        let code = a.assemble(c as u64).unwrap();
        assert!(code.len() <= 0x1000);
        core::ptr::copy_nonoverlapping(code.as_ptr(), c, code.len());
        let mode = if jit_on { 1 } else { 2 };
        // Warm-up (translates on first visit), captured.
        jit::test_dump_start();
        jit::force(mode);
        init(d);
        emu_run_full(c as u64, [d as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
        let blocks = jit::test_dump_take();
        let mut best = f64::MAX;
        let mut in_jit = 0;
        for _ in 0..3 {
            init(d);
            let j0 = jit::test_executed();
            let t0 = Instant::now();
            emu_run_full(c as u64, [d as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
            let ns = t0.elapsed().as_nanos() as f64;
            in_jit = jit::test_executed() - j0;
            best = best.min(ns / (ITER as f64 * w.per_iter));
        }
        jit::force(0);
        (best, in_jit, blocks)
    })
    .join()
    .unwrap()
}

/// Knobs of the default code generation (environment / defaults).
const KNOBS_DEFAULT: jit::TestKnobs = jit::TestKnobs::NONE;
/// Shadow RAS off, everything else default.
const KNOBS_NO_RAS: jit::TestKnobs = jit::TestKnobs { ras: Some(false), ..jit::TestKnobs::NONE };
/// jit6 code generation: lazy flag / last_bits materialisation off.
const KNOBS_JIT6: jit::TestKnobs = jit::TestKnobs { flaglazy: Some(false), ..jit::TestKnobs::NONE };
/// jit5 code generation: XMM register cache and return-address literals off (and jit7's).
const KNOBS_JIT5: jit::TestKnobs = jit::TestKnobs { xmmreg: Some(false), retlit: Some(false), ..KNOBS_JIT6 };
/// jit4 code generation: memory-check / push-pop / back-edge budget changes off (and later ones).
const KNOBS_JIT4: jit::TestKnobs = jit::TestKnobs { memchk: Some(0), pushpop: Some(false), budget_be: Some(false), ..KNOBS_JIT5 };
/// The code generation before the RAS / flags-dead-at-call / read-only plain loads (and
/// everything after them).
const KNOBS_OLD: jit::TestKnobs =
    jit::TestKnobs { ras: Some(false), flags_dead: Some(0), ro_plain: Some(false), ..KNOBS_JIT4 };

#[test]
#[ignore]
fn jit_bench_synthetic() {
    println!("jit bench: {ITER} iterations per workload; ns per guest instruction (best of 3)");
    println!(
        "{:<18} {:>8} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}  {:>6} {:>6} {:>6} {:>6}  breakdown of the loop's translated main path (TSO on)",
        "workload", "interp", "jit tso", "jit plain", "no RAS", "jit6", "jit5", "jit4", "old cg", "h/g", "jit6", "jit5", "jit4"
    );
    for w in WORKS {
        let (ni, _, _) = run_config(w, false, true, KNOBS_DEFAULT);
        let (nt, in_jit, blocks) = run_config(w, true, true, KNOBS_DEFAULT);
        let (np, _, plain_blocks) = run_config(w, true, false, KNOBS_DEFAULT);
        let (nr, _, _) = run_config(w, true, true, KNOBS_NO_RAS);
        let (n6, _, blocks6) = run_config(w, true, true, KNOBS_JIT6);
        let (n5, _, blocks5) = run_config(w, true, true, KNOBS_JIT5);
        let (n4, _, blocks4) = run_config(w, true, true, KNOBS_JIT4);
        let (no, _, _) = run_config(w, true, true, KNOBS_OLD);
        let (g6, h6, _) = histogram(&blocks6);
        let (g5, h5, _) = histogram(&blocks5);
        let (g4, h4, _) = histogram(&blocks4);
        // The loop's blocks: those executed per iteration are all blocks except the entry
        // prologue/epilogue; report every captured block (they are tiny) and the totals.
        let (g, h, hist) = histogram(&blocks);
        let (_, hp, _) = histogram(&plain_blocks);
        let total_guest = (ITER as f64 * w.per_iter) as u64;
        println!(
            "{:<18} {:>8.2} {:>9.2} {:>9.2} {:>9.2} {:>9.2} {:>9.2} {:>9.2} {:>9.2}  {:>6.2} {:>6.2} {:>6.2} {:>6.2}  [{} blocks, {g} guest / {h} host (plain {hp}), {:.0}% in jit] {}",
            w.name,
            ni,
            nt,
            np,
            nr,
            n6,
            n5,
            n4,
            no,
            h as f64 / g.max(1) as f64,
            h6 as f64 / g6.max(1) as f64,
            h5 as f64 / g5.max(1) as f64,
            h4 as f64 / g4.max(1) as f64,
            blocks.len(),
            in_jit as f64 * 100.0 / total_guest as f64,
            fmt_hist(&hist, h)
        );
        write_asm(&format!("syn_{}", w.name), &blocks);
        write_asm(&format!("syn_{}_plain", w.name), &plain_blocks);
        write_asm(&format!("syn_{}_jit6", w.name), &blocks6);
        write_asm(&format!("syn_{}_jit5", w.name), &blocks5);
    }
    println!("asm listings in {}", out_dir().display());
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

#[test]
#[ignore]
fn jit_bench_dll() {
    let Ok(path) = std::env::var("AW2_JIT_BENCH_DLL") else {
        eprintln!("AW2_JIT_BENCH_DLL not set");
        return;
    };
    let roots: Vec<u32> = std::env::var("AW2_JIT_BENCH_RVAS")
        .expect("AW2_JIT_BENCH_RVAS")
        .split(',')
        .map(|t| u32::from_str_radix(t.trim().trim_start_matches("0x"), 16).expect("hex rva"))
        .collect();
    let tso = std::env::var("AW2_JIT_BENCH_TSO").map_or(true, |s| s.trim() != "0");
    let max_blocks: usize = std::env::var("AW2_JIT_BENCH_MAX").ok().and_then(|s| s.parse().ok()).unwrap_or(400);
    let data = std::fs::read(&path).expect("read dll");
    let nt = u32le(&data, 0x3c) as usize;
    let opt = nt + 24;
    let size_of_image = u32le(&data, opt + 56) as usize;
    let size_of_headers = u32le(&data, opt + 60) as usize;
    let nsec = u16le(&data, nt + 6) as usize;
    let sec0 = opt + u16le(&data, nt + 20) as usize;
    // Image copy in host memory (never in the AW2 exe window: the registry treats those VAs).
    let base = loop {
        let m: &'static mut [u8] = Box::leak(vec![0u8; size_of_image + 0x1_0000].into_boxed_slice());
        let p = (m.as_mut_ptr() as usize + 0xffff) & !0xffff;
        if !(p as u64 + size_of_image as u64 > 0x1_4000_0000 && (p as u64) < 0x1_4600_0000) {
            break p;
        }
    };
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), base as *mut u8, size_of_headers.min(data.len()));
        for i in 0..nsec {
            let s = sec0 + i * 40;
            let (va, raw_size, raw_off) = (u32le(&data, s + 12) as usize, u32le(&data, s + 16) as usize, u32le(&data, s + 20) as usize);
            let n = raw_size.min(data.len().saturating_sub(raw_off)).min(size_of_image.saturating_sub(va));
            core::ptr::copy_nonoverlapping(data.as_ptr().add(raw_off), (base + va) as *mut u8, n);
        }
    }
    let base = base as u64;
    let n_roots = roots.len();
    let first_root = roots.first().copied().unwrap_or(0);
    // Same walk on a fresh thread per knob set (translation caches are per thread).
    let walk = |knobs: jit::TestKnobs| -> Vec<jit::DumpBlock> {
        let roots = roots.clone();
        let (base, tso, max_blocks, size_of_image) = (base, tso, max_blocks, size_of_image);
        std::thread::spawn(move || unsafe {
            mem::TEST_NO_TSO.with(|c| c.set(!tso));
            jit::test_set_knobs(knobs);
            // Emulator + translator state for this thread (a `ret` run under the forced translator).
            let r = arena_alloc(16, 16);
            *r = 0xC3;
            jit::force(1);
            emu_run_full(r as u64, [0; 8], [0; 4], [0; 8]);
            jit::force(0);
            jit::test_dump_start();
            let mut seen: HashSet<u64> = HashSet::new();
            let mut work: Vec<u64> = roots.iter().rev().map(|&r| base + r as u64).collect();
            let mut starts: Vec<u64> = Vec::new();
            while let Some(start) = work.pop() {
                if starts.len() >= max_blocks || !seen.insert(start) {
                    continue;
                }
                starts.push(start);
                // Successor block starts: decode to the end of this block.
                let mut ip = start;
                for _ in 0..BLK_MAX_INSNS {
                    let bytes = core::slice::from_raw_parts(ip as *const u8, 16);
                    let mut dec = Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE);
                    let ins = dec.decode();
                    if ins.is_invalid() {
                        break;
                    }
                    let next = ip + ins.len() as u64;
                    let inside = |t: u64| t >= base && t < base + size_of_image as u64;
                    match ins.flow_control() {
                        FlowControl::Return | FlowControl::IndirectBranch | FlowControl::Interrupt | FlowControl::Exception => break,
                        FlowControl::UnconditionalBranch => {
                            let t = ins.near_branch_target();
                            if inside(t) {
                                work.push(t);
                            }
                            break;
                        }
                        FlowControl::ConditionalBranch => {
                            let t = ins.near_branch_target();
                            if inside(t) {
                                work.push(t);
                            }
                            work.push(next);
                            break;
                        }
                        FlowControl::Call | FlowControl::IndirectCall => {
                            work.push(next);
                            break;
                        }
                        _ => {}
                    }
                    ip = next;
                }
                let _ = test_translate(start);
            }
            jit::test_dump_take()
        })
        .join()
        .unwrap()
    };
    let blocks = walk(KNOBS_DEFAULT);
    let blocks6 = walk(KNOBS_JIT6);
    let blocks5 = walk(KNOBS_JIT5);
    let (g, h, hist) = histogram(&blocks);
    println!(
        "jit bench dll {path} (TSO {}): {} roots, {} blocks translated, {g} guest instrs -> {h} host main-path words ({:.2} host/guest)",
        if tso { "on" } else { "off" },
        n_roots,
        blocks.len(),
        h as f64 / g.max(1) as f64
    );
    println!("  breakdown: {}", fmt_hist(&hist, h));
    let total = |bs: &[jit::DumpBlock]| bs.iter().map(|b| b.words.len()).sum::<usize>();
    let (g6, h6, hist6) = histogram(&blocks6);
    println!(
        "  jit6 codegen (FLAGLAZY=0): {} blocks, {g6} guest instrs -> {h6} main-path words ({:.2} host/guest); main path {:+} words ({:+.1}%), all code {} -> {} words",
        blocks6.len(),
        h6 as f64 / g6.max(1) as f64,
        h as i64 - h6 as i64,
        (h as f64 - h6 as f64) * 100.0 / h6.max(1) as f64,
        total(&blocks6[..]),
        total(&blocks[..])
    );
    println!("  jit6 breakdown: {}", fmt_hist(&hist6, h6));
    let (g5, h5, _) = histogram(&blocks5);
    println!(
        "  jit5 codegen (XMMREG=0 RETLIT=0 FLAGLAZY=0): {} blocks, {g5} guest instrs -> {h5} main-path words ({:.2} host/guest); main path {:+} words ({:+.1}%), all code {} -> {} words",
        blocks5.len(),
        h5 as f64 / g5.max(1) as f64,
        h as i64 - h5 as i64,
        (h as f64 - h5 as f64) * 100.0 / h5.max(1) as f64,
        total(&blocks5[..]),
        total(&blocks[..])
    );
    let old: BTreeMap<u64, usize> = blocks6.iter().map(|b| (b.ip, b.main)).collect();
    let mut d: Vec<(i64, &jit::DumpBlock)> =
        blocks.iter().filter_map(|b| old.get(&b.ip).map(|&m| (m as i64 - b.main as i64, b))).collect();
    d.sort_by_key(|&(s, _)| core::cmp::Reverse(s));
    println!("  largest main-path savings vs jit6:");
    for (s, b) in d.iter().take(10) {
        println!("    +{:#x}: {} guest, {} -> {} main words ({s} saved)", b.ip - base, b.guest, b.main as i64 + s, b.main);
    }
    let mut v: Vec<&jit::DumpBlock> = blocks.iter().collect();
    v.sort_by_key(|b| core::cmp::Reverse(b.main * 1000 / b.guest.max(1)));
    println!("  highest host/guest blocks:");
    for b in v.iter().take(15) {
        println!("    +{:#x}: {} guest, {} main ({:.1}/instr), {} out-of-line", b.ip - base, b.guest, b.main, b.main as f64 / b.guest.max(1) as f64, b.words.len() - b.main);
    }
    write_asm(&format!("dll_{:x}{}", first_root, if tso { "" } else { "_plain" }), &blocks);
    write_asm(&format!("dll_{:x}{}_jit6", first_root, if tso { "" } else { "_plain" }), &blocks6);
    write_asm(&format!("dll_{:x}{}_jit5", first_root, if tso { "" } else { "_plain" }), &blocks5);
    println!("asm listing in {}", out_dir().display());
}

#[derive(Clone, Copy, Debug)]
enum RegionCase {
    Jumps,
    Constants,
    Bounds,
    Carry,
    Dynamic,
    Memory,
    Probe,
}

impl RegionCase {
    const ALL: [Self; 7] = [Self::Jumps, Self::Constants, Self::Bounds, Self::Carry, Self::Dynamic, Self::Memory, Self::Probe];

    fn tail(self) -> u64 {
        match self {
            Self::Jumps => 20,
            Self::Constants => 19,
            Self::Bounds => 22,
            Self::Carry => 21,
            Self::Dynamic | Self::Memory => 16,
            Self::Probe => 20,
        }
    }
}

/// Three entries. Only the first goes through the entire joined loop body.
fn region_loop(light: bool, case: RegionCase) -> (u64, aot::VerifyAotBatch, aot::VerifyAotBatch) {
    let branches = [
        0xba, 12, 0, 0, 0,       // mov edx, 12
        0x83, 0xfa, 12,          // cmp edx, 12
        0x74, 1, 0xcc,           // je next / int3
        0x83, 0xc2, 12,          // next: add edx, 12
        0x83, 0xfa, 24,          // cmp edx, 24
        0x75, 9,                 // jne other (only proved at the first entry)
        0x48, 0x01, 0xd0,        // tail: add rax, rdx
        0x83, 0xe9, 1,           // sub ecx, 1
        0x75, 0xe5,              // jne entry
        0xcc, 0xcc,              // exit / other
    ];
    let jumps = [
        0xba, 12, 0, 0, 0,       // mov edx, 12
        0x83, 0xc2, 9,           // add edx, 9
        0xeb, 1, 0xcc,           // jmp next / int3
        0x83, 0xc2, 3,           // next: add edx, 3
        0x41, 0x89, 0xd0,        // mov r8d, edx
        0xeb, 1, 0xcc,           // jmp tail / int3
        0x44, 0x01, 0xc0,        // tail: add eax, r8d
        0x83, 0xe9, 1,           // sub ecx, 1
        0x75, 0xe4,              // jne entry
        0xcc,                    // unlinked exit
    ];
    let bounds = [
        0x0f, 0xb6, 0xd3,        // movzx edx, bl
        0x81, 0xfa, 0, 1, 0, 0,  // cmp edx, 256
        0x73, 20,                // jae other
        0x83, 0xc2, 1,           // next: add edx, 1
        0x81, 0xfa, 0, 2, 0, 0,  // cmp edx, 512 (only proved from the first entry)
        0x73, 9,                 // jae other
        0x48, 0x01, 0xd0,        // tail: add rax, rdx
        0x83, 0xe9, 1,           // sub ecx, 1
        0x75, 0xe2,              // jne entry
        0xcc, 0xcc,              // exit / other
    ];
    let carry = [
        0x0f, 0xb6, 0xd3,        // movzx edx,bl
        0x81, 0xc2, 0, 1, 0, 0,  // add edx,256
        0x72, 19,                // jc other
        0x89, 0xd2,              // next: mov edx,edx (zero-extend at direct entry)
        0x81, 0xea, 255, 0, 0, 0,// sub edx,255
        0x72, 9,                 // jc other (only proved from the first entry)
        0x48, 0x01, 0xd0,        // tail: add rax,rdx
        0x83, 0xe9, 1,           // sub ecx,1
        0x75, 0xe3,              // jne entry
        0xcc, 0xcc,              // exit / other
    ];
    let mut dynamic = [
        0x89, 0xda,              // mov edx, ebx
        0x83, 0xc2, 1,           // add edx, 1
        0x41, 0x89, 0xc8,        // mov r8d, ecx
        0xeb, 1, 0xcc,           // jmp next / int3
        0x45, 0x85, 0xc0,        // next: test r8d, r8d
        0x74, 9,                 // je other (input-dependent)
        0x48, 0x01, 0xd0,        // tail: add rax, rdx
        0x83, 0xe9, 1,           // sub ecx, 1
        0x75, 0xe8,              // jne entry
        0xcc, 0xcc,              // exit / other
    ];
    if matches!(case, RegionCase::Memory) {
        dynamic[11..14].copy_from_slice(&[0x45, 0x39, 0x01]); // cmp [r9],r8d
    }
    let probe = [
        0x89, 0xda,               // mov edx,ebx
        0x81, 0xc2, 1, 0, 0, 0,   // add edx,1
        0xeb, 1, 0xcc,            // jmp next / int3
        0x45, 0x8b, 0x01,         // next: mov r8d,[r9]
        0x41, 0x83, 0xf8, 1,      // cmp r8d,1
        0x74, 9,                  // je other
        0x48, 0x01, 0xd0,         // tail: add rax,rdx
        0x83, 0xe9, 1,            // sub ecx,1
        0x75, 0xe4,               // jne entry
        0xcc, 0xcc,               // exit / other
    ];
    let bytes = match case {
        RegionCase::Jumps => &jumps[..],
        RegionCase::Constants => &branches[..],
        RegionCase::Bounds => &bounds[..],
        RegionCase::Carry => &carry[..],
        RegionCase::Dynamic | RegionCase::Memory => &dynamic[..],
        RegionCase::Probe => &probe[..],
    };
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let ip = ptr as u64;
    let ips = [ip, ip + 11, ip + case.tail()];
    let text = [(ptr as usize, ptr as usize + 0x1000)];
    let build = |enabled| {
        jit::test_set_knobs(jit::TestKnobs {
            aot_opt: Some(enabled),
            budget_be: Some(true),
            budget_light: Some(light),
            ..KNOBS_DEFAULT
        });
        let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
        let expected = match (case, enabled) {
            (RegionCase::Dynamic | RegionCase::Memory | RegionCase::Probe, true) => 6,
            (RegionCase::Dynamic | RegionCase::Memory, false) => 4,
            (_, true) => 9,
            (_, false) => 3,
        };
        assert_eq!(batch.guest_count(ip), Some(expected), "{case:?}");
        assert!(unsafe { batch.apply_intra_links() }.0 >= 3);
        batch
    };
    let baseline = build(false);
    let optimized = build(true);
    jit::test_set_knobs(KNOBS_DEFAULT);
    (ip, baseline, optimized)
}

/// The backedge must restart at the same x86 branch, with the same CPU state
/// and the same charge, even when the budget runs out in an elided block.
#[test]
fn joined_aot_budget_exits_match_unmodified_blocks() {
    for (light, case) in [false, true].into_iter().flat_map(|b| RegionCase::ALL.map(|c| (b, c))) {
        let (ip, baseline, optimized) = region_loop(light, case);
        let tail = case.tail();
        let zero = 0u32;
        let mut bc = Box::new(BlockCache::new());
        let mut cache = jit::JitCache::new();
        let mut run = |batch: &aot::VerifyAotBatch, entry: u64, budget: i64| {
            let (enter, code) = batch.block_entry(entry).unwrap();
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = entry;
            cpu.gpr[1] = 11;
            cpu.gpr[2] = 21;
            cpu.gpr[3] = 23;
            cpu.gpr[8] = 24;
            cpu.gpr[9] = core::ptr::addr_of!(zero) as u64;
            let result = unsafe {
                cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
            };
            (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
        };
        let charge = if light { 3 } else { 9 };
        for entry in [ip, ip + 11, ip + tail] {
            for budget in 0..=11 * charge + 1 {
                let original = run(&baseline, entry, budget);
                let actual = run(&optimized, entry, budget);
                assert_eq!(actual, original,
                    "light={light}, case={case:?}, offset={}, budget={budget}", entry - ip);
                if entry == ip {
                    let trips = (budget / charge + 1).min(11);
                    let exhausted = budget < 11 * charge;
                    assert_eq!(actual.1, ip + tail + if exhausted { 6 } else { 8 });
                    assert_eq!(actual.0.1, charge * trips - i64::from(exhausted));
                    assert_eq!(actual.2[0], 24 * trips as u64);
                }
            }
        }
    }
}

#[test]
fn joined_aot_dynamic_comparison_keeps_both_exits_at_both_entries() {
    let (ip, baseline, optimized) = region_loop(false, RegionCase::Dynamic);
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for offset in [0, 11] {
        for value in [0u64, 1, 2, 1 << 32, u64::MAX] {
            let entry = ip + offset;
            let mut run = |batch: &aot::VerifyAotBatch| {
                let (enter, code) = batch.block_entry(entry).unwrap();
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = entry;
                cpu.gpr[1] = if offset == 0 { value } else { 1 };
                cpu.gpr[2] = 17;
                cpu.gpr[3] = 23;
                cpu.gpr[8] = if offset == 0 { !value } else { value };
                let result = unsafe {
                    cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 64)
                };
                (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
            };
            let actual = run(&optimized);
            assert_eq!(actual, run(&baseline), "offset={offset} value={value}");
            if value as u32 == 0 {
                assert_eq!((actual.1, actual.2[0]), (ip + 25, 0));
            } else if offset != 0 || value < 3 {
                assert_eq!((actual.1, actual.2[0]), (ip + 24, if offset == 0 { 24 * value } else { 17 }));
            }
        }
    }
}

#[test]
fn joined_aot_memory_comparisons_keep_reads_guards_and_both_exits() {
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let mut data = [0u8; 32];
    for (cmp, test, count) in [
        (&[0x45, 0x38, 1][..], false, 4),         // cmp [r9],r8b
        (&[0x66, 0x45, 0x39, 1], false, 4),       // cmp [r9],r8w
        (&[0x45, 0x39, 1], false, 4),             // cmp [r9],r8d
        (&[0x4d, 0x39, 1], false, 4),             // cmp [r9],r8
        (&[0x4d, 0x3b, 1], false, 4),             // cmp r8,[r9]
        (&[0x41, 0x80, 0x39, 1], false, 4),       // cmp byte [r9],1
        (&[0x49, 0x83, 0x39, 1], false, 4),       // cmp qword [r9],1
        (&[0x45, 0x85, 1], true, 4),              // test [r9],r8d
        (&[0x41, 0xf6, 1, 1], true, 4),           // test byte [r9],1
        (&[0x49, 0xf7, 1, 1, 0, 0, 0], true, 4), // test qword [r9],1
        (&[0x45, 0x8b, 0x11, 0x45, 0x39, 0xc2], false, 5), // mov r10d,[r9] / cmp r10d,r8d
        (&[0x45, 0x0f, 0xb6, 0x11, 0x45, 0x85, 0xd2], true, 5), // movzx / test
        (&[0x4d, 0x0f, 0xbf, 0x11, 0x4d, 0x39, 0xd0], false, 5), // movsx / cmp r8,r10
    ] {
        let mut code = vec![0x44, 0x8b, 0xc1, 0xeb, 1, 0xcc]; // mov r8d,ecx / jmp next
        code.extend_from_slice(cmp);
        code.extend([0x74, 1, 0xcc, 0xcc]);
        let ptr = arena_alloc(0x1000, 64);
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len()) };
        let ip = ptr as u64;
        let ips = [ip, ip + 6];
        let text = [(ptr as usize, ptr as usize + 0x1000)];
        for light in [false, true] {
            for lazy in [false, true] {
                let build = |enabled| {
                    jit::test_set_knobs(jit::TestKnobs {
                        aot_opt: Some(enabled), budget_be: Some(true), flaglazy: Some(lazy),
                        budget_light: Some(light), memchk: Some(15), hw_range: Some(false), ..KNOBS_DEFAULT
                    });
                    let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
                    jit::test_set_knobs(KNOBS_DEFAULT);
                    assert_eq!(batch.guest_count(ip), Some(if enabled { count } else { 2 }), "{cmp:x?}");
                    unsafe { batch.apply_intra_links() };
                    batch
                };
                let (baseline, optimized) = (build(false), build(true));
                for entry in ips {
                    for value in [0, 1] {
                        for skew in [None, Some(0), Some(1), Some(15)] {
                            data.fill(0);
                            let address = if let Some(i) = skew {
                                data[i] = value;
                                unsafe { data.as_mut_ptr().add(i) as u64 }
                            } else {
                                3
                            };
                            let before = data;
                            let mut run = |batch: &aot::VerifyAotBatch, budget| {
                                let (enter, code) = batch.block_entry(entry).unwrap();
                                let mut cpu = Cpu::new_zeroed();
                                cpu.rip = entry;
                                cpu.gpr[1] = 1;
                                cpu.gpr[8] = if entry == ip { u64::MAX } else { 1 };
                                cpu.gpr[9] = address;
                                cpu.cf = true;
                                cpu.last_bits = [16; 16];
                                cpu.jx.lb_on = 1;
                                let result = unsafe {
                                    cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                                };
                                (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
                            };
                            for budget in 0..=5 {
                                let actual = run(&optimized, budget);
                                assert_eq!(actual, run(&baseline, budget),
                                    "cmp={cmp:x?} entry={entry} skew={skew:?} light={light} lazy={lazy} value={value} budget={budget}");
                                assert_eq!(data, before);
                                if skew.is_none() {
                                    assert_eq!((actual.0.0, actual.1), (jit::EXIT_SIDE, ips[1]));
                                } else {
                                    let taken = (value == 1) != test;
                                    assert_eq!(actual.1, ip + code.len() as u64 - 2 + u64::from(taken));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn joined_aot_bounds_are_local_to_the_entry_that_proved_them() {
    check_entry_bounds(RegionCase::Bounds);
    check_entry_bounds(RegionCase::Carry);
}

fn check_entry_bounds(case: RegionCase) {
    let (ip, baseline, optimized) = region_loop(false, case);
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for (offset, input) in (0..256u64).map(|v| (0, v))
        .chain([0, 1, 254, 255, 256, 510, 511, 512, u32::MAX as u64].map(|v| (11, v)))
    {
        let entry = ip + offset;
        let mut run = |batch: &aot::VerifyAotBatch| {
            let (enter, code) = batch.block_entry(entry).unwrap();
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = entry;
            cpu.gpr[1] = 1;
            cpu.gpr[2] = input | 0xfeed_face_0000_0000;
            cpu.gpr[3] = input | 0xfeed_face_0bad_ff00;
            let result = unsafe {
                cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 64)
            };
            (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
        };
        let actual = run(&optimized);
        assert_eq!(actual, run(&baseline), "offset={offset} input={input}");
        let (value, rejected) = if matches!(case, RegionCase::Carry) && offset != 0 {
            (u64::from((input as u32).wrapping_sub(255)), input < 255)
        } else {
            let value = u64::from((input as u32).wrapping_add(1));
            (value, value >= 512)
        };
        assert_eq!(actual.1, ip + case.tail() + 8 + u64::from(rejected));
        assert_eq!(actual.2[2], value);
        assert_eq!(actual.2[0], if rejected { 0 } else { value });
    }
}

/// A failed load in a predecessor must refund the unexecuted part of the
/// region. Light budgets charge none of the forward predecessor slots.
#[test]
fn joined_aot_load_guards_refund_only_charged_slots() {
    let bytes = [
        0x41, 0x8b, 0x10,       // mov edx, [r8]
        0x41, 0x0f, 0xb6, 0x19, // movzx ebx, byte ptr [r9]
        0x01, 0xd0,             // add eax, edx
        0x01, 0xd8,             // add eax, ebx
        0xba, 12, 0, 0, 0,     // mov edx, 12
        0x83, 0xc2, 9,          // add edx, 9
        0xeb, 1, 0xcc,          // jmp tail / int3
        0x01, 0xd0,             // tail: add eax, edx
        0x83, 0xe9, 1,          // sub ecx, 1
        0x75, 0xe3, 0xcc,       // jne entry / int3
    ];
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let data = arena_alloc(16, 8);
    unsafe { core::ptr::write_unaligned(data.add(1).cast::<u32>(), 7) };
    let ip = ptr as u64;
    let ips = [ip, ip + 22];
    let text = [(ptr as usize, ptr as usize + 0x1000)];
    for light in [false, true] {
        for memchk in [0, 15] {
            let build = |enabled| {
                jit::test_set_knobs(jit::TestKnobs {
                    aot_opt: Some(enabled), budget_be: Some(true), budget_light: Some(light),
                    memchk: Some(memchk), hw_range: Some(false), ..KNOBS_DEFAULT
                });
                let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
                jit::test_set_knobs(KNOBS_DEFAULT);
                assert_eq!(batch.guest_count(ip), Some(if enabled { 10 } else { 7 }));
                assert!(unsafe { batch.apply_intra_links() }.0 >= 2);
                batch
            };
            let baseline = build(false);
            let optimized = build(true);
            let mut bc = Box::new(BlockCache::new());
            let mut cache = jit::JitCache::new();
            for failed in [None, Some(0), Some(1)] {
                let mut run = |batch: &aot::VerifyAotBatch, budget| {
                    let (enter, code) = batch.block_entry(ip).unwrap();
                    let mut cpu = Cpu::new_zeroed();
                    cpu.rip = ip;
                    cpu.gpr[1] = 3;
                    cpu.gpr[2] = 123;
                    cpu.gpr[8] = if failed == Some(0) { 3 } else { data as u64 + 1 };
                    cpu.gpr[9] = if failed == Some(1) { 5 } else { data as u64 + 1 };
                    cpu.cf = true;
                    let result = unsafe {
                        cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                    };
                    (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
                };
                for budget in 0..=31 {
                    let original = run(&baseline, budget);
                    let actual = run(&optimized, budget);
                    assert_eq!(actual, original, "light={light} memchk={memchk} failed={failed:?} budget={budget}");
                    if let Some(slot) = failed {
                        assert_eq!(actual.0, (jit::EXIT_SIDE, if light { 0 } else { slot }));
                        assert_eq!(actual.1, ip + if slot == 0 { 0 } else { 3 });
                        assert_eq!(actual.2[2], if slot == 0 { 123 } else { 7 });
                    } else if budget >= 30 {
                        assert_eq!((actual.1, actual.2[0]), (ip + 29, (7 + 7 + 21) * 3));
                    }
                }
            }
        }
    }
}

/// The successor has its own guard and is independently callable. Its
/// failure must refund its unexecuted slots even when the predecessor was
/// not charged under light accounting.
#[test]
fn joined_aot_successor_guards_keep_the_original_exit_state() {
    for (load, result) in [
        (&[0x45, 0x8b, 0x08][..], 0x8877_66f1u64), // mov r9d, [r8]
        (&[0x45, 0x0f, 0xb6, 0x08], 0xf1),        // movzx r9d, byte [r8]
        (&[0x4d, 0x63, 0x08], 0xffff_ffff_8877_66f1), // movsxd r9, [r8]
    ] {
        let mut code = vec![
            0xba, 12, 0, 0, 0,   // mov edx, 12
            0x83, 0xc2, 9,        // add edx, 9
            0x01, 0xd0,           // add eax, edx
            0xeb, 1, 0xcc,        // jmp tail / int3
        ];
        let tail_off = code.len() as u64;
        code.extend_from_slice(load);
        code.extend([0x44, 0x01, 0xc8, 0x83, 0xe9, 1, 0x75]); // add eax,r9d / sub ecx,1 / jne
        code.push((-(code.len() as i8 + 1)) as u8);
        let exit_off = code.len() as u64;
        code.push(0xcc);
        let ptr = arena_alloc(0x1000, 64);
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), ptr, code.len()) };
        let data = arena_alloc(32, 8);
        let ip = ptr as u64;
        let tail = ip + tail_off;
        let text = [(ptr as usize, ptr as usize + 0x1000)];
        for light in [false, true] {
            for (memchk, lazy) in [(0, false), (0, true), (15, false), (15, true)] {
                let build = |enabled| {
                    jit::test_set_knobs(jit::TestKnobs {
                        aot_opt: Some(enabled), budget_be: Some(true), flaglazy: Some(lazy),
                        budget_light: Some(light), memchk: Some(memchk),
                        hw_range: Some(false), ..KNOBS_DEFAULT
                    });
                    let mut batch = unsafe {
                        aot::VerifyAotBatch::build_for_text(&[ip, tail], 1, &text)
                    }.unwrap();
                    jit::test_set_knobs(KNOBS_DEFAULT);
                    assert_eq!(batch.guest_count(ip), Some(if enabled { 8 } else { 4 }));
                    assert_eq!(batch.guest_count(tail), Some(4));
                    assert!(unsafe { batch.apply_intra_links() }.0 >= 2);
                    batch
                };
                let baseline = build(false);
                let optimized = build(true);
                let mut bc = Box::new(BlockCache::new());
                let mut cache = jit::JitCache::new();
                for start in [ip, tail] {
                    for skew in [None, Some(0), Some(1), Some(15)] {
                        let addr = if let Some(n) = skew {
                            let p = unsafe { data.add(n) };
                            unsafe { core::ptr::write_unaligned(p.cast::<u32>(), result as u32) };
                            p as u64
                        } else {
                            3
                        };
                        let mut run = |batch: &aot::VerifyAotBatch, budget| {
                            let (enter, code) = batch.block_entry(start).unwrap();
                            let mut cpu = Cpu::new_zeroed();
                            cpu.rip = start;
                            cpu.gpr[0] = 0xffff_ffff;
                            cpu.gpr[1] = 3;
                            cpu.gpr[2] = 123;
                            cpu.gpr[8] = addr;
                            cpu.gpr[9] = u64::MAX;
                            cpu.of = true;
                            cpu.last_bits[0] = 8;
                            cpu.last_bits[2] = 8;
                            cpu.last_bits[9] = 16;
                            let status = unsafe {
                                cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                            };
                            (status, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
                        };
                        for budget in 0..=25 {
                            let expected = run(&baseline, budget);
                            let actual = run(&optimized, budget);
                            assert_eq!(actual, expected, "start={start:x} light={light} lazy={lazy} memchk={memchk} load={load:x?} skew={skew:?} budget={budget}");
                            if skew.is_none() {
                                let steps = if light || start == tail { 0 } else { 4 };
                                assert_eq!(actual.0, (jit::EXIT_SIDE, steps));
                                assert_eq!(actual.1, tail);
                                assert_eq!(actual.2[2], if start == tail { 123 } else { 21 });
                                assert_eq!(actual.2[9], u64::MAX);
                            } else if budget >= 24 {
                                assert_eq!(actual.1, ip + exit_off);
                                assert_eq!(actual.2[9], result);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Keep definitions needed by a failed load even when subsequent register
/// operations and a proven branch overwrite them on the successful path.
#[test]
fn joined_aot_load_facts_keep_the_success_and_fault_paths_distinct() {
    let bytes = [
        0xba, 12, 0, 0, 0,       // mov edx, 12
        0x45, 0x31, 0xd2,        // xor r10d, r10d
        0x41, 0x0f, 0xb6, 0x08,  // movzx ecx, byte [r8]
        0x45, 0x8b, 0x19,        // mov r11d, [r9]
        0x83, 0xc2, 9,           // add edx, 9
        0x41, 0xba, 40, 0, 0, 0, // mov r10d, 40
        0x01, 0xd0,              // add eax, edx
        0x81, 0xf9, 0, 1, 0, 0,  // cmp ecx, 256
        0x72, 1, 0xcc, 0xcc,     // jb taken / int3 / int3
    ];
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let data = arena_alloc(32, 8);
    let ip = ptr as u64;
    let text = [(ip as usize, ip as usize + 0x1000)];
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for light in [false, true] {
        for lazy in [false, true] {
            let build = |enabled| {
                jit::test_set_knobs(jit::TestKnobs {
                    aot_opt: Some(enabled), budget_be: Some(true), flaglazy: Some(lazy),
                    budget_light: Some(light), memchk: Some(15), hw_range: Some(false), ..KNOBS_DEFAULT
                });
                let batch = unsafe { aot::VerifyAotBatch::build_for_text(&[ip], 1, &text) }.unwrap();
                jit::test_set_knobs(KNOBS_DEFAULT);
                assert_eq!(batch.guest_count(ip), Some(9));
                batch
            };
            let baseline = build(false);
            let optimized = build(true);
            for word in [0, 1, 0x7fff_ff80, 0xffff_ffffu32] {
                unsafe { core::ptr::write_unaligned(data.add(3).cast::<u32>(), word) };
                for failed in [None, Some(2), Some(3)] {
                    let mut run = |batch: &aot::VerifyAotBatch, budget| {
                        let (enter, code) = batch.block_entry(ip).unwrap();
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = ip;
                        cpu.gpr[0] = 1;
                        cpu.gpr[1] = 257;
                        cpu.gpr[8] = if failed == Some(2) { 3 } else { data as u64 + 3 };
                        cpu.gpr[9] = if failed == Some(3) { 3 } else { data as u64 + 3 };
                        cpu.gpr[10] = 123;
                        cpu.gpr[11] = 0xface;
                        cpu.last_bits.fill(8);
                        cpu.of = true;
                        let status = unsafe {
                            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                        };
                        (status, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
                    };
                    for budget in 0..=10 {
                        let expected = run(&baseline, budget);
                        let actual = run(&optimized, budget);
                        assert_eq!(actual, expected, "failed={failed:?} light={light} lazy={lazy} budget={budget}");
                        let g = actual.2;
                        if let Some(slot) = failed {
                            assert_eq!(actual.0, (jit::EXIT_SIDE, if light { 0 } else { slot }));
                            assert_eq!(actual.1, ip + if slot == 2 { 8 } else { 12 });
                            assert_eq!((g[0], g[2], g[10], g[11]), (1, 12, 0, 0xface));
                            assert_eq!(g[1], if slot == 2 { 257 } else { u64::from(word & 255) });
                        } else {
                            assert_eq!(actual.1, ip + bytes.len() as u64 - 1);
                            assert_eq!((g[0], g[2], g[10], g[11]), (22, 21, 40, u64::from(word)));
                            assert_eq!(g[1], u64::from(word & 255));
                        }
                    }
                }
            }
        }
    }
}

// Two ordered accesses separated by an original block boundary. The
// second may overwrite the first load's result or observe a prior store.
fn loaded_region(light: bool, lazy: bool) -> ([u64; 4], aot::VerifyAotBatch, aot::VerifyAotBatch) {
    memory_region(light, lazy, [0x45, 0x8b, 0x08]) // mov r9d,[r8]
}

fn memory_region(light: bool, lazy: bool, first: [u8; 3]) -> ([u64; 4], aot::VerifyAotBatch, aot::VerifyAotBatch) {
    let mut bytes = [
        0xba, 12, 0, 0, 0,    // mov edx, 12
        0x83, 0xc2, 9,         // add edx, 9
        0x01, 0xd0,            // add eax, edx
        0xeb, 1, 0xcc,         // jmp first / int3
        0, 0, 0,              // first: supplied register/memory instruction
        0xeb, 1, 0xcc,         // jmp second / int3
        0x45, 0x0f, 0xb6, 0x0b,// second: movzx r9d, byte [r11]
        0xeb, 1, 0xcc,         // jmp tail / int3
        0x44, 0x01, 0xc8,      // tail: add eax, r9d
        0x01, 0xd0,            // add eax, edx
        0x83, 0xe9, 1,         // sub ecx, 1
        0x75, 0xdc, 0xcc,      // jne entry / int3
    ];
    bytes[13..16].copy_from_slice(&first);
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let ip = ptr as u64;
    let ips = [ip, ip + 13, ip + 19, ip + 26];
    let text = [(ptr as usize, ptr as usize + 0x1000)];
    let build = |enabled| {
        jit::test_set_knobs(jit::TestKnobs {
            aot_opt: Some(enabled), budget_be: Some(true), flaglazy: Some(lazy),
            budget_light: Some(light), memchk: Some(15), hw_range: Some(false), ..KNOBS_DEFAULT
        });
        let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
        jit::test_set_knobs(KNOBS_DEFAULT);
        assert_eq!(batch.guest_count(ip), Some(if enabled { 12 } else { 4 }));
        assert!(unsafe { batch.apply_intra_links() }.0 >= 4);
        batch
    };
    (ips, build(false), build(true))
}

#[test]
fn joined_aot_ordered_stores_keep_aliases_and_stop_at_the_faulting_guard() {
    const VALUE: u64 = 0xfeed_1234_5678_90ab;
    let mut data = [0xa5u8; 32];
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for (store, bytes) in [
        ([0x45, 0x88, 0x08], 1), // mov [r8], r9b
        ([0x45, 0x89, 0x08], 4), // mov [r8], r9d
        ([0x4d, 0x89, 0x08], 8), // mov [r8], r9
    ] {
        for (light, lazy) in [(false, false), (false, true), (true, false), (true, true)] {
            let (ips, baseline, optimized) = memory_region(light, lazy, store);
            for (entry, &start) in ips.iter().enumerate() {
                for skew in [0, 1, 15] {
                    for index in [0, 3, 7] {
                        for failed in [None, Some(1), Some(2)] {
                            let mut run = |batch: &aot::VerifyAotBatch, budget| {
                                let (enter, code) = batch.block_entry(start).unwrap();
                                let mut cpu = Cpu::new_zeroed();
                                data.fill(0xa5);
                                let base = data.as_mut_ptr() as u64 + skew as u64;
                                cpu.rip = start;
                                cpu.gpr[1] = 1;
                                cpu.gpr[2] = 21;
                                cpu.gpr[8] = if failed == Some(1) { 3 } else { base };
                                cpu.gpr[9] = VALUE;
                                cpu.gpr[11] = if failed == Some(2) { 5 } else { base + index as u64 };
                                cpu.last_bits = [8; 16];
                                cpu.jx.lb_on = 1;
                                let result = unsafe {
                                    cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                                };
                                (result, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits, data)
                            };
                            for budget in 0..=13 {
                                let actual = run(&optimized, budget);
                                assert_eq!(actual, run(&baseline, budget),
                                    "store={bytes} skew={skew} index={index} entry={entry} failed={failed:?} light={light} lazy={lazy} budget={budget}");
                                let mut expected = [0xa5u8; 32];
                                if entry <= 1 && failed != Some(1) {
                                    expected[skew..skew + bytes].copy_from_slice(&VALUE.to_le_bytes()[..bytes]);
                                }
                                assert_eq!(actual.5, expected);
                                if let Some(slot) = failed.filter(|&slot| entry <= slot) {
                                    assert_eq!((actual.0.0, actual.1, actual.2[9]), (jit::EXIT_SIDE, ips[slot], VALUE));
                                } else if entry <= 2 {
                                    assert_eq!(actual.2[9], u64::from(expected[skew + index]));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn joined_aot_preserves_overwritten_loads_and_each_intermediate_guard() {
    check_guarded_input([0x45, 0x8b, 0x08], 0xbaad_1234);
}

#[test]
fn joined_aot_keeps_published_flags_when_a_later_dead_producer_intervenes() {
    let bytes = [
        0x31, 0xff, 0xeb, 1, 0xcc,           // xor edi,edi / jmp second
        0x89, 0xf2, 0xeb, 1, 0xcc,           // mov edx,esi / jmp third
        0x01, 0xc9, 0xeb, 1, 0xcc,           // add ecx,ecx / jmp fourth
        0x45, 0x8b, 8, 0x85, 0xff, 0x74, 1,  // mov r9d,[r8] / test edi,edi / je taken
        0xcc, 0x45, 0x31, 0xd2, 0xcc,        // int3 / taken: xor r10d,r10d / int3
    ];
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let ip = ptr as u64;
    let ips = [ip, ip + 5, ip + 10, ip + 15];
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for lazy in [false, true] {
        let mut run = |enabled| {
            jit::test_set_knobs(jit::TestKnobs {
                aot_opt: Some(enabled), budget_be: Some(true), flaglazy: Some(lazy),
                budget_light: Some(false), memchk: Some(15), hw_range: Some(false), ..KNOBS_DEFAULT
            });
            let text = [(ptr as usize, ptr as usize + 0x1000)];
            let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
            jit::test_set_knobs(KNOBS_DEFAULT);
            assert_eq!(batch.guest_count(ip), Some(if enabled { 9 } else { 2 }));
            unsafe { batch.apply_intra_links() };
            let (enter, code) = batch.block_entry(ip).unwrap();
            let mut cpu = Cpu::new_zeroed();
            cpu.rip = ip;
            cpu.gpr[1] = 17;
            cpu.gpr[6] = 19;
            cpu.gpr[8] = 3;
            cpu.of = true;
            cpu.cf = true;
            let result = unsafe {
                cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 15)
            };
            assert_eq!((result, cpu.rip), ((jit::EXIT_SIDE, 6), ips[3]));
            (cpu.gpr, cpu.rflags(), cpu.last_bits)
        };
        assert_eq!(run(true), run(false), "lazy={lazy}");
    }
}

#[test]
fn joined_aot_alu_reads_preserve_fault_state_at_both_guards() {
    let input = 0xfedc_ba98_baad_1234u64;
    for (opcode, value) in [
        (0x03, 5u64.wrapping_add(input)),
        (0x2b, 5u64.wrapping_sub(input)),
        (0x23, 5 & input),
        (0x0b, 5 | input),
        (0x33, 5 ^ input),
    ] {
        check_guarded_input([0x45, opcode, 0x08], value & 0xffff_ffff);
        check_guarded_input([0x4d, opcode, 0x08], value);
    }
}

fn check_guarded_input(first: [u8; 3], value: u64) {
    let data = arena_alloc(32, 8);
    unsafe { core::ptr::write_unaligned(data.add(3).cast::<u64>(), 0xfedc_ba98_baad_1234) };
    unsafe { data.add(15).write(7) };
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    for light in [false, true] {
        for lazy in [false, true] {
            let (ips, baseline, optimized) = memory_region(light, lazy, first);
            for (entry, &start) in ips.iter().enumerate() {
                for failed in [None, Some(1), Some(2)] {
                    let mut run = |batch: &aot::VerifyAotBatch, budget| {
                        let (enter, code) = batch.block_entry(start).unwrap();
                        let mut cpu = Cpu::new_zeroed();
                        cpu.rip = start;
                        cpu.gpr[1] = 3;
                        cpu.gpr[2] = 21;
                        cpu.gpr[8] = if failed == Some(1) { 3 } else { data as u64 + 3 };
                        cpu.gpr[9] = 5;
                        cpu.gpr[11] = if failed == Some(2) { 5 } else { data as u64 + 15 };
                        cpu.last_bits[0] = 8;
                        cpu.last_bits[2] = 8;
                        cpu.last_bits[9] = 16;
                        let status = unsafe {
                            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, budget)
                        };
                        (status, cpu.rip, cpu.gpr, cpu.rflags(), cpu.last_bits)
                    };
                    for budget in 0..=37 {
                        let expected = run(&baseline, budget);
                        let actual = run(&optimized, budget);
                        assert_eq!(actual, expected, "op={first:x?} entry={entry} failed={failed:?} light={light} lazy={lazy} budget={budget}");
                        if entry == 0 {
                            if let Some(i) = failed {
                                assert_eq!(actual.0, (jit::EXIT_SIDE, if light { 0 } else if i == 1 { 4 } else { 6 }));
                                assert_eq!(actual.1, ips[i]);
                                assert_eq!(actual.2[9], if i == 1 { 5 } else { value });
                            } else if budget >= 36 {
                                assert_eq!((actual.1, actual.2[0], actual.2[9]), (start + 36, 147, 7));
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "release-mode linked AOT execution diagnostic"]
fn bench_linked_aot_loaded_regions() {
    let ([ip, ..], baseline, optimized) = loaded_region(false, true);
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let data = arena_alloc(16, 8);
    unsafe { core::ptr::write_unaligned(data.cast::<u32>(), 0xbaad_1234) };
    unsafe { data.add(8).write(7) };
    let mut run = |batch: &aot::VerifyAotBatch, count: i64| {
        let (enter, code) = batch.block_entry(ip).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ip;
        cpu.gpr[1] = count as u64;
        cpu.gpr[8] = data as u64;
        cpu.gpr[11] = data as u64 + 8;
        let begin = Instant::now();
        let (_, steps) = unsafe {
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 12 * count + 100)
        };
        let ns = begin.elapsed().as_nanos() as f64;
        assert_eq!((cpu.rip, steps, cpu.gpr[0], cpu.gpr[9]), (ip + 36, 12 * count, 49 * count as u64, 7));
        ns / count as f64
    };
    run(&baseline, 4096);
    run(&optimized, 4096);
    const N: i64 = 5_000_000;
    for i in 0..10 {
        let (before, after) = if i % 2 == 0 {
            (run(&baseline, N), run(&optimized, N))
        } else {
            let opt = run(&optimized, N);
            (run(&baseline, N), opt)
        };
        eprintln!("linked load AOT ns/iteration baseline={before:.3} region={after:.3}");
    }
}

/// Build and link before timing. Alternate the order of samples.
#[test]
#[ignore = "release-mode linked AOT execution diagnostic"]
fn bench_linked_aot_regions() {
    for case in RegionCase::ALL {
        bench_region_loop(case);
    }
}

fn bench_region_loop(case: RegionCase) {
    let zero = 0u32;
    let (ip, baseline, optimized) = region_loop(false, case);
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let mut run = |batch: &aot::VerifyAotBatch, count: usize| {
        let (enter, code) = batch.block_entry(ip).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ip;
        cpu.gpr[1] = count as u64;
        cpu.gpr[3] = 23;
        cpu.gpr[9] = core::ptr::addr_of!(zero) as u64;
        let begin = Instant::now();
        let (_, steps) = unsafe {
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, 9 * count as i64 + 100)
        };
        let ns = begin.elapsed().as_nanos() as f64;
        assert_eq!(cpu.gpr[0], count as u64 * 24);
        let expected_r8 = match case {
            RegionCase::Jumps => 24,
            RegionCase::Dynamic | RegionCase::Memory => 1,
            _ => 0,
        };
        assert_eq!((cpu.gpr[1], cpu.gpr[2], cpu.gpr[8]), (0, 24, expected_r8));
        assert_eq!(cpu.rip, ip + case.tail() + 8);
        assert_eq!(steps, count as i64 * 9);
        ns / count as f64
    };
    run(&baseline, 4096);
    run(&optimized, 4096);
    const N: usize = 10_000_000;
    for i in 0..10 {
        let (before, after) = if i % 2 == 0 {
            (run(&baseline, N), run(&optimized, N))
        } else {
            let opt = run(&optimized, N);
            (run(&baseline, N), opt)
        };
        let label = match case {
            RegionCase::Jumps => "linked AOT",
            RegionCase::Constants => "linked conditional AOT",
            RegionCase::Bounds => "linked bounds AOT",
            RegionCase::Carry => "linked carry AOT",
            RegionCase::Dynamic => "linked dynamic AOT",
            RegionCase::Memory => "linked memory comparison AOT",
            RegionCase::Probe => "linked load and compare AOT",
        };
        eprintln!("{label} ns/iteration baseline={before:.3} region={after:.3}");
    }
}

/// Limit the text domain to these instructions, keeping speculative
/// cloning out of this comparison of independently callable block layouts.
#[test]
#[ignore = "release-mode linked AOT layout diagnostic"]
fn bench_linked_aot_layout() {
    let bytes = [
        0x03, 0x02, 0xeb, 6,             // head: add eax,[rdx] / jmp tail
        0xb8, 11, 0, 0, 0, 0xc3,         // other: mov eax,11 / ret
        0x83, 0xe9, 1, 0x75, 0xf1, 0xcc, // tail: sub ecx,1 / jne head / int3
    ];
    let ptr = arena_alloc(0x1000, 64);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    let ip = ptr as u64;
    let ips = [ip, ip + 4, ip + 10];
    let text = [(ptr as usize, ptr as usize + bytes.len())];
    let build = |enabled| {
        jit::test_set_knobs(jit::TestKnobs { aot_opt: Some(enabled), ..KNOBS_DEFAULT });
        let mut batch = unsafe { aot::VerifyAotBatch::build_for_text(&ips, 1, &text) }.unwrap();
        assert_eq!(batch.guest_count(ip), Some(2));
        let (linked, nops, _) = unsafe { batch.apply_intra_links() };
        assert_eq!((linked, nops), (2, usize::from(enabled)));
        batch
    };
    let baseline = build(false);
    let optimized = build(true);
    jit::test_set_knobs(KNOBS_DEFAULT);
    let mut bc = Box::new(BlockCache::new());
    let mut cache = jit::JitCache::new();
    let data = arena_alloc(16, 8);
    unsafe { core::ptr::write_unaligned(data.cast::<u32>(), 7) };
    let mut run = |batch: &aot::VerifyAotBatch, count: i64| {
        let (enter, code) = batch.block_entry(ip).unwrap();
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = ip;
        cpu.gpr[1] = count as u64;
        cpu.gpr[2] = data as u64;
        let begin = Instant::now();
        let (_, steps) = unsafe {
            cache.run_code_for_verify(&mut cpu, &mut *bc, Some(enter), code, count * 4 + 100)
        };
        let ns = begin.elapsed().as_nanos() as f64;
        assert_eq!((cpu.gpr[0], cpu.gpr[1]), (count as u64 * 7, 0));
        assert_eq!(cpu.rip, ip + 15);
        assert_eq!(steps, count * 4);
        ns / count as f64
    };
    run(&baseline, 4096);
    run(&optimized, 4096);
    const N: i64 = 10_000_000;
    for i in 0..10 {
        let (before, after) = if i % 2 == 0 {
            (run(&baseline, N), run(&optimized, N))
        } else {
            let opt = run(&optimized, N);
            (run(&baseline, N), opt)
        };
        eprintln!("linked layout ns/iteration baseline={before:.3} layout={after:.3}");
    }
}
