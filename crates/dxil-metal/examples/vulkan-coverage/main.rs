//! Offline SPIR-V coverage. See README.md for the scope of each result.

use std::process::ExitCode;

#[cfg(all(target_os = "macos", feature = "metal"))]
mod audit;

#[cfg(all(target_os = "macos", feature = "metal"))]
fn main() -> ExitCode {
    match audit::run() {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            eprintln!("vulkan-coverage: {message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(not(all(target_os = "macos", feature = "metal")))]
fn main() -> ExitCode {
    eprintln!("vulkan-coverage needs macOS and dxil-metal's metal feature");
    ExitCode::from(2)
}
