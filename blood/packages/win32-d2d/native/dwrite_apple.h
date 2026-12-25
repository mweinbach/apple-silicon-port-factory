/*
 * Clean-room MIT/Apache-2.0 C11 ABI for `win32_d2d` DirectWrite CoreText,
 * CoreGraphics, and CoreFoundation backing (`native/dwrite_apple.c`).
 *
 * All functions are stateless across calls: no CoreFoundation handle is held
 * past return, so callers can destroy `D2dState` without an FFI effect and
 * without leaking OS objects. No callback ever re-enters the Blood runtime.
 */

#ifndef ASPF_DWRITE_APPLE_H
#define ASPF_DWRITE_APPLE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ASPF_DW_ABI_VERSION 1u

/* Status codes returned by `aspf_dw_*` entry points. */
#define ASPF_DW_OK 0
#define ASPF_DW_ERR_UNSUPPORTED (-1)
#define ASPF_DW_ERR_INVALID (-2)
#define ASPF_DW_ERR_NOT_FOUND (-3)
#define ASPF_DW_ERR_BUFFER_TOO_SMALL (-4)
#define ASPF_DW_ERR_NOMEM (-5)
#define ASPF_DW_ERR_BAD_FORMAT (-6)
#define ASPF_DW_ERR_INTERNAL (-7)

/* Font face types matching `DWRITE_FONT_FACE_TYPE`. */
#define ASPF_DW_FACE_TYPE_CFF 0u
#define ASPF_DW_FACE_TYPE_TRUETYPE 1u
#define ASPF_DW_FACE_TYPE_TRUETYPE_COLLECTION 2u
#define ASPF_DW_FACE_TYPE_UNKNOWN 7u

/* Font file types matching `DWRITE_FONT_FILE_TYPE`. */
#define ASPF_DW_FILE_TYPE_UNKNOWN 0u
#define ASPF_DW_FILE_TYPE_CFF 1u
#define ASPF_DW_FILE_TYPE_TRUETYPE 2u
#define ASPF_DW_FILE_TYPE_TRUETYPE_COLLECTION 3u

/* Outline command opcodes emitted by `aspf_dw_get_glyph_run_outline`. */
#define ASPF_DW_OUTLINE_BEGIN_FIGURE 0u
#define ASPF_DW_OUTLINE_LINE_TO 1u
#define ASPF_DW_OUTLINE_CUBIC_TO 2u
#define ASPF_DW_OUTLINE_END_CLOSED 3u
#define ASPF_DW_OUTLINE_END_OPEN 4u

/* Alpha texture formats matching `DWRITE_TEXTURE_TYPE`. */
#define ASPF_DW_TEXTURE_ALIASED_1X1 0u
#define ASPF_DW_TEXTURE_CLEARTYPE_3X1 1u

/* Word wrapping modes matching `DWRITE_WORD_WRAPPING`. */
#define ASPF_DW_WRAP_WRAP 0u
#define ASPF_DW_WRAP_NO_WRAP 1u
#define ASPF_DW_WRAP_EMERGENCY_BREAK 2u
#define ASPF_DW_WRAP_WHOLE_WORD 3u
#define ASPF_DW_WRAP_CHARACTER 4u

/* Font spec flags. */
#define ASPF_DW_SPEC_SYSTEM_UI (1u << 0)
#define ASPF_DW_SPEC_FROM_DATA (1u << 1)
#define ASPF_DW_SPEC_FIXED_PITCH (1u << 2)
#define ASPF_DW_SPEC_EXACT_FAMILY (1u << 3)

/* Layout flags for `aspf_dw_layout_text`. */
#define ASPF_DW_LAYOUT_RTL (1u << 0)

/* Per-glyph shaping flags. */
#define ASPF_DW_GLYPH_CLUSTER_START (1u << 0)
#define ASPF_DW_GLYPH_DIACRITIC (1u << 1)
#define ASPF_DW_GLYPH_ZERO_WIDTH (1u << 2)

/* Fixed-size font descriptor passed by value/pointer (zero internal pointers, 112 B, no pad). */
typedef struct AspfDwFontSpec {
    uint32_t weight;       /* 100..999 (400 = normal, 700 = bold) */
    uint32_t stretch;      /* 1..9 (5 = normal) */
    uint32_t style;        /* 0 = normal, 1 = oblique, 2 = italic */
    uint32_t face_index;   /* TTC face index (0 for single-face) */
    uint32_t simulations;  /* DWRITE_FONT_SIMULATIONS */
    uint32_t flags;        /* ASPF_DW_SPEC_* */
    uint32_t family_len;   /* UTF-8 byte length inside `family` (<= 84) */
    uint8_t family[84];
} AspfDwFontSpec;

