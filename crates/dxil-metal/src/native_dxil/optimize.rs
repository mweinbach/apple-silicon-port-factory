//! Optional transformations over verified SSA. Instruction result IDs and
//! source positions are stable. Nothing speculates loads or changes the order
//! of effects. New stage, subgroup and memory opcodes are effectful by default.
use super::{bindings::Plan, cfg, invalid, ir::*, verify, Result};
use crate::RootSignature;
use std::collections::BTreeMap;

mod adjacent_tests;
mod bounded;
mod coordinates;
mod direct_phi_edges;
mod exit_tails;
pub(super) use exit_tails::independent_exits;
pub(super) use exit_tails::rotate::Rotation;
mod guarded_floors;
mod guarded_roots;
mod octahedral;
mod identities;
mod joined_arithmetic;
mod loop_values;
pub(super) use loop_values::LoopValues;
mod observed;
mod observed_halves;
pub(super) use observed_halves::ObservedHalves;
mod pixel_outputs;
mod ratio_residuals;
mod repeated_saturates;
mod repeated_diamonds;
pub(super) mod repeated_texels;
mod threaded_joins;
mod wave_predicates;
pub(super) use coordinates::{derive as coordinate_bounds, CoordinateCast};
pub(super) use guarded_floors::GuardedFloors;

/// Passes run in field order. Repeated rounds expose simplifications after
/// constant branches and phi edges disappear. Each changed pass is verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Passes {
    /// Share a selected scalar difference with the next identical conditional.
    pub repeated_saturates: bool,
    /// Share conditional scalar expressions that always run again at the join.
    pub repeated_diamonds: bool,
    /// Reuse identical fixed SRV reads dominated by a checked TextureLoad.
    pub repeated_texels: bool,
    /// Group two fast ratios before subtracting their sum from one.
    pub ratio_residuals: bool,
    /// Fold WaveGetLaneCount under the final compute pipeline width check.
    pub checked_wave_width: bool,
    /// Reuse the same compute branch decision on both sides of a phi-only join.
    pub threaded_joins: bool,
    /// Factor private scalar trees shared by the incoming arms of a join.
    pub shared_exit_tails: bool,
    pub simplify: bool,
    /// Fold compute predicates implied by a vote of the same active lanes.
    pub wave_predicates: bool,
    /// Eliminate inverse bit operations and redundant saturation without reassociation.
    pub scalar_identities: bool,
    /// Use precise Metal saturation for surviving scalar clamps.
    pub native_saturate: bool,
    /// Use an ordered zero guard and one upper bound for precise saturation.
    pub ordered_saturate: bool,
    /// Drop redundant upper bounds on the matching false branch.
    pub bounded_saturates: bool,
    /// Use native float min/max when a literal excludes zero, denormals and NaNs.
    pub normal_bounds: bool,
    /// Use numeric extrema only when every result use loses zero signs and NaN bits.
    pub observed_extrema: bool,
    /// Lower the positive-only input of a square root to a numeric zero floor.
    pub positive_roots: bool,
    /// Use a numeric zero floor, then cap the nonnegative encoding.
    pub numeric_saturate: bool,
    /// Reuse a dominating scale in a falling saturated ramp.
    pub falling_ramps: bool,
    /// Lower unordered inequalities as the complement of a single ordered test.
    pub complement_comparisons: bool,
    /// Widen finite legacy half operands in hardware on compute stages.
    pub half_widen: bool,
    /// Repair exponent-31 bits after finite widening when half_widen is enabled.
    pub half_carry: bool,
    /// Use finite widening with exponent repair on ordinary graphics stages.
    pub draw_half_carry: bool,
    /// Widen both halves of one draw word using a single packed repair.
    pub draw_half_pairs: bool,
    /// Quiet NaNs only when both widened lanes discard their payloads.
    pub quiet_draw_pairs: bool,
    /// Export complete lane-local mesh vertices without shared staging.
    pub direct_mesh_export: bool,
    /// Use native half conversion on compute chains that discard NaN bits.
    pub observed_halves: bool,
    pub prune_control_flow: bool,
    /// Compute equivalent terminal pixel arms once, selecting only differing stores.
    pub shared_pixel_outputs: bool,
    /// Choose a full RGBA target with one conditional vector expression.
    pub output_vectors: bool,
    /// Move a positive-zero bypass before a scalar square root.
    pub guarded_roots: bool,
    /// Use signed minima for exact, split octahedral coordinate folds.
    pub octahedral_coordinates: bool,
    /// Move a matching scalar operation from two arms to their join.
    pub joined_arithmetic: bool,
    /// Combine short scalar conditions with a common exit and identical incoming values.
    pub adjacent_tests: bool,
    /// Bypass empty jumps on the incoming edges of a parallel copy.
    pub direct_phi_edges: bool,
    /// Shorten live ranges by grouping single-entry regions at emission.
    pub group_guards: bool,
    /// Emit single-predecessor intervals on their incoming edge in a checked compute loop.
    pub branch_regions: bool,
    /// Seed dominated bypasses and enclose single-owner arithmetic exits.
    pub nested_branches: bool,
    /// Emit direct transfers in independent innermost compute loops.
    pub direct_loop_exits: bool,
    /// Take one exit snapshot for matching header and latch values.
    pub carried_exits: bool,
    /// Share a scalar projection across equivalent early and ordinary loop exits.
    pub rotated_exits: bool,
    /// Vote on ordered descriptor failures once per independent iteration.
    pub quad_read_loops: bool,
    /// Use one quad reduction to select fault, exit or another iteration.
    pub iteration_vote: bool,
    /// Join a quad loop's matching exit and back-edge assignments.
    pub latch_copies: bool,
    /// Share a structured SRV element guard across fixed fragment fields or
    /// across compute fields with the bounded structured_words proof.
    pub record_reads: bool,
    /// Emit independent fragment loops after all derivative and quad votes.
    pub fragment_tail: bool,
    /// Bound bypasses in the fragment schedule at proven mandatory joins.
    pub fragment_joins: bool,
    /// Initialize exit values at the branch around a nested fragment loop.
    pub loop_defaults: bool,
    /// Share packed-texture fallback code in repeated plane samples.
    pub share_filters: bool,
    /// Share the full filter above repeated explicit 2D mip fallbacks.
    pub share_levels: bool,
    /// Select the primary mip before issuing a shared 2D fetch.
    pub primary_mip: bool,
    /// Inline a proven endpoint fetch for shared explicit levels.
    pub level_endpoints: bool,
    /// Check the texture and select a fixed sampler in a shared filter.
    pub shared_sample_guards: bool,
    /// Reuse the same short line on the two neighboring linear mips.
    pub linear_mip_pairs: bool,
    /// Simplify midpoint and interior mip interpolation on proven short lines.
    pub line_blends: bool,
    /// Clamp full-range short-line levels with upper-first numeric extrema.
    pub line_extrema: bool,
    /// Share the normalized axes of equal 2D gradients in a single block.
    pub shared_footprints: bool,
    /// Carry an explicit gradient plan from the sole predecessor.
    pub footprint_edges: bool,
    /// Use one helper when two or more distinct gradient plans are built.
    pub outline_footprints: bool,
    /// Pack the two bounded exponents of an admitted shared gradient plan.
    pub compact_footprints: bool,
    /// Share the normalized ellipse calculation between full and planned filters.
    pub shared_ellipse: bool,
    /// Use known input bounds to normalize the principal gradient direction.
    pub bounded_ellipse: bool,
    /// Use one short sampling body when both gradient wrappers are present.
    pub shared_line_samples: bool,
    /// Resolve an explicit first or last level after the shared null check.
    pub guarded_endpoints: bool,
    /// Outline the full sampling operation for repeated explicit 2D gradients.
    pub share_gradients: bool,
    /// Keep short lines inline in a shared 2D gradient, outline the general loop.
    pub short_gradient_lines: bool,
    /// Reuse a single packed 2D tap across explicit levels and gradient lines.
    pub packed_taps: bool,
    /// Simplify checked float-to-uint conversions with proven texture bounds.
    pub coordinate_casts: bool,
    /// Elide integer clamps only when the same checked texture dimension bounds them.
    pub coordinate_clamps: bool,
    /// Omit the exceptional-input guard for proven finite fractional parts.
    pub coordinate_fractions: bool,
    /// Numeric extrema for bounded mip levels with no observable float use.
    pub mip_extrema: bool,
    /// Read immutable fragment root constants through checked constant pointers.
    pub constant_cbv: bool,
    /// Retain repeated components of a static entry CBV load.
    pub entry_words: bool,
    /// Share the null-address selection across static bounded CBV words.
    pub constant_rows: bool,
    /// Predicate immutable raw and structured SRV reads in the constant address space.
    pub constant_srvs: bool,
    /// Test the size of an immutable SRV in bytes before computing an address.
    pub srv_bounds: bool,
    /// Select the immutable record base once for repeated pixel texture lookups.
    pub share_texture_base: bool,
    /// Select a valid page address before loading sparse texture metadata.
    pub predicated_pages: bool,
    /// Form a sparse page address only in the successful arm of the range check.
    pub conditional_page_address: bool,
    /// Read the immutable texture directory fields under a single tag check.
    pub directory_loads: bool,
    /// Select a real or empty directory before reading any of its fields.
    pub directory_owner: bool,
    /// Check a finite indexed selector domain before rejecting hidden quads.
    pub fragment_visibility: bool,
    /// Emit an optional checked short-filter entry and its per-draw selector walk.
    pub prepared_gradients: bool,
    /// Use the sparse publication proved by the companion check.
    pub prepared_pages: bool,
    /// Check static read-only buffer addresses during the bounded selector walk.
    pub prepared_reads: bool,
    /// Reuse a complete group of successful visits in one checked selector loop.
    pub prepared_batches: bool,
    /// Restrict the checked companion to square power-of-two views for two-tap footprints.
    pub prepared_squares: bool,
    /// Use validated mip counts for level-zero dimensions in a checked fragment.
    pub prepared_sizes: bool,
    /// Share the one-tap mip filter with the two-tap path after sampler checks.
    pub prepared_isotropic: bool,
    /// Allow one-off gradients on a sampler already proved to use two-tap filtering.
    pub prepared_single_lines: bool,
    /// Admit one verified late discard in the checked filter pair only.
    pub prepared_cutouts: bool,
    /// Arbitrate faults once after each preflight-bounded read-only quad loop.
    pub prepared_loops: bool,
    /// Check live mip regions before combining the view and directory predicates.
    pub prepared_regions: bool,
    /// Derive consecutive record addresses from one checked live page rank.
    pub prepared_ranges: bool,
    /// Rebase the rank and membership masks once per shared checked page.
    pub prepared_prefixes: bool,
    /// Resolve the monotonic suffix of a failed group with a bit scan.
    pub prepared_priority: bool,
    /// Multiply a checked sparse record number by its stride in 32 bits.
    pub prepared_offsets: bool,
    /// Keep the two precise scale operations and compare the two-tap ratio directly.
    pub prepared_scales: bool,
    /// Use explicit levels for mip endpoints proved by the checked view walk.
    pub prepared_endpoints: bool,
    /// Reuse one checked dimension for both axes of a square view.
    pub prepared_spans: bool,
    /// Skip unused color arithmetic in checked gradient helpers.
    pub prepared_channels: bool,
    /// Reuse the checked directory's null texture to reject the inert record.
    pub prepared_inert: bool,
    /// Pass the checked texture handle directly into the short filter.
    pub prepared_handles: bool,
    /// Share the one-tap case with a verified square plan.
    pub prepared_planes: bool,
    /// Use the checked isotropic fallback for a vanishing gradient.
    pub prepared_zeros: bool,
    /// Scale two-tap offsets by one quarter in the checked filter.
    pub prepared_quarters: bool,
    /// Share directory masks across aligned texture selections in one lane.
    pub share_pages: bool,
    /// Compute the aligned rank prefix once and address page bits by literal suffix.
    pub page_prefixes: bool,
    /// Check aligned straight-line page members together after all derivatives.
    pub group_page_slots: bool,
    /// Select the first compact address in parallel with a group's failure test.
    pub early_page_rank: bool,
    /// Keep a bounded selection from one sampled color in its source vector.
    pub channel_vectors: bool,
    /// Skip false edges that cannot affect a reverse component loop.
    pub inert_channels: bool,
    /// Reuse one invariant sample per descending run of a descriptor index.
    pub repeat_levels: bool,
    /// Reuse a dominating level-zero view query for later mip dimensions.
    pub mip_extents: bool,
    /// Simplify derived extents when the level is capped by the same view.
    pub capped_mips: bool,
    /// Guard exceptional scalar operands with selects before evaluating them.
    pub predicated_scalars: bool,
    /// Cap unsigned casts at the last representable float, then restore saturation.
    pub compact_ftou: bool,
    /// Limit general compute Frc operands to the fractional range of binary32.
    pub bounded_fraction: bool,
    /// Reuse a checked pixel texture slot for repeated reads of one handle.
    pub reuse_texture_slots: bool,
    /// Group independent explicit pixel reads under one checked null test.
    pub group_texture_loads: bool,
    /// Use Metal 4.1 sampler offsets for checked in-plane neighbors.
    pub offset_loads: bool,
    /// Omit a grouped null test on an edge that requires distinct clamped levels.
    pub distinct_mips: bool,
    /// Bypass proven positive-zero read regions after a checked null selection.
    pub null_regions: bool,
    /// Schedule two matching conditional mip neighborhoods within a closed null region.
    pub mip_pairs: bool,
    pub common_expressions: bool,
    /// Use bounded word indices for fixed fields of structured compute SRVs.
    pub structured_words: bool,
    /// Use an exact index limit for checked power-of-two compute SRVs.
    pub record_limits: bool,
    /// Pack short fields of existing record_reads groups into masked helper calls.
    pub record_tails: bool,
    /// Check one complete static structured field, retaining its exact short tail.
    pub static_fields: bool,
    /// Check adjacent static fields together, retaining every partial read.
    pub static_runs: bool,
    /// Coalesce adjacent 32-bit words of a fully covered shared allocation.
    pub shared_vectors: bool,
    /// Use a verified loop induction variable for private table addresses.
    pub private_loop_bounds: bool,
    /// Compute long scalar chains from a pre-loop texel only on first use.
    pub loop_values: bool,
    /// Remove conversion guards only within proven compute intervals.
    pub guarded_floors: bool,
    pub dead_values: bool,
    /// Omit unobserved words of ordinary read-only table and inline loads.
    pub narrow_reads: bool,
    /// Omit a per-thread texture fence when no later operation can observe the write.
    pub terminal_texture_writes: bool,
    /// Extend terminal_texture_writes to disjoint 2x2 tiles in one fixed UAV.
    pub terminal_tiles: bool,
    /// Keep both sides of a closed compute texel update under one null check.
    pub texture_updates: bool,
    /// Guard a direct level-zero sample with the actual texture and sampler metadata.
    pub direct_zero_lod: bool,
    /// Specialize explicit compute samples for unsigned narrow-float formats.
    pub rgb_words: bool,
    /// Accumulate exact unsigned plane and cube products as split binary32 values.
    pub rgb_split: bool,
    /// Normalize the two unsigned words together before rounding a packed sum.
    pub rgb_fold: bool,
    /// Bypass the wide sum for four bit-identical finite RGBA16Float taps.
    pub uniform_cube: bool,
    /// Reuse positive-weight taps for the equality test and the exact sum.
    pub cached_cube: bool,
    /// Transport exact packed cube taps through the point sampler.
    pub cube_centers: bool,
    /// Use a bounded binary32 plane or a single-word corner numerator.
    pub cube_weights: bool,
    /// Reuse the masked RGB operands in the exact cube accumulator.
    pub cube_terms: bool,
    /// Snap and fetch once for both the narrow RGB and wide cube filters.
    pub shared_cube_taps: bool,
    /// Read complete, interior horizontal pairs with Metal 4.1.
    pub cube_row_reads: bool,
    /// Resolve three live faces of a unit mip at a fixed compute slot.
    pub cube_unit_solo: bool,
    /// Service those requests on six active lanes at a common mip.
    pub cube_unit_run6: bool,
    /// Share non-unit cube taps across live lanes with identical mip, face and cell.
    pub cube_cell_reads: bool,
    /// Specialize compact mip limits from the live compute sampler and view.
    pub live_sampler: bool,
    /// Select checked cube and volume mips with ordered comparisons.
    pub ordered_levels: bool,
    /// Query a cube view's width once per packed explicit lookup.
    pub cube_width: bool,
    /// Split signed planar accumulation into two words on compute filters.
    pub plane_words: bool,
    /// Round packed spatial coordinates with one fused operation on bounded axes.
    pub fixed_axis: bool,
    /// Simplify wrap and reflection for packed compute samples with no offset.
    pub zero_offset_axis: bool,
    /// Use a common exact scale per channel for bounded RGB volume samples.
    pub volume_weights: bool,
    /// Use fused interpolation only when both volume planes fit in binary32.
    pub volume_fma: bool,
    /// Reuse the positive first tap for inactive terms of the exact RGB sum.
    pub volume_terms: bool,
    /// Use exact XY products and combine the fixed-point planes once in Z.
    pub volume_planes: bool,
    /// Sum the fractions of unscaled packed products in 20-bit units.
    pub unscaled_planes: bool,
    /// Prove exact XY planes from the interpolated values and combine in integer units.
    pub projected_planes: bool,
    /// Prove all eight in-bounds taps at once on linear clamp volumes.
    pub volume_interior: bool,
    /// Use the integer offset read overload where Metal 4.1 is available.
    pub volume_offsets: bool,
    /// Fuse two exact rows for explicit packed 2D levels.
    pub plane_fma: bool,
    /// Share explicit sampling code on mutually exclusive table edges.
    pub sample_join: bool,
    /// Select the first matching arm of eligible ordered SampleLevel joins.
    pub sample_priority: bool,
    /// Share identical coordinate work in consecutive fixed volume samples.
    pub sample_runs: bool,
    /// Share snapped coordinates across consecutive fixed 2D gathers.
    pub gather_runs: bool,
    /// Snap the reduced compute gather coordinate with one biased FMA.
    pub gather_snap: bool,
    /// Use one residual correction for quantized differences of packed words.
    pub quantized_divisions: bool,
    /// Use numeric min/max only inside closed reductions with safe observers.
    pub numeric_extrema: bool,
    /// Outline repeated guarded 2D level-zero samples in compute.
    pub share_zero_lod: bool,
    /// Inline direct sampling checks ahead of the shared view-floor fallback.
    pub inline_zero_view: bool,
    /// Share live direct checks within one fixed, read-only view run.
    pub view_runs: bool,
    /// Select one descriptor for equivalent, workgroup-uniform gather arms.
    pub gather_switch: bool,
    /// Pack legacy binary16 words with bounded shifts and truncation.
    pub half_narrow: bool,
    /// Specialize linear clamp on a tagged shared zero-level plane.
    pub packed_zero_lod: bool,
    /// Specialize adjacent fixed point and linear runs after live checks.
    pub paired_zero: bool,
    /// Reconstruct repeated SSA slices within paired zero-level regions.
    pub sample_loop: bool,
    /// Share a live lower-bound check for paired unit reciprocals.
    pub paired_floor: bool,
    /// Permit hardware spatial rounding on tagged linear clamp planes at mip zero.
    pub hardware_zero_lod: bool,
    /// Permit hardware spatial rounding on tagged linear clamp volumes at mip zero.
    pub hardware_volume_zero: bool,
    /// Share an untagged array descriptor guard across adjacent explicit zero samples.
    pub array_zero_runs: bool,
    /// Check an active conditional array and reuse one invariant layer.
    pub active_array_zero: bool,
    /// Share repeated compute SampleLevel code including each texture null check.
    pub level_calls: bool,
    /// Recognize an ordinary level-zero endpoint inside shared 2D filters.
    pub level_zero_route: bool,
    /// Return only the components observed across every caller of a shared compute filter.
    pub sample_components: bool,
    /// Share a bounded null base for static root CBV rows in compute.
    pub compute_root_rows: bool,
    /// Omit only CBV word checks proven redundant on this control path.
    pub checked_cbv: bool,
    /// Group consecutive words in constant table CBV rows when a short-record helper is present.
    pub cbv_spans: bool,
    /// Check all live words of a static table CBV row together, including sparse masks.
    pub table_rows: bool,
    /// Contract a single-use fast multiply and fast add or subtract.
    pub fuse_products: bool,
    /// Contract ordered fast product trees used only as output data.
    pub ordered_products: bool,
    /// Lower non-precise binary32 dx.op.tertiary FMad to one fused operation.
    pub fuse_mad: bool,
    /// Accumulate non-precise binary32 dot2/3/4 with FMAs in lane order.
    pub fuse_dots: bool,
    /// Use a scoped reciprocal with a guarded denominator for eligible fast fdiv.
    pub reciprocal: bool,
    /// Clamp the fast input and select signed endpoints for a literal +1 numerator.
    pub unit_ratio: bool,
    /// Opt-in MSC-compatible profile: hardware texture sampling/gather and fast-math
    /// honoring DXIL `precise` metadata, `DisableMathRefactoring`, and
    /// `DISABLE_NAN_INF_OPTIMIZATION`. Leaves `strict` defaults unchanged.
    pub compat: bool,
    /// Lower non-precise `legacyF32ToF16` directly to `half(x)` (requires
    /// `-std=metal4.1 -fmetal-rtz-fp-conversion` at MSL compile time).
    pub rtz_half_pack: bool,
    /// Guard static descriptor/sampler/guard checks with a single
    /// `[[function_constant(0)]]` bitmask (`pf_spec_flags`, default `0` = all
    /// checks enabled) so the Metal compiler dead-strips proven-unneeded checks
    /// at PSO specialization time.
    pub function_constants: bool,
    /// In fragment shaders, redirect denied sparse indexed descriptor lookups to
    /// an all-zero null slot instead of writing atomic fault reports, skip
    /// software gradient widening, and emit `[[early_fragment_tests]]` when the
    /// shader has no discard, depth/coverage output, or UAV writes/atomics.
    pub no_fragment_faults: bool,
}

