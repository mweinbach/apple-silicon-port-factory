//! Join one scene to a verified portable manifest. The capped window rollups, capped
//! encoder groups and selected timeline frames overlap. Never concatenate their timings.

use super::attribution::{
    declared_mixed, dispatches, incomplete, rounding_tolerance, sum, Attribution, Stats, Time,
};
use super::recipes::{full_key, hex, Recipes};
use super::{array, field, number, optional};
use crate::json_output::{JsonObj, JsonValue as J};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn ids(values: impl IntoIterator<Item = u64>) -> J {
    J::Array(values.into_iter().map(J::UInt).collect())
}

fn contributor_id(c: &J) -> Option<u64> {
    field(c, "contrib_id").as_u64().filter(|&id| id != 0)
}

fn canonical(v: &J) -> J {
    match v {
        J::Object(fields) => {
            let mut fields: Vec<_> = fields
                .iter()
                .map(|(k, v)| {
                    let val = match k.as_str() {
                        "portable_recipe_key"
                        | "device_key"
                        | "base_device_key"
                        | "sched_salt"
                        | "vs"
                        | "ps"
                        | "cs"
                        | "gs"
                        | "hs"
                        | "ds"
                        | "as"
                        | "ms" => full_key(v).map_or_else(|| canonical(v), |h| J::Str(hex(h))),
                        _ => canonical(v),
                    };
                    (k.clone(), val)
                })
                .collect();
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            J::Object(fields)
        }
        J::Array(items) => J::Array(items.iter().map(canonical).collect()),
        _ => v.clone(),
    }
}

struct Row {
    key: J,
    status: &'static str,
    reason: &'static str,
    original: J,
    conflicts: Vec<J>,
    contributors: BTreeSet<u64>,
    uids: BTreeSet<u64>,
    groups: Option<Stats>,
    rollup_ids: BTreeSet<u64>,
    rollup: Stats,
    rollup_problem: Option<&'static str>,
    example: Option<Example>,
}

impl Row {
    fn matched(&self) -> bool {
        self.status == "matched"
    }

    fn compute(&self) -> bool {
        field(&self.original, "kind").as_str() == Some("compute")
    }

    fn shortlisted(&self, shortlist: Option<&BTreeSet<u128>>) -> Option<bool> {
        let hash = full_key(field(field(&self.original, "stage_hashes"), "cs"))?;
        Some(shortlist?.contains(&hash))
    }

    fn pilot_example(&self) -> bool {
        field(&self.original, "eligibility").as_str() == Some("metadata_candidate")
            && full_key(field(&self.key, "device_key")).is_some()
            && self.example.as_ref().is_some_and(Example::locates_dispatch)
    }

    fn timing(&self, single_frame: bool) -> (&'static str, Option<Stats>) {
        if single_frame {
            return ("frame_encoders", self.groups);
        }
        if self.rollup_problem.is_none() && !self.rollup_ids.is_empty() {
            if self.rollup_ids == self.contributors {
                return ("by_contributor", Some(self.rollup));
            }
            return ("partial_window", Some(self.rollup));
        }
        if self.groups.is_some() {
            ("top_shaders_subset", self.groups)
        } else {
            ("no_window_timing", None)
        }
    }

