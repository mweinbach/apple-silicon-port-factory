use super::*;
use crate::d3d12::com::Obj;
use crate::misc::d3dcompiler_47::{compile_preprocessed, dxbc::ParsedDxbc};

unsafe fn release<T: Interface>(ptr: Object) {
    assert_eq!(com_release::<Holder<T>>(ptr.cast()), 0);
}
unsafe fn bytes(ptr: Object) -> Vec<u8> {
    assert!(!ptr.is_null());
    let obj = ptr.cast::<Obj<blob::Blob>>();
    let data = Obj::get(obj).0.clone();
    Obj::release(obj);
    data
}
unsafe fn make<T: Interface + Default>() -> This<T> {
    allocate(T::default()).cast()
}
fn descriptor(direction: u32) -> ParameterDesc {
    ParameterDesc {
        name: c"color".as_ptr().cast(),
        semantic: if direction == 1 {
            c"COLOR0"
        } else {
            c"SV_Target"
        }
        .as_ptr()
        .cast(),
        kind: 3,
        class: 1,
        rows: 1,
        columns: 4,
        flags: direction,
        ..Default::default()
    }
}
unsafe fn node<const DIR: u32>(graph: This<Graph>) -> Object {
    let mut data = [0u8; 58];
    let ptr = data.as_mut_ptr().add(1).cast::<ParameterDesc>();
    ptr.write_unaligned(descriptor(DIR));
    let mut out = null_mut();
    assert_eq!(signature::<DIR>(graph, ptr, 1, &mut out), S_OK);
    data.fill(0xcc);
    out
}

#[test]
fn factories_reject_invalid_arguments_and_foreign_objects() {
    unsafe {
        let sentinel = 0x1234usize as Object;
        let mut result = sentinel;
        assert_eq!(D3DCreateFunctionLinkingGraph(1, &mut result), E_INVALIDARG);
        assert_eq!(result, sentinel);
        assert_eq!(D3DCreateFunctionLinkingGraph(0, null_mut()), E_INVALIDARG);
        assert_eq!(D3DCreateLinker(null_mut()), E_INVALIDARG);
        let bad = [0u8; 48];
        assert_eq!(
            D3DLoadModule(bad.as_ptr().cast(), bad.len(), &mut result),
            E_FAIL
        );
        assert_eq!(result, sentinel);
        assert_eq!(D3DCreateLinker(&mut result), S_OK);
        let linker = result.cast::<ComObj<Holder<Linker>>>();
        assert_eq!(use_library(linker, sentinel), E_INVALIDARG);
        assert_eq!(clip_plane(linker, 14, 0), E_INVALIDARG);
        assert_eq!(clip_plane(linker, 0, 4096), E_INVALIDARG);
        assert_eq!(clip_plane(linker, 0, 2), S_OK);
        assert_eq!(clip_plane(linker, 0, 2), E_FAIL);
        let mut identity = null_mut();
        assert_eq!(query(linker, &Linker::IID, &mut identity), S_OK);
        assert_eq!(identity, result);
        assert_eq!(com_release(linker), 1);
        assert_eq!(query(linker, &Graph::IID, &mut identity), E_NOINTERFACE);
        assert!(identity.is_null());
        release::<Linker>(result);
        assert!(lookup::<Linker>(result).is_none());
    }
}

