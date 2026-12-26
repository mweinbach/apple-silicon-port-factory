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
#include <ImageIO/ImageIO.h>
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
    if (subop == 19) { // FONT_DISCOVER_SESSION: a0=0 probe CoreText, a0=1 validate SFNT
        if (in_len == 0 || (a0 == 0 && in_len > 4096)) return ASPF_CT_INVALID_ARG;
        if (a0 == 1) {
            uint32_t *offs = NULL; size_t cnt = 0;
            if (!sfnt_offsets(in_buf, in_len, &offs, &cnt)) { rep[0] = 0; return ASPF_CT_OK; }
            free(offs);
            CFDataRef data = CFDataCreate(NULL, in_buf, (CFIndex)in_len);
            CFArrayRef descs = data ? CTFontManagerCreateFontDescriptorsFromData(data) : NULL;
            CFIndex found = descs ? CFArrayGetCount(descs) : 0;
            if (descs) CFRelease(descs);
            if (data) CFRelease(data);
            rep[0] = found > 0 ? 1u : 0u;
            rep[1] = found > 0 ? (uint64_t)found : 0u;
            return ASPF_CT_OK;
        }
        if (a0 != 0) return ASPF_CT_INVALID_ARG;
        for (uint32_t i = 0; i < in_len; i++) {
            if (in_buf[i] == 0) { rep[0] = 0; return ASPF_CT_OK; }
        }
        char *needle = (char *)malloc((size_t)in_len + 1u);
        if (!needle) return ASPF_CT_UNAVAILABLE;
        memcpy(needle, in_buf, in_len);
        needle[in_len] = '\0';
        ascii_lower_buf(needle, in_len);
        bool matched = false;
        CTFontCollectionRef coll = CTFontCollectionCreateFromAvailableFonts(NULL);
        CFArrayRef descs = coll ? CTFontCollectionCreateMatchingFontDescriptors(coll) : NULL;
        const CFStringRef name_attrs[3] = {
            kCTFontFamilyNameAttribute, kCTFontDisplayNameAttribute, kCTFontNameAttribute
        };
        if (descs) {
            CFIndex n = CFArrayGetCount(descs);
            for (CFIndex i = 0; i < n && !matched; i++) {
                CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, i);
                for (int k = 0; k < 3 && !matched; k++) {
                    CFTypeRef v = CTFontDescriptorCopyAttribute(d, name_attrs[k]);
                    if (v) {
                        if (CFGetTypeID(v) == CFStringGetTypeID()) {
                            size_t sl = 0;
                            char *s = cfstr_to_utf8((CFStringRef)v, &sl);
                            if (s) {
                                if (sl == in_len) {
                                    ascii_lower_buf(s, sl);
                                    if (memcmp(s, needle, in_len) == 0) matched = true;
                                }
                                free(s);
                            }
                        }
                        CFRelease(v);
                    }
                }
                if (!matched) {
                    CFTypeRef uv = CTFontDescriptorCopyAttribute(d, kCTFontURLAttribute);
                    if (uv) {
                        if (CFGetTypeID(uv) == CFURLGetTypeID()) {
                            CFStringRef base = CFURLCopyLastPathComponent((CFURLRef)uv);
                            if (base) {
                                size_t sl = 0;
                                char *s = cfstr_to_utf8(base, &sl);
                                if (s) {
                                    if (sl == in_len) {
                                        ascii_lower_buf(s, sl);
                                        if (memcmp(s, needle, in_len) == 0) matched = true;
                                    }
                                    free(s);
                                }
                                CFRelease(base);
                            }
                        }
                        CFRelease(uv);
                    }
                }
            }
            CFRelease(descs);
        }
        if (coll) CFRelease(coll);
        free(needle);
        rep[0] = matched ? 1u : 0u;
        return ASPF_CT_OK;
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

// ---- Subop implementations: Wave 25 GDI+ blit, blob caches, metadata, JPEG (64..78) ----

enum {
    W25_BLOB_CAP = 256,
    W25_BLOB_MAX_TOTAL = 32 * 1024 * 1024,
    W25_PROPS_MAX_ITEMS = 8192,
    W25_PROPS_MAX_SRC = 4096,
    W25_PROPS_MAX_FRAMES = 1024,
    W25_BLT_HDR_U32 = 36,
    W25_BLT_HDR_BYTES = W25_BLT_HDR_U32 * 4,
    W25_TAG_BYTE = 1,
    W25_TAG_ASCII = 2,
    W25_TAG_SHORT = 3,
    W25_TAG_LONG = 4,
    W25_TAG_RATIONAL = 5,
    W25_CODEC_JPEG = 2,
    W25_CODEC_GIF = 3,
    W25_CODEC_TIFF = 4,
    W25_CODEC_PNG = 5
};

static const uint8_t k_w25_guid_jpeg[16] = {
    0xAE, 0x3C, 0x6B, 0xB9, 0x28, 0x07, 0xD3, 0x11, 0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E
};
static const uint8_t k_w25_guid_png[16] = {
    0xAF, 0x3C, 0x6B, 0xB9, 0x28, 0x07, 0xD3, 0x11, 0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E
};
static const uint8_t k_w25_guid_gif[16] = {
    0xB0, 0x3C, 0x6B, 0xB9, 0x28, 0x07, 0xD3, 0x11, 0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E
};
static const uint8_t k_w25_guid_tiff[16] = {
    0xB1, 0x3C, 0x6B, 0xB9, 0x28, 0x07, 0xD3, 0x11, 0x9D, 0x7B, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E
};
static const uint32_t k_w25_srgb_chroma[8] = {
    31270u, 32900u, 64000u, 33000u, 30000u, 60000u, 15000u, 6000u
};
static const struct { const char *key; uint16_t id; } k_w25_png_text[7] = {
    {"Title", 0x0320u}, {"Author", 0x013Bu}, {"Description", 0x010Eu},
    {"Copyright", 0x8298u}, {"Software", 0x0131u}, {"Source", 0x0110u},
    {"Comment", 0x9286u}
};

static bool w25_cr_u8(CtRd *r, uint8_t *v) {
    const uint8_t *q; if (!cr_take(r, 1u, &q)) return false; *v = *q; return true;
}
static bool w25_cr_u16(CtRd *r, uint16_t *v) {
    const uint8_t *q; if (!cr_take(r, 2u, &q)) return false; *v = rd_u16(q); return true;
}
static void w25_wr_be16(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)(v >> 8); p[1] = (uint8_t)v;
}
static void w25_wr_be32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v;
}
static void w25_wr_le16(uint8_t *p, uint16_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8);
}
static void w25_wr_le32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)v; p[1] = (uint8_t)(v >> 8);
    p[2] = (uint8_t)(v >> 16); p[3] = (uint8_t)(v >> 24);
}
static void w25_cb_be32(CtBuf *b, uint32_t v) {
    uint8_t tmp[4]; w25_wr_be32(tmp, v); cb_put(b, tmp, 4u);
}
static void w25_cb_align2(CtBuf *b) {
    if ((b->len & 1u) != 0u) cb_u8(b, 0u);
}

// ---- Bounded LRU blob caches for subops 65 (metafile) and 72 (encoded source) ----

typedef struct {
    uint64_t key;
    uint64_t aux;
    uint64_t seq;
    uint8_t *data;
    size_t len;
    bool live;
} W25BlobEntry;

typedef struct {
    pthread_mutex_t mu;
    W25BlobEntry entries[W25_BLOB_CAP];
    size_t total;
    uint64_t clock;
} W25BlobCache;

static W25BlobCache g_w25_mf_cache = { .mu = PTHREAD_MUTEX_INITIALIZER };
static W25BlobCache g_w25_enc_cache = { .mu = PTHREAD_MUTEX_INITIALIZER };

static void w25_blob_evict_one(W25BlobCache *c) {
    int best = -1;
    uint64_t best_seq = UINT64_MAX;
    for (int i = 0; i < W25_BLOB_CAP; i++) {
        if (c->entries[i].live && c->entries[i].seq < best_seq) {
            best_seq = c->entries[i].seq;
            best = i;
        }
    }
    if (best >= 0) {
        free(c->entries[best].data);
        c->total -= c->entries[best].len;
        memset(&c->entries[best], 0, sizeof(c->entries[best]));
    }
}

