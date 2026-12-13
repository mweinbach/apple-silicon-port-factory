//! EMF records describe their own page and world coordinate systems.
//! The outer DC remains in MM_TEXT during enumeration. Its WinNT world
//! transform combines the record state, frame and caller's initial map.
use super::*;

#[derive(Clone)]
pub(super) struct Mapping {
    state: gdi::DcState,
    initial: XFORM,
    metrics: (i32, i32, i32, i32),
}

impl Mapping {
    pub(super) fn new(hdc: usize, header: Record<'_>, target: Option<GdiRect>) -> Checked<Self> {
        let mut map = Self {
            state: gdi::DcState::default(),
            initial: XFORM::identity(),
            metrics: (1, 1, 1, 1),
        };
        let Some(dest) = target else { return Ok(map) };
        {
            let objects = gdi::objs().lock().unwrap();
            let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
                return Err(err::ERROR_INVALID_HANDLE);
            };
            map.metrics = dc.device_metrics();
            map.initial = dc.world_to_vport;
        }
        let l = header.i(24)? as f64;
        let t = header.i(28)? as f64;
        let w = header.i(32)? as f64 - l;
        let h = header.i(36)? as f64 - t;
        if w != 0. && h != 0. {
            let ratio_x = (dest.right as f64 - dest.left as f64) / w;
            let ratio_y = (dest.bottom as f64 - dest.top as f64) / h;
            let (px, py, mx, my) = (header.i(72)?, header.i(76)?, header.i(80)?, header.i(84)?);
            if px <= 0 || py <= 0 || mx <= 0 || my <= 0 {
                return Err(BAD);
            }
            let rect = XFORM {
                eM11: (100. * ratio_x * mx as f64 / px as f64) as f32,
                eM22: (100. * ratio_y * my as f64 / py as f64) as f32,
                eDx: (dest.left as f64 - ratio_x * l) as f32,
                eDy: (dest.top as f64 - ratio_y * t) as f32,
                ..XFORM::identity()
            };
            map.initial = XFORM::combine(&rect, &map.initial).ok_or(BAD)?;
        }
        Ok(map)
    }

    pub(super) unsafe fn setup(&self, hdc: usize) -> Checked<()> {
        if gdi::GetObjectType(hdc) == 4 {
            return if self.initial.is_identity() {
                Ok(())
            } else {
                Err(UNSUPPORTED)
            };
        }
        if gdi::SetGraphicsMode(hdc, gdi::GM_ADVANCED) == 0
            || gdi::SetLayout(hdc, 0) == u32::MAX
            || gdi::SetMapMode(hdc, gdi::MM_TEXT) == 0
            || gdi::SetWindowOrgEx(hdc, 0, 0, null_mut()) == FALSE
            || gdi::SetViewportOrgEx(hdc, 0, 0, null_mut()) == FALSE
            || gdi::SetWorldTransform(hdc, &self.initial) == FALSE
            || gdi::SetTextColor(hdc, 0) == gdi::CLR_INVALID
            || gdi::SetBkColor(hdc, 0xffffff) == gdi::CLR_INVALID
            || gdi::SetTextAlign(hdc, 0) == u32::MAX
            || gdi::SetROP2(hdc, 13) == 0
            || gdi::SetArcDirection(hdc, 1) == 0
            || gdi::SetPolyFillMode(hdc, 1) == 0
            || gdi::SetStretchBltMode(hdc, 1) == 0
        {
            return Err(0);
        }
        Ok(())
    }

    fn update(&mut self, kind: u32, r: Record<'_>) -> Checked<XFORM> {
        let dc = &mut self.state;
        let a = r.i(8)?;
        match kind {
            17 => {
                if (dc.map_mode != a || !matches!(a, 7 | 8))
                    && !gdi::apply_map_mode(dc, a, self.metrics)
                {
                    return Err(BAD);
                }
            }
            10 => dc.wnd_org = (a, r.i(12)?),
            12 => dc.vport_org = (a, r.i(12)?),
            9 | 11 | 31 | 32 => {
                let b = r.i(12)?;
                let mut extent = (a, b);
                if kind == 31 || kind == 32 {
                    let (c, d) = (r.i(16)?, r.i(20)?);
                    if a == 0 || b == 0 || c == 0 || d == 0 {
                        return Err(BAD);
                    }
                    let (ex, ey) = if kind == 31 { dc.vport_ext } else { dc.wnd_ext };
                    let change = |v: i32, n: i32, den: i32| -> Checked<i32> {
                        let value =
                            i32::try_from(v as i64 * n as i64 / den as i64).map_err(|_| BAD)?;
                        Ok(if value == 0 { 1 } else { value })
                    };
                    extent = (change(ex, a, b)?, change(ey, c, d)?);
                }
                if matches!(dc.map_mode, 7 | 8) {
                    if extent.0 == 0 || extent.1 == 0 {
                        return Err(BAD);
                    }
                    if kind == 9 || kind == 32 {
                        dc.wnd_ext = extent;
                    } else {
                        dc.vport_ext = extent;
                    }
                    if dc.map_mode == 7 {
                        let (w, h, mw, mh) = self.metrics;
                        dc.fix_isotropic(w, h, mw, mh);
                    }
                }
            }

            35 => dc.world_xform = r.matrix(8)?,
            36 => {
                let x = r.matrix(8)?;
                dc.world_xform = match r.u(32)? {
                    gdi::MWT_IDENTITY => XFORM::identity(),
                    gdi::MWT_LEFTMULTIPLY => XFORM::combine(&x, &dc.world_xform).ok_or(BAD)?,
                    gdi::MWT_RIGHTMULTIPLY => XFORM::combine(&dc.world_xform, &x).ok_or(BAD)?,
                    gdi::MWT_SET => x,
                    _ => return Err(BAD),
                }
            }
            _ => return Err(BAD),
        }
        let page = XFORM::combine(&dc.world_xform, &dc.page_to_device()).ok_or(BAD)?;
        XFORM::combine(&page, &self.initial).ok_or(BAD)
    }
}

pub(super) unsafe fn apply(table: Table, kind: u32, r: Record<'_>) -> Checked<()> {
    let dc = table.hdc;
    if let Some(mut mapping) = table.frame(|f| f.mapping.clone()) {
        let x = mapping.update(kind, r)?;
        if gdi::SetWorldTransform(dc, &x) == FALSE {
            return Err(0);
        }
        table.frame(|f| f.mapping = mapping);
        return Ok(());
    }
    // Independently replayed records have no implicit enumeration frame.
    let x = r.i(8)?;
    let ok = match kind {
        9 => gdi::SetWindowExtEx(dc, x, r.i(12)?, null_mut()),
        10 => gdi::SetWindowOrgEx(dc, x, r.i(12)?, null_mut()),
        11 => gdi::SetViewportExtEx(dc, x, r.i(12)?, null_mut()),
        12 => gdi::SetViewportOrgEx(dc, x, r.i(12)?, null_mut()),
        17 => gdi::SetMapMode(dc, x),
        31 => gdi::ScaleViewportExtEx(dc, x, r.i(12)?, r.i(16)?, r.i(20)?, null_mut()),
        32 => gdi::ScaleWindowExtEx(dc, x, r.i(12)?, r.i(16)?, r.i(20)?, null_mut()),
        35 => gdi::SetWorldTransform(dc, &r.matrix(8)?),
        36 => gdi::ModifyWorldTransform(dc, &r.matrix(8)?, r.u(32)?),
        _ => return Err(BAD),
    };
    if ok == 0 {
        Err(0)
    } else {
        Ok(())
    }
}
