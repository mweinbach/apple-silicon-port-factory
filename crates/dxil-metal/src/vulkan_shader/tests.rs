use super::*;
use std::io::Write;
use std::process::{Command, Stdio};

#[path = "../../tests/fixtures/vulkan_compute.rs"]
mod fixture;
#[path = "../../tests/fixtures/vulkan_fragment.rs"]
mod fragment;
use fixture::COMPUTE;

fn layout() -> MoltenVkLayout {
    MoltenVkLayout {
        buffers: [3, 7]
            .map(|binding| Buffer {
                set: 0,
                binding,
                kind: BufferKind::Storage,
            })
            .to_vec(),
        push_bytes: 4,
    }
}

fn validate(words: &[u32]) {
    let Some(exe) = std::env::var_os("PORT_TEST_SPIRV_VAL") else {
        return;
    };
    let mut child = Command::new(exe)
        .args(["--target-env", "vulkan1.1", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn strength_reduction_preserves_spec_interface_and_effects() {
    let out = optimize_spirv(COMPUTE, ShaderStage::Compute, "main").unwrap();
    assert_eq!(out.rewrites, 4);
    let keep = |words: &[u32]| {
        instructions(words)
            .unwrap()
            .into_iter()
            .filter(|i| {
                !matches!(
                    i.op,
                    Some(
                        Op::Constant
                            | Op::IMul
                            | Op::UDiv
                            | Op::UMod
                            | Op::ShiftRightLogical
                            | Op::ShiftLeftLogical
                            | Op::BitwiseAnd
                    )
                )
            })
            .map(|i| i.words.to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(keep(COMPUTE), keep(&out.words));
    assert!(instructions(&out.words)
        .unwrap()
        .iter()
        .any(|i| i.op == Some(Op::SpecConstant)));
    validate(COMPUTE);
    validate(&out.words);
    let again = optimize_spirv(&out.words, ShaderStage::Compute, "main").unwrap();
    assert_eq!(again.rewrites, 0);
    assert_eq!(again.words, out.words);
}

#[test]
fn reject_wrong_entry_stage_and_broken_framing() {
    assert!(optimize_spirv(COMPUTE, ShaderStage::Compute, "other").is_err());
    assert!(optimize_spirv(COMPUTE, ShaderStage::Fragment, "main").is_err());
    for len in [0, 1, 5, 7, COMPUTE.len() - 1] {
        assert!(optimize_spirv(&COMPUTE[..len], ShaderStage::Compute, "main").is_err());
    }
    let mut bad = COMPUTE.to_vec();
    bad[5] = 0;
    assert!(optimize_spirv(&bad, ShaderStage::Compute, "main").is_err());
}

fn source(shader: &MoltenVkMsl) -> String {
    assert_eq!(shader.words[0], 0x1996_0412);
    let bytes: Vec<u8> = shader.words[1..]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect();
    let nul = bytes.iter().position(|&b| b == 0).unwrap();
    assert!(bytes[nul..].iter().all(|&b| b == 0));
    String::from_utf8(bytes[..nul].to_vec()).unwrap()
}

#[test]
fn msl_uses_pipeline_slots_entry_shape_and_exact_specialization() {
    let compile = |l: &MoltenVkLayout, spec: &[(u32, u32)]| {
        compile_moltenvk_msl(COMPUTE, ShaderStage::Compute, "main", l, spec).unwrap()
    };
    let first = compile(&layout(), &[]);
    assert_eq!(first.workgroup, Some([4, 2, 1]));
    assert_eq!(first.rewrites, 4);
    let text = source(&first);
    assert!(text.contains(&format!("{}(", first.metal_entry)), "{text}");
    for slot in 0..=2 {
        assert!(text.contains(&format!("[[buffer({slot})]]")), "{text}");
    }
    assert_eq!(first.words, compile(&layout(), &[(11, 7)]).words);
    assert_ne!(first.words, compile(&layout(), &[(11, 0x8000_0123)]).words);
    let mut shifted = layout();
    shifted.buffers.insert(
        0,
        Buffer {
            set: 0,
            binding: 1,
            kind: BufferKind::Uniform,
        },
    );
    let shifted = source(&compile(&shifted, &[]));
    assert!(shifted.contains("[[buffer(3)]]") && !shifted.contains("[[buffer(1)]]"));
}

#[test]
fn msl_declines_incompatible_layouts_and_vertex_reflection() {
    let mut missing = layout();
    missing.buffers.pop();
    let mut push = layout();
    push.push_bytes = 0;
    let mut wrong = layout();
    wrong.buffers[1].kind = BufferKind::Uniform;
    let mut reversed = layout();
    reversed.buffers.reverse();
    for l in [missing, push, wrong, reversed] {
        assert!(matches!(
            compile_moltenvk_msl(COMPUTE, ShaderStage::Compute, "main", &l, &[]),
            Err(Failure::Unsupported(_))
        ));
    }
    assert!(matches!(
        compile_moltenvk_msl(COMPUTE, ShaderStage::Vertex, "main", &layout(), &[]),
        Err(Failure::Unsupported(_))
    ));
}

// Mutate the authored kernel by its SPIR-V IDs. spirv-val (when configured)
// checks both sides, including declaration order, types and decoration rules.
fn edit_kernel(mut edit: impl FnMut(Instruction<'_>, &mut Vec<u32>)) -> Vec<u32> {
    let mut words = COMPUTE[..5].to_vec();
    for inst in instructions(COMPUTE).unwrap() {
        edit(inst, &mut words);
    }
    words
}

#[test]
fn optimizer_checks_actual_function_ids_and_keeps_the_bridge_stage_filter() {
    let all = optimize_module(COMPUTE).unwrap();
    assert_eq!(
        all.words,
        optimize_spirv(COMPUTE, ShaderStage::Compute, "main")
            .unwrap()
            .words
    );
    assert!(optimize_entry(COMPUTE, None, "main").is_err());
    assert!(optimize_spirv(COMPUTE, ShaderStage::Geometry, "main").is_err());

    // Add a second declaration with the same name in a different model,
    // pointing at a non-function. Even selecting the first entry must fail.
    let bad = edit_kernel(|i, out| {
        out.extend_from_slice(i.words);
        if i.op == Some(Op::EntryPoint) {
            out.extend([
                opcode(Op::EntryPoint, 5),
                ExecutionModel::Geometry as u32,
                COMPUTE[3],
                u32::from_le_bytes(*b"main"),
                0,
            ]);
            out[3] += 1;
        }
    });
    assert_eq!(program::entries(&bad).unwrap().len(), 2);
    for model in [ExecutionModel::GLCompute, ExecutionModel::Geometry] {
        assert!(
            matches!(optimize_entry(&bad, Some(model), "main"), Err(Failure::Invalid(e)) if e.contains("missing function"))
        );
    }
    let kernel = edit_kernel(|i, out| {
        let start = out.len();
        out.extend_from_slice(i.words);
        if i.op == Some(Op::EntryPoint) {
            out[start + 1] = ExecutionModel::Kernel as u32;
        }
    });
    assert!(matches!(
        optimize_module(&kernel),
        Err(Failure::Unsupported(_))
    ));
}

#[test]
fn wraps_unsigned_folds_but_leaves_zero_divisors_and_specialization() {
    let words = edit_kernel(|i, out| match (i.op, i.args()) {
        // %18 = 0u, %12 = 1u. Fold 0 - 1 to a fresh UINT_MAX literal.
        (Some(Op::IMul), [6, 17, ..]) => out.extend([opcode(Op::ISub, 5), 6, 17, 18, 12]),
        (Some(Op::UDiv), [6, 40, ..]) => out.extend([opcode(Op::UDiv, 5), 6, 40, 12, 18]),
        _ => out.extend(i.words),
    });
    let out = optimize_spirv(&words, ShaderStage::Compute, "main").unwrap();
    validate(&words);
    validate(&out.words);
    let insts = instructions(&out.words).unwrap();
    let max = insts
        .iter()
        .find(|i| matches!((i.op, i.args()), (Some(Op::Constant), [6, _, u32::MAX])))
        .unwrap()
        .args()[1];
    assert!(insts
        .iter()
        .any(|i| i.op == Some(Op::CopyObject) && i.args() == [6, 17, max]));
    assert!(insts
        .iter()
        .any(|i| i.op == Some(Op::UDiv) && i.args() == [6, 40, 12, 18]));
    assert!(insts
        .iter()
        .any(|i| i.op == Some(Op::IAdd) && i.args() == [6, 56, 54, 55]));
}

#[test]
fn decorations_and_synchronization_survive_and_prevent_direct_msl() {
    let group = COMPUTE[3];
    let semantics = group + 1;
    let mut words = edit_kernel(|i, out| {
        match i.op {
            Some(Op::TypeVoid) => {
                out.extend([opcode(Op::DecorationGroup, 2), group]);
                out.extend([
                    opcode(Op::Decorate, 3),
                    group,
                    spirv::Decoration::RelaxedPrecision as u32,
                ]);
                out.extend([opcode(Op::GroupDecorate, 3), group, 40]);
                out[3] = semantics + 1;
            }
            Some(Op::Function) => out.extend([opcode(Op::Constant, 4), 6, semantics, 0x48]),
            Some(Op::Store) => out.extend([opcode(Op::MemoryBarrier, 3), 12, semantics]),
            _ => {}
        }
        out.extend(i.words);
    });
    let out = optimize_spirv(&words, ShaderStage::Compute, "main").unwrap();
    validate(&words);
    validate(&out.words);
    assert_eq!(out.rewrites, 3);
    let insts = instructions(&out.words).unwrap();
    assert!(insts
        .iter()
        .any(|i| i.op == Some(Op::UDiv) && i.args()[1] == 40));
    let store = insts.iter().position(|i| i.op == Some(Op::Store)).unwrap();
    assert_eq!(
        insts[store - 1].words,
        [opcode(Op::MemoryBarrier, 3), 12, semantics]
    );

    // Isolate the barrier rejection from decoration handling.
    let decoration_start = words
        .iter()
        .position(|&w| w == opcode(Op::DecorationGroup, 2))
        .unwrap();
    words.drain(decoration_start..decoration_start + 8);
    validate(&words);
    let err =
        compile_moltenvk_msl(&words, ShaderStage::Compute, "main", &layout(), &[]).unwrap_err();
    assert!(err.to_string().contains("MemoryBarrier"), "{err}");
}

#[test]
fn rejects_duplicate_specialization_and_conflicting_workgroup_metadata() {
    let err = compile_moltenvk_msl(
        COMPUTE,
        ShaderStage::Compute,
        "main",
        &layout(),
        &[(11, 1), (11, 2)],
    )
    .unwrap_err();
    assert!(matches!(err, Failure::Invalid(_)));
    let conflict = edit_kernel(|i, out| {
        out.extend(i.words);
        if i.op == Some(Op::ExecutionMode) {
            *out.last_mut().unwrap() = 2;
        }
    });
    let err =
        compile_moltenvk_msl(&conflict, ShaderStage::Compute, "main", &layout(), &[]).unwrap_err();
    assert!(err.to_string().contains("WorkgroupSize"), "{err}");
}

#[test]
fn threadgroup_storage_stays_on_the_spirv_path() {
    let base = COMPUTE[3];
    let storage = spirv::StorageClass::Workgroup as u32;
    let words = edit_kernel(|i, out| {
        if i.op == Some(Op::Function) {
            out[3] = base + 3;
            out.extend([opcode(Op::TypePointer, 4), base, storage, 6]);
            out.extend([opcode(Op::Variable, 4), base, base + 1, storage]);
        }
        out.extend(i.words);
        if i.op == Some(Op::Label) {
            out.extend([opcode(Op::Load, 4), 6, base + 2, base + 1]);
        }
    });
    validate(&words);
    let optimized = optimize_spirv(&words, ShaderStage::Compute, "main").unwrap();
    assert!(optimized.rewrites > 0);
    validate(&optimized.words);
    let err =
        compile_moltenvk_msl(&words, ShaderStage::Compute, "main", &layout(), &[]).unwrap_err();
    assert!(matches!(err, Failure::Unsupported(_)), "{err}");
    assert!(err.to_string().contains("threadgroup memory"), "{err}");
}

/// Optional external corpus. Count validator exclusions explicitly. A changed
/// module must still validate for the same Vulkan environment.
#[test]
fn validate_external_vulkan_samples_when_configured() {
    let Some(root) = std::env::var_os("PORT_TEST_VULKAN_SAMPLES") else {
        return;
    };
    let exe =
        std::env::var_os("PORT_TEST_SPIRV_VAL").expect("set PORT_TEST_SPIRV_VAL to spirv-val");
    let validator = || {
        let mut cmd = Command::new(&exe);
        cmd.args(["--target-env", "vulkan1.3"]);
        cmd
    };
    let mut dirs = vec![std::path::PathBuf::from(root)];
    let (mut valid, mut excluded, mut changed, mut rewrites) = (0, 0, 0, 0);
    while let Some(dir) = dirs.pop() {
        for item in std::fs::read_dir(dir).unwrap() {
            let item = item.unwrap();
            let file = item.path();
            if item.file_type().unwrap().is_dir() {
                dirs.push(file);
                continue;
            }
            if file.extension().and_then(|s| s.to_str()) != Some("spv") {
                continue;
            }
            let stage = match file.with_extension("").extension().and_then(|s| s.to_str()) {
                Some("vert") => ShaderStage::Vertex,
                Some("frag") => ShaderStage::Fragment,
                Some("comp") => ShaderStage::Compute,
                _ => continue,
            };
            let check = validator().arg(&file).output().unwrap();
            if !check.status.success() {
                eprintln!(
                    "excluded {} {}",
                    file.display(),
                    String::from_utf8_lossy(&check.stderr)
                        .lines()
                        .next()
                        .unwrap_or_default()
                );
                excluded += 1;
                continue;
            }
            let bytes = std::fs::read(&file).unwrap();
            let words: Vec<_> = bytes
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let out = optimize_spirv(&words, stage, "main")
                .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            valid += 1;
            if out.words == words {
                assert_eq!(out.rewrites, 0);
                continue;
            }
            changed += 1;
            rewrites += out.rewrites;
            let mut child = validator().arg("-").stdin(Stdio::piped()).spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    &out.words
                        .iter()
                        .flat_map(|w| w.to_le_bytes())
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            assert!(
                child.wait().unwrap().success(),
                "invalid optimized {}",
                file.display()
            );
        }
    }
    eprintln!("Vulkan 1.3 vertex, fragment and compute inputs valid={valid} excluded={excluded} changed={changed} rewrites={rewrites}");
    assert!(valid > 0 && changed > 0);
}

#[test]
fn fragment_runs_checked_binary_cleanup_and_shared_translation() {
    let words = fragment::FRAGMENT;
    validate(words);
    let out = optimize_spirv(words, ShaderStage::Fragment, "main").unwrap();
    validate(&out.words);
    assert_eq!(out.rewrites, 2);
    let compile = |red| {
        compile_moltenvk_msl(
            words,
            ShaderStage::Fragment,
            "main",
            &MoltenVkLayout::default(),
            &[(3, red)],
        )
        .unwrap()
    };
    let msl = compile(4);
    assert_eq!((msl.removed_nops, msl.removed_dead_instructions), (1, 1));
    assert_eq!(msl.workgroup, None);
    assert!(source(&msl).contains("[[color(0)]]"));
    assert_ne!(msl.words, compile(1).words);
}

#[test]
fn reuses_local_load_only_without_escape_memory_operands_or_intervening_write() {
    let base = COMPUTE[3];
    let ptr_ty = base;
    let var = base + 1;
    let first = base + 2;
    let second = base + 3;
    let function = spirv::StorageClass::Function as u32;
    for (between, volatile, reused) in [
        (vec![], false, true),
        (vec![opcode(Op::Store, 3), var, 18], false, false),
        (
            vec![opcode(Op::CopyObject, 4), ptr_ty, base + 4, var],
            false,
            false,
        ),
        (vec![], true, false),
    ] {
        let words = edit_kernel(|i, out| {
            if i.op == Some(Op::Function) {
                out[3] = base + 5;
                out.extend([opcode(Op::TypePointer, 4), ptr_ty, function, 6]);
            }
            out.extend(i.words);
            if i.op == Some(Op::Label) {
                out.extend([opcode(Op::Variable, 4), ptr_ty, var, function]);
                out.extend([opcode(Op::Store, 3), var, 12]);
                out.extend([opcode(Op::Load, 4), 6, first, var]);
                out.extend(&between);
                if volatile {
                    out.extend([opcode(Op::Load, 5), 6, second, var, 1]);
                } else {
                    out.extend([opcode(Op::Load, 4), 6, second, var]);
                }
            }
        });
        validate(&words);
        let result = optimize_spirv(&words, ShaderStage::Compute, "main").unwrap();
        validate(&result.words);
        assert_eq!(result.rewrites, 4 + usize::from(reused));
        let copied = instructions(&result.words)
            .unwrap()
            .iter()
            .any(|i| i.op == Some(Op::CopyObject) && i.args() == [6, second, first]);
        assert_eq!(copied, reused);
    }
}

#[test]
fn direct_f32_specialization_declines_payloads_the_driver_might_canonicalize() {
    let ty = COMPUTE[3];
    let id = ty + 1;
    let words = edit_kernel(|i, out| {
        if i.op == Some(Op::TypeVoid) {
            out[3] = id + 1;
            out.extend([
                opcode(Op::Decorate, 4),
                id,
                spirv::Decoration::SpecId as u32,
                99,
            ]);
        }
        if i.op == Some(Op::Function) {
            out.extend([opcode(Op::TypeFloat, 3), ty, 32]);
            out.extend([opcode(Op::SpecConstant, 4), ty, id, 1.0f32.to_bits()]);
        }
        out.extend(i.words);
    });
    validate(&words);
    let compile = |bits| {
        compile_moltenvk_msl(
            &words,
            ShaderStage::Compute,
            "main",
            &layout(),
            &[(99, bits)],
        )
    };
    compile(2.5f32.to_bits()).unwrap();
    for bits in [0x8000_0000, 1, 0x7f80_0000, 0x7fc0_0123] {
        assert!(matches!(compile(bits), Err(Failure::Unsupported(_))));
    }
}
