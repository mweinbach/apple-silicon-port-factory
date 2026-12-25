/*
 * Clean-room MIT/Apache-2.0 Apple CoreText / CoreGraphics / CoreFoundation
 * implementation for `win32_d2d` DirectWrite (`dwrite.dll`).
 *
 * Targets both macOS (`macosx`) and iOS (`iphoneos`) with standard C11 and
 * zero Objective-C, zero blocks, and zero persistent CoreFoundation handles.
 */

#include "dwrite_internal.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

uint32_t aspf_dw_abi_version(void) {
    return ASPF_DW_ABI_VERSION;
}

#if defined(__APPLE__) && !defined(ASPF_DW_FORCE_STUB)


static uint32_t dw_bswap32(uint32_t v) {
    return ((v & 0x000000FFu) << 24) |
           ((v & 0x0000FF00u) << 8) |
           ((v & 0x00FF0000u) >> 8) |
           ((v & 0xFF000000u) >> 24);
}

static uint16_t dw_rd_be16(const uint8_t *p) {
    return (uint16_t)(((uint16_t)p[0] << 8) | (uint16_t)p[1]);
}

static int16_t dw_rd_be_i16(const uint8_t *p) {
    return (int16_t)dw_rd_be16(p);
}

static uint32_t dw_rd_be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static uint32_t dw_copy_cfstr(CFStringRef s, uint8_t *dst, uint32_t cap) {
    if (s == NULL || dst == NULL || cap == 0u) {
        return 0u;
    }
    CFIndex len = CFStringGetLength(s);
    if (len <= 0) {
        return 0u;
    }
    CFIndex used = 0;
    (void)CFStringGetBytes(
        s,
        CFRangeMake(0, len),
        kCFStringEncodingUTF8,
        '?',
        false,
        dst,
        (CFIndex)cap,
        &used
    );
    if (used < 0) {
        return 0u;
    }
    if ((uint64_t)used > (uint64_t)cap) {
        used = (CFIndex)cap;
    }
    return (uint32_t)used;
}

CFStringRef aspf_dw_priv_make_cfstr(const uint8_t *utf8, uint32_t len) {
    if (utf8 == NULL || len == 0u) {
        return NULL;
    }
    return CFStringCreateWithBytes(
        kCFAllocatorDefault,
        utf8,
        (CFIndex)len,
        kCFStringEncodingUTF8,
        false
    );
}

static int dw_ascii_ieq_lit(const uint8_t *buf, uint32_t len, const char *lit) {
    size_t n = strlen(lit);
    if ((size_t)len != n) {
        return 0;
    }
    for (size_t i = 0; i < n; i++) {
        unsigned char a = buf[i];
        unsigned char b = (unsigned char)lit[i];
        if (a >= 'A' && a <= 'Z') {
            a = (unsigned char)(a - 'A' + 'a');
        }
        if (b >= 'A' && b <= 'Z') {
            b = (unsigned char)(b - 'A' + 'a');
        }
        if (a != b) {
            return 0;
        }
    }
    return 1;
}

/* Map DirectWrite weight (100..900) to CoreText kCTFontWeightTrait (-0.8..0.62). */
static double dw_weight_to_ct(uint32_t w) {
    if (w <= 100u) return -0.80;
    if (w <= 200u) return -0.60;
    if (w <= 300u) return -0.40;
    if (w <= 400u) return 0.0;
    if (w <= 500u) return 0.23;
    if (w <= 600u) return 0.30;
    if (w <= 700u) return 0.40;
    if (w <= 800u) return 0.56;
    return 0.62;
}

static uint32_t dw_ct_weight_to_dw(double t, CTFontSymbolicTraits sym) {
    if (t <= -0.70) return 100u;
    if (t <= -0.50) return 200u;
    if (t <= -0.20) return 300u;
    if (t < 0.15) return (sym & kCTFontTraitBold) ? 700u : 400u;
    if (t < 0.27) return 500u;
    if (t < 0.35) return 600u;
    if (t < 0.48) return 700u;
    if (t < 0.59) return 800u;
    return 900u;
}

static double dw_stretch_to_ct(uint32_t s) {
    switch (s) {
        case 1u: return -0.40;
        case 2u: return -0.30;
        case 3u: return -0.20;
        case 4u: return -0.10;
        case 6u: return 0.10;
        case 7u: return 0.20;
        case 8u: return 0.30;
        case 9u: return 0.40;
        default: return 0.0;
    }
}

static uint32_t dw_ct_width_to_dw(double w, CTFontSymbolicTraits sym) {
    if (w <= -0.35) return 1u;
    if (w <= -0.25) return 2u;
    if (w <= -0.15) return 3u;
    if (w <= -0.05) return 4u;
    if (w >= 0.35) return 9u;
    if (w >= 0.25) return 8u;
    if (w >= 0.15) return 7u;
    if (w >= 0.05) return 6u;
    if (sym & kCTFontTraitCondensed) return 3u;
    if (sym & kCTFontTraitExpanded) return 7u;
    return 5u;
}

static uint32_t dw_detect_face_type(CTFontRef font, uint32_t is_ttc) {
    if (is_ttc) {
        return ASPF_DW_FACE_TYPE_TRUETYPE_COLLECTION;
    }
    CFDataRef cff = CTFontCopyTable(font, (CTFontTableTag)0x43464620u, kCTFontTableOptionNoOptions);
    if (cff != NULL) {
        CFRelease(cff);
        return ASPF_DW_FACE_TYPE_CFF;
    }
    CFDataRef cff2 = CTFontCopyTable(font, (CTFontTableTag)0x43464632u, kCTFontTableOptionNoOptions);
    if (cff2 != NULL) {
        CFRelease(cff2);
        return ASPF_DW_FACE_TYPE_CFF;
    }
    CFDataRef glyf = CTFontCopyTable(font, (CTFontTableTag)0x676C7966u, kCTFontTableOptionNoOptions);
    if (glyf != NULL) {
        CFRelease(glyf);
        return ASPF_DW_FACE_TYPE_TRUETYPE;
    }
    CFNumberRef fmt = (CFNumberRef)CTFontCopyAttribute(font, kCTFontFormatAttribute);
    uint32_t res = ASPF_DW_FACE_TYPE_TRUETYPE;
    if (fmt != NULL) {
        int32_t fv = 0;
        if (CFNumberGetValue(fmt, kCFNumberSInt32Type, &fv)) {
            if (fv == kCTFontFormatOpenTypePostScript || fv == kCTFontFormatPostScript) {
                res = ASPF_DW_FACE_TYPE_CFF;
            } else if (fv == kCTFontFormatUnrecognized || fv == kCTFontFormatBitmap) {
                res = ASPF_DW_FACE_TYPE_UNKNOWN;
            }
        }
        CFRelease(fmt);
    }
    return res;
}

