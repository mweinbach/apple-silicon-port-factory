//! Which implementation generated the shader, independent of where compilation runs.
//! The native policies have exact namespaces. A cache-only player can identify the
//! policy without probing a compiler or guessing from reflection JSON.
use crate::Error;
use std::str::FromStr;

/// Persisted in shader entries and worker replies. Never reuse a tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ShaderProducer {
    /// Historical cache entries did not record a producer.
    Unrecorded = 0,
    Msc = 1,
    NativeDxil = 2,
    NativeDxbc = 3,
    Naga = 4,
    Msl = 5,
    Metallib = 6,
    NativeSm13 = 7,
}

impl ShaderProducer {
    pub(crate) fn decode(tag: u8) -> Result<Self, Error> {
        Ok(match tag {
            0 => Self::Unrecorded,
            1 => Self::Msc,
            2 => Self::NativeDxil,
            3 => Self::NativeDxbc,
            4 => Self::Naga,
            5 => Self::Msl,
            6 => Self::Metallib,
            7 => Self::NativeSm13,
            _ => return Err(Error::Io(format!("unknown shader producer {tag}"))),
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unrecorded => "unrecorded",
            Self::Msc => "msc",
            Self::NativeDxil => "native-dxil",
            Self::NativeDxbc => "native-dxbc",
            Self::Naga => "naga",
            Self::Msl => "msl",
            Self::Metallib => "metallib",
            Self::NativeSm13 => "native-sm1-3",
        }
    }

    pub fn is_native(self) -> bool {
        matches!(self, Self::NativeDxil | Self::NativeDxbc | Self::NativeSm13)
    }
}

/// Direct3D translation policy. `BackendKind` independently selects in-process,
/// helper or cache-only execution. Strict native mode must never fall back to MSC.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CompilerPolicy {
    /// Explicit Apple reference path, including legacy MSC caches.
    Msc,
    /// Built-in translation only. Unsupported shaders fail without loading MSC.
    #[default]
    Native,
    /// Explicitly allow MSC fallback for unsupported native requests.
    PreferNative,
}

impl FromStr for CompilerPolicy {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        match s.trim() {
            "msc" => Ok(Self::Msc),
            "native" => Ok(Self::Native),
            "prefer-native" => Ok(Self::PreferNative),
            other => Err(Error::InvalidInput(format!(
                "unknown PORT_SHADER_COMPILER {other:?}, expected msc, native or prefer-native"
            ))),
        }
    }
}

impl CompilerPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Msc => "msc",
            Self::Native => "native",
            Self::PreferNative => "prefer-native",
        }
    }

    pub fn from_env() -> Result<Self, Error> {
        match std::env::var("PORT_SHADER_COMPILER") {
            Ok(s) => s.parse(),
            Err(std::env::VarError::NotPresent) => Ok(Self::default()),
            Err(_) => Err(Error::InvalidInput(
                "PORT_SHADER_COMPILER must be UTF-8".into(),
            )),
        }
    }

    /// Recognizes only complete, versioned Port Factory namespaces. MSC and
    /// historical user-supplied cache names are handled separately.
    pub fn from_namespace(ns: &str) -> Option<Self> {
        let (policy, digest) = if let Some(d) = ns.strip_prefix("pf2-native-") {
            (Self::Native, d)
        } else {
            (Self::PreferNative, ns.strip_prefix("pf2-mixed-")?)
        };
        (digest.len() == 32
            && digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
        .then_some(policy)
    }

    /// Only valid for original Direct3D stage requests. Offline MSL, SPIR-V
    /// and WGSL have separate input formats and cannot satisfy those requests.
    pub fn accepts(self, producer: ShaderProducer) -> bool {
        match self {
            Self::Msc => matches!(producer, ShaderProducer::Msc | ShaderProducer::Unrecorded),
            Self::Native => producer.is_native(),
            Self::PreferNative => producer.is_native() || producer == ShaderProducer::Msc,
        }
    }
}

/// Direct calls from guest reflection, generated helpers and legacy shims
/// must respect a required-native process, even outside ShaderPipeline.
pub(crate) fn require_reference_allowed(library: &str) -> Result<(), Error> {
    if crate::cache::build_disabled() {
        return Err(Error::Load(format!(
            "{library} is disabled during cache-only execution"
        )));
    }
    if CompilerPolicy::from_env()? == CompilerPolicy::Native {
        return Err(Error::Unsupported(format!(
            "{library} is disabled by PORT_SHADER_COMPILER=native"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_environment_policy() {
        assert_eq!(CompilerPolicy::default(), CompilerPolicy::Native);
        // Isolate process-wide environment changes from other shader tests.
        if let Ok(expected) = std::env::var("PORT_TEST_POLICY_CHILD") {
            assert_eq!(CompilerPolicy::from_env().unwrap().as_str(), expected);
            return;
        }
        for policy in [None, Some("msc"), Some("prefer-native"), Some("native")] {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args(["--exact", "producer::tests::default_and_environment_policy"])
                .env_remove("PORT_SHADER_COMPILER")
                .env("PORT_TEST_POLICY_CHILD", policy.unwrap_or("native"));
            if let Some(value) = policy {
                cmd.env("PORT_SHADER_COMPILER", value);
            }
            assert!(cmd.status().unwrap().success());
        }
    }

    #[test]
    fn policies_are_explicit_and_namespaces_are_exact() {
        for policy in [
            CompilerPolicy::Msc,
            CompilerPolicy::Native,
            CompilerPolicy::PreferNative,
        ] {
            assert_eq!(policy.as_str().parse(), Ok(policy));
        }
        assert!("auto".parse::<CompilerPolicy>().is_err());
        let name = format!("pf2-native-{:032x}", 42);
        assert_eq!(
            CompilerPolicy::from_namespace(&name),
            Some(CompilerPolicy::Native)
        );
        assert_eq!(
            CompilerPolicy::from_namespace(&name.replace("native", "mixed")),
            Some(CompilerPolicy::PreferNative)
        );
        for bad in [
            "pf2-native-",
            "ir4.0.1-test",
            "pf2-mixed-xyz",
            &format!("{name}0"),
            &name.to_uppercase(),
        ] {
            assert_eq!(CompilerPolicy::from_namespace(bad), None);
        }
        assert!(CompilerPolicy::Msc.accepts(ShaderProducer::Unrecorded));
        assert!(CompilerPolicy::Native.accepts(ShaderProducer::NativeDxbc));
        assert!(!CompilerPolicy::Native.accepts(ShaderProducer::Msc));
        assert!(CompilerPolicy::PreferNative.accepts(ShaderProducer::Msc));
        assert!(!CompilerPolicy::PreferNative.accepts(ShaderProducer::Unrecorded));
        assert!(!CompilerPolicy::PreferNative.accepts(ShaderProducer::Naga));
        assert!(ShaderProducer::decode(255).is_err());
    }
}
