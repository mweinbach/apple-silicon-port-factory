//! Check ordinary straight-line prefixes from guest binaries. Exercise the
//! actual stamped handlers against the generic decoder, including a partial
//! prefix followed by the normal interpreter after an alignment guard.

use super::*;
use crate::emu::fast::loops::{prefix, scalar};

#[test]
#[ignore = "set PORT_INTERP_BENCH_PE to a local PE"]
fn verify_pe_prefixes() {
    let source = std::env::var_os("PORT_INTERP_BENCH_PE").expect("provide PORT_INTERP_BENCH_PE");
    let pe = MappedPe::load(Path::new(&source)).unwrap();
    let (_, ips) = unsafe { aot::discover_blocks_for_verify(pe.base, pe.size, 0, 128, 4) };
    let mut sb = Sandbox::new().unwrap();
    let mut factory = iced_x86::InstructionInfoFactory::new();
    let mut tokens = vec![0; BLK_MAX_INSNS].into_boxed_slice();
    let mut code = Vec::with_capacity(BLK_MAX_INSNS);
    let mut ops = Vec::with_capacity(BLK_MAX_INSNS);
    let (mut eligible, mut scalar_trials, mut vector_trials, mut partial, mut skipped) =
        (0, 0, 0, 0, 0);
    let old_ext = avx512::avx512_snapshot();
    for ip in ips {
        // This decoder stops at any control transfer or the arena limit.
        // Its return value only classifies self-loops, which are optional here.
        let _ = decode_loop(&pe, ip, &mut code, BLK_MAX_INSNS);
        if code.len() < 2 {
            continue;
        }
        ops.clear();
        ops.extend(code.iter().map(fast::lower));
        fast::fuse(&mut ops);
        let vector = prefix::plan(&ops);
        let native = vector
            .is_none()
            .then(|| scalar::prepare(&ops, &mut tokens, 0, ops.len()))
            .flatten();
        let (len, extra) = if let Some((tag, _)) = native {
            (scalar::count(tag), usize::from(tag & scalar::KILLED != 0))
        } else if let Some((tag, data)) = vector {
            (prefix::count(tag, data), 0)
        } else {
            continue;
        };
        let rva = (ip - pe.base as u64) as u32;
        let span = &code[..len + extra];
        eligible += 1;
        for trial in 0..4 {
            // Generic set_reg always updates the ABI width. Use the matching
            // mode here. The handler tests also cover disabled tracking
            // against FastOp, which honors that setting.
            let init = seed(&mut sb, span, rva, trial);
            let ext = avx512::avx512_snapshot();
            let mut reference = init.clone();
            unsafe { sb.load_snapshot() };
            if span.iter().any(|ins| {
                is_forbidden_ins(ins)
                    || unsafe { step_generic_one(&mut reference, ins, &sb, &pe, &mut factory) }
                        != StepStatus::Ok
            }) {
                avx512::avx512_restore(ext);
                skipped += 1;
                continue;
            }
            let expected = unsafe { sb.capture() };
            let expected_ext = avx512::avx512_snapshot();
            avx512::avx512_restore(ext);
            let mut got = init;
            unsafe { sb.load_snapshot() };
            let done = unsafe {
                run_guarded(|| {
                    let done = if let Some((tag, writes)) = native {
                        scalar::run(&mut got, ops.as_ptr(), tokens.as_ptr(), tag, writes)
                    } else {
                        let (tag, data) = vector.unwrap();
                        prefix::execute(&mut got, &ops[..len], tag, data)
                    };
                    // Mirror the burst's ownership of IP and the mandatory
                    // final flag producer. Never run an unvalidated suffix.
                    got.rip = ops[done].ip;
                    run_fast_ops(&mut got, &ops[done..len + extra], None);
                    done as u32
                })
            }
            .unwrap_or_else(|e| panic!("prefix {rva:x} trial {trial} fault {e:?}"));
            let diff =
                compare_interpreter_state(&got, &reference, unsafe { sb.slice() }, &expected);
            match diff {
                DiffResult::Match => {}
                DiffResult::Critical(kind, info) => {
                    panic!("prefix {rva:x} trial {trial} {kind} {info}")
                }
                DiffResult::NanPayloadOnly => panic!("prefix {rva:x} trial {trial} bit mismatch"),
            }
            assert!(matches!(
                compare_avx512_states(&avx512::avx512_snapshot(), &expected_ext),
                DiffResult::Match
            ));
            partial += usize::from(done > 0 && (done as usize) < len);
            scalar_trials += usize::from(native.is_some() && done != 0);
            vector_trials += usize::from(vector.is_some() && done != 0);
            skipped += usize::from(done == 0);
        }
    }
    avx512::avx512_restore(old_ext);
    println!("prefixes sampled={eligible} scalar={scalar_trials} vector={vector_trials} partial={partial} skipped={skipped}");
    assert!(scalar_trials + vector_trials > 0, "no runnable prefixes");
    assert_eq!(scalar_trials + vector_trials + skipped, eligible * 4);
}