static void dw_read_desc_traits(
    CTFontDescriptorRef desc,
    uint32_t *out_weight,
    uint32_t *out_stretch,
    uint32_t *out_style,
    uint32_t *out_is_mono
) {
    uint32_t weight = 400u;
    uint32_t stretch = 5u;
    uint32_t style = 0u;
    uint32_t is_mono = 0u;
    CFDictionaryRef traits = (CFDictionaryRef)CTFontDescriptorCopyAttribute(desc, kCTFontTraitsAttribute);
    if (traits != NULL) {
        CTFontSymbolicTraits sym = 0u;
        CFNumberRef sym_num = (CFNumberRef)CFDictionaryGetValue(traits, kCTFontSymbolicTrait);
        if (sym_num != NULL) {
            int64_t sv = 0;
            if (CFNumberGetValue(sym_num, kCFNumberSInt64Type, &sv)) {
                sym = (CTFontSymbolicTraits)sv;
            }
        }
        double wt = 0.0;
        CFNumberRef w_num = (CFNumberRef)CFDictionaryGetValue(traits, kCTFontWeightTrait);
        if (w_num != NULL) {
            (void)CFNumberGetValue(w_num, kCFNumberDoubleType, &wt);
        }
        double wd = 0.0;
        CFNumberRef wd_num = (CFNumberRef)CFDictionaryGetValue(traits, kCTFontWidthTrait);
        if (wd_num != NULL) {
            (void)CFNumberGetValue(wd_num, kCFNumberDoubleType, &wd);
        }
        double sl = 0.0;
        CFNumberRef sl_num = (CFNumberRef)CFDictionaryGetValue(traits, kCTFontSlantTrait);
        if (sl_num != NULL) {
            (void)CFNumberGetValue(sl_num, kCFNumberDoubleType, &sl);
        }
        weight = dw_ct_weight_to_dw(wt, sym);
        stretch = dw_ct_width_to_dw(wd, sym);
        if ((sym & kCTFontTraitItalic) != 0u || fabs(sl) >= 0.05) {
            style = 2u;
        }
        if ((sym & kCTFontTraitMonoSpace) != 0u) {
            is_mono = 1u;
        }
        CFRelease(traits);
    }
    if (out_weight) *out_weight = weight;
    if (out_stretch) *out_stretch = stretch;
    if (out_style) *out_style = style;
    if (out_is_mono) *out_is_mono = is_mono;
}

static CTFontRef dw_apply_style_traits(
    CTFontRef base,
    uint32_t weight,
    uint32_t stretch,
    uint32_t style,
    CGFloat size
) {
    if (base == NULL) {
        return NULL;
    }
    CTFontSymbolicTraits want_sym = 0u;
    if (weight >= 600u) want_sym |= kCTFontTraitBold;
    if (style == 1u || style == 2u) want_sym |= kCTFontTraitItalic;
    if (stretch > 0u && stretch <= 3u) want_sym |= kCTFontTraitCondensed;
    if (stretch >= 7u) want_sym |= kCTFontTraitExpanded;

    CTFontSymbolicTraits mask = kCTFontTraitBold | kCTFontTraitItalic |
                                kCTFontTraitCondensed | kCTFontTraitExpanded;
    CTFontRef styled = CTFontCreateCopyWithSymbolicTraits(base, size, NULL, want_sym, mask);
    if (styled != NULL) {
        return styled;
    }
    if (want_sym != 0u) {
        /* Try bold/italic alone when condensed/expanded is unavailable. */
        CTFontSymbolicTraits bi = want_sym & (kCTFontTraitBold | kCTFontTraitItalic);
        if (bi != 0u) {
            styled = CTFontCreateCopyWithSymbolicTraits(
                base, size, NULL, bi, kCTFontTraitBold | kCTFontTraitItalic
            );
            if (styled != NULL) {
                return styled;
            }
        }
    }
    return (CTFontRef)CFRetain(base);
}

static CTFontRef dw_create_font_from_data(
    const uint8_t *data,
    uint32_t data_len,
    uint32_t face_index,
    CGFloat size
) {
    if (data == NULL || data_len == 0u || data_len > ASPF_DW_MAX_FONT_BYTES) {
        return NULL;
    }
    CFDataRef cf_data = CFDataCreate(kCFAllocatorDefault, data, (CFIndex)data_len);
    if (cf_data == NULL) {
        return NULL;
    }
    CTFontRef font = NULL;
    CFArrayRef descs = CTFontManagerCreateFontDescriptorsFromData(cf_data);
    if (descs != NULL) {
        CFIndex cnt = CFArrayGetCount(descs);
        if ((CFIndex)face_index < cnt) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, (CFIndex)face_index);
            if (d != NULL) {
                font = CTFontCreateWithFontDescriptor(d, size, NULL);
            }
        }
        CFRelease(descs);
    }
    if (font == NULL && face_index == 0u) {
        CGDataProviderRef prov = CGDataProviderCreateWithCFData(cf_data);
        if (prov != NULL) {
            CGFontRef cg = CGFontCreateWithDataProvider(prov);
            if (cg != NULL) {
                font = CTFontCreateWithGraphicsFont(cg, size, NULL, NULL);
                CGFontRelease(cg);
            }
            CGDataProviderRelease(prov);
        }
    }
    CFRelease(cf_data);
    return font;
}

