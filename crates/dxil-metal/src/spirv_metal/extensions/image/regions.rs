//! Host side of the whole-cell fragment draw contract. A region is specified
//! in logical framebuffer pixels after Vulkan rate combination and clamping.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{invalid, unsupported, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FragmentBuiltin {
    ShadingRateKHR,
    FragSizeEXT,
}

/// Parse the value of the `fragment_regions_v1` requirement with [Self::parse].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentContract {
    pub builtin: FragmentBuiltin,
    /// Extra Metal fragment buffer slot, outside the source descriptor layout.
    pub buffer: u8,
}

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    builtin: FragmentBuiltin,
    buffer: u8,
    uint4: [String; 4],
    raster: String,
    resolve: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FragmentRegion {
    pub origin: [u32; 2],
    pub size: [u32; 2],
    /// Effective logical pixels per fragment, never the raw attachment value.
    pub fragment: [u32; 2],
}

impl FragmentRegion {
    /// Decode a final KHR rate after the caller resolves device and pipeline state.
    pub fn shading_rate(origin: [u32; 2], size: [u32; 2], bits: u32) -> Result<Self, Error> {
        let (x, y) = (bits >> 2, bits & 3);
        if x > 2 || y > 2 {
            return Err(invalid("invalid final ShadingRateKHR mask"));
        }
        Ok(Self {
            origin,
            size,
            fragment: [1 << x, 1 << y],
        })
    }

    /// One explicit EXT density policy for a fetched RG8_UNORM texel, after
    /// addressing and component mapping. Use no neighboring filter. Clamp
    /// each reciprocal down to 1, 2 or 4, without rounding across thresholds.
    /// Supply final sizes directly to replay a different device's choices.
    pub fn density_rg8(origin: [u32; 2], size: [u32; 2], rg: [u8; 2]) -> Result<Self, Error> {
        if rg.contains(&0) {
            return Err(unsupported("zero density has no defined fragment area"));
        }
        let fragment = rg.map(|d| match 255 / d {
            1 => 1,
            2 | 3 => 2,
            _ => 4,
        });
        Ok(Self {
            origin,
            size,
            fragment,
        })
    }
}

/// Draw into a separate single-sample target of `physical_size`, with no
/// Metal rasterization rate map. Use the same viewport depth range as the
/// logical draw. Upload `uniform` as four native u32 words at `buffer`.
#[derive(Clone, Copy, Debug)]
pub struct FragmentDraw {
    pub physical_size: [u32; 2],
    /// Metal viewport origin X, origin Y, width, height.
    pub viewport: [f64; 4],
    pub buffer: u8,
    pub uniform: [u32; 4],
}

impl FragmentContract {
    fn requirement(self) -> Requirement {
        Requirement {
            builtin: self.builtin,
            buffer: self.buffer,
            uint4: ["origin_x", "origin_y", "fragment_width", "fragment_height"].map(String::from),
            raster: "single-sample-color-whole-cells-final-sizes".into(),
            resolve: "replicate-scaled-region".into(),
        }
    }

    pub(super) fn encode(self) -> Result<String, Error> {
        serde_json::to_string(&self.requirement()).map_err(invalid)
    }

    pub fn parse(value: &str) -> Result<Self, Error> {
        let r: Requirement = serde_json::from_str(value).map_err(invalid)?;
        let c = Self {
            builtin: r.builtin,
            buffer: r.buffer,
        };
        if c.buffer >= 31 || c.requirement() != r {
            return Err(invalid("unsupported fragment region requirements"));
        }
        Ok(c)
    }

    /// Execute a validated partition and replicate the returned color samples
    /// into a tightly packed logical framebuffer. T can group multiple targets.
    /// The caller must establish whole-cell primitive coverage, final fragment
    /// sizes, and the restricted pipeline state documented in SPIRV_IMAGES.md.
    /// No draws run on partition failure. Discard the output on a draw failure.
    pub fn render<T: Copy>(
        &self,
        screen: [u32; 2],
        regions: &[FragmentRegion],
        output: &mut [T],
        mut draw: impl FnMut(FragmentDraw) -> Result<Vec<T>, Error>,
    ) -> Result<(), Error> {
        let [width, height] = screen.map(|n| n as usize);
        if self.buffer >= 31
            || width == 0
            || height == 0
            || width.checked_mul(height) != Some(output.len())
        {
            return Err(invalid(
                "invalid fragment buffer slot or framebuffer extent",
            ));
        }
        // Check disjointness by sweeping X. At a shared edge, remove
        // ending intervals before inserting new ones. Disjoint rectangles
        // inside the framebuffer cover it iff their areas sum to its size.
        let mut edges = Vec::new();
        let mut remaining = output.len();
        for region in regions {
            for (axis, &limit) in screen.iter().enumerate() {
                let (start, size, step) = (
                    region.origin[axis],
                    region.size[axis],
                    region.fragment[axis],
                );
                let end = start
                    .checked_add(size)
                    .ok_or_else(|| invalid("region overflow"))?;
                // Preserve derivative quad parity. Neighboring draws can have
                // different rates, but a quad cannot straddle their boundary.
                if !matches!(step, 1 | 2 | 4)
                    || size == 0
                    || end > limit
                    || start % (2 * step) != 0
                    || size % step != 0
                    || (end != limit && end % (2 * step) != 0)
                {
                    return Err(invalid("expected whole, aligned fragment regions"));
                }
            }
            let [x, y] = region.origin;
            let [w, h] = region.size;
            edges.push((x, true, y, y + h));
            edges.push((x + w, false, y, y + h));
            remaining = remaining
                .checked_sub(w as usize * h as usize)
                .ok_or_else(|| invalid("excess fragment region coverage"))?;
        }
        if remaining != 0 {
            return Err(invalid("incomplete fragment region coverage"));
        }
        edges.sort_unstable();
        let mut active = BTreeMap::new();
        for (_, start, y, end) in edges {
            if !start {
                active.remove(&y);
            } else {
                if active
                    .range(..end)
                    .next_back()
                    .is_some_and(|(_, &bottom)| bottom > y)
                {
                    return Err(invalid("overlapping fragment regions"));
                }
                active.insert(y, end);
            }
        }
        for region in regions {
            let [x, y] = region.origin;
            let [w, h] = region.fragment;
            let [columns, rows] = [region.size[0] / w, region.size[1] / h];
            let pixels = draw(FragmentDraw {
                physical_size: [columns, rows],
                viewport: [
                    -f64::from(x) / f64::from(w),
                    -f64::from(y) / f64::from(h),
                    f64::from(screen[0]) / f64::from(w),
                    f64::from(screen[1]) / f64::from(h),
                ],
                buffer: self.buffer,
                uniform: [x, y, w, h],
            })?;
            if pixels.len() != columns as usize * rows as usize {
                return Err(invalid("incorrect physical fragment count"));
            }
            for row in 0..region.size[1] {
                let dst = (y + row) as usize * width + x as usize;
                let src = (row / h) as usize * columns as usize;
                for (chunk, &pixel) in output[dst..dst + region.size[0] as usize]
                    .chunks_exact_mut(w as usize)
                    .zip(&pixels[src..src + columns as usize])
                {
                    chunk.fill(pixel);
                }
            }
        }
        Ok(())
    }
}
