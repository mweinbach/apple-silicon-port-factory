//! Render the same joined data returned by --json. Keep unknown measurements visible.

use super::{array, field, number};
use crate::json_output::JsonValue as J;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

fn value(v: &J, name: &str) -> String {
    match field(v, name) {
        J::Null => "?".into(),
        J::Str(s) => s.clone(),
        v => v.to_json_compact(),
    }
}

fn ms(v: &J, name: &str) -> String {
    number(v, name).map_or_else(|| "?".into(), |n| format!("{n:.4}"))
}

fn location(v: &J) -> String {
    let e = field(v, "example");
    if e.is_null() {
        return "no retained encoder location".into();
    }
    format!(
        "f{} submit#{} q{} L{} encoder#{} (dispatches={}, {} ms encoder duration{})",
        value(e, "frame"),
        value(e, "submit_seq"),
        value(e, "queue"),
        value(e, "list_ord"),
        value(e, "enc_ord"),
        value(e, "encoder_dispatches"),
        ms(e, "encoder_dur_ms"),
        if field(e, "isolated").as_bool() == Some(true) { ", isolated" } else { ", shared or unresolved" }
    )
}

fn indices<'a>(join: &'a J, name: &str, top: usize) -> impl Iterator<Item = usize> + 'a {
    array(join, name).iter().take(top).filter_map(|v| v.as_u64().map(|n| n as usize))
}

