//! Inventory original portable recipes and measure strict native compiler coverage.
//! See README.md in this directory for the report contract and reproduction commands.

#[cfg(target_os = "macos")]
mod cli;
#[cfg(target_os = "macos")]
mod group;
#[cfg(target_os = "macos")]
mod input;
#[cfg(target_os = "macos")]
mod opengl;
#[cfg(target_os = "macos")]
mod portable;
#[cfg(target_os = "macos")]
mod ray;
#[cfg(target_os = "macos")]
mod report;
#[cfg(target_os = "macos")]
mod requests;
#[cfg(target_os = "macos")]
mod sm13;
#[cfg(all(test, target_os = "macos"))]
mod tests;
#[cfg(target_os = "macos")]
mod validate;

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    match cli::run() {
        Ok(code) => code.into(),
        Err(e) => {
            eprintln!("native-coverage failed with {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("native-coverage is an offline macOS build tool");
    std::process::ExitCode::FAILURE
}
