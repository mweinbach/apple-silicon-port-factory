//! UAV properties are independent requirements. In particular the NVAPI
//! extension protocol overloads ordinary DXIL counter operations.
use super::super::{
    emit::table, invalid, ir::*, unsupported, Binding, ResourceAccess, ResourceKind as Kind, Result,
};
use crate::{runtime, DescriptorRangeType as Class};
use std::fmt::Write;

mod ordering;
pub(in super::super) use ordering::source_ordering;
pub use ordering::UavOrdering;

pub(in super::super) fn check(
    class: Class,
    kind: Kind,
    coherent: bool,
    counter: bool,
) -> Result<()> {
    if (coherent || counter) && class != Class::Uav {
        return Err(invalid("UAV properties on a non-UAV"));
    }
    if counter {
        let Kind::Structured { stride } = kind else {
            return Err(invalid("a UAV counter requires a structured buffer"));
        };
        // The driver interprets accesses through the registered NVAPI slot
        // as commands. The request carries no such registration, and DXIL
        // can strip every type and resource name. Decline ambiguous ordinary
        // buffers of the same size too. See UAV.md.
        if stride == 256 {
            return Err(unsupported(
                "256-byte counter UAV may encode NVAPI shader extensions (unknown extension slot)",
            ));
        }
        if !(4..=2048).contains(&stride) || stride % 4 != 0 {
            return Err(invalid("invalid counter structure stride"));
        }
    }
    if coherent
        && (counter
            || !matches!(
                kind,
                Kind::Raw
                    | Kind::Structured { .. }
                    | Kind::Texture2d { .. }
                    | Kind::Texture2dArray { .. }
            ))
    {
        return Err(unsupported("device coherence for this UAV kind"));
    }
    Ok(())
}

impl ResourceAccess {
    pub(crate) fn check_uav_requirements(&self) -> Result<()> {
        check(self.class, self.kind, self.globally_coherent, self.counter)?;
        if self.counter && !matches!(self.binding, Binding::Table { .. } | Binding::Heap { .. }) {
            return Err(invalid("a UAV counter needs a descriptor slot"));
        }
        if self.globally_coherent
            && !matches!(
                self.binding,
                Binding::Root { .. } | Binding::Table { .. } | Binding::Heap { .. }
            )
        {
            return Err(invalid("device-coherent UAV needs a writable binding"));
        }
        if self.globally_coherent && self.kind.texture_component().is_some() {
            if matches!(self.binding, Binding::Root { .. }) {
                return Err(invalid(
                    "device-coherent texture requires a descriptor slot",
                ));
            }
            // The atomic path uses R32 operations even for ordinary loads
            // and stores on this binding. Check cached contracts too.
            if self.atomic
                && (!matches!(self.kind.texture_component(), Some(4 | 5))
                    || !self.read
                    || !self.write
                    || self.sampled)
            {
                return Err(invalid(
                    "device-coherent texture atomic needs a read/write integer UAV",
                ));
            }
        }
        Ok(())
    }
}

// Keep the address-space qualifier on the ABI field, local, parameter
// and atomic cast. Merely changing a fence scope leaves the default
// threadgroup coherence of the device pointer unchanged.
pub(in super::super) const COHERENT: &str = r#"
struct PFCoherentAddress { coherent(device) device uint* data; };
struct PFCoherentBuffer { coherent(device) device uint* data; ulong view; ulong meta; };
static_assert(sizeof(PFCoherentBuffer) == 24, "coherent buffer ABI");
inline uint pf_coherent_load(coherent(device) device uint* p, ulong size, ulong offset) {
    if (p == nullptr || offset + 4ul > size) return 0u;
    return atomic_load_explicit(reinterpret_cast<coherent(device) device atomic_uint*>(p) + (offset >> 2), memory_order_relaxed);
}
inline void pf_coherent_store(coherent(device) device uint* p, ulong size, ulong offset, uint bits) {
    if (p != nullptr && offset + 4ul <= size)
        atomic_store_explicit(reinterpret_cast<coherent(device) device atomic_uint*>(p) + (offset >> 2), bits, memory_order_relaxed);
}
"#;

pub(in super::super) fn increment(ir: &Shader, i: &Inst) -> Result<bool> {
    match ir.uint(i.args[1])? {
        1 => Ok(true),
        255 => Ok(false), // i8 -1
        _ => Err(invalid(
            "bufferUpdateCounter delta must be constant i8 +1 or -1",
        )),
    }
}

pub(in super::super) const COUNTER: &str = r#"
struct PFCounter {
    device uint* data;
    texture_buffer<uint, access::read_write, memory_coherence_device> counter;
    ulong meta;
};
static_assert(sizeof(PFCounter) == 24, "counter ABI");
"#;