#[test]
fn graph_swizzles_are_checked_and_lifetimes_are_independent() {
    unsafe {
        let left = make::<Graph>();
        let right = make::<Graph>();
        let mut sentinel = 1234usize as Object;
        assert_eq!(
            signature::<2>(left, &descriptor(2), 1, &mut sentinel),
            E_INVALIDARG
        );
        assert_eq!(sentinel, 1234usize as Object);
        let inputs = node::<1>(left);
        let other = node::<1>(right);
        let outputs = node::<2>(left);
        assert_eq!(pass(left, other, 0, outputs, 0), E_INVALIDARG);
        assert_eq!(pass(left, inputs, 0, outputs, 1), E_INVALIDARG);
        assert_eq!(pass(left, outputs, 0, inputs, 0), E_INVALIDARG);
        assert_eq!(pass(left, inputs, -1, outputs, 0), E_INVALIDARG);
        let mut code = null_mut();
        let mut errors = null_mut();
        assert_eq!(create_instance(left, &mut code, &mut errors), E_FAIL);
        assert!(code.is_null());
        assert!(String::from_utf8_lossy(&bytes(errors)).contains("unassigned"));
        assert_eq!(
            swizzle(
                left,
                inputs,
                0,
                c"rg".as_ptr().cast(),
                outputs,
                0,
                c"xx".as_ptr().cast()
            ),
            E_INVALIDARG
        );
        assert_eq!(
            swizzle(
                left,
                inputs,
                0,
                c"bgr".as_ptr().cast(),
                outputs,
                0,
                c"rgb".as_ptr().cast()
            ),
            S_OK
        );
        assert_eq!(pass(left, inputs, 0, outputs, 0), E_INVALIDARG);
        assert_eq!(last_error(left, &mut errors), S_OK);
        assert!(String::from_utf8_lossy(&bytes(errors)).contains("already"));
        assert_eq!(
            swizzle(
                left,
                inputs,
                0,
                c"w".as_ptr().cast(),
                outputs,
                0,
                c"a".as_ptr().cast()
            ),
            S_OK
        );
        release::<Node>(inputs);
        release::<Graph>(right.cast());
        assert_eq!(generate(left, 0, &mut code), S_OK);
        let source = String::from_utf8(bytes(code)).unwrap();
        assert!(source.contains(".xyz = flg_0_0_color.zyx;"), "{source}");
        assert!(source.contains("out float4 flg_1_0_color : SV_Target"));
        assert_eq!(create_instance(left, &mut code, &mut errors), S_OK);
        assert!(errors.is_null());
        release::<Graph>(left.cast());
        let instance = lookup::<Instance>(code).unwrap();
        let Instance::Graph(program) = instance.as_ref() else {
            panic!()
        };
        assert_eq!(
            program.source("main", None, &[], &[]).unwrap(),
            source.trim_end_matches('\0')
        );
        let linker = make::<Linker>();
        assert_eq!(bind_index::<SRV>(code.cast(), 2, 3, 1), S_FALSE);
        assert_eq!(bind_index::<CBUFFER>(code.cast(), 1, 2, 1), E_FAIL);
        assert_eq!(use_library(linker, code), E_INVALIDARG);
        release::<Instance>(code);
        release::<Node>(outputs);
        release::<Node>(other);
        release::<Linker>(linker.cast());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn dxil_module_survives_original_and_rebinds_the_linked_shader() {
    unsafe {
        let text = "cbuffer Colors : register(b1) {float4 tint;};\n\
                  export float4 apply_tint(float4 rgb) { return rgb*tint; }";
        let mut bytecode = match compile_preprocessed(text, "", "", "lib_5_0", 0, 0, false) {
            Ok((bytes, _)) => bytes,
            Err(reason)
                if reason.contains("No HLSL compiler available")
                    || reason.contains("optional DXC")
                    || reason.contains("precompiled app") =>
            {
                eprintln!("Skipping runtime DXC linking: {reason}");
                return;
            }
            Err(reason) => panic!("{reason}"),
        };
        if let Err(reason) = crate::misc::d3dcompiler_47::compile::library_ir(&bytecode) {
            if reason.contains("linker is unavailable") {
                eprintln!("Skipping DXC linker: {reason}");
                return;
            }
            panic!("{reason}");
        }
        let mut library = null_mut();
        let mut used = null_mut();
        assert_eq!(
            D3DLoadModule(bytecode.as_ptr().cast(), bytecode.len(), &mut library),
            S_OK
        );
        bytecode.fill(0x7e);
        assert_eq!(
            instance(library.cast(), c"fx".as_ptr().cast(), &mut used),
            S_OK
        );
        assert_eq!(
            bind_name::<CBUFFER>(used.cast(), c"Absent".as_ptr().cast(), 3, 0),
            S_FALSE
        );
        assert_eq!(bind_index::<CBUFFER>(used.cast(), 1, 3, 1), E_FAIL);
        assert_eq!(
            bind_name::<CBUFFER>(used.cast(), c"Colors".as_ptr().cast(), 3, 0),
            S_OK
        );
        let graph = make::<Graph>();
        let input = node::<1>(graph);
        let mut called = null_mut();
        assert_eq!(
            call(
                graph,
                c"fx".as_ptr().cast(),
                library,
                c"absent".as_ptr().cast(),
                &mut called
            ),
            E_INVALIDARG
        );
        assert_eq!(
            call(
                graph,
                c"fx".as_ptr().cast(),
                library,
                c"apply_tint".as_ptr().cast(),
                &mut called
            ),
            S_OK
        );
        release::<Library>(library);
        let output = node::<2>(graph);
        assert_eq!(pass(graph, input, 0, called, 0), S_OK);
        assert_eq!(pass(graph, called, 0, output, 0), E_INVALIDARG);
        assert_eq!(pass(graph, called, -1, output, 0), S_OK);
        let mut entry = null_mut();
        assert_eq!(create_instance(graph, &mut entry, null_mut()), S_OK);
        for node in [input, called, output] {
            release::<Node>(node);
        }
        release::<Graph>(graph.cast());
        let linker = make::<Linker>();
        let mut shader = null_mut();
        let mut errors = null_mut();
        let run = |shader: &mut Object, errors: &mut Object| {
            link(
                linker,
                entry,
                c"main".as_ptr().cast(),
                c"ps_5_0".as_ptr().cast(),
                0,
                shader,
                errors,
            )
        };
        assert_eq!(run(&mut shader, &mut errors), E_FAIL);
        assert!(shader.is_null());
        assert!(String::from_utf8_lossy(&bytes(errors)).contains("matching library"));
        assert_eq!(use_library(linker, used), S_OK);
        release::<Instance>(used);
        let hr = run(&mut shader, &mut errors);
        let reason = if errors.is_null() {
            Vec::new()
        } else {
            bytes(errors)
        };
        assert_eq!(hr, S_OK, "{}", String::from_utf8_lossy(&reason));
        let shader = bytes(shader);
        let parsed = ParsedDxbc::parse_signed(&shader).unwrap();
        assert_eq!(
            crate::strings::le_u32(parsed.part(b"DXIL").unwrap(), 0),
            Some(0x60)
        );
        let ir = crate::misc::d3dcompiler_47::compile::library_ir(&shader).unwrap();
        assert!(ir.contains("cb3"), "{ir}");
        release::<Instance>(entry);
        release::<Linker>(linker.cast());
    }
}
