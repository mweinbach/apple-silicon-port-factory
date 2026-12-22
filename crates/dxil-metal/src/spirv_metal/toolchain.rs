//! Apple offline compiler shared by the MSL emitters. Resolve tools once per batch.
//! Neither discovery nor compilation loads Metal Shader Converter.

use super::{effective_metal_std, MslCompileOptions};
use crate::{cache, hash::KeyHasher, Error, ErrorCode};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplePlatform {
    MacOS,
    Ios,
    IosSimulator,
}

impl ApplePlatform {
    pub const fn sdk(self) -> &'static str {
        match self {
            Self::MacOS => "macosx",
            Self::Ios => "iphoneos",
            Self::IosSimulator => "iphonesimulator",
        }
    }
}

/// Explicit offline destination. Constructors select safe math, -O2 and the newest
/// language the minimum OS can load: MSL 4.1 from OS 27, otherwise MSL 4.0 (Apple's
/// driver silently raises an older 4.1 deployment to 27). Set `msl` for another standard. Explicit targets never downgrade the language,
/// drop RTZ or silently raise the minimum OS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MetalTarget {
    pub platform: ApplePlatform,
    pub min_os: (u16, u16),
    pub msl: MslCompileOptions,
}

impl MetalTarget {
    /// Check the current process before opening a portable Metal library.
    /// Offline inventory verification can run on a different platform.
    #[cfg(feature = "metal")]
    pub fn check_runtime(self) -> Result<(), Error> {
        let platform = if cfg!(all(target_os = "ios", target_abi = "sim")) {
            ApplePlatform::IosSimulator
        } else if cfg!(all(target_os = "ios", not(target_abi = "macabi"))) {
            ApplePlatform::Ios
        } else if cfg!(target_os = "macos") {
            ApplePlatform::MacOS
        } else {
            return Err(Error::Unsupported(
                "unsupported Metal playback platform".into(),
            ));
        };
        let os = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        let (major, minor) = self.min_os;
        if self.platform != platform
            || (major as isize, minor as isize) > (os.majorVersion, os.minorVersion)
        {
            return Err(Error::Unsupported(format!(
                "{} cannot run on {platform:?} {}.{}",
                self.os(""),
                os.majorVersion,
                os.minorVersion
            )));
        }
        Ok(())
    }

    pub const fn macos(major: u16, minor: u16) -> Self {
        Self {
            platform: ApplePlatform::MacOS,
            min_os: (major, minor),
            msl: MslCompileOptions {
                naga_lang_version: (4, 0),
                std_version: if major >= 27 { "metal4.1" } else { "metal4.0" },
                rtz_fp_conversion: false,
                fast_math: false,
            },
        }
    }

    pub const fn ios(major: u16, minor: u16) -> Self {
        Self {
            platform: ApplePlatform::Ios,
            ..Self::macos(major, minor)
        }
    }

    pub const fn ios_simulator(major: u16, minor: u16) -> Self {
        Self {
            platform: ApplePlatform::IosSimulator,
            ..Self::macos(major, minor)
        }
    }

    /// Pin the baseline MSL 4.0 standard (`PORT_METAL41_SPIRV=0`).
    pub const fn with_msl40(mut self) -> Self {
        self.msl.std_version = "metal4.0";
        self.msl.rtz_fp_conversion = false;
        self
    }

    /// True for the plain math profile shared by portable Vulkan and SM 1-3 artifacts.
    pub(crate) fn has_portable_profile(self) -> bool {
        self.with_msl40().msl == Self::macos(26, 0).msl
            && matches!(self.msl.std_version, "metal4.0" | "metal4.1")
    }

    fn os(self, patch: &str) -> String {
        let (major, minor) = self.min_os;
        match self.platform {
            ApplePlatform::MacOS => format!("macosx{major}.{minor}{patch}"),
            ApplePlatform::Ios => format!("ios{major}.{minor}{patch}"),
            ApplePlatform::IosSimulator => format!("ios{major}.{minor}{patch}-simulator"),
        }
    }

