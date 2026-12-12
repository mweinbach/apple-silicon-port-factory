//! Share only the last, offline step of strict DXBC/DXIL compilation.
//!
//! This index belongs to one in-process pipeline and one immutable toolchain
//! (SDK, deployment target, compiler binaries and flags). It sees only the
//! complete translation units produced by our frontends. Never admit caller
//! supplied MSL, external includes, a partial cache key or a linked recipe.

use super::{Memo, State};
use crate::{
    cache::{source_compilation_disabled, BackendKind, ShaderPipeline},
    CompilerPolicy, Error,
};
use std::hash::{Hash, Hasher};
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc,
};

/// Work after translation. Normal shader cache statistics still count every
/// exact artifact build, including those that share a Metal library.
#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
pub struct MslReuseStats {
    pub limit_bytes: u64,
    /// Retained source and library storage. Active jobs and map overhead
    /// are separate. Completed entries are also limited by count.
    pub resident_bytes: u64,
    pub entries: usize,
    pub build_attempts: u64,
    pub build_failures: u64,
    pub reuses: u64,
    pub shared_failures: u64,
}

// The running, ready and eviction maps touch one source repeatedly. Hash
// large translation units once outside the lock. Eq always compares text.
#[derive(PartialEq, Eq)]
struct Source {
    digest: u64,
    // The emitter grows a String geometrically. A finished source will
    // never be appended to again. Drop its spare capacity before it can
    // displace another library from this byte-limited build cache.
    text: Box<str>,
}

impl Hash for Source {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.digest);
    }
}

pub(crate) struct MslReuse {
    pub(super) standalone: std::sync::OnceLock<super::standalone::Index>,
    // Full text equality even on a hash collision. Moving the String here
    // avoids copying the generated source. Never share reflection or bindings.
    libraries: Memo<Vec<u8>, Arc<Vec<u8>>, Arc<Source>>,
    attempts: AtomicU64,
    failures: AtomicU64,
    reuses: AtomicU64,
    shared_failures: AtomicU64,
}

impl MslReuse {
    fn new(limit: u64) -> Self {
        Self {
            standalone: std::sync::OnceLock::new(),
            libraries: Memo {
                cache_errors: false,
                ..Memo::new(limit)
            },
            attempts: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            reuses: AtomicU64::new(0),
            shared_failures: AtomicU64::new(0),
        }
    }