    fn json(&self, id: usize, scene: &str, frame: Option<u64>, shortlist: Option<&BTreeSet<u128>>) -> J {
        let (source, stats) = self.timing(frame.is_some());
        let device = field(&self.key, "device_key");
        Stats::json(stats)
            .usize("row_id", id)
            .str("scene", scene)
            .val("frame", frame.map_or(J::Null, J::UInt))
            .str("timing_source", source)
            .opt_str("rollup_problem", self.rollup_problem.map(str::to_owned))
            .str("match_status", self.status)
            .str("reason", self.reason)
            .val("portable_recipe_key", field(&self.key, "portable_recipe_key").clone())
            .val("original", self.original.clone())
            .val("cs_shortlisted", self.shortlisted(shortlist).map_or(J::Null, J::Bool))
            .val("device_key", device.clone())
            .bool("device_key_known", full_key(device).is_some())
            .val("base_device_key", field(&self.key, "base_device_key").clone())
            .val("variant", field(&self.key, "variant").clone())
            .val("compiled_stages", field(&self.key, "stages").clone())
            .val("stage_producers", field(&self.key, "stage_producers").clone())
            .val("shader_key", field(&self.key, "shader_key").clone())
            .val("tag", field(&self.key, "tag").clone())
            .val("pso_kind", field(&self.key, "pso_kind").clone())
            .val("contributor_ids", ids(self.contributors.iter().copied().filter(|&id| id != 0)))
            .val("rollup_contributor_ids", ids(self.rollup_ids.iter().copied().filter(|&id| id != 0)))
            .val("pso_uids", ids(self.uids.iter().copied()))
            .val("conflicting_keys", J::Array(self.conflicts.clone()))
            .val("example", example_json(&self.example))
            .build()
    }
}

struct Index<'a> {
    recipes: Recipes,
    // Contributor IDs only have meaning within this file. Index first so conflicts
    // invalidate *all* uses and a frame may refer to a key defined in the window.
    keys: BTreeMap<u64, Vec<&'a J>>,
    by_id: BTreeMap<u64, usize>,
    by_variant: BTreeMap<(String, Option<u64>), usize>,
    rows: Vec<Row>,
}

impl<'a> Index<'a> {
    fn register(&mut self, c: &'a J, key_field: &str) {
        let Some(id) = contributor_id(c) else { return };
        let key = field(c, key_field);
        if key.is_null() {
            return;
        }
        let keys = self.keys.entry(id).or_default();
        if !keys.iter().any(|&old| old == key || canonical(old) == canonical(key)) {
            keys.push(key);
        }
    }

    fn row(&mut self, c: &J) -> Result<usize> {
        let id = contributor_id(c);
        if let Some(&i) = id.and_then(|id| self.by_id.get(&id)) {
            return Ok(i);
        }
        let keys = id.and_then(|id| self.keys.get(&id)).map(Vec::as_slice).unwrap_or_default();
        let key = match keys {
            [] => field(c, "key"),
            [one] => one,
            _ => &J::Null,
        };
        // Object UIDs identify creations. Preserve all specialization inputs,
        // including ones introduced by newer profilers. Separate unknown devices by ID.
        let mut identity = canonical(key);
        if let J::Object(fields) = &mut identity {
            fields.retain(|(name, _)| name != "pso_uid");
        }
        let portable = field(&identity, "portable_recipe_key");
        let unknown = full_key(portable).is_none() || full_key(field(&identity, "device_key")).is_none();
        let mut variant = identity.clone();
        if !unknown {
            if let J::Object(fields) = &mut variant {
                fields.retain(|(name, _)| !matches!(name.as_str(), "tag" | "shader_key"));
            }
        }
        let fingerprint = (variant.to_json_compact(), id.filter(|_| unknown));
        let i = if let Some(&i) = self.by_variant.get(&fingerprint) {
            // A debug label belongs on the shared row only if all its contributors agree.
            if let J::Object(fields) = &mut self.rows[i].key {
                fields.retain(|(name, v)| {
                    !matches!(name.as_str(), "tag" | "shader_key") || field(&identity, name) == v
                });
            }
            i
        } else {
            let (status, reason, original) = if keys.len() > 1 {
                ("ambiguous", "conflicting_contributor_id", J::Null)
            } else {
                self.recipes.resolve(portable, field(&identity, "pso_kind").as_str())?
            };
            let i = self.rows.len();
            self.rows.push(Row {
                key: identity,
                status,
                reason,
                original,
                conflicts: if keys.len() > 1 { keys.iter().copied().cloned().collect() } else { Vec::new() },
                contributors: BTreeSet::new(),
                uids: BTreeSet::new(),
                groups: None,
                rollup_ids: BTreeSet::new(),
                rollup: Stats::ZERO,
                rollup_problem: None,
                example: None,
            });
            self.by_variant.insert(fingerprint, i);
            i
        };
        // Zero is the profiler's sentinel. Keep it internally to detect an anonymous
        // contributor whose work might overlap a named rollup for the same variant.
        self.rows[i].contributors.insert(id.unwrap_or(0));
        if let Some(id) = id {
            self.by_id.insert(id, i);
        }
        if let Some(uid) = field(key, "pso_uid").as_u64().filter(|&n| n != 0) {
            self.rows[i].uids.insert(uid);
        }
        Ok(i)
    }
}

