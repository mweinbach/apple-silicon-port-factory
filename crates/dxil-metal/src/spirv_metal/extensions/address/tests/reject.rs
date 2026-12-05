//! Separate valid inputs whose effects are unsupported from malformed inputs.
//! The optional validator test checks the former against the Vulkan environment.

use super::*;
use spirv::MemoryAccess as M;

fn replace(
    mut words: Vec<u32>,
    op: Op,
    prefix: &[u32],
    replacement: Option<(Op, &[u32])>,
) -> Vec<u32> {
    let (at, len) = instructions(&words)
        .find(|(_, o, w)| *o == Some(op) && w[1..].starts_with(prefix))
        .map(|(at, _, w)| (at, w.len()))
        .expect("fixture instruction");
    let mut new = Vec::new();
    if let Some((op, args)) = replacement {
        push(&mut new, op, args);
    }
    words.splice(at..at + len, new);
    words
}

fn reject(words: &[u32], expected: &str) {
    let error = translated(words, &ShaderOptions::default())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(expected),
        "expected {expected:?} in {error:?}"
    );
}

fn change_load(mask: &[u32]) -> Vec<u32> {
    let mut args = vec![3, 33, 31];
    args.extend_from_slice(mask);
    replace(
        fixtures::alias(),
        Op::Load,
        &[3, 33],
        Some((Op::Load, &args)),
    )
}

pub(super) fn volatile() -> Vec<u32> {
    change_load(&[(M::ALIGNED | M::VOLATILE).bits(), 4])
}

pub(super) fn atomic() -> Vec<u32> {
    replace(
        fixtures::alias(),
        Op::Store,
        &[60],
        Some((Op::AtomicStore, &[60, 7, 6, 52])),
    )
}

pub(super) fn copy() -> Vec<u32> {
    let a = M::ALIGNED.bits();
    replace(
        fixtures::alias(),
        Op::Store,
        &[60],
        Some((Op::CopyMemory, &[60, 43, a, 4, a, 4])),
    )
}

#[test]
fn unsupported_effects_are_declined_before_address_erasure() {
    reject(&volatile(), "memory access mask");
    reject(&atomic(), "physical atomic");
    reject(&copy(), "physical memory copy");
    let hinted = change_load(&[(M::ALIGNED | M::NONTEMPORAL).bits(), 4]);
    let a = translated(&hinted, &ShaderOptions::default()).unwrap();
    assert_eq!(contract(&a).accesses[0].alignment, 4);
}

#[test]
fn alignment_and_memory_model_must_be_explicit() {
    reject(&change_load(&[]), "needs exactly Aligned");
    reject(
        &change_load(&[M::ALIGNED.bits(), 4, 1]),
        "needs exactly Aligned",
    );
    for n in [0, 1, 2, 3, 12] {
        reject(&change_load(&[M::ALIGNED.bits(), n]), "align");
    }
    let missing = replace(fixtures::alias(), Op::Capability, &[CAP], None);
    reject(&missing, "missing address capability");
    for model in [[0, 1], [MODEL, spirv::MemoryModel::Vulkan as u32]] {
        let wrong = replace(
            fixtures::alias(),
            Op::MemoryModel,
            &[],
            Some((Op::MemoryModel, &model)),
        );
        reject(&wrong, "PhysicalStorageBuffer64 GLSL450");
    }
}

#[test]
fn erased_types_cannot_hide_pointer_mismatches() {
    for (op, prefix, new, message) in [
        (
            Op::ConvertPtrToU,
            &[4, 47][..],
            &[3, 47, 46][..],
            "64-bit unsigned",
        ),
        (
            Op::ConvertUToPtr,
            &[10, 46],
            &[10, 46, 7],
            "64-bit unsigned",
        ),
        (
            Op::Load,
            &[10, 60],
            &[4, 60, 59, 2, 8],
            "load/store type mismatch",
        ),
        (
            Op::Store,
            &[59],
            &[59, 47, 2, 8],
            "load/store type mismatch",
        ),
        (
            Op::PtrAccessChain,
            &[10, 43],
            &[21, 43, 42, 17],
            "access chain result",
        ),
        (
            Op::FunctionCall,
            &[3, 51],
            &[3, 51, 30, 47],
            "expected value",
        ),
        (Op::FunctionParameter, &[10, 31], &[4, 31], "signature"),
        (
            Op::Decorate,
            &[31],
            &[31, D::RestrictPointer as u32],
            "pointer holder",
        ),
    ] {
        reject(
            &replace(fixtures::alias(), op, prefix, Some((op, new))),
            message,
        );
    }
    let forward = replace(
        fixtures::linked(8),
        Op::TypeForwardPointer,
        &[],
        Some((Op::TypeForwardPointer, &[127, PHYSICAL])),
    );
    reject(&forward, "unresolved physical forward");
}

