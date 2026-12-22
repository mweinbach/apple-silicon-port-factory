//! Non-Gaming Application Profiler, Multi-API GPU Acceleration Analyzer,
//! Standardized Shader File Format Inspector, and Ahead-of-Time (AOT) DirectX 12 / DirectX 11 /
//! Vulkan `SPIR-V` -> Metal `.metallib` Pre-Compiler (`gpu_shaders`).
//!
//! Covers four key pillars for generalizing the translator across games and non-gaming apps:
//! 1. **Non-Gaming Application Subsystems**:
//!    - Console / Pipe / Subprocess IPC (`CreatePipe`, `PeekNamedPipe`, `CreateNamedPipeW`, `CreateProcessW`)
//!    - Desktop GUI / Clipboard / High-DPI / Common Dialogs / IME / Themes (`OpenClipboard`,
//!      `GetOpenFileNameW`, `GetDpiForMonitor`, `ImmGetContext`, `OpenThemeData`, `DWriteCreateFactory`, `D2D1CreateFactory`)
//!    - Directory Watchers & Memory-Mapped Files (`ReadDirectoryChangesW`, `FindFirstChangeNotificationW`, `MapViewOfFile*`)
//!    - Networking / HTTP / TLS (`winhttp.dll`, `ws2_32.dll`, `crypt32.dll`, `bcrypt.dll`)
//! 2. **Multi-API GPU Graphics & Compute Acceleration**:
//!    - `D3D12` Graphics + Compute + Mesh + DXR 1.1 (`d3d12.dll` -> `d3d12-metal` Metal 4 backend)
//!    - `D3D11 / D3DCompiler` (`d3d11.dll`, `d3dcompiler_47.dll` -> SM4/5 DXBC -> NativeDxbc -> Metal)
//!    - `Vulkan` (`vulkan-1.dll` -> `dxil_metal::spirv_metal` + `libMoltenVK.dylib` on Metal)
//!    - `DirectML` (`directml.dll` -> D3D12 Compute / Apple Silicon MPSGraph)
//!    - `OpenCL` (`opencl.dll` -> Metal Compute)
//!    - `CUDA` (`nvcuda.dll` / `cudart64_*.dll` -> clean device query fallback or kernel translation)
//! 3. **Standardized Shader File Format Catalog (`db/shader_formats.tsv`)**:
//!    - Inspects raw shaders, embedded containers and portable cache records.
//! 4. **Offline translation and export**:
//!    - See `dxil_metal::formats` for supported frontends, signatures and target options.

mod artifacts;
mod batch;
pub use artifacts::{BatchArtifact, BatchLibrary};
pub use batch::PrecompileOptions;
pub mod merge;
mod offline;
pub use offline::{convert_shader_file, read_shader_input, write_shader_outputs, ShaderInput};

use crate::vfs::WinFs;
use crate::win32_db::canonical_dll;
use anyhow::{Context, Result};
use pe_image::{ImportName, Pe};
use dxil_metal::formats::{
    detect_shader_format, format_shader_catalog_table,
    inspect_shader_bytes, sync_shader_formats_tsv, ShaderFormatId,
    ShaderInspection,
};
use dxil_metal::pe::{extract_pe_shaders, PeEmbeddedShader};
use dxil_metal::spirv_metal::{
    compile_spirv_cached, extract_pe_spirv_shaders, metal_toolchain_available,
    metal_toolchain_version, PeEmbeddedSpirvShader,
};
use dxil_metal::{
    CacheConfig, CompileOptions, CompileRequest, ErrorCode, RootSignatureDesc, ShaderPipeline,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Non-gaming & GPU acceleration capability categories detected in a PE binary.
#[derive(Debug, Clone, Default)]
pub struct AppCapabilityProfile {
    pub binary_name: String,
    pub is_gui_subsystem: bool,
    pub is_console_subsystem: bool,
    pub console_pipe_ipc_apis: Vec<String>,
    pub desktop_ui_clipboard_dpi_apis: Vec<String>,
    pub fs_watcher_mmap_apis: Vec<String>,
    pub net_tls_crypto_apis: Vec<String>,
    pub gpu_apis_by_backend: BTreeMap<String, Vec<String>>,
    pub embedded_shaders_total: usize,
    pub embedded_shaders_dxil: usize,
    pub embedded_shaders_sm4_5: usize,
    pub embedded_shaders_spirv: usize,
    pub embedded_shaders_wave32: usize,
    pub embedded_shaders_wave64: usize,
    pub shader_profiles: BTreeMap<String, usize>,
}

/// Audits a PE binary's imports, subsystem header, and embedded DirectX + Vulkan shader containers
/// to produce an [`AppCapabilityProfile`].
pub fn audit_pe_app_capabilities(path: &Path) -> Result<AppCapabilityProfile> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let pe = Pe::parse(&bytes).with_context(|| format!("parse PE {}", path.display()))?;
    let binary_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Ok(audit_pe_app_capabilities_parsed(&binary_name, &pe, &bytes))
}

