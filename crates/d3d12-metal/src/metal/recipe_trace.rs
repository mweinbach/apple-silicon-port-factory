//! Follow selected portable recipe keys through command lists. A compatible
//! PSO can be loaded without a draw. A recorded draw can be discarded. Even
//! successful Metal completion says nothing about raster coverage.
use super::{
    native,
    passtiming::ContributorKey,
    queue::{ListType, MtlCommandBuffer},
};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, OnceLock,
};

fn parse(value: &str) -> Option<Vec<u128>> {
    value
        .split(',')
        .map(|s| {
            let s = s.trim();
            if s.len() != 32 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            u128::from_str_radix(s, 16).ok()
        })
        .collect()
}

fn filter() -> &'static [u128] {
    static KEYS: OnceLock<Vec<u128>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let Ok(v) = std::env::var("PORT_D3D12_TRACE_RECIPES") else { return vec![] };
        if v.is_empty() || v == "0" {
            return vec![];
        }
        match parse(&v) {
            Some(keys) => {
                log::warn!(target: "d3d", "recipe trace enabled keys={v}");
                keys
            }
            None => {
                log::warn!(target: "d3d", "invalid PORT_D3D12_TRACE_RECIPES, expected comma-separated 32-digit hex keys. Recipe trace disabled");
                vec![]
            }
        }
    })
}

pub(super) fn enabled() -> bool {
    !filter().is_empty()
}

pub(super) fn hex(key: Option<u128>) -> String {
    key.map_or_else(|| "-".into(), |k| format!("{k:032x}"))
}

pub(super) fn identity(key: &ContributorKey) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "recipe={} device={} pso={} kind={} icb_variant={}",
        hex(key.portable_recipe_key),
        hex(key.device_key),
        key.pso_uid,
        key.pso_kind,
        key.variant.icb_enabled,
    );
    for ((stage, shader), (_, producer)) in key
        .stages
        .named()
        .into_iter()
        .zip(key.stage_producers.named())
    {
        if let Some(shader) = shader {
            let producer = producer.map_or("-", |p| p.as_str());
            write!(text, " {stage}={shader:032x} {stage}_producer={producer}").unwrap();
        }
    }
    text
}

pub(super) fn selected(key: &ContributorKey) -> bool {
    key.portable_recipe_key
        .is_some_and(|r| filter().contains(&r))
}

pub(super) fn ready(key: &ContributorKey) {
    if selected(key) {
        let frame = super::passtiming::current_submit_frame();
        let prewarm = super::pso_manifest::is_prewarming();
        log::warn!(target: "d3d", "recipe trace event=ready frame={frame} prewarm={prewarm} {}", identity(key));
    }
}

#[derive(Clone, Default)]
pub(super) struct Pending(Vec<Use>);

#[derive(Clone)]
struct Use {
    id: u32,
    ticket: u64,
    label: Arc<str>,
    counts: [u64; 3],
}

impl Pending {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    // A list or COM address can be reused within a frame. Tie a later
    // refusal to the exact selected work already seen on this recording.
    pub(super) fn tickets(&self) -> Vec<u64> {
        self.0.iter().map(|v| v.ticket).collect()
    }

    // Independent of the bounded lifecycle window and its first-use bit.
    // Each new recording gets its own ticket even for a previously used PSO.
    #[inline]
    pub(super) fn record(&mut self, id: u32, counts: [u32; 3]) -> Option<u64> {
        if id == 0 || !enabled() {
            return None;
        }
        if let Some(hit) = self.0.iter_mut().find(|v| v.id == id) {
            for (n, inc) in hit.counts.iter_mut().zip(counts) {
                *n += u64::from(inc);
            }
            return None;
        }
        let key = super::passtiming::traced_contributor(id)?;
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
        let label = format!(
            "ticket={ticket} record_frame={} {}",
            super::passtiming::current_submit_frame(),
            identity(&key)
        );
        log::warn!(target: "d3d", "recipe trace event=record {label}");
        self.0.push(Use {
            id,
            ticket,
            label: label.into(),
            counts: counts.map(u64::from),
        });
        Some(ticket)
    }

    pub(super) fn final_bindings(&self, list: &super::cmdlist::CommandList) {
        if !self.0.is_empty() && super::cmdlist::depth_trace_enabled() {
            let state = list.depth_diagnostic();
            for v in &self.0 {
                log::warn!(target: "d3d", "recipe trace event=final_bindings {} final_close_dsv={:?} [{state}]", v.label, list.gfx.dsv);
            }
        }
    }

    pub(super) fn admitted(
        &self,
        cb: &MtlCommandBuffer,
        frame: u64,
        queue: usize,
        kind: ListType,
        ord: u32,
    ) {
        if self.0.is_empty() {
            return;
        }
        let rows = self.0.iter().map(|v| {
            let [draws, dispatches, icbs] = v.counts;
            format!("{} submit_frame={frame} queue={queue:#x} queue_kind={kind:?} ordinal={ord} cb={cb:p} draws={draws} dispatches={dispatches} icbs={icbs}", v.label)
        }).collect();
        let trace = Arc::new(Completion(rows));
        let observed = native::trace_completion(cb, trace.clone());
        for row in &trace.0 {
            log::warn!(target: "d3d", "recipe trace event=admitted feedback={observed} {row}");
        }
    }
}

pub(super) struct Completion(Vec<String>);

impl Completion {
    pub(super) fn committing(&self, part: usize, buffers: usize) {
        for row in &self.0 {
            log::warn!(target: "d3d", "recipe trace event=commit_attempt part={part} buffers={buffers} {row}");
        }
    }

    pub(super) fn completed(&self, success: bool) {
        for row in &self.0 {
            log::warn!(target: "d3d", "recipe trace event=metal_complete success={success} {row}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_filter_requires_whole_portable_keys() {
        assert_eq!(
            parse("0123456789ABCDEF0123456789abcdef, 00000000000000000000000000000001"),
            Some(vec![0x0123456789abcdef0123456789abcdef, 1])
        );
        for invalid in [
            "",
            "*",
            "0123456789abcdef",
            "+0000000000000000000000000000001",
            "00000000000000000000000000000001,",
            "0123456789abcdef0123456789abcdefg",
        ] {
            assert!(parse(invalid).is_none(), "{invalid:?}");
        }
    }
}
