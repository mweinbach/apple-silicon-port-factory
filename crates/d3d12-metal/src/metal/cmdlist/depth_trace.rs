//! Keep only values from live recording state. CPU descriptor handles
//! can be overwritten or freed immediately after OMSetRenderTargets.
use super::{CommandList, GfxState, TargetView};
use crate::metal::{passtiming, pipeline::GraphicsPipeline, recipe_trace};
use objc2_metal::{MTL4RenderPassDescriptor, MTLLoadAction, MTLStoreAction, MTLTexture};
use std::sync::OnceLock;

/// Enables attachment diagnostics, including the guest's descriptor history.
pub fn depth_trace_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("PORT_D3D12_DSV_TRACE").is_ok_and(|v| crate::metal::parse_bool_knob(&v))
    })
}

// The argument tuple can recur in unrelated draws. The active recipe
// and recorded bindings identify candidates for a subsequent queue trace.
pub(super) type IndexedDraw = (u32, u32, u32, i32, u32);

fn parse_indexed(value: &str) -> Option<IndexedDraw> {
    let mut args = value.split(',').map(str::trim);
    let draw = (
        args.next()?.parse().ok()?,
        args.next()?.parse().ok()?,
        args.next()?.parse().ok()?,
        args.next()?.parse().ok()?,
        args.next()?.parse().ok()?,
    );
    args.next().is_none().then_some(draw)
}

pub(super) fn indexed_filter() -> Option<&'static IndexedDraw> {
    if !depth_trace_enabled() {
        return None;
    }
    static FILTER: OnceLock<Option<IndexedDraw>> = OnceLock::new();
    let filter = FILTER.get_or_init(|| {
        let value = std::env::var("PORT_D3D12_TRACE_INDEXED").ok()?;
        if value.trim().is_empty() {
            return None;
        }
        let draw = parse_indexed(&value);
        if draw.is_none() {
            log::warn!(target: "d3d", "invalid PORT_D3D12_TRACE_INDEXED, expected five decimal DrawIndexedInstanced arguments. Indexed observations disabled");
        }
        draw
    });
    filter.as_ref()
}

impl GfxState {
    // Use the captured ICB pipeline when a deferred batch opens its pass.
    pub(super) fn depth_identity(&self, captured: Option<&GraphicsPipeline>) -> String {
        let (id, uid, first, pixel, rtvs) = if let Some(p) = captured.or(self.pso.as_deref()) {
            (
                p.active_contrib_id(),
                p.uid,
                p.vs.key,
                p.ps.as_ref().map(|s| s.key),
                &p.rtv_formats,
            )
        } else if let Some(p) = &self.mesh {
            (
                p.active_contrib_id(),
                p.uid,
                p.mesh.key,
                p.pixel.as_ref().map(|s| s.key),
                &p.rtv_formats,
            )
        } else {
            return "pso=none".into();
        };
        let identity = passtiming::lookup_contributor(id)
            .map(|key| recipe_trace::identity(&key))
            .unwrap_or_else(|| {
                format!(
                    "pso={uid} first_stage={first:032x} ps={} recipe=untracked",
                    recipe_trace::hex(pixel)
                )
            });
        format!(
            "{identity} rtv_formats={rtvs:?} depth={:?} captured_batch={}",
            self.depth_binding(captured),
            captured.is_some()
        )
    }
}

fn attachment(
    load: MTLLoadAction,
    store: MTLStoreAction,
    format: usize,
    mip: usize,
    slice: usize,
    clear: impl FnOnce() -> String,
) -> String {
    let read = match load {
        MTLLoadAction::DontCare => "DontCare",
        MTLLoadAction::Load => "Load",
        MTLLoadAction::Clear => "Clear",
        _ => "other",
    };
    let write = match store {
        MTLStoreAction::DontCare => "DontCare",
        MTLStoreAction::Store => "Store",
        _ => "other",
    };
    let mut text = format!("{read}/{write} format={format} mip={mip} slice={slice}");
    if load == MTLLoadAction::Clear {
        text.push_str(" clear=");
        text.push_str(&clear());
    }
    text
}

impl CommandList {
    #[cold]
    pub(super) fn note_indexed_draw(&self, args: IndexedDraw, ok: bool) {
        // A successful return may be a zero-size or deferred draw. The
        // last pass can belong to a different PSO, particularly on error.
        log::warn!(
            target: "d3d",
            "indexed depth observation args={args:?} returned_ok={ok} active=[{}] recording=[{}]",
            self.gfx.depth_identity(None),
            self.depth_diagnostic()
        );
    }