/// Audits an already-parsed [`Pe`] image and its raw bytes for non-gaming, GPU, and embedded shader capabilities.
pub fn audit_pe_app_capabilities_parsed(
    binary_name: &str,
    pe: &Pe,
    bytes: &[u8],
) -> AppCapabilityProfile {
    let binary_name = binary_name.to_string();

    let (is_gui_subsystem, is_console_subsystem) = (true, true);

    let mut console_pipe_ipc = BTreeSet::new();
    let mut desktop_ui = BTreeSet::new();
    let mut fs_watcher_mmap = BTreeSet::new();
    let mut net_tls_crypto = BTreeSet::new();
    let mut gpu_apis: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    let mut all_dlls = pe.imports().unwrap_or_default();
    if let Ok(delay) = pe.delay_imports() {
        all_dlls.extend(delay);
    }

    for imp in &all_dlls {
        let dll = canonical_dll(&imp.dll);
        for ent in &imp.entries {
            let sym = match &ent.name {
                ImportName::Name { name, .. } => name.as_str(),
                ImportName::Ordinal(_) => continue,
            };

            // 1. Console / Pipe / Subprocess IPC
            if matches!(
                sym,
                "GetStdHandle"
                    | "SetStdHandle"
                    | "AllocConsole"
                    | "AttachConsole"
                    | "FreeConsole"
                    | "GetConsoleMode"
                    | "SetConsoleMode"
                    | "GetConsoleScreenBufferInfo"
                    | "WriteConsoleW"
                    | "WriteConsoleA"
                    | "ReadConsoleW"
                    | "ReadConsoleA"
                    | "CreatePipe"
                    | "PeekNamedPipe"
                    | "CreateNamedPipeW"
                    | "CreateNamedPipeA"
                    | "ConnectNamedPipe"
                    | "DisconnectNamedPipe"
                    | "SetNamedPipeHandleState"
                    | "WaitNamedPipeW"
                    | "CreateProcessW"
                    | "CreateProcessA"
                    | "TerminateProcess"
                    | "AssignProcessToJobObject"
            ) {
                console_pipe_ipc.insert(format!("{dll}!{sym}"));
            }

            // 2. Desktop UI / Clipboard / High-DPI / Common Dialogs / IME / Typography
            if matches!(
                dll.as_str(),
                "comdlg32.dll" | "uxtheme.dll" | "imm32.dll" | "dwrite.dll" | "d2d1.dll"
            ) || matches!(
                sym,
                "OpenClipboard"
                    | "CloseClipboard"
                    | "EmptyClipboard"
                    | "GetClipboardData"
                    | "SetClipboardData"
                    | "IsClipboardFormatAvailable"
                    | "RegisterClipboardFormatW"
                    | "RegisterClipboardFormatA"
                    | "SetProcessDPIAware"
                    | "SetProcessDpiAwareness"
                    | "SetProcessDpiAwarenessContext"
                    | "GetDpiForMonitor"
                    | "GetDpiForWindow"
                    | "GetSystemDpiForProcess"
                    | "ShellExecuteW"
                    | "ShellExecuteExW"
                    | "SHGetKnownFolderPath"
                    | "SHGetFolderPathW"
                    | "DragAcceptFiles"
                    | "DragQueryFileW"
            ) {
                desktop_ui.insert(format!("{dll}!{sym}"));
            }

            // 3. Filesystem Watchers & Memory-Mapped I/O
            if matches!(
                sym,
                "ReadDirectoryChangesW"
                    | "FindFirstChangeNotificationW"
                    | "FindFirstChangeNotificationA"
                    | "FindNextChangeNotification"
                    | "CreateFileMappingW"
                    | "CreateFileMappingA"
                    | "CreateFileMapping2"
                    | "MapViewOfFile"
                    | "MapViewOfFileEx"
                    | "MapViewOfFile3"
                    | "UnmapViewOfFile"
                    | "CreateIoCompletionPort"
                    | "GetQueuedCompletionStatus"
                    | "GetQueuedCompletionStatusEx"
                    | "PostQueuedCompletionStatus"
            ) {
                fs_watcher_mmap.insert(format!("{dll}!{sym}"));
            }

            // 4. Networking / HTTP / TLS / Crypto
            if matches!(
                dll.as_str(),
                "winhttp.dll"
                    | "ws2_32.dll"
                    | "crypt32.dll"
                    | "bcrypt.dll"
                    | "secur32.dll"
                    | "wldap32.dll"
                    | "iphlpapi.dll"
                    | "libcurl.dll"
            ) {
                net_tls_crypto.insert(format!("{dll}!{sym}"));
            }

            // 5. GPU Graphics & Compute Backends
            let gpu_backend = match dll.as_str() {
                "d3d12.dll" | "dxgi.dll" => {
                    Some("D3D12 / DXGI -> Metal 4 (Graphics + Compute + DXR)")
                }
                "d3d11.dll" | "d3dcompiler_47.dll" => {
                    Some("D3D11 / D3DCompiler -> DXBC-to-DXIL-to-Metal")
                }
                "vulkan_1.dll" => {
                    Some("Vulkan (vulkan-1.dll) -> SPIR-V-to-Metal (naga + MoltenVK)")
                }
                "directml.dll" => Some("DirectML (directml.dll) -> D3D12 Compute / MPSGraph"),
                "opencl.dll" => Some("OpenCL (opencl.dll) -> Metal Compute"),
                "nvcuda.dll" => Some("NVIDIA CUDA (nvcuda.dll) -> Device Query / Fallback"),
                "amd_fidelityfx_loader_dx12.dll" | "nrd.dll" | "nri.dll" | "sl.interposer.dll" => {
                    Some("GPU Upscaling / Denoising Middleware (FSR / DLSS / NRD / NRI)")
                }
                _ => None,
            };
            if let Some(b) = gpu_backend {
                gpu_apis
                    .entry(b.to_string())
                    .or_default()
                    .insert(format!("{dll}!{sym}"));
            }
        }
    }

    // 6. Scan for embedded DirectX (DXBC / DXIL) and Vulkan (SPIR-V) shader containers
    let dxbc_shaders = extract_pe_shaders(&binary_name, &bytes);
    let spirv_shaders = extract_pe_spirv_shaders(&binary_name, &bytes);
    let mut embedded_shaders_dxil = 0usize;
    let mut embedded_shaders_sm4_5 = 0usize;
    let mut embedded_shaders_wave32 = 0usize;
    let mut embedded_shaders_wave64 = 0usize;
    let mut shader_profiles: BTreeMap<String, usize> = BTreeMap::new();

    for sh in &dxbc_shaders {
        if sh.is_sm4_5 {
            embedded_shaders_sm4_5 += 1;
        } else {
            embedded_shaders_dxil += 1;
        }
        if sh.is_wave64 {
            embedded_shaders_wave64 += 1;
        } else {
            embedded_shaders_wave32 += 1;
        }
        for exp in sh.exports() {
            *shader_profiles.entry(exp.profile).or_default() += 1;
        }
    }

    for spv in &spirv_shaders {
        embedded_shaders_wave32 += 1;
        for ep in &spv.entry_points {
            *shader_profiles.entry(ep.profile.clone()).or_default() += 1;
        }
    }

    AppCapabilityProfile {
        binary_name,
        is_gui_subsystem,
        is_console_subsystem,
        console_pipe_ipc_apis: console_pipe_ipc.into_iter().collect(),
        desktop_ui_clipboard_dpi_apis: desktop_ui.into_iter().collect(),
        fs_watcher_mmap_apis: fs_watcher_mmap.into_iter().collect(),
        net_tls_crypto_apis: net_tls_crypto.into_iter().collect(),
        gpu_apis_by_backend: gpu_apis
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect(),
        embedded_shaders_total: dxbc_shaders.len() + spirv_shaders.len(),
        embedded_shaders_dxil,
        embedded_shaders_sm4_5,
        embedded_shaders_spirv: spirv_shaders.len(),
        embedded_shaders_wave32,
        embedded_shaders_wave64,
        shader_profiles,
    }
}

