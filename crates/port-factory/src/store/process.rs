//! Drain both pipes concurrently. Only typed events leave the process boundary.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::Stdio,
    sync::atomic::{AtomicI32, Ordering},
    thread,
    time::{Duration, Instant},
};
static CHILD: AtomicI32 = AtomicI32::new(0);
static CANCEL: AtomicI32 = AtomicI32::new(0);
extern "C" fn cancel(sig: i32) {
    CANCEL.store(sig, Ordering::SeqCst);
    let pid = CHILD.load(Ordering::SeqCst);
    if pid > 0 {
        unsafe {
            libc::kill(-pid, libc::SIGTERM);
        }
    }
}
pub fn signals() {
    unsafe {
        for sig in [libc::SIGINT, libc::SIGTERM] {
            libc::signal(sig, cancel as *const () as libc::sighandler_t);
        }
    }
}
pub fn event(mut e: Value) {
    e["schema_version"] = json!(crate::json_output::SCHEMA_VERSION);
    println!("{e}");
    let _ = std::io::stdout().flush();
}
pub fn progress(
    r: &Request,
    phase: &str,
    percent: Option<f64>,
    done: Option<u64>,
    total: Option<u64>,
) {
    if r.progress {
        event(
            json!({"event":"progress","phase":phase,"message":phase,"bytes_done":done,"bytes_total":total,"percent":percent}),
        )
    }
}
fn lines(pipe: impl Read, r: &Request, stream: bool) -> Result<String> {
    let mut out = String::new();
    let mut qr = false;
    let mut buf = Vec::new();
    let mut pipe = BufReader::new(pipe);
    loop {
        buf.clear();
        loop {
            let available = pipe.fill_buf()?;
            if available.is_empty() {
                break;
            }
            let end = memchr::memchr2(b'\r', b'\n', available);
            let len = end.map_or(available.len(), |i| i + 1);
            buf.extend_from_slice(&available[..len]);
            pipe.consume(len);
            if end.is_some() {
                break;
            }
        }
        if buf.is_empty() {
            break;
        }
        let s = String::from_utf8_lossy(&buf);
        let line = s.trim_end_matches(['\r', '\n']);
        if stream {
            if r.qr && line.contains("Steam Mobile App") {
                if r.progress {
                    event(json!({"event":"qr_challenge","reset":true}))
                }
                qr = true;
                continue;
            }
            if qr && line.is_empty() {
                continue;
            }
            if qr
                && !line.is_empty()
                && line
                    .chars()
                    .all(|c| matches!(c, ' ' | '█' | '▀' | '▄' | '░' | '▓' | '■' | '#'))
            {
                if r.progress {
                    event(json!({"event":"qr_challenge","line":line}))
                } else {
                    eprintln!("{line}")
                }
                continue;
            }
            qr = false;
            if let Some((prefix, _)) = line.split_once('%') {
                if let Some(p) = prefix
                    .split_whitespace()
                    .last()
                    .and_then(|s| s.trim_start_matches('(').parse::<f64>().ok())
                    .filter(|n| (0.0..=100.0).contains(n))
                {
                    progress(r, &r.op, Some(p), None, None);
                    continue;
                }
            }
            if line.starts_with("Total downloaded: ") {
                let n = line.split_whitespace().nth(2).and_then(|s| s.parse().ok());
                progress(r, &r.op, Some(100.), n, n);
            }
            if ![
                "Processing depot ",
                "Manifest ",
                "Already have manifest ",
                "Success! Next time",
                "Using Steam3 suggested",
                "Verification failed",
                "Verification finished",
                "[cli] ERROR",
                "[cli] CRITICAL",
                "Warning: Depot ",
            ]
            .iter()
            .any(|p| line.contains(p))
            {
                continue;
            }
        }
        out.push_str(&s);
    }
    Ok(out)
}
pub enum Input<'a> {
    None,
    Bytes(&'a [u8]),
    Inherit,
}
pub fn run(
    cmd: &mut Command,
    r: &Request,
    input: Input,
    timeout: u64,
    stream: bool,
) -> Result<(bool, String)> {
    ensure!(CANCEL.load(Ordering::SeqCst) == 0, "cancelled");
    cmd.process_group(0)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(match input {
            Input::None => Stdio::null(),
            Input::Bytes(_) => Stdio::piped(),
            Input::Inherit => Stdio::inherit(),
        });
    for key in [
        "PORT_STEAM_API_KEY",
        "PORT_STEAM_WEB_API_KEY",
        "PORT_STEAM_BRANCH_PASSWORD",
    ] {
        cmd.env_remove(key);
    }
    // Tool-controlled credential files, including .NET IsolatedStorage, are private
    // even when the parent app has a permissive umask.
    unsafe {
        cmd.pre_exec(|| {
            libc::umask(0o077);
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("cannot start store tool")?;
    let pid = child.id() as i32;
    CHILD.store(pid, Ordering::SeqCst);
    let start = Instant::now();
    let result = thread::scope(|scope| -> Result<_> {
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let a = scope.spawn(move || lines(stdout, r, stream));
        let b = scope.spawn(move || lines(stderr, r, true));
        if let Input::Bytes(bytes) = input {
            let _ = child.stdin.take().unwrap().write_all(bytes);
        }
        let status = loop {
            if CANCEL.load(Ordering::SeqCst) != 0
                || (timeout != 0 && start.elapsed() >= Duration::from_secs(timeout))
            {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                let _ = child.wait();
                bail!(if CANCEL.load(Ordering::SeqCst) != 0 {
                    "cancelled"
                } else {
                    "timed_out"
                })
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            thread::sleep(Duration::from_millis(30));
        };
        let mut text = a.join().unwrap()?;
        let err = b.join().unwrap()?;
        if stream {
            text.push_str(&err);
        }
        Ok((status.success(), text))
    });
    CHILD.store(0, Ordering::SeqCst);
    result
}
pub fn output(cmd: &mut Command, r: &Request, input: Input, timeout: u64) -> Result<Value> {
    let (ok, s) = run(cmd, r, input, timeout, false)?;
    ensure!(ok, "store provider failed or rejected the request");
    serde_json::from_str(&s).context("invalid provider JSON")
}