static int32_t w25_blob_op(
    W25BlobCache *c, uint64_t cmd, uint64_t key, uint64_t aux,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep
) {
    if (key == 0u) return ASPF_CT_INVALID_ARG;
    if (cmd == 0u) { // get
        pthread_mutex_lock(&c->mu);
        for (int i = 0; i < W25_BLOB_CAP; i++) {
            if (c->entries[i].live && c->entries[i].key == key) {
                size_t n = c->entries[i].len;
                rep[0] = c->entries[i].aux;
                rep[4] = (uint64_t)n;
                if (n > (size_t)out_cap) {
                    pthread_mutex_unlock(&c->mu);
                    return ASPF_CT_BUFFER_TOO_SMALL;
                }
                if (n > 0u && out_buf && c->entries[i].data) memcpy(out_buf, c->entries[i].data, n);
                c->entries[i].seq = ++c->clock;
                pthread_mutex_unlock(&c->mu);
                return ASPF_CT_OK;
            }
        }
        pthread_mutex_unlock(&c->mu);
        return ASPF_CT_NOT_FOUND;
    }
    if (cmd == 1u) { // put
        if (in_len > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
        uint8_t *copy = NULL;
        if (in_len > 0u) {
            copy = (uint8_t *)malloc(in_len);
            if (!copy) return ASPF_CT_UNAVAILABLE;
            memcpy(copy, in_buf, in_len);
        }
        pthread_mutex_lock(&c->mu);
        int slot = -1;
        for (int i = 0; i < W25_BLOB_CAP; i++) {
            if (c->entries[i].live && c->entries[i].key == key) {
                free(c->entries[i].data);
                c->total -= c->entries[i].len;
                memset(&c->entries[i], 0, sizeof(c->entries[i]));
                slot = i;
                break;
            }
        }
        while (c->total > (size_t)W25_BLOB_MAX_TOTAL - (size_t)in_len) {
            size_t before = c->total;
            w25_blob_evict_one(c);
            if (c->total == before) break;
        }
        if (slot < 0) {
            for (int i = 0; i < W25_BLOB_CAP; i++) {
                if (!c->entries[i].live) { slot = i; break; }
            }
        }
        if (slot < 0) {
            w25_blob_evict_one(c);
            for (int i = 0; i < W25_BLOB_CAP; i++) {
                if (!c->entries[i].live) { slot = i; break; }
            }
        }
        if (slot < 0) {
            pthread_mutex_unlock(&c->mu);
            free(copy);
            return ASPF_CT_UNAVAILABLE;
        }
        c->entries[slot].key = key;
        c->entries[slot].aux = aux;
        c->entries[slot].seq = ++c->clock;
        c->entries[slot].data = copy;
        c->entries[slot].len = in_len;
        c->entries[slot].live = true;
        c->total += in_len;
        pthread_mutex_unlock(&c->mu);
        return ASPF_CT_OK;
    }
    if (cmd == 2u) { // remove
        pthread_mutex_lock(&c->mu);
        for (int i = 0; i < W25_BLOB_CAP; i++) {
            if (c->entries[i].live && c->entries[i].key == key) {
                free(c->entries[i].data);
                c->total -= c->entries[i].len;
                memset(&c->entries[i], 0, sizeof(c->entries[i]));
                break;
            }
        }
        pthread_mutex_unlock(&c->mu);
        return ASPF_CT_OK;
    }
    return ASPF_CT_INVALID_ARG;
}

// ---- Subop 64: GDI blit tile (PatBlt / StretchBlt / MaskBlt / PlgBlt) ----

static uint8_t w25_rop3_u8(uint8_t code, uint8_t p, uint8_t s, uint8_t d) {
    uint8_t r = 0u;
    if (code & 0x01u) r |= (uint8_t)(~p & ~s & ~d);
    if (code & 0x02u) r |= (uint8_t)(~p & ~s &  d);
    if (code & 0x04u) r |= (uint8_t)(~p &  s & ~d);
    if (code & 0x08u) r |= (uint8_t)(~p &  s &  d);
    if (code & 0x10u) r |= (uint8_t)( p & ~s & ~d);
    if (code & 0x20u) r |= (uint8_t)( p & ~s &  d);
    if (code & 0x40u) r |= (uint8_t)( p &  s & ~d);
    if (code & 0x80u) r |= (uint8_t)( p &  s &  d);
    return r;
}

static uint32_t w25_rop3_px(uint8_t code, uint32_t p, uint32_t s, uint32_t d) {
    uint32_t b0 = w25_rop3_u8(code, (uint8_t)p, (uint8_t)s, (uint8_t)d);
    uint32_t b1 = w25_rop3_u8(code, (uint8_t)(p >> 8), (uint8_t)(s >> 8), (uint8_t)(d >> 8));
    uint32_t b2 = w25_rop3_u8(code, (uint8_t)(p >> 16), (uint8_t)(s >> 16), (uint8_t)(d >> 16));
    uint32_t b3 = w25_rop3_u8(code, (uint8_t)(p >> 24), (uint8_t)(s >> 24), (uint8_t)(d >> 24));
    return b0 | (b1 << 8) | (b2 << 16) | (b3 << 24);
}

static uint32_t w25_cr_to_argb(uint32_t cr) {
    return 0xFF000000u | ((cr & 0xFFu) << 16) | (cr & 0xFF00u) | ((cr >> 16) & 0xFFu);
}

static bool w25_rop_uses_src(uint8_t c) { return ((c >> 2) & 0x33u) != (c & 0x33u); }
static bool w25_rop_uses_pat(uint8_t c) { return ((c >> 4) & 0x0Fu) != (c & 0x0Fu); }

static bool w25_hatch_hit(uint32_t style, uint32_t hx, uint32_t hy) {
    switch (style) {
    case 0u: return hy == 3u;
    case 1u: return hx == 3u;
    case 2u: return hx == hy;
    case 3u: return (hx + hy) == 7u;
    case 4u: return hx == 3u || hy == 3u;
    case 5u: return hx == hy || (hx + hy) == 7u;
    default: return false;
    }
}

static bool w25_eval_brush(
    int32_t dx, int32_t dy, bool has_brush, uint32_t br_kind, uint32_t br_argb,
    uint32_t br_hatch, uint32_t br_tw, uint32_t br_th, const uint8_t *br_tex,
    bool opaque, uint32_t bg_argb, int32_t ox, int32_t oy, uint32_t *out_p
) {
    if (!has_brush || br_kind == 0u) return false;
    if (br_kind == 1u) { *out_p = br_argb; return true; }
    if (br_kind == 2u) {
        uint32_t hx = ((uint32_t)dx - (uint32_t)ox) & 7u;
        uint32_t hy = ((uint32_t)dy - (uint32_t)oy) & 7u;
        if (w25_hatch_hit(br_hatch, hx, hy)) { *out_p = br_argb; return true; }
        if (!opaque) return false;
        *out_p = bg_argb; return true;
    }
    if (br_kind == 3u && br_tw > 0u && br_th > 0u && br_tex) {
        int64_t rx = (int64_t)dx - (int64_t)ox;
        int64_t ry = (int64_t)dy - (int64_t)oy;
        int64_t tw = (int64_t)br_tw, th = (int64_t)br_th;
        uint32_t tx = (uint32_t)(((rx % tw) + tw) % tw);
        uint32_t ty = (uint32_t)(((ry % th) + th) % th);
        *out_p = rd_u32(br_tex + ((size_t)ty * br_tw + tx) * 4u);
        return true;
    }
    *out_p = 0xFFFFFFFFu;
    return true;
}

static bool w25_sample_src(
    double lx, double ly, const double sm[6], bool sm_ident,
    uint32_t sw, uint32_t sh, const uint8_t *src_px, uint32_t *out_s
) {
    if (sw == 0u || sh == 0u || !src_px) return false;
    double fx = sm_ident ? lx : (lx * sm[0] + ly * sm[2] + sm[4]);
    double fy = sm_ident ? ly : (lx * sm[1] + ly * sm[3] + sm[5]);
    if (!isfinite(fx) || !isfinite(fy)) return false;
    int64_t ix = (int64_t)floor(fx);
    int64_t iy = (int64_t)floor(fy);
    if (ix < 0 || iy < 0 || ix >= (int64_t)sw || iy >= (int64_t)sh) return false;
    *out_s = rd_u32(src_px + ((size_t)iy * sw + (size_t)ix) * 4u);
    return true;
}

static bool w25_blt_cg_halftone(
    uint8_t *dst, uint32_t dw, uint32_t dh, int32_t p0x, int32_t p0y, int32_t w_r, int32_t h_r,
    const uint8_t *src, uint32_t sw, uint32_t sh, int32_t sx, int32_t sy, int32_t srw, int32_t srh
) {
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    if (!cs) return false;
    CGBitmapInfo bi = (CGBitmapInfo)kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaNoneSkipFirst;
    CFDataRef sdata = CFDataCreate(NULL, src, (CFIndex)((size_t)sw * sh * 4u));
    CGDataProviderRef prov = sdata ? CGDataProviderCreateWithCFData(sdata) : NULL;
    CGImageRef simg = prov ? CGImageCreate(sw, sh, 8, 32, (size_t)sw * 4u, cs, bi, prov, NULL, false, kCGRenderingIntentDefault) : NULL;
    CGImageRef crop = simg ? CGImageCreateWithImageInRect(simg, CGRectMake((CGFloat)sx, (CGFloat)sy, (CGFloat)srw, (CGFloat)srh)) : NULL;
    CGContextRef ctx = crop ? CGBitmapContextCreate(dst, dw, dh, 8, (size_t)dw * 4u, cs, bi) : NULL;
    bool ok = false;
    if (ctx) {
        CGContextSetBlendMode(ctx, kCGBlendModeCopy);
        CGContextSetInterpolationQuality(ctx, kCGInterpolationHigh);
        CGFloat cy = (CGFloat)dh - (CGFloat)p0y - (CGFloat)h_r;
        CGContextDrawImage(ctx, CGRectMake((CGFloat)p0x, cy, (CGFloat)w_r, (CGFloat)h_r), crop);
        CGContextRelease(ctx);
        ok = true;
    }
    if (crop) CGImageRelease(crop);
    if (simg) CGImageRelease(simg);
    if (prov) CGDataProviderRelease(prov);
    if (sdata) CFRelease(sdata);
    CGColorSpaceRelease(cs);
    return ok;
}

static int32_t w25_op_gdi_blt_tile(
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep
) {
    if (in_len < W25_BLT_HDR_BYTES) return ASPF_CT_INVALID_ARG;
    uint32_t h[W25_BLT_HDR_U32];
    for (int i = 0; i < W25_BLT_HDR_U32; i++) h[i] = rd_u32(in_buf + (size_t)i * 4u);
    uint32_t ty = h[0], op = h[1], dw = h[2], dh = h[3];
    if (dw == 0u || dh == 0u || dw > 16384u || dh > 16384u) return ASPF_CT_INVALID_ARG;
    uint64_t dpx64 = (uint64_t)dw * dh;
    if (dpx64 > CT_MAX_IO / 4u) return ASPF_CT_INVALID_ARG;
    size_t dst_bytes = (size_t)(dpx64 * 4u);

    int32_t p0x = (int32_t)h[4], p0y = (int32_t)h[5];
    int32_t p1x = (int32_t)h[6], p1y = (int32_t)h[7];
    int32_t p2x = (int32_t)h[8], p2y = (int32_t)h[9];
    uint32_t sw = h[10], sh = h[11];
    int32_t sx = (int32_t)h[12], sy = (int32_t)h[13], srw = (int32_t)h[14], srh = (int32_t)h[15];
    double sm[6];
    for (int i = 0; i < 6; i++) {
        sm[i] = (double)bits_f32(h[16 + i]);
        if (!isfinite(sm[i])) return ASPF_CT_INVALID_ARG;
    }
    bool sm_ident = (sm[0] == 1.0 && sm[1] == 0.0 && sm[2] == 0.0 && sm[3] == 1.0 && sm[4] == 0.0 && sm[5] == 0.0);
    uint32_t mw = h[22], mh = h[23];
    int32_t mx = (int32_t)h[24], my = (int32_t)h[25];
    int32_t stretch_mode = (int32_t)h[26];
    bool has_brush = (h[27] & 1u) != 0u;
    bool opaque = (h[27] & 2u) != 0u;
    uint32_t br_kind = h[28], br_argb = w25_cr_to_argb(h[29]), br_hatch = h[30];
    uint32_t br_tw = h[31], br_th = h[32], bg_argb = w25_cr_to_argb(h[33]);
    int32_t ox = (int32_t)h[34], oy = (int32_t)h[35];

    if (sw > 16384u || sh > 16384u || mw > 16384u || mh > 16384u || br_tw > 16384u || br_th > 16384u) {
        return ASPF_CT_INVALID_ARG;
    }
    size_t src_bytes = (size_t)sw * sh * 4u;
    size_t msk_bytes = (size_t)mw * mh;
    size_t br_bytes = (size_t)br_tw * br_th * 4u;
    size_t off = W25_BLT_HDR_BYTES;
    if (dst_bytes > in_len - off) return ASPF_CT_INVALID_ARG;
    const uint8_t *dst_in = in_buf + off; off += dst_bytes;
    if (src_bytes > in_len - off) return ASPF_CT_INVALID_ARG;
    const uint8_t *src_px = in_buf + off; off += src_bytes;
    if (msk_bytes > in_len - off) return ASPF_CT_INVALID_ARG;
    const uint8_t *msk_px = in_buf + off; off += msk_bytes;
    if (br_bytes > in_len - off) return ASPF_CT_INVALID_ARG;
    const uint8_t *br_tex = in_buf + off;

    rep[0] = dw; rep[1] = dh; rep[4] = dst_bytes;
    if (dst_bytes > (size_t)out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
    uint8_t *dst = (uint8_t *)malloc(dst_bytes);
    if (!dst) return ASPF_CT_UNAVAILABLE;
    memcpy(dst, dst_in, dst_bytes);

    uint8_t fg_rop = (uint8_t)((op >> 16) & 0xFFu);
    uint8_t bg_rop = (ty == 78u) ? (uint8_t)((op >> 24) & 0xFFu) : fg_rop;

    if (ty == 79u) { // PlgBlt
        if (srw != 0 && srh != 0 && sw > 0u && sh > 0u) {
            double e1x = (double)p1x - (double)p0x, e1y = (double)p1y - (double)p0y;
            double e2x = (double)p2x - (double)p0x, e2y = (double)p2y - (double)p0y;
            double det = e1x * e2y - e1y * e2x;
            if (det != 0.0 && isfinite(det)) {
                double inv_det = 1.0 / det;
                double abs_srw = fabs((double)srw), abs_srh = fabs((double)srh);
                for (uint32_t dy = 0u; dy < dh; dy++) {
                    double qy = (double)dy + 0.5 - (double)p0y;
                    for (uint32_t dx = 0u; dx < dw; dx++) {
                        double qx = (double)dx + 0.5 - (double)p0x;
                        double u = (qx * e2y - qy * e2x) * inv_det;
                        double v = (e1x * qy - e1y * qx) * inv_det;
                        if (u < 0.0 || u >= 1.0 || v < 0.0 || v >= 1.0) continue;
                        if (mw > 0u && mh > 0u) {
                            int64_t mix = (int64_t)mx + (int64_t)floor(u * abs_srw);
                            int64_t miy = (int64_t)my + (int64_t)floor(v * abs_srh);
                            if (mix < 0 || miy < 0 || mix >= (int64_t)mw || miy >= (int64_t)mh) continue;
                            if (msk_px[(size_t)miy * mw + (size_t)mix] == 0u) continue;
                        }
                        double lx = (double)sx + floor(u * (double)srw);
                        double ly = (double)sy + floor(v * (double)srh);
                        uint32_t sp = 0u;
                        if (w25_sample_src(lx, ly, sm, sm_ident, sw, sh, src_px, &sp)) {
                            w25_wr_le32(dst + ((size_t)dy * dw + dx) * 4u, sp);
                        }
                    }
                }
            }
        }
    } else {
        int64_t w_r = (int64_t)p1x - (int64_t)p0x;
        int64_t h_r = (int64_t)p2y - (int64_t)p0y;
        bool has_src = (sw > 0u && sh > 0u);
        if (ty == 78u && (srw == 0 || srh == 0)) {
            free(dst);
            rep[5] = GP_GENERIC_ERROR;
            return ASPF_CT_INVALID_ARG;
        }
        bool cg_done = false;
        if (ty != 78u && has_src && mw == 0u && stretch_mode == 4 && fg_rop == 0xCCu && sm_ident
            && srw > 0 && srh > 0 && w_r > 0 && h_r > 0
            && w_r <= 16384 && h_r <= 16384
            && sx >= 0 && sy >= 0 && (int64_t)sx + srw <= (int64_t)sw && (int64_t)sy + srh <= (int64_t)sh) {
            cg_done = w25_blt_cg_halftone(dst, dw, dh, p0x, p0y, (int32_t)w_r, (int32_t)h_r, src_px, sw, sh, sx, sy, srw, srh);
        }
        if (!cg_done && w_r != 0 && h_r != 0 && !(ty != 78u && !has_src && has_brush && br_kind == 0u)) {
            int64_t x0 = p0x < p1x ? p0x : p1x;
            int64_t x1 = p0x > p1x ? p0x : p1x;
            int64_t y0 = p0y < p2y ? p0y : p2y;
            int64_t y1 = p0y > p2y ? p0y : p2y;
            if (x0 < 0) x0 = 0;
            if (y0 < 0) y0 = 0;
            if (x1 > (int64_t)dw) x1 = (int64_t)dw;
            if (y1 > (int64_t)dh) y1 = (int64_t)dh;
            bool need_src_any = has_src && (srw != 0 && srh != 0) && (w25_rop_uses_src(fg_rop) || w25_rop_uses_src(bg_rop));
            bool can_combine = (ty != 78u) && need_src_any && sm_ident && (stretch_mode == 1 || stretch_mode == 2)
                && srw > 0 && srh > 0 && w_r > 0 && h_r > 0;
            for (int64_t dy = y0; dy < y1; dy++) {
                double v = ((double)dy + 0.5 - (double)p0y) / (double)h_r;
                for (int64_t dx = x0; dx < x1; dx++) {
                    double u = ((double)dx + 0.5 - (double)p0x) / (double)w_r;
                    uint8_t code = fg_rop;
                    if (ty == 78u && mw > 0u && mh > 0u) {
                        int64_t mix = (int64_t)mx + (int64_t)floor(u * fabs((double)srw));
                        int64_t miy = (int64_t)my + (int64_t)floor(v * fabs((double)srh));
                        if (mix >= 0 && miy >= 0 && mix < (int64_t)mw && miy < (int64_t)mh) {
                            if (msk_px[(size_t)miy * mw + (size_t)mix] == 0u) code = bg_rop;
                        }
                    }
                    uint32_t p_col = 0xFFFFFFFFu;
                    if (w25_rop_uses_pat(code)) {
                        if (!w25_eval_brush((int32_t)dx, (int32_t)dy, has_brush, br_kind, br_argb,
                                br_hatch, br_tw, br_th, br_tex, opaque, bg_argb, ox, oy, &p_col)) {
                            continue;
                        }
                    }
                    uint32_t s_col = 0u;
                    if (w25_rop_uses_src(code)) {
                        if (!need_src_any) continue;
                        if (can_combine) {
                            int64_t rx0 = ((dx - p0x) * srw) / w_r;
                            int64_t rx1 = ((dx - p0x + 1) * srw) / w_r;
                            int64_t ry0 = ((dy - p0y) * srh) / h_r;
                            int64_t ry1 = ((dy - p0y + 1) * srh) / h_r;
                            if (rx1 <= rx0) rx1 = rx0 + 1;
                            if (ry1 <= ry0) ry1 = ry0 + 1;
                            if (rx1 > srw) rx1 = srw;
                            if (ry1 > srh) ry1 = srh;
                            bool got = false;
                            for (int64_t cy = ry0; cy < ry1; cy++) {
                                for (int64_t cx = rx0; cx < rx1; cx++) {
                                    uint32_t sp = 0u;
                                    if (w25_sample_src((double)(sx + cx), (double)(sy + cy), sm, true, sw, sh, src_px, &sp)) {
                                        if (!got) { s_col = sp; got = true; }
                                        else if (stretch_mode == 1) s_col &= sp;
                                        else s_col |= sp;
                                    }
                                }
                            }
                            if (!got) continue;
                        } else {
                            double lx = (double)sx + floor(u * (double)srw);
                            double ly = (double)sy + floor(v * (double)srh);
                            if (!w25_sample_src(lx, ly, sm, sm_ident, sw, sh, src_px, &s_col)) continue;
                        }
                    }
                    uint8_t *dp = dst + ((size_t)dy * dw + (size_t)dx) * 4u;
                    uint32_t d_col = rd_u32(dp);
                    w25_wr_le32(dp, w25_rop3_px(code, p_col, s_col, d_col));
                }
            }
        }
    }
    memcpy(out_buf, dst, dst_bytes);
    free(dst);
    rep[5] = GP_OK;
    return ASPF_CT_OK;
}

// ---- Subops 73..77: GDI+ properties & indexed TIFF (port of encode.rs + strip.rs) ----

typedef struct {
    uint32_t id;
    uint16_t kind;
    uint8_t edited;
    const uint8_t *data;
    uint32_t len;
} W25PropItem;

typedef struct {
    const uint8_t *desc;
    uint32_t desc_len;
} W25SrcItem;

typedef struct {
    uint8_t raw_format[16];
    uint32_t source_frame;
    W25PropItem *items;
    uint32_t num_items;
    W25SrcItem *src;
    uint32_t num_src;
} W25Props;

static void w25_props_free(W25Props *p) {
    free(p->items); free(p->src);
    p->items = NULL; p->src = NULL; p->num_items = 0u; p->num_src = 0u;
}

static bool w25_props_read(CtRd *r, W25Props *p) {
    memset(p, 0, sizeof(*p));
    const uint8_t *rf = NULL;
    if (!cr_take(r, 16u, &rf)) return false;
    memcpy(p->raw_format, rf, 16u);
    if (!cr_u32(r, &p->source_frame) || !cr_u32(r, &p->num_items) || p->num_items > W25_PROPS_MAX_ITEMS) return false;
    if (p->num_items > 0u) {
        p->items = (W25PropItem *)calloc(p->num_items, sizeof(W25PropItem));
        if (!p->items) return false;
        for (uint32_t i = 0u; i < p->num_items; i++) {
            uint8_t pad = 0u;
            if (!cr_u32(r, &p->items[i].id) || !w25_cr_u16(r, &p->items[i].kind)
                || !w25_cr_u8(r, &p->items[i].edited) || !w25_cr_u8(r, &pad)
                || !cr_lp(r, &p->items[i].data, &p->items[i].len)) {
                w25_props_free(p); return false;
            }
        }
    }
    if (!cr_u32(r, &p->num_src) || p->num_src > W25_PROPS_MAX_SRC) { w25_props_free(p); return false; }
    if (p->num_src > 0u) {
        p->src = (W25SrcItem *)calloc(p->num_src, sizeof(W25SrcItem));
        if (!p->src) { w25_props_free(p); return false; }
        for (uint32_t i = 0u; i < p->num_src; i++) {
            uint32_t pos_ignored = 0u, dlen = 0u;
            const uint8_t *dptr = NULL;
            if (!cr_lp(r, &p->src[i].desc, &p->src[i].desc_len) || p->src[i].desc_len > 64u
                || !cr_u32(r, &pos_ignored) || !cr_lp(r, &dptr, &dlen)) {
                w25_props_free(p); return false;
            }
        }
    }
    return true;
}

static bool w25_prop_selected(const W25Props *p, const W25PropItem *it, const uint8_t fmt[16]) {
    return it->edited != 0u || memcmp(p->raw_format, fmt, 16u) == 0;
}

static const W25PropItem *w25_prop_find(const W25Props *p, const uint8_t fmt[16], uint16_t id, uint16_t kind) {
    for (uint32_t i = 0u; i < p->num_items; i++) {
        if (w25_prop_selected(p, &p->items[i], fmt) && p->items[i].id == id && p->items[i].kind == kind) {
            return &p->items[i];
        }
    }
    return NULL;
}

static bool w25_text_clean(const uint8_t *d, uint32_t n, uint32_t *out_n) {
    if (n > 0u && d[n - 1u] == 0u) n--;
    if (n == 0u) return false;
    for (uint32_t i = 0u; i < n; i++) if (d[i] == 0u) return false;
    *out_n = n;
    return true;
}

static uint32_t w25_crc32(const uint8_t *d, size_t n) {
    uint32_t v = 0xFFFFFFFFu;
    for (size_t i = 0u; i < n; i++) {
        v ^= d[i];
        for (int b = 0; b < 8; b++) v = (v & 1u) ? ((v >> 1) ^ 0xEDB88320u) : (v >> 1);
    }
    return ~v;
}

static uint32_t w25_png_chunk3(
    CtBuf *out, const char kind[4],
    const uint8_t *p0, size_t n0, const uint8_t *p1, size_t n1, const uint8_t *p2, size_t n2
) {
    size_t len = n0 + n1 + n2;
    if (len > CT_MAX_IO) return GP_OUT_OF_MEMORY;
    w25_cb_be32(out, (uint32_t)len);
    size_t start = out->len;
    cb_put(out, kind, 4u);
    cb_put(out, p0, n0);
    cb_put(out, p1, n1);
    cb_put(out, p2, n2);
    if (out->err) return GP_OUT_OF_MEMORY;
    w25_cb_be32(out, w25_crc32(out->data + start, out->len - start));
    return out->err ? GP_OUT_OF_MEMORY : GP_OK;
}

static bool w25_parse_dec_u(const uint8_t *s, size_t n, uint32_t *out) {
    uint32_t v = 0u;
    for (size_t i = 0u; i < n; i++) {
        if (s[i] < '0' || s[i] > '9') return false;
        v = v * 10u + (uint32_t)(s[i] - '0');
    }
    *out = v;
    return true;
}

static bool w25_png_date(const uint8_t *d, uint32_t n, uint8_t out[7]) {
    uint32_t sl = 0u;
    if (!w25_text_clean(d, n, &sl) || sl != 19u) return false;
    if (d[4] != ':' || d[7] != ':' || d[10] != ' ' || d[13] != ':' || d[16] != ':') return false;
    uint32_t yr, mo, dy, hr, mi, sc;
    if (!w25_parse_dec_u(d, 4u, &yr) || !w25_parse_dec_u(d + 5u, 2u, &mo) || !w25_parse_dec_u(d + 8u, 2u, &dy)
        || !w25_parse_dec_u(d + 11u, 2u, &hr) || !w25_parse_dec_u(d + 14u, 2u, &mi) || !w25_parse_dec_u(d + 17u, 2u, &sc)) {
        return false;
    }
    if (mo < 1u || mo > 12u || dy < 1u || dy > 31u || hr > 23u || mi > 59u || sc > 60u) return false;
    out[0] = (uint8_t)(yr >> 8); out[1] = (uint8_t)yr;
    out[2] = (uint8_t)mo; out[3] = (uint8_t)dy; out[4] = (uint8_t)hr; out[5] = (uint8_t)mi; out[6] = (uint8_t)sc;
    return true;
}

static uint32_t w25_props_png(
    const uint8_t *in, size_t in_len, const W25Props *props,
    const uint32_t *counts, uint32_t counts_n, bool has_counts, CtBuf *out_buf
) {
    CtBuf meta = {0};
    bool kw[7] = {false};
    for (int i = 0; i < 7; i++) {
        const W25PropItem *it = w25_prop_find(props, k_w25_guid_png, k_w25_png_text[i].id, W25_TAG_ASCII);
        uint32_t vl = 0u;
        if (it && w25_text_clean(it->data, it->len, &vl)) {
            uint8_t nul = 0u;
            uint32_t st = w25_png_chunk3(&meta, "tEXt", (const uint8_t *)k_w25_png_text[i].key,
                strlen(k_w25_png_text[i].key), &nul, 1u, it->data, vl);
            if (st != GP_OK) { cb_free(&meta); return st; }
            kw[i] = true;
        }
    }
    bool has_date = false; uint8_t date7[7];
    const W25PropItem *dit = w25_prop_find(props, k_w25_guid_png, 0x0132u, W25_TAG_ASCII);
    if (dit && w25_png_date(dit->data, dit->len, date7)) {
        uint32_t st = w25_png_chunk3(&meta, "tIME", date7, 7u, NULL, 0u, NULL, 0u);
        if (st != GP_OK) { cb_free(&meta); return st; }
        has_date = true;
    }
    bool edited_density = false;
    for (uint32_t i = 0u; i < props->num_items; i++) {
        uint32_t id = props->items[i].id;
        if (props->items[i].edited && id >= 0x5110u && id <= 0x5112u) { edited_density = true; break; }
    }
    bool physical = false;
    if (edited_density) {
        const W25PropItem *ix = w25_prop_find(props, k_w25_guid_png, 0x5111u, W25_TAG_LONG);
        const W25PropItem *iy = w25_prop_find(props, k_w25_guid_png, 0x5112u, W25_TAG_LONG);
        if (ix && ix->len == 4u && iy && iy->len == 4u) {
            uint32_t px = rd_u32(ix->data), py = rd_u32(iy->data);
            if (px != 0u && py != 0u) {
                const W25PropItem *iu = w25_prop_find(props, k_w25_guid_png, 0x5110u, W25_TAG_BYTE);
                uint8_t unit = (iu && iu->len >= 1u) ? iu->data[0] : 1u;
                if (unit <= 1u) {
                    uint8_t pb[9]; w25_wr_be32(pb, px); w25_wr_be32(pb + 4u, py); pb[8] = unit;
                    uint32_t st = w25_png_chunk3(&meta, "pHYs", pb, 9u, NULL, 0u, NULL, 0u);
                    if (st != GP_OK) { cb_free(&meta); return st; }
                    physical = true;
                }
            }
        }
    }
    bool has_gamma = false; uint32_t gamma_val = 0u;
    const W25PropItem *git = w25_prop_find(props, k_w25_guid_png, 0x0301u, W25_TAG_RATIONAL);
    if (git && git->len == 8u) {
        uint64_t num = rd_u32(git->data), den = rd_u32(git->data + 4u);
        if (num != 0u) {
            uint64_t gv = (den * 100000u + num / 2u) / num;
            if (gv >= 1u && gv <= UINT32_MAX) {
                has_gamma = true; gamma_val = (uint32_t)gv;
                uint8_t gb[4]; w25_wr_be32(gb, gamma_val);
                uint32_t st = w25_png_chunk3(&meta, "gAMA", gb, 4u, NULL, 0u, NULL, 0u);
                if (st != GP_OK) { cb_free(&meta); return st; }
            }
        }
    }
    bool chroma_edited = false;
    for (uint32_t i = 0u; i < props->num_items; i++) {
        if (props->items[i].edited && (props->items[i].id == 0x013Eu || props->items[i].id == 0x013Fu)) {
            chroma_edited = true; break;
        }
    }
    bool has_chroma = false; uint32_t chroma[8] = {0};
    const W25PropItem *iw = w25_prop_find(props, k_w25_guid_png, 0x013Eu, W25_TAG_RATIONAL);
    const W25PropItem *ip = w25_prop_find(props, k_w25_guid_png, 0x013Fu, W25_TAG_RATIONAL);
    if (iw && iw->len == 16u && ip && ip->len == 48u) {
        bool ok = true;
        for (int i = 0; i < 8; i++) {
            const uint8_t *q = (i < 2) ? (iw->data + i * 8) : (ip->data + (i - 2) * 8);
            uint64_t n = rd_u32(q), d = rd_u32(q + 4);
            if (d == 0u || n > d) { ok = false; break; }
            chroma[i] = (uint32_t)((n * 100000u + d / 2u) / d);
        }
        for (int i = 0; i < 4 && ok; i++) {
            if (chroma[i * 2 + 1] == 0u || chroma[i * 2] + chroma[i * 2 + 1] > 100000u) ok = false;
        }
        if (ok) {
            int64_t rx = chroma[2], ry = chroma[3], gx = chroma[4], gy = chroma[5], bx = chroma[6], by = chroma[7];
            if ((rx - bx) * (gy - by) == (ry - by) * (gx - bx)) ok = false;
        }
        if (ok) {
            has_chroma = true;
            uint8_t cb_arr[32];
            for (int i = 0; i < 8; i++) w25_wr_be32(cb_arr + i * 4, chroma[i]);
            uint32_t st = w25_png_chunk3(&meta, "cHRM", cb_arr, 32u, NULL, 0u, NULL, 0u);
            if (st != GP_OK) { cb_free(&meta); return st; }
        }
    }
    if (!has_chroma && chroma_edited) { cb_free(&meta); return GP_INVALID_PARAMETER; }

    bool has_hist = false; uint8_t hist_be[512]; size_t hist_len = 0u;
    const W25PropItem *hit = NULL;
    for (uint32_t i = 0u; i < props->num_items; i++) {
        if (w25_prop_selected(props, &props->items[i], k_w25_guid_png) && props->items[i].id == 0x5113u) {
            hit = &props->items[i]; break;
        }
    }
    if (hit) {
        uint64_t peak = 0u;
        if (has_counts && counts_n <= 256u) {
            for (uint32_t i = 0u; i < counts_n; i++) if (counts[i] > peak) peak = counts[i];
        }
        if (!has_counts || hit->kind != W25_TAG_SHORT || counts_n > 256u || hit->len > 512u || peak == 0u) {
            if (hit->edited) { cb_free(&meta); return GP_INVALID_PARAMETER; }
        } else {
            uint64_t scale = 0u;
            uint32_t sup_n = hit->len / 2u;
            for (uint32_t i = 0u; i < sup_n; i++) {
                uint16_t sv = rd_u16(hit->data + i * 2u);
                if (sv > scale) scale = sv;
            }
            bool refresh = (hit->len != counts_n * 2u);
            for (uint32_t i = 0u; i < counts_n && !refresh; i++) {
                uint16_t freq = rd_u16(hit->data + i * 2u);
                if ((counts[i] == 0u) != (freq == 0u)) { refresh = true; break; }
                uint64_t a = (uint64_t)counts[i] * scale, b = (uint64_t)freq * peak;
                if ((a > b ? a - b : b - a) > peak) { refresh = true; break; }
            }
            if (refresh && hit->edited) { cb_free(&meta); return GP_INVALID_PARAMETER; }
            hist_len = (size_t)counts_n * 2u;
            if (refresh) {
                uint64_t sc2 = peak < 65535u ? peak : 65535u;
                for (uint32_t i = 0u; i < counts_n; i++) {
                    uint16_t v = 0u;
                    if (counts[i] != 0u) {
                        uint64_t q = ((uint64_t)counts[i] * sc2 + peak / 2u) / peak;
                        v = (uint16_t)(q == 0u ? 1u : q);
                    }
                    w25_wr_be16(hist_be + i * 2u, v);
                }
            } else {
                for (uint32_t i = 0u; i < counts_n; i++) {
                    w25_wr_be16(hist_be + i * 2u, rd_u16(hit->data + i * 2u));
                }
            }
            has_hist = true;
        }
    }
    if (meta.len == 0u && !has_hist) {
        cb_free(&meta);
        cb_put(out_buf, in, in_len);
        return out_buf->err ? GP_OUT_OF_MEMORY : GP_OK;
    }
    static const uint8_t sig[8] = {0x89, 'P', 'N', 'G', '\r', '\n', 0x1A, '\n'};
    if (in_len < 8u || memcmp(in, sig, 8u) != 0) { cb_free(&meta); return GP_GENERIC_ERROR; }
    CtBuf res = {0}; cb_put(&res, sig, 8u);
    size_t pos = 8u; bool header = false, end = false, hist_written = false;
    bool chroma_diff = has_chroma && memcmp(chroma, k_w25_srgb_chroma, sizeof(chroma)) != 0;
    bool drop_srgb = (has_gamma && gamma_val != 45455u) || chroma_diff;
    while (pos < in_len) {
        if (in_len - pos < 12u) { cb_free(&meta); cb_free(&res); return GP_GENERIC_ERROR; }
        uint32_t clen = be32(in + pos);
        if ((size_t)clen > in_len - pos - 12u) { cb_free(&meta); cb_free(&res); return GP_GENERIC_ERROR; }
        const uint8_t *kind = in + pos + 4u;
        const uint8_t *pay = in + pos + 8u;
        bool replace = false;
        if (memcmp(kind, "pHYs", 4u) == 0) replace = physical;
        else if (memcmp(kind, "tIME", 4u) == 0) replace = has_date;
        else if (memcmp(kind, "gAMA", 4u) == 0) replace = has_gamma;
        else if (memcmp(kind, "cHRM", 4u) == 0) replace = has_chroma;
        else if (memcmp(kind, "hIST", 4u) == 0) replace = has_hist;
        else if (memcmp(kind, "sRGB", 4u) == 0) replace = drop_srgb;
        else if (memcmp(kind, "tEXt", 4u) == 0) {
            for (int i = 0; i < 7; i++) {
                size_t kl = strlen(k_w25_png_text[i].key);
                if (kw[i] && clen > kl && memcmp(pay, k_w25_png_text[i].key, kl) == 0 && pay[kl] == 0u) {
                    replace = true; break;
                }
            }
        }
        if (!replace) cb_put(&res, in + pos, (size_t)clen + 12u);
        if (memcmp(kind, "IHDR", 4u) == 0) {
            if (header || clen != 13u) { cb_free(&meta); cb_free(&res); return GP_GENERIC_ERROR; }
            header = true;
            cb_put(&res, meta.data, meta.len);
        }
        if (memcmp(kind, "PLTE", 4u) == 0 && has_hist) {
            if (hist_written || hist_len * 3u != (size_t)clen * 2u) {
                cb_free(&meta); cb_free(&res); return GP_INVALID_PARAMETER;
            }
            uint32_t st = w25_png_chunk3(&res, "hIST", hist_be, hist_len, NULL, 0u, NULL, 0u);
            if (st != GP_OK) { cb_free(&meta); cb_free(&res); return st; }
            hist_written = true;
        }
        pos += (size_t)clen + 12u;
        if (res.err) { cb_free(&meta); cb_free(&res); return GP_OUT_OF_MEMORY; }
        if (memcmp(kind, "IEND", 4u) == 0) { end = true; break; }
    }
    cb_free(&meta);
    if (has_hist && !hist_written) { cb_free(&res); return GP_INVALID_PARAMETER; }
    if (!header || !end || pos != in_len) { cb_free(&res); return GP_GENERIC_ERROR; }
    *out_buf = res;
    return GP_OK;
}

static bool w25_gif_delay(const W25Props *frames, uint32_t count, uint32_t idx, uint32_t *out_d) {
    if (idx >= count) return false;
    const W25PropItem *it = w25_prop_find(&frames[idx], k_w25_guid_gif, 0x5100u, W25_TAG_LONG);
    if (!it) it = w25_prop_find(&frames[0], k_w25_guid_gif, 0x5100u, W25_TAG_LONG);
    if (!it) return false;
    uint32_t i = (it->len == 4u) ? 0u : ((count == 1u) ? frames[idx].source_frame : idx);
    if ((uint64_t)i * 4u + 4u > it->len) return false;
    *out_d = rd_u32(it->data + (size_t)i * 4u);
    return true;
}

static size_t w25_gif_tbl_sz(uint8_t flags) {
    return (flags & 0x80u) ? ((size_t)6u << (flags & 7u)) : 0u;
}

static int w25_gif_block(const uint8_t *in, size_t n, size_t *pos, const uint8_t **out_p, uint8_t *out_l) {
    if (*pos >= n) return -1;
    uint8_t l = in[(*pos)++];
    if (l == 0u) return 0;
    if (l > n - *pos) return -1;
    if (out_p) *out_p = in + *pos;
    if (out_l) *out_l = l;
    *pos += l;
    return 1;
}

static uint32_t w25_props_gif(
    const uint8_t *in, size_t in_len, const W25Props *frames, uint32_t count, CtBuf *out_buf
) {
    if (count == 0u) return GP_INVALID_PARAMETER;
    const W25Props *p0 = &frames[0];
    bool has_anim_src = false;
    for (uint32_t i = 0u; i < p0->num_src; i++) {
        if (p0->src[i].desc_len == 11u
            && (memcmp(p0->src[i].desc, "NETSCAPE2.0", 11u) == 0 || memcmp(p0->src[i].desc, "ANIMEXTS1.0", 11u) == 0)) {
            has_anim_src = true; break;
        }
    }
    const W25PropItem *loop_it = NULL;
    for (uint32_t i = 0u; i < p0->num_items; i++) {
        const W25PropItem *it = &p0->items[i];
        if (w25_prop_selected(p0, it, k_w25_guid_gif) && it->id == 0x5101u && it->kind == W25_TAG_SHORT
            && it->len == 2u && (it->edited || has_anim_src)) {
            loop_it = it; break;
        }
    }
    const W25PropItem *cit = w25_prop_find(p0, k_w25_guid_gif, 0x9286u, W25_TAG_ASCII);
    const uint8_t *comment = NULL; uint32_t comment_len = 0u;
    if (cit && w25_text_clean(cit->data, cit->len, &comment_len)) comment = cit->data;
    bool any_delay = false;
    for (uint32_t i = 0u; i < count; i++) { uint32_t tmp; if (w25_gif_delay(frames, count, i, &tmp)) { any_delay = true; break; } }
    if (!loop_it && !comment && !any_delay) {
        cb_put(out_buf, in, in_len);
        return out_buf->err ? GP_OUT_OF_MEMORY : GP_OK;
    }
    if (in_len < 13u || (memcmp(in, "GIF87a", 6u) != 0 && memcmp(in, "GIF89a", 6u) != 0)) return GP_GENERIC_ERROR;
    size_t gct = w25_gif_tbl_sz(in[10]);
    if (gct > in_len - 13u) return GP_GENERIC_ERROR;
    CtBuf res = {0};
    cb_put(&res, "GIF89a", 6u);
    cb_put(&res, in + 6u, 7u + gct);
    size_t pos = 13u + gct;
    if (loop_it) {
        static const uint8_t hdr[16] = {0x21, 0xFF, 0x0B, 'N','E','T','S','C','A','P','E','2','.','0', 0x03, 0x01};
        cb_put(&res, hdr, 16u); cb_put(&res, loop_it->data, 2u); cb_u8(&res, 0u);
    }
    if (comment) {
        static const uint8_t ch[2] = {0x21, 0xFE};
        cb_put(&res, ch, 2u);
        for (uint32_t o = 0u; o < comment_len; o += 255u) {
            uint32_t chunk = (comment_len - o > 255u) ? 255u : (comment_len - o);
            cb_u8(&res, (uint8_t)chunk); cb_put(&res, comment + o, chunk);
        }
        cb_u8(&res, 0u);
    }
    uint32_t frame = 0u; bool has_ctrl = false;
    for (;;) {
        if (pos >= in_len) { cb_free(&res); return GP_GENERIC_ERROR; }
        size_t blk = pos;
        uint8_t marker = in[pos++];
        bool replace = false;
        if (marker == 0x3Bu && frame == count && pos == in_len) {
            cb_u8(&res, 0x3Bu); break;
        } else if (marker == 0x21u) {
            if (pos >= in_len) { cb_free(&res); return GP_GENERIC_ERROR; }
            uint8_t label = in[pos++];
            const uint8_t *fp = NULL; uint8_t fl = 0u;
            int br = w25_gif_block(in, in_len, &pos, &fp, &fl);
            if (br < 0) { cb_free(&res); return GP_GENERIC_ERROR; }
            if (br == 1) {
                int sbr;
                while ((sbr = w25_gif_block(in, in_len, &pos, NULL, NULL)) == 1) {}
                if (sbr < 0) { cb_free(&res); return GP_GENERIC_ERROR; }
                if (label == 0xFFu && loop_it && fl == 11u
                    && (memcmp(fp, "NETSCAPE2.0", 11u) == 0 || memcmp(fp, "ANIMEXTS1.0", 11u) == 0)) {
                    replace = true;
                } else if (label == 0xFEu && comment) {
                    replace = true;
                } else if (label == 0xF9u && fl == 4u) {
                    has_ctrl = true;
                    uint32_t d = 0u;
                    if (w25_gif_delay(frames, count, frame, &d)) {
                        if (d > UINT16_MAX) { cb_free(&res); return GP_INVALID_PARAMETER; }
                        uint8_t gce[8] = {0x21, 0xF9, 4u, fp[0], (uint8_t)d, (uint8_t)(d >> 8), fp[3], 0u};
                        cb_put(&res, gce, 8u); replace = true;
                    }
                }
            }
        } else if (marker == 0x2Cu) {
            if (in_len - pos < 9u) { cb_free(&res); return GP_GENERIC_ERROR; }
            size_t lct = w25_gif_tbl_sz(in[pos + 8u]);
            pos += 9u;
            if (lct + 1u > in_len - pos) { cb_free(&res); return GP_GENERIC_ERROR; }
            pos += lct + 1u;
            int sbr;
            while ((sbr = w25_gif_block(in, in_len, &pos, NULL, NULL)) == 1) {}
            if (sbr < 0) { cb_free(&res); return GP_GENERIC_ERROR; }
            if (!has_ctrl) {
                uint32_t d = 0u;
                if (w25_gif_delay(frames, count, frame, &d)) {
                    if (d > UINT16_MAX) { cb_free(&res); return GP_INVALID_PARAMETER; }
                    uint8_t gce[8] = {0x21, 0xF9, 4u, 0u, (uint8_t)d, (uint8_t)(d >> 8), 0u, 0u};
                    cb_put(&res, gce, 8u);
                }
            }
            frame++; has_ctrl = false;
        } else {
            cb_free(&res); return GP_GENERIC_ERROR;
        }
        if (!replace) cb_put(&res, in + blk, pos - blk);
        if (res.err) { cb_free(&res); return GP_OUT_OF_MEMORY; }
    }
    if (res.err) { cb_free(&res); return GP_OUT_OF_MEMORY; }
    *out_buf = res;
    return GP_OK;
}

static size_t w25_unit_size(uint16_t kind) {
    switch (kind) {
    case 1: case 2: case 6: case 7: return 1u;
    case 3: case 8: return 2u;
    case 4: case 9: case 11: return 4u;
    case 5: case 10: case 12: return 8u;
    default: return 0u;
    }
}

static void w25_swap_words(uint16_t kind, uint8_t *v, size_t n) {
    size_t w = (kind == 3u || kind == 8u) ? 2u
        : ((kind == 4u || kind == 5u || (kind >= 9u && kind <= 11u)) ? 4u : (kind == 12u ? 8u : 1u));
    if (w <= 1u) return;
    for (size_t i = 0u; i + w <= n; i += w) {
        for (size_t j = 0u; j < w / 2u; j++) {
            uint8_t t = v[i + j]; v[i + j] = v[i + w - 1u - j]; v[i + w - 1u - j] = t;
        }
    }
}

static bool w25_gps_text(const W25PropItem *p) {
    uint32_t n = 0u;
    if (!w25_text_clean(p->data, p->len, &n)) return false;
    const uint8_t *v = p->data;
    switch (p->id) {
    case 1u: case 19u: return n == 1u && (v[0] == 'N' || v[0] == 'S');
    case 3u: case 21u: return n == 1u && (v[0] == 'E' || v[0] == 'W');
    case 8u: case 18u:
        for (uint32_t i = 0u; i < n; i++) if (v[i] >= 0x80u) return false;
        return true;
    case 9u: return n == 1u && (v[0] == 'A' || v[0] == 'V');
    case 10u: return n == 1u && (v[0] == '2' || v[0] == '3');
    case 12u: case 25u: return n == 1u && (v[0] == 'K' || v[0] == 'M' || v[0] == 'N');
    case 14u: case 16u: case 23u: return n == 1u && (v[0] == 'T' || v[0] == 'M');
    case 29u:
        if (n != 10u) return false;
        for (uint32_t i = 0u; i < 10u; i++) {
            if (i == 4u || i == 7u) { if (v[i] != ':') return false; }
            else if (v[i] < '0' || v[i] > '9') return false;
        }
        return true;
    default: return false;
    }
}

// 0=none, 1=Root, 2=Exif, 3=Gps
static int w25_prop_group(const W25PropItem *p, const uint8_t fmt[16]) {
    uint32_t id = p->id, n = p->len;
    uint16_t k = p->kind;
    if (!p->edited && (id == 0x011Au || id == 0x011Bu || id == 0x0128u)) return 0;
    if (k == W25_TAG_ASCII && ((id >= 0x010Du && id <= 0x0110u) || id == 0x0131u || id == 0x0132u
        || id == 0x013Bu || id == 0x013Cu || id == 0x0320u || id == 0x8298u)) return 1;
    if (k == W25_TAG_SHORT && n == 2u && (id == 0x0112u || id == 0x0128u)) {
        uint16_t v = rd_u16(p->data);
        return (v >= 1u && v <= (id == 0x0112u ? 8u : 3u)) ? 1 : 0;
    }
    if (k == W25_TAG_RATIONAL && n == 8u && (id == 0x011Au || id == 0x011Bu)) return 1;
    if (k == 7u && n == 4u && (id == 0x9000u || id == 0x9101u || id == 0xA000u)) return 2;
    if (k == W25_TAG_ASCII && (id == 0x9003u || id == 0x9004u || (id >= 0x9010u && id <= 0x9012u)
        || (id >= 0x9290u && id <= 0x9292u) || id == 0xA420u || (id >= 0xA430u && id <= 0xA435u))) return 2;
    if (k == W25_TAG_RATIONAL && n == 8u && (id == 0x829Au || id == 0x829Du || id == 0x9102u
        || id == 0x9202u || id == 0x9205u || id == 0x9206u || id == 0x920Au
        || id == 0xA20Eu || id == 0xA20Fu || id == 0xA404u)) return 2;
    if (k == 10u && n == 8u && (id == 0x9201u || id == 0x9203u || id == 0x9204u)) return 2;
    if (k == W25_TAG_SHORT && n == 2u && (id == 0x8822u || id == 0x8827u || (id >= 0x9207u && id <= 0x9209u)
        || id == 0xA001u || id == 0xA210u || id == 0xA217u
        || (id >= 0xA401u && id <= 0xA403u) || (id >= 0xA405u && id <= 0xA40Au) || id == 0xA40Cu)) return 2;
    if (id == 0x9286u && (k == 7u || (k == W25_TAG_ASCII && memcmp(fmt, k_w25_guid_tiff, 16u) == 0))) return 2;
    if (id == 0u && k == W25_TAG_BYTE && n == 4u) return 3;
    if (id == 5u && k == W25_TAG_BYTE && n == 1u) return 3;
    if (id >= 1u && id <= 29u && k == W25_TAG_ASCII && w25_gps_text(p)) return 3;
    if (k == W25_TAG_RATIONAL && n == 24u && (id == 2u || id == 4u || id == 7u || id == 20u || id == 22u)) return 3;
    if (k == W25_TAG_RATIONAL && n == 8u && (id == 6u || id == 11u || id == 13u || id == 15u || id == 17u || id == 24u || id == 26u)) return 3;
    return 0;
}

typedef struct { bool big; } W25Ord;
static uint16_t w25_o16(W25Ord o, const uint8_t *p) { return o.big ? be16(p) : rd_u16(p); }
static uint32_t w25_o32(W25Ord o, const uint8_t *p) { return o.big ? be32(p) : rd_u32(p); }
static void w25_pw16(W25Ord o, uint8_t *p, uint16_t v) { if (o.big) w25_wr_be16(p, v); else w25_wr_le16(p, v); }
static void w25_pw32(W25Ord o, uint8_t *p, uint32_t v) { if (o.big) w25_wr_be32(p, v); else w25_wr_le32(p, v); }
static void w25_mk_entry(W25Ord o, uint16_t id, uint16_t kind, uint32_t cnt, const uint8_t val[4], uint8_t out[12]) {
    w25_pw16(o, out, id); w25_pw16(o, out + 2, kind); w25_pw32(o, out + 4, cnt); memcpy(out + 8, val, 4u);
}

typedef struct { uint8_t b[12]; } W25IfdRec;
typedef struct { W25IfdRec *recs; size_t len; size_t cap; uint32_t next; } W25Dir;
static void w25_dir_free(W25Dir *d) { free(d->recs); d->recs = NULL; d->len = d->cap = 0u; d->next = 0u; }

static int w25_cmp_ifd_le(const void *a, const void *b) {
    uint16_t ka = rd_u16(((const W25IfdRec *)a)->b), kb = rd_u16(((const W25IfdRec *)b)->b);
    return (ka > kb) - (ka < kb);
}
static int w25_cmp_ifd_be(const void *a, const void *b) {
    uint16_t ka = be16(((const W25IfdRec *)a)->b), kb = be16(((const W25IfdRec *)b)->b);
    return (ka > kb) - (ka < kb);
}

static uint32_t w25_dir_parse(const uint8_t *data, size_t len, W25Ord o, uint32_t off, W25Dir *d) {
    memset(d, 0, sizeof(*d));
    if (off < 8u || (size_t)off > len || len - (size_t)off < 2u) return GP_GENERIC_ERROR;
    uint16_t cnt = w25_o16(o, data + off);
    size_t need = 2u + (size_t)cnt * 12u + 4u;
    if (need > len - (size_t)off) return GP_GENERIC_ERROR;
    if (cnt > 0u) {
        d->recs = (W25IfdRec *)malloc((size_t)cnt * 12u);
        if (!d->recs) return GP_OUT_OF_MEMORY;
        memcpy(d->recs, data + off + 2u, (size_t)cnt * 12u);
        d->len = d->cap = cnt;
    }
    d->next = w25_o32(o, data + off + 2u + (size_t)cnt * 12u);
    return GP_OK;
}

static uint32_t w25_dir_nested(const W25Dir *d, const uint8_t *data, size_t len, W25Ord o, uint16_t id, W25Dir *sub) {
    memset(sub, 0, sizeof(*sub));
    for (size_t i = 0u; i < d->len; i++) {
        if (w25_o16(o, d->recs[i].b) == id) {
            if (w25_o16(o, d->recs[i].b + 2) != W25_TAG_LONG || w25_o32(o, d->recs[i].b + 4) != 1u) {
                return GP_GENERIC_ERROR;
            }
            return w25_dir_parse(data, len, o, w25_o32(o, d->recs[i].b + 8), sub);
        }
    }
    return GP_OK;
}

static uint32_t w25_dir_set(W25Dir *d, const uint8_t entry[12]) {
    for (size_t i = 0u; i < d->len; i++) {
        if (d->recs[i].b[0] == entry[0] && d->recs[i].b[1] == entry[1]) {
            memcpy(d->recs[i].b, entry, 12u); return GP_OK;
        }
    }
    if (d->len == d->cap) {
        size_t nc = d->cap ? d->cap * 2u : 16u;
        if (nc > 65536u) nc = 65536u;
        if (d->len >= nc) return GP_INVALID_PARAMETER;
        W25IfdRec *p = (W25IfdRec *)realloc(d->recs, nc * 12u);
        if (!p) return GP_OUT_OF_MEMORY;
        d->recs = p; d->cap = nc;
    }
    memcpy(d->recs[d->len++].b, entry, 12u);
    return GP_OK;
}

static uint32_t w25_dir_write(W25Dir *d, CtBuf *dst, W25Ord o, size_t *out_pos) {
    w25_cb_align2(dst);
    size_t start = dst->len;
    if (d->len > UINT16_MAX) return GP_INVALID_PARAMETER;
    if (d->len > 1u) qsort(d->recs, d->len, sizeof(W25IfdRec), o.big ? w25_cmp_ifd_be : w25_cmp_ifd_le);
    uint8_t tmp[4]; w25_pw16(o, tmp, (uint16_t)d->len); cb_put(dst, tmp, 2u);
    if (d->len > 0u) cb_put(dst, d->recs, d->len * 12u);
    w25_pw32(o, tmp, d->next); cb_put(dst, tmp, 4u);
    if (dst->err) return GP_OUT_OF_MEMORY;
    *out_pos = start;
    return GP_OK;
}

static uint32_t w25_ord_encode_field(W25Ord o, CtBuf *dst, const W25PropItem *p, uint8_t entry[12]) {
    size_t us = w25_unit_size(p->kind);
    if (us == 0u) return GP_INVALID_PARAMETER;
    bool nul = (p->kind == W25_TAG_ASCII) && (p->len == 0u || p->data[p->len - 1u] != 0u);
    size_t len = (size_t)p->len + (nul ? 1u : 0u);
    uint8_t val[4] = {0, 0, 0, 0};
    if (len <= 4u) {
        if (p->len > 0u) memcpy(val, p->data, p->len);
        if (o.big) w25_swap_words(p->kind, val, len);
    } else {
        w25_cb_align2(dst);
        size_t pos = dst->len;
        w25_pw32(o, val, (uint32_t)pos);
        cb_put(dst, p->data, p->len);
        if (nul) cb_u8(dst, 0u);
        if (dst->err) return GP_OUT_OF_MEMORY;
        if (o.big) w25_swap_words(p->kind, dst->data + pos, len);
    }
    w25_mk_entry(o, (uint16_t)p->id, p->kind, (uint32_t)(len / us), val, entry);
    return GP_OK;
}

static uint32_t w25_dir_apply(
    W25Dir *root, CtBuf *data, W25Ord o, const W25Props *props, const uint8_t fmt[16], bool *out_changed
) {
    W25Dir exif = {0}, gps = {0};
    bool has_exif = false, has_gps = false, changed = false;
    uint32_t st = GP_OK;
    for (uint32_t i = 0u; i < props->num_items; i++) {
        const W25PropItem *p = &props->items[i];
        if (!w25_prop_selected(props, p, fmt)) continue;
        int g = w25_prop_group(p, fmt);
        if (g == 0) continue;
        W25Dir *target = root;
        if (g == 2) {
            if (!has_exif) {
                st = w25_dir_nested(root, data->data, data->len, o, 0x8769u, &exif);
                if (st != GP_OK) goto done;
                has_exif = true;
            }
            target = &exif;
        } else if (g == 3) {
            if (!has_gps) {
                st = w25_dir_nested(root, data->data, data->len, o, 0x8825u, &gps);
                if (st != GP_OK) goto done;
                has_gps = true;
            }
            target = &gps;
        }
        uint8_t entry[12];
        st = w25_ord_encode_field(o, data, p, entry);
        if (st != GP_OK) goto done;
        st = w25_dir_set(target, entry);
        if (st != GP_OK) goto done;
        changed = true;
    }
    if (changed) {
        if (has_exif) {
            size_t pos = 0u; st = w25_dir_write(&exif, data, o, &pos); if (st != GP_OK) goto done;
            uint8_t v[4], e[12]; w25_pw32(o, v, (uint32_t)pos); w25_mk_entry(o, 0x8769u, W25_TAG_LONG, 1u, v, e);
            st = w25_dir_set(root, e); if (st != GP_OK) goto done;
        }
        if (has_gps) {
            size_t pos = 0u; st = w25_dir_write(&gps, data, o, &pos); if (st != GP_OK) goto done;
            uint8_t v[4], e[12]; w25_pw32(o, v, (uint32_t)pos); w25_mk_entry(o, 0x8825u, W25_TAG_LONG, 1u, v, e);
            st = w25_dir_set(root, e); if (st != GP_OK) goto done;
        }
    }
done:
    w25_dir_free(&exif); w25_dir_free(&gps);
    if (st == GP_OK) *out_changed = changed;
    return st;
}

static bool w25_has_tiff_tags(const W25Props *frames, uint32_t n, const uint8_t fmt[16]) {
    for (uint32_t f = 0u; f < n; f++) {
        for (uint32_t i = 0u; i < frames[f].num_items; i++) {
            if (w25_prop_selected(&frames[f], &frames[f].items[i], fmt)
                && w25_prop_group(&frames[f].items[i], fmt) != 0) return true;
        }
    }
    return false;
}

static uint32_t w25_props_tiff(CtBuf *data, const W25Props *frames, uint32_t n, const uint8_t fmt[16]) {
    if (data->len < 8u) return GP_GENERIC_ERROR;
    W25Ord o;
    if (memcmp(data->data, "II\x2A\0", 4u) == 0) o.big = false;
    else if (memcmp(data->data, "MM\0\x2A", 4u) == 0) o.big = true;
    else return GP_GENERIC_ERROR;
    size_t link = 4u;
    for (uint32_t i = 0u; i < n; i++) {
        if (link + 4u > data->len) return GP_GENERIC_ERROR;
        uint32_t off = w25_o32(o, data->data + link);
        W25Dir root;
        uint32_t st = w25_dir_parse(data->data, data->len, o, off, &root);
        if (st != GP_OK) return st;
        bool changed = false;
        st = w25_dir_apply(&root, data, o, &frames[i], fmt, &changed);
        if (st != GP_OK) { w25_dir_free(&root); return st; }
        if (changed) {
            size_t pos = 0u;
            st = w25_dir_write(&root, data, o, &pos);
            w25_dir_free(&root);
            if (st != GP_OK) return st;
            w25_pw32(o, data->data + link, (uint32_t)pos);
            link = data->len - 4u;
        } else {
            size_t next_link = (size_t)off + 2u + root.len * 12u;
            w25_dir_free(&root);
            link = next_link;
        }
    }
    return GP_OK;
}

static uint32_t w25_jpeg_seg(CtBuf *out, uint8_t id, const uint8_t *pfx, size_t plen, const uint8_t *d, size_t dlen) {
    size_t total = 2u + plen + dlen;
    if (total > UINT16_MAX) return GP_INVALID_PARAMETER;
    uint8_t h[4] = {0xFFu, id, (uint8_t)(total >> 8), (uint8_t)total};
    cb_put(out, h, 4u); cb_put(out, pfx, plen); cb_put(out, d, dlen);
    return out->err ? GP_OUT_OF_MEMORY : GP_OK;
}

static uint32_t w25_props_jpeg(const uint8_t *in, size_t in_len, const W25Props *frames, uint32_t n, CtBuf *out_buf) {
    const W25PropItem *cit = w25_prop_find(&frames[0], k_w25_guid_jpeg, 0x9286u, W25_TAG_ASCII);
    const uint8_t *comment = NULL; uint32_t comment_len = 0u;
    if (cit && w25_text_clean(cit->data, cit->len, &comment_len)) comment = cit->data;
    bool exif = w25_has_tiff_tags(frames, n, k_w25_guid_jpeg);
    if (!exif && !comment) {
        cb_put(out_buf, in, in_len);
        return out_buf->err ? GP_OUT_OF_MEMORY : GP_OK;
    }
    if (in_len < 2u || in[0] != 0xFFu || in[1] != 0xD8u) return GP_GENERIC_ERROR;
    CtBuf res = {0}; cb_put(&res, in, 2u);
    size_t pos = 2u; bool has_exif = false;
    for (;;) {
        size_t rec = pos;
        if (pos >= in_len || in[pos++] != 0xFFu) { cb_free(&res); return GP_GENERIC_ERROR; }
        while (pos < in_len && in[pos] == 0xFFu) pos++;
        if (pos >= in_len) { cb_free(&res); return GP_GENERIC_ERROR; }
        uint8_t marker = in[pos++];
        if (marker == 0xDAu) {
            if (exif && !has_exif) {
                static const uint8_t empty_t[14] = {'I','I',0x2A,0, 8,0,0,0, 0,0, 0,0,0,0};
                CtBuf tags = {0}; cb_put(&tags, empty_t, sizeof(empty_t));
                uint32_t st = tags.err ? GP_OUT_OF_MEMORY : w25_props_tiff(&tags, frames, n, k_w25_guid_jpeg);
                if (st != GP_OK) { cb_free(&tags); cb_free(&res); return st; }
                st = w25_jpeg_seg(&res, 0xE1u, (const uint8_t *)"Exif\0\0", 6u, tags.data, tags.len);
                cb_free(&tags);
                if (st != GP_OK) { cb_free(&res); return st; }
            }
            if (comment) {
                uint32_t st = w25_jpeg_seg(&res, 0xFEu, NULL, 0u, comment, comment_len);
                if (st != GP_OK) { cb_free(&res); return st; }
            }
            cb_put(&res, in + rec, in_len - rec);
            break;
        }
        if (in_len - pos < 2u) { cb_free(&res); return GP_GENERIC_ERROR; }
        uint16_t sz = be16(in + pos); pos += 2u;
        if (sz < 2u || (size_t)(sz - 2u) > in_len - pos) { cb_free(&res); return GP_GENERIC_ERROR; }
        size_t dlen = (size_t)(sz - 2u);
        const uint8_t *dp = in + pos; pos += dlen;
        if (exif && marker == 0xE1u && !has_exif && dlen >= 6u && memcmp(dp, "Exif\0\0", 6u) == 0) {
            CtBuf tags = {0}; cb_put(&tags, dp + 6u, dlen - 6u);
            uint32_t st = tags.err ? GP_OUT_OF_MEMORY : w25_props_tiff(&tags, frames, n, k_w25_guid_jpeg);
            if (st != GP_OK) { cb_free(&tags); cb_free(&res); return st; }
            st = w25_jpeg_seg(&res, 0xE1u, (const uint8_t *)"Exif\0\0", 6u, tags.data, tags.len);
            cb_free(&tags);
            if (st != GP_OK) { cb_free(&res); return st; }
            has_exif = true;
        } else if (!(marker == 0xFEu && comment)) {
            cb_put(&res, in + rec, pos - rec);
        }
        if (res.err) { cb_free(&res); return GP_OUT_OF_MEMORY; }
    }
    if (res.err) { cb_free(&res); return GP_OUT_OF_MEMORY; }
    *out_buf = res;
    return GP_OK;
}

static uint32_t w25_strip_packbits(const uint8_t *data, size_t len, size_t stride, CtBuf *out) {
    for (size_t row = 0u; row < len; row += stride) {
        size_t i = 0u;
        while (i < stride) {
            uint8_t byte = data[row + i];
            size_t run = 1u;
            while (run < 128u && i + run < stride && data[row + i + run] == byte) run++;
            if (run >= 3u) {
                uint8_t pkt[2] = {(uint8_t)(257u - run), byte};
                cb_put(out, pkt, 2u); i += run;
            } else {
                size_t l = run;
                size_t lim = (stride - i < 128u) ? (stride - i) : 128u;
                while (l < lim) {
                    if (i + l + 2u < stride && data[row + i + l] == data[row + i + l + 1u]
                        && data[row + i + l] == data[row + i + l + 2u]) break;
                    l++;
                }
                cb_u8(out, (uint8_t)(l - 1u));
                cb_put(out, data + row + i, l);
                i += l;
            }
            if (out->err) return GP_OUT_OF_MEMORY;
        }
    }
    return GP_OK;
}

typedef struct { CtBuf *buf; uint32_t bits; uint8_t used; } W25LzwWr;
static bool w25_lzw_emit(W25LzwWr *w, uint16_t val, uint8_t width) {
    w->bits = (w->bits << width) | (uint32_t)val;
    w->used = (uint8_t)(w->used + width);
    while (w->used >= 8u) {
        w->used = (uint8_t)(w->used - 8u);
        cb_u8(w->buf, (uint8_t)(w->bits >> w->used));
    }
    return !w->buf->err;
}

static uint32_t w25_strip_lzw(const uint8_t *data, size_t len, CtBuf *out) {
    if (len == 0u) return GP_INVALID_PARAMETER;
    enum { HT_SZ = 8192, CLEAR = 256, EOI = 257 };
    uint32_t *keys = (uint32_t *)calloc(HT_SZ, sizeof(uint32_t));
    uint16_t *vals = (uint16_t *)malloc(HT_SZ * sizeof(uint16_t));
    if (!keys || !vals) { free(keys); free(vals); return GP_OUT_OF_MEMORY; }
    W25LzwWr w = {out, 0u, 0u};
    uint8_t width = 9u; uint16_t next = EOI + 1u;
    bool ok = w25_lzw_emit(&w, CLEAR, width);
    uint16_t prefix = data[0];
    for (size_t i = 1u; i < len && ok; i++) {
        uint8_t suf = data[i];
        uint32_t k = 0x80000000u | ((uint32_t)prefix << 8) | suf;
        uint32_t slot = (k * 2654435761u) & (HT_SZ - 1u);
        bool hit = false;
        while (keys[slot] != 0u) {
            if (keys[slot] == k) { prefix = vals[slot]; hit = true; break; }
            slot = (slot + 1u) & (HT_SZ - 1u);
        }
        if (hit) continue;
        ok = w25_lzw_emit(&w, prefix, width);
        if (!ok) break;
        keys[slot] = k; vals[slot] = next++;
        if (next == 4094u) {
            ok = w25_lzw_emit(&w, CLEAR, width);
            memset(keys, 0, HT_SZ * sizeof(uint32_t));
            width = 9u; next = EOI + 1u;
        } else if (next == (uint16_t)(1u << width)) {
            width++;
        }
        prefix = suf;
    }
    if (ok) ok = w25_lzw_emit(&w, prefix, width);
    if (ok && next + 1u == (uint16_t)(1u << width)) width++;
    if (ok) ok = w25_lzw_emit(&w, EOI, width);
    if (ok && w.used != 0u) { cb_u8(out, (uint8_t)(w.bits << (8u - w.used))); ok = !out->err; }
    free(keys); free(vals);
    return ok ? GP_OK : GP_OUT_OF_MEMORY;
}

static uint32_t w25_check_tiff_comp(const uint8_t *d, size_t n, uint64_t count, uint16_t expected) {
    if (n < 8u || count > 1000000u) return GP_GENERIC_ERROR;
    W25Ord o;
    if (memcmp(d, "II\x2A\0", 4u) == 0) o.big = false;
    else if (memcmp(d, "MM\0\x2A", 4u) == 0) o.big = true;
    else return GP_GENERIC_ERROR;
    uint32_t link = w25_o32(o, d + 4u);
    for (uint64_t i = 0u; i < count; i++) {
        W25Dir dir;
        if (w25_dir_parse(d, n, o, link, &dir) != GP_OK) return GP_GENERIC_ERROR;
        uint16_t actual = 1u; bool bad = false;
        for (size_t j = 0u; j < dir.len; j++) {
            if (w25_o16(o, dir.recs[j].b) == 259u) {
                if (w25_o16(o, dir.recs[j].b + 2) != W25_TAG_SHORT || w25_o32(o, dir.recs[j].b + 4) != 1u) {
                    bad = true; break;
                }
                actual = w25_o16(o, dir.recs[j].b + 8);
                break;
            }
        }
        link = dir.next;
        w25_dir_free(&dir);
        if (bad || actual != expected) return GP_GENERIC_ERROR;
    }
    return link == 0u ? GP_OK : GP_GENERIC_ERROR;
}

static uint32_t w25_encode_indexed_tiff(
    uint32_t width, uint32_t height, uint32_t depth, uint16_t comp, double dpi_x, double dpi_y,
    const uint8_t *pix, uint32_t pix_len, const uint8_t *cols_raw, uint32_t ncols,
    const W25Props *props, CtBuf *out
) {
    if ((depth != 1u && depth != 4u && depth != 8u) || width == 0u || height == 0u || ncols == 0u || ncols > 256u) {
        return GP_INVALID_PARAMETER;
    }
    uint64_t bits = (uint64_t)width * depth;
    uint64_t stride64 = (bits + 7u) / 8u;
    if (stride64 == 0u || stride64 > CT_MAX_IO || stride64 * height != pix_len || pix_len == 0u) {
        return GP_INVALID_PARAMETER;
    }
    CtBuf strip = {0};
    uint32_t st = GP_OK;
    if (comp == 1u) { cb_put(&strip, pix, pix_len); if (strip.err) st = GP_OUT_OF_MEMORY; }
    else if (comp == 5u) st = w25_strip_lzw(pix, pix_len, &strip);
    else if (comp == 32773u) st = w25_strip_packbits(pix, pix_len, (size_t)stride64, &strip);
    else st = GP_INVALID_PARAMETER;
    if (st != GP_OK) { cb_free(&strip); return st; }

    CtBuf buf = {0};
    static const uint8_t hdr[8] = {'I','I',0x2A,0, 0,0,0,0};
    cb_put(&buf, hdr, 8u);
    cb_put(&buf, strip.data, strip.len);
    size_t slen = strip.len;
    cb_free(&strip);
    w25_cb_align2(&buf);
    uint32_t map_off = (uint32_t)buf.len;
    uint32_t count = 1u << depth;
    static const int shifts[3] = {16, 8, 0};
    for (int s = 0; s < 3; s++) {
        for (uint32_t i = 0u; i < count; i++) {
            uint32_t c = (i < ncols) ? rd_u32(cols_raw + i * 4u) : 0u;
            uint8_t ch = (uint8_t)(c >> shifts[s]);
            uint8_t pair[2] = {ch, ch};
            cb_put(&buf, pair, 2u);
        }
    }
    if (buf.err) { cb_free(&buf); return GP_OUT_OF_MEMORY; }
    W25Ord o = {false};
    W25Dir root = {0};
    const uint16_t stags[6][2] = {{258u, (uint16_t)depth}, {259u, comp}, {262u, 3u}, {277u, 1u}, {284u, 1u}, {296u, 2u}};
    for (int i = 0; i < 6; i++) {
        uint8_t v[4], e[12]; w25_pw32(o, v, stags[i][1]); w25_mk_entry(o, stags[i][0], W25_TAG_SHORT, 1u, v, e);
        st = w25_dir_set(&root, e); if (st != GP_OK) goto fail;
    }
    const struct { uint16_t t; uint32_t v; } ltags[5] = {
        {256u, width}, {257u, height}, {273u, 8u}, {278u, height}, {279u, (uint32_t)slen}
    };
    for (int i = 0; i < 5; i++) {
        uint8_t v[4], e[12]; w25_pw32(o, v, ltags[i].v); w25_mk_entry(o, ltags[i].t, W25_TAG_LONG, 1u, v, e);
        st = w25_dir_set(&root, e); if (st != GP_OK) goto fail;
    }
    {
        uint8_t v[4], e[12]; w25_pw32(o, v, map_off); w25_mk_entry(o, 320u, W25_TAG_SHORT, 3u * count, v, e);
        st = w25_dir_set(&root, e); if (st != GP_OK) goto fail;
    }
    double dpis[2] = {dpi_x, dpi_y};
    double min_d = 1.0 / (double)UINT32_MAX, max_d = (double)UINT32_MAX;
    for (int i = 0; i < 2; i++) {
        double dv = dpis[i];
        if (!isfinite(dv) || dv < min_d || dv > max_d) { st = GP_INVALID_PARAMETER; goto fail; }
        double nd = dv; uint32_t den = 1u;
        while (floor(nd) != nd && nd * 2.0 <= max_d && den <= UINT32_MAX / 2u) { nd *= 2.0; den *= 2u; }
        uint32_t num = (uint32_t)llround(nd);
        uint8_t v[4], e[12]; w25_pw32(o, v, (uint32_t)buf.len);
        w25_mk_entry(o, (uint16_t)(282u + i), W25_TAG_RATIONAL, 1u, v, e);
        st = w25_dir_set(&root, e); if (st != GP_OK) goto fail;
        cb_u32(&buf, num); cb_u32(&buf, den);
        if (buf.err) { st = GP_OUT_OF_MEMORY; goto fail; }
    }
    bool changed = false;
    st = w25_dir_apply(&root, &buf, o, props, k_w25_guid_tiff, &changed);
    if (st != GP_OK) goto fail;
    size_t pos = 0u;
    st = w25_dir_write(&root, &buf, o, &pos);
    if (st != GP_OK) goto fail;
    w25_dir_free(&root);
    w25_wr_le32(buf.data + 4u, (uint32_t)pos);
    *out = buf;
    return GP_OK;
fail:
    w25_dir_free(&root); cb_free(&buf);
    return st;
}

static int32_t w25_emit_gp_buf(uint32_t st, CtBuf *b, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep) {
    rep[5] = st;
    if (st != GP_OK) { cb_free(b); return ASPF_CT_OK; }
    int32_t rc = ct_emit(out_buf, out_cap, rep, b->data, b->len);
    cb_free(b);
    return rc;
}

// ---- Subop 78: ImageIO JPEG encoder (macOS & iOS) ----

static int32_t w25_op_encode_jpeg(
    uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep
) {
    if (a0 == 0u || a1 == 0u || a0 > 32768u || a1 > 32768u) return ASPF_CT_INVALID_ARG;
    size_t w = (size_t)a0, h = (size_t)a1, bpp = (a3 == 2u) ? 3u : ((a3 == 0u || a3 == 1u) ? 4u : 0u);
    if (bpp == 0u) return ASPF_CT_INVALID_ARG;
    uint64_t need = (uint64_t)w * h * bpp;
    if (need > CT_MAX_IO || (uint64_t)in_len < need) return ASPF_CT_INVALID_ARG;
    CGBitmapInfo bi = (a3 == 0u) ? ((CGBitmapInfo)kCGImageAlphaNoneSkipLast | (CGBitmapInfo)kCGBitmapByteOrderDefault)
        : ((a3 == 1u) ? ((CGBitmapInfo)kCGImageAlphaNoneSkipFirst | (CGBitmapInfo)kCGBitmapByteOrder32Little)
        : ((CGBitmapInfo)kCGImageAlphaNone | (CGBitmapInfo)kCGBitmapByteOrderDefault));
    CFDataRef cf_in = CFDataCreate(NULL, in_buf, (CFIndex)need);
    CGDataProviderRef prov = cf_in ? CGDataProviderCreateWithCFData(cf_in) : NULL;
    CGColorSpaceRef cs = prov ? CGColorSpaceCreateDeviceRGB() : NULL;
    CGImageRef img = cs ? CGImageCreate(w, h, 8, bpp * 8u, w * bpp, cs, bi, prov, NULL, false, kCGRenderingIntentDefault) : NULL;
    CFMutableDataRef out_data = img ? CFDataCreateMutable(NULL, 0) : NULL;
    CGImageDestinationRef dest = out_data ? CGImageDestinationCreateWithData(out_data, CFSTR("public.jpeg"), 1, NULL) : NULL;
    int32_t rc = ASPF_CT_UNAVAILABLE;
    if (dest) {
        CFDictionaryRef opts = NULL;
        if (a2 != 0u) {
            float q = bits_f32((uint32_t)a2);
            if (isfinite(q)) {
                if (q < 0.0f) q = 0.0f;
                if (q > 1.0f) q = 1.0f;
                CFNumberRef qn = CFNumberCreate(NULL, kCFNumberFloatType, &q);
                if (qn) {
                    const void *ks[1] = {kCGImageDestinationLossyCompressionQuality};
                    const void *vs[1] = {qn};
                    opts = CFDictionaryCreate(NULL, ks, vs, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
                    CFRelease(qn);
                }
            }
        }
        CGImageDestinationAddImage(dest, img, opts);
        if (opts) CFRelease(opts);
        if (CGImageDestinationFinalize(dest)) {
            CFIndex olen = CFDataGetLength(out_data);
            rc = olen > 0 ? ct_emit(out_buf, out_cap, rep, CFDataGetBytePtr(out_data), (size_t)olen) : ASPF_CT_UNAVAILABLE;
        }
    }
    if (dest) CFRelease(dest);
    if (out_data) CFRelease(out_data);
    if (img) CGImageRelease(img);
    if (cs) CGColorSpaceRelease(cs);
    if (prov) CGDataProviderRelease(prov);
    if (cf_in) CFRelease(cf_in);
    return rc;
}

static int32_t op_w25_gdi_props(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3, uint64_t a4, uint64_t a5,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep
) {
    if (subop == 64u) return w25_op_gdi_blt_tile(in_buf, in_len, out_buf, out_cap, rep);
    if (subop == 65u) return w25_blob_op(&g_w25_mf_cache, a0, a1, a2, in_buf, in_len, out_buf, out_cap, rep);
    if (subop == 72u) return w25_blob_op(&g_w25_enc_cache, a0, a1, a2, in_buf, in_len, out_buf, out_cap, rep);
    if (subop == 73u) {
        uint32_t st = w25_check_tiff_comp(in_buf, in_len, a0, (uint16_t)a1);
        rep[0] = st; rep[5] = st;
        return ASPF_CT_OK;
    }
    if (subop == 74u) {
        CtRd r = {in_buf, in_len, 0u};
        const uint8_t *pix = NULL, *cols = NULL; uint32_t plen = 0u, ncols = 0u;
        if (!cr_lp(&r, &pix, &plen) || !cr_u32(&r, &ncols) || ncols > 256u
            || !cr_take(&r, (size_t)ncols * 4u, &cols)) return ASPF_CT_INVALID_ARG;
        W25Props props;
        if (!w25_props_read(&r, &props)) return ASPF_CT_INVALID_ARG;
        CtBuf out = {0};
        uint32_t st = w25_encode_indexed_tiff((uint32_t)a0, (uint32_t)a1, (uint32_t)a2, (uint16_t)a3,
            bits_f64(a4), bits_f64(a5), pix, plen, cols, ncols, &props, &out);
        w25_props_free(&props);
        return w25_emit_gp_buf(st, &out, out_buf, out_cap, rep);
    }
    if (subop == 75u) {
        CtRd r = {in_buf, in_len, 0u};
        const uint8_t *bp = NULL; uint32_t blen = 0u, nf = 0u;
        if (!cr_lp(&r, &bp, &blen) || !cr_u32(&r, &nf) || nf > W25_PROPS_MAX_FRAMES) return ASPF_CT_INVALID_ARG;
        if (nf == 0u) { rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_OK; }
        W25Props *frames = (W25Props *)calloc(nf, sizeof(W25Props));
        if (!frames) return ASPF_CT_UNAVAILABLE;
        for (uint32_t i = 0u; i < nf; i++) {
            if (!w25_props_read(&r, &frames[i])) {
                for (uint32_t j = 0u; j < i; j++) w25_props_free(&frames[j]);
                free(frames); return ASPF_CT_INVALID_ARG;
            }
        }
        CtBuf out = {0}; uint32_t st = GP_OK;
        if (a0 == W25_CODEC_PNG) st = w25_props_png(bp, blen, &frames[0], NULL, 0u, false, &out);
        else if (a0 == W25_CODEC_GIF) st = w25_props_gif(bp, blen, frames, nf, &out);
        else if (a0 == W25_CODEC_JPEG) st = w25_props_jpeg(bp, blen, frames, nf, &out);
        else if (a0 == W25_CODEC_TIFF && w25_has_tiff_tags(frames, nf, k_w25_guid_tiff)) {
            cb_put(&out, bp, blen);
            st = out.err ? GP_OUT_OF_MEMORY : w25_props_tiff(&out, frames, nf, k_w25_guid_tiff);
        } else {
            cb_put(&out, bp, blen);
            if (out.err) st = GP_OUT_OF_MEMORY;
        }
        for (uint32_t i = 0u; i < nf; i++) w25_props_free(&frames[i]);
        free(frames);
        return w25_emit_gp_buf(st, &out, out_buf, out_cap, rep);
    }
    if (subop == 76u) {
        CtRd r = {in_buf, in_len, 0u};
        const uint8_t *bp = NULL; uint32_t blen = 0u;
        if (!cr_lp(&r, &bp, &blen)) return ASPF_CT_INVALID_ARG;
        W25Props props;
        if (!w25_props_read(&r, &props)) return ASPF_CT_INVALID_ARG;
        CtBuf out = {0};
        uint32_t st = w25_props_gif(bp, blen, &props, 1u, &out);
        w25_props_free(&props);
        return w25_emit_gp_buf(st, &out, out_buf, out_cap, rep);
    }
    if (subop == 77u) {
        CtRd r = {in_buf, in_len, 0u};
        const uint8_t *bp = NULL, *hp = NULL; uint32_t blen = 0u, hlen = 0u; uint8_t has_h = 0u;
        if (!cr_lp(&r, &bp, &blen) || !w25_cr_u8(&r, &has_h) || !cr_u32(&r, &hlen)
            || hlen > 256u || !cr_take(&r, (size_t)hlen * 4u, &hp)) return ASPF_CT_INVALID_ARG;
        uint32_t hist[256];
        for (uint32_t i = 0u; i < hlen; i++) hist[i] = rd_u32(hp + i * 4u);
        W25Props props;
        if (!w25_props_read(&r, &props)) return ASPF_CT_INVALID_ARG;
        CtBuf out = {0};
        uint32_t st = w25_props_png(bp, blen, &props, hist, hlen, has_h != 0u, &out);
        w25_props_free(&props);
        return w25_emit_gp_buf(st, &out, out_buf, out_cap, rep);
    }
    if (subop == 78u) return w25_op_encode_jpeg(a0, a1, a2, a3, in_buf, in_len, out_buf, out_cap, rep);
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
    if (subop >= 1 && subop <= 19) {
        return op_gdi_font(subop, a0, a1, a2, a3, a4, a5, a6, a7, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    if (subop >= 20 && subop <= 32) {
        return op_path_icm_icu(subop, a0, a1, a2, a3, a4, a5, a6, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    if (subop >= 40 && subop <= 63) {
        return op_gdiplus_dw(subop, a0, a1, a2, a3, a4, a5, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    if (subop >= 64 && subop <= 78) {
        return op_w25_gdi_props(subop, a0, a1, a2, a3, a4, a5, in_buf, in_len, out_buf, out_cap, rep_u64);
    }
    return ASPF_CT_NOT_SUPPORTED;
}

#endif // __APPLE__
