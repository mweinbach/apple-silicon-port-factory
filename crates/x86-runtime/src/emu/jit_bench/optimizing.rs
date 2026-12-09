//! Isolated, paired measurements of the experimental translator and fallback.
//! Each timed run uses the same guest addresses, a fresh thread and a warm cache.
//! Timings are diagnostic. Fail on state or coverage differences, never on noise.

use super::*;

const N: u32 = 2_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Cas,
    Cas32,
    Xadd32,
    Plain,
    PlainIndirect,
    Shuffle,
    MemoryShuffle,
    Indirect,
    Registers,
    Memory,
}

impl Case {
    fn backend(self) -> Option<u8> {
        match self {
            Self::Cas | Self::Cas32 | Self::Xadd32 => Some(jit::OPT_ATOMIC),
            Self::Plain | Self::PlainIndirect => Some(jit::OPT_PLAIN),
            Self::Shuffle | Self::MemoryShuffle => Some(jit::OPT_SHUFFLE),
            Self::Indirect => Some(jit::OPT_IC),
            Self::Registers | Self::Memory => None,
        }
    }

    fn assemble(self, ip: u64, host: u64) -> Result<Vec<u8>, IcedError> {
        let mut a = CodeAssembler::new(64)?;
        let mut top = a.create_label();
        let mut leaf = a.create_label();
        a.mov(r9d, N)?;
        a.xor(eax, eax)?;
        match self {
            Self::Cas | Self::Cas32 => a.mov(edx, 1)?,
            Self::Xadd32 => {}
            Self::Plain | Self::PlainIndirect => {
                a.sub(rsp, 0x48)?;
                a.mov(ecx, 7)?;
                if self == Self::PlainIndirect {
                    a.mov(r11, host)?;
                }
            }
            Self::Shuffle => {
                a.vmovdqu(ymm0, ymmword_ptr(rcx))?;
                a.vmovdqu(ymm1, ymmword_ptr(rcx + 32))?;
            }
            Self::MemoryShuffle => {
                a.mov(edx, 3)?;
                a.lea(r8, ptr(rcx + 32))?;
            }
            Self::Indirect => a.lea(r11, ptr(leaf))?,
            Self::Registers | Self::Memory => a.mov(edx, 17)?,
        }
        a.jmp(top)?;
        a.set_label(&mut top)?;
        match self {
            Self::Cas | Self::Cas32 => {
                // Alternating success and failure, old value carried in RAX.
                if self == Self::Cas32 {
                    a.lock().cmpxchg(dword_ptr(rcx), edx)?;
                } else {
                    a.lock().cmpxchg(qword_ptr(rcx), rdx)?;
                }
                a.add(edx, 1)?;
            }
            Self::Xadd32 => {
                // A displaced reference count. The loop counter kills the
                // flags and EAX receives the previous count on every trip.
                a.mov(eax, 1)?;
                a.lock().xadd(dword_ptr(rcx + 24), eax)?;
            }
            Self::Plain | Self::PlainIndirect => {
                if self == Self::PlainIndirect {
                    a.call(r11)?;
                } else {
                    a.call(host)?;
                }
                a.mov(rcx, rax)?;
            }
            Self::Shuffle => {
                a.vpshufd(ymm0, ymm0, 0x39)?;
                a.vshufps(ymm1, ymm0, ymm1, 0x4e)?;
                a.vpshufd(ymm0, ymm0, 0x1b)?;
                a.vpunpckhdq(ymm1, ymm1, ymm0)?;
            }
            Self::MemoryShuffle => {
                a.vmovups(xmm2, xmmword_ptr(rcx + rdx))?;
                a.vshufps(xmm3, xmm2, xmmword_ptr(rcx + rdx), 0xaa)?;
                a.vshufpd(xmm4, xmm3, xmmword_ptr(rcx + rdx), 2)?;
                a.vmovups(xmmword_ptr(r8 + rdx), xmm4)?;
            }
            Self::Indirect => a.call(r11)?,
            Self::Registers => {
                a.add(rax, rdx)?;
                a.xor(rdx, rax)?;
                a.add(edx, 0x55)?;
                a.sub(rax, 9)?;
                a.and(eax, 0x7fff_ffff)?;
                a.or(rax, rdx)?;
                a.xor(rax, 0x5a)?;
                a.mov(r8, rax)?;
                a.add(rdx, r8)?;
            }
            Self::Memory => {
                // Negative control. Memory at the head cannot use the kernel.
                a.add(rax, qword_ptr(rcx))?;
                a.mov(qword_ptr(rcx + 8), rax)?;
            }
        }
        a.sub(r9d, 1)?;
        a.jnz(top)?;
        match self {
            Self::Plain | Self::PlainIndirect => a.add(rsp, 0x48)?,
            Self::Shuffle => {
                a.vmovdqu(ymmword_ptr(rcx), ymm0)?;
                a.vmovdqu(ymmword_ptr(rcx + 32), ymm1)?;
            }
            _ => {}
        }
        a.ret()?;
        if self == Self::Indirect {
            a.set_label(&mut leaf)?;
            a.lea(rax, ptr(rax + 1))?;
            a.ret()?;
        }
        a.assemble(ip)
    }
}

