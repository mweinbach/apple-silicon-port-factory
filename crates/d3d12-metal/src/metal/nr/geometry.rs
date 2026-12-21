//! Padded-field geometry, stage topologies (71-block full and 31-block small),
//! fused tensor byte layouts, and 4-phase shifted-window counters.
//!
//! Ported from `maanHimself/OpenDLSS-NR` (MIT License, `src/nr_graph.h` /
//! `src/nr_graph.cpp`, including the 31-block `Topology` from PR #12).

#[inline]
pub const fn align_up(value: u32, alignment: u32) -> u32 {
    (value + alignment - 1) / alignment * alignment
}

/// Every activation's backing row count is rounded up to a multiple of 64.
#[inline]
pub const fn align_rows(rows: u32) -> u32 {
    (rows + 63) & !63
}

/// Activation element storage format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    E4,
    F16,
    F32,
}

impl Format {
    #[inline]
    pub const fn bytes(self) -> usize {
        match self {
            Self::E4 => 1,
            Self::F16 => 2,
            Self::F32 => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
}

impl Level {
    #[inline]
    pub const fn rows(self) -> u32 {
        self.width * self.height
    }
}

/// Padded field and 6-level pyramid computed from a requested valid resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub valid_width: u32,
    pub valid_height: u32,
    pub full_width: u32,
    pub full_height: u32,
    pub levels: [Level; 6],
}

fn field_alignment(valid: u32) -> u32 {
    let mut reductions = 0u32;
    let mut size = valid;
    for level in 0..6 {
        let half = align_up(size.div_ceil(2), 4);
        if half < size {
            reductions += 1;
        }
        if level == 0 && half % 8 != 0 {
            reductions += 1;
        }
        size = half;
    }
    1u32 << reductions
}

impl Geometry {
    pub fn from_valid(valid_width: u32, valid_height: u32) -> Result<Self, String> {
        if valid_width == 0 || valid_height == 0 {
            return Err(format!("invalid zero dimension {valid_width}x{valid_height}"));
        }
        let align_w = field_alignment(valid_width);
        let align_h = field_alignment(valid_height);
        let mut full_width = align_up(valid_width, align_w).max(320);
        let full_height = align_up(valid_height, align_h).max(320);
        if full_width % (4 * align_w) == 0 && full_height % (4 * align_h) == 0 {
            full_width += align_w;
        }
        let mut levels = [Level { width: 0, height: 0 }; 6];
        let mut w = full_width;
        let mut h = full_height;
        for lv in &mut levels {
            w = align_up(w.div_ceil(2), 4);
            h = align_up(h.div_ceil(2), 4);
            *lv = Level { width: w, height: h };
        }
        if levels[0].width % 8 != 0 || levels[0].height % 8 != 0 {
            return Err(format!(
                "unsupported size {valid_width}x{valid_height}: level 0 ({}x{}) is not a whole \
                 number of 8-pixel windows; use at least 33 pixels on each axis",
                levels[0].width, levels[0].height
            ));
        }
        Ok(Self { valid_width, valid_height, full_width, full_height, levels })
    }

    #[inline]
    pub const fn full_rows(&self) -> u32 {
        self.full_width * self.full_height
    }

    #[inline]
    pub const fn vit_tokens(&self) -> u32 {
        self.levels[5].width * self.levels[5].height
    }

    #[inline]
    pub const fn padded_vit_tokens(&self) -> u32 {
        (self.vit_tokens() + 63) & !63
    }
}

/// Block index boundaries for the full (71-block) and small (31-block) networks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    pub block_count: u32,
    pub enc32_last: u32,
    pub enc_first: [u32; 3],
    pub enc_last: [u32; 3],
    pub enc512_first: u32,
    pub enc512_last: u32,
    pub vit_first: u32,
    pub vit_last: u32,
    pub dec512_transition: u32,
    pub dec512_first: u32,
    pub dec512_last: u32,
    pub dec_first: [u32; 4],
    pub dec_last: [u32; 4],
    pub post: u32,
}

