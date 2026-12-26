// SPDX-License-Identifier: MIT OR Apache-2.0
// Native CoreText / CoreGraphics / CoreFoundation C11 bridge for
// `WAVE_OP_CORETEXT_FONT_OP` (`0x0D09`) and `WAVE_OP_GDIPLUS_DWRITE_OP`
// (`0x1606`) on macOS and iOS.
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "coretext_bridge.h"

#if !defined(__APPLE__)
int32_t aspf_runner_ct_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)subop; (void)a0; (void)a1; (void)a2; (void)a3;
    (void)a4; (void)a5; (void)a6; (void)a7;
    (void)in_buf; (void)in_len; (void)out_buf; (void)out_cap;
    if (rep_u64) { for (int i = 0; i < 6; i++) rep_u64[i] = 0; }
    return ASPF_CT_NOT_SUPPORTED;
}
#else

#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <CoreText/CoreText.h>
#include <TargetConditionals.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#include "coretext_bridge_core.h"

// ---- Subop implementations: GDI32 CoreText (1..18) ----

static int32_t op_gdi_font(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep
) {
    if (subop == 1) { // FONT_PARSE_RESOURCE
        uint32_t *offs = NULL; size_t cnt = 0;
        if (!sfnt_offsets(in_buf, in_len, &offs, &cnt)) return ASPF_CT_INVALID_ARG;
        CFDataRef data = CFDataCreate(NULL, in_buf, (CFIndex)in_len);
        CFArrayRef descs = data ? CTFontManagerCreateFontDescriptorsFromData(data) : NULL;
        if (!descs || (size_t)CFArrayGetCount(descs) != cnt) {
            if (descs) CFRelease(descs);
            if (data) CFRelease(data);
            free(offs); return ASPF_CT_INVALID_ARG;
        }
        CtBuf b = {0}; cb_u32(&b, (uint32_t)cnt);
        for (size_t i = 0; i < cnt; i++) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, (CFIndex)i);
            CTFontRef f = CTFontCreateWithFontDescriptorAndOptions(d, 32.0, NULL, CT_DESC_OPTS);
            if (!f) { b.err = true; break; }
            CFStringRef s0 = CTFontCopyFamilyName(f), s1 = CTFontCopyFullName(f), s2 = CTFontCopyPostScriptName(f);
            size_t l0 = 0, l1 = 0, l2 = 0;
            char *c0 = cfstr_to_utf8(s0, &l0), *c1 = cfstr_to_utf8(s1, &l1), *c2 = cfstr_to_utf8(s2, &l2);
            if (s0) CFRelease(s0); if (s1) CFRelease(s1); if (s2) CFRelease(s2);
            CTFontSymbolicTraits tr = CTFontGetSymbolicTraits(f);
            int32_t wt = (tr & kCTFontTraitBold) ? 700 : 400;
            CFDataRef os2 = CTFontCopyTable(f, 0x4F532F32u, kCTFontTableOptionNoOptions);
            if (os2) {
                if (CFDataGetLength(os2) >= 6) { uint16_t w = be16(CFDataGetBytePtr(os2) + 4); if (w) wt = w; }
                CFRelease(os2);
            }
            CFRelease(f);
            if (!c0 || !c1 || !c2) { free(c0); free(c1); free(c2); b.err = true; break; }
            cb_u32(&b, offs[i]); cb_i32(&b, wt); cb_u8(&b, (tr & kCTFontTraitItalic) ? 1 : 0);
            cb_lp(&b, c0, l0); cb_lp(&b, c1, l1); cb_lp(&b, c2, l2);
            free(c0); free(c1); free(c2);
        }
        free(offs);
        if (b.err) { cb_free(&b); CFRelease(descs); CFRelease(data); return ASPF_CT_INVALID_ARG; }
        rep[4] = b.len;
        if (b.len > out_cap) { cb_free(&b); CFRelease(descs); CFRelease(data); return ASPF_CT_BUFFER_TOO_SMALL; }
        CtResObj *ro = (CtResObj *)calloc(1, sizeof(*ro));
        if (!ro) { cb_free(&b); CFRelease(descs); CFRelease(data); return ASPF_CT_UNAVAILABLE; }
        ro->data = data; ro->descs = descs;
        uint64_t tok = slab_insert(CTAG_RESOURCE, ro);
        if (!tok) { obj_destroy(CTAG_RESOURCE, ro); cb_free(&b); return ASPF_CT_UNAVAILABLE; }
        if (b.len && out_buf) memcpy(out_buf, b.data, b.len);
        cb_free(&b);
        rep[0] = tok; rep[1] = cnt;
        return ASPF_CT_OK;
    }
    if (subop == 2) { slab_remove(a0, CTAG_RESOURCE); return ASPF_CT_OK; }
    if (subop == 3) { // FONT_OPEN_RESOURCE_FACE
        CtResObj *ro = (CtResObj *)slab_retain(a0, CTAG_RESOURCE);
        if (!ro) return ASPF_CT_NOT_FOUND;
        double sz = bits_f64(a2);
        if (!isfinite(sz) || sz < 0.0) { obj_unref(CTAG_RESOURCE, ro); return ASPF_CT_INVALID_ARG; }
        CTFontRef f = NULL;
        if (a1 < (uint64_t)CFArrayGetCount(ro->descs)) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(ro->descs, (CFIndex)a1);
            f = CTFontCreateWithFontDescriptorAndOptions(d, (CGFloat)sz, NULL, CT_DESC_OPTS);
        }
        obj_unref(CTAG_RESOURCE, ro);
        uint64_t fh = slab_put_font(f);
        if (!fh) return ASPF_CT_NOT_FOUND;
        rep[0] = fh; return ASPF_CT_OK;
    }
    if (subop == 4) { // FONT_OPEN_FACE
        CtRd r = {in_buf, in_len, 0}; CtGdiFontReq req;
        if (!parse_gdi_font_req(&r, &req)) return ASPF_CT_INVALID_ARG;
        uint64_t fh = slab_put_font(open_gdi_ctfont(&req));
        if (!fh) return ASPF_CT_NOT_FOUND;
        rep[0] = fh; return ASPF_CT_OK;
    }
    if (subop == 5) { slab_remove(a0, CTAG_FONT); return ASPF_CT_OK; }
    if (subop == 6) { // FONT_FACE_INFO
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        CTFontRef f = fo->font;
        CFStringRef sf = CTFontCopyFamilyName(f), su = CTFontCopyFullName(f);
        CFStringRef ss = CTFontCopyName(f, kCTFontStyleNameKey), sq = CTFontCopyName(f, kCTFontUniqueNameKey);
        size_t lf = 0, lu = 0, ls = 0, lq = 0;
        char *cf = cfstr_to_utf8(sf, &lf), *cu = cfstr_to_utf8(su, &lu);
        char *cs = ss ? cfstr_to_utf8(ss, &ls) : NULL, *cq = sq ? cfstr_to_utf8(sq, &lq) : NULL;
        if (sf) CFRelease(sf); if (su) CFRelease(su); if (ss) CFRelease(ss); if (sq) CFRelease(sq);
        int32_t fmt = 0;
        CFTypeRef fa = CTFontCopyAttribute(f, kCTFontFormatAttribute);
        if (fa) { CFNumberGetValue((CFNumberRef)fa, kCFNumberSInt32Type, &fmt); CFRelease(fa); }
        uint8_t linked = 0;
        CFArrayRef casc = CTFontCopyDefaultCascadeListForLanguages(f, NULL);
        if (casc && cf) {
            for (CFIndex i = 0; i < CFArrayGetCount(casc); i++) {
                CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(casc, i);
                CFStringRef dn = d ? (CFStringRef)CTFontDescriptorCopyAttribute(d, kCTFontFamilyNameAttribute) : NULL;
                size_t dl = 0; char *dc = dn ? cfstr_to_utf8(dn, &dl) : NULL;
                if (dn) CFRelease(dn);
                if (dc && dl > 0 && strcmp(dc, cf) != 0) { linked = 1; free(dc); break; }
                free(dc);
            }
        }
        if (casc) CFRelease(casc);
        CtBuf b = {0};
        cb_u64(&b, f64_bits(CTFontGetSize(f)));
        cb_u64(&b, f64_bits(CTFontGetAscent(f)));
        cb_u64(&b, f64_bits(CTFontGetDescent(f)));
        cb_u64(&b, f64_bits(CTFontGetLeading(f)));
        cb_u64(&b, f64_bits(CTFontGetSlantAngle(f)));
        cb_u64(&b, f64_bits(CTFontGetCapHeight(f)));
        cb_u64(&b, f64_bits(CTFontGetXHeight(f)));
        cb_u64(&b, f64_bits(CTFontGetUnderlineThickness(f)));
        cb_u64(&b, f64_bits(CTFontGetUnderlinePosition(f)));
        cb_u32(&b, CTFontGetUnitsPerEm(f));
        cb_u32(&b, CTFontGetSymbolicTraits(f));
        cb_i32(&b, fmt);
        CFIndex gc = CTFontGetGlyphCount(f);
        cb_u32(&b, gc > 0 ? (uint32_t)gc : 0u);
        cb_u8(&b, linked); cb_u8(&b, 0); cb_u8(&b, 0); cb_u8(&b, 0);
        cb_lp(&b, cf ? cf : "", cf ? lf : 0);
        cb_lp(&b, cu ? cu : "", cu ? lu : 0);
        cb_lp(&b, cs ? cs : "", cs ? ls : 0);
        cb_lp(&b, cq ? cq : (cu ? cu : ""), cq ? lq : (cu ? lu : 0));
        bool ok = (cf != NULL && cu != NULL && !b.err);
        free(cf); free(cu); free(cs); free(cq);
        obj_unref(CTAG_FONT, fo);
        int32_t rc = ok ? ct_emit(out_buf, out_cap, rep, b.data, b.len) : ASPF_CT_NOT_FOUND;
        cb_free(&b); return rc;
    }
    if (subop == 7) { // FONT_FACE_TABLE
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        CFDataRef td = CTFontCopyTable(fo->font, (CTFontTableTag)a1, kCTFontTableOptionNoOptions);
        obj_unref(CTAG_FONT, fo);
        if (!td) return ASPF_CT_NOT_FOUND;
        CFIndex n = CFDataGetLength(td);
        int32_t rc = (n >= 0) ? ct_emit(out_buf, out_cap, rep, n ? CFDataGetBytePtr(td) : NULL, (size_t)n) : ASPF_CT_NOT_FOUND;
        CFRelease(td); return rc;
    }
    if (subop == 8) { // FONT_FACE_COVERAGE
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        CFCharacterSetRef cs = CTFontCopyCharacterSet(fo->font);
        obj_unref(CTAG_FONT, fo);
        if (!cs) return ASPF_CT_NOT_FOUND;
        CFDataRef bmp = CFCharacterSetCreateBitmapRepresentation(NULL, cs);
        CFRelease(cs);
        if (!bmp) return ASPF_CT_NOT_FOUND;
        CFIndex n = CFDataGetLength(bmp);
        int32_t rc = (n >= 0) ? ct_emit(out_buf, out_cap, rep, n ? CFDataGetBytePtr(bmp) : NULL, (size_t)n) : ASPF_CT_NOT_FOUND;
        CFRelease(bmp); return rc;
    }
    if (subop == 9) { // FONT_FACE_GLYPHS
        if (in_len & 1u) return ASPF_CT_INVALID_ARG;
        size_t n = in_len / 2;
        if (n > CT_MAX_GLYPHS) return ASPF_CT_INVALID_ARG;
        rep[4] = (uint64_t)in_len;
        if (in_len > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        if (n > 0) {
            UniChar *u = (UniChar *)malloc(n * 2);
            CGGlyph *g = (CGGlyph *)calloc(n, 2);
            if (!u || !g) { free(u); free(g); obj_unref(CTAG_FONT, fo); return ASPF_CT_UNAVAILABLE; }
            memcpy(u, in_buf, n * 2);
            CTFontGetGlyphsForCharacters(fo->font, u, g, (CFIndex)n);
            if (out_buf) memcpy(out_buf, g, n * 2);
            free(u); free(g);
        }
        obj_unref(CTAG_FONT, fo); return ASPF_CT_OK;
    }
    if (subop == 10) { // FONT_FACE_METRICS
        if (in_len & 1u) return ASPF_CT_INVALID_ARG;
        size_t n = in_len / 2;
        if (n > CT_MAX_GLYPHS) return ASPF_CT_INVALID_ARG;
        size_t need = n * 48;
        rep[4] = need;
        if (need > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        if (n > 0) {
            CGGlyph *g = (CGGlyph *)malloc(n * 2);
            CGRect *rc = (CGRect *)calloc(n, sizeof(CGRect));
            CGSize *adv = (CGSize *)calloc(n, sizeof(CGSize));
            if (!g || !rc || !adv) { free(g); free(rc); free(adv); obj_unref(CTAG_FONT, fo); return ASPF_CT_UNAVAILABLE; }
            memcpy(g, in_buf, n * 2);
            CTFontGetBoundingRectsForGlyphs(fo->font, kCTFontOrientationHorizontal, g, rc, (CFIndex)n);
            CTFontGetAdvancesForGlyphs(fo->font, kCTFontOrientationHorizontal, g, adv, (CFIndex)n);
            for (size_t i = 0; i < n; i++) {
                uint64_t vals[6] = {
                    f64_bits(rc[i].origin.x), f64_bits(rc[i].origin.y),
                    f64_bits(rc[i].size.width), f64_bits(rc[i].size.height),
                    f64_bits(adv[i].width), f64_bits(adv[i].height)
                };
                memcpy(out_buf + i * 48, vals, 48);
            }
            free(g); free(rc); free(adv);
        }
        obj_unref(CTAG_FONT, fo); return ASPF_CT_OK;
    }
    if (subop == 11) { // FONT_FACE_FILE
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        bool coll = (a1 != 0);
        CFTypeRef url = CTFontCopyAttribute(fo->font, kCTFontURLAttribute);
        uint8_t pbuf[4096];
        bool ok_url = url && CFGetTypeID(url) == CFURLGetTypeID()
            && CFURLGetFileSystemRepresentation((CFURLRef)url, true, pbuf, (CFIndex)sizeof(pbuf));
        if (url) CFRelease(url);
        if (!ok_url) { obj_unref(CTAG_FONT, fo); return ASPF_CT_NOT_FOUND; }
        int fd = open((const char *)pbuf, O_RDONLY | O_CLOEXEC);
        struct stat st;
        if (fd < 0 || fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size < 12 || st.st_size >= (off_t)UINT32_MAX) {
            if (fd >= 0) close(fd);
            obj_unref(CTAG_FONT, fo); return ASPF_CT_NOT_FOUND;
        }
        uint8_t hdr[12];
        uint32_t start_off = 0; uint16_t fidx = 0; bool matched = false;
        if (fd_read_exact(fd, hdr, 12, 0)) {
            uint32_t tag = be32(hdr);
            if (tag == 0x74746366u && coll) { matched = true; }
            else if (tag == 0x74746366u) {
                CFDataRef nt = CTFontCopyTable(fo->font, 0x6E616D65u, kCTFontTableOptionNoOptions);
                uint32_t cnt = be32(hdr + 8);
                if (nt && cnt >= 1 && cnt <= 65536 && (uint64_t)cnt <= ((uint64_t)st.st_size - 12) / 4) {
                    const uint8_t *nb = CFDataGetBytePtr(nt); size_t nl = (size_t)CFDataGetLength(nt);
                    for (uint32_t i = 0; i < cnt; i++) {
                        uint8_t raw[4];
                        if (!fd_read_exact(fd, raw, 4, 12 + (uint64_t)i * 4)) break;
                        uint32_t o = be32(raw);
                        if (ttc_matches_name(fd, (uint64_t)st.st_size, o, nb, nl)) {
                            start_off = o; fidx = (uint16_t)i; matched = true; break;
                        }
                    }
                }
                if (nt) CFRelease(nt);
            } else if (!coll && (tag == 0x00010000u || tag == 0x4F54544Fu || tag == 0x74727565u)) {
                matched = true;
            }
        }
        obj_unref(CTAG_FONT, fo);
        if (!matched) { close(fd); return ASPF_CT_NOT_FOUND; }
        size_t plen = strlen((const char *)pbuf);
        size_t need = 28 + 4 + plen;
        rep[4] = need;
        if (need > out_cap) { close(fd); return ASPF_CT_BUFFER_TOO_SMALL; }
        CtFileObj *fobj = (CtFileObj *)calloc(1, sizeof(*fobj));
        if (!fobj) { close(fd); return ASPF_CT_UNAVAILABLE; }
        fobj->fd = fd; fobj->length = (uint32_t)st.st_size;
        uint64_t fid = slab_insert(CTAG_FILE, fobj);
        if (!fid) { close(fd); free(fobj); return ASPF_CT_UNAVAILABLE; }
        uint64_t sec = st.st_mtimespec.tv_sec > 0 ? (uint64_t)st.st_mtimespec.tv_sec : 0u;
        uint64_t wtime = (sec + UINT64_C(11644473600)) * UINT64_C(10000000)
            + (uint64_t)(st.st_mtimespec.tv_nsec / 100);
        CtBuf b = {0};
        cb_u64(&b, fid); cb_u64(&b, wtime); cb_u32(&b, (uint32_t)st.st_size);
        cb_u32(&b, start_off); cb_u16(&b, fidx); cb_u16(&b, 0); cb_lp(&b, pbuf, plen);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 12) { // FONT_FILE_READ_AT
        if (a2 > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
        CtFileObj *fo = (CtFileObj *)slab_retain(a0, CTAG_FILE);
        if (!fo) return ASPF_CT_NOT_FOUND;
        if (a1 > fo->length || a2 > (uint64_t)fo->length - a1) { obj_unref(CTAG_FILE, fo); return ASPF_CT_INVALID_ARG; }
        rep[4] = a2;
        if (a2 > out_cap) { obj_unref(CTAG_FILE, fo); return ASPF_CT_BUFFER_TOO_SMALL; }
        bool ok = (a2 == 0) || fd_read_exact(fo->fd, out_buf, (size_t)a2, a1);
        obj_unref(CTAG_FILE, fo);
        return ok ? ASPF_CT_OK : ASPF_CT_NOT_FOUND;
    }
    if (subop == 13) { slab_remove(a0, CTAG_FILE); return ASPF_CT_OK; }
    if (subop == 14) { // FONT_FACE_GLYPH_PATH
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        CGAffineTransform xf = CGAffineTransformMake(bits_f64(a2), bits_f64(a3), bits_f64(a4), bits_f64(a5), bits_f64(a6), bits_f64(a7));
        CGPathRef p = CTFontCreatePathForGlyph(fo->font, (CGGlyph)a1, &xf);
        obj_unref(CTAG_FONT, fo);
        if (!p) return ASPF_CT_NOT_FOUND;
        CtBuf b = {0}; cb_u32(&b, 0);
        PathSegCol col = {&b, 0, false};
        CGPathApply(p, &col, path_seg_cb);
        CGPathRelease(p);
        if (col.failed || b.err) { cb_free(&b); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &col.count, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 15) { // FONT_FACE_RENDER_GLYPH_GRAY
        if (in_len < 64 || a2 == 0 || a3 == 0 || a2 > 16384 || a3 > 16384) return ASPF_CT_INVALID_ARG;
        size_t w = (size_t)a2, h = (size_t)a3, pitch = ((w + 3) / 4) * 4, len = h * pitch;
        if (len > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
        rep[4] = len;
        if (len > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        CtFontObj *fo = (CtFontObj *)slab_retain(a0, CTAG_FONT);
        if (!fo) return ASPF_CT_NOT_FOUND;
        double m[8]; memcpy(m, in_buf, 64);
        CGAffineTransform xf = CGAffineTransformMake(m[0], m[1], m[2], m[3], m[4], m[5]);
        CGPathRef p = CTFontCreatePathForGlyph(fo->font, (CGGlyph)(a1 & 0xFFFFu), &xf);
        obj_unref(CTAG_FONT, fo);
        if (!p) return ASPF_CT_NOT_FOUND;
        memset(out_buf, 0, len);
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceGray();
        CGContextRef ctx = cs ? CGBitmapContextCreate(out_buf, w, h, 8, pitch, cs, kCGImageAlphaNone) : NULL;
        if (cs) CGColorSpaceRelease(cs);
        if (ctx) {
            CGContextSetShouldAntialias(ctx, (a1 >> 16) != 0);
            CGContextSetGrayFillColor(ctx, 1.0, 1.0);
            CGContextTranslateCTM(ctx, m[6], m[7]);
            CGContextAddPath(ctx, p);
            CGContextFillPath(ctx);
            CGContextRelease(ctx);
        }
        CGPathRelease(p);
        return ctx ? ASPF_CT_OK : ASPF_CT_UNAVAILABLE;
    }
    if (subop == 16) { // FONT_ENUM_SYSTEM_FACES
        CTFontCollectionRef col = CTFontCollectionCreateFromAvailableFonts(NULL);
        CFArrayRef descs = col ? CTFontCollectionCreateMatchingFontDescriptors(col) : NULL;
        if (col) CFRelease(col);
        if (!descs) return ASPF_CT_UNAVAILABLE;
        CFIndex cnt = CFArrayGetCount(descs);
        size_t cap_arr = (cnt > 0 && cnt < 8192) ? (size_t)cnt : 8192;
        CTFontRef *fonts = (CTFontRef *)calloc(cap_arr, sizeof(CTFontRef));
        char **fams = (char **)calloc(cap_arr, sizeof(char *));
        uint8_t *regs = (uint8_t *)calloc(cap_arr, 1);
        if (!fonts || !fams || !regs) { free(fonts); free(fams); free(regs); CFRelease(descs); return ASPF_CT_UNAVAILABLE; }
        size_t kept = 0, need = 4;
        for (CFIndex i = 0; i < cnt && kept < cap_arr; i++) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, i);
            if (!d) continue;
            CFStringRef sf = (CFStringRef)CTFontDescriptorCopyAttribute(d, kCTFontFamilyNameAttribute);
            size_t fl = 0; char *fl_s = sf ? cfstr_to_utf8(sf, &fl) : NULL;
            if (sf) CFRelease(sf);
            if (!fl_s || fl == 0) { free(fl_s); continue; }
            ascii_lower_buf(fl_s, fl);
            if (in_len > 0) {
                bool eq = (fl == in_len && memcmp(fl_s, in_buf, in_len) == 0);
                if (!eq) {
                    CFStringRef sd = (CFStringRef)CTFontDescriptorCopyAttribute(d, kCTFontDisplayNameAttribute);
                    size_t dl = 0; char *ds = sd ? cfstr_to_utf8(sd, &dl) : NULL;
                    if (sd) CFRelease(sd);
                    if (ds) { ascii_lower_buf(ds, dl); eq = (dl == in_len && memcmp(ds, in_buf, in_len) == 0); free(ds); }
                }
                if (!eq) { free(fl_s); continue; }
            }
            CFStringRef ss = (CFStringRef)CTFontDescriptorCopyAttribute(d, kCTFontStyleNameAttribute);
            size_t sl = 0; char *ss_s = ss ? cfstr_to_utf8(ss, &sl) : NULL;
            if (ss) CFRelease(ss);
            uint8_t reg = (ss_s && (strcmp(ss_s, "Regular") == 0 || strcmp(ss_s, "Roman") == 0 || strcmp(ss_s, "Normal") == 0)) ? 1 : 0;
            free(ss_s);
            CTFontRef f = CTFontCreateWithFontDescriptorAndOptions(d, 32.0, NULL, CT_DESC_OPTS);
            if (!f) { free(fl_s); continue; }
            fonts[kept] = f; fams[kept] = fl_s; regs[kept] = reg;
            need += 8 + 1 + 4 + fl; kept++;
        }
        CFRelease(descs);
        rep[4] = need;
        if (need > out_cap || need > CT_MAX_IO) {
            for (size_t i = 0; i < kept; i++) { CFRelease(fonts[i]); free(fams[i]); }
            free(fonts); free(fams); free(regs);
            return need > CT_MAX_IO ? ASPF_CT_INVALID_ARG : ASPF_CT_BUFFER_TOO_SMALL;
        }
        CtBuf b = {0}; cb_u32(&b, (uint32_t)kept);
        for (size_t i = 0; i < kept; i++) {
            uint64_t fh = slab_put_font(fonts[i]); // consumes ref
            fonts[i] = NULL;
            if (!fh) {
                for (size_t j = i + 1; j < kept; j++) CFRelease(fonts[j]);
                // Release already-inserted handles from `b`
                size_t pos = 4;
                for (size_t j = 0; j < i; j++) { slab_remove(rd_u64(b.data + pos), CTAG_FONT); pos += 9 + 4 + rd_u32(b.data + pos + 9); }
                b.err = true; break;
            }
            cb_u64(&b, fh); cb_u8(&b, regs[i]); cb_lp(&b, fams[i], strlen(fams[i]));
        }
        for (size_t i = 0; i < kept; i++) free(fams[i]);
        free(fonts); free(fams); free(regs);
        int32_t rc = b.err ? ASPF_CT_UNAVAILABLE : ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 17) { // FONT_RASTERIZE_TEXT -> 8-bit alpha mask
        CtRd r = {in_buf, in_len, 0}; CtGdiFontReq req;
        int32_t cl, ct_y, cr, cb_y; uint32_t nr, ng;
        if (!parse_gdi_font_req(&r, &req) || !cr_i32(&r, &cl) || !cr_i32(&r, &ct_y)
            || !cr_i32(&r, &cr) || !cr_i32(&r, &cb_y) || !cr_u32(&r, &nr) || !cr_u32(&r, &ng)) {
            return ASPF_CT_INVALID_ARG;
        }
        if (cr <= cl || cb_y <= ct_y || cr - cl > 16384 || cb_y - ct_y > 16384) return ASPF_CT_INVALID_ARG;
        size_t sw = (size_t)(cr - cl), sh = (size_t)(cb_y - ct_y), len = sw * sh;
        if (len > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
        rep[0] = (uint64_t)sw | ((uint64_t)sh << 32);
        rep[4] = len;
        if (len > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        CTFontRef font = open_gdi_ctfont(&req);
        if (!font) return ASPF_CT_NOT_FOUND;
        memset(out_buf, 0, len);
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceGray();
        CGContextRef ctx = cs ? CGBitmapContextCreate(out_buf, sw, sh, 8, sw, cs, kCGImageAlphaNone) : NULL;
        if (cs) CGColorSpaceRelease(cs);
        if (!ctx) { CFRelease(font); return ASPF_CT_UNAVAILABLE; }
        double pt = req.height == 0 ? 16.0 : fmax(4.0, (double)llabs((long long)req.height));
        double asc = fmin(fmax(CTFontGetAscent(font), 1.0), pt);
        CGContextSetGrayFillColor(ctx, 1.0, 1.0);
        double total_adv = 0.0;
        for (uint32_t i = 0; i < nr; i++) {
            int32_t rx, ry, rw, rh; const uint8_t *tp; uint32_t tl;
            if (!cr_i32(&r, &rx) || !cr_i32(&r, &ry) || !cr_i32(&r, &rw) || !cr_i32(&r, &rh) || !cr_lp(&r, &tp, &tl)) break;
            CFStringRef str = CFStringCreateWithBytes(NULL, tp, (CFIndex)tl, kCFStringEncodingUTF8, false);
            if (!str) continue;
            const void *ks[2] = {kCTFontAttributeName, kCTForegroundColorFromContextAttributeName};
            const void *vs[2] = {font, kCFBooleanTrue};
            CFDictionaryRef at = CFDictionaryCreate(NULL, ks, vs, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            CFAttributedStringRef as = at ? CFAttributedStringCreate(NULL, str, at) : NULL;
            CTLineRef ln = as ? CTLineCreateWithAttributedString(as) : NULL;
            if (ln) {
                double by = (double)ry + fmin(asc, (double)(rh > 0 ? rh : 1));
                CGContextSetTextPosition(ctx, (CGFloat)(rx - cl), (CGFloat)((double)cb_y - by));
                CTLineDraw(ln, ctx);
                total_adv += CTLineGetTypographicBounds(ln, NULL, NULL, NULL);
                CFRelease(ln);
            }
            if (as) CFRelease(as); if (at) CFRelease(at); CFRelease(str);
        }
        if (ng > 0 && ng <= CT_MAX_GLYPHS) {
            CGGlyph *gs = (CGGlyph *)malloc(ng * 2);
            CGPoint *ps = (CGPoint *)malloc(ng * sizeof(CGPoint));
            if (gs && ps) {
                uint32_t actual = 0;
                for (uint32_t i = 0; i < ng; i++) {
                    const uint8_t *gp;
                    if (!cr_take(&r, 12, &gp)) break;
                    gs[actual] = rd_u16(gp);
                    ps[actual].x = (CGFloat)(rd_i32(gp + 4) - cl);
                    ps[actual].y = (CGFloat)((double)cb_y - (double)rd_i32(gp + 8) - asc);
                    actual++;
                }
                if (actual > 0) CTFontDrawGlyphs(font, gs, ps, actual, ctx);
            }
            free(gs); free(ps);
        }
        CGContextRelease(ctx); CFRelease(font);
        rep[1] = (uint64_t)(uint32_t)clamp_i32_d(total_adv);
        return ASPF_CT_OK;
    }
    if (subop == 18) { // FONT_SELECTED_METRICS -> 60-byte TEXTMETRICW
        CtRd r = {in_buf, in_len, 0}; CtGdiFontReq req;
        if (!parse_gdi_font_req(&r, &req)) return ASPF_CT_INVALID_ARG;
        int32_t dpi = (int32_t)a0; if (dpi <= 0) dpi = 96;
        rep[4] = 60;
        if (out_cap < 60) return ASPF_CT_BUFFER_TOO_SMALL;
        CTFontRef f = open_gdi_ctfont(&req);
        if (!f) return ASPF_CT_NOT_FOUND;
        int32_t fmt = 0;
        CFTypeRef fa = CTFontCopyAttribute(f, kCTFontFormatAttribute);
        if (fa) { CFNumberGetValue((CFNumberRef)fa, kCFNumberSInt32Type, &fmt); CFRelease(fa); }
        CFDataRef hhea = CTFontCopyTable(f, 0x68686561u, kCTFontTableOptionNoOptions);
        int32_t px = clamp_i32_d(CTFontGetSize(f)), upm = (int32_t)CTFontGetUnitsPerEm(f);
        if (fmt == 5 || !hhea || CFDataGetLength(hhea) < 12 || px <= 0 || upm <= 0) {
            if (hhea) CFRelease(hhea); CFRelease(f); return ASPF_CT_NOT_FOUND;
        }
        CFDataRef os2 = CTFontCopyTable(f, 0x4F532F32u, kCTFontTableOptionNoOptions);
        const uint8_t *ob = os2 ? CFDataGetBytePtr(os2) : NULL;
        size_t ol = os2 ? (size_t)CFDataGetLength(os2) : 0;
        CTFontSymbolicTraits tr = CTFontGetSymbolicTraits(f);
        bool italic = (tr & kCTFontTraitItalic) != 0, bold = (tr & kCTFontTraitBold) != 0;
        bool mono = (tr & kCTFontTraitMonoSpace) != 0, ps = (fmt == 1 || fmt == 4);
        int32_t raw_asc = clamp_i32_d(CTFontGetAscent(f)), raw_desc = clamp_i32_d(CTFontGetDescent(f));
        int32_t raw_h = raw_asc + raw_desc;
        if (raw_h <= 0) { if (os2) CFRelease(os2); CFRelease(hhea); CFRelease(f); return ASPF_CT_NOT_FOUND; }
        int64_t ch64 = req.height == 0 ? 16 : llabs((long long)req.height);
        int32_t cell_h = ch64 > INT32_MAX ? INT32_MAX : (int32_t)ch64;
        if (cell_h < 1) cell_h = 1;
        int32_t tm_asc = raw_asc < 1 ? 1 : (raw_asc > cell_h ? cell_h : raw_asc);
        int32_t tm_int = raw_h - px; if (tm_int < 0) tm_int = 0; if (tm_int > cell_h) tm_int = cell_h;
        int32_t avg_u = (ol >= 4) ? abs((int)(int16_t)be16(ob + 2)) : 0;
        if (avg_u == 0) avg_u = clamp_i32_d(ct_avg_width(f) * (double)upm / (double)px);
        int32_t max_u = (int32_t)be16(CFDataGetBytePtr(hhea) + 10);
        int32_t tm_ave = gdi_muldiv(avg_u, px, upm); if (tm_ave < 1) tm_ave = 1;
        int32_t tm_max = gdi_muldiv(max_u, px, upm);
        if (req.width != 0) {
            int32_t w = (int32_t)llabs((long long)req.width);
            int32_t sm = gdi_muldiv(tm_max, w, tm_ave);
            tm_max = sm > w ? sm : w; tm_ave = w;
        }
        int32_t wt = (ol >= 6 && be16(ob + 4) > 0) ? (int32_t)be16(ob + 4) : (bold ? 700 : 400);
        uint8_t fam = 0;
        if (ol >= 33) {
            if (ob[32] == 2 && mono) fam = 0x30;
            else if (ob[32] == 2 && ol >= 34) fam = (ob[33] >= 2 && ob[33] <= 10) ? 0x10 : ((ob[33] >= 11 && ob[33] <= 15) ? 0x20 : 0);
            else if (ob[32] == 3) fam = 0x40;
            else if (ob[32] == 4 || ob[32] == 5) fam = 0x50;
        }
        fam |= (uint8_t)((mono ? 0 : 1) | 2 | (ps ? 8 : 4));
        uint16_t fc = (ol >= 66) ? be16(ob + 64) : 32, lc = (ol >= 68) ? be16(ob + 66) : 255;
        uint16_t dc = (ol >= 92 && be16(ob + 90) != 0) ? be16(ob + 90) : 0x1F;
        uint16_t bc = (ol >= 94 && be16(ob + 92) != 0) ? be16(ob + 92) : 0x20;
        int32_t tm_ext = clamp_i32_d(CTFontGetLeading(f));
        if (os2) CFRelease(os2); CFRelease(hhea); CFRelease(f);
        CtBuf b = {0};
        cb_i32(&b, cell_h); cb_i32(&b, tm_asc); cb_i32(&b, cell_h - tm_asc);
        cb_i32(&b, tm_int); cb_i32(&b, tm_ext); cb_i32(&b, tm_ave); cb_i32(&b, tm_max);
        cb_i32(&b, wt); cb_i32(&b, 0); cb_i32(&b, dpi); cb_i32(&b, dpi);
        cb_u16(&b, fc); cb_u16(&b, lc); cb_u16(&b, dc); cb_u16(&b, bc);
        cb_u8(&b, (italic || req.italic) ? 1 : 0); cb_u8(&b, req.underline);
        cb_u8(&b, req.strike_out); cb_u8(&b, fam); cb_u8(&b, req.charset);
        cb_u8(&b, 0); cb_u8(&b, 0); cb_u8(&b, 0);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    return ASPF_CT_NOT_SUPPORTED;
}

// ---- Subop implementations: GDI+ CoreText, DWrite cache, GradientFill (40..62) ----

static int32_t op_gdiplus_dw(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep
) {
    if (subop == 40) { // GP_LOAD_INSTALLED_FACES (paginated)
        gp_ensure_installed();
        uint32_t start = (uint32_t)a0;
        size_t max_b = (a1 > 0 && a1 <= CT_MAX_IO) ? (size_t)a1 : (4 * 1024 * 1024);
        rep[0] = g_inst_count;
        if (start >= g_inst_count) { rep[1] = start; rep[2] = 0; rep[4] = 0; return ASPF_CT_OK; }
        CtBuf b = {0};
        uint32_t idx = start, cnt = 0;
        while (idx < g_inst_count) {
            size_t prev = b.len;
            CtInstEntry *e = &g_inst[idx];
            uint64_t h = CT_INST_MAGIC | ((uint64_t)(idx + 1) << 3);
            cb_push_gp_face(&b, h, e->upm, e->traits, e->family, e->font);
            if (b.err) { b.len = prev; b.err = false; break; }
            if (cnt > 0 && b.len > max_b) { b.len = prev; break; }
            idx++; cnt++;
        }
        rep[1] = idx; rep[2] = cnt;
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 41) { // GP_LOAD_PRIVATE_FACES
        CFDataRef data = CFDataCreate(NULL, in_buf, (CFIndex)in_len);
        CFArrayRef descs = data ? CTFontManagerCreateFontDescriptorsFromData(data) : NULL;
        if (!descs) { if (data) CFRelease(data); rep[0] = 0; rep[4] = 0; return ASPF_CT_OK; }
        CFIndex n = CFArrayGetCount(descs);
        size_t cap_a = (n > 0 && n < 256) ? (size_t)n : 256;
        CtGpFaceObj **objs = (CtGpFaceObj **)calloc(cap_a, sizeof(*objs));
        size_t *hoffs = (size_t *)calloc(cap_a, sizeof(size_t));
        if (!objs || !hoffs) { free(objs); free(hoffs); CFRelease(descs); CFRelease(data); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        CtBuf b = {0}; size_t kept = 0;
        for (CFIndex i = 0; i < n && kept < cap_a; i++) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, i);
            CTFontRef f = d ? CTFontCreateWithFontDescriptorAndOptions(d, 0.0, NULL, CT_DESC_OPTS) : NULL;
            if (!f) continue;
            CFStringRef fn = CTFontCopyFamilyName(f);
            size_t fl = 0; char *fam = fn ? cfstr_to_utf8(fn, &fl) : NULL;
            if (fn) CFRelease(fn);
            unsigned upm = CTFontGetUnitsPerEm(f);
            if (!fam || fl == 0 || fam[0] == '@' || fam[0] == '.' || upm == 0 || upm > 65535u) {
                free(fam); CFRelease(f); continue;
            }
            CTFontSymbolicTraits tr = CTFontGetSymbolicTraits(f);
            CFDataRef os2 = CTFontCopyTable(f, 0x4F532F32u, kCTFontTableOptionNoOptions);
            uint16_t wt = (tr & kCTFontTraitBold) ? 700u : 400u;
            if (os2) {
                if (CFDataGetLength(os2) >= 6) { uint16_t w = be16(CFDataGetBytePtr(os2) + 4); if (w >= 1 && w <= 1000) wt = w; }
                CFRelease(os2);
            }
            CtGpFaceObj *fo = (CtGpFaceObj *)calloc(1, sizeof(*fo));
            if (!fo) { free(fam); CFRelease(f); b.err = true; break; }
            fo->font = f; fo->data = (CFDataRef)CFRetain(data);
            fo->style = (wt >= 700u ? 1u : 0u) | ((tr & kCTFontTraitItalic) ? 2u : 0u);
            hoffs[kept] = b.len; objs[kept] = fo; kept++;
            cb_push_gp_face(&b, 0, (uint16_t)upm, tr, fam, f);
            free(fam);
        }
        CFRelease(descs); CFRelease(data);
        rep[4] = b.len;
        if (b.err || b.len > out_cap) {
            for (size_t i = 0; i < kept; i++) obj_destroy(CTAG_GP_FACE, objs[i]);
            bool err = b.err; cb_free(&b); free(objs); free(hoffs);
            rep[5] = GP_OUT_OF_MEMORY;
            return err ? ASPF_CT_INVALID_ARG : ASPF_CT_BUFFER_TOO_SMALL;
        }
        for (size_t i = 0; i < kept; i++) {
            uint64_t h = slab_insert(CTAG_GP_FACE, objs[i]);
            if (!h) {
                for (size_t j = 0; j < i; j++) slab_remove(rd_u64(b.data + hoffs[j]), CTAG_GP_FACE);
                for (size_t j = i; j < kept; j++) obj_destroy(CTAG_GP_FACE, objs[j]);
                cb_free(&b); free(objs); free(hoffs); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE;
            }
            memcpy(b.data + hoffs[i], &h, 8);
        }
        if (b.len && out_buf) memcpy(out_buf, b.data, b.len);
        cb_free(&b); free(objs); free(hoffs);
        rep[0] = kept; return ASPF_CT_OK;
    }
    if (subop == 42) { // GP_SCALED_METRICS
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        float vals[5] = {
            (float)CTFontGetAscent(f), (float)CTFontGetDescent(f),
            (float)CTFontGetUnderlinePosition(f), (float)CTFontGetUnderlineThickness(f),
            (float)CTFontGetXHeight(f)
        };
        CFRelease(f);
        return ct_emit(out_buf, out_cap, rep, vals, sizeof(vals));
    }
    if (subop == 43) { // GP_SHAPE_PARAGRAPH
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        CtRd r = {in_buf, in_len, 0}; uint32_t nu = 0, nt = 0;
        if (!cr_u32(&r, &nu) || !cr_u32(&r, &nt) || nu > CT_MAX_UNITS || nt > 1024) {
            CFRelease(f); rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_INVALID_ARG;
        }
        const uint8_t *ub, *tb;
        if (!cr_take(&r, (size_t)nu * 2, &ub) || !cr_take(&r, (size_t)nt * 4, &tb)) {
            CFRelease(f); rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_INVALID_ARG;
        }
        uint16_t *units = nu ? (uint16_t *)malloc((size_t)nu * 2) : NULL;
        if (nu && !units) { CFRelease(f); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        bool has_tab = false;
        for (uint32_t i = 0; i < nu; i++) { units[i] = rd_u16(ub + i * 2); if (units[i] == 9) has_tab = true; }
        int32_t flags = (int32_t)a3; uint32_t lang = (uint32_t)(a4 & 0xFFFFu);
        int8_t bdir = (flags & 1) ? 1 : 0;
        CTParagraphStyleSetting sets[3]; size_t nsets = 1;
        sets[0].spec = kCTParagraphStyleSpecifierBaseWritingDirection; sets[0].valueSize = 1; sets[0].value = &bdir;
        CFMutableArrayRef stops = NULL; double repeat = 0.0;
        if (has_tab && nt > 0) {
            stops = CFArrayCreateMutable(NULL, 0, &kCFTypeArrayCallBacks);
            double x = (double)bits_f32((uint32_t)a5);
            for (uint32_t i = 0; i < nt && stops; i++) {
                float iv = bits_f32(rd_u32(tb + i * 4));
                if (!isfinite(iv) || iv < 0.0f || !isfinite(x)) { gpe = GP_INVALID_PARAMETER; break; }
                if (iv > 0.0f) { repeat = (double)iv; x += repeat; }
                else if (x == 0.0) continue;
                CTTextTabRef tt = CTTextTabCreate(kCTTextAlignmentLeft, x, NULL);
                if (tt) { CFArrayAppendValue(stops, tt); CFRelease(tt); }
            }
            sets[1].spec = kCTParagraphStyleSpecifierTabStops; sets[1].valueSize = sizeof(stops); sets[1].value = &stops;
            sets[2].spec = kCTParagraphStyleSpecifierDefaultTabInterval; sets[2].valueSize = sizeof(repeat); sets[2].value = &repeat;
            nsets = 3;
        }
        CTParagraphStyleRef ps = (gpe == GP_OK) ? CTParagraphStyleCreate(sets, nsets) : NULL;
        if (stops) CFRelease(stops);
        CFStringRef loc = (gpe == GP_OK && lang != 0) ? CFLocaleCreateLocaleIdentifierFromWindowsLocaleCode(NULL, lang) : NULL;
        CFStringRef text = (gpe == GP_OK) ? CFStringCreateWithCharacters(NULL, units ? units : &k_empty_u16, (CFIndex)nu) : NULL;
        const void *ks[4] = {kCTFontAttributeName, kCTParagraphStyleAttributeName, kCTForegroundColorFromContextAttributeName, kCTLanguageAttributeName};
        const void *vs[4] = {f, ps, kCFBooleanTrue, loc};
        CFDictionaryRef ad = (ps && text) ? CFDictionaryCreate(NULL, ks, vs, loc ? 4 : 3, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) : NULL;
        if (ps) CFRelease(ps); if (loc) CFRelease(loc);
        CFMutableAttributedStringRef as = NULL;
        if (ad) {
            CFAttributedStringRef base_as = CFAttributedStringCreate(NULL, text, ad);
            CFRelease(ad);
            if (base_as) {
                as = CFAttributedStringCreateMutableCopy(NULL, 0, base_as);
                CFRelease(base_as);
            }
        }
        if (as && (flags & 0x0400) && nu > 0) { // NoFontFallback
            CGGlyph *gs = (CGGlyph *)calloc(nu, 2);
            if (gs && !CTFontGetGlyphsForCharacters(f, units, gs, (CFIndex)nu)) {
                CFStringRef bkey = CFSTR("GDIPlusMissingGlyphBoundary");
                bool sep = false;
                for (uint32_t i = 0; i < nu; ) {
                    uint32_t u0 = units[i], step = 1, cp = u0;
                    if (u0 >= 0xD800 && u0 <= 0xDBFF && i + 1 < nu && units[i + 1] >= 0xDC00 && units[i + 1] <= 0xDFFF) {
                        cp = 0x10000u + ((u0 - 0xD800u) << 10) + (units[i + 1] - 0xDC00u); step = 2;
                    }
                    bool ctrl = cp < 0x20 || (cp >= 0x7F && cp <= 0x9F) || cp == 0xAD || cp == 0x61C
                        || (cp >= 0x200B && cp <= 0x200F) || (cp >= 0x2028 && cp <= 0x202E)
                        || (cp >= 0x2060 && cp <= 0x206F) || cp == 0xFEFF || (cp >= 0xFE00 && cp <= 0xFE0F);
                    if (gs[i] == 0 && !ctrl) {
                        CFStringRef bs = CFStringCreateWithCharacters(NULL, units + i, (CFIndex)step);
                        CTGlyphInfoRef gi = bs ? CTGlyphInfoCreateWithGlyph(0, f, bs) : NULL;
                        if (gi) {
                            CFRange rg = CFRangeMake((CFIndex)i, (CFIndex)step);
                            if (sep) CFAttributedStringSetAttribute(as, rg, bkey, kCFBooleanTrue);
                            sep = !sep;
                            CFAttributedStringSetAttribute(as, rg, kCTGlyphInfoAttributeName, gi);
                            CFRelease(gi);
                        }
                        if (bs) CFRelease(bs);
                    }
                    i += step;
                }
            }
            free(gs);
        }
        CFRelease(f);
        CTTypesetterRef ts = as ? CTTypesetterCreateWithAttributedString(as) : NULL;
        if (as) CFRelease(as);
        if (!ts || !text) {
            if (ts) CFRelease(ts); if (text) CFRelease(text); free(units);
            rep[5] = (uint64_t)(gpe != GP_OK ? gpe : GP_OUT_OF_MEMORY); return ASPF_CT_INVALID_ARG;
        }
        CtTsObj *to = (CtTsObj *)calloc(1, sizeof(*to));
        if (!to) { CFRelease(ts); CFRelease(text); free(units); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        to->ts = ts; to->str = text; to->units = units; to->len = nu;
        uint64_t h = slab_insert(CTAG_TYPESETTER, to);
        if (!h) { obj_destroy(CTAG_TYPESETTER, to); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        rep[0] = h; return ASPF_CT_OK;
    }
    if (subop == 44) { slab_remove(a0, CTAG_TYPESETTER); return ASPF_CT_OK; }
    if (subop == 45) { // GP_SUGGEST_BREAK
        CtTsObj *to = (CtTsObj *)slab_retain(a0, CTAG_TYPESETTER);
        if (!to) return ASPF_CT_NOT_FOUND;
        double w = bits_f64(a2);
        CFIndex fit = 0;
        if (a1 < to->len && isfinite(w) && w > 0.0) {
            fit = a3 ? CTTypesetterSuggestLineBreak(to->ts, (CFIndex)a1, w)
                     : CTTypesetterSuggestClusterBreak(to->ts, (CFIndex)a1, w);
        } else if (a1 < to->len && isinf(w) && w > 0.0) {
            fit = (CFIndex)(to->len - a1);
        }
        obj_unref(CTAG_TYPESETTER, to);
        rep[0] = fit > 0 ? (uint64_t)fit : 0u; return ASPF_CT_OK;
    }
    if (subop == 46) { // GP_CREATE_LINE
        rep[4] = 32;
        if (out_cap < 32) return ASPF_CT_BUFFER_TOO_SMALL;
        CtTsObj *to = (CtTsObj *)slab_retain(a0, CTAG_TYPESETTER);
        if (!to) { rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_NOT_FOUND; }
        if (a1 > a2 || a2 > to->len) { obj_unref(CTAG_TYPESETTER, to); rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_INVALID_ARG; }
        CTLineRef ln = (a1 < a2) ? CTTypesetterCreateLine(to->ts, CFRangeMake((CFIndex)a1, (CFIndex)(a2 - a1))) : NULL;
        obj_unref(CTAG_TYPESETTER, to);
        if (a1 < a2 && !ln) { rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        double adv = ln ? CTLineGetTypographicBounds(ln, NULL, NULL, NULL) : 0.0;
        double orig = (ln && a3 && isfinite(adv)) ? CTLineGetPenOffsetForFlush(ln, 1.0, adv) : 0.0;
        CGRect ib = ln ? CTLineGetImageBounds(ln, NULL) : CGRectZero;
        if (!isfinite(adv) || adv < 0.0 || !isfinite(orig)) {
            if (ln) CFRelease(ln); rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_INVALID_ARG;
        }
        if (CGRectIsNull(ib) || CGRectIsEmpty(ib)) ib = CGRectZero;
        CtLineObj *lo = (CtLineObj *)calloc(1, sizeof(*lo));
        if (!lo) { if (ln) CFRelease(ln); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        lo->line = ln; lo->advance = (float)adv; lo->origin = (float)orig;
        uint64_t h = slab_insert(CTAG_LINE, lo);
        if (!h) { obj_destroy(CTAG_LINE, lo); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        CtBuf b = {0};
        cb_u64(&b, h); cb_f32(&b, lo->advance); cb_f32(&b, lo->origin);
        cb_f32(&b, (float)ib.origin.x); cb_f32(&b, (float)ib.origin.y);
        cb_f32(&b, (float)ib.size.width); cb_f32(&b, (float)ib.size.height);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 47) { slab_remove(a0, CTAG_LINE); return ASPF_CT_OK; }
    if (subop == 48) { // GP_CLUSTER_RANGE
        CtTsObj *to = (CtTsObj *)slab_retain(a0, CTAG_TYPESETTER);
        if (!to) return ASPF_CT_NOT_FOUND;
        uint64_t idx = a1, first = idx, end = idx + 1;
        if (idx < to->len && !is_para_break(to->units[idx])) {
            bool ascii = to->units[idx] < 128 && (idx == 0 || to->units[idx - 1] < 128) && (idx + 1 >= to->len || to->units[idx + 1] < 128);
            if (!ascii) {
                CFRange rg = CFStringGetRangeOfComposedCharactersAtIndex(to->str, (CFIndex)idx);
                if (rg.location >= 0 && rg.length > 0 && (uint64_t)rg.location <= idx && (uint64_t)(rg.location + rg.length) <= to->len) {
                    first = (uint64_t)rg.location; end = first + (uint64_t)rg.length;
                    for (uint64_t p = idx; p > first; p--) if (is_para_break(to->units[p - 1])) { first = p; break; }
                    for (uint64_t p = idx + 1; p < end; p++) if (is_para_break(to->units[p])) { end = p; break; }
                }
            }
        }
        obj_unref(CTAG_TYPESETTER, to);
        rep[0] = first; rep[1] = end; return ASPF_CT_OK;
    }
    if (subop == 49) { // GP_LINE_INTERVALS (pure C11, zero Clang blocks)
        CtLineObj *lo = (CtLineObj *)slab_retain(a0, CTAG_LINE);
        if (!lo) return ASPF_CT_NOT_FOUND;
        CtBuf b = {0}; cb_u32(&b, 0);
        if (lo->line && a1 < a2) {
            CFRange lr = CTLineGetStringRange(lo->line);
            CFIndex l0 = lr.location, l1 = lr.location + lr.length;
            CFIndex s = (CFIndex)a1 < l0 ? l0 : (CFIndex)a1;
            CFIndex e = (CFIndex)a2 > l1 ? l1 : (CFIndex)a2;
            if (s < e) {
                if (s == l0 && e == l1 && lo->advance > 0.0f) {
                    uint32_t one = 1; memcpy(b.data, &one, 4);
                    cb_f32(&b, 0.0f); cb_f32(&b, lo->advance);
                } else {
                    Iv *ivs = NULL; size_t ni = 0, ci = 0;
                    CFArrayRef runs = CTLineGetGlyphRuns(lo->line);
                    for (CFIndex ri = 0; runs && ri < CFArrayGetCount(runs); ri++) {
                        CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, ri);
                        CFRange rr = CTRunGetStringRange(run);
                        CFIndex rs = rr.location, re = rr.location + rr.length;
                        if (re <= s || rs >= e) continue;
                        CFIndex gn = CTRunGetGlyphCount(run);
                        if (gn <= 0) continue;
                        bool rtl = (CTRunGetStatus(run) & kCTRunStatusRightToLeft) != 0;
                        CFIndex *si = (CFIndex *)malloc((size_t)gn * sizeof(CFIndex));
                        CGPoint *ps = (CGPoint *)malloc((size_t)gn * sizeof(CGPoint));
                        CGSize *ad = (CGSize *)malloc((size_t)gn * sizeof(CGSize));
                        if (si && ps && ad) {
                            CTRunGetStringIndices(run, CFRangeMake(0, gn), si);
                            CTRunGetPositions(run, CFRangeMake(0, gn), ps);
                            CTRunGetAdvances(run, CFRangeMake(0, gn), ad);
                            for (CFIndex j = 0; j < gn; j++) {
                                CFIndex c0 = si[j];
                                CFIndex c1 = rtl ? (j == 0 ? re : si[j - 1]) : (j + 1 == gn ? re : si[j + 1]);
                                if (c1 <= c0) c1 = c0 + 1;
                                if (c1 <= s || c0 >= e) continue;
                                double gx0 = ps[j].x + lo->origin, gx1 = gx0 + ad[j].width;
                                if (gx1 < gx0) { double t = gx0; gx0 = gx1; gx1 = t; }
                                if (gx1 > gx0) {
                                    if (ni == ci) {
                                        ci = ci ? ci * 2 : 16;
                                        Iv *nv = (Iv *)realloc(ivs, ci * sizeof(Iv));
                                        if (!nv) break;
                                        ivs = nv;
                                    }
                                    ivs[ni++] = (Iv){(float)gx0, (float)gx1};
                                }
                            }
                        }
                        free(si); free(ps); free(ad);
                    }
                    if (ni > 1) qsort(ivs, ni, sizeof(Iv), iv_cmp);
                    uint32_t out_n = 0;
                    for (size_t i = 0; i < ni; ) {
                        float x0 = ivs[i].x0, x1 = ivs[i].x1; i++;
                        while (i < ni && ivs[i].x0 <= x1 + 1e-4f) { if (ivs[i].x1 > x1) x1 = ivs[i].x1; i++; }
                        if (x1 > x0) { cb_f32(&b, x0); cb_f32(&b, x1 - x0); out_n++; }
                    }
                    free(ivs);
                    memcpy(b.data, &out_n, 4);
                }
            }
        }
        obj_unref(CTAG_LINE, lo);
        int32_t rc = b.err ? ASPF_CT_INVALID_ARG : ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 50) { // GP_LINE_OUTLINES
        if (in_len < 24) return ASPF_CT_INVALID_ARG;
        float tm[6]; memcpy(tm, in_buf, 24);
        CtLineObj *lo = (CtLineObj *)slab_retain(a0, CTAG_LINE);
        if (!lo) { rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_NOT_FOUND; }
        CtBuf b = {0}; cb_u32(&b, 0);
        GpOutlineCol o = {&b, {0}, 0, -1, 0, 0, GP_OK};
        int32_t gpe = GP_OK;
        if (lo->line) {
            CFArrayRef runs = CTLineGetGlyphRuns(lo->line);
            for (CFIndex ri = 0; runs && ri < CFArrayGetCount(runs) && gpe == GP_OK; ri++) {
                CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, ri);
                CFIndex gn = CTRunGetGlyphCount(run);
                if (gn <= 0) continue;
                CTFontRef rf = (CTFontRef)CFDictionaryGetValue(CTRunGetAttributes(run), kCTFontAttributeName);
                if (!rf) { gpe = GP_GENERIC_ERROR; break; }
                CGGlyph *gs = (CGGlyph *)malloc((size_t)gn * 2);
                CGPoint *ps = (CGPoint *)malloc((size_t)gn * sizeof(CGPoint));
                if (!gs || !ps) { free(gs); free(ps); gpe = GP_OUT_OF_MEMORY; break; }
                CTRunGetGlyphs(run, CFRangeMake(0, gn), gs);
                CTRunGetPositions(run, CFRangeMake(0, gn), ps);
                for (CFIndex j = 0; j < gn && gpe == GP_OK; j++) {
                    float px = (float)ps[j].x, py = (float)ps[j].y;
                    o.m[0] = tm[0]; o.m[1] = tm[1]; o.m[2] = tm[2]; o.m[3] = tm[3];
                    o.m[4] = px * tm[0] + py * tm[2] + tm[4];
                    o.m[5] = px * tm[1] + py * tm[3] + tm[5];
                    gpe = gpo_append_glyph(&o, rf, gs[j]);
                }
                free(gs); free(ps);
            }
        }
        obj_unref(CTAG_LINE, lo);
        if (gpe != GP_OK || b.err) { cb_free(&b); rep[5] = (uint64_t)(gpe != GP_OK ? gpe : GP_OUT_OF_MEMORY); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &o.count, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 51) { // GP_DRIVER_ADVANCES
        if (in_len & 1u) return ASPF_CT_INVALID_ARG;
        size_t n = in_len / 2;
        if (n > CT_MAX_UNITS) { rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_INVALID_ARG; }
        rep[4] = n * 12;
        if (n * 12 > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        if (n > 0) {
            UniChar *u = (UniChar *)malloc(n * 2);
            CGGlyph *g = (CGGlyph *)calloc(n, 2);
            CGSize *ad = (CGSize *)calloc(n, sizeof(CGSize));
            if (!u || !g || !ad) { free(u); free(g); free(ad); CFRelease(f); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
            memcpy(u, in_buf, n * 2);
            if (a3) CTFontGetGlyphsForCharacters(f, u, g, (CFIndex)n);
            else memcpy(g, u, n * 2);
            CTFontGetAdvancesForGlyphs(f, kCTFontOrientationHorizontal, g, ad, (CFIndex)n);
            for (size_t i = 0; i < n; i++) {
                uint16_t pad = 0; double ax = ad[i].width;
                memcpy(out_buf + i * 12, &g[i], 2);
                memcpy(out_buf + i * 12 + 2, &pad, 2);
                memcpy(out_buf + i * 12 + 4, &ax, 8);
            }
            free(u); free(g); free(ad);
        }
        CFRelease(f); return ASPF_CT_OK;
    }
    if (subop == 52) { // GP_DRIVER_INK
        CtRd r = {in_buf, in_len, 0}; const uint8_t *mb, *gb, *pxb, *pyb; uint32_t n = 0;
        if (!cr_take(&r, 24, &mb) || !cr_u32(&r, &n) || n > CT_MAX_UNITS) return ASPF_CT_INVALID_ARG;
        if (!cr_take(&r, (size_t)n * 2, &gb) || !cr_take(&r, (size_t)n * 8, &pxb) || !cr_take(&r, (size_t)n * 8, &pyb)) return ASPF_CT_INVALID_ARG;
        rep[4] = 16; if (out_cap < 16) return ASPF_CT_BUFFER_TOO_SMALL;
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[0] = 0; return ASPF_CT_NOT_FOUND; }
        float m[6]; memcpy(m, mb, 24);
        bool has = false; double mn_x = 0, mn_y = 0, mx_x = 0, mx_y = 0;
        if (n > 0) {
            CGGlyph *g = (CGGlyph *)malloc(n * 2);
            CGRect *rc = (CGRect *)calloc(n, sizeof(CGRect));
            if (g && rc) {
                memcpy(g, gb, n * 2);
                CTFontGetBoundingRectsForGlyphs(f, kCTFontOrientationHorizontal, g, rc, (CFIndex)n);
                for (uint32_t i = 0; i < n; i++) {
                    if (rc[i].size.width <= 0.0 || rc[i].size.height <= 0.0) continue;
                    double ox = bits_f64(rd_u64(pxb + i * 8)) + rc[i].origin.x;
                    double oy = bits_f64(rd_u64(pyb + i * 8)) + rc[i].origin.y;
                    double xs[2] = {ox, ox + rc[i].size.width}, ys[2] = {oy, oy + rc[i].size.height};
                    for (int a = 0; a < 2; a++) for (int b = 0; b < 2; b++) {
                        double tx = xs[a] * m[0] + ys[b] * m[2] + m[4];
                        double ty = xs[a] * m[1] + ys[b] * m[3] + m[5];
                        if (!has) { mn_x = mx_x = tx; mn_y = mx_y = ty; has = true; }
                        else {
                            if (tx < mn_x) mn_x = tx; if (tx > mx_x) mx_x = tx;
                            if (ty < mn_y) mn_y = ty; if (ty > mx_y) mx_y = ty;
                        }
                    }
                }
            }
            free(g); free(rc);
        }
        CFRelease(f);
        rep[0] = has ? 1u : 0u;
        float out_r[4] = {(float)mn_x, (float)mn_y, (float)(mx_x - mn_x), (float)(mx_y - mn_y)};
        memcpy(out_buf, out_r, 16); return ASPF_CT_OK;
    }
    if (subop == 53) { // GP_DRAW_DRIVER_MASK
        if (a3 == 0 || a4 == 0 || a3 > 16384 || a4 > 16384 || a3 * a4 > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
        CtRd r = {in_buf, in_len, 0}; const uint8_t *ob, *mb, *gb, *pxb, *pyb; uint32_t n = 0;
        if (!cr_take(&r, 8, &ob) || !cr_take(&r, 24, &mb) || !cr_u32(&r, &n) || n > CT_MAX_UNITS) return ASPF_CT_INVALID_ARG;
        if (!cr_take(&r, (size_t)n * 2, &gb) || !cr_take(&r, (size_t)n * 8, &pxb) || !cr_take(&r, (size_t)n * 8, &pyb)) return ASPF_CT_INVALID_ARG;
        size_t w = (size_t)a3, h = (size_t)a4, len = w * h;
        rep[4] = len; if (len > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        float org[2], m[6]; memcpy(org, ob, 8); memcpy(m, mb, 24);
        memset(out_buf, 0, len);
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceGray();
        CGContextRef ctx = cs ? CGBitmapContextCreate(out_buf, w, h, 8, w, cs, kCGImageAlphaNone) : NULL;
        if (cs) CGColorSpaceRelease(cs);
        if (ctx && n > 0) {
            CGContextSetGrayFillColor(ctx, 1.0, 1.0);
            CGContextConcatCTM(ctx, CGAffineTransformMake(1, 0, 0, -1, -(CGFloat)org[0], (CGFloat)((double)h + org[1])));
            CGContextConcatCTM(ctx, CGAffineTransformMake(m[0], m[1], m[2], m[3], m[4], m[5]));
            CGGlyph *g = (CGGlyph *)malloc(n * 2);
            CGPoint *p = (CGPoint *)malloc(n * sizeof(CGPoint));
            if (g && p) {
                memcpy(g, gb, n * 2);
                for (uint32_t i = 0; i < n; i++) {
                    p[i].x = (CGFloat)bits_f64(rd_u64(pxb + i * 8));
                    p[i].y = (CGFloat)bits_f64(rd_u64(pyb + i * 8));
                }
                CTFontDrawGlyphs(f, g, p, n, ctx);
            }
            free(g); free(p);
        }
        if (ctx) CGContextRelease(ctx);
        CFRelease(f);
        return ctx ? ASPF_CT_OK : ASPF_CT_UNAVAILABLE;
    }
    if (subop == 54) { // GP_GLYPH_OUTLINE
        if (in_len < 24) return ASPF_CT_INVALID_ARG;
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        CtBuf b = {0}; cb_u32(&b, 0);
        GpOutlineCol o = {&b, {0}, 0, -1, 0, 0, GP_OK};
        memcpy(o.m, in_buf, 24);
        gpe = gpo_append_glyph(&o, f, (CGGlyph)(a3 & 0xFFFFu));
        CFRelease(f);
        if (gpe != GP_OK || b.err) { cb_free(&b); rep[5] = (uint64_t)(gpe != GP_OK ? gpe : GP_OUT_OF_MEMORY); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &o.count, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 55) { // GP_BREAK_GLYPH
        int32_t gpe = GP_OK;
        CTFontRef f = gp_make_scaled_font(a0, bits_f32((uint32_t)a1), (int32_t)a2, &gpe);
        if (!f) { rep[5] = (uint64_t)gpe; return ASPF_CT_NOT_FOUND; }
        UniChar sp = 0x20; CGGlyph g = 0;
        bool ok = CTFontGetGlyphsForCharacters(f, &sp, &g, 1) && g != 0;
        CFRelease(f);
        if (!ok) { rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_NOT_FOUND; }
        rep[0] = g; return ASPF_CT_OK;
    }
    if (subop == 60) { // DW_INTERN_FACE
        char fam[128]; size_t fn = in_len < 127 ? in_len : 127;
        if (fn && in_buf) memcpy(fam, in_buf, fn); else { memcpy(fam, "Helvetica", 9); fn = 9; }
        fam[fn] = 0;
        uint32_t wt = (uint32_t)a0, st = (uint32_t)a1;
        pthread_mutex_lock(&g_dw_mu);
        for (uint32_t i = 0; i < CT_DW_CAP; i++) {
            if (g_dw[i].font && g_dw[i].weight == wt && g_dw[i].style == st && strcmp(g_dw[i].family, fam) == 0) {
                pthread_mutex_unlock(&g_dw_mu);
                rep[0] = CT_DW_MAGIC | ((uint64_t)(i + 1) << 3); return ASPF_CT_OK;
            }
        }
        pthread_mutex_unlock(&g_dw_mu);
        CFStringRef cs = CFStringCreateWithBytes(NULL, (const UInt8 *)fam, (CFIndex)fn, kCFStringEncodingUTF8, false);
        CTFontRef f = cs ? CTFontCreateWithName(cs, 16.0, NULL) : NULL;
        if (cs) CFRelease(cs);
        if (!f) return ASPF_CT_NOT_FOUND;
        CTFontSymbolicTraits tr = (wt >= 700 ? kCTFontTraitBold : 0u) | (st != 0 ? kCTFontTraitItalic : 0u);
        if (tr != 0) {
            CTFontRef sf = CTFontCreateCopyWithSymbolicTraits(f, 0.0, NULL, tr, tr);
            if (sf) { CFRelease(f); f = sf; }
        }
        pthread_mutex_lock(&g_dw_mu);
        uint32_t slot = g_dw_cursor % CT_DW_CAP;
        g_dw_cursor = (slot + 1) % CT_DW_CAP;
        CTFontRef old = g_dw[slot].font;
        g_dw[slot].font = f; g_dw[slot].weight = wt; g_dw[slot].style = st;
        memcpy(g_dw[slot].family, fam, fn + 1);
        pthread_mutex_unlock(&g_dw_mu);
        if (old) CFRelease(old);
        rep[0] = CT_DW_MAGIC | ((uint64_t)(slot + 1) << 3); return ASPF_CT_OK;
    }
    if (subop == 61) { // DW_RASTER_GLYPH
        if ((a0 & CT_MAGIC_MASK) != CT_DW_MAGIC || (a0 & 7u) != 0) return ASPF_CT_NOT_FOUND;
        uint64_t idx = (a0 & ~CT_MAGIC_MASK) >> 3;
        if (idx < 1 || idx > CT_DW_CAP) return ASPF_CT_NOT_FOUND;
        float em = bits_f32((uint32_t)a2);
        if (!isfinite(em) || em <= 0.0f) return ASPF_CT_INVALID_ARG;
        pthread_mutex_lock(&g_dw_mu);
        CTFontRef base = g_dw[idx - 1].font ? (CTFontRef)CFRetain(g_dw[idx - 1].font) : NULL;
        pthread_mutex_unlock(&g_dw_mu);
        if (!base) return ASPF_CT_NOT_FOUND;
        CTFontRef f = CTFontCreateCopyWithAttributes(base, (CGFloat)em, NULL, NULL);
        CFRelease(base);
        if (!f) return ASPF_CT_NOT_FOUND;
        CGGlyph g = (CGGlyph)(a1 & 0xFFFFu);
        CGRect bb = CTFontGetBoundingRectsForGlyphs(f, kCTFontOrientationHorizontal, &g, NULL, 1);
        if (CGRectIsEmpty(bb) || bb.size.width <= 0.0 || bb.size.height <= 0.0) {
            CFRelease(f);
            uint32_t z[4] = {0, 0, 0, 0}; return ct_emit(out_buf, out_cap, rep, z, 16);
        }
        int32_t x0 = clamp_i32_d(floor(bb.origin.x)) - 1, y0 = clamp_i32_d(floor(bb.origin.y)) - 1;
        int32_t x1 = clamp_i32_d(ceil(bb.origin.x + bb.size.width)) + 1, y1 = clamp_i32_d(ceil(bb.origin.y + bb.size.height)) + 1;
        int64_t w = (int64_t)x1 - x0, h = (int64_t)y1 - y0;
        if (w <= 0 || h <= 0 || w > 4096 || h > 4096) { CFRelease(f); return ASPF_CT_INVALID_ARG; }
        size_t need = 16 + (size_t)(w * h); rep[4] = need;
        if (need > out_cap) { CFRelease(f); return ASPF_CT_BUFFER_TOO_SMALL; }
        uint32_t uw = (uint32_t)w, uh = (uint32_t)h; int32_t ox = x0, oy = -y1;
        memcpy(out_buf, &uw, 4); memcpy(out_buf + 4, &uh, 4); memcpy(out_buf + 8, &ox, 4); memcpy(out_buf + 12, &oy, 4);
        memset(out_buf + 16, 0, (size_t)(w * h));
        CGColorSpaceRef cs = CGColorSpaceCreateDeviceGray();
        CGContextRef ctx = cs ? CGBitmapContextCreate(out_buf + 16, uw, uh, 8, uw, cs, kCGImageAlphaNone) : NULL;
        if (cs) CGColorSpaceRelease(cs);
        if (ctx) {
            CGContextSetGrayFillColor(ctx, 1.0, 1.0);
            CGPoint pt = {-(CGFloat)x0, -(CGFloat)y0};
            CTFontDrawGlyphs(f, &g, &pt, 1, ctx);
            CGContextRelease(ctx);
        }
        CFRelease(f); return ctx ? ASPF_CT_OK : ASPF_CT_UNAVAILABLE;
    }
    if (subop == 62) { // GDI_GRADIENT_FILL
        if (a0 == 0 || a1 == 0 || a0 > 16384 || a1 > 16384) return ASPF_CT_INVALID_ARG;
        size_t w = (size_t)a0, h = (size_t)a1, np = w * h;
        if (np > CT_MAX_IO / 4) return ASPF_CT_INVALID_ARG;
        rep[4] = np * 4; if (np * 4 > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        CtRd r = {in_buf, in_len, 0}; uint32_t nv = 0, nm = 0;
        if (!cr_u32(&r, &nv) || !cr_u32(&r, &nm) || (nv & 3u) != 0) return ASPF_CT_INVALID_ARG;
        const uint8_t *vb, *mb;
        if (!cr_take(&r, (size_t)nv * 4, &vb) || !cr_take(&r, (size_t)nm * 4, &mb)) return ASPF_CT_INVALID_ARG;
        uint32_t vcnt = nv / 4;
        memset(out_buf, 0, np * 4);
        if (a2 == 0 || a2 == 1) { // RECT_H / RECT_V
            for (uint32_t i = 0; i + 1 < nm; i += 2) {
                uint32_t i0 = rd_u32(mb + i * 4), i1 = rd_u32(mb + i * 4 + 4);
                if (i0 >= vcnt || i1 >= vcnt) continue;
                int32_t x0 = rd_i32(vb + i0 * 16), y0 = rd_i32(vb + i0 * 16 + 4);
                int32_t x1 = rd_i32(vb + i1 * 16), y1 = rd_i32(vb + i1 * 16 + 4);
                uint32_t c0[4] = { rd_u16(vb + i0 * 16 + 8) >> 8, rd_u16(vb + i0 * 16 + 10) >> 8, rd_u16(vb + i0 * 16 + 12) >> 8, rd_u16(vb + i0 * 16 + 14) >> 8 };
                uint32_t c1[4] = { rd_u16(vb + i1 * 16 + 8) >> 8, rd_u16(vb + i1 * 16 + 10) >> 8, rd_u16(vb + i1 * 16 + 12) >> 8, rd_u16(vb + i1 * 16 + 14) >> 8 };
                int32_t lx = x0 < x1 ? x0 : x1, rx = x0 < x1 ? x1 : x0;
                int32_t ty = y0 < y1 ? y0 : y1, by = y0 < y1 ? y1 : y0;
                if (rx <= lx || by <= ty) continue;
                double span = (a2 == 0) ? (double)(x1 - x0) : (double)(y1 - y0);
                for (int32_t y = ty < 0 ? 0 : ty; y < by && y < (int32_t)h; y++) {
                    for (int32_t x = lx < 0 ? 0 : lx; x < rx && x < (int32_t)w; x++) {
                        double t = clamp01(((a2 == 0) ? (double)(x - x0) : (double)(y - y0)) / span);
                        uint32_t rv = (uint32_t)clamp_i32_d(c0[0] + (c1[0] - (double)c0[0]) * t) & 0xFFu;
                        uint32_t gv = (uint32_t)clamp_i32_d(c0[1] + (c1[1] - (double)c0[1]) * t) & 0xFFu;
                        uint32_t bv = (uint32_t)clamp_i32_d(c0[2] + (c1[2] - (double)c0[2]) * t) & 0xFFu;
                        uint32_t av = (uint32_t)clamp_i32_d(c0[3] + (c1[3] - (double)c0[3]) * t) & 0xFFu;
                        uint32_t px = (av << 24) | (rv << 16) | (gv << 8) | bv;
                        memcpy(out_buf + ((size_t)y * w + (size_t)x) * 4, &px, 4);
                    }
                }
            }
        } else if (a2 == 2) { // TRIANGLE
            for (uint32_t i = 0; i + 2 < nm; i += 3) {
                uint32_t idx[3] = { rd_u32(mb + i * 4), rd_u32(mb + i * 4 + 4), rd_u32(mb + i * 4 + 8) };
                if (idx[0] >= vcnt || idx[1] >= vcnt || idx[2] >= vcnt) continue;
                int32_t vx[3], vy[3]; uint32_t vc[3][4];
                for (int k = 0; k < 3; k++) {
                    vx[k] = rd_i32(vb + idx[k] * 16); vy[k] = rd_i32(vb + idx[k] * 16 + 4);
                    for (int c = 0; c < 4; c++) vc[k][c] = rd_u16(vb + idx[k] * 16 + 8 + c * 2) >> 8;
                }
                double det = (double)(vy[1] - vy[2]) * (vx[0] - vx[2]) + (double)(vx[2] - vx[1]) * (vy[0] - vy[2]);
                if (det == 0.0) continue;
                int32_t lx = vx[0] < vx[1] ? (vx[0] < vx[2] ? vx[0] : vx[2]) : (vx[1] < vx[2] ? vx[1] : vx[2]);
                int32_t rx = vx[0] > vx[1] ? (vx[0] > vx[2] ? vx[0] : vx[2]) : (vx[1] > vx[2] ? vx[1] : vx[2]);
                int32_t ty = vy[0] < vy[1] ? (vy[0] < vy[2] ? vy[0] : vy[2]) : (vy[1] < vy[2] ? vy[1] : vy[2]);
                int32_t by = vy[0] > vy[1] ? (vy[0] > vy[2] ? vy[0] : vy[2]) : (vy[1] > vy[2] ? vy[1] : vy[2]);
                for (int32_t y = ty < 0 ? 0 : ty; y <= by && y < (int32_t)h; y++) {
                    for (int32_t x = lx < 0 ? 0 : lx; x <= rx && x < (int32_t)w; x++) {
                        double l0 = ((double)(vy[1] - vy[2]) * (x - vx[2]) + (double)(vx[2] - vx[1]) * (y - vy[2])) / det;
                        double l1 = ((double)(vy[2] - vy[0]) * (x - vx[2]) + (double)(vx[0] - vx[2]) * (y - vy[2])) / det;
                        double l2 = 1.0 - l0 - l1;
                        if (l0 < -1e-6 || l1 < -1e-6 || l2 < -1e-6) continue;
                        uint32_t ch[4];
                        for (int c = 0; c < 4; c++) ch[c] = (uint32_t)clamp_i32_d(clamp01(l0)*vc[0][c] + clamp01(l1)*vc[1][c] + clamp01(l2)*vc[2][c]) & 0xFFu;
                        uint32_t px = (ch[3] << 24) | (ch[0] << 16) | (ch[1] << 8) | ch[2];
                        memcpy(out_buf + ((size_t)y * w + (size_t)x) * 4, &px, 4);
                    }
                }
            }
        } else return ASPF_CT_INVALID_ARG;
        return ASPF_CT_OK;
    }
    if (subop == 63) { // DW_SHAPE_RUNS: a0=weight, a1=style, a2=em_bits, a3=max_w_bits, a4=max_h_bits, a5=flags(bit0=nowrap,bit1=rtl)
        CtRd r = {in_buf, in_len, 0}; const uint8_t *fp; uint32_t fl = 0, nu = 0;
        if (!cr_lp(&r, &fp, &fl) || !cr_u32(&r, &nu) || nu > CT_MAX_UNITS) return ASPF_CT_INVALID_ARG;
        const uint8_t *ub; if (!cr_take(&r, (size_t)nu * 2, &ub)) return ASPF_CT_INVALID_ARG;
        float em = bits_f32((uint32_t)a2), max_w = bits_f32((uint32_t)a3), max_h = bits_f32((uint32_t)a4);
        if (!isfinite(em) || em <= 0.0f) em = 12.0f;
        uint64_t irep[6] = {0};
        int32_t irc = op_gdiplus_dw(60, a0, a1, 0, 0, 0, 0, fp, fl, NULL, 0, irep);
        if (irc != ASPF_CT_OK || irep[0] == 0) return ASPF_CT_NOT_FOUND;
        uint64_t fh = irep[0];
        uint64_t slot = (fh & ~CT_MAGIC_MASK) >> 3;
        pthread_mutex_lock(&g_dw_mu);
        CTFontRef base = (slot >= 1 && slot <= CT_DW_CAP && g_dw[slot - 1].font) ? (CTFontRef)CFRetain(g_dw[slot - 1].font) : NULL;
        pthread_mutex_unlock(&g_dw_mu);
        if (!base) return ASPF_CT_NOT_FOUND;
        CTFontRef f = CTFontCreateCopyWithAttributes(base, (CGFloat)em, NULL, NULL);
        CFRelease(base);
        if (!f) return ASPF_CT_NOT_FOUND;
        CtBuf b = {0}; cb_u32(&b, 0); uint32_t nruns = 0;
        if (nu > 0) {
            UniChar *u = (UniChar *)malloc((size_t)nu * 2);
            if (!u) { CFRelease(f); return ASPF_CT_UNAVAILABLE; }
            memcpy(u, ub, (size_t)nu * 2);
            CFStringRef str = CFStringCreateWithCharacters(NULL, u, (CFIndex)nu);
            int8_t bdir = (a5 & 2u) ? 1 : 0;
            CTParagraphStyleSetting set0 = {kCTParagraphStyleSpecifierBaseWritingDirection, 1, &bdir};
            CTParagraphStyleRef ps = CTParagraphStyleCreate(&set0, 1);
            const void *ks[2] = {kCTFontAttributeName, kCTParagraphStyleAttributeName};
            const void *vs[2] = {f, ps};
            CFDictionaryRef ad = (str && ps) ? CFDictionaryCreate(NULL, ks, vs, 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) : NULL;
            CFAttributedStringRef as = ad ? CFAttributedStringCreate(NULL, str, ad) : NULL;
            CTTypesetterRef ts = as ? CTTypesetterCreateWithAttributedString(as) : NULL;
            if (as) CFRelease(as); if (ad) CFRelease(ad); if (ps) CFRelease(ps); if (str) CFRelease(str);
            double line_h = CTFontGetAscent(f) + CTFontGetDescent(f) + fmax(0.0, CTFontGetLeading(f));
            double asc = CTFontGetAscent(f);
            if (line_h < 1.0) line_h = em;
            bool nowrap = (a5 & 1u) != 0 || !isfinite(max_w) || max_w <= 0.0f;
            double y_top = 0.0;
            uint32_t pos = 0;
            while (ts && pos < nu && !b.err) {
                uint32_t para_end = pos;
                while (para_end < nu && u[para_end] != 10 && u[para_end] != 13) para_end++;
                uint32_t p = pos;
                do {
                    uint32_t seg_end = para_end;
                    if (!nowrap && p < para_end) {
                        CFIndex fit = CTTypesetterSuggestLineBreak(ts, (CFIndex)p, (double)max_w);
                        if (fit <= 0) fit = 1;
                        if (p + (uint32_t)fit < para_end) seg_end = p + (uint32_t)fit;
                    }
                    if (isfinite(max_h) && max_h > 0.0f && y_top >= (double)max_h && nruns > 0) { p = para_end; break; }
                    if (p < seg_end) {
                        CTLineRef ln = CTTypesetterCreateLine(ts, CFRangeMake((CFIndex)p, (CFIndex)(seg_end - p)));
                        if (ln) {
                            CFArrayRef runs = CTLineGetGlyphRuns(ln);
                            for (CFIndex ri = 0; runs && ri < CFArrayGetCount(runs); ri++) {
                                CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, ri);
                                CFIndex gn = CTRunGetGlyphCount(run);
                                if (gn <= 0) continue;
                                CGGlyph *gs = (CGGlyph *)malloc((size_t)gn * 2);
                                CGSize *ad_v = (CGSize *)malloc((size_t)gn * sizeof(CGSize));
                                CGPoint *pt_v = (CGPoint *)malloc((size_t)gn * sizeof(CGPoint));
                                if (gs && ad_v && pt_v) {
                                    CTRunGetGlyphs(run, CFRangeMake(0, gn), gs);
                                    CTRunGetAdvances(run, CFRangeMake(0, gn), ad_v);
                                    CTRunGetPositions(run, CFRangeMake(0, gn), pt_v);
                                    cb_u64(&b, fh); cb_f32(&b, em);
                                    cb_f32(&b, (float)pt_v[0].x); cb_f32(&b, (float)(y_top + asc));
                                    cb_u32(&b, (uint32_t)gn);
                                    for (CFIndex j = 0; j < gn; j++) cb_u16(&b, gs[j]);
                                    for (CFIndex j = 0; j < gn; j++) cb_f32(&b, (float)ad_v[j].width);
                                    nruns++;
                                }
                                free(gs); free(ad_v); free(pt_v);
                            }
                            CFRelease(ln);
                        }
                    }
                    y_top += line_h;
                    p = seg_end;
                } while (p < para_end);
                pos = para_end;
                if (pos < nu && u[pos] == 13 && pos + 1 < nu && u[pos + 1] == 10) pos += 2;
                else if (pos < nu) pos += 1;
            }
            if (ts) CFRelease(ts);
            free(u);
        }
        CFRelease(f);
        if (b.err) { cb_free(&b); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &nruns, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    return ASPF_CT_NOT_SUPPORTED;
}

int32_t aspf_runner_ct_dispatch(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (!rep_u64) return ASPF_CT_INVALID_ARG;
    for (int i = 0; i < 6; i++) rep_u64[i] = 0;
    if (in_len > CT_MAX_IO || (in_len > 0 && !in_buf)) return ASPF_CT_INVALID_ARG;
    if (out_cap > 0 && !out_buf) return ASPF_CT_INVALID_ARG;
    if (subop == 0) { rep_u64[0] = 1u; return ASPF_CT_OK; }
    if (subop >= 1 && subop <= 18) {
        return op_gdi_font(subop, a0, a1, a2, a3, a4, a5, a6, a7, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    if (subop >= 20 && subop <= 32) {
        return op_path_icm_icu(subop, a0, a1, a2, a3, a4, a5, a6, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    if (subop >= 40 && subop <= 63) {
        return op_gdiplus_dw(subop, a0, a1, a2, a3, a4, a5, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    return ASPF_CT_NOT_SUPPORTED;
}

#endif // __APPLE__
