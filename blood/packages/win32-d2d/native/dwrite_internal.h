/*
 * Internal helpers shared between `dwrite_apple.c` and `dwrite_apple_layout.c`.
 * Not part of the public Blood FFI surface.
 */

#ifndef ASPF_DWRITE_INTERNAL_H
#define ASPF_DWRITE_INTERNAL_H

#include "dwrite_apple.h"

#if defined(__APPLE__) && !defined(ASPF_DW_FORCE_STUB)

#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <CoreText/CoreText.h>
#include <TargetConditionals.h>

#define ASPF_DW_MAX_FONT_BYTES (64u * 1024u * 1024u)
#define ASPF_DW_MAX_UNITS (1024u * 1024u)
#define ASPF_DW_MAX_RASTER_DIM 4096u
#define ASPF_DW_MAX_RASTER_BYTES (32u * 1024u * 1024u)

CFStringRef aspf_dw_priv_make_cfstr(const uint8_t *utf8, uint32_t len);
CTFontRef aspf_dw_priv_open_font(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    CGFloat size
);
CTFontRef aspf_dw_priv_disable_fallback(CTFontRef font);
int32_t aspf_dw_priv_clamp_i32(double v);

#endif

#endif /* ASPF_DWRITE_INTERNAL_H */