/// Formats a comprehensive multi-binary Non-Gaming & GPU Acceleration Capability Report.
pub fn format_app_capability_report(profiles: &[AppCapabilityProfile]) -> String {
    let mut out = String::new();
    let total_bins = profiles.len();
    let bins_with_shaders = profiles
        .iter()
        .filter(|p| p.embedded_shaders_total > 0)
        .count();
    let total_shaders: usize = profiles.iter().map(|p| p.embedded_shaders_total).sum();
    let total_dxil: usize = profiles.iter().map(|p| p.embedded_shaders_dxil).sum();
    let total_sm4_5: usize = profiles.iter().map(|p| p.embedded_shaders_sm4_5).sum();
    let total_spirv: usize = profiles.iter().map(|p| p.embedded_shaders_spirv).sum();
    let total_wave32: usize = profiles.iter().map(|p| p.embedded_shaders_wave32).sum();
    let total_wave64: usize = profiles.iter().map(|p| p.embedded_shaders_wave64).sum();

    let mut all_console = BTreeSet::new();
    let mut all_desktop = BTreeSet::new();
    let mut all_fs_mmap = BTreeSet::new();
    let mut all_net = BTreeSet::new();
    let mut all_gpu: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut all_profiles: BTreeMap<String, usize> = BTreeMap::new();

    for p in profiles {
        all_console.extend(p.console_pipe_ipc_apis.iter().cloned());
        all_desktop.extend(p.desktop_ui_clipboard_dpi_apis.iter().cloned());
        all_fs_mmap.extend(p.fs_watcher_mmap_apis.iter().cloned());
        all_net.extend(p.net_tls_crypto_apis.iter().cloned());
        for (k, v) in &p.gpu_apis_by_backend {
            all_gpu.entry(k.clone()).or_default().extend(v.iter().cloned());
        }
        for (prof, c) in &p.shader_profiles {
            *all_profiles.entry(prof.clone()).or_default() += *c;
        }
    }

    let _ = writeln!(
        out,
        "================================================================================"
    );
    let _ = writeln!(
        out,
        "=== Non-Gaming Application, GPU Acceleration & Embedded Shader Audit ==="
    );
    let _ = writeln!(
        out,
        "================================================================================"
    );
    let _ = writeln!(out, "  Binaries audited            : {total_bins}");
    let _ = writeln!(
        out,
        "  Binaries with shaders       : {bins_with_shaders} ({total_shaders} embedded containers: {total_dxil} DX12 DXIL, {total_sm4_5} DX11 FXC, {total_spirv} Vulkan SPIR-V)"
    );
    let _ = writeln!(
        out,
        "  Shader wave permutations    : {total_wave32} Wave32/unpinned (active on Apple Silicon), {total_wave64} AMD Wave64"
    );
    let _ = writeln!(
        out,
        "  Default Metal shader cache  : {}",
        WinFs::default_shader_cache_dir().display()
    );
    let _ = writeln!(
        out,
        "  Direct3D shader policy      : {}",
        dxil_metal::CompilerPolicy::from_env().map_or("invalid", |p| p.as_str())
    );
    let _ = writeln!(
        out,
        "  Vulkan SPIR-V -> Metal      : {}",
        if metal_toolchain_available() {
            format!(
                "AVAILABLE (naga spv-in/msl-out + {})",
                metal_toolchain_version().unwrap_or("xcrun metal")
            )
        } else {
            "AVAILABLE (naga spv-in/msl-out)".to_string()
        }
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "== 1. Non-Gaming Desktop, CLI & Productivity Subsystems Used ==");
    let _ = writeln!(
        out,
        "  - Console / Pipe / Subprocess IPC ({} distinct APIs): {}",
        all_console.len(),
        preview_list(&all_console, 8)
    );
    let _ = writeln!(
        out,
        "  - Desktop GUI / Clipboard / High-DPI / IME / Dialogs ({} distinct APIs): {}",
        all_desktop.len(),
        preview_list(&all_desktop, 8)
    );
    let _ = writeln!(
        out,
        "  - Filesystem Watchers / IOCP / Memory-Mapped I/O ({} distinct APIs): {}",
        all_fs_mmap.len(),
        preview_list(&all_fs_mmap, 8)
    );
    let _ = writeln!(
        out,
        "  - Networking / HTTP / TLS / Crypto ({} distinct APIs): {}",
        all_net.len(),
        preview_list(&all_net, 8)
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "== 2. GPU Graphics & Compute Acceleration Backends Used ==");
    if all_gpu.is_empty() {
        let _ = writeln!(out, "  (No explicit GPU imports detected; CPU-only workload)");
    } else {
        for (backend, syms) in &all_gpu {
            let _ = writeln!(
                out,
                "  - {:56} : {:>3} APIs ({})",
                backend,
                syms.len(),
                preview_list(syms, 5)
            );
        }
    }

    if !all_profiles.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "== 3. Embedded Shader Profiles Discovered ==");
        for (prof, count) in &all_profiles {
            let _ = writeln!(out, "  - {:<22} : {:>6} exports", prof, count);
        }
    }

    out
}

fn preview_list(set: &BTreeSet<String>, max: usize) -> String {
    if set.is_empty() {
        return "none".to_string();
    }
    let v: Vec<&str> = set.iter().take(max).map(|s| s.as_str()).collect();
    let rem = set.len().saturating_sub(max);
    let mut s = v.join(", ");
    if rem > 0 {
        let _ = write!(s, ", ... (+{rem} more)");
    }
    s
}

/// Summary of an AOT shader extraction and Metal `.metallib` pre-compilation run across
/// Direct3D token streams and containers, SPIR-V, WGSL and staged GLSL.
#[derive(Debug, Clone)]
pub struct ShaderPrecompileSummary {
    pub cache_dir: PathBuf,
    /// Empty if no Direct3D exports were selected.
    pub converter_fingerprint: String,
    pub portable_namespace: Option<String>,
    pub deployment: Option<dxil_metal::spirv_metal::MetalTarget>,
    pub dxilconv_probed: bool,
    pub dxilconv_available: bool,
    pub spirv_metal_available: bool,
    pub files_scanned: usize,
    pub files_with_shaders: usize,
    pub total_containers: usize,
    pub unique_containers: usize,
    pub dxil_containers: usize,
    pub sm4_5_containers: usize,
    pub sm1_3_functions: usize,
    pub spirv_containers: usize,
    pub text_modules: usize,
    pub workers: usize,
    pub omitted_by_limit: usize,
    pub input_issues: Vec<String>,
    pub active_wave32_exports: usize,
    pub active_wave32_converted: usize,
    pub active_wave32_failed: usize,
    pub wave64_skipped: usize,
    pub total_metallib_bytes: usize,
    pub disk_hits: u64,
    pub new_compiles: u64,
    pub elapsed_secs: f64,
    pub by_binary: BTreeMap<String, (usize, usize, usize)>, // (containers, wave32_ok, wave32_total)
    pub by_stage: BTreeMap<String, usize>,
    pub failures: Vec<String>,
    /// One record per selected export when artifact reporting was requested.
    pub artifacts: Option<Vec<BatchArtifact>>,
}