impl Passes {
    pub const NONE: Self = Self {
        repeated_saturates: false,
        repeated_diamonds: false,
        repeated_texels: false,
        ratio_residuals: false,
        checked_wave_width: false,
        threaded_joins: false,
        shared_exit_tails: false,
        simplify: false,
        wave_predicates: false,
        scalar_identities: false,
        native_saturate: false,
        ordered_saturate: false,
        bounded_saturates: false,
        normal_bounds: false,
        observed_extrema: false,
        positive_roots: false,
        numeric_saturate: false,
        falling_ramps: false,
        complement_comparisons: false,
        half_widen: false,
        half_carry: false,
        draw_half_carry: false,
        draw_half_pairs: false,
        quiet_draw_pairs: false,
        direct_mesh_export: false,
        observed_halves: false,
        prune_control_flow: false,
        shared_pixel_outputs: false,
        output_vectors: false,
        guarded_roots: false,
        octahedral_coordinates: false,
        joined_arithmetic: false,
        adjacent_tests: false,
        direct_phi_edges: false,
        group_guards: false,
        branch_regions: false,
        nested_branches: false,
        direct_loop_exits: false,
        carried_exits: false,
        rotated_exits: false,
        quad_read_loops: false,
        iteration_vote: false,
        latch_copies: false,
        record_reads: false,
        fragment_tail: false,
        fragment_joins: false,
        loop_defaults: false,
        share_filters: false,
        share_levels: false,
        primary_mip: false,
        level_endpoints: false,
        shared_sample_guards: false,
        linear_mip_pairs: false,
        line_blends: false,
        line_extrema: false,
        shared_footprints: false,
        footprint_edges: false,
        outline_footprints: false,
        compact_footprints: false,
        shared_ellipse: false,
        bounded_ellipse: false,
        shared_line_samples: false,
        guarded_endpoints: false,
        share_gradients: false,
        short_gradient_lines: false,
        packed_taps: false,
        coordinate_casts: false,
        coordinate_clamps: false,
        coordinate_fractions: false,
        mip_extrema: false,
        constant_cbv: false,
        entry_words: false,
        constant_rows: false,
        constant_srvs: false,
        srv_bounds: false,
        share_texture_base: false,
        predicated_pages: false,
        conditional_page_address: false,
        directory_loads: false,
        directory_owner: false,
        fragment_visibility: false,
        prepared_gradients: false,
        prepared_pages: false,
        prepared_reads: false,
        prepared_batches: false,
        prepared_squares: false,
        prepared_sizes: false,
        prepared_isotropic: false,
        prepared_single_lines: false,
        prepared_cutouts: false,
        prepared_loops: false,
        prepared_regions: false,
        prepared_ranges: false,
        prepared_prefixes: false,
        prepared_priority: false,
        prepared_offsets: false,
        prepared_scales: false,
        prepared_endpoints: false,
        prepared_spans: false,
        prepared_channels: false,
        prepared_inert: false,
        prepared_handles: false,
        prepared_planes: false,
        prepared_zeros: false,
        prepared_quarters: false,
        share_pages: false,
        page_prefixes: false,
        group_page_slots: false,
        early_page_rank: false,
        channel_vectors: false,
        inert_channels: false,
        repeat_levels: false,
        mip_extents: false,
        capped_mips: false,
        predicated_scalars: false,
        compact_ftou: false,
        bounded_fraction: false,
        reuse_texture_slots: false,
        group_texture_loads: false,
        offset_loads: false,
        distinct_mips: false,
        null_regions: false,
        mip_pairs: false,
        common_expressions: false,
        structured_words: false,
        record_limits: false,
        record_tails: false,
        static_fields: false,
        static_runs: false,
        shared_vectors: false,
        private_loop_bounds: false,
        loop_values: false,
        guarded_floors: false,
        dead_values: false,
        narrow_reads: false,
        terminal_texture_writes: false,
        terminal_tiles: false,
        texture_updates: false,
        direct_zero_lod: false,
        rgb_words: false,
        rgb_split: false,
        rgb_fold: false,
        uniform_cube: false,
        cached_cube: false,
        cube_centers: false,
        cube_weights: false,
        cube_terms: false,
        shared_cube_taps: false,
        cube_row_reads: false,
        cube_unit_solo: false,
        cube_unit_run6: false,
        cube_cell_reads: false,
        live_sampler: false,
        ordered_levels: false,
        cube_width: false,
        plane_words: false,
        fixed_axis: false,
        zero_offset_axis: false,
        volume_weights: false,
        volume_fma: false,
        volume_terms: false,
        volume_planes: false,
        unscaled_planes: false,
        projected_planes: false,
        volume_interior: false,
        volume_offsets: false,
        plane_fma: false,
        sample_join: false,
        sample_priority: false,
        sample_runs: false,
        gather_runs: false,
        gather_snap: false,
        quantized_divisions: false,
        numeric_extrema: false,
        share_zero_lod: false,
        inline_zero_view: false,
        view_runs: false,
        gather_switch: false,
        half_narrow: false,
        packed_zero_lod: false,
        paired_zero: false,
        sample_loop: false,
        paired_floor: false,
        hardware_zero_lod: false,
        hardware_volume_zero: false,
        array_zero_runs: false,
        active_array_zero: false,
        level_calls: false,
        level_zero_route: false,
        sample_components: false,
        compute_root_rows: false,
        checked_cbv: false,
        cbv_spans: false,
        table_rows: false,
        fuse_products: false,
        ordered_products: false,
        fuse_mad: false,
        fuse_dots: false,
        reciprocal: false,
        unit_ratio: false,
        compat: false,
        rtz_half_pack: false,
        function_constants: false,
        no_fragment_faults: false,
    };

    /// MSC-compatible game profile (hardware sampling/gather, fast-math where
    /// allowed, `pf_spec_flags` specialization, structured compute CFG/record
    /// reads, and fault-free fragment early-Z).
    pub const fn compat(rtz_half_pack: bool) -> Self {
        Self {
            checked_wave_width: true,
            simplify: true,
            wave_predicates: true,
            scalar_identities: true,
            prune_control_flow: true,
            dead_values: true,
            narrow_reads: true,
            terminal_texture_writes: true,
            terminal_tiles: true,
            direct_phi_edges: true,
            group_guards: true,
            branch_regions: true,
            nested_branches: true,
            direct_loop_exits: true,
            carried_exits: true,
            rotated_exits: true,
            record_reads: true,
            structured_words: true,
            shared_vectors: true,
            private_loop_bounds: true,
            direct_mesh_export: true,
            compat: true,
            rtz_half_pack,
            function_constants: true,
            no_fragment_faults: true,
            ..Self::NONE
        }
    }
}