    /// Check the explicit SDK, AIR triple and requested deployment in the
    /// path-independent identity written by `MetalToolchain::resolve`. This
    /// also works on a player with no SDK installed.
    ///
    /// Recorded targets name only the platform and OS, so an artifact built with the
    /// language pinned to MSL 4.0 also matches.
    pub(crate) fn matches_offline_identity(self, identity: &str) -> bool {
        self.matches_identity(identity) || self.with_msl40().matches_identity(identity)
    }

    fn matches_identity(self, identity: &str) -> bool {
        let Some((description, flags)) = identity.rsplit_once(" flags=") else {
            return false;
        };
        let Some(os) = description
            .split_once(" target=")
            .and_then(|(_, tail)| tail.split_once(" compiler="))
            .and_then(|(triple, _)| triple.split_once("-apple-"))
            .map(|(_, os)| os)
        else {
            return false;
        };
        let target = format!("-mtargetos={}", self.os(""));
        let standard = format!("-std={}", self.msl.std_version);
        description.starts_with(&format!("metal-offline/v1 sdk={} ", self.platform.sdk()))
            && (os == self.os(".0") || os == self.os(""))
            && flags.split_whitespace().any(|f| f == target)
            && flags.split_whitespace().any(|f| f == standard)
    }

    /// A portable build pins the complete ordered argument list, including
    /// math flags. A later option can override an earlier one.
    pub(crate) fn matches_compile_profile(self, identity: &str) -> bool {
        [self, self.with_msl40()].into_iter().any(|t| {
            t.matches_identity(identity)
                && identity
                    .rsplit_once(" flags=")
                    .is_some_and(|(_, flags)| flags == compile_flags(Some(t), t.msl).join(" "))
        })
    }

    /// Verify a complete offline library's platform and minimum deployment
    /// version against this target without invoking a compiler or a GPU.
    pub fn check_deployment(self, header: &[u8]) -> Result<(), Error> {
        check_library_header(header)?;
        let platform = match self.platform {
            ApplePlatform::MacOS => 0x81,
            ApplePlatform::Ios => 0x82,
            ApplePlatform::IosSimulator => 0x87,
        };
        let [a, b] = self.min_os.0.to_le_bytes();
        let [c, d] = self.min_os.1.to_le_bytes();
        let actual = &header[11..16];
        if actual != [platform, a, b, c, d] {
            return Err(Error::Convert {
                code: ErrorCode::UnableToVerifyModule,
                message: format!(
                    "metallib deployment bytes {actual:02x?} do not identify {}",
                    self.os("")
                ),
            });
        }
        Ok(())
    }
}

fn check_library_header(bytes: &[u8]) -> Result<(), Error> {
    if !bytes.starts_with(b"MTLB")
        || bytes.len() < 24
        || u64::from_le_bytes(bytes[16..24].try_into().unwrap()) != bytes.len() as u64
    {
        return Err(Error::Convert {
            code: ErrorCode::UnableToVerifyModule,
            message: "missing or inconsistent metallib header".into(),
        });
    }
    Ok(())
}

// A successful linker exit does not prove the input was consumed. Ignoring
// an incompatible AIR file can still yield a correctly sized MTLB header.
// Inspect only new shader links here. Header-only deployment probes and
// compatibility checks on existing artifacts keep their separate contracts.
fn check_shader_link(bytes: &[u8], target: Option<MetalTarget>) -> Result<(), Error> {
    if let Some(target) = target {
        target.check_deployment(bytes)?;
    }
    let exports = crate::formats::metal_exports(bytes).map_err(|e| Error::Convert {
        code: ErrorCode::UnableToVerifyModule,
        message: format!("invalid metallib link output: {e}"),
    })?;
    if exports.is_empty() {
        return Err(Error::Convert {
            code: ErrorCode::UnableToVerifyModule,
            message: "metallib linked no exported functions".into(),
        });
    }
    Ok(())
}

pub(super) fn cache_only() -> bool {
    cache::source_compilation_disabled()
}

pub(super) fn require_host() -> Result<(), Error> {
    if !cfg!(target_os = "macos") || cache_only() {
        return Err(Error::Load(
            "offline Metal tools require a build Mac outside cache-only mode. Load the precompiled artifact by key".into(),
        ));
    }
    Ok(())
}