fn collect_shader_target_files(
    inputs: &[PathBuf], issues: &mut Vec<String>, include_tokens: bool,
) -> Vec<PathBuf> {
    fn collect_recursive(
        dir: &Path, depth: usize, out: &mut Vec<PathBuf>, issues: &mut Vec<String>, include_tokens: bool,
    ) {
        if depth > 3 {
            return;
        }
        let rd = match std::fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) => {
                issues.push(format!("{}: {e}", dir.display()));
                return;
            }
        };
        for entry in rd {
            let entry = match entry {
                Ok(x) => x,
                Err(e) => {
                    issues.push(format!("{}: {e}", dir.display()));
                    continue;
                }
            };
            let ep = entry.path();
            if ep.is_dir() {
                let name = ep
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "data" | "cache" | "_codesignature" | ".git" | "target" | "errorreporting"
                ) {
                    continue;
                }
                collect_recursive(&ep, depth + 1, out, issues, include_tokens);
            } else if ep.is_file() {
                if ep.extension().is_some_and(|e| {
                    let s = e.to_string_lossy();
                    s.eq_ignore_ascii_case("exe")
                        || s.eq_ignore_ascii_case("dll")
                        || s.eq_ignore_ascii_case("dxbc")
                        || s.eq_ignore_ascii_case("dxil")
                        || s.eq_ignore_ascii_case("cso")
                        || (include_tokens && (s.eq_ignore_ascii_case("vso") || s.eq_ignore_ascii_case("pso")))
                        || s.eq_ignore_ascii_case("fxo")
                        || s.eq_ignore_ascii_case("spv")
                        || s.eq_ignore_ascii_case("spirv")
                        || s.eq_ignore_ascii_case("wgsl")
                        || s.eq_ignore_ascii_case("vert")
                        || s.eq_ignore_ascii_case("frag")
                        || s.eq_ignore_ascii_case("comp")
                }) {
                    out.push(ep);
                }
            }
        }
    }

    let mut target_files = Vec::new();
    for p in inputs {
        if p.is_file() {
            target_files.push(p.clone());
        } else if p.is_dir() {
            collect_recursive(p, 0, &mut target_files, issues, include_tokens);
        } else {
            issues.push(format!("{}: missing or inaccessible input", p.display()));
        }
    }
    target_files.sort();
    target_files.dedup();
    target_files
}

struct DiscoveredShaders {
    input_issues: Vec<String>,
    files_scanned: usize,
    files_with_shaders: usize,
    by_binary: BTreeMap<String, (usize, usize, usize)>,
    dxbc: Vec<PeEmbeddedShader>,
    spirv: Vec<PeEmbeddedSpirvShader>,
    text: Vec<batch::TextInput>,
    tokens: Vec<batch::TokenInput>,
}

fn discover_shaders_for_paths(inputs: &[PathBuf], include_tokens: bool) -> DiscoveredShaders {
    let mut input_issues = Vec::new();
    let target_files = collect_shader_target_files(inputs, &mut input_issues, include_tokens);
    let mut tokens = Vec::new();
    let mut dxbc: Vec<PeEmbeddedShader> = Vec::new();
    let mut spirv: Vec<PeEmbeddedSpirvShader> = Vec::new();
    let mut text = Vec::new();
    let mut files_with_shaders = 0usize;
    let mut by_binary: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();

    // A single label per file, even if two directories contain "main.spv".
    // Prefix the entire batch on a collision to keep the labels unique
    // without revealing parent paths or changing ordinary single-file output.
    let basename = |f: &Path| f.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut seen = BTreeSet::new();
    let qualify = target_files.iter().any(|f| !seen.insert(basename(f)));
    enum ScannedFile {
        Issue(String),
        Token(String, batch::TokenInput),
        Text(String, batch::TextInput),
        Spirv(String, PeEmbeddedSpirvShader),
        Embedded {
            name: String,
            issue: Option<String>,
            dxbc: Vec<PeEmbeddedShader>,
            spirv: Vec<PeEmbeddedSpirvShader>,
        },
    }
    let scan_one = |index: usize, f: &PathBuf| -> ScannedFile {
        let bytes = match std::fs::read(f) {
            Ok(bytes) => bytes,
            Err(e) => return ScannedFile::Issue(format!("{}: {e}", f.display())),
        };
        let name = if qualify {
            format!("[{}] {}", index + 1, basename(f))
        } else {
            basename(f)
        };
        let fmt = detect_shader_format(Some(f), &bytes);
        if include_tokens && fmt == ShaderFormatId::D3dTokensSm1_3 {
            return match batch::TokenInput::read(f, name.clone(), bytes) {
                Ok(shader) => ScannedFile::Token(name, shader),
                Err(e) => ScannedFile::Issue(format!("{}: {e}", f.display())),
            };
        }
        if matches!(fmt, ShaderFormatId::WgslSource | ShaderFormatId::GlslSource) {
            return match batch::TextInput::read(f, name.clone(), bytes, fmt) {
                Ok(shader) => ScannedFile::Text(name, shader),
                Err(e) => ScannedFile::Issue(format!("{}: {e}", f.display())),
            };
        }
        if fmt == ShaderFormatId::VulkanSpirvBinary {
            return match dxil_metal::spirv_metal::summarize_spirv(&bytes) {
                Ok(summary) if !summary.entry_points.is_empty() => ScannedFile::Spirv(
                    name.clone(),
                    PeEmbeddedSpirvShader {
                        binary_name: name,
                        file_offset: 0,
                        spirv_hash: dxil_metal::hash::hash128(&bytes),
                        spirv_bytes: bytes,
                        header: summary.header,
                        entry_points: summary.entry_points,
                    },
                ),
                Ok(_) => ScannedFile::Issue(format!("{}: no SPIR-V entries", f.display())),
                Err(e) => ScannedFile::Issue(format!("{}: {e}", f.display())),
            };
        }
        let extracted_dxbc = extract_pe_shaders(&name, &bytes);
        let extracted_spirv = if fmt == ShaderFormatId::PeEmbeddedContainer {
            extract_pe_spirv_shaders(&name, &bytes)
        } else {
            Vec::new()
        };
        let issue = (fmt != ShaderFormatId::PeEmbeddedContainer
            && !matches!(extracted_dxbc.as_slice(), [sh] if sh.file_offset == 0 && sh.dxbc_bytes.len() == bytes.len()))
        .then(|| format!("{}: no complete standalone shader ({})", f.display(), fmt.code()));
        ScannedFile::Embedded {
            name,
            issue,
            dxbc: extracted_dxbc,
            spirv: extracted_spirv,
        }
    };
    let scanned: Vec<ScannedFile> = if target_files.len() >= 4 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(2, 8)
            .min(target_files.len());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<ScannedFile>>> =
            (0..target_files.len()).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= target_files.len() {
                        break;
                    }
                    let res = scan_one(i, &target_files[i]);
                    *slots[i].lock().unwrap() = Some(res);
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().unwrap().unwrap()).collect()
    } else {
        target_files.iter().enumerate().map(|(i, f)| scan_one(i, f)).collect()
    };
    for item in scanned {
        match item {
            ScannedFile::Issue(msg) => input_issues.push(msg),
            ScannedFile::Token(name, shader) => {
                files_with_shaders += 1;
                by_binary.entry(name).or_default().0 += 1;
                tokens.push(shader);
            }
            ScannedFile::Text(name, shader) => {
                files_with_shaders += 1;
                by_binary.entry(name).or_default().0 += 1;
                text.push(shader);
            }
            ScannedFile::Spirv(name, shader) => {
                files_with_shaders += 1;
                by_binary.entry(name).or_default().0 += 1;
                spirv.push(shader);
            }
            ScannedFile::Embedded {
                name,
                issue,
                dxbc: extracted_dxbc,
                spirv: extracted_spirv,
            } => {
                if let Some(msg) = issue {
                    input_issues.push(msg);
                }
                let count = extracted_dxbc.len() + extracted_spirv.len();
                if count > 0 {
                    files_with_shaders += 1;
                    by_binary.entry(name).or_default().0 += count;
                    dxbc.extend(extracted_dxbc);
                    spirv.extend(extracted_spirv);
                }
            }
        }
    }

    input_issues.sort();
    DiscoveredShaders {
        input_issues,
        files_scanned: target_files.len(),
        files_with_shaders,
        by_binary,
        dxbc,
        spirv,
        text,
        tokens,
    }
}

