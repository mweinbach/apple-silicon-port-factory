//! Bounds in whole words for ordinary compute loads from structured SRV tables.
//! Each lane still has its own check, including in a partial final record.
use super::{Binding, Kind, Plan, ResourceAccess};
use crate::native_dxil::{ir::*, memory, Optimization};
use crate::DescriptorRangeType;
use std::{collections::BTreeMap, fmt::Write};

mod static_fields;

#[derive(Clone, Copy)]
pub(in crate::native_dxil) struct StructuredWords {
    stride: u32,
    field: u32,
    static_first: Option<u32>,
    direct_index: bool,
}

/// Return the singleton access index `< 64` for per-access `pf_spec_non_null` /
/// `pf_spec_null` specialization masks, or `None` when the access is indexed,
/// guarded, or exceeds the 64-bit mask width.
pub(in crate::native_dxil) fn spec_access_bit(plan: &Plan, r: &ResourceAccess) -> Option<u32> {
    if !plan.function_constants
        || r.count != Some(1)
        || r.index_value.is_some()
        || r.guarded_index()
        || r.guarded_heap()
        || !matches!(r.binding, Binding::Table { .. } | Binding::Root { .. })
    {
        return None;
    }
    plan.access
        .iter()
        .position(|a| std::ptr::eq(a, r))
        .and_then(|idx| (idx < 64).then_some(idx as u32))
}

/// True when `r` may drop its byte/record bounds checks under
/// `PF_SPEC_UNCHECKED_BUFFERS` once non-null is established (matching MSC's
/// `irc.compat.bounds_checking = 0`).
pub(in crate::native_dxil) fn allow_unchecked_bounds(plan: &Plan, r: &ResourceAccess) -> bool {
    plan.compat
        && plan.function_constants
        && (matches!(r.class, DescriptorRangeType::Srv | DescriptorRangeType::Uav)
            || (plan.compat_fast
                && r.class == DescriptorRangeType::Cbv
                && matches!(
                    r.binding,
                    Binding::Table { .. } | Binding::Root { .. } | Binding::Heap { .. }
                )))
        && !r.guarded_raw
        && !r.guarded_index()
        && !r.guarded_heap()
        && !r.atomic
        && !r.counter
        && !r.raster_ordered
}

/// Return the MSL predicate proving `p` is non-null for `r`, using the
/// matching `pf_spec_flags` specialization bit, per-access `pf_spec_non_null` /
/// `pf_spec_null` bitmasks (and `!pf_exclude{g}` for inactive-guarded SRVs)
/// when `r` is a singleton table/root binding (or any non-guarded table/root/heap
/// binding under `Profile::Compat`).
pub(in crate::native_dxil) fn non_null_expr(plan: &Plan, r: &ResourceAccess) -> String {
    let eligible_binding = if plan.compat_fast {
        !r.guarded_index()
            && !r.guarded_heap()
            && matches!(
                r.binding,
                Binding::Table { .. } | Binding::Root { .. } | Binding::Heap { .. }
            )
    } else {
        r.count == Some(1)
            && r.index_value.is_none()
            && !r.guarded_index()
            && !r.guarded_heap()
            && matches!(r.binding, Binding::Table { .. } | Binding::Root { .. })
    };
    if plan.function_constants && eligible_binding {
        let bit = match r.class {
            DescriptorRangeType::Srv => Some(crate::native_dxil::PF_SPEC_SRV_NON_NULL),
            DescriptorRangeType::Cbv => Some(crate::native_dxil::PF_SPEC_CBV_IN_BOUNDS),
            DescriptorRangeType::Uav => Some(crate::native_dxil::PF_SPEC_UAV_NON_NULL),
            DescriptorRangeType::Sampler => None,
        };
        if let Some(bit) = bit {
            let fc = crate::native_dxil::PF_SPEC_FLAGS_FC_NAME;
            let nn = crate::native_dxil::PF_SPEC_NON_NULL_FC_NAME;
            let kn = crate::native_dxil::PF_SPEC_NULL_FC_NAME;
            let idx = spec_access_bit(plan, r);
            let known_non_null = match (r.class == DescriptorRangeType::Srv, r.inactive, idx) {
                (true, Some(g), Some(i)) => format!(
                    "(({fc} & {bit}u) != 0u && !pf_exclude{}) || (({nn} & (1ul << {i})) != 0ul && !pf_exclude{})",
                    g.group, g.group
                ),
                (true, Some(g), None) => format!("(({fc} & {bit}u) != 0u && !pf_exclude{})", g.group),
                (_, _, Some(i)) => format!("({fc} & {bit}u) != 0u || ({nn} & (1ul << {i})) != 0ul"),
                (_, _, None) => format!("({fc} & {bit}u) != 0u"),
            };
            return match idx {
                Some(i) => format!("({kn} & (1ul << {i})) == 0ul && ({known_non_null} || p != nullptr)"),
                None => format!("{known_non_null} || p != nullptr"),
            };
        }
    }
    "p != nullptr".to_owned()
}