fn run(cmd: &mut Command, label: &str, code: ErrorCode) -> Result<String, Error> {
    let out = cmd
        .output()
        .map_err(|e| Error::Load(format!("spawn {label}: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(Error::Convert {
            code,
            message: format!(
                "{label} ({}) failed: {} {}",
                out.status,
                stderr.trim(),
                stdout.trim()
            ),
        });
    }
    if !stderr.trim().is_empty() {
        log::warn!("{label}: {}", stderr.trim());
    }
    Ok(stdout.trim().to_owned())
}

fn query(cmd: &mut Command, label: &str) -> Result<String, Error> {
    let text = run(cmd, label, ErrorCode::CompilationError).map_err(|e| match e {
        Error::Convert { message, .. } => Error::Load(message),
        other => other,
    })?;
    text.lines()
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::Load(format!("empty response from {label}")))
}

// Legacy callers match Load for a missing tool. Its Display prefix names
// Metal Shader Converter, which has no role in explicit offline builds.
fn native_error(error: Error) -> Error {
    match error {
        Error::Load(message) => Error::Metal(message),
        other => other,
    }
}

fn tool_id(path: &Path, name: &str) -> Result<String, Error> {
    let version = query(Command::new(path).arg("--version"), name)?;
    // The driver reports transient mount paths after the version. Only fingerprint
    // the version and the Mach-O build, so moving Xcode does not invalidate a key.
    let uuid = crate::ffi::macho_uuid(path).ok_or_else(|| {
        Error::Load(format!(
            "cannot read {name} Mach-O build UUID at {}",
            path.display()
        ))
    })?;
    Ok(format!("{version} ({:032x})", u128::from_be_bytes(uuid)))
}

/// A resolved compiler, linker and SDK. Reuse this value for the whole offline batch.
/// Paths are used for invocation only and are excluded from portable identities.
#[derive(Clone, Debug)]
pub struct MetalToolchain {
    sdk: PathBuf,
    metal: PathBuf,
    metallib: PathBuf,
    target: Option<MetalTarget>,
    msl: MslCompileOptions,
    flags: Vec<String>,
    identity: String,
}

fn compile_flags(target: Option<MetalTarget>, msl: MslCompileOptions) -> Vec<String> {
    let mut flags = vec![
        format!("-std={}", msl.std_version),
        "-O2".into(),
        "-Wno-unused-variable".into(),
    ];
    if let Some(t) = target {
        flags.extend([
            format!("-mtargetos={}", t.os("")),
            if msl.fast_math {
                "-ffast-math".into()
            } else {
                "-fno-fast-math".into()
            },
            if msl.fast_math {
                "-ffp-contract=fast".into()
            } else {
                "-ffp-contract=off".into()
            },
            "-Werror=date-time".into(),
        ]);
    }
    if msl.rtz_fp_conversion {
        flags.push("-fmetal-rtz-fp-conversion".into());
    }
    flags
}

impl MetalToolchain {
    /// Resolve the historical macOS language fallback, deployment target and
    /// compiler math defaults. Pass [`MslCompileOptions::from_env`] for the CLI.
    pub fn discover_legacy(options: MslCompileOptions) -> Result<Self, Error> {
        require_host()?;
        legacy_tools(options)
    }

    pub fn discover(target: MetalTarget) -> Result<Self, Error> {
        if target.msl.rtz_fp_conversion && target.msl.std_version != "metal4.1" {
            return Err(Error::InvalidInput("RTZ requires -std=metal4.1".into()));
        }
        require_host().map_err(native_error)?;
        static DISCOVERED: OnceLock<Mutex<Vec<(MetalTarget, MetalToolchain)>>> = OnceLock::new();
        let cache = DISCOVERED.get_or_init(|| Mutex::new(Vec::new()));
        if let Some((_, cached)) = cache.lock().unwrap().iter().find(|(t, _)| *t == target) {
            return Ok(cached.clone());
        }
        let resolved = Self::resolve(Some(target), target.msl).map_err(native_error)?;
        let mut g = cache.lock().unwrap();
        if !g.iter().any(|(t, _)| *t == target) {
            g.push((target, resolved.clone()));
        }
        Ok(resolved)
    }