impl Default for Passes {
    fn default() -> Self {
        Self {
            repeated_saturates: cfg!(feature = "experimental-repeated-saturates"),
            repeated_diamonds: cfg!(feature = "experimental-repeated-diamonds"),
            ratio_residuals: cfg!(feature = "experimental-ratio-residuals"),
            repeated_texels: cfg!(feature = "experimental-repeated-texels"),
            checked_wave_width: cfg!(feature = "experimental-checked-wave-width"),
            threaded_joins: cfg!(feature = "experimental-threaded-joins"),
            shared_exit_tails: cfg!(feature = "experimental-shared-exit-tails"),
            simplify: true,
            wave_predicates: cfg!(feature = "experimental-wave-predicates"),
            scalar_identities: cfg!(feature = "experimental-scalar-identities"),
            native_saturate: cfg!(feature = "experimental-native-saturate"),
            ordered_saturate: cfg!(feature = "experimental-ordered-saturate"),
            bounded_saturates: cfg!(feature = "experimental-bounded-saturates"),
            normal_bounds: cfg!(feature = "experimental-normal-bounds"),
            observed_extrema: cfg!(feature = "experimental-observed-extrema"),
            positive_roots: cfg!(feature = "experimental-positive-roots"),
            numeric_saturate: cfg!(feature = "experimental-numeric-saturate"),
            falling_ramps: cfg!(feature = "experimental-falling-ramps"),
            complement_comparisons: cfg!(feature = "experimental-complement-comparisons"),
            half_widen: cfg!(feature = "experimental-half-widen"),
            half_carry: cfg!(feature = "experimental-half-carry"),
            draw_half_carry: cfg!(feature = "experimental-draw-half-carry"),
            draw_half_pairs: cfg!(feature = "experimental-draw-half-pairs"),
            quiet_draw_pairs: cfg!(feature = "experimental-quiet-draw-pairs"),
            direct_mesh_export: cfg!(feature = "experimental-direct-mesh-export"),
            observed_halves: cfg!(feature = "experimental-observed-halves"),
            prune_control_flow: true,
            shared_pixel_outputs: cfg!(feature = "experimental-shared-pixel-outputs"),
            output_vectors: cfg!(feature = "experimental-output-vectors"),
            guarded_roots: cfg!(feature = "experimental-guarded-roots"),
            octahedral_coordinates: cfg!(feature = "experimental-octahedral-coordinates"),
            joined_arithmetic: cfg!(feature = "experimental-joined-arithmetic"),
            adjacent_tests: cfg!(feature = "experimental-adjacent-tests"),
            direct_phi_edges: cfg!(feature = "experimental-direct-phi-edges"),
            group_guards: cfg!(feature = "experimental-scope-guards"),
            branch_regions: cfg!(feature = "experimental-branch-regions"),
            nested_branches: cfg!(feature = "experimental-nested-branches"),
            direct_loop_exits: cfg!(feature = "experimental-direct-loop-exits"),
            carried_exits: cfg!(feature = "experimental-carried-exits"),
            rotated_exits: cfg!(feature = "experimental-rotated-exits"),
            quad_read_loops: cfg!(feature = "experimental-quad-read-loops"),
            iteration_vote: cfg!(feature = "experimental-iteration-vote"),
            latch_copies: cfg!(feature = "experimental-latch-copies"),
            record_reads: cfg!(feature = "experimental-structured-fields"),
            fragment_tail: cfg!(feature = "experimental-fragment-tail"),
            fragment_joins: cfg!(feature = "experimental-fragment-joins"),
            loop_defaults: cfg!(feature = "experimental-loop-defaults"),
            share_filters: cfg!(feature = "experimental-shared-filters"),
            share_levels: cfg!(feature = "experimental-shared-levels"),
            primary_mip: cfg!(feature = "experimental-primary-mip"),
            level_endpoints: cfg!(feature = "experimental-level-endpoints"),
            shared_sample_guards: cfg!(feature = "experimental-shared-sample-guards"),
            linear_mip_pairs: cfg!(feature = "experimental-linear-mip-pairs"),
            line_blends: cfg!(feature = "experimental-line-blends"),
            line_extrema: cfg!(feature = "experimental-line-extrema"),
            shared_footprints: cfg!(feature = "experimental-shared-footprints"),
            footprint_edges: cfg!(feature = "experimental-footprint-edges"),
            outline_footprints: cfg!(feature = "experimental-outline-footprints"),
            compact_footprints: cfg!(feature = "experimental-compact-footprints"),
            shared_ellipse: cfg!(feature = "experimental-shared-ellipse"),
            bounded_ellipse: cfg!(feature = "experimental-bounded-ellipse"),
            shared_line_samples: cfg!(feature = "experimental-shared-line-samples"),
            guarded_endpoints: cfg!(feature = "experimental-guarded-endpoints"),
            share_gradients: cfg!(feature = "experimental-shared-gradients"),
            short_gradient_lines: cfg!(feature = "experimental-short-gradient-lines"),
            packed_taps: cfg!(feature = "experimental-packed-taps"),
            coordinate_casts: cfg!(feature = "experimental-coordinate-casts"),
            coordinate_clamps: cfg!(feature = "experimental-coordinate-clamps"),
            coordinate_fractions: cfg!(feature = "experimental-coordinate-fractions"),
            mip_extrema: cfg!(feature = "experimental-mip-extrema"),
            constant_cbv: cfg!(feature = "experimental-constant-cbv"),
            entry_words: cfg!(feature = "experimental-entry-words"),
            constant_rows: cfg!(feature = "experimental-constant-rows"),
            constant_srvs: cfg!(feature = "experimental-constant-srvs"),
            srv_bounds: cfg!(feature = "experimental-srv-bounds"),
            share_texture_base: cfg!(feature = "experimental-shared-texture-base"),
            predicated_pages: cfg!(feature = "experimental-predicated-pages"),
            conditional_page_address: cfg!(feature = "experimental-conditional-page-address"),
            directory_loads: cfg!(feature = "experimental-directory-loads"),
            directory_owner: cfg!(feature = "experimental-directory-owner"),
            fragment_visibility: cfg!(feature = "experimental-fragment-visibility"),
            prepared_gradients: cfg!(feature = "experimental-prepared-gradients"),
            prepared_pages: cfg!(feature = "experimental-prepared-pages"),
            prepared_reads: cfg!(feature = "experimental-prepared-reads"),
            prepared_batches: cfg!(feature = "experimental-prepared-batches"),
            prepared_squares: cfg!(feature = "experimental-prepared-squares"),
            prepared_sizes: cfg!(feature = "experimental-prepared-sizes"),
            prepared_isotropic: cfg!(feature = "experimental-prepared-isotropic"),
            prepared_single_lines: cfg!(feature = "experimental-prepared-single-lines"),
            prepared_cutouts: cfg!(feature = "experimental-prepared-cutouts"),
            prepared_loops: cfg!(feature = "experimental-prepared-loops"),
            prepared_regions: cfg!(feature = "experimental-prepared-regions"),
            prepared_ranges: cfg!(feature = "experimental-prepared-ranges"),
            prepared_prefixes: cfg!(feature = "experimental-prepared-prefixes"),
            prepared_priority: cfg!(feature = "experimental-prepared-priority"),
            prepared_offsets: cfg!(feature = "experimental-prepared-offsets"),
            prepared_scales: cfg!(feature = "experimental-prepared-scales"),
            prepared_endpoints: cfg!(feature = "experimental-prepared-endpoints"),
            prepared_spans: cfg!(feature = "experimental-prepared-spans"),
            prepared_channels: cfg!(feature = "experimental-prepared-channels"),
            prepared_inert: cfg!(feature = "experimental-prepared-inert"),
            prepared_handles: cfg!(feature = "experimental-prepared-handles"),
            prepared_planes: cfg!(feature = "experimental-prepared-planes"),
            prepared_zeros: cfg!(feature = "experimental-prepared-zeros"),
            prepared_quarters: cfg!(feature = "experimental-prepared-quarters"),
            share_pages: cfg!(feature = "experimental-shared-pages"),
            page_prefixes: cfg!(feature = "experimental-page-prefixes"),
            group_page_slots: cfg!(feature = "experimental-page-groups"),
            early_page_rank: cfg!(feature = "experimental-early-page-rank"),
            channel_vectors: cfg!(feature = "experimental-channel-vectors"),
            inert_channels: cfg!(feature = "experimental-inert-channels"),
            repeat_levels: cfg!(feature = "experimental-repeat-levels"),
            mip_extents: cfg!(feature = "experimental-mip-extents"),
            capped_mips: cfg!(feature = "experimental-capped-mips"),
            predicated_scalars: cfg!(feature = "experimental-predicated-scalars"),
            compact_ftou: cfg!(feature = "experimental-compact-ftou"),
            bounded_fraction: cfg!(feature = "experimental-bounded-fraction"),
            reuse_texture_slots: cfg!(feature = "experimental-indexed-reuse"),
            group_texture_loads: cfg!(feature = "experimental-grouped-texture-loads"),
            offset_loads: cfg!(feature = "experimental-offset-loads"),
            distinct_mips: cfg!(feature = "experimental-distinct-mips"),
            null_regions: cfg!(feature = "experimental-null-regions"),
            mip_pairs: cfg!(feature = "experimental-mip-pairs"),
            common_expressions: true,
            structured_words: cfg!(feature = "experimental-structured-words"),
            record_limits: cfg!(feature = "experimental-record-limits"),
            record_tails: cfg!(feature = "experimental-record-tails"),
            static_fields: cfg!(feature = "experimental-static-fields"),
            static_runs: cfg!(feature = "experimental-static-runs"),
            shared_vectors: cfg!(feature = "experimental-shared-vectors"),
            private_loop_bounds: cfg!(feature = "experimental-private-loop-bounds"),
            loop_values: cfg!(feature = "experimental-loop-values"),
            guarded_floors: cfg!(feature = "experimental-guarded-floors"),
            dead_values: true,
            narrow_reads: true,
            terminal_texture_writes: true,
            terminal_tiles: cfg!(feature = "experimental-terminal-tiles"),
            texture_updates: cfg!(feature = "experimental-texture-updates"),
            direct_zero_lod: cfg!(feature = "experimental-sample-lod"),
            rgb_words: cfg!(feature = "experimental-rgb-words"),
            rgb_split: cfg!(feature = "experimental-rgb-split"),
            rgb_fold: cfg!(feature = "experimental-rgb-fold"),
            uniform_cube: cfg!(feature = "experimental-uniform-cube"),
            cached_cube: cfg!(feature = "experimental-cached-cube"),
            cube_centers: cfg!(feature = "experimental-cube-centers"),
            cube_weights: cfg!(feature = "experimental-cube-weights"),
            cube_terms: cfg!(feature = "experimental-cube-terms"),
            shared_cube_taps: cfg!(feature = "experimental-shared-cube-taps"),
            cube_row_reads: cfg!(feature = "experimental-cube-row-reads"),
            cube_unit_solo: cfg!(feature = "experimental-cube-unit-solo"),
            cube_unit_run6: cfg!(feature = "experimental-cube-unit-run6"),
            cube_cell_reads: cfg!(feature = "experimental-cube-cell-reads"),
            live_sampler: cfg!(feature = "experimental-live-sampler"),
            ordered_levels: cfg!(feature = "experimental-ordered-levels"),
            cube_width: cfg!(feature = "experimental-cube-width"),
            plane_words: cfg!(feature = "experimental-plane-words"),
            fixed_axis: cfg!(feature = "experimental-fixed-axis"),
            zero_offset_axis: cfg!(feature = "experimental-zero-offset-axis"),
            volume_weights: cfg!(feature = "experimental-volume-weights"),
            volume_fma: cfg!(feature = "experimental-volume-fma"),
            volume_terms: cfg!(feature = "experimental-volume-terms"),
            volume_planes: cfg!(feature = "experimental-volume-planes"),
            unscaled_planes: cfg!(feature = "experimental-unscaled-planes"),
            projected_planes: cfg!(feature = "experimental-projected-planes"),
            volume_interior: cfg!(feature = "experimental-volume-interior"),
            volume_offsets: cfg!(feature = "experimental-volume-offsets"),
            plane_fma: cfg!(feature = "experimental-plane-fma"),
            sample_join: cfg!(feature = "experimental-sample-join"),
            sample_priority: cfg!(feature = "experimental-sample-priority"),
            sample_runs: cfg!(feature = "experimental-sample-runs"),
            gather_runs: cfg!(feature = "experimental-gather-runs"),
            gather_snap: cfg!(feature = "experimental-gather-snap"),
            quantized_divisions: cfg!(feature = "experimental-quantized-divisions"),
            numeric_extrema: cfg!(feature = "experimental-numeric-extrema"),
            share_zero_lod: cfg!(feature = "experimental-shared-zero-lod"),
            inline_zero_view: cfg!(feature = "experimental-inline-zero-view"),
            view_runs: cfg!(feature = "experimental-view-runs"),
            gather_switch: cfg!(feature = "experimental-gather-switch"),
            half_narrow: cfg!(feature = "experimental-half-narrow"),
            packed_zero_lod: cfg!(feature = "experimental-packed-zero-lod"),
            paired_zero: cfg!(feature = "experimental-paired-zero"),
            sample_loop: cfg!(feature = "experimental-sample-loop"),
            paired_floor: cfg!(feature = "experimental-paired-floor"),
            hardware_zero_lod: cfg!(feature = "experimental-hardware-zero-lod"),
            hardware_volume_zero: cfg!(feature = "experimental-hardware-volume-zero"),
            array_zero_runs: cfg!(feature = "experimental-array-zero-runs"),
            active_array_zero: cfg!(feature = "experimental-active-array-zero"),
            level_calls: cfg!(feature = "experimental-compute-level-calls"),
            level_zero_route: cfg!(feature = "experimental-level-zero-route"),
            sample_components: cfg!(feature = "experimental-sample-components"),
            compute_root_rows: cfg!(feature = "experimental-compute-root-rows"),
            checked_cbv: cfg!(feature = "experimental-checked-cbv"),
            cbv_spans: cfg!(feature = "experimental-cbv-spans"),
            table_rows: cfg!(feature = "experimental-table-rows"),
            fuse_products: cfg!(feature = "experimental-fused-products"),
            ordered_products: cfg!(feature = "experimental-ordered-products"),
            fuse_mad: cfg!(feature = "experimental-fused-mad"),
            fuse_dots: cfg!(feature = "experimental-fused-dots"),
            reciprocal: cfg!(feature = "experimental-reciprocal"),
            unit_ratio: cfg!(feature = "experimental-unit-ratio"),
            compat: false,
            rtz_half_pack: false,
            function_constants: false,
            no_fragment_faults: false,
        }
    }
}

/// A single rewrite. Positions refer to the original function, even after
/// blocks have been removed. A missing instruction denotes a block or exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Optimization {
    pub pass: &'static str,
    pub block: usize,
    pub instruction: Option<usize>,
    pub value: Option<usize>,
    pub reason: String,
}

impl Optimization {
    pub(super) fn inst(pass: &'static str, i: &Inst, reason: impl Into<String>) -> Self {
        Self {
            pass,
            block: i.loc.block,
            instruction: Some(i.loc.instruction),
            value: i.result,
            reason: reason.into(),
        }
    }
    fn flow(block: usize, reason: impl Into<String>) -> Self {
        Self {
            pass: "prune_control_flow",
            block,
            instruction: None,
            value: None,
            reason: reason.into(),
        }
    }
}

pub(super) fn run(
    ir: &mut Shader,
    root: Option<&RootSignature>,
    plan: &mut Plan,
    passes: Passes,
) -> Result<Vec<Optimization>> {
    run_with(ir, plan, passes, |ir| verify::check(ir, root))
}