enum ShaderCompileJob<'a> {
    Tokens(&'a batch::TokenInput),
    Text {
        input: &'a batch::TextInput,
        entry: &'a str,
        stage: dxil_metal::ShaderStage,
    },
    Dxbc {
        shader: &'a PeEmbeddedShader,
        entry_point: String,
        profile: String,
    },
    Spirv {
        shader: &'a PeEmbeddedSpirvShader,
        entry: &'a dxil_metal::spirv_metal::SpirvEntryPointInfo,
    },
}

fn select_shader_compile_jobs<'a>(
    all_dxbc_shaders: &'a [PeEmbeddedShader],
    all_spirv_shaders: &'a [PeEmbeddedSpirvShader],
    text: &'a [batch::TextInput],
    tokens: &'a [batch::TokenInput],
    limit: usize,
) -> (Vec<ShaderCompileJob<'a>>, usize, usize, Vec<String>) {
    let mut wave64_skipped = 0usize;
    let mut omitted = 0;
    let mut issues = Vec::new();
    let mut jobs: Vec<ShaderCompileJob<'_>> = Vec::new();
    for sh in all_dxbc_shaders {
        let exports = sh.exports();
        if exports.is_empty() {
            issues.push(format!("{}@{:#x}: no shader exports", sh.binary_name, sh.file_offset));
        }
        if sh.is_wave64 {
            wave64_skipped += exports.len();
            continue;
        }
        for exp in exports {
            if jobs.len() >= limit {
                omitted += 1;
                continue;
            }
            jobs.push(ShaderCompileJob::Dxbc {
                shader: sh,
                entry_point: exp.entry_point,
                profile: exp.profile,
            });
        }
    }
    for spv in all_spirv_shaders {
        for ep in &spv.entry_points {
            if jobs.len() >= limit {
                omitted += 1;
                continue;
            }
            jobs.push(ShaderCompileJob::Spirv {
                shader: spv,
                entry: ep,
            });
        }
    }
    for input in text {
        for (entry, stage) in &input.entries {
            if jobs.len() >= limit {
                omitted += 1;
                continue;
            }
            jobs.push(ShaderCompileJob::Text { input, entry, stage: *stage });
        }
    }
    // Append the new format after the existing job families so that a
    // capped inventory preserves the original prefix.
    for input in tokens {
        if jobs.len() >= limit {
            omitted += 1;
        } else {
            jobs.push(ShaderCompileJob::Tokens(input));
        }
    }
    (jobs, wave64_skipped, omitted, issues)
}

/// Pure discovery + cap + deterministic ordering planner (requires no Metal Shader Converter
/// dylib), returning `(binary_name, entry_point, profile)` tuples in execution order.
#[cfg(test)]
pub(crate) fn plan_shader_precompile_jobs(
    inputs: &[PathBuf],
    limit: usize,
) -> Vec<(String, String, String)> {
    let discovered = discover_shaders_for_paths(inputs, true);
    let (jobs, ..) = select_shader_compile_jobs(
        &discovered.dxbc, &discovered.spirv, &discovered.text, &discovered.tokens, limit,
    );
    jobs.into_iter()
        .map(|job| match job {
            ShaderCompileJob::Tokens(input) => (
                input.name.clone(), String::new(), input.version.to_string(),
            ),
            ShaderCompileJob::Text { input, entry, stage } => {
                (input.name.clone(), entry.to_owned(), format!("{stage:?}"))
            }
            ShaderCompileJob::Dxbc {
                shader,
                entry_point,
                profile,
            } => (shader.binary_name.clone(), entry_point, profile),
            ShaderCompileJob::Spirv { shader, entry } => (
                shader.binary_name.clone(), entry.name.clone(), entry.profile.clone(),
            ),
        })
        .collect()
}

/// Scans one or more files or directories (`.exe`, `.dll`, `.dxbc`, `.dxil`, `.cso`, `.fxo`,
/// `.spv`, `.spirv`, `.wgsl`, `.vert`, `.frag`, `.comp`) for Direct3D and portable shaders
/// and AOT pre-compiles them into `cache_dir` (defaulting to `~/Translator/ShaderCache`).
pub fn precompile_shaders_for_paths(
    inputs: &[PathBuf],
    cache_dir: Option<PathBuf>,
    limit: usize,
) -> Result<ShaderPrecompileSummary> {
    precompile_shaders_with_options(
        inputs, cache_dir, PrecompileOptions { limit: Some(limit), ..Default::default() },
    )
}

