//! Small, build-specific game fixes registered with the universal runner.

#[cfg(target_arch = "aarch64")]
#[path = "spider-man-2/occlusion.rs"]
mod spider_man_2;

pub fn register() {
    #[cfg(target_arch = "aarch64")]
    x86_runtime::game_plugin::register_plugin(&spider_man_2::Profile);
}
