//! D3D10 has weak pipeline bindings. The final guest Release must detach the
//! object from both devices. The private D3D11 context owns its usual strong
//! references, so a pending GPU submission can still finish.

use super::*;
use std::ptr::{null, null_mut};
use t11::{dsv_dim as ds, rtv_dim as rt, srv_dim as sr};

// Only validated local vtables enter the state. Their AddRef is atomic and
// cannot call guest code. Hold the state lock across lookup and AddRef.
pub(super) unsafe fn write_bound(out: *mut *mut c_void, p: *mut c_void) {
    if !out.is_null() {
        com_call_add_ref(p);
        std::ptr::write_unaligned(out, p);
    }
}

// Every reference to a bindable wrapper (including the swap-chain's own
// reference) comes through this function on release. Serialize final release
// with the getters, then drop outside the lock. A view owns its resource, and
// private-data destructors can re-enter guest code.
unsafe fn release<T>(this: *mut ComObj<T>, device: PDevice) -> u32 {
    let dev = ComObj::inner(device);
    let mut st = dev.state.lock().unwrap_or_else(|e| e.into_inner());
    if ComObj::ref_count(this) > 1 {
        return ComObj::release(this);
    }
    st.unbind(dev.renderer.ctx, this.cast());
    drop(st);
    ComObj::release(this)
}

pub(super) unsafe extern "win64" fn release_resource(this: PRes) -> u32 {
    if this.is_null() {
        return 0;
    }
    release(this, ComObj::inner(this).device)
}
pub(super) unsafe extern "win64" fn release_view(this: PView) -> u32 {
    if this.is_null() {
        return 0;
    }
    release(this, ComObj::inner(this).device)
}
pub(super) unsafe extern "win64" fn release_child(this: PChild) -> u32 {
    if this.is_null() {
        return 0;
    }
    release(this, ComObj::inner(this).device)
}
pub(super) unsafe extern "win64" fn release_async(this: PAsync) -> u32 {
    if this.is_null() {
        return 0;
    }
    release(this, ComObj::inner(this).device)
}

impl DevicePipelineState {
    unsafe fn unbind(&mut self, ctx: ctx11::PCtx, p: *mut c_void) {
        for (slots, set) in [
            (&mut self.vs_cbs, ctx11::vs_set_constant_buffers as SetRange),
            (&mut self.gs_cbs, ctx11::gs_set_constant_buffers),
            (&mut self.ps_cbs, ctx11::ps_set_constant_buffers),
        ] {
            clear_matching(ctx, slots, set, |v| v == p);
        }
        for (slots, set) in [
            (&mut self.vs_samplers, ctx11::vs_set_samplers as SetRange),
            (&mut self.gs_samplers, ctx11::gs_set_samplers),
            (&mut self.ps_samplers, ctx11::ps_set_samplers),
        ] {
            clear_matching(ctx, slots, set, |v| v == p);
        }
        self.clear_srvs(ctx, |v| v == p);
        for (slot, set) in [
            (&mut self.vs, ctx11::vs_set_shader as SetShader),
            (&mut self.gs, ctx11::gs_set_shader),
            (&mut self.ps, ctx11::ps_set_shader),
        ] {
            if *slot == p {
                *slot = null_mut();
                set(ctx, null_mut(), null(), 0);
            }
        }
        self.unbind_input_buffer(ctx, p);
        if self.ia_il == p {
            self.ia_il = null_mut();
            self.layout_checked = false;
            ctx11::ia_set_input_layout(ctx, null_mut());
        }
        if self.rs_state == p {
            self.rs_state = null_mut();
            ctx11::rs_set_state(ctx, null_mut());
        }
        if self.om_blend_state == p {
            self.om_blend_state = null_mut();
            ctx11::om_set_blend_state(ctx, null_mut(), &self.om_blend_factor, self.om_sample_mask);
        }
        if self.om_dss == p {
            self.om_dss = null_mut();
            ctx11::om_set_depth_stencil_state(ctx, null_mut(), self.om_stencil_ref);
        }
        if self.om_dsv == p || self.om_rtvs.contains(&p) {
            for slot in self
                .om_rtvs
                .iter_mut()
                .chain(std::iter::once(&mut self.om_dsv))
            {
                if *slot == p {
                    *slot = null_mut();
                }
            }
            self.bind_outputs(ctx);
        }
        if let Some(i) = self.so_targets.iter().position(|&slot| slot == p) {
            self.detach_output_buffer(ctx, i);
        }
        if self.predicate == p {
            self.predicate = null_mut();
        }
    }