static CTFontRef dw_match_family_font(
    const uint8_t *family_utf8,
    uint32_t family_len,
    uint32_t weight,
    uint32_t stretch,
    uint32_t style,
    CGFloat size
) {
    CFStringRef fam = aspf_dw_priv_make_cfstr(family_utf8, family_len);
    if (fam == NULL) {
        return NULL;
    }
    CFMutableDictionaryRef attrs = CFDictionaryCreateMutable(
        kCFAllocatorDefault, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFDictionarySetValue(attrs, kCTFontFamilyNameAttribute, fam);
    CTFontDescriptorRef query = CTFontDescriptorCreateWithAttributes(attrs);
    CFRelease(attrs);
    CFRelease(fam);
    if (query == NULL) {
        return NULL;
    }

    const void *key = kCTFontFamilyNameAttribute;
    CFSetRef mandatory = CFSetCreate(kCFAllocatorDefault, &key, 1, &kCFTypeSetCallBacks);
    CFArrayRef matches = CTFontDescriptorCreateMatchingFontDescriptors(query, mandatory);
    CFRelease(mandatory);
    CFRelease(query);
    if (matches == NULL) {
        return NULL;
    }

    CFIndex cnt = CFArrayGetCount(matches);
    CTFontDescriptorRef best = NULL;
    double best_score = 1e30;
    uint32_t req_w = (weight == 0u) ? 400u : weight;
    uint32_t req_s = (stretch == 0u) ? 5u : stretch;
    for (CFIndex i = 0; i < cnt; i++) {
        CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(matches, i);
        uint32_t fw = 400u, fs = 5u, fy = 0u;
        dw_read_desc_traits(d, &fw, &fs, &fy, NULL);
        double ds = (double)((int32_t)fs - (int32_t)req_s) * 10.0;
        double dy = (double)((int32_t)(fy != 0u ? 1 : 0) - (int32_t)(style != 0u ? 1 : 0)) * 7.0;
        double dw = ((double)((int32_t)fw - (int32_t)req_w) / 100.0) * 5.0;
        double score = ds * ds + dy * dy + dw * dw;
        if (score < best_score) {
            best_score = score;
            best = d;
        }
    }

    CTFontRef font = NULL;
    if (best != NULL) {
        font = CTFontCreateWithFontDescriptor(best, size, NULL);
    }
    CFRelease(matches);
    return font;
}

static CTFontRef dw_create_system_fallback(
    uint32_t weight,
    uint32_t stretch,
    uint32_t style,
    uint32_t is_fixed,
    CGFloat size
) {
    CTFontUIFontType ui_type = is_fixed ? kCTFontUIFontUserFixedPitch : kCTFontUIFontSystem;
    CTFontRef base = CTFontCreateUIFontForLanguage(ui_type, size, NULL);
    if (base == NULL && is_fixed) {
        base = CTFontCreateUIFontForLanguage(kCTFontUIFontSystem, size, NULL);
    }
    if (base == NULL) {
        base = CTFontCreateWithName(CFSTR("Helvetica"), size, NULL);
    }
    if (base == NULL) {
        return NULL;
    }
    CTFontRef styled = dw_apply_style_traits(base, weight, stretch, style, size);
    CFRelease(base);
    return styled;
}

CTFontRef aspf_dw_priv_open_font(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    CGFloat size
) {
    if (size <= 0.0 || !isfinite((double)size)) {
        size = 16.0;
    }
    if (spec == NULL) {
        return dw_create_system_fallback(400u, 5u, 0u, 0u, size);
    }
    if ((spec->flags & ASPF_DW_SPEC_FROM_DATA) != 0u && data != NULL && data_len > 0u) {
        CTFontRef df = dw_create_font_from_data(data, data_len, spec->face_index, size);
        if (df != NULL) {
            return df;
        }
    }
    uint32_t weight = (spec->weight == 0u) ? 400u : spec->weight;
    uint32_t stretch = (spec->stretch == 0u) ? 5u : spec->stretch;
    uint32_t style = spec->style;
    uint32_t flen = spec->family_len;
    if (flen > sizeof(spec->family)) {
        flen = (uint32_t)sizeof(spec->family);
    }
    if ((spec->flags & ASPF_DW_SPEC_SYSTEM_UI) != 0u ||
        dw_ascii_ieq_lit(spec->family, flen, "SF Pro")) {
        return dw_create_system_fallback(
            weight, stretch, style, (spec->flags & ASPF_DW_SPEC_FIXED_PITCH) != 0u, size
        );
    }
    if (flen > 0u) {
        CTFontRef matched = dw_match_family_font(spec->family, flen, weight, stretch, style, size);
        if (matched != NULL) {
            return matched;
        }
        /* Try weight/width/slant descriptor directly via traits for hidden system aliases. */
        CFStringRef fam = aspf_dw_priv_make_cfstr(spec->family, flen);
        if (fam != NULL) {
            double wt = dw_weight_to_ct(weight);
            double wd = dw_stretch_to_ct(stretch);
            CFNumberRef wt_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberDoubleType, &wt);
            CFNumberRef wd_n = CFNumberCreate(kCFAllocatorDefault, kCFNumberDoubleType, &wd);
            CFMutableDictionaryRef tdict = CFDictionaryCreateMutable(
                kCFAllocatorDefault, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
            );
            CFDictionarySetValue(tdict, kCTFontWeightTrait, wt_n);
            CFDictionarySetValue(tdict, kCTFontWidthTrait, wd_n);
            CFRelease(wt_n);
            CFRelease(wd_n);
            CFMutableDictionaryRef adict = CFDictionaryCreateMutable(
                kCFAllocatorDefault, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
            );
            CFDictionarySetValue(adict, kCTFontFamilyNameAttribute, fam);
            CFDictionarySetValue(adict, kCTFontTraitsAttribute, tdict);
            CFRelease(tdict);
            CFRelease(fam);
            CTFontDescriptorRef desc = CTFontDescriptorCreateWithAttributes(adict);
            CFRelease(adict);
            if (desc != NULL) {
                CTFontDescriptorRef m = CTFontDescriptorCreateMatchingFontDescriptor(desc, NULL);
                CFRelease(desc);
                if (m != NULL) {
                    CTFontRef f = CTFontCreateWithFontDescriptor(m, size, NULL);
                    CFRelease(m);
                    if (f != NULL) {
                        return f;
                    }
                }
            }
        }
        if ((spec->flags & ASPF_DW_SPEC_EXACT_FAMILY) != 0u) {
            return NULL;
        }
    }
    return dw_create_system_fallback(
        weight, stretch, style, (spec->flags & ASPF_DW_SPEC_FIXED_PITCH) != 0u, size
    );
}