impl Topology {
    pub fn for_block_count(blocks: u32) -> Result<Self, String> {
        match blocks {
            71 => Ok(Self {
                block_count: 71,
                enc32_last: 4,
                enc_first: [5, 9, 15],
                enc_last: [8, 14, 22],
                enc512_first: 23,
                enc512_last: 30,
                vit_first: 31,
                vit_last: 38,
                dec512_transition: 39,
                dec512_first: 40,
                dec512_last: 47,
                dec_first: [48, 56, 62, 66],
                dec_last: [55, 61, 65, 69],
                post: 70,
            }),
            31 => Ok(Self {
                block_count: 31,
                enc32_last: 2,
                enc_first: [3, 5, 7],
                enc_last: [4, 6, 8],
                enc512_first: 9,
                enc512_last: 10,
                vit_first: 11,
                vit_last: 18,
                dec512_transition: 19,
                dec512_first: 20,
                dec512_last: 21,
                dec_first: [22, 24, 26, 28],
                dec_last: [23, 25, 27, 29],
                post: 30,
            }),
            other => Err(format!(
                "unsupported NR model blockCount {other} (expected 71 or 31)"
            )),
        }
    }

    /// Comparable reference boundary names in graph order: `block-0..post-1`
    /// plus the five encoder transitions.
    pub fn reference_boundary_names(&self) -> Vec<String> {
        let transitions_after = [
            0,
            self.enc32_last,
            self.enc_last[0],
            self.enc_last[1],
            self.enc_last[2],
        ];
        let mut names = Vec::with_capacity(self.post as usize + transitions_after.len());
        for block in 0..self.post {
            names.push(format!("block-{block}"));
            if transitions_after.contains(&block) {
                names.push(format!("transition-{block}-{}", block + 1));
            }
        }
        names
    }
}

/// Byte offsets within a packed fused window-block tensor record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FusedLayout {
    pub hidden: u32,
    pub heads: u32,
    pub expand: u32,
    pub contract_weights: u32,
    pub input_adapter: u32,
    pub ffn_cos_skip: u32,
    pub qkv: u32,
    pub relative: u32,
    pub scale: u32,
    pub projection: u32,
    pub attn_cos_skip: u32,
    pub end_without_padding: u32,
    pub upsample_weight: u32,
    pub transition_scale: u32,
    pub input_scale: u32,
    pub adapter_scale: u32,
    pub post_weights: u32,
    pub expert_ffn: bool,
    pub expert_count: u32,
}

pub fn fused_layout(channels: u32) -> Result<FusedLayout, String> {
    if !matches!(channels, 32 | 64 | 128 | 256) {
        return Err(format!("no fused layout for {channels} channels"));
    }
    let hidden = 128u32;
    let heads = channels / 32;
    let expert_ffn = channels >= 64;
    let expert_count = if expert_ffn { channels / 32 } else { 0 };
    let expand_bytes = if expert_ffn { expert_count * channels * 128 } else { channels * hidden };
    let contract_weights = expand_bytes;
    let ffn_weight_bytes = if expert_ffn {
        expand_bytes + expert_count * 128 * 32 + expert_count * 32 * channels
    } else {
        expand_bytes + hidden * channels
    };
    let ffn_cos_skip = ffn_weight_bytes + 16;
    let qkv = ffn_cos_skip + channels * 2 + 16;
    let relative = qkv + channels * channels * 3;
    let scale = relative + heads * 8192;
    let projection = scale + align_up(heads * 4, 16);
    let attn_cos_skip = projection + channels * channels;
    let end_without_padding = attn_cos_skip + channels * 2;
    Ok(FusedLayout {
        hidden,
        heads,
        expand: 0,
        contract_weights,
        ffn_cos_skip,
        qkv,
        relative,
        scale,
        projection,
        attn_cos_skip,
        end_without_padding,
        expert_ffn,
        expert_count,
        ..Default::default()
    })
}

pub const fn pre_fused_layout() -> FusedLayout {
    FusedLayout {
        hidden: 128,
        heads: 1,
        expand: 0,
        contract_weights: 4096,
        input_adapter: 8208,
        ffn_cos_skip: 9232,
        qkv: 9312,
        relative: 12384,
        scale: 20576,
        projection: 20592,
        attn_cos_skip: 21616,
        end_without_padding: 21680,
        upsample_weight: 0,
        transition_scale: 0,
        input_scale: 0,
        adapter_scale: 0,
        post_weights: 0,
        expert_ffn: false,
        expert_count: 0,
    }
}

