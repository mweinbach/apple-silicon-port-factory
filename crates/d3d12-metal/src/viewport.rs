//! Shared aspect-preserving present viewport and Retina backing-size math.
//!
//! Single source of truth shared between `d3d12-metal` (Metal 4 swapchain
//! presentation and drawable sizing) and `win32-rt` (window client rect,
//! swapchain sizing, and pointer/touch coordinate mapping).

/// Aspect-preserving centered present viewport inside a destination surface
/// (window client area / `CAMetalLayer` drawable).
///
/// All coordinates are in top-left-origin pixel space:
/// - Destination surface: `[0, dst_width) x [0, dst_height)`
/// - Source (swapchain) image: `[0, src_width) x [0, src_height)`
/// - Active rendered rectangle inside destination:
///   `[origin_x, origin_x + width) x [origin_y, origin_y + height)`
///
/// The image is never stretched: when source and destination aspect ratios
/// differ, uniform scaling leaves symmetric black pillarbox or letterbox bars.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresentViewport {
    pub src_width: u32,
    pub src_height: u32,
    pub dst_width: u32,
    pub dst_height: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

impl PresentViewport {
    /// Compute the centered, aspect-preserving viewport fitting `(src_w, src_h)`
    /// inside `(dst_w, dst_h)` without stretching.
    pub fn aspect_fit(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Self {
        if dst_w == 0 || dst_h == 0 {
            return Self {
                src_width: src_w,
                src_height: src_h,
                dst_width: dst_w,
                dst_height: dst_h,
                origin_x: 0.0,
                origin_y: 0.0,
                width: 0.0,
                height: 0.0,
                scale: 1.0,
            };
        }
        let sw = if src_w == 0 { dst_w } else { src_w };
        let sh = if src_h == 0 { dst_h } else { src_h };
        if sw == dst_w && sh == dst_h {
            return Self {
                src_width: sw,
                src_height: sh,
                dst_width: dst_w,
                dst_height: dst_h,
                origin_x: 0.0,
                origin_y: 0.0,
                width: dst_w as f64,
                height: dst_h as f64,
                scale: 1.0,
            };
        }
        let fw = dst_w as f64;
        let fh = dst_h as f64;
        let fsw = sw as f64;
        let fsh = sh as f64;
        let scale = (fw / fsw).min(fh / fsh);
        let width = fsw * scale;
        let height = fsh * scale;
        let origin_x = (fw - width) * 0.5;
        let origin_y = (fh - height) * 0.5;
        Self {
            src_width: sw,
            src_height: sh,
            dst_width: dst_w,
            dst_height: dst_h,
            origin_x,
            origin_y,
            width,
            height,
            scale,
        }
    }

    /// True when source and destination dimensions match 1:1 with zero scaling.
    #[inline]
    pub fn is_identity(&self) -> bool {
        self.src_width == self.dst_width && self.src_height == self.dst_height
    }

    /// True when pillarbox or letterbox margins are present.
    #[inline]
    pub fn is_boxed(&self) -> bool {
        self.origin_x.abs() > 0.5 || self.origin_y.abs() > 0.5
    }

    /// True when destination pixel `(x, y)` falls inside the active rendered image
    /// (outside any pillarbox/letterbox margins).
    #[inline]
    pub fn contains_dst_point(&self, x: f64, y: f64) -> bool {
        x >= self.origin_x
            && x < self.origin_x + self.width
            && y >= self.origin_y
            && y < self.origin_y + self.height
    }

    /// Map a destination pixel point `(x, y)` into unclamped source (swapchain)
    /// pixel space.
    #[inline]
    pub fn dst_to_src_unclamped(&self, x: f64, y: f64) -> (f64, f64) {
        if self.is_identity() || !self.scale.is_finite() || self.scale <= 0.0 {
            return (x, y);
        }
        ((x - self.origin_x) / self.scale, (y - self.origin_y) / self.scale)
    }

    /// Map a destination pixel point `(x, y)` into source (swapchain) pixel space,
    /// clamping coordinates that land in letterbox/pillarbox margins to the image
    /// boundary `[0, src_width - 1] x [0, src_height - 1]`.
    #[inline]
    pub fn dst_to_src(&self, x: f64, y: f64) -> (f64, f64) {
        if self.is_identity() || !self.scale.is_finite() || self.scale <= 0.0 {
            return (x, y);
        }
        let max_x = self.src_width.saturating_sub(1) as f64;
        let max_y = self.src_height.saturating_sub(1) as f64;
        let (sx, sy) = self.dst_to_src_unclamped(x, y);
        (sx.clamp(0.0, max_x), sy.clamp(0.0, max_y))
    }

    /// Map a source (swapchain) pixel point `(x, y)` into destination surface pixel space.
    #[inline]
    pub fn src_to_dst(&self, x: f64, y: f64) -> (f64, f64) {
        if self.is_identity() {
            return (x, y);
        }
        (self.origin_x + x * self.scale, self.origin_y + y * self.scale)
    }

    /// Active rendered rectangle `(left, top, right, bottom)` in destination pixels.
    #[inline]
    pub fn dst_rect_i32(&self) -> (i32, i32, i32, i32) {
        let dw = self.dst_width as i32;
        let dh = self.dst_height as i32;
        let left = (self.origin_x.round().max(0.0) as i32).min(dw);
        let top = (self.origin_y.round().max(0.0) as i32).min(dh);
        let right = ((self.origin_x + self.width).round().max(0.0) as i32)
            .min(dw)
            .max(left);
        let bottom = ((self.origin_y + self.height).round().max(0.0) as i32)
            .min(dh)
            .max(top);
        (left, top, right, bottom)
    }

    /// Conservative scissor rectangle `(x, y, width, height)` covering the active
    /// rendered region, clamped strictly to `[0, dst_width] x [0, dst_height]`.
    #[inline]
    pub fn dst_scissor_u32(&self) -> (u32, u32, u32, u32) {
        let x0 = (self.origin_x.floor().max(0.0) as u32).min(self.dst_width);
        let y0 = (self.origin_y.floor().max(0.0) as u32).min(self.dst_height);
        let x1 = ((self.origin_x + self.width).ceil().max(0.0) as u32).min(self.dst_width);
        let y1 = ((self.origin_y + self.height).ceil().max(0.0) as u32).min(self.dst_height);
        (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
    }
}

/// Compute a `CAMetalLayer` backing `drawableSize` in pixels from its Cocoa/UIKit
/// bounds in points and `contentsScale`, falling back to `(fallback_w, fallback_h)`
/// for offscreen/unattached layers whose bounds are zero.
#[inline]
pub fn backing_drawable_size(
    bounds_w_pt: f64,
    bounds_h_pt: f64,
    contents_scale: f64,
    fallback_w: u32,
    fallback_h: u32,
) -> (u32, u32) {
    if bounds_w_pt.is_finite()
        && bounds_h_pt.is_finite()
        && bounds_w_pt > 0.0
        && bounds_h_pt > 0.0
    {
        let s = if contents_scale.is_finite() && contents_scale > 0.0 {
            contents_scale
        } else {
            1.0
        };
        let dw = (bounds_w_pt * s).round().max(1.0) as u32;
        let dh = (bounds_h_pt * s).round().max(1.0) as u32;
        (dw, dh)
    } else {
        (fallback_w.max(1), fallback_h.max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_viewport_is_exact() {
        let vp = PresentViewport::aspect_fit(3440, 1440, 3440, 1440);
        assert!(vp.is_identity());
        assert!(!vp.is_boxed());
        assert_eq!((vp.origin_x, vp.origin_y, vp.width, vp.height, vp.scale), (0.0, 0.0, 3440.0, 1440.0, 1.0));
        assert_eq!(vp.dst_rect_i32(), (0, 0, 3440, 1440));
        assert_eq!(vp.dst_scissor_u32(), (0, 0, 3440, 1440));
        assert_eq!(vp.dst_to_src(123.5, 456.25), (123.5, 456.25));
        assert_eq!(vp.src_to_dst(123.5, 456.25), (123.5, 456.25));
    }

    #[test]
    fn pillarbox_16_9_in_ultrawide_preserves_aspect_and_maps_coordinates() {
        // 1920x1080 (16:9) inside 3440x1440 (~21:9) -> 2560x1440 centered at x=440.
        let vp = PresentViewport::aspect_fit(1920, 1080, 3440, 1440);
        assert!(!vp.is_identity());
        assert!(vp.is_boxed());
        assert!((vp.width - 2560.0).abs() < 1e-6);
        assert!((vp.height - 1440.0).abs() < 1e-6);
        assert!((vp.origin_x - 440.0).abs() < 1e-6);
        assert!((vp.origin_y - 0.0).abs() < 1e-6);
        assert!((vp.width / vp.height - 16.0 / 9.0).abs() < 1e-9);
        assert_eq!(vp.dst_rect_i32(), (440, 0, 3000, 1440));
        assert_eq!(vp.dst_scissor_u32(), (440, 0, 2560, 1440));

        // Center maps cleanly both directions.
        let (cx, cy) = vp.dst_to_src(1720.0, 720.0);
        assert!((cx - 960.0).abs() < 1e-6);
        assert!((cy - 540.0).abs() < 1e-6);
        let (dx, dy) = vp.src_to_dst(960.0, 540.0);
        assert!((dx - 1720.0).abs() < 1e-6);
        assert!((dy - 720.0).abs() < 1e-6);

        // Points inside left/right black bars are outside contains_dst_point and clamp cleanly.
        assert!(!vp.contains_dst_point(100.0, 720.0));
        assert!(!vp.contains_dst_point(3300.0, 720.0));
        assert!(vp.contains_dst_point(1720.0, 720.0));
        assert_eq!(vp.dst_to_src(100.0, 720.0).0, 0.0);
        assert_eq!(vp.dst_to_src(3300.0, 720.0).0, 1919.0);
    }

    #[test]
    fn letterbox_ultrawide_in_16_9_preserves_aspect() {
        // 2560x1080 (21:9) inside 1920x1080 (16:9) -> 1920x810 centered at y=135.
        let vp = PresentViewport::aspect_fit(2560, 1080, 1920, 1080);
        assert!(vp.is_boxed());
        assert!((vp.width - 1920.0).abs() < 1e-6);
        assert!((vp.height - 810.0).abs() < 1e-6);
        assert!((vp.origin_x - 0.0).abs() < 1e-6);
        assert!((vp.origin_y - 135.0).abs() < 1e-6);
        assert_eq!(vp.dst_rect_i32(), (0, 135, 1920, 945));
    }

    #[test]
    fn backing_drawable_size_tracks_retina_and_handles_offscreen_fallback() {
        assert_eq!(backing_drawable_size(2560.0, 1080.0, 2.0, 1920, 1080), (5120, 2160));
        assert_eq!(backing_drawable_size(3440.0, 1440.0, 1.0, 1920, 1080), (3440, 1440));
        assert_eq!(backing_drawable_size(1512.0, 982.0, 2.0, 1280, 720), (3024, 1964));
        assert_eq!(backing_drawable_size(0.0, 0.0, 2.0, 1280, 720), (1280, 720));
    }
}
