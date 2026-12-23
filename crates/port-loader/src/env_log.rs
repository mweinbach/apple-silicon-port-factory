//! Minimal `RUST_LOG` logger preserving `[YYYY-MM-DDTHH:MM:SS.mmmZ LEVEL target] msg` formatting.
use log::{LevelFilter, Log, Metadata, Record};
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

struct Filter {
    default: LevelFilter,
    directives: Vec<(String, LevelFilter)>,
}

impl Filter {
    fn parse(spec: Option<&str>, default_level: LevelFilter) -> Self {
        let mut default = default_level;
        let mut directives: Vec<(String, LevelFilter)> = Vec::new();
        if let Some(spec) = spec {
            for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some((target, lvl)) = part.split_once('=') {
                    let target = target.trim();
                    if target.is_empty() {
                        continue;
                    }
                    if let Some(parsed) = parse_level(lvl.trim()) {
                        if let Some(slot) = directives.iter_mut().find(|(t, _)| t == target) {
                            slot.1 = parsed;
                        } else {
                            directives.push((target.to_owned(), parsed));
                        }
                    }
                } else if let Some(parsed) = parse_level(part) {
                    default = parsed;
                } else if let Some(slot) = directives.iter_mut().find(|(t, _)| t == part) {
                    slot.1 = LevelFilter::Trace;
                } else {
                    directives.push((part.to_owned(), LevelFilter::Trace));
                }
            }
        }
        Self {
            default,
            directives,
        }
    }

    fn max_level(&self) -> LevelFilter {
        self.directives
            .iter()
            .map(|(_, lvl)| *lvl)
            .fold(self.default, std::cmp::max)
    }

    fn enabled(&self, target: &str, level: log::Level) -> bool {
        let mut best_len = 0usize;
        let mut best = self.default;
        for (prefix, lvl) in &self.directives {
            let matches = target == prefix
                || target
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.starts_with("::"));
            if matches && prefix.len() > best_len {
                best_len = prefix.len();
                best = *lvl;
            }
        }
        level <= best
    }
}

fn parse_level(s: &str) -> Option<LevelFilter> {
    if s.eq_ignore_ascii_case("off") {
        Some(LevelFilter::Off)
    } else if s.eq_ignore_ascii_case("error") {
        Some(LevelFilter::Error)
    } else if s.eq_ignore_ascii_case("warn") {
        Some(LevelFilter::Warn)
    } else if s.eq_ignore_ascii_case("info") {
        Some(LevelFilter::Info)
    } else if s.eq_ignore_ascii_case("debug") {
        Some(LevelFilter::Debug)
    } else if s.eq_ignore_ascii_case("trace") {
        Some(LevelFilter::Trace)
    } else {
        None
    }
}

pub(crate) fn format_utc_millis(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    // Howard Hinnant's civil-from-days conversion (proleptic Gregorian, UTC).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        sod / 3_600,
        (sod % 3_600) / 60,
        sod % 60
    )
}

struct Logger {
    filter: Filter,
    tee: Option<&'static OnceLock<Mutex<File>>>,
    write_stderr: bool,
    capture_test: bool,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.filter.enabled(metadata.target(), metadata.level())
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ts = format_utc_millis(SystemTime::now());
        let line = format!(
            "[{ts} {:5} {}] {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        if let Some(m) = self.tee.and_then(OnceLock::get) {
            if let Ok(mut f) = m.lock() {
                let _ = f.write_all(line.as_bytes());
            }
        }
        if !self.write_stderr {
            return;
        }
        if self.capture_test {
            eprint!("{line}");
        } else {
            let _ = std::io::stderr().lock().write_all(line.as_bytes());
        }
    }

    fn flush(&self) {
        if let Some(m) = self.tee.and_then(OnceLock::get) {
            if let Ok(mut f) = m.lock() {
                let _ = f.flush();
            }
        }
        if self.write_stderr && !self.capture_test {
            let _ = std::io::stderr().flush();
        }
    }
}

pub(crate) fn init(
    default_level: LevelFilter,
    tee: Option<&'static OnceLock<Mutex<File>>>,
    write_stderr: bool,
) {
    let spec = std::env::var("RUST_LOG").ok();
    install(Filter::parse(spec.as_deref(), default_level), tee, write_stderr, false);
}

#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) fn init_test(default_level: LevelFilter) {
    install(Filter::parse(None, default_level), None, true, true);
}

fn install(
    filter: Filter,
    tee: Option<&'static OnceLock<Mutex<File>>>,
    write_stderr: bool,
    capture_test: bool,
) {
    let max = filter.max_level();
    if log::set_boxed_logger(Box::new(Logger {
        filter,
        tee,
        write_stderr,
        capture_test,
    }))
    .is_ok()
    {
        log::set_max_level(max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::Level;

    #[test]
    fn utc_millis_matches_rfc3339() {
        let at = |secs: u64, ms: u32| {
            format_utc_millis(UNIX_EPOCH + std::time::Duration::new(secs, ms * 1_000_000))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(19_782 * 86_400 + 86_399, 999), "2024-02-29T23:59:59.999Z");
        assert_eq!(at(1_767_662_442, 32), "2026-01-06T01:20:42.032Z");
    }

    #[test]
    fn filter_respects_longest_module_prefix_and_defaults() {
        let f = Filter::parse(Some("warn,stub=off,d3d=info,d3d::fragment_filters=debug,vulkan"), LevelFilter::Info);
        assert_eq!(f.max_level(), LevelFilter::Trace);
        assert!(f.enabled("other", Level::Warn));
        assert!(!f.enabled("other", Level::Info));
        assert!(!f.enabled("stub", Level::Error));
        assert!(!f.enabled("stub::sub", Level::Error));
        assert!(f.enabled("stubs", Level::Warn)); // must match on `::` boundary
        assert!(f.enabled("d3d::cmd", Level::Info));
        assert!(!f.enabled("d3d::cmd", Level::Debug));
        assert!(f.enabled("d3d::fragment_filters", Level::Debug));
        assert!(f.enabled("d3d::fragment_filters::inner", Level::Debug));
        assert!(f.enabled("vulkan", Level::Trace));
    }
}
