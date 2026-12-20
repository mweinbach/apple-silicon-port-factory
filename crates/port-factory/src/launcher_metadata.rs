// Shared wire format. The launcher links only serde_json and port-manifest.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct LauncherMetadata {
    pub title: String,
    pub store: String,
    pub app_id: String,
    pub steam_id: String,
    pub exe_rel: String,
    pub cache_key: String,
    pub image_base: u64,
    pub size_of_image: u32,
    pub static_modules: usize,
    pub aot_count: usize,
    pub aot_dylib: String,
    pub extra_dylibs: Vec<String>,
    pub namespace: String,
    pub compiler: String,
    pub profile: String,
    pub vulkan: String,
}
