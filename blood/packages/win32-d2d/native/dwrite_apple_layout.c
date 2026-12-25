/*
 * Clean-room MIT/Apache-2.0 Apple CoreText / CoreGraphics shaping, text
 * layout, and glyph-run rasterization helpers for `win32_d2d`.
 */

#include "dwrite_internal.h"

#include <math.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__) && !defined(ASPF_DW_FORCE_STUB)

int32_t aspf_dw_shape_run(
    const AspfDwFontSpec *spec,
    const uint8_t *data,
    uint32_t data_len,
    const uint16_t *utf16,
    uint32_t utf16_len,
    float em_size,
    uint32_t flags,
    const uint8_t *locale_utf8,
    uint32_t locale_len,
    uint16_t *out_cluster_map,
    uint16_t *out_gids,
    float *out_advances,
    float *out_offsets_xy,
    uint16_t *out_glyph_flags,
    uint32_t max_glyphs,
    uint32_t *out_glyph_count
) {
    if (out_glyph_count == NULL || utf16_len > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    *out_glyph_count = 0u;
    if (utf16_len == 0u) {
        return ASPF_DW_OK;
    }
    if (utf16 == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    CGFloat sz = (em_size > 0.0f && isfinite((double)em_size)) ? (CGFloat)em_size : 16.0;
    CTFontRef raw_font = aspf_dw_priv_open_font(spec, data, data_len, sz);
    if (raw_font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    CTFontRef font = aspf_dw_priv_disable_fallback(raw_font);
    CFRelease(raw_font);

    CFStringRef cf_str = CFStringCreateWithCharacters(
        kCFAllocatorDefault, (const UniChar *)utf16, (CFIndex)utf16_len
    );
    if (cf_str == NULL) {
        CFRelease(font);
        return ASPF_DW_ERR_NOMEM;
    }
    CFMutableDictionaryRef attrs = CFDictionaryCreateMutable(
        kCFAllocatorDefault, 4, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks
    );
    CFDictionarySetValue(attrs, kCTFontAttributeName, font);
    if (locale_utf8 != NULL && locale_len > 0u) {
        CFStringRef loc = aspf_dw_priv_make_cfstr(locale_utf8, locale_len);
        if (loc != NULL) {
            CFDictionarySetValue(attrs, kCTLanguageAttributeName, loc);
            CFRelease(loc);
        }
    }
    int is_rtl = (flags & 1u) != 0u;
    int is_sideways = (flags & 2u) != 0u;
    if (is_rtl) {
        int8_t wd_val = (int8_t)(kCTWritingDirectionRightToLeft | kCTWritingDirectionOverride);
        CFNumberRef wd_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt8Type, &wd_val);
        const void *wv = wd_num;
        CFArrayRef wd_arr = CFArrayCreate(kCFAllocatorDefault, &wv, 1, &kCFTypeArrayCallBacks);
        CFDictionarySetValue(attrs, kCTWritingDirectionAttributeName, wd_arr);
        CFRelease(wd_arr);
        CFRelease(wd_num);
    }
    if (is_sideways) {
        CFDictionarySetValue(attrs, kCTVerticalFormsAttributeName, kCFBooleanTrue);
    }
    CFAttributedStringRef astr = CFAttributedStringCreate(kCFAllocatorDefault, cf_str, attrs);
    CFRelease(attrs);
    CFRelease(cf_str);
    CTLineRef line = (astr != NULL) ? CTLineCreateWithAttributedString(astr) : NULL;
    if (astr != NULL) CFRelease(astr);
    if (line == NULL) {
        CFRelease(font);
        return ASPF_DW_ERR_INTERNAL;
    }

    CFArrayRef runs = CTLineGetGlyphRuns(line);
    CFIndex run_cnt = (runs != NULL) ? CFArrayGetCount(runs) : 0;
    uint32_t total_glyphs = 0u;
    for (CFIndex r = 0; r < run_cnt; r++) {
        CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, r);
        CFIndex gc = CTRunGetGlyphCount(run);
        if (gc > 0) total_glyphs += (uint32_t)gc;
    }
    *out_glyph_count = total_glyphs;
    if (max_glyphs < total_glyphs || out_gids == NULL) {
        CFRelease(line);
        CFRelease(font);
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }

    uint32_t *g_str = (uint32_t *)malloc((size_t)(total_glyphs > 0u ? total_glyphs : 1u) * sizeof(uint32_t));
    if (g_str == NULL) {
        CFRelease(line);
        CFRelease(font);
        return ASPF_DW_ERR_NOMEM;
    }
    uint32_t cursor = 0u;
    for (CFIndex r = 0; r < run_cnt; r++) {
        CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, r);
        CFIndex gc = CTRunGetGlyphCount(run);
        if (gc <= 0) continue;
        CTRunStatus st = CTRunGetStatus(run);
        int run_rtl = (st & kCTRunStatusRightToLeft) != 0u;
        CGGlyph *cg = (CGGlyph *)malloc((size_t)gc * sizeof(CGGlyph));
        CGSize *adv = (CGSize *)malloc((size_t)gc * sizeof(CGSize));
        CGPoint *pos = (CGPoint *)malloc((size_t)gc * sizeof(CGPoint));
        CFIndex *sidx = (CFIndex *)malloc((size_t)gc * sizeof(CFIndex));
        if (!cg || !adv || !pos || !sidx) {
            free(cg); free(adv); free(pos); free(sidx);
            free(g_str);
            CFRelease(line);
            CFRelease(font);
            return ASPF_DW_ERR_NOMEM;
        }
        CTRunGetGlyphs(run, CFRangeMake(0, gc), cg);
        CTRunGetAdvances(run, CFRangeMake(0, gc), adv);
        CTRunGetPositions(run, CFRangeMake(0, gc), pos);
        CTRunGetStringIndices(run, CFRangeMake(0, gc), sidx);

        /* DirectWrite expects logical glyph order (reverse visual order for RTL runs). */
        double expected_x = (double)pos[0].x;
        double *rel_ox = (double *)malloc((size_t)gc * sizeof(double));
        if (rel_ox == NULL) {
            free(cg); free(adv); free(pos); free(sidx);
            free(g_str);
            CFRelease(line);
            CFRelease(font);
            return ASPF_DW_ERR_NOMEM;
        }
        for (CFIndex j = 0; j < gc; j++) {
            rel_ox[j] = (double)pos[j].x - expected_x;
            expected_x += (double)adv[j].width;
        }
        for (CFIndex j = 0; j < gc; j++) {
            CFIndex src_j = run_rtl ? (gc - 1 - j) : j;
            uint32_t si = (sidx[src_j] >= 0 && (uint32_t)sidx[src_j] < utf16_len)
                ? (uint32_t)sidx[src_j] : 0u;
            out_gids[cursor] = (uint16_t)cg[src_j];
            if (out_advances != NULL) {
                float a = (float)adv[src_j].width;
                if (em_size <= 0.0f) a = 0.0f;
                out_advances[cursor] = a;
            }
            if (out_offsets_xy != NULL) {
                float ox = (float)rel_ox[src_j];
                float oy = (float)pos[src_j].y;
                if (em_size <= 0.0f) { ox = 0.0f; oy = 0.0f; }
                out_offsets_xy[cursor * 2u] = ox;
                out_offsets_xy[cursor * 2u + 1u] = oy;
            }
            g_str[cursor] = si;
            if (out_glyph_flags != NULL) {
                uint16_t gf = 0u;
                if (adv[src_j].width == 0.0) gf |= ASPF_DW_GLYPH_ZERO_WIDTH;
                if (cursor == 0u || g_str[cursor - 1u] != si) gf |= ASPF_DW_GLYPH_CLUSTER_START;
                out_glyph_flags[cursor] = gf;
            }
            cursor += 1u;
        }
        free(rel_ox);
        free(cg); free(adv); free(pos); free(sidx);
    }

    /* Populate UTF-16 clusterMap monotonically from glyph string indices. */
    if (out_cluster_map != NULL) {
        for (uint32_t u = 0u; u < utf16_len; u++) {
            out_cluster_map[u] = 0xFFFFu;
        }
        for (uint32_t g = 0u; g < total_glyphs; g++) {
            uint32_t si = g_str[g];
            if (si < utf16_len && out_cluster_map[si] == 0xFFFFu) {
                out_cluster_map[si] = (uint16_t)(g & 0xFFFFu);
            }
        }
        uint16_t last = 0u;
        for (uint32_t u = 0u; u < utf16_len; u++) {
            if (out_cluster_map[u] == 0xFFFFu) {
                out_cluster_map[u] = last;
            } else {
                last = out_cluster_map[u];
            }
        }
    }

    free(g_str);
    CFRelease(line);
    CFRelease(font);
    return ASPF_DW_OK;
}