/* Enumerated face entry within one family (88 B, align 4, no pad). */
typedef struct AspfDwFaceDesc {
    uint32_t weight;
    uint32_t stretch;
    uint32_t style;
    uint32_t is_symbol;
    uint32_t face_type;
    uint32_t name_len;
    uint8_t name[64];
} AspfDwFaceDesc;

/* Font metrics in design units matching `DWRITE_FONT_METRICS` (20 B, align 2, no pad). */
typedef struct AspfDwFontMetrics {
    uint16_t design_units_per_em;
    uint16_t ascent;
    uint16_t descent;
    int16_t line_gap;
    uint16_t cap_height;
    uint16_t x_height;
    int16_t underline_position;
    uint16_t underline_thickness;
    int16_t strikethrough_position;
    uint16_t strikethrough_thickness;
} AspfDwFontMetrics;

/* Extended font metadata returned alongside metrics (320 B, align 4, no pad). */
typedef struct AspfDwFontInfo {
    uint32_t glyph_count;
    uint32_t face_type;
    uint32_t is_symbol;
    uint32_t is_monospaced;
    uint32_t weight;
    uint32_t stretch;
    uint32_t style;
    uint32_t family_len;
    uint32_t face_len;
    uint32_t full_len;
    uint32_t postscript_len;
    uint32_t reserved;
    uint8_t family[64];
    uint8_t face[48];
    uint8_t full[80];
    uint8_t postscript[80];
} AspfDwFontInfo;

/* Design-unit glyph metrics matching `DWRITE_GLYPH_METRICS` (28 B, align 4, no pad). */
typedef struct AspfDwGlyphMetrics {
    int32_t left_side_bearing;
    uint32_t advance_width;
    int32_t right_side_bearing;
    int32_t top_side_bearing;
    uint32_t advance_height;
    int32_t bottom_side_bearing;
    int32_t vertical_origin_y;
} AspfDwGlyphMetrics;

/* Outline segment record in DirectWrite Y-down DIP coordinates (28 B, align 4, no pad). */
typedef struct AspfDwOutlineCmd {
    uint32_t op;
    float x1;
    float y1;
    float x2;
    float y2;
    float x3;
    float y3;
} AspfDwOutlineCmd;

/* Per-range font override for `aspf_dw_layout_text` (32 B, align 4, no pad). */
typedef struct AspfDwLayoutSpan {
    uint32_t start_u16;
    uint32_t len_u16;
    uint32_t family_off;   /* byte offset into packed `span_families_utf8` */
    uint32_t family_len;   /* 0 => inherit base family */
    uint32_t weight;       /* 0 => inherit base weight */
    uint32_t stretch;      /* 0 => inherit base stretch */
    uint32_t style;        /* 0xFFFFFFFF => inherit base style */
    float em_size;         /* <= 0 => inherit base em_size */
} AspfDwLayoutSpan;

/* Computed line record returned by `aspf_dw_layout_text` (40 B, align 4, no pad). */
typedef struct AspfDwLayoutLine {
    uint32_t start_u16;
    uint32_t len_u16;
    uint32_t trailing_ws_u16;
    uint32_t newline_u16;
    float width;              /* excluding trailing whitespace */
    float width_with_ws;      /* including trailing whitespace */
    float ascent;
    float descent;
    float leading;
    uint32_t run_count;
} AspfDwLayoutLine;

/* Computed glyph run record returned by `aspf_dw_layout_text` (40 B, align 4, no pad). */
typedef struct AspfDwLayoutRun {
    uint32_t line_index;
    uint32_t span_index;      /* 0xFFFFFFFF => base format */
    uint32_t str_start_u16;
    uint32_t str_len_u16;
    uint32_t glyph_start;
    uint32_t glyph_count;
    uint32_t bidi_level;      /* 0 = LTR, 1 = RTL */
    float x_origin;
    float width;
    float em_size;
} AspfDwLayoutRun;