    fn resolve(target: Option<MetalTarget>, msl: MslCompileOptions) -> Result<Self, Error> {
        require_host()?;
        let sdk = target.map_or(ApplePlatform::MacOS, |t| t.platform).sdk();
        let xcrun = |args: &[&str]| {
            query(
                Command::new("xcrun").args(["--sdk", sdk]).args(args),
                &format!("xcrun --sdk {sdk} {}", args.join(" ")),
            )
        };
        let flags = compile_flags(target, msl);
        let mut tools = Self {
            sdk: xcrun(&["--show-sdk-path"])?.into(),
            metal: xcrun(&["--find", "metal"])?.into(),
            metallib: xcrun(&["--find", "metallib"])?.into(),
            target,
            msl,
            flags,
            identity: String::new(),
        };
        // The driver accepts incompatible minimums and raises them silently.
        // -print-effective-triple reports the host on some toolchains. Inspect AIR.
        let mut probe = tools.command(&tools.metal);
        probe
            .args(&tools.flags)
            .args(["-x", "metal", "-S", "-emit-llvm", "/dev/null", "-o", "-"]);
        if target.is_none() {
            // Preserve the legacy wrapper's implicit deployment target, then pin it.
            if let Some(min) = std::env::var_os("MACOSX_DEPLOYMENT_TARGET") {
                probe.env("MACOSX_DEPLOYMENT_TARGET", min);
            }
        }
        let air = run(
            &mut probe,
            &format!("metal {sdk} target probe {:?}", tools.flags),
            ErrorCode::CompilationError,
        )?;
        let triple = air
            .lines()
            .find_map(|line| line.strip_prefix("target triple = \"")?.strip_suffix('"'))
            .ok_or_else(|| Error::Load("metal did not report an AIR target triple".into()))?;
        let os = triple
            .split_once("-apple-")
            .ok_or_else(|| Error::Load(format!("unexpected AIR target {triple}")))?
            .1;
        if let Some(t) = target {
            if os != t.os(".0") && os != t.os("") {
                return Err(Error::InvalidInput(format!(
                    "requested {} with {}, but metal targets {triple}. Choose a compatible minimum OS and MSL standard", t.os(""), msl.std_version
                )));
            }
        } else {
            tools.flags.push(format!("-mtargetos={os}"));
        }
        tools.identity = format!(
            "metal-offline/v1 sdk={sdk} {} ({}) target={triple} compiler={} linker={} flags={}",
            xcrun(&["--show-sdk-version"])?,
            xcrun(&["--show-sdk-build-version"])?,
            tool_id(&tools.metal, "metal")?,
            tool_id(&tools.metallib, "metallib")?,
            tools.flags.join(" ")
        );
        Ok(tools)
    }