    pub(crate) fn compile(
        &self,
        source: String,
        build: impl FnOnce(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<u8>, Error> {
        // The toolchain itself also checks this on a miss. A warm library
        // must never satisfy an absent shader in a sealed execution scope.
        if source_compilation_disabled() {
            return Err(Error::Load(
                "offline library reuse requires a build host".into(),
            ));
        }
        let source = Arc::new(Source {
            digest: crate::hash::xxh64(source.as_bytes(), 0),
            text: source.into_boxed_str(),
        });
        let (result, shared) = self.libraries.get(
            source.clone(),
            Some,
            |lib| {
                (
                    lib.clone(),
                    source.text.len() as u64 + lib.capacity() as u64,
                )
            },
            || {
                self.attempts.fetch_add(1, Relaxed);
                build(&source.text).map(Arc::new).inspect_err(|_| {
                    self.failures.fetch_add(1, Relaxed);
                })
            },
        );
        if shared {
            if result.is_ok() {
                self.reuses.fetch_add(1, Relaxed);
            } else {
                self.shared_failures.fetch_add(1, Relaxed);
            }
        }
        result.map(Arc::unwrap_or_clone)
    }

    pub(crate) fn clear(&self) {
        *self.libraries.state.lock().unwrap() = State::default();
    }

    fn stats(&self) -> MslReuseStats {
        let state = self.libraries.state.lock().unwrap();
        MslReuseStats {
            limit_bytes: self.libraries.limit,
            resident_bytes: state.bytes,
            entries: state.ready.len(),
            build_attempts: self.attempts.load(Relaxed),
            build_failures: self.failures.load(Relaxed),
            reuses: self.reuses.load(Relaxed),
            shared_failures: self.shared_failures.load(Relaxed),
        }
    }
}

impl ShaderPipeline {
    /// Enable bounded, in-memory reuse of identical generated DXBC/DXIL MSL
    /// for this strict native build only. Call once before starting workers.
    /// The 1–1024 MiB budget is additional to the ordinary shader cache.
    /// No artifact keys, admission checks or compiler policies are changed.
    pub fn enable_msl_reuse(&self, mib: u32) -> Result<(), Error> {
        if self.policy() != CompilerPolicy::Native
            || self.backend() != BackendKind::InProcess
            || Self::requires_precompiled()
        {
            return Err(Error::Load(
                "MSL reuse requires the strict in-process native compiler".into(),
            ));
        }
        if !(1..=1024).contains(&mib) {
            return Err(Error::InvalidInput(
                "expected 1 to 1024 MiB for MSL reuse".into(),
            ));
        }
        self.cache
            .msl_reuse
            .set(MslReuse::new(u64::from(mib) << 20))
            .map_err(|_| Error::InvalidInput("MSL reuse already configured".into()))
    }

    /// Snapshot the optional offline library index for this build.
    pub fn msl_reuse_stats(&self) -> Option<MslReuseStats> {
        self.cache.msl_reuse.get().map(MslReuse::stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::run_cache_only;
    use std::sync::Barrier;

    // Model the offline tool result only. No test bytes enter the shader
    // cache or the Metal driver.
    fn echo(source: &str) -> Result<Vec<u8>, Error> {
        Ok(source.as_bytes().to_owned())
    }

    #[test]
    fn equal_digests_do_not_alias_sources() {
        let m = MslReuse::new(1024);
        for text in ["one", "two", "one"] {
            let key = Arc::new(Source {
                digest: 42,
                text: text.into(),
            });
            let (bytes, _) =
                m.libraries
                    .get(key, Some, |v| (v.clone(), 6), || echo(text).map(Arc::new));
            assert_eq!(bytes.unwrap().as_slice(), text.as_bytes());
        }
        assert_eq!(m.stats().entries, 2);
    }

    #[test]
    fn exact_text_and_toolchain_scope_even_with_identical_entry_names() {
        let a = MslReuse::new(1024);
        let b = MslReuse::new(1024);
        let text = "kernel void k() {}";
        let mut first = a.compile(text.into(), echo).unwrap();
        first[0] = 0;
        assert_eq!(
            a.compile(text.into(), |_| panic!()).unwrap(),
            text.as_bytes()
        );
        let other = "kernel void k(){ }";
        assert_eq!(a.compile(other.into(), echo).unwrap(), other.as_bytes());
        assert_eq!(b.compile(text.into(), |_| Ok(vec![2])).unwrap(), vec![2]);
        assert_eq!((a.stats().build_attempts, a.stats().reuses), (2, 1));
        let before = a.stats();
        let err = run_cache_only(|| a.compile(text.into(), |_| panic!())).unwrap_err();
        assert!(matches!(err, Error::Load(_)));
        assert_eq!(a.stats(), before);
        a.clear();
        assert_eq!(a.stats().resident_bytes, 0);
        a.compile(text.into(), echo).unwrap();
        assert_eq!(a.stats().build_attempts, 3);
    }

    #[test]
    fn unused_emitter_capacity_cannot_evict_another_completed_source() {
        let cache = MslReuse::new(8);
        for text in ["ab", "cd"] {
            let mut source = String::with_capacity(1024);
            source.push_str(text);
            assert!(source.capacity() > cache.stats().limit_bytes as usize);
            assert_eq!(cache.compile(source, echo).unwrap(), text.as_bytes());
        }
        for text in ["ab", "cd"] {
            assert_eq!(
                cache
                    .compile(text.into(), |_| panic!("unexpected build"))
                    .unwrap(),
                text.as_bytes()
            );
        }
        let stats = cache.stats();
        assert_eq!((stats.build_attempts, stats.reuses), (2, 2));
        assert_eq!((stats.entries, stats.resident_bytes), (2, 8));
        // The returned library is still a Vec. It must be charged at its
        // real capacity, even when its logical length is only one byte.
        let result = cache.compile("e".into(), |_| {
            let mut bytes = Vec::with_capacity(32);
            bytes.push(1);
            Ok(bytes)
        });
        assert_eq!(result.unwrap(), [1]);
        assert_eq!(cache.stats().entries, 2);
        assert_eq!(cache.stats().resident_bytes, 8);
        cache.compile("e".into(), echo).unwrap();
        assert_eq!(cache.stats().build_attempts, 4);
    }

    #[test]
    fn charge_both_allocations_and_retry_even_deterministic_errors() {
        let m = MslReuse::new(8);
        for s in ["ab", "cd", "ef", "ab"] {
            m.compile(s.into(), echo).unwrap();
        }
        assert_eq!(m.stats().resident_bytes, 8);
        assert_eq!(m.stats().build_attempts, 4);
        for _ in 0..2 {
            m.compile("large".into(), echo).unwrap();
        }
        assert_eq!((m.stats().entries, m.stats().build_attempts), (2, 6));
        assert!(m
            .compile("x".into(), |_| Err(Error::InvalidInput("bad".into())))
            .is_err());
        m.compile("x".into(), echo).unwrap();
        let stats = m.stats();
        assert_eq!((stats.build_attempts, stats.build_failures), (8, 1));
        assert!(stats.resident_bytes <= stats.limit_bytes);
        assert_eq!(stats.shared_failures, 0);
    }

    #[test]
    fn concurrent_equal_sources_build_once_and_clear_detaches_pending_work() {
        let m = MslReuse::new(1024);
        let gate = Barrier::new(4);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    gate.wait();
                    assert_eq!(m.compile("same".into(), echo).unwrap(), b"same");
                });
            }
        });
        assert_eq!((m.stats().build_attempts, m.stats().reuses), (1, 3));
        m.compile("pending".into(), |text| {
            m.clear();
            m.compile("other".into(), echo).unwrap();
            echo(text)
        })
        .unwrap();
        assert_eq!(m.stats().entries, 1);
        m.compile("other".into(), |_| panic!()).unwrap();
        m.compile("pending".into(), echo).unwrap();
        assert_eq!((m.stats().build_attempts, m.stats().reuses), (4, 4));
    }
}