#[test]
fn require_layout_evidence_and_check_aggregate_limits() {
    let no_stride = replace(
        fixtures::alias(),
        Op::Decorate,
        &[10, D::ArrayStride as u32],
        None,
    );
    reject(&no_stride, "ArrayStride");
    let missing = replace(
        fixtures::packed(),
        Op::MemberDecorate,
        &[13, 1, D::Offset as u32],
        None,
    );
    reject(&missing, "missing Offset");
    let major = replace(
        fixtures::packed(),
        Op::MemberDecorate,
        &[15, 0, D::MatrixStride as u32],
        None,
    );
    reject(&major, "incomplete matrix");
    let overlap = replace(
        fixtures::packed(),
        Op::MemberDecorate,
        &[13, 1],
        Some((Op::MemberDecorate, &[13, 1, D::Offset as u32, 8])),
    );
    reject(&overlap, "overlapping");
    let short = replace(
        fixtures::packed(),
        Op::MemberDecorate,
        &[16, 0, D::MatrixStride as u32],
        Some((Op::MemberDecorate, &[16, 0, D::MatrixStride as u32, 8])),
    );
    reject(&short, "short MatrixStride");
    // The ordinary push array is handled by the common MSL writer. A stride
    // of 16 must never silently become the size of a single ulong.
    reject(&fixtures::linked(16), "stride");
    for n in [0.25, -1., 4096., f64::NAN] {
        let options = ShaderOptions {
            constants: [("7".into(), n)].into(),
            ..Default::default()
        };
        assert!(translated(&fixtures::packed(), &options).is_err());
    }
}

#[test]
fn reserve_intrinsic_identity_and_obey_destination_limits() {
    let mut args = vec![30];
    args.extend(string_words("pfPhysicalIntrinsic128x"));
    let collision = replace(
        fixtures::alias(),
        Op::Decorate,
        &[10],
        Some((Op::Name, &args)),
    );
    reject(&collision, "reserved physical intrinsic names");
    let mut full = fixtures::alias();
    full[3] = MAX_ID_BOUND;
    reject(&full, "no SPIR-V IDs left");
    let mut options = ShaderOptions::default();
    options
        .capabilities
        .remove(ShaderCapabilities::SHADER_INT64);
    assert!(translated(&fixtures::fragment(), &options).is_err());
}

#[test]
fn untrusted_contract_and_concrete_range_checks() {
    let a = contract(&translated(&fixtures::linked(8), &ShaderOptions::default()).unwrap());
    let load = &a.accesses[0];
    assert_eq!(load.checked_address(0x1004, 28, 4).unwrap(), 0x1008);
    for (base, length, offset) in [
        (0, 32, 0),
        (8, 23, 0),
        (8, 32, 4),
        (8, 32, 16),
        (8, 32, u64::MAX),
        (u64::MAX - 7, 24, 0),
    ] {
        assert!(load.checked_address(base, length, offset).is_err());
    }
    for (field, value) in [
        ("/representation", serde_json::json!("host_pointer")),
        ("/residency", serde_json::json!("none")),
        ("/accesses/0/alignment", serde_json::json!(3)),
        ("/accesses/0/lanes/0/kind", serde_json::json!("unknown")),
        ("/accesses/0/lanes/1/offset", serde_json::json!(4)),
        (
            "/accesses/0/lanes/3/offset",
            serde_json::json!(u64::MAX - 7),
        ),
        ("/accesses/1/lanes", serde_json::json!([])),
    ] {
        let mut json = serde_json::to_value(&a).unwrap();
        *json.pointer_mut(field).unwrap() = value;
        assert!(
            AddressRequirements::parse(&json.to_string()).is_err(),
            "{field}"
        );
    }
    let mut json = serde_json::to_value(&a).unwrap();
    json["accesses"][0]["other"] = true.into();
    assert!(AddressRequirements::parse(&json.to_string()).is_err());
}