    // Record the actual descriptor only after creating an encoder. A rejected
    // draw has no new actions. The last encoder can belong to an earlier draw.
    pub(super) fn note_depth_pass(
        &mut self,
        rp: &MTL4RenderPassDescriptor,
        source: Option<TargetView>,
        transient: bool,
        layers: usize,
        color_slots: usize,
    ) {
        use std::fmt::Write;
        let depth = rp.depthAttachment();
        let stencil = rp.stencilAttachment();
        let d = depth.texture().map_or_else(
            || "none".into(),
            |tex| {
                attachment(
                    depth.loadAction(),
                    depth.storeAction(),
                    tex.pixelFormat().0,
                    depth.level(),
                    depth.slice(),
                    || depth.clearDepth().to_string(),
                )
            },
        );
        let s = stencil.texture().map_or_else(
            || "none".into(),
            |tex| {
                attachment(
                    stencil.loadAction(),
                    stencil.storeAction(),
                    tex.pixelFormat().0,
                    stencil.level(),
                    stencil.slice(),
                    || stencil.clearStencil().to_string(),
                )
            },
        );
        let mut text = format!(
            "source={source:?} transient={transient} layers={layers} depth=[{d}] stencil=[{s}]"
        );
        let colors = rp.colorAttachments();
        for i in 0..color_slots.min(8) {
            // SAFETY: Metal render passes have eight color attachment slots.
            let c = unsafe { colors.objectAtIndexedSubscript(i) };
            if let Some(tex) = c.texture() {
                let value = attachment(
                    c.loadAction(),
                    c.storeAction(),
                    tex.pixelFormat().0,
                    c.level(),
                    c.slice(),
                    || {
                        let v = c.clearColor();
                        format!("{:?}", [v.red, v.green, v.blue, v.alpha])
                    },
                );
                write!(text, " color{i}=[{value} plane={}]", c.depthPlane()).unwrap();
            }
        }
        self.last_depth_pass = Some(text);
    }

    /// Annotate the current binding with owned host diagnostics. Formatting
    /// is lazy, so barriers issued after the bind can be included at the draw.
    pub fn set_depth_origin(&mut self, origin: Box<dyn Fn() -> String + Send>) {
        self.depth_origin = Some(origin);
    }

    /// Snapshot values for error reporting. No borrowed descriptor or resource
    /// is consulted after the recording call, even when Execute rejects Close.
    pub fn depth_diagnostic(&self) -> String {
        let view = self.gfx.dsv;
        let same = |resource| view.is_some_and(|v| v.resource != 0 && v.resource == resource);
        let pending: Vec<_> = self
            .clears
            .pending_clears
            .iter()
            .filter(|p| same(p.view.resource))
            .collect();
        let discarded = self.clears.discards.iter().copied().any(same);
        let pass = self.last_depth_pass.as_deref().unwrap_or("none");
        let origin = self.depth_origin.as_ref().map(|f| f()).unwrap_or_default();
        let tickets = self.first_uses.recipes.tickets();
        format!("frame={} recorded_tickets={tickets:?} {origin} current_depth_binding={:?} bound_dsv={view:?} rtvs={:?} pending_clears={pending:?} discarded={discarded} last_draw_pass=[{pass}] pass_open={}",
            passtiming::current_submit_frame(), self.gfx.depth_binding(None), self.gfx.rtvs, self.gfx.draw_pass)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_indexed;

    #[test]
    fn indexed_draw_filter_uses_all_five_typed_arguments() {
        assert_eq!(
            parse_indexed(" 4294967295, 1, 0, -2147483648, 3 "),
            Some((u32::MAX, 1, 0, i32::MIN, 3))
        );
        assert_eq!(parse_indexed("0,0,0,0,0"), Some((0, 0, 0, 0, 0)));
        for invalid in [
            "",
            "1,2,3,4",
            "1,2,3,4,5,",
            "1,2,3,4,5,6",
            "1,2,,4,5",
            "1,2,-3,4,5",
            "1,2,3,2147483648,5",
            "1,2,3,-2147483649,5",
            "1,2,3,4,4294967296",
            "1,2,3,0x13,5",
        ] {
            assert_eq!(parse_indexed(invalid), None, "{invalid}");
        }
    }
}