#[derive(Debug)]
struct ResultRow {
    ns: f64,
    hot_words: usize,
    output: (u64, u128, [u8; 64]),
    translated: u64,
    arm_ops: u64,
}

fn measure(case: Case, ip: u64, data: usize, opt: bool) -> ResultRow {
    std::thread::spawn(move || unsafe {
        let jit_on = case.backend().is_some();
        jit::test_set_knobs(jit::TestKnobs {
            backend: Some(if opt { case.backend().unwrap_or(0) } else { 0 }),
            last_bits: Some(false),
            ic: Some(true),
            ras: Some(true),
            xmm_pin: Some(true),
            xmmreg: Some(true),
            ..KNOBS_DEFAULT
        });
        mem::TEST_NO_TSO.with(|v| v.set(false));
        fast::arm64::FORCE.with(|f| f.set(Some(!jit_on && opt)));
        jit::force(if jit_on { 1 } else { 2 });
        let init: [u8; 64] = if matches!(case, Case::Cas | Case::Cas32 | Case::Xadd32) {
            [0; 64]
        } else {
            core::array::from_fn(|i| i as u8 + 1)
        };
        let reset = || core::ptr::copy_nonoverlapping(init.as_ptr(), data as *mut u8, init.len());
        let call = || emu_run_full(ip, [data as u64, 0, 0, 0, 0, 0, 0, 0], [0; 4], [0; 8]);
        reset();
        jit::test_dump_start();
        let warmup = call();
        let blocks = jit::test_dump_take();
        reset();
        let initial = jit::test_executed();
        let initial_hits = jit::test_stub_plain_hits();
        fast::arm64::EXECUTED.with(|n| n.set(0));
        let start = Instant::now();
        let result = call();
        let ns = start.elapsed().as_nanos() as f64 / f64::from(N);
        assert_eq!(warmup, result);
        let translated = jit::test_executed() - initial;
        let arm_ops = fast::arm64::EXECUTED.with(|n| n.get());
        assert_eq!(translated > 0, jit_on);
        assert_eq!(arm_ops >= u64::from(N), opt && case == Case::Registers);
        if matches!(case, Case::Cas | Case::Cas32 | Case::Xadd32) {
            assert_eq!(result.0, u64::from(N - 1));
            let offset = if case == Case::Xadd32 { 24 } else { 0 };
            assert_eq!(
                ((data + offset) as *const u32).read_unaligned(),
                N - u32::from(case != Case::Xadd32)
            );
        }
        if case == Case::Indirect {
            assert_eq!(result.0, u64::from(N));
        }
        if case == Case::PlainIndirect {
            assert_eq!(jit::test_stub_plain_hits() - initial_hits, u64::from(N));
        }
        if matches!(case, Case::Plain | Case::PlainIndirect) {
            assert_eq!(result.0, 7 + u64::from(N));
        }
        ResultRow {
            ns,
            hot_words: blocks.iter().map(|b| b.main).sum(),
            output: (
                result.0,
                result.1,
                (data as *const [u8; 64]).read_unaligned(),
            ),
            translated,
            arm_ops,
        }
    })
    .join()
    .unwrap()
}

#[test]
#[ignore = "release-mode paired backend and interpreter diagnostic"]
fn bench_optimization_switches() {
    extern "win64" fn plus_one(a: u64) -> u64 {
        a.wrapping_add(1)
    }
    for case in [
        Case::Cas,
        Case::Cas32,
        Case::Xadd32,
        Case::Plain,
        Case::PlainIndirect,
        Case::Shuffle,
        Case::MemoryShuffle,
        Case::Indirect,
        Case::Registers,
        Case::Memory,
    ] {
        let ip = arena_alloc(0x2000, 64) as u64;
        let data = arena_alloc(64, 64) as usize;
        let host = ip + 0x1000;
        let f = plus_one as *const () as usize;
        if matches!(case, Case::Plain | Case::PlainIndirect) {
            routes::test_set_extra_plain_flags(f, DF_PLAIN);
            crate::exe::register_native_va(host, f);
        }
        let code = case.assemble(ip, host).unwrap();
        assert!(code.len() < 0x1000);
        unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), ip as *mut u8, code.len()) };
        for i in 0..10 {
            let mut pair = [i % 2 != 0, i % 2 == 0].map(|on| measure(case, ip, data, on));
            if i % 2 != 0 {
                pair.swap(0, 1);
            }
            let [a, b] = pair;
            assert_eq!(a.output, b.output, "{case:?}");
            assert_eq!(a.translated, b.translated, "{case:?}");
            eprintln!("opt case={case:?} sample={i} ns_baseline={:.4} ns_opt={:.4} hot_words={}->{} translated={} kernel={}",
                a.ns, b.ns, a.hot_words, b.hot_words, b.translated, b.arm_ops);
        }
        if matches!(case, Case::Plain | Case::PlainIndirect) {
            crate::exe::unregister_native_va(host);
            routes::test_set_extra_plain_flags(f, 0);
        }
    }
}