fn eligible(plan: &Plan, r: &ResourceAccess) -> bool {
    r.class == DescriptorRangeType::Srv
        && matches!(r.binding, Binding::Table { offset, .. } if offset % 4 == 0)
        && r.index_value.is_none()
        && r.count == Some(1)
        && r.read
        && !r.write
        && !r.counter
        && !r.atomic
        && !r.globally_coherent
        && !r.raster_ordered
        && !r.guarded_index()
        && (r.inactive.is_none() || plan.compat)
        && !memory::atomic::may_alias_for(&plan.access, r, plan.compat)
}

impl StructuredWords {
    fn layout(stride: u32, field: u32, mask: u32) -> Option<Self> {
        if !(4..=2048).contains(&stride)
            || stride % 4 != 0
            || field % 4 != 0
            || !(1..=15).contains(&mask)
            || field.checked_add((mask.ilog2() + 1) * 4)? > stride
        {
            return None;
        }
        Some(Self {
            stride: stride / 4,
            field: field / 4,
            static_first: None,
            direct_index: false,
        })
    }

    pub(in crate::native_dxil) fn derive(
        ir: &Shader,
        plan: &Plan,
        changes: &mut Vec<Optimization>,
    ) -> BTreeMap<Id, Self> {
        let mut sites = BTreeMap::new();
        if ir.disable_optimizations {
            return sites;
        }
        for i in ir.blocks.iter().flat_map(|block| &block.code) {
            let (
                Op::Dx {
                    opcode: 68 | 139, ..
                },
                Some(id),
            ) = (&i.op, i.result)
            else {
                continue;
            };
            let r = &plan.access[plan.handles[&i.args[0]]];
            let Kind::Structured { stride } = r.kind else {
                continue;
            };
            let (Some(&mask), Ok(field)) = (plan.load_lanes.get(&id), ir.uint(i.args[2])) else {
                continue;
            };
            let Some(words) = Self::layout(stride, field, mask) else {
                continue;
            };
            if !eligible(plan, r) {
                continue;
            }
            sites.insert(id, words);
            changes.push(Optimization::inst(
                "structured_words",
                i,
                "check each aligned word against the table byte limit without widening the index",
            ));
        }
        sites
    }

    // Table byte counts fit in 32 bits, so a complete word must have
    // index < 2^30. Cap the record index at the first impossible record
    // before multiplying. Its final lane is below 2^30 + 2 * 512 words.
    // Thus even UINT_MAX cannot wrap to a valid address.
    fn cap(self) -> u32 {
        (1u32 << 30).div_ceil(self.stride)
    }

    pub(super) fn stride_bytes(self) -> u32 {
        self.stride * 4
    }

    pub(super) fn field_bytes(self) -> u32 {
        self.field * 4
    }

