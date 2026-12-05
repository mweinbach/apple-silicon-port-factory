//! Opt-in hardware verification of the separately bound Vulkan ray compiler.
//! See src/vulkan_shader/program/ray/README.md. No external inputs are bundled.
#[cfg(all(target_os = "macos", feature = "metal"))]
mod verify;

#[cfg(all(target_os = "macos", feature = "metal"))]
fn main() {
    verify::run();
}
#[cfg(not(all(target_os = "macos", feature = "metal")))]
fn main() {
    panic!("requires macOS and the metal feature");
}