    unsafe fn unbind_input_buffer(&mut self, ctx: ctx11::PCtx, p: *mut c_void) {
        for (i, slot) in self.ia_vbs.iter_mut().enumerate() {
            if *slot == p {
                *slot = null_mut();
                self.ia_vb_offsets[i] = 0;
                self.ia_vb_strides[i] = 0;
                ctx11::ia_set_vertex_buffers(ctx, i as u32, 1, slot, &0, &0);
            }
        }
        if self.ia_ib == p {
            self.ia_ib = null_mut();
            self.ia_ib_offset = 0;
            self.ia_ib_format = 0;
            ctx11::ia_set_index_buffer(ctx, null_mut(), 0, 0);
        }
    }

    unsafe fn clear_srvs(&mut self, ctx: ctx11::PCtx, matches: impl Fn(*mut c_void) -> bool) {
        for (slots, set) in [
            (
                &mut self.vs_srvs,
                ctx11::vs_set_shader_resources as SetRange,
            ),
            (&mut self.gs_srvs, ctx11::gs_set_shader_resources),
            (&mut self.ps_srvs, ctx11::ps_set_shader_resources),
        ] {
            clear_matching(ctx, slots, set, &matches);
        }
    }

    pub(super) unsafe fn conflicts(&self, srv: *mut c_void) -> bool {
        !srv.is_null()
            && (self.so_targets.contains(&view_resource(srv))
                || overlaps(srv, &self.om_rtvs, self.om_dsv))
    }

    pub(super) unsafe fn set_output_buffers(
        &mut self,
        ctx: ctx11::PCtx,
        mut targets: [*mut c_void; D3D10_SO_BUFFER_SLOT_COUNT],
        mut offsets: [u32; D3D10_SO_BUFFER_SLOT_COUNT],
    ) {
        for (i, target) in targets.iter_mut().enumerate() {
            if target.is_null() {
                continue;
            }
            if self
                .om_rtvs
                .iter()
                .any(|&v| !v.is_null() && view_resource(v) == *target)
            {
                *target = null_mut();
                offsets[i] = 0;
                continue;
            }
            self.unbind_input_buffer(ctx, *target);
        }
        self.clear_srvs(ctx, |srv| targets.contains(&view_resource(srv)));
        self.so_targets = targets;
        self.so_offsets = offsets;
        self.bind_output_buffers(ctx, &offsets);
    }

    unsafe fn detach_output_buffer(&mut self, ctx: ctx11::PCtx, i: usize) {
        self.so_targets[i] = null_mut();
        self.so_offsets[i] = 0;
        // Retain the current write cursors of the other bound buffers.
        self.bind_output_buffers(ctx, &[u32::MAX; D3D10_SO_BUFFER_SLOT_COUNT]);
    }

    unsafe fn bind_output_buffers(
        &self,
        ctx: ctx11::PCtx,
        offsets: &[u32; D3D10_SO_BUFFER_SLOT_COUNT],
    ) {
        let native = self.so_targets.map(|p| {
            if p.is_null() {
                p
            } else {
                ComObj::<D3d10Resource>::inner(p.cast()).native.as_ptr()
            }
        });
        ctx11::so_set_targets(ctx, native.len() as u32, native.as_ptr(), offsets.as_ptr());
    }