/// Rebuild stage-specific bindings and verify the transformed graph after
/// every changed pass. The caller has already checked the original input.
pub(super) fn run_with(
    ir: &mut Shader,
    plan: &mut Plan,
    passes: Passes,
    mut check: impl FnMut(&Shader) -> Result<Plan>,
) -> Result<Vec<Optimization>> {
    let mut changes = vec![];
    if ir.disable_optimizations || passes == Passes::NONE {
        return Ok(changes);
    }
    let mut live = None;
    let mut original: Vec<_> = (0..ir.blocks.len()).collect();
    let mut specialized = false;
    // Run once on the original CFG. The count of incoming phi edges and
    // the identity of the operands must describe the same execution.
    if passes.repeated_saturates
        && plan.memory.masked_sync.is_none()
        && repeated_saturates::fold(ir, &mut changes)?
    {
        prune(ir, &mut original, &mut changes)?;
        let mut verified = check(ir)
            .map_err(|e| invalid(format!("verification after repeated_saturates: {e}")))?;
        verified.memory.retain_storage(&plan.memory);
        *plan = verified;
    }
    // Bound work on chains of loop-carried phis. Stopping short of a fixed
    // point can leave work for Metal, without changing the result.
    for round in 0..4 {
        let mut checked = changes.len();
        let thread_joins = passes.threaded_joins && plan.memory.masked_sync.is_none();
        let share_exits = round == 0
            && passes.shared_exit_tails
            && !passes.fuse_products
            && plan.memory.masked_sync.is_none()
            && plan
                .access
                .iter()
                .all(|a| a.index_value.is_none() && !a.guarded_index());
        if round == 0 && passes.repeated_texels {
            let pairs = repeated_texels::derive(ir, plan)?;
            if !pairs.is_empty() {
                rewrite(ir, Rewrite::RepeatedTexels(pairs), &mut changes)?;
            }
        }
        let mut validate =
            |name: &str, ir: &Shader, changes: &[Optimization], plan: &mut Plan| -> Result<()> {
                if checked != changes.len() {
                    // A failed postcondition is a compiler error. Never make it
                    // eligible for a compatibility fallback.
                    let mut verified = check(ir)
                        .map_err(|e| invalid(format!("verification after {name}: {e}")))?;
                    verified.memory.retain_storage(&plan.memory);
                    *plan = verified;
                    checked = changes.len();
                }
                Ok(())
            };
        validate("repeated_texels", ir, &changes, plan)?;
        let start = changes.len();
        if round == 0 && passes.ratio_residuals {
            ratio_residuals::fold(ir, &mut changes);
            validate("ratio_residuals", ir, &changes, plan)?;
        }
        let compat_fast = passes.compat && passes.no_fragment_faults;
        if round == 0
            && passes.checked_wave_width
            && (super::wave::is_compute(ir) || (compat_fast && super::wave::group_width(ir).is_some()))
        {
            specialize_width(ir, &mut changes);
            specialized = changes.len() != start;
            validate("checked_wave_width", ir, &changes, plan)?;
        }
        if passes.repeated_diamonds
            && !passes.fuse_products
            && plan.memory.masked_sync.is_none()
            && repeated_diamonds::fold(ir, &mut changes)?
        {
            prune(ir, &mut original, &mut changes)?;
            validate("repeated_diamonds", ir, &changes, plan)?;
        }
        if passes.octahedral_coordinates
            && !passes.fuse_products
            && plan.memory.masked_sync.is_none()
            && octahedral::fold(ir, &mut changes)?
        {
            prune(ir, &mut original, &mut changes)?;
            validate("octahedral_coordinates", ir, &changes, plan)?;
        }
        if thread_joins && threaded_joins::fold(ir, &original, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("threaded_joins", ir, &changes, plan)?;
        }
        if share_exits && exit_tails::fold(ir, &mut original, &mut changes)? {
            validate("shared_exit_tails", ir, &changes, plan)?;
        }
        if passes.simplify {
            rewrite(ir, Rewrite::Simplify { specialized }, &mut changes)?;
            validate("simplify", ir, &changes, plan)?;
        }
        if passes.wave_predicates {
            wave_predicates::fold(ir, &mut original, &mut changes)?;
            validate("wave_predicates", ir, &changes, plan)?;
        }
        if passes.scalar_identities {
            let facts = vec![None; ir.values.len()];
            rewrite(ir, Rewrite::Identities(facts), &mut changes)?;
            validate("scalar_identities", ir, &changes, plan)?;
        }
        if passes.prune_control_flow {
            prune(ir, &mut original, &mut changes)?;
            validate("prune_control_flow", ir, &changes, plan)?;
        }
        if passes.shared_pixel_outputs && pixel_outputs::merge(ir, &original, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("shared_pixel_outputs", ir, &changes, plan)?;
        }
        if passes.guarded_roots && guarded_roots::fold(ir, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("guarded_roots", ir, &changes, plan)?;
        }
        if passes.joined_arithmetic && joined_arithmetic::fold(ir, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("joined_arithmetic", ir, &changes, plan)?;
        }
        if passes.adjacent_tests && adjacent_tests::fold(ir, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("adjacent_tests", ir, &changes, plan)?;
        }
        if passes.direct_phi_edges && direct_phi_edges::fold(ir, &original, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            validate("direct_phi_edges", ir, &changes, plan)?;
        }
        if passes.common_expressions {
            rewrite(ir, Rewrite::CommonExpressions, &mut changes)?;
            validate("common_expressions", ir, &changes, plan)?;
        }
        if round == 0 && passes.falling_ramps && passes.ordered_saturate && !passes.native_saturate
        {
            bounded::ramps(ir, &mut changes);
            validate("falling_ramps", ir, &changes, plan)?;
        }
        if passes.dead_values {
            live = Some(dead_values(ir, &mut changes));
            validate("dead_values", ir, &changes, plan)?;
        }
        if changes.len() == start {
            break;
        }
    }
    // Run once on the final typed graph, before emission-only plans. A
    // successful rotation removes only the private arithmetic exit.
    if passes.rotated_exits && !passes.fuse_products && !passes.ordered_products {
        if let Some(mut rotation) = exit_tails::rotate::fold(ir, plan, &mut changes)? {
            prune(ir, &mut original, &mut changes)?;
            let mut verified =
                check(ir).map_err(|e| invalid(format!("verification after rotated_exits: {e}")))?;
            verified.memory.retain_storage(&plan.memory);
            rotation.seal(ir);
            rotation.verify(ir, &verified)?;
            verified.rotated_exits = Some(rotation);
            *plan = verified;
        }
    }
    // The graph still contains every atomic update. Use the last
    // liveness walk, including phi and terminator operands, only to
    // decide whether the previous value needs a destination in MSL.
    if let Some(live) = live {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(
                i.op,
                Op::Memory(super::memory::Access::Atomic(_))
                    | Op::Dx {
                        opcode: 70 | 78 | 79,
                        ..
                    }
            ) {
                if let Some(id) = i.result.filter(|&id| !live[id]) {
                    plan.memory.discarded_atomics.insert(id);
                    changes.push(Optimization::inst(
                        "dead_values",
                        i,
                        "discard the unobserved result of an atomic update",
                    ));
                }
            }
        }
    }
    // DXIL represents precise calls by metadata, not the binary
    // instruction flags. Import proves the entire compute function free
    // of such attachments before enabling this emission-only change.
    if (passes.fuse_mad || passes.fuse_dots) && ir.can_refactor_float {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Op::Dx { opcode, .. } = i.op else {
                continue;
            };
            if passes.fuse_mad && opcode == 46 {
                plan.fuse_mad = true;
                changes.push(Optimization::inst(
                    "fuse_mad",
                    i,
                    "contract a non-precise binary32 multiply-add",
                ));
            } else if passes.fuse_dots && matches!(opcode, 54..=56) {
                plan.fuse_dots = true;
                changes.push(Optimization::inst(
                    "fuse_dots",
                    i,
                    "contract a non-precise binary32 dot in lane order",
                ));
            }
        }
    }
    if passes.complement_comparisons {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(
                i.op,
                Op::Compare {
                    predicate: 10..=13,
                    ..
                }
            ) {
                plan.complement_comparisons = true;
                changes.push(Optimization::inst(
                    "complement_comparisons",
                    i,
                    "use an ordered comparison with inverted sense, including for NaN",
                ));
            }
        }
    }
    if passes.native_saturate || passes.ordered_saturate {
        // Keep the existing hardware experiment independent of the proof
        // for an ordered comparison, even with every feature enabled.
        let composed = passes.native_saturate.then(|| bounded::composed(ir));
        let (pass, reason) = if passes.native_saturate {
            (
                "native_saturate",
                "use precise saturation only on the way to a store",
            )
        } else {
            (
                "ordered_saturate",
                "clamp positive operands and map NaN and both zeros to positive zero",
            )
        };
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let (Op::Dx { opcode: 7, .. }, Some(id)) = (&i.op, i.result) {
                if let Some(used) = &composed {
                    let allowed = plan.native_saturates.get_or_insert_with(Default::default);
                    if used[id] {
                        continue;
                    }
                    allowed.insert(id);
                } else {
                    plan.ordered_saturate = true;
                }
                changes.push(Optimization::inst(pass, i, reason));
                if plan.ordered_saturate && passes.numeric_saturate {
                    plan.numeric_saturate = true;
                    changes.push(Optimization::inst(
                        "numeric_saturate",
                        i,
                        "floor at positive zero before capping the binary32 encoding",
                    ));
                }
            }
        }
    }
    if passes.bounded_saturates && plan.ordered_saturate {
        bounded::upper_bounds(ir, plan, &mut changes)?;
    }
    if passes.normal_bounds {
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            let Op::Dx {
                opcode: op @ (35 | 36),
                ..
            } = i.op
            else {
                continue;
            };
            let Some(id) = i.result else { continue };
            if i.args.iter().any(|&arg| {
                bits(&ir.values, arg).is_some_and(|word| identities::normal_bound(op, word))
            }) {
                plan.numeric_extrema.insert(id);
                changes.push(Optimization::inst(
                    "normal_bounds",
                    i,
                    "use a numeric extremum whose literal excludes zero and subnormal results",
                ));
            }
        }
    }
    if passes.observed_extrema || passes.positive_roots {
        observed::derive(ir, plan, passes, &mut changes)?;
    }
    if passes.half_widen && super::wave::is_compute(ir) {
        use super::math::HalfWiden;
        let (mode, pass, reason) = if passes.half_carry {
            (
                HalfWiden::Carry,
                "half_carry",
                "widen a finite half and restore the original exponent-31 sign and payload",
            )
        } else {
            (
                HalfWiden::Finite,
                "half_widen",
                "widen finite legacy halves and preserve every exponent-31 bit",
            )
        };
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if matches!(i.op, Op::Dx { opcode: 131, .. }) {
                plan.half_widen = mode;
                changes.push(Optimization::inst(pass, i, reason));
            }
        }
    }
    let compat_fast = passes.compat && passes.no_fragment_faults;
    plan.group_guards = passes.group_guards && (super::wave::is_compute(ir) || compat_fast);
    plan.branch_regions = passes.branch_regions && (super::wave::is_compute(ir) || compat_fast);
    plan.nested_branches = plan.branch_regions && passes.nested_branches;
    plan.carried_exits = plan.branch_regions && passes.carried_exits;
    plan.direct_loop_exits = plan.nested_branches
        && passes.direct_loop_exits
        && plan.memory.masked_sync.is_none()
        && plan
            .access
            .iter()
            .all(|a| !a.guarded_index() && (compat_fast || a.index_value.is_none()));
    if passes.narrow_reads {
        select_lanes(ir, plan, true, &mut changes)?;
    }
    if passes.terminal_texture_writes && super::wave::is_compute(ir) {
        terminal_texture_writes(ir, plan, &mut changes, passes.terminal_tiles, passes.compat)?;
    }
    if passes.direct_mesh_export && plan.indexed_draw().is_none() {
        let counts = if passes.compat && passes.no_fragment_faults {
            super::mesh::direct::eligible_compat(ir)
        } else {
            super::mesh::direct::eligible(ir)
        };
        if let Some(counts) = counts {
            plan.direct_mesh_export = true;
            changes.push(Optimization::inst(
                "direct_mesh_export",
                counts,
                "one complete vertex per flattened lane",
            ));
        }
    }
    Ok(changes)
}