    fn command(&self, tool: &Path) -> Command {
        let mut cmd = Command::new(tool);
        cmd.env("SDKROOT", &self.sdk);
        for name in [
            "MACOSX_DEPLOYMENT_TARGET",
            "IPHONEOS_DEPLOYMENT_TARGET",
            "CPATH",
            "C_INCLUDE_PATH",
            "CPLUS_INCLUDE_PATH",
            "CCC_OVERRIDE_OPTIONS",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }

    /// Effective Apple options and the matching Naga language version.
    pub fn msl_options(&self) -> MslCompileOptions {
        self.msl
    }

    /// Explicit deployment profile, absent for the legacy compiler wrapper.
    pub fn target(&self) -> Option<MetalTarget> {
        self.target
    }

    /// Path-independent SDK, target triple, compiler/linker versions and UUIDs, and flags.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Include this in a native producer key alongside the frontend, source and binding ABI.
    pub fn fingerprint(&self) -> u128 {
        crate::hash::hash128(self.identity.as_bytes())
    }

    /// Key for self-contained MSL using only SDK headers. Callers supplying other
    /// preprocessing inputs must include those inputs in their own artifact identity.
    pub fn key(&self, source: &str) -> u128 {
        KeyHasher::new("dxil-metal/msl/v1")
            .u128(self.fingerprint())
            .bytes(source.as_bytes())
            .finish()
    }

    /// Compile a shader translation unit to a portable library for the resolved SDK.
    /// The library must contain at least one exported function and a nonempty payload.
    pub fn compile(&self, source: &str) -> Result<Vec<u8>, Error> {
        self.compile_rounding(source, false)
    }

    /// Like [`Self::compile`], with `rtz_half` selecting MSL 4.1 round-toward-zero
    /// narrowing for this translation unit (SPIR-V `RoundingModeRTZ 16`).
    pub(crate) fn compile_rounding(&self, source: &str, rtz_half: bool) -> Result<Vec<u8>, Error> {
        if rtz_half && self.msl.std_version != "metal4.1" {
            return Err(Error::Unsupported(
                "round-toward-zero half conversion requires MSL 4.1 (an OS 27 or newer target)"
                    .into(),
            ));
        }
        let result = self.compile_resolved(source, rtz_half);
        if self.target.is_some() {
            result.map_err(native_error)
        } else {
            result
        }
    }

    fn compile_resolved(&self, source: &str, rtz_half: bool) -> Result<Vec<u8>, Error> {
        require_host()?;
        let dir = Scratch::new()?;
        fs::write(dir.0.join("shader.metal"), source)
            .map_err(|e| Error::Io(format!("write shader.metal: {e}")))?;
        // Stable relative filenames keep temporary paths out of the input and diagnostics.
        // If a fast-math / RTZ toolchain compiles a TU whose DXIL/DXBC forbade fast-math
        // or emits no active RTZ `f32 -> f16` pack, drop the unused TU-wide flag so
        // unrelated shaders keep IEEE math or native non-RTZ float conversions.
        // For DXBC TUs (`native_dxbc/math.metal`), check the emitted `#define` guards
        // rather than matching substrings inside inactive `#ifdef` branches.
        let (has_fast_pragma, has_rtz_pack) = msl_source_feature_requests(source);
        let need_fast = !self.msl.fast_math || has_fast_pragma;
        let rtz = rtz_half || (self.msl.rtz_fp_conversion && has_rtz_pack);
        let adjusted_flags;
        let flags: &[String] = if self.target.is_some()
            && (!need_fast || rtz != self.msl.rtz_fp_conversion)
        {
            adjusted_flags = compile_flags(
                self.target,
                MslCompileOptions {
                    fast_math: self.msl.fast_math && need_fast,
                    rtz_fp_conversion: rtz,
                    ..self.msl
                },
            );
            &adjusted_flags
        } else {
            &self.flags
        };
        run(
            self.command(&self.metal)
                .current_dir(&dir.0)
                .args(flags)
                .args(["-c", "shader.metal", "-o", "shader.air"]),
            &format!("metal {flags:?}"),
            ErrorCode::CompilationError,
        )?;
        run(
            self.command(&self.metallib).current_dir(&dir.0).args([
                "shader.air",
                "-o",
                "shader.metallib",
            ]),
            "metallib",
            ErrorCode::UnableToLinkModule,
        )?;
        let bytes = fs::read(dir.0.join("shader.metallib"))
            .map_err(|e| Error::Io(format!("read shader.metallib: {e}")))?;
        check_shader_link(&bytes, self.target)?;
        Ok(bytes)
    }
}

/// Returns `(requests_fast_math, requests_rtz_half_pack)` without falsely triggering
/// on the inactive `#ifdef PF_DXBC_COMPAT` / `#ifdef PF_DXBC_RTZ_HALF` guards inside
/// `native_dxbc/math.metal`.
fn msl_source_feature_requests(source: &str) -> (bool, bool) {
    const DXBC_MATH: &str = include_str!("../native_dxbc/math.metal");
    if let Some((before, after)) = source.split_once(DXBC_MATH) {
        let fast = before.contains("#define PF_DXBC_COMPAT 1");
        let rtz = after.contains("uint(as_type<ushort>(half(")
            || (fast
                && before.contains("#define PF_DXBC_RTZ_HALF 1")
                && after.contains("pf_pack_half("));
        (fast, rtz)
    } else {
        (
            source.contains("#pragma METAL fp math_mode(fast)\n#pragma clang fp contract(fast)\n"),
            source.contains("uint(as_type<ushort>(half("),
        )
    }
}

/// One-shot entry for native MSL, including Direct3D emitters. For batches and
/// pre-compile cache keys, reuse [`MetalToolchain::discover`].
pub fn compile_msl_to_metallib_for_target(
    source: &str,
    target: MetalTarget,
) -> Result<Vec<u8>, Error> {
    MetalToolchain::discover(target)?.compile(source)
}

pub(super) fn legacy_tools(requested: MslCompileOptions) -> Result<MetalToolchain, Error> {
    // Reuse an already resolved producer for strict same-process cache reads.
    // Never start a probe from cache-only mode or permanently remember a failed probe.
    static TOOLS: Mutex<Vec<(MslCompileOptions, MetalToolchain)>> = Mutex::new(Vec::new());
    let mut tools = TOOLS.lock().unwrap();
    if let Some((_, found)) = tools.iter().find(|(opts, _)| *opts == requested) {
        return Ok(found.clone());
    }
    require_host()?;
    let std_version = effective_metal_std(requested.std_version);
    let mut msl = requested;
    if std_version != requested.std_version {
        log::warn!(
            "legacy Metal compiler requested {requested:?}, using {std_version} without RTZ"
        );
        msl.std_version = std_version;
        if std_version == "metal3.1" {
            msl.naga_lang_version = (3, 1);
        }
    }
    if std_version != "metal4.1" {
        msl.rtz_fp_conversion = false;
    }
    let found = MetalToolchain::resolve(None, msl)?;
    tools.push((requested, found.clone()));
    Ok(found)
}

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Result<Self, Error> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        loop {
            let dir = std::env::temp_dir().join(format!(
                "port-msl-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match builder.create(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::Io(format!("create temporary MSL directory: {e}"))),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_ignored_air_even_with_a_consistent_header() {
        // Empty function table and no AIR section. Also try a nonempty
        // payload with no exports, and the expected deployment on both.
        for size in [92usize, 108] {
            let mut bytes = vec![0u8; size];
            bytes[..4].copy_from_slice(b"MTLB");
            for (at, value) in [
                (16, size),
                (24, 88),
                (40, 92),
                (56, 92),
                (72, 92),
                (80, size - 92),
            ] {
                bytes[at..at + 8].copy_from_slice(&(value as u64).to_le_bytes());
            }
            for target in [None, Some(MetalTarget::macos(26, 0))] {
                if let Some(t) = target {
                    bytes[11..16].copy_from_slice(&[0x81, 26, 0, 0, 0]);
                    t.check_deployment(&bytes).unwrap();
                }
                check_library_header(&bytes).unwrap();
                let err = check_shader_link(&bytes, target).unwrap_err();
                assert!(matches!(
                    err,
                    Error::Convert {
                        code: ErrorCode::UnableToVerifyModule,
                        ..
                    }
                ));
                if size > 92 {
                    assert!(err.to_string().contains("no exported functions"));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires Xcode Metal tools"]
    fn legacy_link_keeps_multiple_exports() {
        let tools = MetalToolchain::discover_legacy(MslCompileOptions::legacy_msl31()).unwrap();
        let lib = tools
            .compile(
                "kernel void first(device uint* p [[buffer(0)]]) { p[0] = 1u; }\n\
             kernel void second(device uint* p [[buffer(0)]]) { p[0] = 2u; }",
            )
            .unwrap();
        let names = crate::formats::metal_exports(&lib).unwrap();
        assert_eq!(
            names.keys().map(String::as_str).collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn language_follows_the_minimum_os_and_accepts_pinned_builds() {
        assert_eq!(MetalTarget::macos(26, 4).msl.std_version, "metal4.0");
        assert_eq!(MetalTarget::ios(27, 0).msl.std_version, "metal4.1");
        let target = MetalTarget::macos(27, 0);
        assert!(target.has_portable_profile() && target.with_msl40().has_portable_profile());
        let identity = |t: MetalTarget| {
            format!(
                "metal-offline/v1 sdk=macosx 27.0 (X) target=air64-apple-macosx27.0.0 compiler=m linker=l flags={}",
                compile_flags(Some(t), t.msl).join(" ")
            )
        };
        for built in [target, target.with_msl40()] {
            assert!(target.matches_offline_identity(&identity(built)));
            assert!(target.matches_compile_profile(&identity(built)));
        }
        let mut fast = target;
        fast.msl.fast_math = true;
        assert!(!fast.has_portable_profile());
        assert!(!target.matches_compile_profile(&identity(fast)));
    }

    #[test]
    fn explicit_options_and_cache_only_fail_without_spawning() {
        let mut target = MetalTarget::ios(26, 0);
        target.msl.rtz_fp_conversion = true;
        assert!(matches!(
            MetalToolchain::discover(target),
            Err(Error::InvalidInput(_))
        ));
        cache::run_cache_only(|| {
            assert!(!super::super::metal_toolchain_available());
            assert!(matches!(
                MetalToolchain::discover(MetalTarget::macos(26, 0)),
                Err(Error::Metal(_))
            ));
        });
    }

    #[test]
    #[ignore = "requires Xcode Metal tools and all three 26.0 or newer SDKs"]
    fn offline_apple_targets() {
        let source = "#include <metal_stdlib>\nkernel void fill(device uint* p [[buffer(0)]]) { p[0] = 42u; }";
        let mut keys = std::collections::BTreeSet::new();
        for (target, platform) in [
            (MetalTarget::macos(26, 0), 0x81),
            (MetalTarget::ios(26, 0), 0x82),
            (MetalTarget::ios_simulator(26, 0), 0x87),
        ] {
            let tools = MetalToolchain::discover(target).unwrap();
            eprintln!("{}", tools.identity());
            assert!(target.matches_offline_identity(tools.identity()));
            assert!(!MetalTarget {
                min_os: (26, 1),
                ..target
            }
            .matches_offline_identity(tools.identity()));
            assert!(keys.insert(tools.key(source)));
            assert_ne!(tools.key(source), tools.key("other"));
            assert_eq!(
                tools.key(source),
                MetalToolchain::discover(target).unwrap().key(source)
            );
            let lib = tools.compile(source).unwrap();
            // Inspect the linked library as well as the driver's AIR triple.
            assert_eq!(&lib[11..16], &[platform, 26, 0, 0, 0]);
            assert_eq!(
                lib,
                compile_msl_to_metallib_for_target(source, target).unwrap()
            );
            cache::run_cache_only(|| {
                assert!(matches!(tools.compile(source), Err(Error::Metal(_))))
            });
        }
        let err = MetalToolchain::discover(MetalTarget::macos(13, 0)).unwrap_err();
        assert!(err.to_string().contains("targets"), "{err}");
        let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
        let minor = MetalToolchain::discover(MetalTarget::macos(26, 1)).unwrap();
        assert_ne!(tools.key(source), minor.key(source));
        let lib = minor.compile(source).unwrap();
        assert_eq!(&lib[11..16], &[0x81, 26, 0, 1, 0]);
        assert!(MetalTarget::ios(26, 1).check_deployment(&lib).is_err());
        assert!(MetalTarget::macos(26, 0).check_deployment(&lib).is_err());
        let err = tools
            .compile("kernel void k(device ushort *p) { p[0] = __TIME__[0]; }")
            .unwrap_err();
        assert!(err.to_string().contains("date-time"), "{err}");
        let err = tools.compile("kernel void broken(").unwrap_err();
        assert!(matches!(
            err,
            Error::Convert {
                code: ErrorCode::CompilationError,
                ..
            }
        ));
        assert!(err.to_string().contains("shader.metal"));
    }

    #[test]
    fn dxbc_feature_scan_ignores_inactive_math_metal_guards() {
        let math = include_str!("../native_dxbc/math.metal");
        assert_eq!(msl_source_feature_requests(math), (false, false));
        let compat_no_rtz = format!("#define PF_DXBC_COMPAT 1\n{math}\nvoid f() {{}}");
        assert_eq!(msl_source_feature_requests(&compat_no_rtz), (true, false));
        let compat_rtz_unused =
            format!("#define PF_DXBC_COMPAT 1\n#define PF_DXBC_RTZ_HALF 1\n{math}\nvoid f() {{}}");
        assert_eq!(
            msl_source_feature_requests(&compat_rtz_unused),
            (true, false)
        );
        let compat_rtz_used = format!(
            "#define PF_DXBC_COMPAT 1\n#define PF_DXBC_RTZ_HALF 1\n{math}\nvoid f() {{ (void)pf_pack_half(1.0f); }}"
        );
        assert_eq!(msl_source_feature_requests(&compat_rtz_used), (true, true));
        let dxil_fast = "#pragma METAL fp math_mode(fast)\n#pragma clang fp contract(fast)\n";
        assert_eq!(msl_source_feature_requests(dxil_fast), (true, false));
    }
}