    pub(super) unsafe fn bind_outputs(&mut self, ctx: ctx11::PCtx) {
        // Output bindings win, whichever setter the guest calls first.
        let (rtvs, dsv) = (self.om_rtvs, self.om_dsv);
        self.clear_srvs(ctx, |srv| overlaps(srv, &rtvs, dsv));
        for rtv in rtvs.into_iter().filter(|v| !v.is_null()) {
            let resource = view_resource(rtv);
            if let Some(i) = self.so_targets.iter().position(|&p| p == resource) {
                self.detach_output_buffer(ctx, i);
            }
        }
        let native = |p: *mut c_void| {
            if p.is_null() {
                p
            } else {
                ComObj::<D3d10View>::inner(p.cast()).native.as_ptr()
            }
        };
        let views = rtvs.map(native);
        ctx11::om_set_render_targets(ctx, views.len() as u32, views.as_ptr(), native(dsv));
    }
}

unsafe fn view_resource(view: *mut c_void) -> *mut c_void {
    ComObj::<D3d10View>::inner(view.cast()).resource
}

type SetRange = unsafe extern "win64" fn(ctx11::PCtx, u32, u32, *const *mut c_void);
type SetShader = unsafe extern "win64" fn(ctx11::PCtx, *mut c_void, *const *mut c_void, u32);

unsafe fn clear_matching(
    ctx: ctx11::PCtx,
    slots: &mut [*mut c_void],
    set: SetRange,
    matches: impl Fn(*mut c_void) -> bool,
) {
    for (i, slot) in slots.iter_mut().enumerate() {
        if !slot.is_null() && matches(*slot) {
            *slot = null_mut();
            set(ctx, i as u32, 1, slot);
        }
    }
}

// D3D10 has no read-only DSV. An SRV may still read disjoint mips or
// array slices. A buffer, or all depth slices in one 3D mip, is one subresource.
unsafe fn overlaps(srv: *mut c_void, rtvs: &[*mut c_void], dsv: *mut c_void) -> bool {
    if srv.is_null() {
        return false;
    }
    let input = ComObj::<D3d10View>::inner(srv.cast());
    rtvs.iter().chain(std::iter::once(&dsv)).any(|&p| {
        if p.is_null() {
            return false;
        }
        let output = ComObj::<D3d10View>::inner(p.cast());
        if input.resource != output.resource {
            return false;
        }
        let (im, ia) = ranges(&input.kind);
        let (om, oa) = ranges(&output.kind);
        im.start < om.end && om.start < im.end && ia.start < oa.end && oa.start < ia.end
    })
}

fn ranges(kind: &ViewKind) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
    let range = |first: u32, count| first..first.saturating_add(count);
    match kind {
        ViewKind::Srv(d) => {
            let [a, b, c, n] = d.union_words;
            match d.view_dimension {
                sr::TEXTURE1DARRAY | sr::TEXTURE2DARRAY => (range(a, b), range(c, n)),
                sr::TEXTURE2DMSARRAY => (0..1, range(a, b)),
                sr::TEXTURECUBE => (range(a, b), 0..6),
                sr::TEXTURECUBEARRAY => (range(a, b), range(c, n.saturating_mul(6))),
                sr::BUFFER | sr::TEXTURE2DMS => (0..1, 0..1),
                _ => (range(a, b), 0..1),
            }
        }
        ViewKind::Rtv(d) => {
            let [a, b, c] = d.union_words;
            match d.view_dimension {
                rt::TEXTURE1DARRAY | rt::TEXTURE2DARRAY => (range(a, 1), range(b, c)),
                rt::TEXTURE2DMSARRAY => (0..1, range(a, b)),
                rt::BUFFER | rt::TEXTURE2DMS => (0..1, 0..1),
                _ => (range(a, 1), 0..1),
            }
        }
        ViewKind::Dsv(d) => {
            let [a, b, c] = d.union_words;
            match d.view_dimension {
                ds::TEXTURE1DARRAY | ds::TEXTURE2DARRAY => (range(a, 1), range(b, c)),
                ds::TEXTURE2DMSARRAY => (0..1, range(a, b)),
                ds::TEXTURE2DMS => (0..1, 0..1),
                _ => (range(a, 1), 0..1),
            }
        }
    }
}