struct Example {
    isolated: bool,
    single_dispatch: bool,
    time: Time,
    location: J,
}

impl Example {
    fn locates_dispatch(&self) -> bool {
        self.isolated
            && self.single_dispatch
            && self.time.cost().1 > 0.
            && ["submit_seq", "list_ord", "queue", "enc_ord"]
                .iter()
                .all(|k| field(&self.location, k).as_u64().is_some())
    }
}

fn example_json(example: &Option<Example>) -> J {
    example.as_ref().map_or(J::Null, |e| e.location.clone())
}

fn keep_example(slot: &mut Option<Example>, next: Example) {
    let quality = |e: &Example| {
        (e.locates_dispatch(), e.isolated, e.time.cost().1 > 0., e.single_dispatch, e.time.cost())
    };
    if slot.as_ref().is_none_or(|old| quality(&next) > quality(old)) {
        *slot = Some(next);
    }
}

#[derive(Clone, Copy)]
struct Location<'a> {
    frame: u64,
    submit: &'a J,
    encoder: &'a J,
}

impl Location<'_> {
    fn example(self, isolated: bool, contributor: Option<&J>) -> Example {
        let e = self.encoder;
        let time = Time::group(e, true);
        let c = contributor.unwrap_or(&J::Null);
        let location = JsonObj::new()
            .u64("frame", self.frame)
            .val("submit_seq", field(self.submit, "submit_seq").clone())
            .val("queue", field(self.submit, "queue").clone())
            .val("list_ord", field(self.submit, "list_ord").clone())
            .val("enc_ord", field(e, "enc_ord").clone())
            .val("contrib_id", field(c, "contrib_id").clone())
            .val("contributor_dispatches", field(c, "dispatches").clone())
            .val("encoder_dispatches", field(e, "dispatches").clone())
            .val("encoder_dur_ms", optional(time.dur))
            .val("encoder_excl_ms", optional(time.excl))
            .bool("isolated", isolated)
            .build();
        Example { isolated, single_dispatch: number(e, "dispatches") == Some(1.), time, location }
    }
}

fn timeline(doc: &J) -> impl Iterator<Item = Location<'_>> {
    array(doc, "correlated_frames").iter().filter_map(|f| Some((field(f, "frame").as_u64()?, f))).flat_map(
        |(frame, f)| {
            array(f, "gpu_submits").iter().flat_map(move |submit| {
                array(submit, "encoders").iter().map(move |encoder| Location { frame, submit, encoder })
            })
        },
    )
}

// Same grouping dimensions as passtiming::shader_groups. Use these only to locate an
// example, never to synthesize a recipe key or a time for a selected frame.
type GroupKey = (String, Option<u64>, Option<u64>, Vec<u64>);

fn group_key(g: &J) -> Option<GroupKey> {
    let mut ids = array(g, "contributors").iter().map(contributor_id).collect::<Option<Vec<_>>>()?;
    if ids.is_empty() {
        return None;
    }
    ids.sort_unstable();
    Some((field(g, "kind").as_str()?.into(), field(g, "w").as_u64(), field(g, "h").as_u64(), ids))
}