pub(in super::super) fn update(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    r: &ResourceAccess,
    dest: Option<Id>,
) -> Result<()> {
    let slot = table(r, "PFCounter")?;
    // Increment/append returns the old ticket. Decrement/consume returns
    // the new one, including unsigned wrap. A missing counter is a binding
    // failure before submission. Never turn it into a fabricated ticket.
    let (op, adjust) = if increment(ir, i)? {
        ("add", "")
    } else {
        ("sub", " - 1u")
    };
    writeln!(s, "  {{ // {} bufferUpdateCounter", i.loc).unwrap();
    writeln!(s, "    constant PFCounter& slot = {slot};").unwrap();
    writeln!(
        s,
        "    uint index = uint(slot.meta >> {}) & {}u;",
        runtime::TEX_VIEW_OFFSET,
        runtime::TEX_VIEW_MASK
    )
    .unwrap();
    let update = format!("slot.counter.atomic_fetch_{op}(index, uint4(1u, 0u, 0u, 0u))");
    if let Some(id) = dest {
        writeln!(s, "    v{id} = {update}.x{adjust};").unwrap();
    } else {
        writeln!(s, "    {update};").unwrap();
    }
    s.push_str("  }\n");
    Ok(())
}

/// Creation facts for an atomic R32Uint buffer texture. This value owns
/// nothing. Retire it with the view and pin its backing through completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterView {
    id: u64,
    base: u64,
    words: u64,
}

#[cfg(feature = "metal")]
impl CounterView {
    /// Capture facts while creating the counter view. Pass the actual
    /// descriptor usage. The live texture may omit ShaderAtomic in usage().
    pub fn from_metal(
        view: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLTexture>,
        creation_usage: objc2_metal::MTLTextureUsage,
    ) -> Result<Self> {
        use objc2_metal::*;
        let rw = MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite;
        let swizzle = view.swizzle();
        if !creation_usage.contains(rw | MTLTextureUsage::ShaderAtomic)
            || !view.usage().contains(rw)
            || !view.device().supportsFamily(MTLGPUFamily::Apple6)
            || view.textureType() != MTLTextureType::TypeTextureBuffer
            || view.pixelFormat() != MTLPixelFormat::R32Uint
            || swizzle.red != MTLTextureSwizzle::Red
            || swizzle.green != MTLTextureSwizzle::Green
            || swizzle.blue != MTLTextureSwizzle::Blue
            || swizzle.alpha != MTLTextureSwizzle::Alpha
        {
            return Err(unsupported(
                "counter needs an atomic read/write R32Uint buffer texture",
            ));
        }
        let b = view
            .buffer()
            .ok_or_else(|| unsupported("missing counter backing buffer"))?;
        let offset = view.bufferOffset();
        let words = view.width() as u64;
        if offset % 4 != 0
            || offset > b.length()
            || words == 0
            || words > ((b.length() - offset) / 4) as u64
        {
            return Err(unsupported("counter texture outside backing buffer"));
        }
        let base = b
            .gpuAddress()
            .checked_add(offset as u64)
            .ok_or_else(|| invalid("counter address overflow"))?;
        // The shared descriptor ABI stores the opaque 64-bit resource ID.
        let id = unsafe { std::mem::transmute::<MTLResourceID, u64>(view.gpuResourceID()) };
        Ok(Self { id, base, words })
    }
}

impl ResourceAccess {
    /// Validate the final slot against the live counter view and return the
    /// GPU address of its word. Also verify the original data view, stride,
    /// both allocation lifetimes and absence of counter aliases at dispatch.
    pub fn check_counter_descriptor(
        &self,
        slot: &runtime::DescriptorTableEntry,
        view: CounterView,
    ) -> Result<u64> {
        self.check_uav_requirements()?;
        let Kind::Structured { stride } = self.kind else {
            return Err(invalid("expected structured counter UAV"));
        };
        let bytes = slot.metadata & runtime::BUF_SIZE_MASK;
        let index = (slot.metadata >> runtime::TEX_VIEW_OFFSET) & runtime::TEX_VIEW_MASK;
        if !self.counter
            || slot.metadata != runtime::buffer_metadata(bytes, index as u32, false)
            || bytes == 0
            || !bytes.is_multiple_of(u64::from(stride))
            || slot.gpu_va == 0
            || slot.gpu_va % 4 != 0
            || slot.gpu_va.checked_add(bytes).is_none()
            || view.id == 0
            || slot.texture_view_id != view.id
            || index >= view.words
            || view.base == 0
            || view.base % 4 != 0
        {
            return Err(unsupported(
                "missing or incompatible structured UAV counter descriptor",
            ));
        }
        view.base
            .checked_add(index * 4)
            .ok_or_else(|| invalid("counter address overflow"))
    }
}