/* Layout parameters passed to `aspf_dw_layout_text` (24 B, align 4, no pad). */
typedef struct AspfDwLayoutParams {
    float em_size;
    float max_width;
    float tab_stop;
    uint32_t word_wrapping;
    uint32_t flags;
    uint32_t span_count;
} AspfDwLayoutParams;

/* Output counts and capacities for `aspf_dw_layout_text` (24 B, align 4, no pad). */
typedef struct AspfDwLayoutCounts {
    uint32_t line_count;
    uint32_t run_count;
    uint32_t glyph_count;
    uint32_t max_lines;
    uint32_t max_runs;
    uint32_t max_glyphs;
} AspfDwLayoutCounts;

/* Rasterization parameters for `aspf_dw_rasterize_glyph_run` (56 B, align 4, no pad). */
typedef struct AspfDwRasterParams {
    float em_size;
    float pixels_per_dip;
    float m11;
    float m12;
    float m21;
    float m22;
    float dx;
    float dy;
    float baseline_x;
    float baseline_y;
    uint32_t glyph_count;
    uint32_t texture_type;
    uint32_t flags; /* bit 0: has_advances, bit 1: has_offsets, bit 2: sideways, bit 3: rtl, bit 4: has_clip */
    uint32_t reserved;
} AspfDwRasterParams;

uint32_t aspf_dw_abi_version(void);

int32_t aspf_dw_enum_families(
    uint8_t *out_utf8,
    uint32_t out_cap,
    uint32_t *out_len,
    uint32_t *out_count
);

int32_t aspf_dw_enum_family_faces(
    const uint8_t *family_utf8,
    uint32_t family_len,
    uint32_t is_system_ui,
    AspfDwFaceDesc *out_faces,
    uint32_t max_faces,
    uint32_t *out_count
);

int32_t aspf_dw_probe_font_data(
    const uint8_t *data,
    uint32_t data_len,
    uint32_t *out_face_count,
    uint32_t *out_file_type,
    uint32_t *out_face_type,
    uint32_t *out_supported
);

int32_t aspf_dw_get_font_info(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    AspfDwFontMetrics *out_metrics,
    AspfDwFontInfo *out_info
);

int32_t aspf_dw_get_glyph_indices(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint32_t *codepoints,
    uint32_t count,
    uint16_t *out_gids
);

int32_t aspf_dw_get_design_glyph_metrics(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint16_t *gids,
    uint32_t count,
    uint32_t is_sideways,
    AspfDwGlyphMetrics *out_metrics
);

int32_t aspf_dw_get_font_table(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    uint32_t dw_tag,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len,
    uint32_t *out_exists
);

int32_t aspf_dw_get_glyph_run_outline(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    float em_size,
    const uint16_t *gids,
    const float *advances,
    const float *offsets_xy,
    uint32_t count,
    uint32_t flags, /* bit 0: has_advances, bit 1: has_offsets, bit 2: sideways, bit 3: rtl */
    AspfDwOutlineCmd *out_cmds,
    uint32_t max_cmds,
    uint32_t *out_count
);

int32_t aspf_dw_shape_run(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint16_t *utf16,
    uint32_t utf16_len,
    float em_size,
    uint32_t flags, /* bit 0: rtl, bit 1: sideways */
    const uint8_t *locale_utf8,
    uint32_t locale_len,
    uint16_t *out_cluster_map,
    uint16_t *out_gids,
    float *out_advances,
    float *out_offsets_xy,
    uint16_t *out_glyph_flags,
    uint32_t max_glyphs,
    uint32_t *out_glyph_count
);

int32_t aspf_dw_layout_text(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint16_t *utf16,
    uint32_t utf16_len,
    const AspfDwLayoutParams *params,
    const AspfDwLayoutSpan *spans,
    const uint8_t *span_families_utf8,
    uint32_t span_families_len,
    AspfDwLayoutLine *out_lines,
    AspfDwLayoutRun *out_runs,
    uint16_t *out_gids,
    float *out_advances,
    float *out_offsets_xy,
    uint32_t *out_str_indices,
    AspfDwLayoutCounts *io_counts
);

int32_t aspf_dw_rasterize_glyph_run(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const AspfDwRasterParams *params,
    const uint16_t *gids,
    const float *advances,
    const float *offsets_xy,
    const int32_t *clip_rect4,
    int32_t *out_rect4,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len
);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_DWRITE_APPLE_H */
