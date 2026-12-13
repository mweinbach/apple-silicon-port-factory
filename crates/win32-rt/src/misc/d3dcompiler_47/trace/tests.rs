use super::*;
use crate::com::register_vtable_once;
use crate::d3d12::com::Obj;
use crate::misc::d3dcompiler_47::dxbc::build_dxbc_container;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

// ps_5_0, input v0, output o0, mov o0,v0, ret
const PIXEL: [u32; 14] = [
    0x50, 14, 0x03001062, 0x001010f2, 0, 0x03000065, 0x001020f2, 0, 0x05000036, 0x001020f2, 0,
    0x00101e46, 0, 0x0100003e,
];
fn shader(words: &[u32]) -> Vec<u8> {
    let code: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    build_dxbc_container(1u32.to_le_bytes(), &[(*b"SHEX", &code)]).unwrap()
}
unsafe fn take(ptr: Object) -> String {
    let obj = ptr.cast::<Obj<blob::Blob>>();
    let bytes = Obj::get(obj).0.clone();
    Obj::release(obj);
    assert_eq!(bytes.last(), Some(&0));
    String::from_utf8(bytes).unwrap()
}

#[test]
fn offset_queries_include_declarations_only_on_request() {
    unsafe {
        let bytes = shader(&PIXEL);
        let mut outputs = [0xadu8; 42];
        let out = outputs.as_mut_ptr().add(1).cast::<usize>();
        let total = out.add(4);
        let request = |flags, start, count, offsets| {
            D3DGetTraceInstructionOffsets(
                bytes.as_ptr().cast(),
                bytes.len(),
                flags,
                start,
                count,
                offsets,
                total,
            )
        };
        assert_eq!(request(0, 0, 0, null_mut()), S_OK);
        assert_eq!(total.read_unaligned(), 2);
        assert_eq!(request(0, 1, usize::MAX, out), S_OK);
        assert_eq!(out.read_unaligned(), 52);
        assert!(outputs[9..33].iter().all(|&b| b == 0xad));
        assert_eq!(request(1, 0, 4, out), S_OK);
        assert_eq!(
            out.cast::<[usize; 5]>().read_unaligned(),
            [8, 20, 32, 52, 4]
        );
        assert_eq!((outputs[0], outputs[41]), (0xad, 0xad));
        assert_eq!(request(2, 0, 1, out), E_INVALIDARG);
        assert_eq!(request(0, 3, 1, out), E_INVALIDARG);
        assert_eq!(
            out.cast::<[usize; 5]>().read_unaligned(),
            [8, 20, 32, 52, 4]
        );
    }
}

#[test]
fn disassembly_is_clipped_to_exact_token_boundaries() {
    unsafe {
        let bytes = shader(&PIXEL);
        let mut text = null_mut();
        let mut end = 0usize;
        assert_eq!(
            D3DDisassembleRegion(
                bytes.as_ptr().cast(),
                bytes.len(),
                NUMBER | OFFSET,
                c"Test".as_ptr().cast(),
                32,
                1,
                &mut end,
                &mut text
            ),
            S_OK
        );
        assert_eq!(end, 52);
        let source = take(text);
        assert!(
            source.contains("0000: /* 0x00000020 */ mov o0.xyzw, v0.xyzw"),
            "{source}"
        );
        assert!(
            source.contains("// Test")
                && !source.contains("ret\n")
                && !source.contains("dcl_output")
        );
        text = 1234usize as Object;
        assert_eq!(
            D3DDisassembleRegion(
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
                null(),
                36,
                1,
                &mut end,
                &mut text
            ),
            E_INVALIDARG
        );
        assert_eq!((text as usize, end), (1234, 52));
        for bad in [0, 0x0200003e, 0x0100006b] {
            let mut code = PIXEL;
            code[13] = bad;
            let bytes = shader(&code);
            assert_eq!(
                D3DDisassembleRegion(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    0,
                    null(),
                    32,
                    1,
                    &mut end,
                    &mut text
                ),
                E_FAIL
            );
            assert_eq!((text as usize, end), (1234, 52));
        }
    }
}

#[repr(C)]
struct Trace {
    table: *const usize,
    reads: u32,
    writes: u32,
    fail: bool,
}
unsafe extern "win64" fn stats(_trace: *mut Trace, out: *mut TraceStats) -> HRESULT {
    (*out).shader_kind = 5;
    (*out).steps = 3;
    S_OK
}
unsafe extern "win64" fn step(trace: *mut Trace, index: u32, out: *mut Step) -> HRESULT {
    if (*trace).fail {
        return E_INVALIDARG;
    }
    (*out).id = u32::from(index == 2);
    (*out).opcode = if index == 2 { 62 } else { 54 };
    (*out).active = i32::from(index != 1);
    (*out).cycle = 10 + index as u64;
    (*out).read = u8::from(index != 2);
    (*out).written = (*out).read;
    S_OK
}
unsafe extern "win64" fn written(
    trace: *mut Trace,
    _step: u32,
    _index: u32,
    reg: *mut Register,
    value: *mut Value,
) -> HRESULT {
    (*trace).writes += 1;
    (*reg).kind = 6;
    (*value).bits[0] = 0x3f800000;
    (*value).mask = 1;
    S_OK
}
unsafe extern "win64" fn read(
    trace: *mut Trace,
    _step: u32,
    _index: u32,
    reg: *mut Register,
    value: *mut Value,
) -> HRESULT {
    (*trace).reads += 1;
    (*reg).kind = 1;
    (*reg).operand = 1;
    (*value).bits[0] = 0x3f800000;
    (*value).mask = 1;
    S_OK
}

#[test]
fn trace_calls_follow_execution_order_and_propagate_errors() {
    static METHODS: OnceLock<[usize; 11]> = OnceLock::new();
    let table = register_vtable_once(&METHODS, || {
        let mut methods = [0; 11];
        methods[5] = stats as *const () as usize;
        methods[8] = step as *const () as usize;
        methods[9] = written as *const () as usize;
        methods[10] = read as *const () as usize;
        methods
    });
    let bytes = shader(&PIXEL);
    let mut trace = Trace {
        table,
        reads: 0,
        writes: 0,
        fail: false,
    };
    unsafe {
        let mut text = null_mut();
        let run = |trace: &mut Trace, out: Out| {
            D3DDisassemble11Trace(
                bytes.as_ptr().cast(),
                bytes.len(),
                std::ptr::from_mut(trace).cast(),
                0,
                3,
                NUMBER | 64,
                out,
            )
        };
        assert_eq!(run(&mut trace, &mut text), S_OK);
        let source = take(text);
        assert_eq!(source.matches("mov o0").count(), 2);
        assert!(source.contains("cycle 11, inactive"));
        assert!(source.contains("read operand 1: v0 x=0x3f800000"));
        assert!(source.contains("write operand 0: o0 x=0x3f800000"));
        assert_eq!((trace.reads, trace.writes), (1, 1));
        trace.fail = true;
        text = 1234usize as Object;
        assert_eq!(run(&mut trace, &mut text), E_INVALIDARG);
        assert_eq!(text as usize, 1234);
    }
}