    /// Begin a fast path for a group of fields from the same record.
    /// The furthest requested word is inside the proven stride. Only
    /// form the record pointer after validating the entire requested span.
    pub(super) fn begin_record(
        self,
        s: &mut String,
        index: &str,
        end: u32,
        non_null: &str,
        unchecked: bool,
        ptr_space: &str,
    ) {
        debug_assert!((1..=self.stride).contains(&end));
        if unchecked {
            let fc = crate::native_dxil::PF_SPEC_FLAGS_FC_NAME;
            let bit = crate::native_dxil::PF_SPEC_UNCHECKED_BUFFERS;
            writeln!(
                s,
                "    uint pf_record = ((({fc} & {bit}u) != 0u) ? ({index}) : min({index}, {}u)) * {}u;
    uint pf_words = uint(size) >> 2;
    if (({non_null}) & ((({fc} & {bit}u) != 0u) || pf_record + {end}u <= pf_words)) {{
      {ptr_space} uint* pf_start = p + pf_record;",
                self.cap(),
                self.stride,
            )
            .unwrap();
        } else {
            writeln!(
                s,
                "    uint pf_record = min({index}, {}u) * {}u;
    uint pf_words = uint(size) >> 2;
    if (({non_null}) & (pf_record + {end}u <= pf_words)) {{
      {ptr_space} uint* pf_start = p + pf_record;",
                self.cap(),
                self.stride,
            )
            .unwrap();
        }
    }

    pub(super) fn checked(self, ir: &Shader, plan: &Plan, i: &Inst) -> bool {
        let Some(id) = i.result else { return false };
        let Some(r) = i
            .args
            .first()
            .and_then(|h| plan.handles.get(h))
            .and_then(|&key| plan.access.get(key))
        else {
            return false;
        };
        let Kind::Structured { stride } = r.kind else {
            return false;
        };
        let (Some(&mask), Some(field)) = (
            plan.load_lanes.get(&id),
            i.args.get(2).and_then(|&v| ir.uint(v).ok()),
        ) else {
            return false;
        };
        !ir.disable_optimizations
            && crate::native_dxil::wave::is_compute(ir)
            && matches!(
                i.op,
                Op::Dx {
                    opcode: 68 | 139,
                    ..
                }
            )
            && plan.inactive_tests.is_empty()
            && self.static_first.is_none()
            && eligible(plan, r)
            && !plan.prepared_reads.contains(&id)
            && !plan.memory.omitted_value(id)
            && Self::layout(stride, field, mask)
                .is_some_and(|layout| layout.stride == self.stride && layout.field == self.field)
    }

    pub(super) fn mark_single(&mut self) -> bool {
        self.direct_index = self.stride == 1 && self.field == 0;
        self.direct_index
    }

    /// For s = 2^k words and 1 <= end <= s, i*s + end <= words
    /// iff i < ((words + s - end) >> k). The bias is at most 511
    /// and words <= 2^30-1. Shift only on success. Keep the original
    /// capped base on failure, including null and wrapped byte indices.
    pub(super) fn begin_indexed(
        self,
        s: &mut String,
        fallback: &mut String,
        index: &str,
        end: u32,
        non_null: &str,
        unchecked: bool,
        ptr_space: &str,
    ) -> super::Result<()> {
        if self.stride <= 1 || !self.stride.is_power_of_two() || !(1..=self.stride).contains(&end) {
            return Err(super::invalid("invalid structured SRV index limit"));
        }
        let shift = self.stride.ilog2();
        let limit = if self.stride == end {
            format!("(uint(size) >> {})", shift + 2)
        } else {
            format!("((pf_words + {}u) >> {shift})", self.stride - end)
        };
        let in_bounds = if unchecked {
            format!(
                "(({} & {}u) != 0u) || {index} < {limit}",
                crate::native_dxil::PF_SPEC_FLAGS_FC_NAME,
                crate::native_dxil::PF_SPEC_UNCHECKED_BUFFERS
            )
        } else {
            format!("{index} < {limit}")
        };
        writeln!(
            s,
            "    uint pf_words = uint(size) >> 2;
    if (({non_null}) & ({in_bounds})) {{
      {ptr_space} uint* pf_start = p + ({index} << {shift});"
        )
        .unwrap();
        writeln!(
            fallback,
            "      uint pf_record = min({index}, {}u) * {}u;",
            self.cap(),
            self.stride
        )
        .unwrap();
        Ok(())
    }

    pub(super) fn base(
        self,
        s: &mut String,
        index: &str,
        ir: &Shader,
        plan: &Plan,
        i: &Inst,
        unchecked: bool,
    ) -> super::Result<()> {
        if self.direct_index {
            if self.stride != 1 || self.field != 0 || !self.checked(ir, plan, i) {
                return Err(super::invalid("lost single-word SRV index proof"));
            }
            // Only lane zero can be live. Its existing guard i < words
            // excludes all impossible indices before address formation.
            writeln!(s, "    uint pf_base = {index};").unwrap();
            return Ok(());
        }
        if unchecked {
            let fc = crate::native_dxil::PF_SPEC_FLAGS_FC_NAME;
            let bit = crate::native_dxil::PF_SPEC_UNCHECKED_BUFFERS;
            writeln!(
                s,
                "    uint pf_base = ((({fc} & {bit}u) != 0u) ? ({index}) : min({index}, {}u)) * {}u + {}u;",
                self.cap(),
                self.stride,
                self.field
            )
            .unwrap();
        } else {
            writeln!(
                s,
                "    uint pf_base = min({index}, {}u) * {}u + {}u;",
                self.cap(),
                self.stride,
                self.field
            )
            .unwrap();
        }
        Ok(())
    }

    pub(super) fn load(self, lane: u32, non_null: &str, unchecked: bool) -> String {
        // Count full words only. Form the actual pointer only in the
        // successful arm of the conditional, just like pf_load.
        let word = format!("(pf_base + {lane}u)");
        if unchecked {
            let fc = crate::native_dxil::PF_SPEC_FLAGS_FC_NAME;
            let bit = crate::native_dxil::PF_SPEC_UNCHECKED_BUFFERS;
            format!(
                "((({non_null}) & ((({fc} & {bit}u) != 0u) || ({word} < (uint(size) >> 2)))) ? p[{word}] : 0u)"
            )
        } else {
            format!("((({non_null}) & ({word} < (uint(size) >> 2))) ? p[{word}] : 0u)")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_aligned_fields_fit() {
        for args in [
            (0, 0, 1),
            (6, 0, 1),
            (2052, 0, 1),
            (8, 2, 1),
            (8, 0, 0),
            (8, 0, 16),
            (8, 0, 5),
            (8, 8, 1),
            (16, u32::MAX - 3, 1),
            (16, 4, 9),
        ] {
            assert!(StructuredWords::layout(args.0, args.1, args.2).is_none());
        }
        assert!(StructuredWords::layout(20, 4, 9).is_some());
    }

    #[test]
    fn compare_word_bounds_with_full_width_byte_addresses() {
        for stride in (4..=2048u32).step_by(4) {
            for field in [0, stride - 4] {
                let lanes = ((stride - field) / 4).min(4);
                let words = StructuredWords::layout(stride, field, (1 << lanes) - 1).unwrap();
                let cap = words.cap();
                for index in [0, 1, cap - 1, cap, cap + 1, u32::MAX / stride + 1, u32::MAX] {
                    let end = index
                        .min(cap)
                        .checked_mul(words.stride)
                        .unwrap()
                        .checked_add(words.stride)
                        .unwrap();
                    let end_bytes = (u64::from(index) + 1) * u64::from(stride);
                    for limit in [0, stride - 1, stride, u32::MAX] {
                        assert_eq!(end <= limit >> 2, end_bytes <= u64::from(limit));
                    }
                    for lane in 0..lanes {
                        let word = index
                            .min(cap)
                            .checked_mul(words.stride)
                            .unwrap()
                            .checked_add(words.field + lane)
                            .unwrap();
                        let byte =
                            u64::from(index) * u64::from(stride) + u64::from(field + lane * 4);
                        let edge = byte.min(u64::from(u32::MAX - 4)) as u32;
                        for size in [0, 3, 4, edge, edge + 3, edge + 4, u32::MAX] {
                            let valid = byte + 4 <= u64::from(size);
                            assert_eq!(word < size >> 2, valid);
                            if valid {
                                assert_eq!(u64::from(word) * 4, byte);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn complete_and_projected_index_limits_match_byte_extents() {
        for k in 1..=9 {
            let stride = 1u32 << k;
            let proof = StructuredWords::layout(4 * stride, 0, 1).unwrap();
            for end in 1..=stride {
                let (mut fast, mut slow) = (String::new(), String::new());
                proof
                    .begin_indexed(&mut fast, &mut slow, "i", end, "p != nullptr", false, "constant")
                    .unwrap();
                let condition = if end == stride {
                    format!("i < (uint(size) >> {})", k + 2)
                } else {
                    format!("i < ((pf_words + {}u) >> {k})", stride - end)
                };
                assert!(fast.contains(&condition) && !fast.contains("min("));
                assert!(fast.find("p != nullptr").unwrap() < fast.find("p + (i <<").unwrap());
                assert!(slow.contains("pf_record = min(i,"));
                for i in [0, 1, proof.cap() - 1, proof.cap(), u32::MAX] {
                    let bytes = (u64::from(i) * u64::from(stride) + u64::from(end)) * 4;
                    let edge = bytes.min(u64::from(u32::MAX)) as u32;
                    for size in [0, 3, edge - 1, edge, u32::MAX] {
                        let limit = ((size >> 2) + (stride - end)) >> k;
                        assert_eq!(i < limit, bytes <= u64::from(size));
                    }
                }
            }
        }
        for (stride, end) in [(1, 1), (3, 2), (4, 0), (4, 5)] {
            let proof = StructuredWords::layout(4 * stride, 0, 1).unwrap();
            assert!(proof
                .begin_indexed(&mut String::new(), &mut String::new(), "i", end, "p != nullptr", false, "constant")
                .is_err());
        }
    }
}