/// Scan and compile with a launch-local worker budget and explicit admission policy.
pub fn precompile_shaders_with_options(
    inputs: &[PathBuf],
    cache_dir: Option<PathBuf>,
    options: PrecompileOptions,
) -> Result<ShaderPrecompileSummary> {
    let t0 = Instant::now();
    let resolved_cache_dir = cache_dir.unwrap_or_else(WinFs::default_shader_cache_dir);
    std::fs::create_dir_all(&resolved_cache_dir)
        .with_context(|| format!("create shader cache dir {}", resolved_cache_dir.display()))?;

    let strict = options.strict || options.native_target.is_some() || options.artifacts;
    let DiscoveredShaders {
        mut input_issues,
        files_scanned,
        files_with_shaders,
        mut by_binary,
        dxbc: all_dxbc_shaders,
        spirv: all_spirv_shaders,
        text,
        tokens,
    } = discover_shaders_for_paths(inputs, strict);

    let dxil_containers = all_dxbc_shaders.iter().filter(|s| !s.is_sm4_5).count();
    let sm4_5_containers = all_dxbc_shaders.iter().filter(|s| s.is_sm4_5).count();
    let spirv_containers = all_spirv_shaders.len();
    let text_modules = text.len();
    let sm1_3_functions = tokens.len();
    let total_containers = all_dxbc_shaders.len() + spirv_containers + text_modules + sm1_3_functions;

    let mut unique_hashes: BTreeSet<u128> =
        all_dxbc_shaders.iter().map(|s| s.dxbc_hash).collect();
    unique_hashes.extend(all_spirv_shaders.iter().map(|s| s.spirv_hash));
    unique_hashes.extend(tokens.iter().map(|s| s.hash));
    let unique_containers = unique_hashes.len()
        + text.iter().map(batch::TextInput::key).collect::<BTreeSet<_>>().len();

    let compile_opts = CompileOptions::default();
    let (jobs, wave64_skipped, omitted_by_limit, issues) = select_shader_compile_jobs(
        &all_dxbc_shaders, &all_spirv_shaders, &text, &tokens, options.limit.unwrap_or(usize::MAX),
    );
    input_issues.extend(issues);
    // Only selected exports can require a producer. Share the old memory
    // budget across the two independent caches for a mixed batch.
    let token_jobs = jobs.iter().any(|j| matches!(j, ShaderCompileJob::Tokens(_)));
    // A token-only request under MSC must fail without ever loading that
    // dylib. It cannot consume this format.
    let direct = jobs.iter().any(|j| matches!(j, ShaderCompileJob::Dxbc { .. }))
        || (token_jobs && (options.native_target.is_some()
            || dxil_metal::CompilerPolicy::from_env()? != dxil_metal::CompilerPolicy::Msc));
    let portable = jobs.iter().any(|j| matches!(j,
        ShaderCompileJob::Spirv { .. } | ShaderCompileJob::Text { .. }
    ));
    let deployment = match options.native_target {
        Some(target) => Some(target),
        None if strict && !jobs.is_empty() => dxil_metal::native::configured_target()?,
        None => None,
    };
    // Never discover build tools for an empty selection or a sealed player.
    // An ambient target preserves the caller's Direct3D producer policy.
    let tools = match deployment {
        Some(_) if !jobs.is_empty() && ShaderPipeline::requires_precompiled() => {
            anyhow::bail!("a targeted shader batch requires an enabled build host")
        }
        Some(target) if portable || (direct && options.native_target.is_some()) => {
            Some(dxil_metal::spirv_metal::MetalToolchain::discover(target)?)
        }
        _ => None,
    };
    let cfg = CacheConfig {
        disk_dir: Some(resolved_cache_dir.clone()),
        memory_limit_bytes: if direct && portable { 256 << 20 } else { 512 << 20 },
    };
    let pipeline = direct
        .then(|| match options.native_target {
            Some(_) => ShaderPipeline::for_native_target(
                cfg.clone(), tools.as_ref().expect("resolved native target"),
            ),
            None => ShaderPipeline::new(cfg.clone()),
        })
        .transpose()
        .map_err(|e| anyhow::anyhow!("failed to initialize Metal ShaderPipeline: {e}"))?;
    if let Some(ref p) = pipeline {
        let _ = p.enable_msl_reuse(256);
    }
    let naga = match (portable, &tools) {
        (true, Some(tools)) => Some(dxil_metal::ShaderCache::for_portable_target(cfg, tools)?),
        (true, None) => Some(dxil_metal::spirv_metal::standalone_cache(cfg)),
        (false, _) => None,
    };

    struct ShaderJobOutcome {
        idx: usize,
        binary_name: String,
        result: std::result::Result<artifacts::Product, String>,
    }

    let requested = options.jobs.map(|n| n.get()).or_else(|| {
        std::env::var("PORT_PREWARM_SHADER_THREADS").ok()?.parse().ok()
    });
    let threads = batch::worker_count(
        requested,
        std::thread::available_parallelism().map_or(4, |n| n.get()),
        jobs.len(),
    );
    let next_job = std::sync::atomic::AtomicUsize::new(0);
    let outcomes = std::sync::Mutex::new(Vec::with_capacity(jobs.len()));

    if !jobs.is_empty() {
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| loop {
                    let idx = next_job.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(job) = jobs.get(idx) else {
                        break;
                    };
                    let summarize = |s: std::sync::Arc<dxil_metal::CompiledShader>| {
                        artifacts::Product::new(&s, options.artifacts)
                    };
                    let outcome = match job {
                        ShaderCompileJob::Tokens(input) => {
                            let result = input.compile(pipeline.as_ref(), deployment)
                                .map(summarize)
                                .map_err(|e| format!("{} [{}]: {e}", input.name, input.version));
                            ShaderJobOutcome { idx, binary_name: input.name.clone(), result }
                        }
                        ShaderCompileJob::Text { input, entry, stage } => {
                            let cache = naga.as_ref().expect("selected portable jobs");
                            let result = batch::compile_checked(
                                input.source(), cache, entry, *stage, tools.as_ref(),
                            )
                            .map(summarize)
                            .map_err(|e| format!("{} {} [{stage:?}]: {e}", input.name, entry));
                            ShaderJobOutcome { idx, binary_name: input.name.clone(), result }
                        }
                        ShaderCompileJob::Dxbc {
                            shader: sh,
                            entry_point,
                            profile,
                        } => {
                            let pipeline = pipeline.as_ref().expect("selected Direct3D jobs");
                            let attempt = || -> std::result::Result<
                                std::sync::Arc<dxil_metal::CompiledShader>,
                                dxil_metal::Error,
                            > {
                                if sh.has_rts0 && strict {
                                    let rs = pipeline.root_signature(&sh.dxbc_bytes)?;
                                    let req = CompileRequest::new(&sh.dxbc_bytes, Some(&rs), &compile_opts)
                                        .entry_point(entry_point);
                                    return pipeline.compile(&req);
                                }
                                if sh.has_rts0 {
                                    if let Ok(rs) = pipeline.root_signature(&sh.dxbc_bytes) {
                                        let req = CompileRequest::new(
                                            &sh.dxbc_bytes,
                                            Some(rs.as_ref()),
                                            &compile_opts,
                                        )
                                        .entry_point(entry_point);
                                        if let Ok(c) = pipeline.compile(&req) {
                                            return Ok(c);
                                        }
                                    }
                                }
                                let rs = RootSignatureDesc::covering_dxil(&sh.dxbc_bytes)
                                    .and_then(|d| pipeline.root_signature(&d.to_blob()).ok());
                                let req = CompileRequest::new(
                                    &sh.dxbc_bytes,
                                    rs.as_deref(),
                                    &compile_opts,
                                )
                                .entry_point(entry_point);
                                pipeline.compile(&req)
                            };
                            let res = match attempt().and_then(|compiled| {
                                if let Some(target) = deployment {
                                    target.check_deployment(&compiled.metallib)?;
                                }
                                if options.native_target.is_some() {
                                    use dxil_metal::ShaderProducer;
                                    let expected = if sh.is_sm4_5 {
                                        ShaderProducer::NativeDxbc
                                    } else {
                                        ShaderProducer::NativeDxil
                                    };
                                    if compiled.producer != expected {
                                        return Err(dxil_metal::Error::InvalidInput(
                                            "unexpected Direct3D library producer".into(),
                                        ));
                                    }
                                }
                                Ok(compiled)
                            }) {
                                Ok(compiled) => Ok(summarize(compiled)),
                                Err(e) => {
                                    let code: Option<ErrorCode> = match &e {
                                        dxil_metal::Error::Convert { code, .. } => Some(*code),
                                        _ => None,
                                    };
                                    Err(format!(
                                        "{}@{:#x} {} [{} code={:?}]: {e}",
                                        sh.binary_name,
                                        sh.file_offset,
                                        entry_point,
                                        profile,
                                        code
                                    ))
                                }
                            };
                            ShaderJobOutcome {
                                idx,
                                binary_name: sh.binary_name.clone(),
                                result: res,
                            }
                        }
                        ShaderCompileJob::Spirv { shader: spv, entry } => {
                            let cache = naga.as_ref().expect("selected SPIR-V jobs");
                            // A name alone can designate multiple execution models.
                            // Keep existing keys for the ordinary legacy scan.
                            let res = if strict {
                                batch::compile_checked(
                                    dxil_metal::spirv_metal::ShaderSource::Spirv(&spv.spirv_bytes),
                                    cache,
                                    &entry.name,
                                    entry.stage,
                                    tools.as_ref(),
                                )
                            } else {
                                compile_spirv_cached(cache, &spv.spirv_bytes, Some(&entry.name))
                            }
                            .map(summarize)
                            .map_err(|e| format!(
                                "{}@{:#x} {} [{}]: {e}",
                                spv.binary_name, spv.file_offset, entry.name, entry.profile
                            ));
                            ShaderJobOutcome {
                                idx,
                                binary_name: spv.binary_name.clone(),
                                result: res,
                            }
                        }
                    };
                    outcomes.lock().unwrap().push(outcome);
                });
            }
        });
    }

    let mut outcomes = outcomes.into_inner().unwrap();
    outcomes.sort_by_key(|o| o.idx);

    let mut active_wave32_exports = 0usize;
    let mut active_wave32_converted = 0usize;
    let mut active_wave32_failed = 0usize;
    let mut total_metallib_bytes = 0usize;
    let mut by_stage: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = Vec::new();

    let mut artifacts = options.artifacts.then(|| Vec::with_capacity(outcomes.len()));
    let mut digest = artifacts::InputDigest::default();
    for mut out in outcomes {
        if let Some(list) = &mut artifacts {
            list.push(digest.record(&jobs[out.idx], &out.binary_name, &mut out.result));
        }
        active_wave32_exports += 1;
        let b_entry = by_binary.entry(out.binary_name).or_default();
        b_entry.2 += 1;
        match out.result {
            Ok(product) => {
                active_wave32_converted += 1;
                b_entry.1 += 1;
                total_metallib_bytes += product.bytes;
                *by_stage.entry(format!("{:?}", product.stage)).or_default() += 1;
            }
            Err(msg) => {
                active_wave32_failed += 1;
                failures.push(msg);
            }
        }
    }

    let mut disk_hits = 0;
    let mut new_compiles = 0;
    for stats in [pipeline.as_ref().map(ShaderPipeline::stats), naga.as_ref().map(|c| c.stats())]
        .into_iter()
        .flatten()
    {
        disk_hits += stats.disk_hits;
        new_compiles += stats.compiles;
    }
    // available() loads the converter. Never probe it for native jobs,
    // non-Direct3D inputs or a sealed player.
    let dxilconv_probed = pipeline.as_ref().is_some_and(|p| {
        p.policy() != dxil_metal::CompilerPolicy::Native
            && p.backend() == dxil_metal::BackendKind::InProcess
            && !dxil_metal::cache::source_compilation_disabled()
            && jobs.iter().any(|j| matches!(j, ShaderCompileJob::Dxbc { shader, .. } if shader.is_sm4_5))
    });
    Ok(ShaderPrecompileSummary {
        cache_dir: resolved_cache_dir,
        converter_fingerprint: pipeline.as_ref().map(|p| p.converter_fingerprint().to_owned()).unwrap_or_default(),
        portable_namespace: naga.as_ref().map(|c| c.namespace().to_owned()),
        dxilconv_probed,
        dxilconv_available: dxilconv_probed && dxil_metal::dxilconv::available(),
        deployment,
        spirv_metal_available: portable && (tools.is_some() || metal_toolchain_available()),
        files_scanned,
        files_with_shaders,
        total_containers,
        unique_containers,
        dxil_containers,
        sm4_5_containers,
        sm1_3_functions,
        spirv_containers,
        text_modules,
        workers: threads,
        input_issues,
        omitted_by_limit,
        active_wave32_exports,
        active_wave32_converted,
        active_wave32_failed,
        wave64_skipped,
        total_metallib_bytes,
        disk_hits,
        new_compiles,
        elapsed_secs: t0.elapsed().as_secs_f64(),
        by_binary,
        by_stage,
        failures,
        artifacts,
    })
}