struct Member {
    ids: BTreeSet<u64>,
    dispatches: Option<f64>,
    covered: bool,
    uncovered_dispatches: Option<f64>,
}

impl Member {
    fn new(dispatches: Option<f64>) -> Self {
        Self { ids: BTreeSet::new(), dispatches, covered: false, uncovered_dispatches: Some(0.) }
    }
}

struct Group<'a> {
    source: &'a J,
    attribution: Attribution,
    reason: &'static str,
    sole_recipe: J,
    time: Time,
    dispatches: Option<f64>,
    members: BTreeMap<usize, Member>,
    example: Option<Example>,
}

impl Group<'_> {
    fn json(&self, id: usize) -> J {
        JsonObj::new()
            .usize("group_id", id)
            .val("kind", field(self.source, "kind").clone())
            .val("group_key", field(self.source, "group_key").clone())
            .val("w", field(self.source, "w").clone())
            .val("h", field(self.source, "h").clone())
            .val("reported_contributor_count", field(self.source, "contributor_count").clone())
            .str("attribution", self.attribution.name())
            .str("reason", self.reason)
            .val("sole_recipe_key", self.sole_recipe.clone())
            .val("dur_ms", optional(self.time.dur))
            .val("excl_ms", optional(self.time.excl))
            .val("dispatches_per_frame", optional(self.dispatches))
            .val(
                "contributors",
                J::Array(
                    self.members
                        .iter()
                        .map(|(&i, m)| {
                            JsonObj::new()
                                .usize("row_id", i)
                                .val("contributor_ids", ids(m.ids.iter().copied()))
                                .val("dispatches_per_frame", optional(m.dispatches))
                                .build()
                        })
                        .collect(),
                ),
            )
            .val("example", example_json(&self.example))
            .build()
    }
}

impl Index<'_> {
    fn group<'g>(&mut self, g: &'g J, location: Option<Location<'_>>, count: bool) -> Result<Group<'g>> {
        let timeline = location.is_some();
        let time = Time::group(g, timeline);
        let mut total = dispatches(g, g, timeline);
        let incomplete = incomplete(g, timeline);
        let cs = array(g, "contributors");
        let mut members = BTreeMap::new();
        let mut inputs = Vec::new();
        if cs.is_empty() {
            // Older reports have a last-shader tag, possibly on a batched encoder.
            // Keep it as a diagnostic label only.
            let label = JsonObj::new()
                .val("shader_key", field(g, "shader_key").clone())
                .val("tag", field(g, "tag").clone())
                .build();
            let i = self.row(&JsonObj::new().val("key", label).build())?;
            members.insert(i, Member::new(None));
        }
        for c in cs {
            let i = self.row(c)?;
            inputs.push((i, c));
            let n = dispatches(c, g, timeline);
            let member = members.entry(i).or_insert_with(|| Member::new(Some(0.)));
            member.dispatches = sum(member.dispatches, n);
            let id = contributor_id(c);
            member.ids.extend(id);
            if self.rows[i].rollup_ids.contains(&id.unwrap_or(0)) {
                member.covered = true;
            } else {
                member.uncovered_dispatches = sum(member.uncovered_dispatches, n);
            }
        }
        if !timeline && incomplete.is_none() && cs.iter().all(|c| number(c, "dispatches_per_frame").is_some())
        {
            // The producer rounds both means to four places. Prefer its direct per-frame
            // counts over multiplying two rounded per-encoder and frequency values.
            total = members.values().try_fold(0., |n, m| Some(n + m.dispatches?));
        }
        let first = &self.rows[*members.keys().next().unwrap()];
        let all_matched = members.keys().all(|&i| self.rows[i].matched());
        let sole_recipe = field(&first.key, "portable_recipe_key");
        let same_recipe = incomplete.is_none()
            && all_matched
            && members.keys().all(|&i| field(&self.rows[i].key, "portable_recipe_key") == sole_recipe);
        let mixed = declared_mixed(g) || cs.len() > 1 || (incomplete.is_some() && !cs.is_empty());
        let (attribution, reason) = if mixed {
            (
                Attribution::Mixed,
                incomplete.unwrap_or(if same_recipe { "shared_recipe" } else { "multiple_contributors" }),
            )
        } else if same_recipe {
            (Attribution::Exclusive, "one_verified_contributor")
        } else {
            (Attribution::Unattributed, incomplete.unwrap_or(first.reason))
        };
        let sole_recipe = if same_recipe { sole_recipe.clone() } else { J::Null };
        let isolated = attribution == Attribution::Exclusive;
        for (i, c) in inputs {
            if let Some(loc) = location {
                keep_example(&mut self.rows[i].example, loc.example(isolated, Some(c)));
            }
            // A nominally solo aggregate that dropped operations is unsafe even if a
            // separate by_contributor rollup calls the same ID exclusive.
            if incomplete.is_some() && !declared_mixed(g) && cs.len() == 1 {
                self.rows[i].rollup_problem = Some("incomplete_solo_encoder");
            }
        }
        if count {
            for (&i, m) in &members {
                let row = &mut self.rows[i];
                row.groups.get_or_insert(Stats::ZERO).record(attribution, time, m.dispatches);
                if row.rollup_ids.is_empty() {
                    continue;
                }
                // Whole-window rollups are capped by contributor ID. Other IDs can
                // represent the same variant. Count their visible operations, but a
                // group containing a covered ID is already in its mixed bound.
                if row.contributors.contains(&0) {
                    row.rollup_problem = Some("anonymous_contributor_overlap");
                } else if !m.covered {
                    row.rollup.record(attribution, time, m.dispatches);
                } else {
                    row.rollup.dispatches = sum(row.rollup.dispatches, m.uncovered_dispatches);
                }
            }
        }
        Ok(Group {
            source: g,
            attribution,
            reason,
            sole_recipe,
            time,
            dispatches: total,
            members,
            example: location.map(|l| l.example(isolated, None)),
        })
    }
}

