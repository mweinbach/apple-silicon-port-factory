//! Exercise AOT guest and tagged host calls, including second hits and eviction.

use crate::emu::{aot, emu_run_full, jit, jit_tests::arena_alloc, TLS_EMU};
use iced_x86::{code_asm::*, BlockEncoderOptions};

unsafe extern "win64" fn add_to_seed(_: u64, seed: u64) -> u64 {
    seed.wrapping_add(257)
}

struct HostLeaf(u64);

impl Drop for HostLeaf {
    fn drop(&mut self) {
        crate::emu::routes::test_set_extra_plain_flags(add_to_seed as *const () as usize, 0);
        crate::exe::unregister_native_va(self.0);
    }
}

#[test]
fn aot_indirect_calls_return_from_either_way_and_refill_on_a_miss() {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            jit::test_set_knobs(jit::TestKnobs {
                ras: Some(true),
                ic: Some(true),
                ..jit::TestKnobs::NONE
            });
            let host = HostLeaf(arena_alloc(64, 64) as u64);
            let ptr = add_to_seed as *const () as usize;
            crate::exe::register_native_va(host.0, ptr);
            crate::emu::routes::test_set_extra_plain_flags(ptr, crate::emu::DF_PLAIN);
            exercise_call(false, host.0);
            exercise_call(true, host.0);
        })
        .unwrap()
        .join()
        .unwrap();
}

struct Installed;

impl Drop for Installed {
    fn drop(&mut self) {
        jit::force(0);
        aot::test_uninstall();
    }
}

fn exercise_call(memory: bool, host: u64) {
    let buf = arena_alloc(256, 64);
    let entry = buf as u64;
    let mut a = CodeAssembler::new(64).unwrap();
    let mut site = a.create_label();
    let mut landing = a.create_label();
    let mut leaves = [a.create_label(), a.create_label(), a.create_label()];
    a.sub(rsp, 40).unwrap();
    a.set_label(&mut site).unwrap();
    if memory {
        a.call(qword_ptr(rcx)).unwrap();
    } else {
        a.call(rcx).unwrap();
    }
    a.set_label(&mut landing).unwrap();
    a.add(rsp, 40).unwrap();
    a.rol(rax, 7).unwrap();
    a.ret().unwrap();
    for (label, offset) in leaves.iter_mut().zip([3, 17, 129]) {
        a.set_label(label).unwrap();
        a.mov(rax, rdx).unwrap();
        a.add(rax, offset).unwrap();
        a.ret().unwrap();
    }
    let encoded = a
        .assemble_options(entry, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS)
        .unwrap();
    let code = &encoded.inner.code_buffer;
    assert!(code.len() < 256);
    let site = encoded.label_ip(&site).unwrap();
    let landing = encoded.label_ip(&landing).unwrap();
    let [x, y, z] = leaves.map(|label| encoded.label_ip(&label).unwrap());
    // SAFETY: the program fits in the private guest arena. Every entry
    // is an instruction boundary in the assembled program.
    let (live, relocs, _) = unsafe {
        core::ptr::copy_nonoverlapping(code.as_ptr(), buf, code.len());
        aot::test_install(&[entry, landing, x, y, z], || {})
    };
    let _installed = Installed;
    assert_eq!((live, relocs), (5, 0));
    jit::force(1);
    let before = jit::test_aot_installs();
    let mut seed = u64::MAX;
    let mut call = |target: u64, offset: u64| {
        let arg = if memory {
            &target as *const u64 as u64
        } else {
            target
        };
        let args = [arg, seed, 0, 0, 0, 0, 0, 0];
        // SAFETY: the caller, leaves and memory operand stay live for the run.
        let got = unsafe { emu_run_full(entry, args, [0; 4], [0; 8]).0 };
        assert_eq!(got, seed.wrapping_add(offset).rotate_left(7));
        seed = got;
    };
    let check = |first: u64, second: u64| {
        // SAFETY: the prior call returned, so no emulation borrows this thread's cache.
        let cache = TLS_EMU.with(|cell| unsafe {
            (*cell.get())
                .as_ref()
                .and_then(|state| state.jit.test_ic_set(site))
        });
        let (ip0, code0, ip1, code1) = cache.expect("enabled call cache");
        assert_eq!((ip0, ip1), (first, second));
        for (ip, code) in [(ip0, code0), (ip1, code1)] {
            assert_eq!(code & 1 != 0, ip == host);
        }
    };
    // A first call may install a translation. A second call
    // primes the site. Hits do not change the FIFO order.
    for (ip, add) in [(x, 3), (y, 17)] {
        call(ip, add);
        call(ip, add);
    }
    check(y, x);
    call(x, 3);
    call(y, 17);
    check(y, x);
    for _ in 0..2 {
        call(z, 129);
    }
    call(y, 17);
    check(z, y);
    if jit::plaincall_enabled() {
        for _ in 0..2 {
            call(host, 257);
        }
        check(host, z);
        call(x, 3);
        check(x, host);
        call(host, 257);
        check(x, host);
    }

    assert!(jit::test_aot_installs() > before);
}
