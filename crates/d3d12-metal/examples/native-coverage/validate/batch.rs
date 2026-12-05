//! Parallelize only strict library builds. Every group still goes through
//! the renderer checks, including groups that share all stages.
use super::{Build, Recipe, Validator};
use dxil_metal::{CacheStats, ShaderCache, ShaderPipeline};
use std::{collections::BTreeSet, thread};

#[derive(Debug)]
pub struct RetrySerial;

pub struct Batch<'a> {
    limit: usize,
    pending: Vec<(usize, Build<'a>)>,
    cold: BTreeSet<u128>,
}

impl<'a> Batch<'a> {
    pub fn new(limit: usize) -> Self {
        assert!(limit > 0);
        // A caller's temporary cache-only and archive-only scopes are local
        // to its thread. Never move work out of such a scope.
        let limit = if limit > 1 && ShaderPipeline::requires_precompiled() {
            1
        } else {
            limit
        };
        Self {
            limit,
            pending: vec![],
            cold: BTreeSet::new(),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    // The last row just passed preflight. Do not race on an absent key. Its
    // first attempt may fail and the compiler can retry transient errors on
    // the next request. Already resident shared stages can be read in parallel.
    pub fn push(
        &mut self,
        build: Build<'a>,
        validator: &Validator,
        rows: &mut [Recipe],
    ) -> Result<(), RetrySerial> {
        if self.limit == 1 {
            let row = rows.last_mut().unwrap();
            row.blocker = build
                .compile()
                .and_then(|s| validator.validate_build(row, build, s))
                .err();
            return Ok(());
        }
        if build.keys().any(|k| self.cold.contains(&k)) {
            self.flush(validator, rows)?;
        }
        let cache = build.pipeline.cache();
        self.cold
            .extend(build.keys().filter(|&k| !cache.has_cached_entry(k)));
        self.pending.push((rows.len() - 1, build));
        if self.pending.len() == self.limit {
            self.flush(validator, rows)?;
        }
        Ok(())
    }

    pub fn flush(&mut self, validator: &Validator, rows: &mut [Recipe]) -> Result<(), RetrySerial> {
        let Some((first, rest)) = self.pending.split_first() else {
            return Ok(());
        };
        let cache = first.1.pipeline.cache();
        let before = cache.stats();
        let results = ordered_map(first, rest, |(_, build)| build.compile());

        if let Some((kept, built)) =
            partial_admission(cache, before, &self.cold).filter(|_| !rest.is_empty())
        {
            eprintln!("Only {kept} of {built} new libraries fit in the in-memory shader cache.");
            for row in rows.iter() {
                if let Some(b) = &row.blocker {
                    eprintln!(
                        "Partial scan failed for {} with {}",
                        row.portable_recipe_key, b.detail
                    );
                }
            }
            for ((i, _), result) in self.pending.iter().zip(&results) {
                if let Err(b) = result {
                    eprintln!(
                        "Partial scan failed for {} with {}",
                        rows[*i].portable_recipe_key, b.detail
                    );
                }
            }
            return Err(RetrySerial);
        }

        // No worker is alive during a cache-only link or lifecycle snapshot.
        // Keep exactly the same link order and per-variant evidence as serial.
        for ((i, build), result) in self.pending.drain(..).zip(results) {
            let row = &mut rows[i];
            row.blocker = result
                .and_then(|s| validator.validate_build(row, build, s))
                .err();
        }
        self.cold.clear();
        Ok(())
    }
}

// The memory-only cache admits whole libraries until its byte limit is
// reached. All or none fitting is independent of completion order. If only
// some fit, later cache-only links and retries can depend on that order.
// Count actual successes, including early stages of failed groups.
fn partial_admission(
    cache: &ShaderCache,
    before: CacheStats,
    cold: &BTreeSet<u128>,
) -> Option<(u64, u64)> {
    let after = cache.stats();
    let built =
        (after.compiles - before.compiles) - (after.compile_failures - before.compile_failures);
    let kept = cold.iter().filter(|&&k| cache.has_cached_entry(k)).count() as u64;
    (kept > 0 && kept < built).then_some((kept, built))
}

// The caller occupies one of the batch's slots. Give workers room for deep
// debug compiler stacks, and propagate panics instead of dropping results.
fn ordered_map<T: Sync, U: Send>(first: &T, rest: &[T], f: impl Fn(&T) -> U + Sync) -> Vec<U> {
    thread::scope(|scope| {
        let workers: Vec<_> = rest
            .iter()
            .map(|item| {
                thread::Builder::new()
                    .stack_size(8 << 20)
                    .spawn_scoped(scope, || f(item))
            })
            .collect();
        let mut results = vec![f(first)];
        for (worker, item) in workers.into_iter().zip(rest) {
            results.push(match worker {
                Ok(worker) => worker
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e)),
                Err(e) => {
                    eprintln!("Could not start a library worker ({e}). Building on the caller.");
                    f(item)
                }
            });
        }
        results
    })
}

#[test]
fn concurrent_builds_return_in_request_order() {
    use std::{
        sync::{mpsc, Mutex},
        time::Duration,
    };

    // Make the first job wait for both later jobs. No timing comparison is
    // needed, and a regression to serial execution fails instead of hanging.
    let (tx, rx) = mpsc::channel();
    let rx = Mutex::new(rx);
    let results = ordered_map(&0, &[1, 2], |&i| {
        if i == 0 {
            let rx = rx.lock().unwrap();
            for _ in 0..2 {
                rx.recv_timeout(Duration::from_secs(10)).unwrap();
            }
        } else {
            tx.send(()).unwrap();
        }
        i
    });
    assert_eq!(results, [0, 1, 2]);
}

#[test]
fn thread_local_cache_only_stays_on_the_caller() {
    dxil_metal::cache::run_cache_only(|| assert_eq!(Batch::new(4).limit, 1));
}

#[test]
#[ignore = "requires Xcode Metal tools"]
fn detects_partial_admission_in_either_completion_order() {
    use dxil_metal::{
        BackendKind, CacheConfig, CompileOptions, CompileRequest, CompilerPolicy, RootSignature,
        RootSignatureDesc, ShaderStage,
    };
    if !crate::tests::isolated_build_test(
        "validate::batch::detects_partial_admission_in_either_completion_order",
        None,
    ) {
        return;
    }
    let a = crate::tests::empty_compute();
    let mut b =
        include_bytes!("../../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil").to_vec();
    dxil_metal::dxbc::sign_container(&mut b).unwrap();
    let root = RootSignature::new_deferred(RootSignatureDesc::covering_dxil(&b).unwrap());
    let opts = CompileOptions::default();
    let requests = [&a, &b]
        .map(|bytes| CompileRequest::new(bytes, Some(&root), &opts).stage(ShaderStage::Compute));

    // Measure real libraries so either fits alone, regardless of Xcode version.
    let full = ShaderPipeline::global().unwrap();
    let sizes = requests.map(|r| full.compile(&r).unwrap().metallib.len());
    let cold = BTreeSet::from(requests.map(|r| r.cache_key(full.converter_fingerprint())));
    for order in [[0, 1], [1, 0]] {
        let limited = ShaderPipeline::with_policy(
            CacheConfig {
                disk_dir: None,
                memory_limit_bytes: sizes[0].max(sizes[1]) as u64,
            },
            BackendKind::InProcess,
            CompilerPolicy::Native,
        )
        .unwrap();
        let before = limited.stats();
        for i in order {
            limited.compile(&requests[i]).unwrap();
        }
        assert_eq!(
            partial_admission(limited.cache(), before, &cold),
            Some((1, 2))
        );
    }
}