fn ranked(values: impl Iterator<Item = (usize, Time)>) -> Vec<u64> {
    // Prefer overlap-adjusted intervals. A raw duration is a weaker fallback and is
    // never added to adjusted time or to another contributor's mixed bound.
    let mut v: Vec<_> = values.filter(|(_, t)| t.cost().1 > 0.).collect();
    v.sort_by(|a, b| b.1.cost().partial_cmp(&a.1.cost()).unwrap());
    v.into_iter().map(|(i, _)| i as u64).collect()
}

/// Join one `--frame-breakdown` to a `records.p2m` directory (or that file itself).
/// Returns the value of `data.pso_join`. A selected frame uses only that frame's
/// retained encoders. Without a frame, timeline samples provide locations only.
/// Integrity failures are errors. Missing identities in a valid capture are data.
/// An optional set of original compute blob hashes narrows only the pilot ranking.
/// The caller owns this selection. Membership never changes feature evidence.
pub fn join_frame_recipes(
    doc: &J,
    manifest: &Path,
    scene: &str,
    frame: Option<u64>,
    shortlist: Option<&BTreeSet<u128>>,
) -> Result<J> {
    let gp = field(doc, "gpu_passes");
    let top = array(gp, "top_shaders");
    let rollups = array(gp, "by_contributor");
    let mut index = Index {
        recipes: Recipes::load(manifest)?,
        keys: BTreeMap::new(),
        by_id: BTreeMap::new(),
        by_variant: BTreeMap::new(),
        rows: Vec::new(),
    };
    // A build can supply the key for an ID-only reference. A build by itself
    // never creates a GPU observation or contributes its compile/wait duration.
    let events = array(field(doc, "pipeline_lifecycle"), "events").iter();
    for event in
        events.chain(array(doc, "correlated_frames").iter().flat_map(|f| array(f, "pipeline_events")))
    {
        index.register(event, "contributor");
    }
    for c in rollups {
        index.register(c, "key");
    }
    let passes = array(gp, "top_passes");
    for g in top.iter().chain(passes).chain(timeline(doc).map(|loc| loc.encoder)) {
        for c in array(g, "contributors") {
            index.register(c, "key");
        }
    }

    let mut groups = Vec::new();
    let mut by_group = BTreeMap::new();
    if frame.is_none() {
        for c in rollups {
            let i = index.row(c)?;
            let row = &mut index.rows[i];
            if !row.rollup_ids.insert(contributor_id(c).unwrap_or(0)) {
                row.rollup_problem = Some("duplicate_contributor_rollup");
                continue;
            }
            let matched = row.matched();
            row.rollup.add_rollup(c, matched);
        }
        for g in top {
            if let Some(key) = group_key(g) {
                by_group.insert(key, groups.len());
            }
            groups.push(index.group(g, None, true)?);
        }
        // Position-based pass buckets can merge different contributor sets. Retain
        // any additional identities but never add those overlapping pass durations.
        for c in passes.iter().flat_map(|g| array(g, "contributors")) {
            index.row(c)?;
        }
    }
    let mut retained_frames = BTreeSet::new();
    for loc in timeline(doc).filter(|l| frame.is_none_or(|f| f == l.frame)) {
        retained_frames.insert(loc.frame);
        let mut group = index.group(loc.encoder, Some(loc), frame.is_some())?;
        if frame.is_some() {
            groups.push(group);
        } else if let Some(&i) = group_key(loc.encoder).and_then(|k| by_group.get(&k)) {
            if let Some(example) = group.example.take() {
                keep_example(&mut groups[i].example, example);
            }
        }
    }

    let rows = &index.rows;
    let single_frame = frame.is_some();
    let capture = ranked(rows.iter().enumerate().filter_map(|(i, row)| {
        let s = row.timing(single_frame).1?;
        (row.compute() && s.solo_dispatches.is_some_and(|n| n > 0.)).then_some((i, s.solo))
    }));
    let pilot = ids(capture.iter().copied().filter(|&i| {
        let row = &rows[i as usize];
        row.pilot_example() && (shortlist.is_none() || row.shortlisted(shortlist) == Some(true))
    }));
    let isolate = ranked(groups.iter().enumerate().filter_map(|(i, g)| {
        (g.attribution == Attribution::Mixed && g.members.keys().any(|&i| rows[i].compute()))
            .then_some((i, g.time))
    }));
    let examples = ranked(rows.iter().enumerate().filter_map(|(i, row)| {
        let e = row.example.as_ref()?;
        (row.compute() && e.isolated && number(&e.location, "contributor_dispatches")? > 0.)
            .then_some((i, e.time))
    }));
    let mut visible = Stats::ZERO;
    for g in &groups {
        visible.record(g.attribution, g.time, g.dispatches);
    }
    let mut notes = vec![
        "Times are ms per frame. dur includes overlap. excl discounts overlap in submission order. Neither measures critical-path savings.",
        "Count a mixed group once. Its time bounds each possible contributor. Never sum row bounds or add the group and row views.",
        "Eligibility screens DXIL compute declarations only. Instructions, actual accesses, views, precision, target support and correctness are unchecked.",
        "Pilot rows have a known device key and a single-dispatch example. Check operations before capture. Replay also needs arguments, bindings, resources and expected outputs.",
    ];
    if field(gp, "timing_resolution")
        .as_str()
        .is_some_and(|s| s.ends_with("compute_command_buffer_boundary"))
    {
        notes.push("Compute intervals include synchronization at command-buffer boundaries. Empty grids can measure positive time. Exclude this run from shader cost and promotion comparisons.");
    }
    if shortlist.is_some() {
        notes.push("The supplied original compute hashes restrict the pilot list only. Membership records an external selection. Its criteria were not checked here.");
    }
    if single_frame {
        if groups.is_empty() {
            notes.push("No retained GPU encoders for this frame. Window averages cannot identify its work.");
        }
    } else {
        notes.push("Window groups and contributor rollups are independently capped. Each rollup supersedes groups for that ID. Position buckets and timeline examples never contribute window time.");
        if rows.iter().any(|r| r.rollup_ids.len() > 1 && r.rollup.mixed.dur.is_none()) {
            notes.push("A null mixed bound can mean several contributor IDs share a variant and the overlap of their rollups is unknown.");
        }
        if rows.is_empty() {
            notes.push("No GPU contributor evidence. Record a frame breakdown with pass timing.");
        }
    }
    if rows.iter().any(|r| !r.matched()) {
        notes.push("Some operations lack a verified recipe. Check the manifest and recapture with full contributor keys. Synthetic operations need no recipe.");
    }
    if !rows.is_empty()
        && !rows
            .iter()
            .any(|r| full_key(field(&r.key, "portable_recipe_key")).is_some() || !r.conflicts.is_empty())
    {
        notes.push("No full portable recipe IDs in this scope. Short tags and last-shader labels cannot identify the original shader. Recapture with contributor keys.");
    }
    if groups.iter().any(|g| g.attribution == Attribution::Mixed) {
        notes.push(
            "Isolate expensive mixed encoders with PORT_PASS_TIMING=2, then confirm with normal scheduling.",
        );
    }
    let window_mixed = if single_frame { None } else { number(gp, "mixed_encoder_dur_ms") };
    let by_kind = if single_frame { &[][..] } else { array(gp, "by_kind") };
    let unlisted = if by_kind.is_empty() {
        None
    } else {
        by_kind
            .iter()
            .try_fold(0., |a, k| Some(a + number(k, "dur_ms")?))
            .zip(groups.iter().try_fold(0., |a, g| Some(a + g.time.dur?)))
            .and_then(|(all, listed)| {
                let tolerance = rounding_tolerance(by_kind.len() + groups.len());
                (all + tolerance >= listed).then_some((all - listed).max(0.))
            })
    };
    let count = |status| rows.iter().filter(|r| r.status == status).count();
    Ok(JsonObj::new()
        .u64("schema_version", 1)
        .str("scene", scene)
        .val("target", field(doc, "target").clone())
        .val("window", field(doc, "window").clone())
        .val("limiter", field(doc, "limiter").clone())
        .val("frame", frame.map_or(J::Null, J::UInt))
        .str("scope", if single_frame { "retained_frame" } else { "window" })
        .val("timing_resolution", field(gp, "timing_resolution").clone())
        .val("manifest", index.recipes.summary())
        .usize("matched_rows", count("matched"))
        .usize("missing_rows", count("missing"))
        .usize("ambiguous_rows", count("ambiguous"))
        .usize("frames_with_examples", retained_frames.len())
        .val("reported_mixed_encoder_dur_ms", optional(window_mixed))
        .val("unlisted_group_dur_ms", optional(unlisted))
        .val("listed_group_totals", Stats::json((!groups.is_empty()).then_some(visible)).build())
        .str("ranking_basis", "positive_excl_then_raw_if_excl_unknown")
        .str("eligibility_scope", "compute_declarations_only")
        .val(
            "cs_shortlist",
            shortlist.map_or(J::Null, |s| J::Array(s.iter().map(|&h| J::Str(hex(h))).collect())),
        )
        .val("capture_row_ids", ids(capture))
        .val("pilot_row_ids", pilot)
        .val("isolate_group_ids", ids(isolate))
        .val("example_row_ids", ids(examples))
        .val(
            "rows",
            J::Array(rows.iter().enumerate().map(|(i, r)| r.json(i, scene, frame, shortlist)).collect()),
        )
        .val("groups", J::Array(groups.iter().enumerate().map(|(i, g)| g.json(i)).collect()))
        .str_array("notes", notes)
        .build())
}