static uint32_t dw_count_trailing_ws(const uint16_t *u, uint32_t start, uint32_t body_len) {
    uint32_t tw = 0u;
    while (tw < body_len) {
        uint16_t ch = u[start + body_len - 1u - tw];
        if (ch == 0x0020u || ch == 0x0009u) {
            tw += 1u;
        } else {
            break;
        }
    }
    return tw;
}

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
) {
    if (params == NULL || io_counts == NULL || utf16_len > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    if (utf16_len > 0u && utf16 == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    CGFloat base_sz = (params->em_size > 0.0f && isfinite((double)params->em_size))
        ? (CGFloat)params->em_size : 16.0;
    CTFontRef base_font = aspf_dw_priv_open_font(spec, data, data_len, base_sz);
    if (base_font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }
    float base_asc = (float)CTFontGetAscent(base_font);
    float base_desc = (float)CTFontGetDescent(base_font);
    float base_lead = (float)CTFontGetLeading(base_font);

    /* Create custom tag key so each CTRun carries its originating span index. */
    CFStringRef span_key = CFSTR("aspf.dw.spanIndex");

    /* Build reusable per-span fonts. */
    uint32_t sc = (spans != NULL) ? params->span_count : 0u;
    if (sc > 4096u) sc = 4096u;
    CTFontRef *span_fonts = NULL;
    if (sc > 0u) {
        span_fonts = (CTFontRef *)calloc((size_t)sc, sizeof(CTFontRef));
        if (span_fonts == NULL) {
            CFRelease(base_font);
            return ASPF_DW_ERR_NOMEM;
        }
        for (uint32_t i = 0u; i < sc; i++) {
            AspfDwFontSpec ss;
            if (spec != NULL) {
                ss = *spec;
            } else {
                memset(&ss, 0, sizeof(ss));
                ss.weight = 400u;
                ss.stretch = 5u;
            }
            if (spans[i].family_len > 0u && span_families_utf8 != NULL &&
                (uint64_t)spans[i].family_off + (uint64_t)spans[i].family_len <= (uint64_t)span_families_len) {
                uint32_t fl = spans[i].family_len;
                if (fl > sizeof(ss.family)) fl = (uint32_t)sizeof(ss.family);
                memcpy(ss.family, span_families_utf8 + spans[i].family_off, (size_t)fl);
                ss.family_len = fl;
                ss.flags &= ~(ASPF_DW_SPEC_FROM_DATA | ASPF_DW_SPEC_SYSTEM_UI);
            }
            if (spans[i].weight != 0u) ss.weight = spans[i].weight;
            if (spans[i].stretch != 0u) ss.stretch = spans[i].stretch;
            if (spans[i].style != 0xFFFFFFFFu) ss.style = spans[i].style;
            CGFloat fsz = (spans[i].em_size > 0.0f && isfinite((double)spans[i].em_size))
                ? (CGFloat)spans[i].em_size : base_sz;
            int same_data = (ss.flags & ASPF_DW_SPEC_FROM_DATA) != 0u;
            span_fonts[i] = aspf_dw_priv_open_font(&ss, same_data ? data : NULL, same_data ? data_len : 0u, fsz);
            if (span_fonts[i] == NULL) {
                span_fonts[i] = (CTFontRef)CFRetain(base_font);
            }
        }
    }

    uint32_t l_cnt = 0u;
    uint32_t r_cnt = 0u;
    uint32_t g_cnt = 0u;
    int is_rtl = (params->flags & ASPF_DW_LAYOUT_RTL) != 0u;
    double max_w = (double)params->max_width;
    int no_wrap = (params->word_wrapping == ASPF_DW_WRAP_NO_WRAP) || !isfinite(max_w);
    int char_wrap = (params->word_wrapping == ASPF_DW_WRAP_CHARACTER);
    int whole_word = (params->word_wrapping == ASPF_DW_WRAP_WHOLE_WORD);

    /* Walk hard-newline-delimited paragraphs; always emit at least one line. */
    uint32_t pos = 0u;
    int need_trailing_empty = (utf16_len == 0u);
    while (pos < utf16_len || need_trailing_empty) {
        if (pos >= utf16_len) {
            need_trailing_empty = 0;
            if (out_lines != NULL && l_cnt < io_counts->max_lines) {
                AspfDwLayoutLine *ln = &out_lines[l_cnt];
                memset(ln, 0, sizeof(*ln));
                ln->start_u16 = pos;
                ln->ascent = base_asc;
                ln->descent = base_desc;
                ln->leading = base_lead;
            }
            l_cnt += 1u;
            break;
        }
        uint32_t p_start = pos;
        while (pos < utf16_len && utf16[pos] != 0x000Au && utf16[pos] != 0x000Du) {
            pos += 1u;
        }
        uint32_t p_body = pos - p_start;
        uint32_t nl = 0u;
        if (pos < utf16_len) {
            if (utf16[pos] == 0x000Du && pos + 1u < utf16_len && utf16[pos + 1u] == 0x000Au) {
                nl = 2u;
            } else {
                nl = 1u;
            }
            pos += nl;
            if (pos == utf16_len) {
                need_trailing_empty = 1;
            }
        }
        if (p_body == 0u) {
            if (out_lines != NULL && l_cnt < io_counts->max_lines) {
                AspfDwLayoutLine *ln = &out_lines[l_cnt];
                memset(ln, 0, sizeof(*ln));
                ln->start_u16 = p_start;
                ln->len_u16 = nl;
                ln->newline_u16 = nl;
                ln->ascent = base_asc;
                ln->descent = base_desc;
                ln->leading = base_lead;
            }
            l_cnt += 1u;
            continue;
        }

        CFStringRef pstr = CFStringCreateWithCharacters(
            kCFAllocatorDefault, (const UniChar *)(utf16 + p_start), (CFIndex)p_body
        );
        CFMutableAttributedStringRef mas = CFAttributedStringCreateMutable(kCFAllocatorDefault, (CFIndex)p_body);
        CFAttributedStringReplaceString(mas, CFRangeMake(0, 0), pstr);
        CFRelease(pstr);
        CFRange full_r = CFRangeMake(0, (CFIndex)p_body);
        CFAttributedStringSetAttribute(mas, full_r, kCTFontAttributeName, base_font);
        if (is_rtl) {
            CTWritingDirection wd = kCTWritingDirectionRightToLeft;
            CTParagraphStyleSetting set = { kCTParagraphStyleSpecifierBaseWritingDirection, sizeof(wd), &wd };
            CTParagraphStyleRef ps = CTParagraphStyleCreate(&set, 1);
            if (ps != NULL) {
                CFAttributedStringSetAttribute(mas, full_r, kCTParagraphStyleAttributeName, ps);
                CFRelease(ps);
            }
        }
        for (uint32_t si = 0u; si < sc; si++) {
            uint32_t s0 = spans[si].start_u16;
            uint32_t s1 = s0 + spans[si].len_u16;
            if (s1 < s0) s1 = utf16_len;
            uint32_t a = (s0 > p_start) ? s0 : p_start;
            uint32_t b = (s1 < p_start + p_body) ? s1 : (p_start + p_body);
            if (a < b) {
                CFRange sr = CFRangeMake((CFIndex)(a - p_start), (CFIndex)(b - a));
                CFAttributedStringSetAttribute(mas, sr, kCTFontAttributeName, span_fonts[si]);
                int64_t idx_val = (int64_t)si;
                CFNumberRef idx_num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt64Type, &idx_val);
                CFAttributedStringSetAttribute(mas, sr, span_key, idx_num);
                CFRelease(idx_num);
            }
        }

        CTTypesetterRef ts = CTTypesetterCreateWithAttributedString(mas);
        CFRelease(mas);
        if (ts == NULL) {
            continue;
        }
        CFIndex loff = 0;
        while (loff < (CFIndex)p_body) {
            CFIndex take = (CFIndex)p_body - loff;
            if (!no_wrap) {
                double w_lim = (max_w > 0.0) ? max_w : 0.0;
                if (char_wrap) {
                    take = CTTypesetterSuggestClusterBreak(ts, loff, w_lim);
                } else {
                    take = CTTypesetterSuggestLineBreak(ts, loff, w_lim);
                    if (whole_word && loff + take < (CFIndex)p_body) {
                        uint16_t prev_c = utf16[p_start + (uint32_t)(loff + take - 1)];
                        uint16_t next_c = utf16[p_start + (uint32_t)(loff + take)];
                        if (prev_c != ' ' && prev_c != '\t' && next_c != ' ' && next_c != '\t') {
                            /* Extend to end of the current unbroken word. */
                            CFIndex ext = loff + take;
                            while (ext < (CFIndex)p_body &&
                                   utf16[p_start + (uint32_t)ext] != ' ' &&
                                   utf16[p_start + (uint32_t)ext] != '\t') {
                                ext += 1;
                            }
                            take = ext - loff;
                        }
                    }
                }
                if (take <= 0) take = 1;
                if (loff + take > (CFIndex)p_body) take = (CFIndex)p_body - loff;
            }
            int is_last_in_para = (loff + take == (CFIndex)p_body);
            CTLineRef line = CTTypesetterCreateLine(ts, CFRangeMake(loff, take));
            CGFloat l_asc = base_asc, l_desc = base_desc, l_lead = base_lead;
            double full_w = 0.0;
            double trail_w = 0.0;
            uint32_t line_runs = 0u;
            if (line != NULL) {
                full_w = CTLineGetTypographicBounds(line, &l_asc, &l_desc, &l_lead);
                trail_w = CTLineGetTrailingWhitespaceWidth(line);
                CFArrayRef runs = CTLineGetGlyphRuns(line);
                CFIndex rnum = (runs != NULL) ? CFArrayGetCount(runs) : 0;
                for (CFIndex ri = 0; ri < rnum; ri++) {
                    CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, ri);
                    CFIndex gc = CTRunGetGlyphCount(run);
                    if (gc <= 0) continue;
                    CFRange rr = CTRunGetStringRange(run);
                    CTRunStatus rst = CTRunGetStatus(run);
                    uint32_t bidi = (rst & kCTRunStatusRightToLeft) ? 1u : 0u;
                    CFDictionaryRef rattrs = CTRunGetAttributes(run);
                    uint32_t span_idx = 0xFFFFFFFFu;
                    float run_em = (float)base_sz;
                    if (rattrs != NULL) {
                        CFNumberRef sn = (CFNumberRef)CFDictionaryGetValue(rattrs, span_key);
                        if (sn != NULL) {
                            int64_t sv = -1;
                            if (CFNumberGetValue(sn, kCFNumberSInt64Type, &sv) && sv >= 0) {
                                span_idx = (uint32_t)sv;
                            }
                        }
                        CTFontRef rf = (CTFontRef)CFDictionaryGetValue(rattrs, kCTFontAttributeName);
                        if (rf != NULL) {
                            run_em = (float)CTFontGetSize(rf);
                        }
                    }
                    double rw = CTRunGetTypographicBounds(run, CFRangeMake(0, gc), NULL, NULL, NULL);
                    CGGlyph *cg = (CGGlyph *)malloc((size_t)gc * sizeof(CGGlyph));
                    CGSize *adv = (CGSize *)malloc((size_t)gc * sizeof(CGSize));
                    CGPoint *gp = (CGPoint *)malloc((size_t)gc * sizeof(CGPoint));
                    CFIndex *sidx = (CFIndex *)malloc((size_t)gc * sizeof(CFIndex));
                    float x_orig = 0.0f;
                    uint32_t g_start = g_cnt;
                    if (cg && adv && gp && sidx) {
                        CTRunGetGlyphs(run, CFRangeMake(0, gc), cg);
                        CTRunGetAdvances(run, CFRangeMake(0, gc), adv);
                        CTRunGetPositions(run, CFRangeMake(0, gc), gp);
                        CTRunGetStringIndices(run, CFRangeMake(0, gc), sidx);
                        x_orig = (float)gp[0].x;
                        double exp_x = (double)gp[0].x;
                        for (CFIndex j = 0; j < gc; j++) {
                            if (g_cnt < io_counts->max_glyphs) {
                                if (out_gids) out_gids[g_cnt] = (uint16_t)cg[j];
                                if (out_advances) out_advances[g_cnt] = (float)adv[j].width;
                                if (out_offsets_xy) {
                                    out_offsets_xy[g_cnt * 2u] = (float)((double)gp[j].x - exp_x);
                                    out_offsets_xy[g_cnt * 2u + 1u] = (float)gp[j].y;
                                }
                                if (out_str_indices) {
                                    uint32_t si_abs = p_start + (sidx[j] >= 0 ? (uint32_t)sidx[j] : 0u);
                                    out_str_indices[g_cnt] = si_abs;
                                }
                            }
                            exp_x += (double)adv[j].width;
                            g_cnt += 1u;
                        }
                    } else {
                        g_cnt += (uint32_t)gc;
                    }
                    free(cg); free(adv); free(gp); free(sidx);
                    if (out_runs != NULL && r_cnt < io_counts->max_runs) {
                        AspfDwLayoutRun *dr = &out_runs[r_cnt];
                        dr->line_index = l_cnt;
                        dr->span_index = span_idx;
                        dr->str_start_u16 = p_start + (rr.location >= 0 ? (uint32_t)rr.location : 0u);
                        dr->str_len_u16 = rr.length > 0 ? (uint32_t)rr.length : 0u;
                        dr->glyph_start = g_start;
                        dr->glyph_count = (uint32_t)gc;
                        dr->bidi_level = bidi;
                        dr->x_origin = x_orig;
                        dr->width = (float)rw;
                        dr->em_size = run_em;
                    }
                    r_cnt += 1u;
                    line_runs += 1u;
                }
                CFRelease(line);
            }
            if (l_asc <= 0.0) l_asc = base_asc;
            if (l_desc <= 0.0) l_desc = base_desc;
            uint32_t body_u = (uint32_t)take;
            uint32_t line_nl = is_last_in_para ? nl : 0u;
            uint32_t tw_u = dw_count_trailing_ws(utf16, p_start + (uint32_t)loff, body_u);
            double w_no_ws = full_w - trail_w;
            if (w_no_ws < 0.0) w_no_ws = 0.0;
            if (out_lines != NULL && l_cnt < io_counts->max_lines) {
                AspfDwLayoutLine *ln = &out_lines[l_cnt];
                ln->start_u16 = p_start + (uint32_t)loff;
                ln->len_u16 = body_u + line_nl;
                ln->trailing_ws_u16 = tw_u + line_nl;
                ln->newline_u16 = line_nl;
                ln->width = (float)w_no_ws;
                ln->width_with_ws = (float)full_w;
                ln->ascent = (float)l_asc;
                ln->descent = (float)l_desc;
                ln->leading = (float)l_lead;
                ln->run_count = line_runs;
            }
            l_cnt += 1u;
            loff += take;
        }
        CFRelease(ts);
    }

    if (span_fonts != NULL) {
        for (uint32_t i = 0u; i < sc; i++) {
            if (span_fonts[i] != NULL) CFRelease(span_fonts[i]);
        }
        free(span_fonts);
    }
    CFRelease(base_font);

    io_counts->line_count = l_cnt;
    io_counts->run_count = r_cnt;
    io_counts->glyph_count = g_cnt;
    if (l_cnt > io_counts->max_lines || r_cnt > io_counts->max_runs || g_cnt > io_counts->max_glyphs ||
        (l_cnt > 0u && out_lines == NULL) || (r_cnt > 0u && out_runs == NULL) ||
        (g_cnt > 0u && out_gids == NULL)) {
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }
    return ASPF_DW_OK;
}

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
) {
    if (params == NULL || out_rect4 == NULL || out_len == NULL) {
        return ASPF_DW_ERR_INVALID;
    }
    out_rect4[0] = out_rect4[1] = out_rect4[2] = out_rect4[3] = 0;
    *out_len = 0u;
    if (params->glyph_count == 0u || params->em_size <= 0.0f ||
        !isfinite((double)params->em_size) || params->pixels_per_dip <= 0.0f ||
        !isfinite((double)params->pixels_per_dip)) {
        return ASPF_DW_OK;
    }
    if (gids == NULL || params->glyph_count > ASPF_DW_MAX_UNITS) {
        return ASPF_DW_ERR_INVALID;
    }
    uint32_t count = params->glyph_count;
    int has_adv = (params->flags & 1u) != 0u && advances != NULL;
    int has_off = (params->flags & 2u) != 0u && offsets_xy != NULL;
    int is_rtl = (params->flags & 8u) != 0u;
    int has_clip = (params->flags & 16u) != 0u && clip_rect4 != NULL;

    double ppd = (double)params->pixels_per_dip;
    CGFloat px_size = (CGFloat)((double)params->em_size * ppd);
    if (px_size <= 0.0 || !isfinite((double)px_size)) {
        return ASPF_DW_OK;
    }
    CTFontRef font = aspf_dw_priv_open_font(spec, data, data_len, px_size);
    if (font == NULL) {
        return ASPF_DW_ERR_NOT_FOUND;
    }

    CGGlyph *cg = (CGGlyph *)malloc((size_t)count * sizeof(CGGlyph));
    CGSize *adv_px = (CGSize *)malloc((size_t)count * sizeof(CGSize));
    CGRect *rects = (CGRect *)malloc((size_t)count * sizeof(CGRect));
    double *gx = (double *)malloc((size_t)count * sizeof(double));
    double *gy = (double *)malloc((size_t)count * sizeof(double));
    if (!cg || !adv_px || !rects || !gx || !gy) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_ERR_NOMEM;
    }
    for (uint32_t i = 0u; i < count; i++) {
        cg[i] = (CGGlyph)gids[i];
    }
    (void)CTFontGetAdvancesForGlyphs(font, kCTFontOrientationHorizontal, cg, adv_px, (CFIndex)count);
    (void)CTFontGetBoundingRectsForGlyphs(font, kCTFontOrientationHorizontal, cg, rects, (CFIndex)count);

    double m11 = isfinite((double)params->m11) ? (double)params->m11 : 1.0;
    double m22 = isfinite((double)params->m22) ? (double)params->m22 : 1.0;
    double sx = fabs(m11) > 1e-6 ? fabs(m11) : 1.0;
    double sy = fabs(m22) > 1e-6 ? fabs(m22) : 1.0;
    double pen_x = (double)params->baseline_x * ppd;
    double pen_y = (double)params->baseline_y * ppd;

    double min_x = 1e30, min_y = 1e30, max_x = -1e30, max_y = -1e30;
    int any_ink = 0;
    for (uint32_t i = 0u; i < count; i++) {
        double a = has_adv ? ((double)advances[i] * ppd * sx) : ((double)adv_px[i].width * sx);
        double oa = has_off ? ((double)offsets_xy[i * 2u] * ppd * sx) : 0.0;
        double oy = has_off ? ((double)offsets_xy[i * 2u + 1u] * ppd * sy) : 0.0;
        if (is_rtl) pen_x -= a;
        double px = pen_x + (is_rtl ? -oa : oa);
        double py = pen_y - oy;
        gx[i] = px;
        gy[i] = py;
        CGRect r = rects[i];
        if (!CGRectIsEmpty(r) && r.size.width > 0.0 && r.size.height > 0.0) {
            double x0 = px + (double)r.origin.x * sx;
            double x1 = x0 + (double)r.size.width * sx;
            double y0 = py - (double)(r.origin.y + r.size.height) * sy;
            double y1 = py - (double)r.origin.y * sy;
            if (x0 < min_x) min_x = x0;
            if (x1 > max_x) max_x = x1;
            if (y0 < min_y) min_y = y0;
            if (y1 > max_y) max_y = y1;
            any_ink = 1;
        }
        if (!is_rtl) pen_x += a;
    }

    int32_t r_left = 0, r_top = 0, r_right = 0, r_bottom = 0;
    if (any_ink) {
        r_left = aspf_dw_priv_clamp_i32(floor(min_x) - 1.0);
        r_top = aspf_dw_priv_clamp_i32(floor(min_y) - 1.0);
        r_right = aspf_dw_priv_clamp_i32(ceil(max_x) + 1.0);
        r_bottom = aspf_dw_priv_clamp_i32(ceil(max_y) + 1.0);
    }
    out_rect4[0] = r_left;
    out_rect4[1] = r_top;
    out_rect4[2] = r_right;
    out_rect4[3] = r_bottom;

    int32_t t_left = has_clip ? clip_rect4[0] : r_left;
    int32_t t_top = has_clip ? clip_rect4[1] : r_top;
    int32_t t_right = has_clip ? clip_rect4[2] : r_right;
    int32_t t_bottom = has_clip ? clip_rect4[3] : r_bottom;
    if (t_right <= t_left || t_bottom <= t_top) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_OK;
    }
    uint32_t w = (uint32_t)((int64_t)t_right - (int64_t)t_left);
    uint32_t h = (uint32_t)((int64_t)t_bottom - (int64_t)t_top);
    uint32_t bpp = (params->texture_type == ASPF_DW_TEXTURE_CLEARTYPE_3X1) ? 3u : 1u;
    if (w > ASPF_DW_MAX_RASTER_DIM || h > ASPF_DW_MAX_RASTER_DIM) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_ERR_INVALID;
    }
    uint64_t needed = (uint64_t)w * (uint64_t)h * (uint64_t)bpp;
    if (needed > (uint64_t)ASPF_DW_MAX_RASTER_BYTES) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_ERR_NOMEM;
    }
    *out_len = (uint32_t)needed;
    if (out_buf == NULL || out_cap < (uint32_t)needed) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_ERR_BUFFER_TOO_SMALL;
    }

    memset(out_buf, 0, (size_t)needed);
    if (!any_ink) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_OK;
    }

    /* For ClearType 3x1, render at 3x horizontal resolution into grayscale bytes directly
     * laid out as consecutive (R, G, B) subpixel coverage samples per pixel. */
    size_t surf_w = (size_t)w * (size_t)bpp;
    size_t surf_h = (size_t)h;
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceGray();
    CGContextRef ctx = (cs != NULL) ? CGBitmapContextCreate(
        out_buf, surf_w, surf_h, 8, surf_w, cs, (uint32_t)kCGImageAlphaNone
    ) : NULL;
    if (cs != NULL) CGColorSpaceRelease(cs);
    if (ctx == NULL) {
        free(cg); free(adv_px); free(rects); free(gx); free(gy);
        CFRelease(font);
        return ASPF_DW_ERR_INTERNAL;
    }

    int aliased = (params->texture_type == ASPF_DW_TEXTURE_ALIASED_1X1);
    CGContextSetAllowsAntialiasing(ctx, !aliased);
    CGContextSetShouldAntialias(ctx, !aliased);
    CGContextSetAllowsFontSmoothing(ctx, !aliased);
    CGContextSetShouldSmoothFonts(ctx, false);
    CGContextSetAllowsFontSubpixelPositioning(ctx, !aliased);
    CGContextSetShouldSubpixelPositionFonts(ctx, !aliased);
    CGContextSetGrayFillColor(ctx, 1.0, 1.0);
    CGContextScaleCTM(ctx, (CGFloat)bpp * (CGFloat)sx, (CGFloat)sy);
    CGContextSetTextMatrix(ctx, CGAffineTransformIdentity);

    CGPoint *pts = (CGPoint *)malloc((size_t)count * sizeof(CGPoint));
    if (pts != NULL) {
        for (uint32_t i = 0u; i < count; i++) {
            pts[i].x = (CGFloat)((gx[i] - (double)t_left) / sx);
            pts[i].y = (CGFloat)(((double)t_bottom - gy[i]) / sy);
        }
        CTFontDrawGlyphs(font, cg, pts, (CFIndex)count, ctx);
        free(pts);
    }
    CGContextRelease(ctx);

    if (aliased) {
        for (size_t i = 0; i < (size_t)needed; i++) {
            out_buf[i] = (out_buf[i] >= 128u) ? 255u : 0u;
        }
    }

    free(cg); free(adv_px); free(rects); free(gx); free(gy);
    CFRelease(font);
    return ASPF_DW_OK;
}


#else /* !__APPLE__ */

int32_t aspf_dw_shape_run(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, const uint16_t *u, uint32_t ul, float em, uint32_t fl, const uint8_t *loc, uint32_t ll, uint16_t *cm, uint16_t *og, float *oa, float *oo, uint16_t *of, uint32_t mg, uint32_t *oc) {
    if (oc) *oc = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_layout_text(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, const uint16_t *u, uint32_t ul, const AspfDwLayoutParams *p, const AspfDwLayoutSpan *sp, const uint8_t *sf, uint32_t sfl, AspfDwLayoutLine *ol, AspfDwLayoutRun *orun, uint16_t *og, float *oa, float *oo, uint32_t *os, AspfDwLayoutCounts *io) {
    return ASPF_DW_ERR_UNSUPPORTED;
}

int32_t aspf_dw_rasterize_glyph_run(const AspfDwFontSpec *s, const uint8_t *d, uint32_t dl, const AspfDwRasterParams *p, const uint16_t *g, const float *a, const float *ox, const int32_t *cr, int32_t *or4, uint8_t *ob, uint32_t oc, uint32_t *ol) {
    if (ol) *ol = 0u;
    return ASPF_DW_ERR_UNSUPPORTED;
}

#endif