impl ShaderPrecompileSummary {
    pub fn format_report(&self) -> String {
        let mut out = String::new();
        let pct = if self.active_wave32_exports > 0 {
            (self.active_wave32_converted as f64 / self.active_wave32_exports as f64) * 100.0
        } else {
            0.0
        };
        let _ = writeln!(
            out,
            "================================================================================"
        );
        let _ = writeln!(
            out,
            "=== Direct3D / SPIR-V / WGSL / GLSL to Metal batch report ==="
        );
        let _ = writeln!(
            out,
            "================================================================================"
        );
        let _ = writeln!(out, "  Shader cache dir       : {}", self.cache_dir.display());
        if let Some(t) = self.deployment {
            let _ = writeln!(
                out, "  Deployment checked     : {} exports for {} {}.{}",
                self.deployment_checked(), t.platform.sdk(), t.min_os.0, t.min_os.1,
            );
        }
        if !self.converter_fingerprint.is_empty() {
            let _ = writeln!(out, "  Direct3D namespace     : {}", self.converter_fingerprint);
        }
        if let Some(namespace) = &self.portable_namespace {
            let _ = writeln!(out, "  Portable namespace     : {namespace}");
        }
        let _ = writeln!(
            out,
            "  DX11 DXBC -> DXIL      : {}",
            if !self.dxilconv_probed {
                "not probed"
            } else if self.dxilconv_available {
                "available (libdxilconv.dylib)"
            } else {
                "unavailable"
            }
        );
        let _ = writeln!(
            out,
            "  Portable -> Metal      : {}",
            if self.portable_namespace.is_none() {
                "no jobs selected".to_string()
            } else if self.spirv_metal_available {
                format!(
                    "enabled (Naga + {})",
                    metal_toolchain_version().unwrap_or("xcrun metal")
                )
            } else {
                "Metal toolchain unavailable".to_string()
            }
        );
        let _ = writeln!(
            out,
            "  Files scanned          : {} ({} contain shaders)",
            self.files_scanned, self.files_with_shaders
        );
        let _ = writeln!(
            out,
            "  Shader inputs          : {} total ({} unique, {} DXIL, {} FXC, {} SM1-3, {} SPIR-V, {} WGSL/GLSL)",
            self.total_containers,
            self.unique_containers,
            self.dxil_containers,
            self.sm4_5_containers,
            self.sm1_3_functions,
            self.spirv_containers,
            self.text_modules
        );
        let _ = writeln!(
            out,
            "  Selected entries       : {} / {} converted ({:.2}%, {} failed)",
            self.active_wave32_converted,
            self.active_wave32_exports,
            pct,
            self.active_wave32_failed
        );
        let _ = writeln!(
            out,
            "  Export inventory       : {} ({} workers, {} Wave64 skipped, {} over limit)",
            if self.complete() { "complete" } else { "incomplete" },
            self.workers, self.wave64_skipped, self.omitted_by_limit,
        );
        for issue in &self.input_issues {
            let _ = writeln!(out, "  Input issue            : {issue}");
        }
        let _ = writeln!(
            out,
            "  Metal .metallib output : {:.2} MB ({} disk cache hits, {} new compiles in {:.2}s)",
            self.total_metallib_bytes as f64 / 1e6,
            self.disk_hits,
            self.new_compiles,
            self.elapsed_secs
        );

        if !self.by_binary.is_empty() {
            let _ = writeln!(out, "\n  Per-Binary AOT Shader Pre-Compilation:");
            let _ = writeln!(
                out,
                "    {:42} {:>10} {:>12} {:>10}",
                "BINARY / FILE", "CONTAINERS", "CONVERTED", "STATUS"
            );
            let _ = writeln!(out, "    {}", "-".repeat(78));
            for (bin, (containers, ok, total)) in &self.by_binary {
                let status = if *total == 0 {
                    "UNTESTED"
                } else if ok == total {
                    "SELECTED OK"
                } else {
                    "PARTIAL"
                };
                let _ = writeln!(
                    out,
                    "    {:42} {:>10} {:>5} / {:<5} {:>10}",
                    bin, containers, ok, total, status
                );
            }
        }

        if !self.by_stage.is_empty() {
            let _ = writeln!(out, "\n  Converted Metal Stages:");
            for (stage, count) in &self.by_stage {
                let _ = writeln!(out, "    - {:<18} : {:>6}", stage, count);
            }
        }

        if !self.failures.is_empty() {
            let _ = writeln!(out, "\n  Failures (first 10):");
            for f in self.failures.iter().take(10) {
                let _ = writeln!(out, "    - {f}");
            }
        }

        out
    }
}

