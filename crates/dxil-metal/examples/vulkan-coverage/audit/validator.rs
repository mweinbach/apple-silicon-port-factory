//! Validate the exact bytes in the report. A missing or misconfigured
//! executable must not make an entire corpus look invalid.

use super::{
    input::sha256,
    report::{Check, Status},
};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Validator {
    exe: PathBuf,
    args: Vec<String>,
    pub identity: Value,
}

// SPIR-V 1.0, Shader, Logical GLSL450, void compute entry "main", LocalSize 1x1x1.
pub const CONTROL: &[u32] = &[
    0x07230203, 0x10000, 0, 5, 0, 0x20011, 1, 0x3000e, 0, 1, 0x5000f, 5, 3, 0x6e69616d, 0, 0x60010,
    3, 17, 1, 1, 1, 0x20013, 1, 0x30021, 2, 1, 0x50036, 1, 3, 0, 2, 0x200f8, 4, 0x100fd, 0x10038,
];

impl Validator {
    pub fn open(program: &Path, args: Vec<String>) -> Result<Self, String> {
        let exe = if program.components().count() == 1 {
            env::split_paths(&env::var_os("PATH").unwrap_or_default())
                .map(|dir| dir.join(program))
                .find(|f| f.is_file())
                .ok_or_else(|| format!("{} missing from PATH", program.display()))?
        } else {
            program.to_owned()
        };
        let exe = exe
            .canonicalize()
            .map_err(|e| format!("{}: {e}", exe.display()))?;
        let hash = sha256(&fs::read(&exe).map_err(|e| e.to_string())?);
        let out = Command::new(&exe)
            .arg("--version")
            .output()
            .map_err(|e| e.to_string())?;
        let version = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !version.starts_with("SPIRV-Tools ") {
            return Err(format!(
                "expected spirv-val --version, got {} {version} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let identity = json!({
            "executable": exe.display().to_string(), "sha256": hash,
            "version": version.lines().next(), "controls": "valid_accepted_invalid_rejected",
        });
        let val = Self {
            exe,
            args,
            identity,
        };
        let good: Vec<_> = CONTROL.iter().flat_map(|w| w.to_le_bytes()).collect();
        for (input, expected) in [
            (good.as_slice(), Status::Passed),
            (&[0u8; 4][..], Status::Invalid),
        ] {
            let check = val.validate(input);
            if check.status != expected {
                return Err(format!(
                    "validator control expected {expected:?}, got {:?}: {}",
                    check.status, check.detail
                ));
            }
        }
        Ok(val)
    }

    pub fn validate(&self, bytes: &[u8]) -> Check {
        match self.invoke(bytes) {
            Ok(check) => check,
            Err(e) => Check::error(format!("spirv-val I/O: {e}")),
        }
    }

    fn invoke(&self, bytes: &[u8]) -> std::io::Result<Check> {
        let mut child = Command::new(&self.exe)
            .args(&self.args)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut pipe = child.stdin.take().unwrap();
        // Drain both diagnostic pipes even if a failed tool stops consuming stdin.
        let (sent, out) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || pipe.write_all(bytes));
            let out = child.wait_with_output();
            (writer.join().unwrap(), out)
        });
        let out = out?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let detail = format!("{stderr}{stdout}");
        if let Err(e) = sent {
            return Ok(Check::error(format!(
                "spirv-val stdin: {e}; {} {detail}",
                out.status
            )));
        }
        let status = if out.status.success() {
            Status::Passed
        } else if out.status.code() == Some(1)
            && (stderr.starts_with("error: line ")
                || stderr.starts_with("error: file size should be a multiple of 4"))
        {
            Status::Invalid
        } else {
            return Ok(Check::error(format!("spirv-val {}: {detail}", out.status)));
        };
        Ok(Check::new(status, detail.trim()))
    }
}