CTFontRef aspf_dw_priv_disable_fallback(CTFontRef font) {
    if (font == NULL) {
        return NULL;
    }
    CFArrayRef empty = CFArrayCreate(kCFAllocatorDefault, NULL, 0, &kCFTypeArrayCallBacks);
    if (empty == NULL) {
        return (CTFontRef)CFRetain(font);
    }
    const void *k = kCTFontCascadeListAttribute;
    const void *v = empty;
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, &k, &v, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(empty);
    CTFontDescriptorRef desc = CTFontDescriptorCreateWithAttributes(attrs);
    CFRelease(attrs);
    if (desc == NULL) {
        return (CTFontRef)CFRetain(font);
    }
    CTFontRef copy = CTFontCreateCopyWithAttributes(font, CTFontGetSize(font), NULL, desc);
    CFRelease(desc);
    return (copy != NULL) ? copy : (CTFontRef)CFRetain(font);
}

static CFComparisonResult dw_cmp_cfstr_ci(const void *a, const void *b, void *ctx) {
    (void)ctx;
    return CFStringCompare((CFStringRef)a, (CFStringRef)b, kCFCompareCaseInsensitive);
}

int32_t aspf_dw_enum_families(
    uint8_t *out_utf8,
    uint32_t out_cap,
    uint32_t *out_len,
    uint32_t *out_count
) {
    if (out_len == NULL || out_count == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_len = 0u;
    *out_count = 0u;

    CFArrayRef raw = CTFontManagerCopyAvailableFontFamilyNames();
    CFIndex n = (raw != NULL) ? CFArrayGetCount(raw) : 0;

    CFMutableArrayRef sorted = CFArrayCreateMutable(
        kCFAllocatorDefault, n + 1, &kCFTypeArrayCallBacks
    );
    if (sorted == NULL) {
        if (raw != NULL) CFRelease(raw);
        return ASPF_DW_ERR_NOMEM;
    }
    int has_sf_pro = 0;
    for (CFIndex i = 0; i < n; i++) {
        CFStringRef name = (CFStringRef)CFArrayGetValueAtIndex(raw, i);
        if (name == NULL || CFStringGetLength(name) == 0) {
            continue;
        }
        if (CFStringGetCharacterAtIndex(name, 0) == '.') {
            continue;
        }
        if (CFStringCompare(name, CFSTR("SF Pro"), kCFCompareCaseInsensitive) == kCFCompareEqualTo) {
            has_sf_pro = 1;
        }
        CFArrayAppendValue(sorted, name);
    }
    if (raw != NULL) {
        CFRelease(raw);
    }
    if (!has_sf_pro) {
        CFArrayAppendValue(sorted, CFSTR("SF Pro"));
    }
    CFIndex total = CFArrayGetCount(sorted);
    if (total > 1) {
        CFArraySortValues(
            sorted,
            CFRangeMake(0, total),
            dw_cmp_cfstr_ci,
            NULL
        );
    }

    uint64_t needed = 0u;
    uint32_t count = 0u;
    CFStringRef prev = NULL;
    uint8_t tmp[256];
    for (CFIndex i = 0; i < total; i++) {
        CFStringRef cur = (CFStringRef)CFArrayGetValueAtIndex(sorted, i);
        if (prev != NULL && CFStringCompare(prev, cur, kCFCompareCaseInsensitive) == kCFCompareEqualTo) {
            continue;
        }
        prev = cur;
        uint32_t blen = dw_copy_cfstr(cur, tmp, (uint32_t)sizeof(tmp));
        if (blen == 0u) {
            continue;
        }
        if (out_utf8 != NULL && needed + (uint64_t)blen + 1u <= (uint64_t)out_cap) {
            memcpy(out_utf8 + needed, tmp, (size_t)blen);
            out_utf8[needed + blen] = 0u;
        }
        needed += (uint64_t)blen + 1u;
        count += 1u;
    }
    CFRelease(sorted);

    if (needed > (uint64_t)UINT32_MAX) {
        return ASPF_DW_ERR_INTERNAL;
    }
    *out_len = (uint32_t)needed;
    *out_count = count;
    if (out_utf8 == NULL || out_cap < (uint32_t)needed) {
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }
    return ASPF_DW_OK;
}

int32_t aspf_dw_enum_family_faces(
    const uint8_t *family_utf8,
    uint32_t family_len,
    uint32_t is_system_ui,
    AspfDwFaceDesc *out_faces,
    uint32_t max_faces,
    uint32_t *out_count
) {
    if (out_count == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_count = 0u;
    if (is_system_ui || dw_ascii_ieq_lit(family_utf8, family_len, "SF Pro")) {
        static const struct {
            uint32_t w;
            uint32_t st;
            const char *nm;
        } ui_faces[4] = {
            { 400u, 0u, "Regular" },
            { 700u, 0u, "Bold" },
            { 400u, 2u, "Italic" },
            { 700u, 2u, "Bold Italic" },
        };
        *out_count = 4u;
        if (out_faces == NULL || max_faces < 4u) {
            return ASPF_DW_ERR_BUFFER_TOO_SMALL;
        }
        for (uint32_t i = 0u; i < 4u; i++) {
            memset(&out_faces[i], 0, sizeof(AspfDwFaceDesc));
            out_faces[i].weight = ui_faces[i].w;
            out_faces[i].stretch = 5u;
            out_faces[i].style = ui_faces[i].st;
            out_faces[i].face_type = ASPF_DW_FACE_TYPE_TRUETYPE;
            size_t nl = strlen(ui_faces[i].nm);
            out_faces[i].name_len = (uint32_t)nl;
            memcpy(out_faces[i].name, ui_faces[i].nm, nl);
        }
        return ASPF_DW_OK;
    }
    CFStringRef fam = aspf_dw_priv_make_cfstr(family_utf8, family_len);
    if (fam == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    const void *k = kCTFontFamilyNameAttribute;
    const void *v = fam;
    CFDictionaryRef attrs = CFDictionaryCreate(
        kCFAllocatorDefault, &k, &v, 1,
        &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFRelease(fam);
    CTFontDescriptorRef query = CTFontDescriptorCreateWithAttributes(attrs);
    CFRelease(attrs);
    CFSetRef mandatory = CFSetCreate(kCFAllocatorDefault, &k, 1, &kCFTypeSetCallBacks);
    CFArrayRef matches = (query != NULL)
        ? CTFontDescriptorCreateMatchingFontDescriptors(query, mandatory)
        : NULL;
    CFRelease(mandatory);
    if (query != NULL) CFRelease(query);

    if (matches == NULL || CFArrayGetCount(matches) == 0) {
        if (matches != NULL) CFRelease(matches);
        return ASPF_DW_ERR_NOT_FOUND;
    }
    CFIndex cnt = CFArrayGetCount(matches);
    if (cnt > 256) cnt = 256;
    *out_count = (uint32_t)cnt;
    if (out_faces == NULL || max_faces < (uint32_t)cnt) {
        CFRelease(matches);
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }
    for (CFIndex i = 0; i < cnt; i++) {
        CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(matches, i);
        AspfDwFaceDesc *dst = &out_faces[i];
        memset(dst, 0, sizeof(AspfDwFaceDesc));
        dw_read_desc_traits(d, &dst->weight, &dst->stretch, &dst->style, NULL);
        dst->face_type = ASPF_DW_FACE_TYPE_TRUETYPE;
        CFStringRef sname = (CFStringRef)CTFontDescriptorCopyAttribute(d, kCTFontStyleNameAttribute);
        if (sname != NULL) {
            dst->name_len = dw_copy_cfstr(sname, dst->name, (uint32_t)sizeof(dst->name));
            CFRelease(sname);
        }
        if (dst->name_len == 0u) {
            const char *fb = (dst->weight >= 600u)
                ? ((dst->style != 0u) ? "Bold Italic" : "Bold")
                : ((dst->style != 0u) ? "Italic" : "Regular");
            size_t nl = strlen(fb);
            dst->name_len = (uint32_t)nl;
            memcpy(dst->name, fb, nl);
        }
    }
    CFRelease(matches);
    return ASPF_DW_OK;
}

int32_t aspf_dw_probe_font_data(
    const uint8_t *data,
    uint32_t data_len,
    uint32_t *out_face_count,
    uint32_t *out_file_type,
    uint32_t *out_face_type,
    uint32_t *out_supported
) {
    if (out_face_count == NULL || out_file_type == NULL ||
        out_face_type == NULL || out_supported == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_face_count = 0u;
    *out_file_type = ASPF_DW_FILE_TYPE_UNKNOWN;
    *out_face_type = ASPF_DW_FACE_TYPE_UNKNOWN;
    *out_supported = 0u;
    if (data == NULL || data_len < 12u || data_len > ASPF_DW_MAX_FONT_BYTES) {
        return ASPF_DW_OK;
    }
    uint32_t tag = dw_rd_be32(data);
    uint32_t file_type = ASPF_DW_FILE_TYPE_UNKNOWN;
    uint32_t face_type = ASPF_DW_FACE_TYPE_UNKNOWN;
    if (tag == 0x00010000u || tag == 0x74727565u) {
        file_type = ASPF_DW_FILE_TYPE_TRUETYPE;
        face_type = ASPF_DW_FACE_TYPE_TRUETYPE;
    } else if (tag == 0x4F54544Fu) {
        file_type = ASPF_DW_FILE_TYPE_CFF;
        face_type = ASPF_DW_FACE_TYPE_CFF;
    } else if (tag == 0x74746366u) {
        file_type = ASPF_DW_FILE_TYPE_TRUETYPE_COLLECTION;
        face_type = ASPF_DW_FACE_TYPE_TRUETYPE_COLLECTION;
    } else {
        return ASPF_DW_OK;
    }
    *out_file_type = file_type;
    *out_face_type = face_type;

    CFDataRef cf_data = CFDataCreate(kCFAllocatorDefault, data, (CFIndex)data_len);
    if (cf_data == NULL) {
        return ASPF_DW_ERR_NOMEM;
    }
    CFArrayRef descs = CTFontManagerCreateFontDescriptorsFromData(cf_data);
    CFRelease(cf_data);
    if (descs != NULL) {
        CFIndex cnt = CFArrayGetCount(descs);
        CFRelease(descs);
        if (cnt > 0) {
            *out_face_count = (uint32_t)cnt;
            *out_supported = 1u;
        }
    }
    return ASPF_DW_OK;
}

static uint16_t dw_clamp_u16(double v) {
    if (!isfinite(v) || v <= 0.0) return 0u;
    if (v >= 65535.0) return 65535u;
    return (uint16_t)llround(v);
}

static int16_t dw_clamp_i16(double v) {
    if (!isfinite(v)) return 0;
    if (v <= -32768.0) return -32768;
    if (v >= 32767.0) return 32767;
    return (int16_t)llround(v);
}

int32_t aspf_dw_priv_clamp_i32(double v) {
    if (!isfinite(v)) return 0;
    if (v <= -2147483648.0) return INT32_MIN;
    if (v >= 2147483647.0) return INT32_MAX;
    return (int32_t)llround(v);
}

static void dw_fill_font_metrics(CTFontRef font, AspfDwFontMetrics *m) {
    unsigned int upem = CTFontGetUnitsPerEm(font);
    if (upem == 0u) upem = 2048u;
    double sz = (double)CTFontGetSize(font);
    if (sz <= 0.0) sz = 16.0;
    double scale = (double)upem / sz;

    m->design_units_per_em = (uint16_t)(upem > 65535u ? 65535u : upem);
    m->ascent = dw_clamp_u16((double)CTFontGetAscent(font) * scale);
    m->descent = dw_clamp_u16((double)CTFontGetDescent(font) * scale);
    m->line_gap = dw_clamp_i16((double)CTFontGetLeading(font) * scale);
    double cap = (double)CTFontGetCapHeight(font) * scale;
    double xh = (double)CTFontGetXHeight(font) * scale;
    m->cap_height = cap > 0.0 ? dw_clamp_u16(cap) : dw_clamp_u16((double)upem * 0.7);
    m->x_height = xh > 0.0 ? dw_clamp_u16(xh) : dw_clamp_u16((double)upem * 0.5);
    double upos = (double)CTFontGetUnderlinePosition(font) * scale;
    double uthk = (double)CTFontGetUnderlineThickness(font) * scale;
    m->underline_position = dw_clamp_i16(upos != 0.0 ? upos : -(double)upem * 0.1);
    m->underline_thickness = dw_clamp_u16(uthk > 0.0 ? uthk : (double)upem * 0.05);
    m->strikethrough_position = dw_clamp_i16((double)m->x_height * 0.5);
    m->strikethrough_thickness = m->underline_thickness;

    /* Prefer OS/2 strikeout and sTypo metrics when present and non-zero. */
    CFDataRef os2 = CTFontCopyTable(font, (CTFontTableTag)0x4F532F32u, kCTFontTableOptionNoOptions);
    if (os2 != NULL) {
        CFIndex olen = CFDataGetLength(os2);
        const uint8_t *op = CFDataGetBytePtr(os2);
        if (op != NULL && olen >= 30) {
            int16_t s_size = dw_rd_be_i16(op + 26);
            int16_t s_pos = dw_rd_be_i16(op + 28);
            if (s_size > 0) m->strikethrough_thickness = (uint16_t)s_size;
            if (s_pos != 0) m->strikethrough_position = s_pos;
        }
        CFRelease(os2);
    }
}

int32_t aspf_dw_get_font_info(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    AspfDwFontMetrics *out_metrics,
    AspfDwFontInfo *out_info
) {
    if (out_metrics == NULL || out_info == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    memset(out_metrics, 0, sizeof(AspfDwFontMetrics));
    memset(out_info, 0, sizeof(AspfDwFontInfo));

    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, 1000.0);
    if (font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    dw_fill_font_metrics(font, out_metrics);

    CFIndex gcnt = CTFontGetGlyphCount(font);
    out_info->glyph_count = (gcnt > 0) ? (uint32_t)(gcnt > 65535 ? 65535 : gcnt) : 0u;
    uint32_t is_ttc = (spec != NULL && (spec->flags & ASPF_DW_SPEC_FROM_DATA) != 0u &&
                       data != NULL && data_len >= 4u && dw_rd_be32(data) == 0x74746366u);
    out_info->face_type = dw_detect_face_type(font, is_ttc);

    CTFontDescriptorRef desc = CTFontCopyFontDescriptor(font);
    if (desc != NULL) {
        dw_read_desc_traits(
            desc, &out_info->weight, &out_info->stretch, &out_info->style, &out_info->is_monospaced
        );
        CFRelease(desc);
    } else {
        out_info->weight = 400u;
        out_info->stretch = 5u;
        out_info->style = 0u;
    }

    CFStringRef fam = CTFontCopyFamilyName(font);
    if (fam != NULL) {
        out_info->family_len = dw_copy_cfstr(fam, out_info->family, (uint32_t)sizeof(out_info->family));
        CFRelease(fam);
    }
    CFStringRef sub = CTFontCopyName(font, kCTFontSubFamilyNameKey);
    if (sub != NULL) {
        out_info->face_len = dw_copy_cfstr(sub, out_info->face, (uint32_t)sizeof(out_info->face));
        CFRelease(sub);
    }
    CFStringRef full = CTFontCopyFullName(font);
    if (full != NULL) {
        out_info->full_len = dw_copy_cfstr(full, out_info->full, (uint32_t)sizeof(out_info->full));
        CFRelease(full);
    }
    CFStringRef ps = CTFontCopyPostScriptName(font);
    if (ps != NULL) {
        out_info->postscript_len = dw_copy_cfstr(ps, out_info->postscript, (uint32_t)sizeof(out_info->postscript));
        CFRelease(ps);
    }
    CFRelease(font);
    return ASPF_DW_OK;
}

int32_t aspf_dw_get_glyph_indices(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint32_t *codepoints,
    uint32_t count,
    uint16_t *out_gids
) {
    if (count > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    if (count == 0u) {
        return ASPF_DW_OK;
    }
    if (codepoints == NULL || out_gids == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, 16.0);
    if (font == NULL) {
        memset(out_gids, 0, (size_t)count * sizeof(uint16_t));
        return ASPF_DW_ERR_NOT_FOUND;
    }
    for (uint32_t i = 0u; i < count; i++) {
        uint32_t cp = codepoints[i];
        UniChar chars[2];
        CGGlyph glyphs[2] = { 0u, 0u };
        CFIndex ulen = 0;
        if (cp <= 0xFFFFu && !(cp >= 0xD800u && cp <= 0xDFFFu)) {
            chars[0] = (UniChar)cp;
            ulen = 1;
        } else if (cp >= 0x10000u && cp <= 0x10FFFFu) {
            uint32_t v = cp - 0x10000u;
            chars[0] = (UniChar)(0xD800u + (v >> 10));
            chars[1] = (UniChar)(0xDC00u + (v & 0x3FFu));
            ulen = 2;
        }
        if (ulen > 0) {
            (void)CTFontGetGlyphsForCharacters(font, chars, glyphs, ulen);
        }
        out_gids[i] = (uint16_t)glyphs[0];
    }
    CFRelease(font);
    return ASPF_DW_OK;
}

int32_t aspf_dw_get_design_glyph_metrics(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint16_t *gids,
    uint32_t count,
    uint32_t is_sideways,
    AspfDwGlyphMetrics *out_metrics
) {
    if (count > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    if (count == 0u) {
        return ASPF_DW_OK;
    }
    if (gids == NULL || out_metrics == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, 1000.0);
    if (font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    unsigned int upem = CTFontGetUnitsPerEm(font);
    if (upem == 0u) upem = 2048u;
    double scale = (double)upem / (double)CTFontGetSize(font);
    double asc_du = (double)CTFontGetAscent(font) * scale;
    double desc_du = (double)CTFontGetDescent(font) * scale;
    double line_h_du = asc_du + desc_du;
    CTFontOrientation orient = is_sideways ? kCTFontOrientationVertical : kCTFontOrientationHorizontal;

    CGGlyph *cg = (CGGlyph *)malloc((size_t)count * sizeof(CGGlyph));
    CGSize *adv = (CGSize *)malloc((size_t)count * sizeof(CGSize));
    CGRect *rects = (CGRect *)malloc((size_t)count * sizeof(CGRect));
    if (cg == NULL || adv == NULL || rects == NULL) {
        free(cg);
        free(adv);
        free(rects);
        CFRelease(font);
        return ASPF_DW_ERR_NOMEM;
    }
    for (uint32_t i = 0u; i < count; i++) {
        cg[i] = (CGGlyph)gids[i];
    }
    (void)CTFontGetAdvancesForGlyphs(font, orient, cg, adv, (CFIndex)count);
    (void)CTFontGetBoundingRectsForGlyphs(font, orient, cg, rects, (CFIndex)count);
    for (uint32_t i = 0u; i < count; i++) {
        double aw_d = (is_sideways ? adv[i].height : adv[i].width) * scale;
        if (aw_d < 0.0) aw_d = -aw_d;
        uint32_t aw = (uint32_t)aspf_dw_priv_clamp_i32(aw_d);
        CGRect r = rects[i];
        int32_t lsb = aspf_dw_priv_clamp_i32(r.origin.x * scale);
        int32_t bbox_w = aspf_dw_priv_clamp_i32(r.size.width * scale);
        int32_t rsb = (int32_t)aw - lsb - bbox_w;
        int32_t vert_origin_y = aspf_dw_priv_clamp_i32(asc_du);
        uint32_t ah = (uint32_t)(line_h_du > 0.0 ? aspf_dw_priv_clamp_i32(line_h_du) : (int32_t)upem);
        int32_t bbox_top = aspf_dw_priv_clamp_i32((r.origin.y + r.size.height) * scale);
        int32_t bbox_bot = aspf_dw_priv_clamp_i32(r.origin.y * scale);
        int32_t tsb = vert_origin_y - bbox_top;
        int32_t bsb = (int32_t)ah - tsb - (bbox_top - bbox_bot);
        out_metrics[i].left_side_bearing = lsb;
        out_metrics[i].advance_width = aw;
        out_metrics[i].right_side_bearing = rsb;
        out_metrics[i].top_side_bearing = tsb;
        out_metrics[i].advance_height = ah;
        out_metrics[i].bottom_side_bearing = bsb;
        out_metrics[i].vertical_origin_y = vert_origin_y;
    }
    free(cg);
    free(adv);
    free(rects);
    CFRelease(font);
    return ASPF_DW_OK;
}

int32_t aspf_dw_get_font_table(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    uint32_t dw_tag,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint32_t *out_len,
    uint32_t *out_exists
) {
    if (out_len == NULL || out_exists == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_len = 0u;
    *out_exists = 0u;
    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, 16.0);
    if (font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    CTFontTableTag be_tag = (CTFontTableTag)dw_bswap32(dw_tag);
    CFDataRef tbl = CTFontCopyTable(font, be_tag, kCTFontTableOptionNoOptions);
    CFRelease(font);
    if (tbl == NULL) {
        return ASPF_DW_OK;
    }
    *out_exists = 1u;
    CFIndex tlen = CFDataGetLength(tbl);
    if (tlen < 0 || (uint64_t)tlen > (uint64_t)UINT32_MAX) {
        CFRelease(tbl);
        return ASPF_DW_ERR_INTERNAL;
    }
    uint32_t needed = (uint32_t)tlen;
    *out_len = needed;
    if (needed == 0u) {
        CFRelease(tbl);
        return ASPF_DW_OK;
    }
    if (out_buf == NULL || out_cap < needed) {
        CFRelease(tbl);
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }
    const UInt8 *ptr = CFDataGetBytePtr(tbl);
    if (ptr == NULL) {
        CFRelease(tbl);
        return ASPF_DW_ERR_INTERNAL;
    }
    memcpy(out_buf, ptr, (size_t)needed);
    CFRelease(tbl);
    return ASPF_DW_OK;
}

typedef struct DwPathCtx {
    AspfDwOutlineCmd *cmds;
    uint32_t max_cmds;
    uint32_t count;
    float ox;
    float oy;
    float cur_x;
    float cur_y;
    float start_x;
    float start_y;
    int in_figure;
} DwPathCtx;

static void dw_path_emit(DwPathCtx *ctx, AspfDwOutlineCmd cmd) {
    if (ctx->cmds != NULL && ctx->count < ctx->max_cmds) {
        ctx->cmds[ctx->count] = cmd;
    }
    if (ctx->count < UINT32_MAX) {
        ctx->count += 1u;
    }
}

static void dw_path_close_open(DwPathCtx *ctx, uint32_t closed) {
    if (!ctx->in_figure) {
        return;
    }
    AspfDwOutlineCmd cmd;
    memset(&cmd, 0, sizeof(cmd));
    cmd.op = closed ? ASPF_DW_OUTLINE_END_CLOSED : ASPF_DW_OUTLINE_END_OPEN;
    dw_path_emit(ctx, cmd);
    ctx->in_figure = 0;
}

static void dw_path_applier(void *info, const CGPathElement *el) {
    DwPathCtx *ctx = (DwPathCtx *)info;
    AspfDwOutlineCmd cmd;
    memset(&cmd, 0, sizeof(cmd));
    switch (el->type) {
        case kCGPathElementMoveToPoint: {
            dw_path_close_open(ctx, 0u);
            float x = ctx->ox + (float)el->points[0].x;
            float y = ctx->oy - (float)el->points[0].y;
            cmd.op = ASPF_DW_OUTLINE_BEGIN_FIGURE;
            cmd.x1 = x;
            cmd.y1 = y;
            dw_path_emit(ctx, cmd);
            ctx->cur_x = x;
            ctx->cur_y = y;
            ctx->start_x = x;
            ctx->start_y = y;
            ctx->in_figure = 1;
            break;
        }
        case kCGPathElementAddLineToPoint: {
            float x = ctx->ox + (float)el->points[0].x;
            float y = ctx->oy - (float)el->points[0].y;
            if (!ctx->in_figure) {
                cmd.op = ASPF_DW_OUTLINE_BEGIN_FIGURE;
                cmd.x1 = x;
                cmd.y1 = y;
                dw_path_emit(ctx, cmd);
                ctx->start_x = x;
                ctx->start_y = y;
                ctx->in_figure = 1;
            } else {
                cmd.op = ASPF_DW_OUTLINE_LINE_TO;
                cmd.x1 = x;
                cmd.y1 = y;
                dw_path_emit(ctx, cmd);
            }
            ctx->cur_x = x;
            ctx->cur_y = y;
            break;
        }
        case kCGPathElementAddQuadCurveToPoint: {
            float qx = ctx->ox + (float)el->points[0].x;
            float qy = ctx->oy - (float)el->points[0].y;
            float px = ctx->ox + (float)el->points[1].x;
            float py = ctx->oy - (float)el->points[1].y;
            float p0x = ctx->cur_x;
            float p0y = ctx->cur_y;
            cmd.op = ASPF_DW_OUTLINE_CUBIC_TO;
            cmd.x1 = p0x + (2.0f / 3.0f) * (qx - p0x);
            cmd.y1 = p0y + (2.0f / 3.0f) * (qy - p0y);
            cmd.x2 = px + (2.0f / 3.0f) * (qx - px);
            cmd.y2 = py + (2.0f / 3.0f) * (qy - py);
            cmd.x3 = px;
            cmd.y3 = py;
            dw_path_emit(ctx, cmd);
            ctx->cur_x = px;
            ctx->cur_y = py;
            break;
        }
        case kCGPathElementAddCurveToPoint: {
            cmd.op = ASPF_DW_OUTLINE_CUBIC_TO;
            cmd.x1 = ctx->ox + (float)el->points[0].x;
            cmd.y1 = ctx->oy - (float)el->points[0].y;
            cmd.x2 = ctx->ox + (float)el->points[1].x;
            cmd.y2 = ctx->oy - (float)el->points[1].y;
            cmd.x3 = ctx->ox + (float)el->points[2].x;
            cmd.y3 = ctx->oy - (float)el->points[2].y;
            dw_path_emit(ctx, cmd);
            ctx->cur_x = cmd.x3;
            ctx->cur_y = cmd.y3;
            break;
        }
        case kCGPathElementCloseSubpath: {
            dw_path_close_open(ctx, 1u);
            ctx->cur_x = ctx->start_x;
            ctx->cur_y = ctx->start_y;
            break;
        }
        default:
            break;
    }
}

int32_t aspf_dw_get_glyph_run_outline(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    float em_size,
    const uint16_t *gids,
    const float *advances,
    const float *offsets_xy,
    uint32_t count,
    uint32_t flags,
    AspfDwOutlineCmd *out_cmds,
    uint32_t max_cmds,
    uint32_t *out_count
) {
    if (out_count == NULL || count > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_count = 0u;
    if (count == 0u || em_size <= 0.0f || !isfinite((double)em_size)) {
        return ASPF_DW_OK;
    }
    if (gids == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, (CGFloat)em_size);
    if (font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    int has_adv = (flags & 1u) != 0u && advances != NULL;
    int has_off = (flags & 2u) != 0u && offsets_xy != NULL;
    int is_rtl = (flags & 8u) != 0u;
    DwPathCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.cmds = out_cmds;
    ctx.max_cmds = max_cmds;

    float pen_x = 0.0f;
    for (uint32_t i = 0u; i < count; i++) {
        CGGlyph gid = (CGGlyph)gids[i];
        float adv = 0.0f;
        if (has_adv) {
            adv = advances[i];
        } else {
            CGSize sz = { 0.0, 0.0 };
            (void)CTFontGetAdvancesForGlyphs(font, kCTFontOrientationHorizontal, &gid, &sz, 1);
            adv = (float)sz.width;
        }
        float off_adv = has_off ? offsets_xy[i * 2u] : 0.0f;
        float off_asc = has_off ? offsets_xy[i * 2u + 1u] : 0.0f;
        if (is_rtl) {
            pen_x -= adv;
        }
        ctx.ox = pen_x + (is_rtl ? -off_adv : off_adv);
        ctx.oy = -off_asc;
        ctx.in_figure = 0;
        CGPathRef path = CTFontCreatePathForGlyph(font, gid, NULL);
        if (path != NULL) {
            CGPathApply(path, &ctx, dw_path_applier);
            dw_path_close_open(&ctx, 1u);
            CGPathRelease(path);
        }
        if (!is_rtl) {
            pen_x += adv;
        }
    }
    CFRelease(font);
    *out_count = ctx.count;
    if (out_cmds == NULL || max_cmds < ctx.count) {
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }
    return ASPF_DW_OK;
}


#else /* !__APPLE__ */

int32_t aspf_dw_enum_families(uint8_t *o, uint32_t c, uint32_t *l, uint32_t *n) {
    if (l) *l = 0u;
    if (n) *n = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_enum_family_faces(const uint8_t *f, uint32_t fl, uint32_t ui, AspfDwFaceDesc *o, uint32_t m, uint32_t *n) {
    if (n) *n = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_probe_font_data(const uint8_t *d, uint32_t dl, uint32_t *fc, uint32_t *ft, uint32_t *fat, uint32_t *sup) {
    if (fc) *fc = 0u;
    if (ft) *ft = ASPF_DW_FILE_TYPE_UNKNOWN;
    if (fat) *fat = ASPF_DW_FACE_TYPE_UNKNOWN;
    if (sup) *sup = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_get_font_info(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, AspfDwFontMetrics *m, AspfDwFontInfo *i) {
    if (m) memset(m, 0, sizeof(*m));
    if (i) memset(i, 0, sizeof(*i));
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_get_glyph_indices(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, const uint32_t *cp, uint32_t n, uint16_t *o) {
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_get_design_glyph_metrics(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, const uint16_t *g, uint32_t n, uint32_t sw, AspfDwGlyphMetrics *o) {
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_get_font_table(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, uint32_t t, uint8_t *o, uint32_t c, uint32_t *l, uint32_t *e) {
    if (l) *l = 0u;
    if (e) *e = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_get_glyph_run_outline(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, float em, const uint16_t *g, const float *a, const float *ox, uint32_t n, uint32_t fl, AspfDwOutlineCmd *o, uint32_t m, uint32_t *oc) {
    if (oc) *oc = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

#endif