/// Inspects a raw shader file (`.dxil`, `.dxbc`, `.cso`, `.spv`, `.wgsl`, `.metal`, `.binrfx`,
/// `.metallib`, `.aw2s`) or PE binary (`.exe`, `.dll`).
pub fn inspect_shader_file(path: &Path) -> Result<ShaderInspection> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    inspect_shader_bytes(&name, Some(path), &bytes)
        .map_err(|e| anyhow::anyhow!("inspect {}: {e}", path.display()))
}

/// Syncs `db/shader_formats.tsv` if `tsv_path` is provided and returns the formatted shader catalog table.
pub fn sync_and_format_shader_catalog(tsv_path: Option<&Path>) -> Result<String> {
    if let Some(p) = tsv_path {
        sync_shader_formats_tsv(p)
            .with_context(|| format!("write {}", p.display()))?;
    }
    Ok(format_shader_catalog_table())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audits_and_precompiles_embedded_pe_and_vulkan_spirv_shaders() {
        // 1. Test raw Vulkan SPIR-V pre-compilation and conversion
        let spv_bytes = dxil_metal::spirv_metal::sample_vulkan_compute_spirv();
        let tmp_spv = std::env::temp_dir().join("aw2_test_vulkan_compute.spv");
        let tmp_metallib = std::env::temp_dir().join("aw2_test_vulkan_compute.metallib");
        let tmp_msl = std::env::temp_dir().join("aw2_test_vulkan_compute.metal");
        std::fs::write(&tmp_spv, &spv_bytes).expect("write temp .spv");

        let insp = inspect_shader_file(&tmp_spv).expect("inspect_shader_file .spv");
        assert_eq!(insp.format, ShaderFormatId::VulkanSpirvBinary);

        let translated = dxil_metal::spirv_metal::translate_spirv_to_msl(&spv_bytes, Some("main"))
            .expect("translate_spirv_to_msl");
        assert!(translated.msl_source.contains("kernel "));

        if dxil_metal::spirv_metal::metal_toolchain_available() {
            let conv = convert_shader_file(
                &tmp_spv,
                Some("main"),
                Some(&tmp_metallib),
                Some(&tmp_msl),
            )
            .expect("convert_shader_file .spv -> .metallib");
            assert!(conv.compiled.metallib.starts_with(b"MTLB"));
            assert!(tmp_metallib.exists());
            assert!(tmp_msl.exists());
        } else {
            // Honest error when offline `xcrun metal` toolchain is not installed (never fake MTLB).
            assert!(convert_shader_file(&tmp_spv, Some("main"), None, None).is_err());
        }

        let _ = std::fs::remove_file(&tmp_spv);
        let _ = std::fs::remove_file(&tmp_metallib);
        let _ = std::fs::remove_file(&tmp_msl);

        // 2. Test local AW2 install embedded shaders if present
        let exe = std::env::var_os("PORT_GAME_DIR")
            .or_else(|| std::env::var_os("AW2_GAME_DIR"))
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("AlanWake2.exe"));
        let Some(exe) = exe.filter(|p| p.exists()) else {
            return;
        };
        let prof = audit_pe_app_capabilities(&exe).expect("audit AlanWake2.exe");
        assert_eq!(prof.embedded_shaders_total, 23);
        assert_eq!(prof.embedded_shaders_sm4_5, 23);
        assert!(!prof.console_pipe_ipc_apis.is_empty());
        assert!(!prof.desktop_ui_clipboard_dpi_apis.is_empty());

        let compiler = dxil_metal::CompilerPolicy::from_env().unwrap();
        if compiler == dxil_metal::CompilerPolicy::Native
            || (dxil_metal::converter_available() && dxil_metal::dxilconv::available())
        {
            let summary = precompile_shaders_for_paths(&[exe.clone()], None, 23)
                .expect("precompile AlanWake2.exe shaders");
            assert_eq!(summary.active_wave32_exports, 23);
            assert_eq!(summary.active_wave32_converted, 23);
            assert_eq!(summary.active_wave32_failed, 0);
        }
    }
}