pub fn upsample_fused_layout(input_channels: u32, channels: u32) -> Result<FusedLayout, String> {
    if input_channels != channels * 2 || !matches!(channels, 32 | 64 | 128 | 256) {
        return Err(format!("invalid upsample layout {input_channels} -> {channels}"));
    }
    let hidden = 128u32;
    let heads = channels / 32;
    let narrow_padding = if channels == 32 { 16 } else { 0 };
    let expert_ffn = channels >= 64;
    let expert_count = if expert_ffn { channels / 32 } else { 0 };
    let expand_bytes = if expert_ffn { expert_count * channels * 128 } else { channels * hidden };
    let contract_weights = expand_bytes;
    let ffn_weight_bytes = if expert_ffn {
        expand_bytes + expert_count * 128 * 32 + expert_count * 32 * channels
    } else {
        expand_bytes + hidden * channels
    };
    let upsample_weight = ffn_weight_bytes;
    let ffn_cos_skip = upsample_weight + input_channels * channels + narrow_padding;
    let transition_scale = ffn_cos_skip + channels * 2 + narrow_padding;
    let qkv = transition_scale + channels * 2;
    let relative = qkv + channels * channels * 3;
    let scale = relative + heads * 8192;
    let projection = scale + align_up(heads * 4, 16);
    let attn_cos_skip = projection + channels * channels;
    let end_without_padding = attn_cos_skip + channels * 2;
    Ok(FusedLayout {
        hidden,
        heads,
        expand: 0,
        contract_weights,
        upsample_weight,
        ffn_cos_skip,
        transition_scale,
        qkv,
        relative,
        scale,
        projection,
        attn_cos_skip,
        end_without_padding,
        expert_ffn,
        expert_count,
        ..Default::default()
    })
}

pub const fn post_fused_layout() -> FusedLayout {
    FusedLayout {
        hidden: 128,
        heads: 1,
        expand: 0,
        contract_weights: 4096,
        input_adapter: 0,
        ffn_cos_skip: 8208,
        qkv: 8400,
        relative: 11472,
        scale: 19664,
        projection: 19680,
        attn_cos_skip: 20704,
        end_without_padding: 21808,
        upsample_weight: 0,
        transition_scale: 0,
        input_scale: 8272,
        adapter_scale: 8336,
        post_weights: 20784,
        expert_ffn: false,
        expert_count: 0,
    }
}

/// Four shifted-window origin offsets `(-shift_x, -shift_y)`.
#[inline]
pub const fn window_phase(index: u32) -> (u32, u32) {
    match index & 3 {
        0 => (0, 0),
        1 => (4, 4),
        2 => (4, 0),
        _ => (0, 4),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_matches_upstream_table() {
        let g512 = Geometry::from_valid(512, 512).unwrap();
        assert_eq!((g512.full_width, g512.full_height), (576, 512));
        assert_eq!(
            g512.levels,
            [
                Level { width: 288, height: 256 },
                Level { width: 144, height: 128 },
                Level { width: 72, height: 64 },
                Level { width: 36, height: 32 },
                Level { width: 20, height: 16 },
                Level { width: 12, height: 8 },
            ]
        );
        let g768 = Geometry::from_valid(768, 768).unwrap();
        assert_eq!((g768.full_width, g768.full_height), (832, 768));
        assert_eq!(g768.levels[5], Level { width: 16, height: 12 });

        let g644 = Geometry::from_valid(644, 768).unwrap();
        assert_eq!((g644.full_width, g644.full_height), (768, 768));
        assert_eq!(g644.levels[5], Level { width: 12, height: 12 });

        let g1080 = Geometry::from_valid(1920, 1080).unwrap();
        assert_eq!((g1080.full_width, g1080.full_height), (1920, 1152));
        assert_eq!(g1080.levels[0], Level { width: 960, height: 576 });
        assert_eq!(g1080.levels[5], Level { width: 32, height: 20 });

        let g4k = Geometry::from_valid(3840, 2160).unwrap();
        assert_eq!((g4k.full_width, g4k.full_height), (3840, 2176));
        assert_eq!(g4k.levels[0], Level { width: 1920, height: 1088 });
        assert_eq!(g4k.levels[5], Level { width: 60, height: 36 });

        for bad in (1..=16).chain(25..=32) {
            assert!(Geometry::from_valid(bad, 64).is_err(), "expected {bad} to fail");
        }
        assert!(Geometry::from_valid(33, 33).is_ok());
    }

    #[test]
    fn topologies_and_boundary_counts() {
        let t71 = Topology::for_block_count(71).unwrap();
        assert_eq!(t71.reference_boundary_names().len(), 75);
        let t31 = Topology::for_block_count(31).unwrap();
        assert_eq!(t31.reference_boundary_names().len(), 35);
        assert!(Topology::for_block_count(50).is_err());
    }
}