pub(super) fn write_join(out: &mut String, doc: &J, join: &J, top: usize) {
    let manifest = field(join, "manifest");
    let rows = array(join, "rows");
    let groups = array(join, "groups");
    let totals = field(join, "listed_group_totals");
    let _ = writeln!(
        out,
        "\n[GPU portable recipe join] {} ({}, resolution={})",
        value(join, "scene"),
        value(join, "scope"),
        value(join, "timing_resolution")
    );
    let _ = writeln!(
        out,
        "  Manifest {} verified {} blobs, matched {}/{} recipes",
        value(manifest, "content_digest"),
        value(manifest, "verified_blobs"),
        value(manifest, "matched_recipes"),
        value(manifest, "unique_recipes")
    );
    let mut reasons = BTreeMap::new();
    for r in rows {
        *reasons.entry(value(r, "reason")).or_insert(0usize) += 1;
    }
    let _ = writeln!(
        out,
        "  Variant rows matched={} missing={} ambiguous={}",
        value(join, "matched_rows"),
        value(join, "missing_rows"),
        value(join, "ambiguous_rows")
    );
    for (reason, count) in reasons {
        let _ = writeln!(out, "    {reason}={count}");
    }
    if field(join, "frame").is_null() {
        let gp = field(doc, "gpu_passes");
        let _ = writeln!(
            out,
            "  Window busy={} mixed={} unlisted group duration={} ms/f (bad={} overflow={} no_slice={})",
            ms(gp, "busy_ms"),
            ms(join, "reported_mixed_encoder_dur_ms"),
            ms(join, "unlisted_group_dur_ms"),
            value(gp, "bad"),
            value(gp, "overflow"),
            value(gp, "no_slice")
        );
        for k in array(gp, "by_kind") {
            let _ = writeln!(
                out,
                "    {} dur={} excl={} idle={} ms/f",
                value(k, "kind"),
                ms(k, "dur_ms"),
                ms(k, "excl_ms"),
                ms(k, "idle_ms")
            );
        }
    } else {
        let _ = writeln!(out, "  Retained encoders for frame {}", value(join, "frame"));
    }
    let _ = writeln!(
        out,
        "  {} listed groups, duration once per group (ms/f) exclusive={} mixed={} unattributed={}",
        groups.len(),
        ms(totals, "exclusive_dur_ms"),
        ms(totals, "mixed_encoder_dur_ms"),
        ms(totals, "unattributed_dur_ms")
    );
    for note in array(join, "notes") {
        let _ = writeln!(out, "  {}", note.as_str().unwrap_or_default());
    }

    let mut show = BTreeSet::new();
    let _ = writeln!(out, "\n  Single-dispatch candidates from compute declarations");
    if let Some(list) = field(join, "cs_shortlist").as_array() {
        let _ = writeln!(out, "    Pilot list restricted to {} supplied original compute hashes", list.len());
    }
    if array(join, "pilot_row_ids").is_empty() {
        let _ = writeln!(
            out,
            "    No qualifying row has a known device key and a timed single-dispatch location."
        );
    }
    for i in indices(join, "pilot_row_ids", top) {
        show.insert(i);
        let r = &rows[i];
        let cs = field(field(r, "original"), "compute");
        let _ = writeln!(
            out,
            "    row {i} {} recipe={} device={} excl={} ms/f, {}",
            value(cs, "entry_point"),
            value(r, "portable_recipe_key"),
            value(r, "device_key"),
            ms(r, "exclusive_excl_ms"),
            location(r)
        );
    }
    let _ = writeln!(out, "  Compute captures by solo encoder time (overlap-adjusted first)");
    if array(join, "capture_row_ids").is_empty() {
        let _ = writeln!(
            out,
            "    No positive isolated timing with a verified compute recipe and dispatch count."
        );
    }
    for i in indices(join, "capture_row_ids", top) {
        show.insert(i);
        let r = &rows[i];
        let _ = writeln!(
            out,
            "    row {i} {} ({}) excl={} dur={} ms/f, {}",
            value(field(field(r, "original"), "compute"), "entry_point"),
            value(field(r, "original"), "eligibility"),
            ms(r, "exclusive_excl_ms"),
            ms(r, "exclusive_dur_ms"),
            location(r)
        );
    }
    let mut group_ids: Vec<_> = indices(join, "isolate_group_ids", top).collect();
    for (i, g) in groups.iter().enumerate() {
        if group_ids.len() >= top {
            break;
        }
        if field(g, "attribution").as_str() != Some("exclusive") && !group_ids.contains(&i) {
            group_ids.push(i);
        }
    }
    if !group_ids.is_empty() {
        let _ = writeln!(
            out,
            "  Mixed or unresolved groups (split compute candidates first, row IDs refer to --json)"
        );
    }
    let mut members_shown = 0;
    for i in group_ids {
        let g = &groups[i];
        let mut members: Vec<_> =
            array(g, "contributors").iter().filter_map(|c| field(c, "row_id").as_u64()).collect();
        // With --top 1 the most useful detail is usually the compute shader that
        // shared this encoder with utility work, even if a utility has a lower ID.
        members.sort_by_key(|&id| {
            field(field(&rows[id as usize], "original"), "kind").as_str() != Some("compute")
        });
        for &id in &members {
            if members_shown < top && show.insert(id as usize) {
                members_shown += 1;
            }
        }
        let _ = writeln!(
            out,
            "    group {i} {} excl={} dur={} ms/f ({}) rows={members:?}, {}",
            value(g, "kind"),
            ms(g, "excl_ms"),
            ms(g, "dur_ms"),
            value(g, "reason"),
            location(g)
        );
        if !field(g, "sole_recipe_key").is_null() {
            let _ = writeln!(out, "      All contributors share recipe {}", value(g, "sole_recipe_key"));
        }
    }
    if !array(join, "example_row_ids").is_empty() {
        let _ = writeln!(out, "  Isolated examples from retained frames");
        for i in indices(join, "example_row_ids", top) {
            show.insert(i);
            let _ = writeln!(out, "    row {i} {}", location(&rows[i]));
        }
    }
    show.extend(0..rows.len().min(top));
    show.extend(
        rows.iter()
            .enumerate()
            .filter(|(_, r)| field(r, "match_status").as_str() != Some("matched"))
            .take(top)
            .map(|(i, _)| i),
    );
    let _ = writeln!(
        out,
        "  Contributor details ({} of {} rows, all available with --json)",
        show.len(),
        rows.len()
    );
    for i in show {
        let r = &rows[i];
        let _ = writeln!(
            out,
            "    row {i} {} ({}) recipe={} device={} ids={} tag={} shader={}",
            value(r, "match_status"),
            value(r, "reason"),
            value(r, "portable_recipe_key"),
            value(r, "device_key"),
            value(r, "contributor_ids"),
            value(r, "tag"),
            value(r, "shader_key")
        );
        let _ = writeln!(
            out,
            "      {} dispatches/f={} solo dur/excl={}/{} mixed bound dur/excl={}/{} unattributed={} ms/f",
            value(r, "timing_source"),
            ms(r, "dispatches_per_frame"),
            ms(r, "exclusive_dur_ms"),
            ms(r, "exclusive_excl_ms"),
            ms(r, "mixed_encoder_dur_ms"),
            ms(r, "mixed_encoder_excl_ms"),
            ms(r, "unattributed_dur_ms")
        );
        if !field(r, "rollup_problem").is_null() {
            let _ = writeln!(out, "      Ignored window rollup ({})", value(r, "rollup_problem"));
        }
        if !array(r, "conflicting_keys").is_empty() {
            let _ =
                writeln!(out, "      Conflicting contributor definitions {}", value(r, "conflicting_keys"));
        }
        let original = field(r, "original");
        if !original.is_null() {
            let cs = field(original, "compute");
            let _ = writeln!(
                out,
                "      {} original={} root={} profile={} entry={} threadgroup={}",
                value(original, "kind"),
                value(original, "stage_hashes"),
                value(original, "root_signature_hash"),
                value(cs, "profile"),
                value(cs, "entry_point"),
                value(field(r, "variant"), "threadgroup")
            );
            let _ = writeln!(
                out,
                "      compiled={} base_device={} root_flags={}",
                value(r, "compiled_stages"),
                value(r, "base_device_key"),
                value(field(original, "root_signature"), "flags")
            );
            let _ = writeln!(
                out,
                "      {} features={} exclusions={} unknown={}",
                value(original, "eligibility"),
                value(cs, "sfi0_features"),
                value(original, "unsupported_features"),
                value(original, "missing_evidence")
            );
        }
    }
}