/// Only ordinary compute samples can use the Cartesian packed filter.
/// The sampler, extents, offsets and format remain live at the call site.
pub(super) fn fixed_axis(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    mut zero_offsets: bool,
) {
    let mut first = None;
    if ir.disable_optimizations || !super::wave::is_compute(ir) {
        return;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if !matches!(
            i.op,
            Op::Dx {
                opcode: 60..=63,
                ..
            }
        ) {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        if r.float16_filter && !super::packed_filter::float_cube(r) {
            plan.fixed_axis = true;
            changes.push(Optimization::inst(
                "fixed_axis",
                i,
                "round bounded packed coordinates directly to eight fractional bits",
            ));
            // This header is shared by all the filter sites. DXIL uses
            // undef for an omitted offset. Verification has checked the
            // coordinate count and each literal before reaching this pass.
            first.get_or_insert(i);
            zero_offsets = zero_offsets
                && i.args[6..9]
                    .iter()
                    .all(|&v| ir.undef(v) || bits(&ir.values, v) == Some(0));
        }
    }
    if let Some(site) = first.filter(|_| zero_offsets) {
        plan.zero_offset_axis = true;
        changes.push(Optimization::inst(
            "zero_offset_axis",
            site,
            "simplify packed addresses when all sampled texel offsets are zero",
        ));
    }
}

/// Only change the arithmetic used to filter real half and packed
/// texels. This shares the existing sampler, view and address checks.
/// The higher weight range of a volume needs a different accumulator.
pub(super) fn plane_words(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    if ir.disable_optimizations || !super::wave::is_compute(ir) {
        return;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if !matches!(
            i.op,
            Op::Dx {
                opcode: 60..=63,
                ..
            }
        ) {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        if r.float16_filter && !matches!(r.kind, super::ResourceKind::Texture3d { .. }) {
            plan.plane_words = true;
            changes.push(Optimization::inst(
                "plane_words",
                i,
                "accumulate signed planar and cube samples in two words",
            ));
        }
    }
}

/// Record only sites with both a linked narrow-float filter and an
/// explicit level. An image may still be rebound to a different format,
/// so MSL must check the authenticated live tag before specializing.
pub(super) fn rgb_words(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    passes: Passes,
) {
    if ir.disable_optimizations || !super::wave::is_compute(ir) {
        return;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if matches!(i.op, Op::Dx { opcode: 62, .. })
            && plan.access[plan.handles[&i.args[0]]].float16_filter
        {
            plan.rgb_words = true;
            if passes.plane_fma
                && matches!(
                    plan.access[plan.handles[&i.args[0]]].kind,
                    super::ResourceKind::Texture2d { component: 9 }
                        | super::ResourceKind::Texture2dArray { component: 9 }
                )
            {
                // The signed fallback covers both formats. Do not report a
                // separate RGB-only accumulator for this instruction.
                plan.plane_fma = true;
                changes.push(Optimization::inst(
                    "plane_fma",
                    i,
                    "share active planar taps and fuse two exact rows behind an exponent check",
                ));
                continue;
            }
            if passes.rgb_fold {
                plan.rgb_fold = true;
                changes.push(Optimization::inst(
                    "rgb_fold",
                    i,
                    "normalize the exact packed sum before the final conversion",
                ));
            }
            let split = passes.rgb_split
                && !matches!(
                    plan.access[plan.handles[&i.args[0]]].kind,
                    super::ResourceKind::Texture3d { .. }
                );
            if split {
                plan.rgb_split = true;
                changes.push(Optimization::inst(
                    "rgb_split",
                    i,
                    "accumulate exact R11G11B10 products in whole and fractional parts",
                ));
            } else {
                changes.push(Optimization::inst(
                    "rgb_words",
                    i,
                    "accumulate R11G11B10 spatial samples in paired uints",
                ));
            }
            if passes.uniform_cube
                && !passes.cube_centers
                && !passes.level_calls
                && matches!(
                    plan.access[plan.handles[&i.args[0]]].kind,
                    super::ResourceKind::TextureCube { component: 9 }
                )
            {
                plan.uniform_cube = true;
                plan.cached_cube = passes.cached_cube;
                changes.push(Optimization::inst(
                    if passes.cached_cube { "cached_cube" } else { "uniform_cube" },
                    i,
                    if passes.cached_cube {
                        "reuse live cube taps for finite equality and exact filtering"
                    } else {
                        "return a common finite half texel for four live taps on one cube face"
                    },
                ));
            }
            if passes.cube_centers
                && matches!(
                    plan.access[plan.handles[&i.args[0]]].kind,
                    super::ResourceKind::TextureCube { component: 9 }
                )
            {
                plan.cube_centers = true;
                changes.push(Optimization::inst(
                    "cube_centers",
                    i,
                    "sample exact packed texels at the centers of power-of-two cube faces",
                ));
                if passes.cube_weights {
                    plan.cube_weights = true;
                    changes.push(Optimization::inst(
                        "cube_weights",
                        i,
                        "reduce packed cube taps only when each channel fits its exact bound",
                    ));
                    if passes.cube_terms {
                        plan.cube_terms = true;
                        changes.push(Optimization::inst(
                            "cube_terms",
                            i,
                            "reuse masked taps for zero-weight products in the exact RGB cube sum",
                        ));
                    }
                    if passes.shared_cube_taps {
                        plan.shared_cube_taps = true;
                        changes.push(Optimization::inst(
                            "shared_cube_taps",
                            i,
                            "share the snapped cube footprint before choosing the exact accumulator",
                        ));
                        if passes.cube_row_reads {
                            plan.cube_row_reads = true;
                            changes.push(Optimization::inst(
                                "cube_row_reads",
                                i,
                                "read pairs of interior cube taps on Metal 4.1",
                            ));
                        }
                    }
                }
            }
            if passes.volume_weights
                && matches!(
                    plan.access[plan.handles[&i.args[0]]].kind,
                    super::ResourceKind::Texture3d { component: 9 }
                )
            {
                plan.volume_weights = true;
                changes.push(Optimization::inst(
                    "volume_weights",
                    i,
                    "share an exact fixed-point scale across narrow RGB volume taps",
                ));
                if passes.volume_interior
                    && passes.fixed_axis
                    && plan.fixed_axis
                    && i.args[6..9]
                        .iter()
                        .all(|&v| ir.undef(v) || bits(&ir.values, v) == Some(0))
                {
                    plan.volume_interior = true;
                    changes.push(Optimization::inst(
                        "volume_interior",
                        i,
                        "prove the linear clamp volume footprint once before reading eight texels",
                    ));
                    if passes.volume_offsets {
                        plan.volume_offsets = true;
                        changes.push(Optimization::inst(
                            "volume_offsets",
                            i,
                            "read the verified volume interior with literal offsets on Metal 4.1",
                        ));
                    }
                }
                if passes.volume_planes {
                    plan.volume_planes = true;
                    changes.push(Optimization::inst(
                        "volume_planes",
                        i,
                        "combine exact narrow-float plane products without per-tap word shifts",
                    ));
                    if passes.unscaled_planes {
                        plan.unscaled_planes = true;
                        changes.push(Optimization::inst(
                            "unscaled_planes",
                            i,
                            "accumulate exact fractions before converting each plane to 20-bit units",
                        ));
                    }
                } else if passes.volume_terms {
                    plan.volume_terms = true;
                    changes.push(Optimization::inst(
                        "volume_terms",
                        i,
                        "accumulate zero weights from existing texel aliases without another branch",
                    ));
                }
                if passes.volume_fma {
                    plan.volume_fma = true;
                    changes.push(Optimization::inst(
                        "volume_fma",
                        i,
                        "fuse exact RGB volume planes when all active taps fit in binary32",
                    ));
                    if passes.volume_planes && passes.projected_planes {
                        plan.projected_planes = true;
                        changes.push(Optimization::inst(
                            "projected_planes",
                            i,
                            "bound both computed planes before blending exact integer units in Z",
                        ));
                    }
                }
            }
        }
    }
}

/// Outlining can speed up a small compute kernel when the live bindings
/// allow a direct sample. Calling a separate filter repeatedly can cost
/// more than inlining it. Limit the pass to a single sampling instruction
/// outside any cycle, so the fallback runs at most once per invocation.
pub(super) fn direct_zero_lod(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    if ir.disable_optimizations || !super::wave::is_compute(ir) {
        return;
    }
    let mut samples = ir.blocks.iter().enumerate().flat_map(|(b, block)| {
        block.code.iter().filter_map(move |i| {
            matches!(
                i.op,
                Op::Dx {
                    opcode: 60..=65,
                    ..
                }
            )
            .then_some((b, i))
        })
    });
    let Some((site, i)) = samples.next() else {
        return;
    };
    if samples.next().is_some()
        || !matches!(i.op, Op::Dx { opcode: 62, .. })
        || bits(&ir.values, i.args[9]) != Some(0)
        || !plan.access[plan.handles[&i.args[0]]].float16_filter
    {
        return;
    }
    // Follow the final graph, whose block indices can differ from source locations.
    let mut pending = ir.blocks[site].exit.targets();
    let mut seen = vec![false; ir.blocks.len()];
    while let Some(b) = pending.pop() {
        if b == site {
            return;
        }
        if !std::mem::replace(&mut seen[b], true) {
            pending.extend(ir.blocks[b].exit.targets());
        }
    }
    plan.direct_zero_lod = i.result;
    changes.push(Optimization::inst(
        "direct_zero_lod",
        i,
        "guard a direct level-zero sample and outline the full filter",
    ));
}

/// Group only surviving sites with the same view-floor contract. Keep
/// descriptor selection, null initialization and the sample on their
/// original control edges. A call is expensive for an isolated lookup.
pub(super) fn share_zero_lod(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    if ir.disable_optimizations || !super::wave::is_compute(ir) {
        return;
    }
    let mut calls = [Vec::new(), Vec::new()];
    for (b, block) in ir.blocks.iter().enumerate() {
        // A scheduled join can collapse several syntactic calls into one.
        if ir.sample_joins.skip_arm(b) {
            continue;
        }
        for i in &block.code {
            if let Some(floor) = zero_lod_shape(ir, plan, i) {
                calls[usize::from(floor)].push(i);
            }
        }
    }
    // Four independent copies of the full 2D filter are costly in code
    // size. Leave short sequences inline, including the single-site pass.
    for (floor, sites) in calls.iter().enumerate() {
        if sites.len() < 4 {
            continue;
        }
        for i in sites {
            plan.shared_zero_lod.insert(i.result.unwrap(), floor != 0);
            changes.push(Optimization::inst(
                "share_zero_lod",
                i,
                "share the guarded zero-level 2D filter across repeated samples",
            ));
            if floor != 0 && plan.inline_zero_view {
                changes.push(Optimization::inst(
                    "inline_zero_view",
                    i,
                    "inline the direct mip-zero checks and share the view-floor fallback",
                ));
            }
            if plan.packed_zero_lod {
                changes.push(Optimization::inst(
                    "packed_zero_lod",
                    i,
                    "select mip zero directly on a tagged linear clamp plane",
                ));
            }
        }
    }
}

/// This changes spatial precision. A different caller of the same helper
/// must never inherit a constant level from the first call.
pub(super) fn hardware_zero_lod(
    ir: &Shader,
    plan: &mut Plan,
    passes: &Passes,
    changes: &mut Vec<Optimization>,
) {
    use super::bindings::ResourceKind;
    if ir.disable_optimizations || !ir.can_refactor_float {
        return;
    }
    for (b, block) in ir.blocks.iter().enumerate() {
        if ir.sample_joins.skip_arm(b) {
            continue;
        }
        for i in &block.code {
            if !matches!(i.op, Op::Dx { opcode: 62, .. }) || bits(&ir.values, i.args[9]) != Some(0)
            {
                continue;
            }
            let id = i.result.unwrap();
            let r = &plan.access[plan.handles[&i.args[0]]];
            if !r.float16_filter
                || r.comparison
                || plan.shared_levels.contains(&id)
                || plan.level_calls.contains(id)
                || ir.sample_runs.contains(id)
            {
                continue;
            }
            let pass = match r.kind {
                ResourceKind::Texture2d { component: 9 } if passes.hardware_zero_lod => {
                    "hardware_zero_lod"
                }
                ResourceKind::Texture3d { component: 9 } if passes.hardware_volume_zero => {
                    "hardware_volume_zero"
                }
                _ => continue,
            };
            plan.hardware_zero_lod.insert(id);
            changes.push(Optimization::inst(
                pass,
                i,
                "use Metal interpolation for a live linear clamp view at mip zero",
            ));
        }
    }
}

/// Return whether this specialization must read the view-relative minimum.
pub(super) fn zero_lod_shape(ir: &Shader, plan: &Plan, i: &Inst) -> Option<bool> {
    use super::bindings::ResourceKind;
    if !matches!(i.op, Op::Dx { opcode: 62, .. })
        || bits(&ir.values, i.args[9]) != Some(0)
        || !i.args[6..9]
            .iter()
            .all(|&v| ir.undef(v) || bits(&ir.values, v) == Some(0))
    {
        return None;
    }
    let r = &plan.access[plan.handles[&i.args[0]]];
    (matches!(r.kind, ResourceKind::Texture2d { component: 9 })
        && r.float16_filter
        && !r.comparison
        && !r.globally_coherent
        && r.mip_guard.is_none())
    .then_some(!r.heap_lod_samplers.is_empty())
}

// MSL section 6.13.17 defines texture.fence() in terms of subsequent reads
// by this thread. Work backwards from every possible effect, independent of
// which handle names a texture. This also catches a read on just one edge,
// a barrier, an alias through another register and a back edge to the store.
// Keep all device publication, access qualifiers and command barriers.
fn terminal_texture_writes(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    tiles: bool,
    compat: bool,
) -> Result<()> {
    let is_tex_or_tb = |k: super::ResourceKind| {
        k.texture_component().is_some()
            || (compat && matches!(k, super::ResourceKind::TypedBuffer { .. }))
    };
    if !plan.access.iter().any(|r| r.write && is_tex_or_tb(r.kind)) {
        return Ok(());
    }
    let pred = cfg::predecessors(&ir.blocks)?;

    // A scalarized instruction may share a source location. Only annotate
    // locations that identify a single texture or typed-buffer store in the verified body.
    let mut stores = BTreeMap::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let is_store = match i.op {
            Op::Dx { opcode: 67, .. } => true,
            Op::Dx { opcode: 69, .. } if compat => i
                .args
                .first()
                .and_then(|h| plan.handles.get(h))
                .is_some_and(|&k| {
                    matches!(plan.access[k].kind, super::ResourceKind::TypedBuffer { .. })
                }),
            _ => false,
        };
        if is_store {
            *stores.entry(i.loc).or_insert(0usize) += 1;
        }
    }

    if compat {
        // Under compat mode, only a subsequent read/atomic on a potentially
        // aliasing UAV texture or a synchronization/call barrier can observe a
        // non-coherent texture store. Track singleton non-coherent `(space,
        // register)` keys independently so writing u0 then reading u1 omits
        // the per-thread flush on u0 (barriers and dynamic/indexed/coherent
        // UAV reads still conservatively observe every UAV texture).
        #[derive(Clone, Default)]
        struct Obs {
            all: bool,
            regs: std::collections::BTreeSet<(u32, u32)>,
        }
        impl Obs {
            fn merge(&mut self, other: &Self) -> bool {
                if self.all {
                    return false;
                }
                if other.all {
                    self.all = true;
                    self.regs.clear();
                    return true;
                }
                let mut changed = false;
                for &k in &other.regs {
                    changed |= self.regs.insert(k);
                }
                changed
            }
            fn record_inst(&mut self, i: &Inst, plan: &Plan) {
                if self.all {
                    return;
                }
                match i.op {
                    Op::Dx {
                        opcode: 60..=66 | 68 | 73 | 74 | 78 | 79 | 223 | 224,
                        ..
                    } => {
                        if let Some(&k) = i.args.first().and_then(|h| plan.handles.get(h)) {
                            let r = &plan.access[k];
                            if r.class == crate::DescriptorRangeType::Uav
                                && (r.kind.texture_component().is_some()
                                    || matches!(r.kind, crate::native_dxil::ResourceKind::TypedBuffer { .. }))
                            {
                                if r.count == Some(1)
                                    && !r.guarded_index()
                                    && !r.guarded_heap()
                                    && !r.globally_coherent
                                    && !r.raster_ordered
                                {
                                    self.regs.insert((r.space, r.register));
                                } else {
                                    self.all = true;
                                    self.regs.clear();
                                }
                            }
                        }
                    }
                    Op::Dx {
                        opcode: 80 | 157 | 159 | 244..=246,
                        ..
                    } => {
                        self.all = true;
                        self.regs.clear();
                    }
                    _ => {}
                }
            }
            fn observes(&self, r: &crate::native_dxil::ResourceAccess) -> bool {
                if self.all {
                    return true;
                }
                if r.count == Some(1) && !r.guarded_index() && !r.guarded_heap() {
                    self.regs.contains(&(r.space, r.register))
                } else {
                    !self.regs.is_empty()
                }
            }
        }
        let mut live_in = vec![Obs::default(); ir.blocks.len()];
        let mut live_out = vec![Obs::default(); ir.blocks.len()];
        let mut work: Vec<usize> = (0..ir.blocks.len()).collect();
        let mut in_work = vec![true; ir.blocks.len()];
        for (b, block) in ir.blocks.iter().enumerate() {
            for i in &block.code {
                live_in[b].record_inst(i, plan);
            }
        }
        while let Some(b) = work.pop() {
            in_work[b] = false;
            if !live_in[b].all && live_in[b].regs.is_empty() {
                continue;
            }
            let cur = live_in[b].clone();
            for &p in &pred[b] {
                let changed = live_out[p].merge(&cur) | live_in[p].merge(&cur);
                if changed && !std::mem::replace(&mut in_work[p], true) {
                    work.push(p);
                }
            }
        }
        for (b, block) in ir.blocks.iter().enumerate() {
            let mut seen = std::mem::take(&mut live_out[b]);
            for i in block.code.iter().rev() {
                let is_tracked_store = match i.op {
                    Op::Dx { opcode: 67, .. } => true,
                    Op::Dx { opcode: 69, .. } => true,
                    _ => false,
                };
                if is_tracked_store && stores.get(&i.loc).copied() == Some(1) {
                    let r = &plan.access[plan.handles[&i.args[0]]];
                    let kind_ok = if matches!(i.op, Op::Dx { opcode: 67, .. }) {
                        r.kind.texture_component().is_some()
                    } else {
                        matches!(r.kind, super::ResourceKind::TypedBuffer { .. })
                    };
                    if kind_ok {
                        if !seen.observes(r)
                            && !r.atomic
                            && !r.globally_coherent
                            && !r.raster_ordered
                            && r.needs_texture_read_write_for(&plan.access, !plan.ordered.typed(r))
                            && plan.terminal_texture_writes.insert(i.loc)
                        {
                            changes.push(Optimization::inst(
                                "terminal_texture_writes",
                                i,
                                "no subsequent aliasing UAV texture/typed-buffer read or barrier on any path, omit the per-thread fence",
                            ));
                        }
                        continue;
                    }
                }
                seen.record_inst(i, plan);
            }
        }
        return Ok(());
    }

    let last: Vec<_> = ir
        .blocks
        .iter()
        .map(|b| b.code.iter().rfind(|i| !pure(i)))
        .collect();
    let mut work: Vec<_> = (0..last.len()).filter(|&b| last[b].is_some()).collect();
    let mut later = vec![false; last.len()];
    while let Some(b) = work.pop() {
        for &p in &pred[b] {
            if !std::mem::replace(&mut later[p], true) {
                work.push(p);
            }
        }
    }
    for (b, site) in last.into_iter().enumerate() {
        let Some(i) = site else { continue };
        if later[b] || !matches!(i.op, Op::Dx { opcode: 67, .. }) || stores[&i.loc] != 1 {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        if !r.atomic
            && !r.globally_coherent
            && r.kind.texture_component().is_some()
            && r.needs_texture_read_write(&plan.access)
            && plan.terminal_texture_writes.insert(i.loc)
        {
            changes.push(Optimization::inst(
                "terminal_texture_writes",
                i,
                "no subsequent memory operation on any path, omit the per-thread texture fence",
            ));
            if tiles && super::texture::fixed_uav_2d(r) {
                if let Some(earlier) = terminal_tile(ir, &ir.blocks[b].code, &stores) {
                    for store in earlier {
                        plan.terminal_texture_writes.insert(store.loc);
                        changes.push(Optimization::inst(
                            "terminal_tiles",
                            store,
                            "only disjoint stores follow in a terminal 2x2 UAV tile",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The caller proved that no effect follows the last store on any path.
/// Only cross pure instructions within this block. Requiring the same SSA
/// handle keeps descriptor selection and all access qualifiers identical.
fn terminal_tile<'a>(
    ir: &Shader,
    code: &'a [Inst],
    stores: &BTreeMap<Location, usize>,
) -> Option<[&'a Inst; 3]> {
    let mut effects = code.iter().rev().filter(|i| !pure(i));
    let d = effects.next()?;
    let c = effects.next()?;
    let b = effects.next()?;
    let a = effects.next()?;
    if ![a, b, c].iter().all(|i| {
        matches!(i.op, Op::Dx { opcode: 67, .. })
            && i.args[0] == d.args[0]
            && stores[&i.loc] == 1
    }) {
        return None;
    }

    // Both base coordinates are even, including when the shift wraps.
    // Setting bit zero gives the other texel on that axis. Require the
    // Cartesian product, not just four different SSA coordinate pairs.
    let operand = |id: Id, op: u32| {
        let i = code.iter().find(|i| i.result == Some(id))?;
        let [lhs, rhs] = i.args[..] else { return None };
        (ir.values[id].ty == UINT
            && matches!(i.op, Op::Binary { code, flags: 0 } if code == op)
            && bits(&ir.values, rhs) == Some(1))
        .then_some(lhs)
    };
    let (x, y) = (a.args[1], a.args[2]);
    let (right, bottom) = (d.args[1], d.args[2]);
    operand(x, 7)?;
    operand(y, 7)?;
    (operand(right, 11)? == x
        && operand(bottom, 11)? == y
        && b.args[1..3] == [right, y]
        && c.args[1..3] == [x, bottom])
        .then_some([a, b, c])
}

/// An indexed draw directory and the original table are immutable for a draw.
/// Carry the last checked texture row across an edge only when every incoming
/// path leaves that row in the per-lane slot. A lane that failed the original
/// check already took the rejection exit. A derivative (including any elected
/// lookup), an effect or an unknown instruction ends that proof.
/// Slot reuse alone keeps every null test, read and access contract.
pub(super) fn reuse_texture_slots(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    use super::{graphics, indexed};
    if ir.disable_optimizations || plan.indexed_draw() != Some(crate::ShaderStage::Fragment) {
        return;
    }
    let (Ok(order), Ok(pred)) = (cfg::order(&ir.blocks), cfg::predecessors(&ir.blocks)) else {
        return;
    };
    // A single reverse-postorder pass suffices. An unseen predecessor
    // (including every loop backedge) contributes None. In particular a
    // loop-carried index must be checked again for each dynamic definition.
    let mut outgoing = vec![None; ir.blocks.len()];
    for block in order {
        let mut selected = pred[block].split_first().and_then(|(&first, rest)| {
            let row = outgoing[first]?;
            rest.iter()
                .all(|&p| outgoing[p] == Some(row))
                .then_some(row)
        });
        for i in &ir.blocks[block].code {
            if graphics::derivative(i) {
                selected = None;
                continue;
            }
            if !matches!(
                i.op,
                Op::Dx {
                    opcode: 62 | 63 | 66 | 72,
                    ..
                }
            ) {
                // Loading inline root words cannot rebind a texture or
                // publish a fault. Keep ordinary CBV and table accesses
                // as barriers. AnnotateHandle only verifies the type.
                let inline = matches!(i.op, Op::Dx { opcode: 59, .. })
                    && matches!(
                        plan.access[plan.handles[&i.args[0]]].binding,
                        super::Binding::Constants { .. }
                    );
                if !inline && !pure(i) && !matches!(i.op, Op::Dx { opcode: 216, .. }) {
                    selected = None;
                }
                continue;
            }
            let Some(id) = i.result else {
                selected = None;
                continue;
            };
            if plan.load_lanes.get(&id) == Some(&0)
                || !indexed::selection(plan, i).is_some_and(|a| a.guarded_texture)
            {
                selected = None;
                continue;
            }
            // Multiple annotations of one createHandleFromBinding point
            // to the same verified row, including the exact SSA index.
            let row = plan.handles[&i.args[0]];
            if selected.replace(row) == Some(row) {
                plan.reused_texture_slots.insert(id);
                changes.push(Optimization::inst(
                    "reuse_texture_slots",
                    i,
                    "reuse the pixel texture slot checked on every incoming path",
                ));
            }
        }
        outgoing[block] = selected;
    }
}

/// Only report checked operations that survive the independent range proof.
/// Linked lowerings can share an MSL preamble across unlike stages and
/// are excluded by the caller.
pub(super) fn predicate_scalars(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    requested: super::math::Predicated,
) {
    let mut active = super::math::Predicated::default();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let (pass, reason) = match i.op {
            Op::Dx { opcode: 22, .. }
                if i.result
                    .is_some_and(|id| plan.coordinate_fractions.contains(&id)) =>
            {
                continue
            }
            Op::Dx { opcode: 22, .. } if requested.bounded_fraction => {
                active.bounded_fraction = true;
                (
                    "bounded_fraction",
                    "cap Frc at integral binary32 endpoints and restore nonfinite results",
                )
            }
            Op::Dx { opcode: 22, .. } => (
                "predicated_scalars",
                "guard the fractional part of nonfinite inputs",
            ),
            Op::Cast(3)
                if i.result.is_some_and(|id| {
                    plan.coordinate_casts.contains_key(&id) || plan.guarded_floors.direct(id)
                }) =>
            {
                continue
            }
            Op::Cast(3) if requested.compact_ftou => {
                active.compact_ftou = true;
                (
                    "compact_ftou",
                    "cap the input below 2^32 and restore unsigned overflow with a mask",
                )
            }
            Op::Cast(3 | 4) => (
                "predicated_scalars",
                "select a representable input before float-to-integer conversion",
            ),
            _ => continue,
        };
        plan.predicated_scalars = Some(active);
        changes.push(Optimization::inst(pass, i, reason));
    }
}

/// Reuse a dominating mip-zero dimensions result for exactly the same
/// checked view. Track the producer SSA id as well as the descriptor row:
/// a join of different producers cannot name either source in every lane.
pub(super) fn mip_extents(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    use super::{indexed, ResourceKind};
    if ir.disable_optimizations
        || plan.reused_texture_slots.is_empty()
        || plan.indexed_draw() != Some(crate::ShaderStage::Fragment)
    {
        return;
    }
    let (Ok(order), Ok(pred)) = (cfg::order(&ir.blocks), cfg::predecessors(&ir.blocks)) else {
        return;
    };
    let mut outgoing = vec![None; ir.blocks.len()];
    for block in order {
        // Unseen backedges never provide a previous iteration's extent.
        let mut base = pred[block].split_first().and_then(|(&first, rest)| {
            let shape = outgoing[first]?;
            rest.iter()
                .all(|&p| outgoing[p] == Some(shape))
                .then_some(shape)
        });
        for i in &ir.blocks[block].code {
            let Some(view) = indexed::selection(plan, i).filter(|a| a.guarded_texture) else {
                continue;
            };
            let Some(id) = i.result else {
                base = None;
                continue;
            };
            // Existing checked-slot reuse proves the selector is unchanged
            // and the original lookup, including fault handling, ran.
            let row = plan.handles[&i.args[0]];
            if !plan.reused_texture_slots.contains(&id) {
                base = None;
            }
            if !matches!(i.op, Op::Dx { opcode: 72, .. })
                || !matches!(view.kind, ResourceKind::Texture2d { .. })
            {
                continue;
            }
            if let Some((_, producer)) = base.filter(|&(old, _)| old == row) {
                plan.mip_extents.insert(id, producer);
                plan.mip_bases.insert(producer);
                changes.push(Optimization::inst(
                    "mip_extents",
                    i,
                    "derive the queried mip from the same view's level-zero dimensions",
                ));
            } else if bits(&ir.values, i.args[1]) == Some(0) {
                base = Some((row, id));
            }
        }
        outgoing[block] = base;
    }
}

/// The root and the stage's table directory are invariant during a draw.
/// Only share the record base. Range checks, page reads, null tags and
/// fault publication remain at each executed selection.
pub(super) fn share_texture_base(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    passes: Passes,
) {
    use super::{indexed, Binding, ResourceKind};
    if ir.disable_optimizations || plan.indexed_draw() != Some(crate::ShaderStage::Fragment) {
        return;
    }
    let Ok(Some(range)) = indexed::texture_range(&plan.access) else {
        return;
    };
    if !matches!(range.kind, ResourceKind::Texture2d { component: 9 })
        || !matches!(range.binding, Binding::Table { .. })
    {
        return;
    }
    let mut sites = ir.blocks.iter().flat_map(|b| &b.code).filter(|i| {
        i.result.is_some_and(|id| {
            !plan.reused_texture_slots.contains(&id) && plan.load_lanes.get(&id) != Some(&0)
        }) && indexed::selection(plan, i).is_some_and(|a| a.guarded_texture)
    });
    if let (Some(first), Some(_)) = (sites.next(), sites.next()) {
        changes.push(Optimization::inst(
            "share_texture_base",
            first,
            "share the checked texture table or directory base across pixel selections",
        ));
        plan.shared_texture_base = true;
        if passes.predicated_pages {
            plan.predicated_pages = true;
            changes.push(Optimization::inst(
                "predicated_pages",
                first,
                "select in-range sparse page metadata or the dense table layout",
            ));
            if passes.conditional_page_address {
                plan.conditional_page_address = true;
                changes.push(Optimization::inst(
                    "conditional_page_address",
                    first,
                    "form the directory address only for a valid sparse page",
                ));
            }
            if passes.directory_loads
                && matches!(indexed::contract(&plan.access), Ok(Some(owner))
                    if owner.guarded_texture && !owner.guarded_raw)
            {
                plan.directory_loads = true;
                changes.push(Optimization::inst(
                    "directory_loads",
                    first,
                    "read the immutable texture directory fields under one tag check",
                ));
                if passes.directory_owner {
                    plan.directory_owner = true;
                    changes.push(Optimization::inst(
                        "directory_owner",
                        first,
                        "select a readable owner before loading immutable texture directory fields",
                    ));
                }
            }
        }
    }
}

/// Submission must still prove alignment, declared length, lifetime
/// and absence of overlapping writes for every root CBV. The static
/// atomic classification alone cannot establish physical disjointness.
pub(super) fn constant_root(plan: &Plan, r: &super::bindings::ResourceAccess) -> bool {
    use super::bindings::{Binding, ResourceKind};
    use crate::DescriptorRangeType as Class;
    r.class == Class::Cbv
        && matches!(r.kind, ResourceKind::ConstantBuffer { bytes: 1..=65536 })
        && matches!(r.binding, Binding::Root { offset } if offset % 4 == 0)
        && !r.globally_coherent
        && !r.raster_ordered
        && !r.atomic
        && !r.write
        && !plan.ordered.typed(r)
        && !super::memory::atomic::may_alias_for(&plan.access, r, plan.compat)
}

/// Ordinary legacy CBV loads in an untyped fragment root.
pub(super) fn constant_cbv(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    if ir.disable_optimizations {
        return;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let (Op::Dx { opcode: 59, .. }, Some(id)) = (&i.op, i.result) else {
            continue;
        };
        let r = &plan.access[plan.handles[&i.args[0]]];
        if constant_root(plan, r) {
            plan.constant_cbv.insert(id);
            changes.push(Optimization::inst(
                "constant_cbv",
                i,
                "select the checked root CBV word in the constant address space",
            ));
        }
    }
}

/// Only explicit gradients survive movement into a helper without an
/// implicit derivative. Keep the offset literal and require the same
/// footprint and view-floor contract at every selected call.
pub(super) fn gradient_shape(ir: &Shader, plan: &Plan, i: &Inst) -> bool {
    use super::bindings::ResourceKind;
    if !matches!(i.op, Op::Dx { opcode: 63, .. })
        || !ir.undef(i.args[15])
        || !i.args[6..9]
            .iter()
            .all(|&v| ir.undef(v) || bits(&ir.values, v) == Some(0))
    {
        return false;
    }
    let r = &plan.access[plan.handles[&i.args[0]]];
    matches!(r.kind, ResourceKind::Texture2d { component: 9 })
        && r.float16_filter
        && !r.comparison
        && !r.globally_coherent
        && r.mip_guard.is_none()
        && r.heap_lod_samplers.is_empty()
}

pub(super) fn share_gradients(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    short_lines: bool,
) {
    if ir.disable_optimizations {
        return;
    }
    let sites: Vec<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| gradient_shape(ir, plan, i))
        .collect();
    if sites.len() < 4 {
        return;
    }
    plan.short_gradient_lines = short_lines;
    for i in sites {
        plan.shared_gradients.insert(i.result.unwrap());
        changes.push(Optimization::inst(
            "share_gradients",
            i,
            "share an explicit 2D gradient filter after descriptor validation",
        ));
        if short_lines {
            changes.push(Optimization::inst(
                "short_gradient_lines",
                i,
                "inline one and two ordinary taps with the full packed and long-line fallback",
            ));
        }
    }
}

/// Keep the expensive packed-texture fallback out of the ordinary
/// hardware sampling path. Share only repeated calls of the same shape.
/// The caller still computes all derivatives, limits, and mip choices.
pub(super) fn share_filters(ir: &Shader, plan: &mut Plan, changes: &mut Vec<Optimization>) {
    use super::bindings::ResourceKind;
    if ir.disable_optimizations {
        return;
    }
    let mut calls = [Vec::new(), Vec::new()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Op::Dx {
            opcode: op @ 60..=63,
            ..
        } = i.op
        else {
            continue;
        };
        // A shared gradient already owns this fallback. Leave the
        // remaining implicit samples in their original derivative scopes.
        if i.result.is_some_and(|v| plan.shared_gradients.contains(&v)) {
            continue;
        }
        let r = &plan.access[plan.handles[&i.args[0]]];
        if matches!(r.kind, ResourceKind::Texture2d { component: 9 })
            && r.float16_filter
            && !r.comparison
            && !r.globally_coherent
            && r.heap_lod_samplers.is_empty()
            && (op == 62 || ir.undef(*i.args.last().unwrap()))
        {
            calls[usize::from(op != 62)].push(i);
        }
    }
    for (line, sites) in calls.iter().enumerate() {
        if sites.len() < 2 {
            continue;
        }
        for i in sites {
            plan.shared_filters.insert(i.result.unwrap(), line != 0);
            changes.push(Optimization::inst(
                "share_filters",
                i,
                "share a repeated 2D packed filter after the original footprint",
            ));
        }
    }
}

/// The single-location fallback already proved an ordinary float 2D
/// sample without a comparison or a per-view floor. Exclude projected
/// mips and nonzero offsets. Metal requires the latter to stay literals.
pub(super) fn level_shape(ir: &Shader, plan: &Plan, i: &Inst) -> bool {
    matches!(i.op, Op::Dx { opcode: 62, .. })
        && i.result.and_then(|id| plan.shared_filters.get(&id)) == Some(&false)
        && plan.access[plan.handles[&i.args[0]]].mip_guard.is_none()
        && i.args[6..9]
            .iter()
            .all(|&v| ir.undef(v) || bits(&ir.values, v) == Some(0))
}

pub(super) fn share_levels(
    ir: &Shader,
    plan: &mut Plan,
    changes: &mut Vec<Optimization>,
    endpoints: bool,
) {
    if ir.disable_optimizations {
        return;
    }
    let sites: Vec<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| level_shape(ir, plan, i))
        .collect();
    if sites.len() < 4 {
        return;
    }
    plan.level_endpoints = endpoints;
    for i in sites {
        plan.shared_levels.insert(i.result.unwrap());
        if endpoints {
            changes.push(Optimization::inst(
                "level_endpoints",
                i,
                "take a direct sample at a proven first or last mip",
            ));
        }
        changes.push(Optimization::inst(
            "share_levels",
            i,
            "share the explicit 2D mip filter after the original texture and sampler selection",
        ));
    }
}

fn pure(i: &Inst) -> bool {
    match i.op {
        Op::Dx { opcode, .. } => {
            matches!(opcode, 93..=96) || super::math::signature(opcode).is_some()
        }
        _ => matches!(
            i.op,
            Op::Binary { .. }
                | Op::Cast(_)
                | Op::Compare { .. }
                | Op::Select
                | Op::Phi(_)
                | Op::Extract(_)
        ),
    }
}

pub(super) fn bits(values: &[Value], id: Id) -> Option<u32> {
    match values[id].data {
        Data::Zero => Some(0),
        Data::Bits(x) => x.try_into().ok(),
        _ => None,
    }
}

/// Only exact bit manipulations and unflagged integer operations. Skip
/// exceptional divisions, oversized shifts, poison promises and host FP.
fn binary(code: u32, x: u32, y: u32) -> Option<u32> {
    Some(match code {
        0 => x.wrapping_add(y),
        1 => x.wrapping_sub(y),
        2 => x.wrapping_mul(y),
        3 => x.checked_div(y)?,
        4 => (x as i32).checked_div(y as i32)? as u32,
        5 => x.checked_rem(y)?,
        6 => (x as i32).checked_rem(y as i32)? as u32,
        7 => x.checked_shl(y)?,
        8 => x.checked_shr(y)?,
        9 => (x as i32).checked_shr(y)? as u32,
        10 => x & y,
        11 => x | y,
        12 => x ^ y,
        _ => return None,
    })
}

fn fold(values: &[Value], id: Id, i: &Inst) -> Option<u32> {
    let a = &i.args;
    let x = bits(values, *a.first()?)?;
    let y = || bits(values, a[1]);
    Some(match i.op {
        Op::Binary { code, flags: 0 } if matches!(values[id].ty, UINT | BOOL) => {
            binary(code, x, y()?)?
        }
        Op::Cast(0) if values[id].ty == BOOL && values[a[0]].ty == UINT => x & 1,
        Op::Cast(1) if values[id].ty == UINT && values[a[0]].ty == BOOL => x,
        Op::Cast(2) if values[id].ty == UINT && values[a[0]].ty == BOOL => 0u32.wrapping_sub(x),
        Op::Cast(11)
            if matches!(
                (values[id].ty, values[a[0]].ty),
                (FLOAT, UINT) | (UINT, FLOAT)
            ) =>
        {
            x
        }
        Op::Compare {
            predicate: p @ 32..=41,
            flags: 0,
        } if matches!(values[a[0]].ty, UINT | BOOL) => {
            let y = y()?;
            let (s, t) = (x as i32, y as i32);
            u32::from(match p {
                32 => x == y,
                33 => x != y,
                34 => x > y,
                35 => x >= y,
                36 => x < y,
                37 => x <= y,
                38 => s > t,
                39 => s >= t,
                40 => s < t,
                41 => s <= t,
                _ => unreachable!(),
            })
        }
        _ => return None,
    })
}

fn identity(values: &[Value], id: Id, i: &Inst) -> Option<Id> {
    let a = &i.args;
    match i.op {
        Op::Select if a[1] == a[2] => Some(a[1]),
        Op::Select => Some(if bits(values, a[0])? != 0 { a[1] } else { a[2] }),
        Op::Phi(_) if !matches!(values[a[0]].data, Data::Undef) && a.iter().all(|v| *v == a[0]) => {
            Some(a[0])
        }
        Op::Binary { code, flags: 0 } if values[id].ty == UINT => {
            match (code, bits(values, a[0]), bits(values, a[1])) {
                (0 | 1 | 7..=9 | 11 | 12, _, Some(0))
                | (2..=4, _, Some(1))
                | (10, _, Some(u32::MAX)) => Some(a[0]),
                (0 | 11 | 12, Some(0), _) | (2, Some(1), _) | (10, Some(u32::MAX), _) => Some(a[1]),
                _ => None,
            }
        }
        _ => None,
    }
}

/// These expressions have deterministic bit results. Their types are fixed
/// by the opcode and operand IDs. Never CSE floating arithmetic, memory,
/// atomics, queries, derivatives or subgroup results, even in one block.
#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum Expression {
    Binary(u32, u32),
    Compare(u32),
    Extract(u32),
    ThreadId(u32),
}
fn key(values: &[Value], id: Id, i: &Inst) -> Option<(Expression, Vec<Id>)> {
    Some((
        match i.op {
            Op::Binary { code, flags } if matches!(values[id].ty, UINT | ULONG | BOOL) => {
                Expression::Binary(code, flags)
            }
            Op::Compare {
                predicate,
                flags: 0,
            } if matches!(values[i.args[0]].ty, UINT | ULONG | BOOL) => {
                Expression::Compare(predicate)
            }
            Op::Extract(n) => Expression::Extract(n),
            Op::Dx {
                opcode: op @ 93..=96,
                ..
            } => Expression::ThreadId(op),
            _ => return None,
        },
        i.args.clone(),
    ))
}

fn canonical(aliases: &mut [Id], mut id: Id) -> Id {
    while aliases[id] != id {
        aliases[id] = aliases[aliases[id]];
        id = aliases[id];
    }
    id
}

// Validation of the original DXIL rejects a WaveOps metadata mismatch.
// ComputeWaveRequirement is reconstructed from those original bytes on
// cache hits, even if no wave instruction survives. The active population
// and the size of a partial threadgroup never change the reported width.
fn specialize_width(ir: &mut Shader, changes: &mut Vec<Optimization>) {
    let Some(width) = super::wave::group_width(ir) else {
        return;
    };
    for block in &mut ir.blocks {
        block.code.retain(|i| {
            if !matches!(i.op, Op::Dx { opcode: 112, .. }) {
                return true;
            }
            let Some(id) = i.result else { return true };
            ir.values[id].data = Data::Bits(u64::from(width));
            changes.push(Optimization::inst(
                "checked_wave_width",
                i,
                format!("compute pipeline requires {width} lanes"),
            ));
            false
        });
    }
}

// A folded width test and a literal can agree at a merge without having
// the same SSA ID. Require an exact integer constant on every input.
fn constant_phi(values: &[Value], id: Id, i: &Inst) -> Option<u32> {
    if !matches!(i.op, Op::Phi(_)) || !matches!(values[id].ty, BOOL | UINT) {
        return None;
    }
    let x = bits(values, *i.args.first()?)?;
    i.args
        .iter()
        .all(|&v| bits(values, v) == Some(x))
        .then_some(x)
}

enum Rewrite {
    RepeatedTexels(BTreeMap<Id, Id>),
    WavePredicates(BTreeMap<Id, Id>),
    Simplify { specialized: bool },
    Identities(Vec<Option<identities::Fact>>),
    CommonExpressions,
}

fn rewrite(ir: &mut Shader, mut mode: Rewrite, changes: &mut Vec<Optimization>) -> Result<()> {
    let mut aliases: Vec<_> = (0..ir.values.len()).collect();
    let mut replaced = false;
    for b in cfg::order(&ir.blocks)? {
        let mut expressions = BTreeMap::new();
        ir.blocks[b].code.retain_mut(|i| {
            for id in &mut i.args {
                *id = canonical(&mut aliases, *id);
            }
            if !matches!(mode, Rewrite::RepeatedTexels(_)) && !pure(i) {
                expressions.clear();
                return true;
            }
            let Some(id) = i.result else { return true };
            let (pass, other) = if let Rewrite::RepeatedTexels(pairs) = &mode {
                let Some(&first) = pairs.get(&id) else {
                    return true;
                };
                ("repeated_texels", first)
            } else if let Rewrite::WavePredicates(pairs) = &mode {
                let Some(&x) = pairs.get(&id) else {
                    return true;
                };
                ("wave_predicates", x)
            } else if let Rewrite::Identities(facts) = &mut mode {
                let Some(other) = identities::observe(facts, &ir.values, id, i) else {
                    return true;
                };
                ("scalar_identities", other)
            } else if matches!(mode, Rewrite::CommonExpressions) {
                let Some(key) = key(&ir.values, id, i) else {
                    return true;
                };
                ("common_expressions", *expressions.entry(key).or_insert(id))
            } else {
                if let Some(x) = fold(&ir.values, id, i)
                    .map(u64::from)
                    .or_else(|| super::unsigned64::fold(&ir.values, id, i))
                    .or_else(|| match mode {
                        Rewrite::Simplify { specialized: true } => {
                            constant_phi(&ir.values, id, i).map(u64::from)
                        }
                        _ => None,
                    })
                {
                    changes.push(Optimization::inst(
                        "simplify",
                        i,
                        format!("exact constant {x:#010x}"),
                    ));
                    ir.values[id].data = Data::Bits(x);
                    return false;
                }
                let Some(other) = identity(&ir.values, id, i) else {
                    return true;
                };
                ("simplify", other)
            };
            let other = canonical(&mut aliases, other);
            if other == id {
                return true;
            }
            aliases[id] = other;
            replaced = true;
            changes.push(Optimization::inst(
                pass,
                i,
                format!("equivalent to %{other}"),
            ));
            false
        });
    }
    // Back-edge uses can precede the definition that was just replaced.
    if replaced {
        for b in &mut ir.blocks {
            for i in &mut b.code {
                for id in &mut i.args {
                    *id = canonical(&mut aliases, *id);
                }
            }
            match &mut b.exit {
                Exit::Branch { cond, .. } | Exit::Switch { selector: cond, .. } => {
                    *cond = canonical(&mut aliases, *cond)
                }
                _ => {}
            }
        }
    }
    Ok(())
}

// A completed prefix can contain wave votes and barriers. Reject any
// candidate from which a lane-sensitive instruction is still reachable,
// including through a loop back-edge. Keep memory order and participation.
fn safe_suffix(ir: &Shader, pred: &[Vec<usize>]) -> Vec<bool> {
    use crate::native_dxil::{graphics, memory, ray_query, wave};
    let mut safe = vec![true; pred.len()];
    let mut stack = Vec::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        if block.code.iter().any(|i| match i.op {
            Op::Dx { opcode, .. } => {
                wave::is_opcode(opcode)
                    || ray_query::is_opcode(opcode)
                    || graphics::derivative(i)
                    || matches!(opcode,70|78..=80|244..=246)
            }
            Op::Memory(memory::Access::Atomic(_)) => true,
            _ => false,
        }) {
            stack.push(b)
        }
    }
    while let Some(b) = stack.pop() {
        if std::mem::replace(&mut safe[b], false) {
            stack.extend(pred[b].iter().copied());
        }
    }
    safe
}

/// Drop untaken edges, then unreachable blocks. Multiple switch edges can
/// target one block. Phi multiplicity tracks the new predecessor multiset.
fn prune(
    ir: &mut Shader,
    original: &mut Vec<usize>,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    let mut changed = false;
    for (n, b) in ir.blocks.iter_mut().enumerate() {
        let to = match &b.exit {
            Exit::Branch { cond, yes, no } => {
                bits(&ir.values, *cond).map(|x| if x != 0 { *yes } else { *no })
            }
            Exit::Switch {
                selector,
                default,
                cases,
            } => bits(&ir.values, *selector).map(|x| {
                cases
                    .iter()
                    .find(|c| c.0 == x)
                    .map(|c| c.1)
                    .unwrap_or(*default)
            }),
            _ => None,
        };
        if let Some(to) = to {
            b.exit = Exit::Jump(to);
            changed = true;
            changes.push(Optimization::flow(
                original[n],
                format!("constant edge to block {}", original[to]),
            ));
        }
    }
    let order = cfg::order(&ir.blocks)?;
    if !changed && order.len() == ir.blocks.len() {
        return Ok(());
    }
    let mut remap = vec![None; ir.blocks.len()];
    for b in order {
        remap[b] = Some(0);
    }
    let mut origins = vec![];
    for (old, to) in remap.iter_mut().enumerate() {
        if let Some(to) = to {
            *to = origins.len();
            origins.push(original[old]);
        } else {
            changes.push(Optimization::flow(original[old], "unreachable block"));
        }
    }
    let update = |b: &mut usize| *b = remap[*b].expect("reachable edge");
    ir.blocks = std::mem::take(&mut ir.blocks)
        .into_iter()
        .enumerate()
        .filter_map(|(n, mut b)| {
            remap[n]?;
            match &mut b.exit {
                Exit::Return => {}
                Exit::Jump(to) => update(to),
                Exit::Branch { yes, no, .. } => {
                    update(yes);
                    update(no);
                }
                Exit::Switch { default, cases, .. } => {
                    update(default);
                    for (_, to) in cases {
                        update(to);
                    }
                }
            }
            Some(b)
        })
        .collect();
    *original = origins;
    let pred = cfg::predecessors(&ir.blocks)?;
    for (b, predecessors) in ir.blocks.iter_mut().zip(pred) {
        let mut counts = BTreeMap::new();
        for p in predecessors {
            *counts.entry(p).or_insert(0usize) += 1;
        }
        for i in &mut b.code {
            let Op::Phi(from) = &mut i.op else { break };
            let mut remaining = counts.clone();
            let old = from.len();
            for (p, v) in std::mem::take(from)
                .into_iter()
                .zip(std::mem::take(&mut i.args))
            {
                let Some(to) = remap[p] else { continue };
                let Some(n) = remaining.get_mut(&to) else {
                    continue;
                };
                if *n != 0 {
                    *n -= 1;
                    from.push(to);
                    i.args.push(v);
                }
            }
            let removed = old - from.len();
            if removed != 0 {
                changes.push(Optimization::inst(
                    "prune_control_flow",
                    i,
                    format!("removed {removed} incoming edges"),
                ));
            }
        }
    }
    Ok(())
}

/// Trace uses backwards from effects and terminators. This can remove dead
/// cycles of loop phis. Unknown effects retain every operand.
fn dead_values(ir: &mut Shader, changes: &mut Vec<Optimization>) -> Vec<bool> {
    let mut defs = vec![None; ir.values.len()];
    let mut stack = vec![];
    for b in &ir.blocks {
        stack.extend(b.exit.operand());
        for i in &b.code {
            if let Some(id) = i.result.filter(|_| pure(i)) {
                defs[id] = Some(i.args.as_slice());
            } else {
                stack.extend_from_slice(&i.args);
            }
        }
    }
    let mut live = vec![false; defs.len()];
    while let Some(id) = stack.pop() {
        if !std::mem::replace(&mut live[id], true) {
            if let Some(args) = defs[id] {
                stack.extend_from_slice(args);
            }
        }
    }
    for b in &mut ir.blocks {
        b.code.retain(|i| {
            if pure(i) && i.result.is_some_and(|id| !live[id]) {
                changes.push(Optimization::inst(
                    "dead_values",
                    i,
                    "no path to a live use or effect",
                ));
                false
            } else {
                true
            }
        });
    }
    live
}

/// Direct projections select one component. Any other use of a resource
/// result conservatively observes all four, including forwarding through phi.
pub(super) fn used_lanes(ir: &Shader) -> Vec<u32> {
    let mut used = vec![0u32; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Op::Extract(lane @ 0..=3) = i.op {
            used[i.args[0]] |= 1 << lane;
        } else {
            for &arg in &i.args {
                used[arg] = 15;
            }
        }
    }
    used
}

/// This is a lowering decision on an already verified graph. Every requested
/// lane is checked before selection. Scalarize legacy address-only loads even
/// in baseline mode because no descriptor size can protect invented reads.
/// Optional narrowing never changes an ordinary UAV's explicit load mask.
pub(super) fn select_lanes(
    ir: &Shader,
    plan: &mut Plan,
    optional: bool,
    changes: &mut Vec<Optimization>,
) -> Result<()> {
    use super::bindings::{Binding, ResourceKind};
    use crate::DescriptorRangeType as Class;
    let used = used_lanes(ir);
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let Op::Dx {
            opcode: op @ (59 | 68 | 139),
            ..
        } = i.op
        else {
            continue;
        };
        let r = &plan.access[plan.handles[&i.args[0]]];
        if !matches!(
            r.kind,
            ResourceKind::ConstantBuffer { .. }
                | ResourceKind::Raw
                | ResourceKind::Structured { .. }
        ) {
            continue;
        }
        let id = i.result.unwrap();
        if let Binding::Constants { words, .. } = r.binding {
            if used[id] != 0 {
                let row = ir.uint(i.args[1]).map_err(|_| {
                    super::unsupported("dynamic row in inline root constants").at(i.loc)
                })?;
                let end = u64::from(row) * 4 + u64::from(32 - used[id].leading_zeros());
                if end > u64::from(words) {
                    return Err(invalid(format!(
                        "inline CBV needs {end} words, root supplies {words}"
                    ))
                    .at(i.loc));
                }
            }
        }
        let required = op != 139 && matches!(r.binding, Binding::Root { .. });
        if !required && (!optional || r.class == Class::Uav) {
            continue;
        }
        let Some(mask) = plan.load_lanes.get_mut(&id) else {
            continue;
        };
        let next = *mask & used[id];
        if next != *mask {
            if optional {
                changes.push(Optimization::inst(
                    "narrow_reads",
                    i,
                    format!(
                        "only extracted words are observable, mask {:#x} -> {next:#x}",
                        *mask
                    ),
                ));
            }
            *mask = next;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    mod bounded_saturates;
    mod observed;

    fn inst(id: usize, op: Op, args: &[Id]) -> Inst {
        Inst {
            loc: Location {
                block: 0,
                instruction: id,
            },
            result: Some(id),
            op,
            args: args.to_vec(),
        }
    }

    #[test]
    fn specialized_phis_require_agreement_on_all_edges() {
        for ty in [BOOL, UINT, FLOAT] {
            let phi = inst(2, Op::Phi(vec![0, 1]), &[0, 1]);
            let mut values =
                [Data::Zero, Data::Bits(0), Data::Result].map(|data| Value { ty, data });
            assert_eq!(constant_phi(&values, 2, &phi), (ty != FLOAT).then_some(0));
            for other in [Data::Bits(1), Data::Undef, Data::Result] {
                values[1].data = other;
                assert_eq!(constant_phi(&values, 2, &phi), None);
            }
        }
    }

    fn empty_arms() -> Shader {
        let values = vec![
            Value {
                ty: BOOL,
                data: Data::Result,
            },
            Value {
                ty: FLOAT,
                data: Data::Bits(0),
            },
            Value {
                ty: FLOAT,
                data: Data::Bits(0x8000_0000),
            },
            Value {
                ty: FLOAT,
                data: Data::Result,
            },
            Value {
                ty: FLOAT,
                data: Data::Result,
            },
        ];
        let blocks = vec![
            Block {
                code: vec![inst(
                    0,
                    Op::Compare {
                        predicate: 2,
                        flags: 0,
                    },
                    &[1, 2],
                )],
                exit: Exit::Branch {
                    cond: 0,
                    yes: 1,
                    no: 2,
                },
            },
            Block {
                code: vec![],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![
                    inst(3, Op::Phi(vec![1, 2]), &[1, 2]),
                    inst(4, Op::Phi(vec![2, 1]), &[1, 2]),
                ],
                exit: Exit::Return,
            },
        ];
        Shader {
            values,
            blocks,
            ..Default::default()
        }
    }

    #[test]
    fn direct_edges_preserve_both_phi_orders_and_distinct_paths() {
        let mut ir = empty_arms();
        verify::check(&ir, None).unwrap();
        let mut changes = Vec::new();
        let mut original = vec![0, 1, 2, 3];
        assert!(direct_phi_edges::fold(&mut ir, &original, &mut changes).unwrap());
        assert_eq!(changes.len(), 1);
        prune(&mut ir, &mut original, &mut changes).unwrap();
        verify::check(&ir, None).unwrap();
        let Exit::Branch { yes, no, .. } = ir.blocks[0].exit else {
            panic!()
        };
        assert_ne!(yes, no);
        for (arm, values) in [(yes, [1, 2]), (no, [2, 1])] {
            let from = if arm == 2 { 0 } else { 1 };
            for (phi, value) in ir.blocks[2].code.iter().zip(values) {
                let Op::Phi(edges) = &phi.op else { panic!() };
                let index = edges.iter().position(|&e| e == from).unwrap();
                assert_eq!(phi.args[index], value);
            }
        }
        assert!(!direct_phi_edges::fold(&mut ir, &original, &mut changes).unwrap());
    }

    #[test]
    fn preserve_nonempty_arms_shared_predecessors_and_back_edges() {
        for alteration in 0..4 {
            let mut ir = empty_arms();
            match alteration {
                0 => ir.blocks[3].code.clear(),
                1 => {
                    ir.blocks[0].exit = Exit::Branch {
                        cond: 0,
                        yes: 1,
                        no: 1,
                    }
                }
                2 => {
                    ir.blocks[1].exit = Exit::Jump(0);
                    ir.blocks[2].exit = Exit::Jump(1);
                }
                _ => {
                    for arm in [1, 2] {
                        ir.blocks[arm].code.push(inst(
                            arm + 4,
                            Op::Binary { code: 4, flags: 0 },
                            &[1, 2],
                        ));
                        ir.values.push(Value {
                            ty: FLOAT,
                            data: Data::Result,
                        });
                    }
                }
            }
            let mut changes = Vec::new();
            assert!(!direct_phi_edges::fold(&mut ir, &[0, 1, 2, 3], &mut changes).unwrap());
            assert!(changes.is_empty());
        }
    }

    fn consecutive_tests(common_on_true: bool) -> Shader {
        let values = (0..8)
            .map(|id| Value {
                ty: if matches!(id, 0 | 3 | 6) { BOOL } else { FLOAT },
                data: match id {
                    1 | 2 => Data::Bits((id as f32).to_bits().into()),
                    _ => Data::Result,
                },
            })
            .collect();
        let compare = |id| {
            inst(
                id,
                Op::Compare {
                    predicate: 2,
                    flags: 0,
                },
                &[1, 2],
            )
        };
        let branch = |cond, to| {
            if common_on_true {
                Exit::Branch {
                    cond,
                    yes: 3,
                    no: to,
                }
            } else {
                Exit::Branch {
                    cond,
                    yes: to,
                    no: 3,
                }
            }
        };
        let blocks = vec![
            Block {
                code: vec![compare(0)],
                exit: branch(0, 1),
            },
            Block {
                code: vec![compare(3)],
                exit: branch(3, 2),
            },
            Block {
                code: vec![inst(6, Op::Phi(vec![1]), &[3])],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![
                    inst(4, Op::Phi(vec![2, 1, 0]), &[2, 1, 1]),
                    inst(5, Op::Phi(vec![0, 2, 1]), &[2, 1, 2]),
                ],
                exit: Exit::Return,
            },
        ];
        Shader {
            values,
            blocks,
            ..Default::default()
        }
    }

    #[test]
    fn combine_same_exit_tests_and_remap_parallel_copies() {
        for on_true in [false, true] {
            let mut ir = consecutive_tests(on_true);
            verify::check(&ir, None).unwrap();
            let mut changes = Vec::new();
            assert!(adjacent_tests::fold(&mut ir, &mut changes).unwrap());
            let mut original = vec![0, 1, 2, 3];
            prune(&mut ir, &mut original, &mut changes).unwrap();
            verify::check(&ir, None).unwrap();
            assert_eq!(original, [0, 2, 3]);
            let select = &ir.blocks[0].code[2];
            assert!(matches!(select.op, Op::Select));
            assert_eq!(select.args, if on_true { [0, 0, 3] } else { [0, 3, 0] });
            assert!(matches!(&ir.blocks[1].code[0].op, Op::Phi(e) if e == &[0]));
            assert_eq!(ir.blocks[1].code[0].args, [3]);
            let phis = &ir.blocks[2].code;
            assert!(matches!(&phis[0].op, Op::Phi(e) if e == &[1, 0]));
            assert!(matches!(&phis[1].op, Op::Phi(e) if e == &[0, 1]));
            assert_eq!(phis[0].args, [2, 1]);
            assert_eq!(phis[1].args, [2, 1]);
        }
    }

    #[test]
    fn keep_unequal_incoming_values_and_conditional_operations() {
        for alteration in 0..6 {
            let mut ir = consecutive_tests(true);
            match alteration {
                0 => ir.blocks[3].code[1].args[2] = 1,
                1 => ir.blocks[1]
                    .code
                    .insert(0, inst(7, Op::Binary { code: 4, flags: 0 }, &[1, 2])),
                2 => ir.blocks[1].code[0].args[0] = 7,
                3 => ir.blocks[2].exit = Exit::Jump(1),
                4 => {
                    ir.blocks[1].exit = Exit::Branch {
                        cond: 3,
                        yes: 2,
                        no: 3,
                    }
                }
                _ => {
                    ir.blocks[1].exit = Exit::Branch {
                        cond: 3,
                        yes: 3,
                        no: 0,
                    }
                }
            }
            if alteration == 2 {
                ir.values[7].data = Data::Undef;
            }
            let mut changes = Vec::new();
            assert!(!adjacent_tests::fold(&mut ir, &mut changes).unwrap());
            assert!(changes.is_empty());
        }
    }

    fn arithmetic_pair() -> Shader {
        let values = (0..10)
            .map(|id| Value {
                ty: if id == 0 { BOOL } else { FLOAT },
                data: match id {
                    1..=4 => Data::Bits((id as f32).to_bits().into()),
                    _ => Data::Result,
                },
            })
            .collect();
        let sub = || Op::Binary { code: 1, flags: 0 };
        let blocks = vec![
            Block {
                code: vec![inst(
                    0,
                    Op::Compare {
                        predicate: 2,
                        flags: 0,
                    },
                    &[1, 2],
                )],
                exit: Exit::Branch {
                    cond: 0,
                    yes: 1,
                    no: 2,
                },
            },
            Block {
                code: vec![inst(5, sub(), &[1, 2])],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![
                    inst(6, Op::Binary { code: 4, flags: 0 }, &[1, 3]),
                    inst(7, sub(), &[6, 2]),
                ],
                exit: Exit::Jump(3),
            },
            Block {
                // Deliberately the reverse of the branch target order.
                code: vec![inst(8, Op::Phi(vec![2, 1]), &[7, 5])],
                exit: Exit::Return,
            },
        ];
        Shader {
            values,
            blocks,
            ..Default::default()
        }
    }

    #[test]
    fn join_one_operand_only_and_keep_the_divide_conditional() {
        let mut ir = arithmetic_pair();
        verify::check(&ir, None).unwrap();
        let mut changes = Vec::new();
        assert!(joined_arithmetic::fold(&mut ir, &mut changes).unwrap());
        let mut original = vec![0, 1, 2, 3];
        prune(&mut ir, &mut original, &mut changes).unwrap();
        verify::check(&ir, None).unwrap();
        assert_eq!(original, [0, 2, 3]);
        assert!(matches!(
            ir.blocks[0].exit,
            Exit::Branch { yes: 2, no: 1, .. }
        ));
        assert_eq!(ir.blocks[1].code.len(), 1);
        assert_eq!(ir.blocks[1].code[0].result, Some(6));
        let [phi, sub] = ir.blocks[2].code.as_slice() else {
            panic!()
        };
        assert!(matches!(&phi.op, Op::Phi(edges) if edges == &[0, 1]));
        assert_eq!(phi.args, [1, 6]);
        assert_eq!(sub.result, Some(8));
        assert_eq!(sub.args, [phi.result.unwrap(), 2]);
    }

    #[test]
    fn keep_distinct_flags_uses_and_extra_incoming_values() {
        for change in 0..6 {
            let mut ir = arithmetic_pair();
            match change {
                0 => ir.blocks[1].code[0].op = Op::Binary { code: 1, flags: 31 },
                1 => ir.blocks[1].code[0].op = Op::Binary { code: 0, flags: 0 },
                2 => ir.blocks[3]
                    .code
                    .push(inst(9, Op::Phi(vec![1, 2]), &[1, 6])),
                3 => ir.blocks[3].code[0].args[1] = 3,
                4 => ir.values[1].data = Data::Undef,
                _ => {
                    // Extra use of the final result is observable at the join.
                    ir.blocks[3]
                        .code
                        .push(inst(9, Op::Phi(vec![1, 2]), &[5, 7]));
                }
            }
            let mut changes = Vec::new();
            assert!(
                !joined_arithmetic::fold(&mut ir, &mut changes).unwrap(),
                "{change}"
            );
            assert!(changes.is_empty());
        }
    }

    fn graph() -> Shader {
        // A switch has two edges to block 1 and a default through block 2.
        // A wrapping add selects 0. Pruning must drop one repeated edge and
        // the incoming edge from the removed block before simplifying phis.
        let values = (0..10)
            .map(|id| Value {
                ty: UINT,
                data: match id {
                    0 => Data::Bits(u32::MAX.into()),
                    1 => Data::Bits(1),
                    _ => Data::Result,
                },
            })
            .collect();
        let blocks = vec![
            Block {
                code: vec![inst(2, Op::Binary { code: 0, flags: 0 }, &[0, 1])],
                exit: Exit::Switch {
                    selector: 2,
                    default: 2,
                    cases: vec![(0, 1), (7, 1)],
                },
            },
            Block {
                code: vec![inst(3, Op::Phi(vec![0, 0]), &[1, 1])],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![],
                exit: Exit::Jump(3),
            },
            Block {
                code: vec![
                    inst(4, Op::Phi(vec![1, 2]), &[3, 0]),
                    inst(5, Op::Binary { code: 2, flags: 1 }, &[4, 1]),
                    inst(6, Op::Binary { code: 2, flags: 1 }, &[4, 1]),
                    inst(7, Op::Binary { code: 12, flags: 0 }, &[5, 6]),
                ],
                exit: Exit::Return,
            },
        ];
        Shader {
            values,
            blocks,
            ..Default::default()
        }
    }

    #[test]
    fn checked_passes_and_original_locations() {
        let mut ir = graph();
        let mut plan = verify::check(&ir, None).unwrap();
        let changes = run(&mut ir, None, &mut plan, Passes::default()).unwrap();
        assert_eq!(ir.blocks.len(), 3);
        assert!(ir.blocks.iter().all(|b| b.code.is_empty()));
        assert_eq!(ir.uint(2).unwrap(), 0);
        assert!(changes
            .iter()
            .any(|c| c.pass == "prune_control_flow" && c.block == 2));
        assert!(changes
            .iter()
            .any(|c| c.pass == "common_expressions" && c.value == Some(6)));
        assert!(changes.iter().any(|c| c.pass == "dead_values"));
        assert!(run(&mut ir, None, &mut plan, Passes::default())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn duplicate_switch_edges_are_counted() {
        let mut ir = graph();
        ir.blocks[0].exit = Exit::Switch {
            selector: 1,
            default: 2,
            cases: vec![(0, 1), (1, 1)],
        };
        let mut plan = verify::check(&ir, None).unwrap();
        run(
            &mut ir,
            None,
            &mut plan,
            Passes {
                prune_control_flow: true,
                ..Passes::NONE
            },
        )
        .unwrap();
        assert_eq!(ir.blocks[1].code[0].args, vec![1]);
        assert_eq!(ir.blocks[2].code[0].args, vec![3]);
    }

    #[test]
    fn exceptional_integer_cases_and_float_bits() {
        assert_eq!(binary(4, 0x80000000, u32::MAX), None);
        assert_eq!(binary(3, 5, 0), None);
        assert_eq!(binary(7, 1, 32), None);
        assert_eq!(binary(9, 0x80000000, 31), Some(u32::MAX));
        let values = [
            Value {
                ty: FLOAT,
                data: Data::Bits(0x7fc01234),
            },
            Value {
                ty: UINT,
                data: Data::Result,
            },
        ];
        assert_eq!(
            fold(&values, 1, &inst(1, Op::Cast(11), &[0])),
            Some(0x7fc01234)
        );
        assert_eq!(
            fold(
                &values,
                0,
                &inst(0, Op::Binary { code: 0, flags: 0 }, &[0, 0])
            ),
            None
        );
    }

    #[test]
    fn preserve_future_effects_and_their_inputs() {
        let mut ir = graph();
        let effects = [4, 5, 60, 69, 78, 79, 80, 82, 110, 178, 214, 999];
        for opcode in effects {
            ir.blocks[3]
                .code
                .push(inst(8, Op::Dx { opcode, callee: 0 }, &[7]));
        }
        // Exercise the liveness classifier directly. These fabricated opcodes
        // and call shapes would be rejected by the real input verifier.
        let mut changes = vec![];
        dead_values(&mut ir, &mut changes);
        assert!(changes.is_empty());
        assert_eq!(ir.blocks[3].code.len(), 4 + effects.len());
    }

    #[test]
    fn source_can_disable_all_passes() {
        let mut ir = graph();
        ir.disable_optimizations = true;
        let before = ir.dump();
        let mut plan = verify::check(&ir, None).unwrap();
        assert!(run(&mut ir, None, &mut plan, Passes::default())
            .unwrap()
            .is_empty());
        assert_eq!(before, ir.dump());
    }
}
