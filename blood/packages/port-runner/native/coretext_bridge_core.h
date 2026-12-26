// SPDX-License-Identifier: MIT OR Apache-2.0
// Internal slab, CoreText/CoreGraphics/ICM/ICU helpers for `coretext_bridge.c`.
// Included solely by `coretext_bridge.c` (under `#if defined(__APPLE__)`).
#ifndef ASPF_RUNNER_CORETEXT_BRIDGE_CORE_H
#define ASPF_RUNNER_CORETEXT_BRIDGE_CORE_H


#if defined(TARGET_OS_OSX) && TARGET_OS_OSX
#define CT_DESC_OPTS ((CTFontOptions)3)
#else
#define CT_DESC_OPTS ((CTFontOptions)0)
#endif

enum {
    CT_SLAB_CAP = 16384,
    CT_INST_CAP = 4096,
    CT_DW_CAP = 256,
    CT_MAX_IO = 16 * 1024 * 1024,
    CT_MAX_GLYPHS = 262144,
    CT_MAX_PTS = 262144,
    CT_MAX_UNITS = 131072,
    GP_OK = 0,
    GP_GENERIC_ERROR = 1,
    GP_INVALID_PARAMETER = 2,
    GP_OUT_OF_MEMORY = 3,
    GP_NOT_IMPLEMENTED = 6,
    GP_FONT_STYLE_NOT_FOUND = 15
};

#define CT_MAGIC_MASK  UINT64_C(0xFFFFFF0000000000)
#define CT_SLAB_MAGIC  UINT64_C(0x00005C0000000000)
#define CT_INST_MAGIC  UINT64_C(0x00005D0000000000)
#define CT_DW_MAGIC    UINT64_C(0x00005E0000000000)

enum {
    CTAG_NONE = 0,
    CTAG_RESOURCE = 1,
    CTAG_FONT = 2,
    CTAG_FILE = 3,
    CTAG_GP_FACE = 4,
    CTAG_TYPESETTER = 5,
    CTAG_LINE = 6,
    CTAG_ICM = 7
};

// ---- Align-1 safe byte reader & growable builder ----

static uint16_t rd_u16(const uint8_t *p) { uint16_t v; memcpy(&v, p, 2); return v; }
static uint32_t rd_u32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static int32_t  rd_i32(const uint8_t *p) { int32_t v;  memcpy(&v, p, 4); return v; }
static uint64_t rd_u64(const uint8_t *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static float    bits_f32(uint32_t b) { float v; memcpy(&v, &b, 4); return v; }
static uint32_t f32_bits(float v)    { uint32_t b; memcpy(&b, &v, 4); return b; }
static double   bits_f64(uint64_t b) { double v; memcpy(&v, &b, 8); return v; }
static uint64_t f64_bits(double v)   { uint64_t b; memcpy(&b, &v, 8); return b; }
static uint16_t be16(const uint8_t *p) { return (uint16_t)((p[0] << 8) | p[1]); }
static uint32_t be32(const uint8_t *p) {
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) | ((uint32_t)p[2] << 8) | p[3];
}
static int32_t clamp_i32_d(double v) {
    if (!isfinite(v)) return 0;
    double r = round(v);
    if (r < (double)INT32_MIN) return INT32_MIN;
    if (r > (double)INT32_MAX) return INT32_MAX;
    return (int32_t)r;
}
static double clamp01(double v) { return v < 0.0 ? 0.0 : (v > 1.0 ? 1.0 : v); }

typedef struct { uint8_t *data; size_t len; size_t cap; bool err; } CtBuf;

static void cb_free(CtBuf *b) { free(b->data); b->data = NULL; b->len = b->cap = 0; }
static bool cb_grow(CtBuf *b, size_t add) {
    if (b->err || add > CT_MAX_IO || b->len > CT_MAX_IO - add) { b->err = true; return false; }
    size_t need = b->len + add;
    if (need <= b->cap) return true;
    size_t nc = b->cap ? b->cap : 256;
    while (nc < need) { nc = nc > (CT_MAX_IO / 2) ? CT_MAX_IO : nc * 2; }
    uint8_t *p = (uint8_t *)realloc(b->data, nc);
    if (!p) { b->err = true; return false; }
    b->data = p; b->cap = nc; return true;
}
static void cb_put(CtBuf *b, const void *src, size_t n) {
    if (n && cb_grow(b, n)) { memcpy(b->data + b->len, src, n); b->len += n; }
}
static void cb_u8(CtBuf *b, uint8_t v)   { cb_put(b, &v, 1); }
static void cb_u16(CtBuf *b, uint16_t v) { cb_put(b, &v, 2); }
static void cb_u32(CtBuf *b, uint32_t v) { cb_put(b, &v, 4); }
static void cb_i32(CtBuf *b, int32_t v)  { cb_put(b, &v, 4); }
static void cb_u64(CtBuf *b, uint64_t v) { cb_put(b, &v, 8); }
static void cb_f32(CtBuf *b, float v)    { uint32_t x = f32_bits(v); cb_put(b, &x, 4); }
static void cb_lp(CtBuf *b, const void *src, size_t n) {
    if (n > UINT32_MAX) { b->err = true; return; }
    cb_u32(b, (uint32_t)n); cb_put(b, src, n);
}

static int32_t ct_emit(uint8_t *out, uint32_t cap, uint64_t *rep, const void *src, size_t len) {
    if (len > CT_MAX_IO) return ASPF_CT_INVALID_ARG;
    rep[4] = (uint64_t)len;
    if (len > (size_t)cap) return ASPF_CT_BUFFER_TOO_SMALL;
    if (len && src && out) memcpy(out, src, len);
    return ASPF_CT_OK;
}

typedef struct { const uint8_t *p; size_t n; size_t pos; } CtRd;
static bool cr_take(CtRd *r, size_t k, const uint8_t **out) {
    if (k > r->n - r->pos) return false;
    *out = r->p + r->pos; r->pos += k; return true;
}
static bool cr_u32(CtRd *r, uint32_t *v) { const uint8_t *q; if (!cr_take(r, 4, &q)) return false; *v = rd_u32(q); return true; }
static bool cr_i32(CtRd *r, int32_t *v)  { const uint8_t *q; if (!cr_take(r, 4, &q)) return false; *v = rd_i32(q); return true; }
static bool cr_u64(CtRd *r, uint64_t *v) { const uint8_t *q; if (!cr_take(r, 8, &q)) return false; *v = rd_u64(q); return true; }
static bool cr_lp(CtRd *r, const uint8_t **s, uint32_t *l) {
    if (!cr_u32(r, l)) return false;
    return cr_take(r, *l, s);
}

// ---- Refcounted slab objects ----

typedef struct { uint32_t refs; CFDataRef data; CFArrayRef descs; } CtResObj;
typedef struct { uint32_t refs; CTFontRef font; } CtFontObj;
typedef struct { uint32_t refs; int fd; uint32_t length; } CtFileObj;
typedef struct { uint32_t refs; CTFontRef font; CFDataRef data; uint32_t style; } CtGpFaceObj;
typedef struct { uint32_t refs; CTTypesetterRef ts; CFStringRef str; uint16_t *units; size_t len; } CtTsObj;
typedef struct { uint32_t refs; CTLineRef line; float advance; float origin; } CtLineObj;

typedef struct {
    uint8_t kind; // 0=none, 1=ident, 2=gamma, 3=lut, 4=para, 5=srgb
    uint8_t func;
    double p[7];
    uint16_t *lut;
    size_t lut_n;
} CtCurve;

typedef struct { double to_xyz[3][3]; double from_xyz[3][3]; CtCurve trc[3]; } CtColorModel;
typedef struct { uint32_t refs; CtColorModel src; CtColorModel dst; } CtIcmObj;

typedef struct { void *ptr; uint32_t gen; uint8_t tag; uint8_t live; } CtSlot;
static pthread_mutex_t g_slab_mu = PTHREAD_MUTEX_INITIALIZER;
static CtSlot g_slab[CT_SLAB_CAP];
static uint32_t g_slab_next = 1;

typedef struct { CTFontRef font; uint32_t style; uint16_t upm; uint32_t traits; char *family; } CtInstEntry;
static pthread_mutex_t g_inst_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_inst_inited = 0;
static CtInstEntry g_inst[CT_INST_CAP];
static uint32_t g_inst_count = 0;

typedef struct { CTFontRef font; char family[128]; uint32_t weight; uint32_t style; } CtDwEntry;
static pthread_mutex_t g_dw_mu = PTHREAD_MUTEX_INITIALIZER;
static CtDwEntry g_dw[CT_DW_CAP];
static uint32_t g_dw_cursor = 0;

static void obj_destroy(uint8_t tag, void *ptr) {
    if (!ptr) return;
    switch (tag) {
    case CTAG_RESOURCE: {
        CtResObj *o = (CtResObj *)ptr;
        if (o->descs) CFRelease(o->descs);
        if (o->data) CFRelease(o->data);
        free(o); break;
    }
    case CTAG_FONT: {
        CtFontObj *o = (CtFontObj *)ptr;
        if (o->font) CFRelease(o->font);
        free(o); break;
    }
    case CTAG_FILE: {
        CtFileObj *o = (CtFileObj *)ptr;
        if (o->fd >= 0) close(o->fd);
        free(o); break;
    }
    case CTAG_GP_FACE: {
        CtGpFaceObj *o = (CtGpFaceObj *)ptr;
        if (o->font) CFRelease(o->font);
        if (o->data) CFRelease(o->data);
        free(o); break;
    }
    case CTAG_TYPESETTER: {
        CtTsObj *o = (CtTsObj *)ptr;
        if (o->ts) CFRelease(o->ts);
        if (o->str) CFRelease(o->str);
        free(o->units); free(o); break;
    }
    case CTAG_LINE: {
        CtLineObj *o = (CtLineObj *)ptr;
        if (o->line) CFRelease(o->line);
        free(o); break;
    }
    case CTAG_ICM: {
        CtIcmObj *o = (CtIcmObj *)ptr;
        for (int i = 0; i < 3; i++) { free(o->src.trc[i].lut); free(o->dst.trc[i].lut); }
        free(o); break;
    }
    default: free(ptr); break;
    }
}

static void obj_unref(uint8_t tag, void *ptr) {
    if (!ptr) return;
    bool dead = false;
    pthread_mutex_lock(&g_slab_mu);
    uint32_t *rc = (uint32_t *)ptr;
    if (*rc > 0 && --(*rc) == 0) dead = true;
    pthread_mutex_unlock(&g_slab_mu);
    if (dead) obj_destroy(tag, ptr);
}

static uint64_t slab_insert(uint8_t tag, void *ptr) {
    if (!ptr) return 0;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0; i < CT_SLAB_CAP - 1; i++) {
        uint32_t idx = ((g_slab_next - 1u + i) % (CT_SLAB_CAP - 1u)) + 1u;
        if (!g_slab[idx].live) {
            uint32_t gen = g_slab[idx].gen + 1u;
            if (gen == 0 || gen > 0xFFFFu) gen = 1u;
            *(uint32_t *)ptr = 1u;
            g_slab[idx].ptr = ptr;
            g_slab[idx].gen = gen;
            g_slab[idx].tag = tag;
            g_slab[idx].live = 1u;
            g_slab_next = (idx % (CT_SLAB_CAP - 1u)) + 1u;
            pthread_mutex_unlock(&g_slab_mu);
            return CT_SLAB_MAGIC | ((uint64_t)gen << 24) | ((uint64_t)idx << 3);
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return 0;
}

static void *slab_retain(uint64_t h, uint8_t tag) {
    if ((h & CT_MAGIC_MASK) != CT_SLAB_MAGIC || (h & 7u) != 0) return NULL;
    uint32_t idx = (uint32_t)((h >> 3) & 0x1FFFFFu);
    uint32_t gen = (uint32_t)((h >> 24) & 0xFFFFu);
    if (idx == 0 || idx >= CT_SLAB_CAP || gen == 0) return NULL;
    pthread_mutex_lock(&g_slab_mu);
    CtSlot *s = &g_slab[idx];
    void *p = (s->live && s->tag == tag && s->gen == gen) ? s->ptr : NULL;
    if (p) (*(uint32_t *)p)++;
    pthread_mutex_unlock(&g_slab_mu);
    return p;
}

static bool slab_remove(uint64_t h, uint8_t tag) {
    if ((h & CT_MAGIC_MASK) != CT_SLAB_MAGIC || (h & 7u) != 0) return false;
    uint32_t idx = (uint32_t)((h >> 3) & 0x1FFFFFu);
    uint32_t gen = (uint32_t)((h >> 24) & 0xFFFFu);
    if (idx == 0 || idx >= CT_SLAB_CAP || gen == 0) return false;
    void *dead_ptr = NULL;
    bool ok = false;
    pthread_mutex_lock(&g_slab_mu);
    CtSlot *s = &g_slab[idx];
    if (s->live && s->tag == tag && s->gen == gen) {
        void *p = s->ptr;
        s->ptr = NULL; s->tag = 0; s->live = 0;
        if (p && (*(uint32_t *)p) > 0 && --(*(uint32_t *)p) == 0) dead_ptr = p;
        ok = true;
    }
    pthread_mutex_unlock(&g_slab_mu);
    if (dead_ptr) obj_destroy(tag, dead_ptr);
    return ok;
}

static uint64_t slab_put_font(CTFontRef cf) {
    if (!cf) return 0;
    CtFontObj *o = (CtFontObj *)calloc(1, sizeof(*o));
    if (!o) { CFRelease(cf); return 0; }
    o->font = cf;
    uint64_t h = slab_insert(CTAG_FONT, o);
    if (!h) { CFRelease(cf); free(o); }
    return h;
}

// ---- CoreFoundation helpers ----

static char *cfstr_to_utf8(CFStringRef s, size_t *out_len) {
    if (!s) return NULL;
    CFIndex n = CFStringGetLength(s);
    CFIndex max = CFStringGetMaximumSizeForEncoding(n, kCFStringEncodingUTF8) + 1;
    if (max <= 0 || max > CT_MAX_IO) return NULL;
    char *buf = (char *)malloc((size_t)max);
    if (!buf) return NULL;
    if (!CFStringGetCString(s, buf, max, kCFStringEncodingUTF8)) { free(buf); return NULL; }
    if (out_len) *out_len = strlen(buf);
    return buf;
}

static void ascii_lower_buf(char *s, size_t n) {
    for (size_t i = 0; i < n; i++) {
        if (s[i] >= 'A' && s[i] <= 'Z') s[i] = (char)(s[i] + 32);
    }
}

static bool sfnt_offsets(const uint8_t *b, size_t n, uint32_t **out_offs, size_t *out_n) {
    if (n < 12) return false;
    uint32_t tag = be32(b);
    if (tag == 0x74746366u) { // 'ttcf'
        uint32_t cnt = be32(b + 8);
        if (cnt == 0 || cnt > 65536 || (size_t)cnt > (n - 12) / 4) return false;
        uint32_t *offs = (uint32_t *)malloc(cnt * sizeof(uint32_t));
        if (!offs) return false;
        for (uint32_t i = 0; i < cnt; i++) {
            uint32_t o = be32(b + 12 + i * 4);
            if (o > n || n - o < 12) { free(offs); return false; }
            offs[i] = o;
        }
        *out_offs = offs; *out_n = cnt; return true;
    }
    if (tag == 0x00010000u || tag == 0x4F54544Fu || tag == 0x74727565u) {
        uint32_t *offs = (uint32_t *)malloc(sizeof(uint32_t));
        if (!offs) return false;
        offs[0] = 0; *out_offs = offs; *out_n = 1; return true;
    }
    return false;
}

static bool fd_read_exact(int fd, uint8_t *dst, size_t n, uint64_t off) {
    size_t got = 0;
    while (got < n) {
        ssize_t r = pread(fd, dst + got, n - got, (off_t)(off + got));
        if (r <= 0) return false;
        got += (size_t)r;
    }
    return true;
}

static bool ttc_matches_name(int fd, uint64_t fsize, uint64_t off, const uint8_t *want, size_t want_n) {
    uint8_t hdr[12];
    if (off > fsize || fsize - off < 12 || !fd_read_exact(fd, hdr, 12, off)) return false;
    uint16_t nt = be16(hdr + 4);
    if (nt > 4096 || (uint64_t)nt * 16 > fsize - off - 12) return false;
    uint8_t rec[16];
    for (uint16_t i = 0; i < nt; i++) {
        if (!fd_read_exact(fd, rec, 16, off + 12 + (uint64_t)i * 16)) return false;
        if (be32(rec) == 0x6E616D65u) { // 'name'
            uint32_t toff = be32(rec + 8), tlen = be32(rec + 12);
            if (tlen != want_n || toff > fsize || tlen > fsize - toff) return false;
            if (tlen == 0) return true;
            uint8_t *tmp = (uint8_t *)malloc(tlen);
            if (!tmp) return false;
            bool eq = fd_read_exact(fd, tmp, tlen, toff) && memcmp(tmp, want, tlen) == 0;
            free(tmp);
            return eq;
        }
    }
    return false;
}

static int32_t gdi_muldiv(int32_t a, int32_t b, int32_t c) {
    if (c == 0) return -1;
    int64_t p = (int64_t)a * (int64_t)b;
    int64_t d = (int64_t)c;
    int64_t q = (p >= 0) ? (p + (d > 0 ? d / 2 : -d / 2)) / d : (p - (d > 0 ? d / 2 : -d / 2)) / d;
    if (q < INT32_MIN) return INT32_MIN;
    if (q > INT32_MAX) return INT32_MAX;
    return (int32_t)q;
}

static bool font_is_mono_name(uint8_t paf, const char *face, size_t n) {
    if ((paf & 3u) == 1u) return true;
    char lo[128];
    if (n >= sizeof(lo)) n = sizeof(lo) - 1;
    memcpy(lo, face, n); lo[n] = 0; ascii_lower_buf(lo, n);
    return strstr(lo, "courier") || strstr(lo, "consolas") || strstr(lo, "mono")
        || strstr(lo, "fixed") || strstr(lo, "terminal") || strstr(lo, "menlo");
}

// ---- GDI32 font opening (matches font_extensions.rs) ----

typedef struct {
    int32_t height, width, weight;
    uint8_t italic, paf, underline, strike_out, charset;
    uint64_t priv_tok, priv_idx;
    uint32_t design_n;
    int32_t design[16];
    const uint8_t *face;
    uint32_t face_n;
} CtGdiFontReq;

static bool parse_gdi_font_req(CtRd *r, CtGdiFontReq *f) {
    memset(f, 0, sizeof(*f));
    const uint8_t *hdr;
    if (!cr_take(r, 17, &hdr)) return false;
    f->height = rd_i32(hdr); f->width = rd_i32(hdr + 4); f->weight = rd_i32(hdr + 8);
    f->italic = hdr[12]; f->paf = hdr[13]; f->underline = hdr[14];
    f->strike_out = hdr[15]; f->charset = hdr[16];
    if (!cr_u64(r, &f->priv_tok) || !cr_u64(r, &f->priv_idx) || !cr_u32(r, &f->design_n)) return false;
    if (f->design_n > 16) return false;
    for (uint32_t i = 0; i < f->design_n; i++) {
        if (!cr_i32(r, &f->design[i])) return false;
    }
    return cr_lp(r, &f->face, &f->face_n);
}

static CTFontRef apply_variation(CTFontRef base, const int32_t *vals, uint32_t n) {
    CFDataRef fvar = CTFontCopyTable(base, 0x66766172u, kCTFontTableOptionNoOptions);
    if (!fvar) return NULL;
    const uint8_t *tb = CFDataGetBytePtr(fvar);
    size_t tl = (size_t)CFDataGetLength(fvar);
    bool ok = tl >= 16 && be32(tb) == 0x00010000u;
    uint16_t start = ok ? be16(tb + 4) : 0, cnt = ok ? be16(tb + 8) : 0, stride = ok ? be16(tb + 10) : 0;
    if (!ok || start < 16 || cnt != n || stride < 20 || (size_t)start + (size_t)cnt * stride > tl) {
        CFRelease(fvar); return NULL;
    }
    uint32_t tags[16]; double reqv[16], defv[16];
    for (uint32_t i = 0; i < n; i++) {
        const uint8_t *ax = tb + start + i * stride;
        tags[i] = be32(ax);
        int32_t mn = (int32_t)be32(ax + 4), df = (int32_t)be32(ax + 8), mx = (int32_t)be32(ax + 12);
        int64_t rv = (int64_t)vals[i] * 65536;
        if (rv < INT32_MIN || rv > INT32_MAX || df < mn || df > mx || (int32_t)rv < mn || (int32_t)rv > mx) {
            CFRelease(fvar); return NULL;
        }
        for (uint32_t j = 0; j < i; j++) if (tags[j] == tags[i]) { CFRelease(fvar); return NULL; }
        reqv[i] = (double)vals[i]; defv[i] = (double)df / 65536.0;
    }
    CFRelease(fvar);
    CTFontDescriptorRef desc = CTFontCopyFontDescriptor(base);
    if (!desc) return NULL;
    CFNumberRef keys[16] = {0};
    for (uint32_t i = 0; i < n; i++) {
        int32_t st = (int32_t)tags[i];
        keys[i] = CFNumberCreate(NULL, kCFNumberSInt32Type, &st);
        CTFontDescriptorRef nd = keys[i] ? CTFontDescriptorCreateCopyWithVariation(desc, keys[i], (CGFloat)reqv[i]) : NULL;
        CFRelease(desc); desc = nd;
        if (!desc) break;
    }
    CTFontRef created = desc ? CTFontCreateWithFontDescriptorAndOptions(desc, CTFontGetSize(base), NULL, 0) : NULL;
    if (desc) CFRelease(desc);
    CFDictionaryRef vars = created ? CTFontCopyVariation(created) : NULL;
    bool matched = (created != NULL);
    for (uint32_t i = 0; i < n && matched; i++) {
        double actual = defv[i];
        const void *num = vars ? CFDictionaryGetValue(vars, keys[i]) : NULL;
        if (num && !CFNumberGetValue((CFNumberRef)num, kCFNumberFloat64Type, &actual)) matched = false;
        if (!isfinite(actual) || fabs(actual - reqv[i]) > 1.0 / 65536.0) matched = false;
    }
    for (uint32_t i = 0; i < n; i++) if (keys[i]) CFRelease(keys[i]);
    if (vars) CFRelease(vars);
    if (!matched && created) { CFRelease(created); created = NULL; }
    return created;
}

static double ct_avg_width(CTFontRef f) {
    int32_t px = clamp_i32_d(CTFontGetSize(f));
    int32_t upm = (int32_t)CTFontGetUnitsPerEm(f);
    if (px <= 0 || upm <= 0) return 0.0;
    CFDataRef os2 = CTFontCopyTable(f, 0x4F532F32u, kCTFontTableOptionNoOptions);
    if (os2) {
        if (CFDataGetLength(os2) >= 4) {
            int16_t raw = (int16_t)be16(CFDataGetBytePtr(os2) + 2);
            double v = (double)abs((int)raw) * (double)px / (double)upm;
            CFRelease(os2);
            if (v > 0.0 && isfinite(v)) return v;
        } else {
            CFRelease(os2);
        }
    }
    UniChar ch = 'x'; CGGlyph g = 0; CGSize adv = {0, 0};
    CTFontGetGlyphsForCharacters(f, &ch, &g, 1);
    CTFontGetAdvancesForGlyphs(f, kCTFontOrientationHorizontal, &g, &adv, 1);
    return (adv.width > 0.0 && isfinite(adv.width)) ? (double)adv.width : 0.0;
}

static CTFontRef open_gdi_ctfont(const CtGdiFontReq *f) {
    int64_t ah = f->height == 0 ? 16 : llabs((long long)f->height);
    if (ah < 4) ah = 4;
    if (ah > 65535) ah = 65535;
    double pt = (double)ah;
    CTFontRef sel = NULL;
    if (f->priv_tok != 0) {
        CtResObj *ro = (CtResObj *)slab_retain(f->priv_tok, CTAG_RESOURCE);
        if (!ro) return NULL;
        CFIndex cnt = CFArrayGetCount(ro->descs);
        if (f->priv_idx < (uint64_t)cnt) {
            CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(ro->descs, (CFIndex)f->priv_idx);
            sel = CTFontCreateWithFontDescriptorAndOptions(d, (CGFloat)pt, NULL, CT_DESC_OPTS);
        }
        obj_unref(CTAG_RESOURCE, ro);
    } else {
        const char *name = "Helvetica";
        size_t nlen = 9;
        if (font_is_mono_name(f->paf, (const char *)f->face, f->face_n)) {
            name = "Courier"; nlen = 7;
        } else if (f->face_n > 0) {
            name = (const char *)f->face; nlen = f->face_n;
        }
        CFStringRef cs = CFStringCreateWithBytes(NULL, (const UInt8 *)name, (CFIndex)nlen, kCFStringEncodingUTF8, false);
        if (cs) { sel = CTFontCreateWithName(cs, (CGFloat)pt, NULL); CFRelease(cs); }
    }
    if (!sel) return NULL;
    if (f->design_n > 0) {
        CTFontRef var = apply_variation(sel, f->design, f->design_n);
        CFRelease(sel); sel = var;
        if (!sel) return NULL;
    } else if (f->priv_tok == 0) {
        CTFontSymbolicTraits tr = (f->italic ? kCTFontTraitItalic : 0u) | (f->weight >= 700 ? kCTFontTraitBold : 0u);
        if (tr != 0 && (CTFontGetSymbolicTraits(sel) & tr) != tr) {
            CTFontRef st = CTFontCreateCopyWithSymbolicTraits(sel, 0.0, NULL, tr, tr);
            if (st) { CFRelease(sel); sel = st; }
        }
    }
    if (f->width != 0) {
        double nat = ct_avg_width(sel);
        if (nat <= 0.0) { CFRelease(sel); return NULL; }
        double aw = (double)llabs((long long)f->width);
        CGAffineTransform m = CGAffineTransformMake((CGFloat)(aw / nat), 0, 0, 1, 0, 0);
        CTFontRef sc = CTFontCreateCopyWithAttributes(sel, 0.0, &m, NULL);
        CFRelease(sel); sel = sc;
    }
    return sel;
}

// ---- Path serialization helpers ----

typedef struct { CtBuf *b; uint32_t count; bool failed; } PathSegCol;
static void path_seg_cb(void *info, const CGPathElement *e) {
    PathSegCol *c = (PathSegCol *)info;
    if (c->failed || c->count >= CT_MAX_PTS) { c->failed = true; return; }
    int32_t k = (int32_t)e->type;
    double x0 = 0, y0 = 0, x1 = 0, y1 = 0, x2 = 0, y2 = 0;
    if (k == 0 || k == 1) { x0 = e->points[0].x; y0 = e->points[0].y; }
    else if (k == 2) { x0 = e->points[0].x; y0 = e->points[0].y; x1 = e->points[1].x; y1 = e->points[1].y; }
    else if (k == 3) {
        x0 = e->points[0].x; y0 = e->points[0].y;
        x1 = e->points[1].x; y1 = e->points[1].y;
        x2 = e->points[2].x; y2 = e->points[2].y;
    } else if (k != 4) return;
    cb_i32(c->b, k);
    cb_u64(c->b, f64_bits(x0)); cb_u64(c->b, f64_bits(y0));
    cb_u64(c->b, f64_bits(x1)); cb_u64(c->b, f64_bits(y1));
    cb_u64(c->b, f64_bits(x2)); cb_u64(c->b, f64_bits(y2));
    c->count++;
}

typedef struct { CtBuf *b; uint32_t count; bool failed; } NormSegCol;
static void norm_seg_cb(void *info, const CGPathElement *e) {
    NormSegCol *c = (NormSegCol *)info;
    if (c->failed || c->count >= CT_MAX_PTS) { c->failed = true; return; }
    int32_t k = (int32_t)e->type;
    double x = (k == 0 || k == 1) ? e->points[0].x : 0.0;
    double y = (k == 0 || k == 1) ? e->points[0].y : 0.0;
    if (k != 0 && k != 1 && k != 4) return;
    cb_i32(c->b, k); cb_u32(c->b, 0);
    cb_u64(c->b, f64_bits(x)); cb_u64(c->b, f64_bits(y));
    c->count++;
}

typedef struct {
    CtBuf *b; // starts with u32 count, followed by (f32 x, f32 y, u8 kind)
    float m[6];
    uint32_t count;
    int64_t start;
    float last_x, last_y;
    int32_t gp_err;
} GpOutlineCol;

static void gpo_push(GpOutlineCol *o, float x, float y, uint8_t kind) {
    if (!isfinite(x) || !isfinite(y)) { o->gp_err = GP_INVALID_PARAMETER; return; }
    if (o->count >= CT_MAX_PTS) { o->gp_err = GP_OUT_OF_MEMORY; return; }
    cb_f32(o->b, x); cb_f32(o->b, y); cb_u8(o->b, kind);
    o->last_x = x; o->last_y = y; o->count++;
}
static void gpo_finish(GpOutlineCol *o) {
    if (o->start < 0) return;
    uint32_t st = (uint32_t)o->start;
    o->start = -1;
    if (o->count == st + 1) { o->count--; o->b->len -= 9; }
    else if (o->count > st) { o->b->data[o->b->len - 1] |= 0x80u; }
}
static void gpo_cb(void *info, const CGPathElement *e) {
    GpOutlineCol *o = (GpOutlineCol *)info;
    if (o->gp_err != GP_OK) return;
    float *m = o->m;
    if (e->type == kCGPathElementCloseSubpath) { gpo_finish(o); return; }
    if (e->type == kCGPathElementMoveToPoint) {
        gpo_finish(o);
        float px = (float)e->points[0].x, py = (float)e->points[0].y;
        o->start = (int64_t)o->count;
        gpo_push(o, px * m[0] + py * m[2] + m[4], px * m[1] + py * m[3] + m[5], 0);
        return;
    }
    if (o->start < 0) { o->gp_err = GP_GENERIC_ERROR; return; }
    if (e->type == kCGPathElementAddLineToPoint) {
        float px = (float)e->points[0].x, py = (float)e->points[0].y;
        gpo_push(o, px * m[0] + py * m[2] + m[4], px * m[1] + py * m[3] + m[5], 1);
    } else if (e->type == kCGPathElementAddQuadCurveToPoint) {
        float fx = o->last_x, fy = o->last_y;
        float cx0 = (float)e->points[0].x, cy0 = (float)e->points[0].y;
        float ex0 = (float)e->points[1].x, ey0 = (float)e->points[1].y;
        float cx = cx0 * m[0] + cy0 * m[2] + m[4], cy = cx0 * m[1] + cy0 * m[3] + m[5];
        float ex = ex0 * m[0] + ey0 * m[2] + m[4], ey = ex0 * m[1] + ey0 * m[3] + m[5];
        gpo_push(o, fx + (cx - fx) * (2.0f / 3.0f), fy + (cy - fy) * (2.0f / 3.0f), 3);
        gpo_push(o, ex + (cx - ex) * (2.0f / 3.0f), ey + (cy - ey) * (2.0f / 3.0f), 3);
        gpo_push(o, ex, ey, 3);
    } else if (e->type == kCGPathElementAddCurveToPoint) {
        for (int i = 0; i < 3; i++) {
            float px = (float)e->points[i].x, py = (float)e->points[i].y;
            gpo_push(o, px * m[0] + py * m[2] + m[4], px * m[1] + py * m[3] + m[5], 3);
        }
    }
}

static CGMutablePathRef parse_contours_cgpath(CtRd *r, bool *has_dashes, CGFloat **dashes_out, size_t *nd_out) {
    uint32_t nc = 0;
    if (!cr_u32(r, &nc) || nc > 65536) return NULL;
    CGMutablePathRef path = CGPathCreateMutable();
    if (!path) return NULL;
    size_t total_pts = 0;
    for (uint32_t i = 0; i < nc; i++) {
        const uint8_t *ch;
        if (!cr_take(r, 8, &ch)) { CGPathRelease(path); return NULL; }
        bool closed = ch[0] != 0;
        uint32_t np = rd_u32(ch + 4);
        if (np > CT_MAX_PTS || total_pts + np > CT_MAX_PTS) { CGPathRelease(path); return NULL; }
        total_pts += np;
        const uint8_t *pts;
        if (!cr_take(r, (size_t)np * 8, &pts)) { CGPathRelease(path); return NULL; }
        for (uint32_t j = 0; j < np; j++) {
            int32_t x = rd_i32(pts + j * 8), y = rd_i32(pts + j * 8 + 4);
            if (llabs(x) > (1LL << 26) || llabs(y) > (1LL << 26)) { CGPathRelease(path); return NULL; }
            if (j == 0) CGPathMoveToPoint(path, NULL, (CGFloat)x, (CGFloat)y);
            else CGPathAddLineToPoint(path, NULL, (CGFloat)x, (CGFloat)y);
        }
        if (closed && np > 0) CGPathCloseSubpath(path);
    }
    *has_dashes = false; *dashes_out = NULL; *nd_out = 0;
    if (r->pos < r->n) {
        uint32_t nd = 0;
        if (!cr_u32(r, &nd) || nd > 1024) { CGPathRelease(path); return NULL; }
        if (nd > 0) {
            CGFloat *ds = (CGFloat *)malloc(nd * sizeof(CGFloat));
            if (!ds) { CGPathRelease(path); return NULL; }
            for (uint32_t i = 0; i < nd; i++) {
                uint64_t b = 0;
                if (!cr_u64(r, &b)) { free(ds); CGPathRelease(path); return NULL; }
                double dv = bits_f64(b);
                if (!isfinite(dv) || dv < 0.0) { free(ds); CGPathRelease(path); return NULL; }
                ds[i] = (CGFloat)dv;
            }
            *has_dashes = true; *dashes_out = ds; *nd_out = nd;
        }
    }
    return path;
}

// ---- GDI32 ICM matrix mapper (matches crates/win32-rt/src/misc/mscms/matrix.rs) ----

static double srgb_eotf(double u) {
    u = clamp01(u);
    return u <= 0.04045 ? u / 12.92 : pow((u + 0.055) / 1.055, 2.4);
}
static double curve_eval(const CtCurve *c, double u) {
    u = clamp01(u);
    switch (c->kind) {
    case 1: return u;
    case 2: return pow(u, c->p[0]);
    case 3: {
        if (c->lut_n < 2) return u;
        double pos = u * (double)(c->lut_n - 1);
        size_t i = (size_t)pos;
        if (i >= c->lut_n - 1) return (double)c->lut[c->lut_n - 1] / 65535.0;
        double t = pos - (double)i;
        double a = (double)c->lut[i] / 65535.0, b = (double)c->lut[i + 1] / 65535.0;
        return a + (b - a) * t;
    }
    case 4: {
        double g = c->p[0], a = c->p[1], b = c->p[2], cv = c->p[3], d = c->p[4], e = c->p[5], f = c->p[6];
        if (c->func == 0) return pow(u, g);
        if (c->func == 1) { double x = a * u + b; return u >= -b / a ? pow(x > 0 ? x : 0, g) : 0.0; }
        if (c->func == 2) { double x = a * u + b; return u >= -b / a ? pow(x > 0 ? x : 0, g) + cv : cv; }
        if (c->func == 3) { double x = a * u + b; return u >= d ? pow(x > 0 ? x : 0, g) : cv * u; }
        double x = a * u + b; return u >= d ? pow(x > 0 ? x : 0, g) + e : cv * u + f;
    }
    case 5: return srgb_eotf(u);
    default: return u;
    }
}
static bool invert_3x3(const double m[3][3], double inv[3][3]) {
    double c00 = m[1][1]*m[2][2] - m[1][2]*m[2][1];
    double c01 = m[1][2]*m[2][0] - m[1][0]*m[2][2];
    double c02 = m[1][0]*m[2][1] - m[1][1]*m[2][0];
    double det = m[0][0]*c00 + m[0][1]*c01 + m[0][2]*c02;
    if (!isfinite(det) || fabs(det) < 1e-12) return false;
    double id = 1.0 / det;
    inv[0][0] = c00 * id;
    inv[0][1] = (m[0][2]*m[2][1] - m[0][1]*m[2][2]) * id;
    inv[0][2] = (m[0][1]*m[1][2] - m[0][2]*m[1][1]) * id;
    inv[1][0] = c01 * id;
    inv[1][1] = (m[0][0]*m[2][2] - m[0][2]*m[2][0]) * id;
    inv[1][2] = (m[0][2]*m[1][0] - m[0][0]*m[1][2]) * id;
    inv[2][0] = c02 * id;
    inv[2][1] = (m[0][1]*m[2][0] - m[0][0]*m[2][1]) * id;
    inv[2][2] = (m[0][0]*m[1][1] - m[0][1]*m[1][0]) * id;
    return true;
}
static bool parse_icc_curve(const uint8_t *t, size_t n, CtCurve *out) {
    memset(out, 0, sizeof(*out));
    if (n < 12 || be32(t + 4) != 0) return false;
    uint32_t sig = be32(t);
    if (sig == 0x63757276u) { // 'curv'
        uint32_t cnt = be32(t + 8);
        if (cnt > 65536 || 12 + (size_t)cnt * 2 > n) return false;
        if (cnt == 0) { out->kind = 1; return true; }
        if (cnt == 1) {
            double g = (double)be16(t + 12) / 256.0;
            if (g <= 0.0) return false;
            out->kind = 2; out->p[0] = g; return true;
        }
        out->lut = (uint16_t *)malloc(cnt * sizeof(uint16_t));
        if (!out->lut) return false;
        for (uint32_t i = 0; i < cnt; i++) {
            out->lut[i] = be16(t + 12 + i * 2);
            if (i > 0 && out->lut[i] < out->lut[i - 1]) { free(out->lut); out->lut = NULL; return false; }
        }
        out->kind = 3; out->lut_n = cnt;
        if (!(curve_eval(out, 0.0) < curve_eval(out, 1.0))) { free(out->lut); out->lut = NULL; return false; }
        return true;
    }
    if (sig == 0x70617261u) { // 'para'
        static const uint8_t np[5] = {1, 3, 4, 5, 7};
        uint16_t ft = be16(t + 8);
        if (ft > 4 || be16(t + 10) != 0 || 12 + (size_t)np[ft] * 4 > n) return false;
        out->kind = 4; out->func = (uint8_t)ft;
        for (uint8_t i = 0; i < np[ft]; i++) out->p[i] = (double)(int32_t)be32(t + 12 + i * 4) / 65536.0;
        if (out->p[0] <= 0.0 || (ft >= 1 && out->p[1] <= 0.0)) return false;
        if (ft >= 3 && (out->p[3] < 0.0 || out->p[4] < 0.0 || out->p[4] > 1.0)) return false;
        return curve_eval(out, 0.0) < curve_eval(out, 1.0);
    }
    return false;
}
static bool icc_find_tag(const uint8_t *d, size_t n, uint32_t want, const uint8_t **tp, size_t *tn) {
    if (n < 132) return false;
    uint32_t cnt = be32(d + 128);
    if (cnt == 0 || cnt > 65536 || 132 + (size_t)cnt * 12 > n) return false;
    for (uint32_t i = 0; i < cnt; i++) {
        const uint8_t *e = d + 132 + i * 12;
        if (be32(e) == want) {
            uint32_t off = be32(e + 4), sz = be32(e + 8);
            if (off < 132 + cnt * 12 || (off & 3u) || sz < 8 || off > n || sz > n - off) return false;
            *tp = d + off; *tn = sz; return true;
        }
    }
    return false;
}
static bool parse_icc_rgb(const uint8_t *d, size_t n, CtColorModel *m) {
    memset(m, 0, sizeof(*m));
    if (n < 132) return false;
    uint32_t psz = be32(d);
    if (psz < 132 || psz > n || be32(d + 36) != 0x61637370u) return false; // 'acsp'
    if (be32(d + 16) != 0x52474220u || be32(d + 20) != 0x58595A20u) return false; // 'RGB ', 'XYZ '
    static const uint32_t xyz_tags[3] = {0x7258595Au, 0x6758595Au, 0x6258595Au};
    static const uint32_t trc_tags[3] = {0x72545243u, 0x67545243u, 0x62545243u};
    for (int i = 0; i < 3; i++) {
        const uint8_t *tp; size_t tn;
        if (!icc_find_tag(d, psz, xyz_tags[i], &tp, &tn) || tn < 20 || be32(tp) != 0x58595A20u || be32(tp + 4) != 0) goto fail;
        for (int r = 0; r < 3; r++) m->to_xyz[r][i] = (double)(int32_t)be32(tp + 8 + r * 4) / 65536.0;
        if (!icc_find_tag(d, psz, trc_tags[i], &tp, &tn) || !parse_icc_curve(tp, tn, &m->trc[i])) goto fail;
    }
    if (!invert_3x3(m->to_xyz, m->from_xyz)) goto fail;
    return true;
fail:
    for (int i = 0; i < 3; i++) { free(m->trc[i].lut); m->trc[i].lut = NULL; }
    return false;
}
static bool init_srgb_model(CtColorModel *m) {
    memset(m, 0, sizeof(*m));
    static const double srgb[3][3] = {
        {0.436065673828125, 0.3851470947265625, 0.14306640625},
        {0.2224884033203125, 0.7168731689453125, 0.06060791015625},
        {0.013916015625, 0.097076416015625, 0.7140960693359375}
    };
    memcpy(m->to_xyz, srgb, sizeof(srgb));
    for (int i = 0; i < 3; i++) m->trc[i].kind = 5;
    return invert_3x3(m->to_xyz, m->from_xyz);
}

// ---- GDI+ installed & private face helpers ----

static void gp_ensure_installed(void) {
    if (__builtin_expect(g_inst_inited, 1)) return;
    pthread_mutex_lock(&g_inst_mu);
    if (!g_inst_inited) {
        CTFontCollectionRef col = CTFontCollectionCreateFromAvailableFonts(NULL);
        CFArrayRef descs = col ? CTFontCollectionCreateMatchingFontDescriptors(col) : NULL;
        if (descs) {
            CFIndex cnt = CFArrayGetCount(descs);
            for (CFIndex i = 0; i < cnt && g_inst_count < CT_INST_CAP; i++) {
                CTFontDescriptorRef d = (CTFontDescriptorRef)CFArrayGetValueAtIndex(descs, i);
                if (!d) continue;
                CTFontRef f = CTFontCreateWithFontDescriptorAndOptions(d, 0.0, NULL, CT_DESC_OPTS);
                if (!f) continue;
                CFStringRef fn = CTFontCopyFamilyName(f);
                size_t flen = 0;
                char *fam = fn ? cfstr_to_utf8(fn, &flen) : NULL;
                if (fn) CFRelease(fn);
                unsigned upm = CTFontGetUnitsPerEm(f);
                if (!fam || flen == 0 || fam[0] == '@' || fam[0] == '.' || upm == 0 || upm > 65535u) {
                    free(fam); CFRelease(f); continue;
                }
                CTFontSymbolicTraits tr = CTFontGetSymbolicTraits(f);
                CFDataRef os2 = CTFontCopyTable(f, 0x4F532F32u, kCTFontTableOptionNoOptions);
                uint16_t wt = (tr & kCTFontTraitBold) ? 700u : 400u;
                if (os2) {
                    if (CFDataGetLength(os2) >= 6) {
                        uint16_t w = be16(CFDataGetBytePtr(os2) + 4);
                        if (w >= 1 && w <= 1000) wt = w;
                    }
                    CFRelease(os2);
                }
                uint32_t st = (wt >= 700u ? 1u : 0u) | ((tr & kCTFontTraitItalic) ? 2u : 0u);
                CtInstEntry *e = &g_inst[g_inst_count++];
                e->font = f; e->style = st; e->upm = (uint16_t)upm; e->traits = tr; e->family = fam;
            }
            CFRelease(descs);
        }
        if (col) CFRelease(col);
        g_inst_inited = 1;
    }
    pthread_mutex_unlock(&g_inst_mu);
}

static void cb_push_table(CtBuf *b, CTFontRef f, CTFontTableTag tag) {
    CFDataRef d = CTFontCopyTable(f, tag, kCTFontTableOptionNoOptions);
    if (!d) { cb_u32(b, 0); return; }
    CFIndex n = CFDataGetLength(d);
    if (n <= 0 || n > 4 * 1024 * 1024) cb_u32(b, 0);
    else cb_lp(b, CFDataGetBytePtr(d), (size_t)n);
    CFRelease(d);
}

static void cb_push_gp_face(CtBuf *b, uint64_t handle, uint16_t upm, uint32_t traits, const char *fam, CTFontRef f) {
    cb_u64(b, handle);
    cb_u16(b, upm);
    cb_u16(b, 0);
    cb_u32(b, traits);
    cb_lp(b, fam, strlen(fam));
    cb_push_table(b, f, 0x68686561u); // hhea
    cb_push_table(b, f, 0x4F532F32u); // OS/2
    cb_push_table(b, f, 0x6E616D65u); // name
    cb_push_table(b, f, 0x56444D58u); // VDMX
}

static CTFontRef gp_make_scaled_font(uint64_t face_id, float em, int32_t style, int32_t *gp_err) {
    if (!isfinite(em) || em <= 0.0f) { *gp_err = GP_INVALID_PARAMETER; return NULL; }
    CTFontRef base = NULL;
    uint32_t fstyle = 0;
    if ((face_id & CT_MAGIC_MASK) == CT_INST_MAGIC && (face_id & 7u) == 0) {
        gp_ensure_installed();
        uint64_t idx = (face_id & ~CT_MAGIC_MASK) >> 3;
        if (idx >= 1 && idx <= g_inst_count) {
            base = (CTFontRef)CFRetain(g_inst[idx - 1].font);
            fstyle = g_inst[idx - 1].style;
        }
    } else if ((face_id & CT_MAGIC_MASK) == CT_SLAB_MAGIC) {
        CtGpFaceObj *fo = (CtGpFaceObj *)slab_retain(face_id, CTAG_GP_FACE);
        if (fo) { base = (CTFontRef)CFRetain(fo->font); fstyle = fo->style; obj_unref(CTAG_GP_FACE, fo); }
    } else if (face_id == 0) {
        gp_ensure_installed();
        if (g_inst_count > 0) { base = (CTFontRef)CFRetain(g_inst[0].font); fstyle = g_inst[0].style; }
    }
    if (!base) { *gp_err = GP_FONT_STYLE_NOT_FOUND; return NULL; }
    CGAffineTransform slant = CGAffineTransformMake(1.0, 0.0, 0.25, 1.0, 0.0, 0.0);
    const CGAffineTransform *mp = ((style & 2) && !(fstyle & 2)) ? &slant : NULL;
    CTFontRef out = CTFontCreateCopyWithAttributes(base, (CGFloat)em, mp, NULL);
    CFRelease(base);
    if (!out) *gp_err = GP_FONT_STYLE_NOT_FOUND;
    return out;
}

static int32_t gpo_append_glyph(GpOutlineCol *o, CTFontRef font, CGGlyph glyph) {
    CGPathRef gp = CTFontCreatePathForGlyph(font, glyph, NULL);
    if (!gp) {
        CGRect ink = CTFontGetBoundingRectsForGlyphs(font, kCTFontOrientationHorizontal, &glyph, NULL, 1);
        if (ink.size.width > 0.0 && ink.size.height > 0.0) return GP_NOT_IMPLEMENTED;
        return GP_OK;
    }
    CGPathApply(gp, o, gpo_cb);
    CGPathRelease(gp);
    if (o->gp_err != GP_OK) return o->gp_err;
    gpo_finish(o);
    return GP_OK;
}

static bool is_combining_mark(uint32_t ch) {
    return (ch >= 0x0300 && ch <= 0x036F) || (ch >= 0x0483 && ch <= 0x0489)
        || (ch >= 0x0591 && ch <= 0x05BD) || ch == 0x05BF || (ch >= 0x05C1 && ch <= 0x05C2)
        || (ch >= 0x05C4 && ch <= 0x05C5) || ch == 0x05C7
        || (ch >= 0x0610 && ch <= 0x061A) || (ch >= 0x064B && ch <= 0x065F) || ch == 0x0670
        || (ch >= 0x06D6 && ch <= 0x06DC) || (ch >= 0x06DF && ch <= 0x06E4)
        || (ch >= 0x06E7 && ch <= 0x06E8) || (ch >= 0x06EA && ch <= 0x06ED)
        || ch == 0x0E31 || (ch >= 0x0E34 && ch <= 0x0E3A) || (ch >= 0x0E47 && ch <= 0x0E4E)
        || (ch >= 0x1DC0 && ch <= 0x1DFF) || (ch >= 0x20D0 && ch <= 0x20FF)
        || (ch >= 0xFE20 && ch <= 0xFE2F);
}

static const UniChar k_empty_u16 = 0;
static bool is_para_break(uint16_t u) { return u == 10 || u == 13 || u == 0x2028 || u == 0x2029; }

// ---- ICU dynamic lookup (reuses already-linked libicucore) ----

typedef void *(*fn_ubidi_open_t)(void);
typedef void  (*fn_ubidi_setPara_t)(void *, const uint16_t *, int32_t, uint8_t, uint8_t *, int32_t *);
typedef int32_t (*fn_ubidi_countRuns_t)(void *, int32_t *);
typedef int32_t (*fn_ubidi_getVisualRun_t)(void *, int32_t, int32_t *, int32_t *);
typedef void  (*fn_ubidi_close_t)(void *);
typedef int32_t (*fn_uchar_dir_t)(int32_t);
typedef int32_t (*fn_uchar_mirror_t)(int32_t);

static struct {
    int inited;
    fn_ubidi_open_t open; fn_ubidi_setPara_t setPara; fn_ubidi_countRuns_t countRuns;
    fn_ubidi_getVisualRun_t getVisualRun; fn_ubidi_close_t close;
    fn_uchar_dir_t dir; fn_uchar_mirror_t mirror;
} g_icu;
static pthread_mutex_t g_icu_mu = PTHREAD_MUTEX_INITIALIZER;

static void icu_ensure(void) {
    if (__builtin_expect(g_icu.inited, 1)) return;
    pthread_mutex_lock(&g_icu_mu);
    if (!g_icu.inited) {
        void *dl = dlopen("/usr/lib/libicucore.A.dylib", RTLD_LAZY | RTLD_LOCAL);
        if (!dl) dl = RTLD_DEFAULT;
        g_icu.open = (fn_ubidi_open_t)(uintptr_t)dlsym(dl, "ubidi_open");
        g_icu.setPara = (fn_ubidi_setPara_t)(uintptr_t)dlsym(dl, "ubidi_setPara");
        g_icu.countRuns = (fn_ubidi_countRuns_t)(uintptr_t)dlsym(dl, "ubidi_countRuns");
        g_icu.getVisualRun = (fn_ubidi_getVisualRun_t)(uintptr_t)dlsym(dl, "ubidi_getVisualRun");
        g_icu.close = (fn_ubidi_close_t)(uintptr_t)dlsym(dl, "ubidi_close");
        g_icu.dir = (fn_uchar_dir_t)(uintptr_t)dlsym(dl, "u_charDirection");
        g_icu.mirror = (fn_uchar_mirror_t)(uintptr_t)dlsym(dl, "u_charMirror");
        g_icu.inited = 1;
    }
    pthread_mutex_unlock(&g_icu_mu);
}

typedef struct { float x0, x1; } Iv;
static int iv_cmp(const void *a, const void *b) {
    float x = ((const Iv *)a)->x0, y = ((const Iv *)b)->x0;
    return (x < y) ? -1 : (x > y ? 1 : 0);
}

// ---- Subop implementations: Paths, ICM, ICU, Placement (20..32) ----

static int32_t op_path_icm_icu(
    uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2, uint64_t a3,
    uint64_t a4, uint64_t a5, uint64_t a6,
    const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf, uint32_t out_cap,
    uint64_t *rep
) {
    if (subop == 20) { // PATH_STROKE_EXPAND
        CtRd r = {in_buf, in_len, 0};
        bool hd = false; CGFloat *ds = NULL; size_t nd = 0;
        CGMutablePathRef mp = parse_contours_cgpath(&r, &hd, &ds, &nd);
        if (!mp) return ASPF_CT_INVALID_ARG;
        double w = bits_f64(a0), miter = bits_f64(a3);
        if (!isfinite(w) || w <= 0.0 || !isfinite(miter) || miter < 1.0) { free(ds); CGPathRelease(mp); return ASPF_CT_INVALID_ARG; }
        CGPathRef src = mp;
        if (hd && nd > 0) {
            CGPathRef dp = CGPathCreateCopyByDashingPath(src, NULL, 0.0, ds, nd);
            free(ds); ds = NULL;
            if (dp) { CGPathRelease(mp); src = dp; }
        }
        free(ds);
        CGPathRef sp = CGPathCreateCopyByStrokingPath(src, NULL, (CGFloat)w, (CGLineCap)(int32_t)a1, (CGLineJoin)(int32_t)a2, (CGFloat)miter);
        CGPathRelease(src);
        if (!sp) return ASPF_CT_NOT_FOUND;
        CtBuf b = {0}; cb_u32(&b, 0);
        PathSegCol col = {&b, 0, false};
        CGPathApply(sp, &col, path_seg_cb);
        CGPathRelease(sp);
        if (col.failed || b.err) { cb_free(&b); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &col.count, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 21) { // PATH_NORMALIZE
        CtRd r = {in_buf, in_len, 0}; uint32_t ns = 0;
        if (!cr_u32(&r, &ns) || ns > CT_MAX_PTS) return ASPF_CT_INVALID_ARG;
        CGMutablePathRef mp = CGPathCreateMutable();
        if (!mp) return ASPF_CT_UNAVAILABLE;
        for (uint32_t i = 0; i < ns; i++) {
            const uint8_t *sp;
            if (!cr_take(&r, 24, &sp)) { CGPathRelease(mp); return ASPF_CT_INVALID_ARG; }
            int32_t k = rd_i32(sp); double x = bits_f64(rd_u64(sp + 8)), y = bits_f64(rd_u64(sp + 16));
            if ((k == 0 || k == 1) && (!isfinite(x) || !isfinite(y))) { CGPathRelease(mp); return ASPF_CT_INVALID_ARG; }
            if (k == 0) CGPathMoveToPoint(mp, NULL, x, y);
            else if (k == 1) CGPathAddLineToPoint(mp, NULL, x, y);
            else if (k == 4) CGPathCloseSubpath(mp);
        }
        CGPathRef np = CGPathCreateCopyByNormalizing(mp, a0 != 0);
        CGPathRelease(mp);
        if (!np) { rep[5] = GP_GENERIC_ERROR; return ASPF_CT_NOT_FOUND; }
        CtBuf b = {0}; cb_u32(&b, 0);
        NormSegCol col = {&b, 0, false};
        CGPathApply(np, &col, norm_seg_cb);
        CGPathRelease(np);
        if (col.failed || b.err) { cb_free(&b); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &col.count, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 22) { // PATH_TO_BAND_RECTS
        CtRd r = {in_buf, in_len, 0};
        bool hd = false; CGFloat *ds = NULL; size_t nd = 0;
        CGMutablePathRef mp = parse_contours_cgpath(&r, &hd, &ds, &nd);
        if (!mp) return ASPF_CT_INVALID_ARG;
        bool winding = (a0 & 1u) != 0, stroke = (a0 & 2u) != 0;
        CGPathRef target = mp;
        if (stroke) {
            double w = bits_f64(a1), miter = bits_f64(a3);
            if (!isfinite(w) || w <= 0.0) w = 1.0;
            if (!isfinite(miter) || miter < 1.0) miter = 10.0;
            if (hd && nd > 0) {
                CGPathRef dp = CGPathCreateCopyByDashingPath(target, NULL, 0.0, ds, nd);
                if (dp) { CGPathRelease(target); target = dp; }
            }
            CGPathRef sp = CGPathCreateCopyByStrokingPath(target, NULL, (CGFloat)w, (CGLineCap)(int32_t)(a2 & 0xFFFFFFFFu), (CGLineJoin)(int32_t)(a2 >> 32), (CGFloat)miter);
            CGPathRelease(target); target = sp;
        }
        free(ds);
        if (!target) { CtBuf b = {0}; cb_u32(&b, 0); int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len); cb_free(&b); return rc; }
        CGRect bb = CGPathGetBoundingBox(target);
        if (CGRectIsEmpty(bb) || CGRectIsNull(bb) || !isfinite(bb.origin.x) || !isfinite(bb.size.width)) {
            CGPathRelease(target);
            uint32_t z = 0; return ct_emit(out_buf, out_cap, rep, &z, 4);
        }
        int32_t x0 = clamp_i32_d(floor(bb.origin.x) - 1.0), y0 = clamp_i32_d(floor(bb.origin.y) - 1.0);
        int32_t x1 = clamp_i32_d(ceil(bb.origin.x + bb.size.width) + 1.0), y1 = clamp_i32_d(ceil(bb.origin.y + bb.size.height) + 1.0);
        if (a6 != 0) {
            int32_t cl = (int32_t)(a4 & 0xFFFFFFFFu), ct_y = (int32_t)(a4 >> 32);
            int32_t cr = (int32_t)(a5 & 0xFFFFFFFFu), cb_y = (int32_t)(a5 >> 32);
            if (x0 < cl) x0 = cl; if (y0 < ct_y) y0 = ct_y;
            if (x1 > cr) x1 = cr; if (y1 > cb_y) y1 = cb_y;
        }
        if (x1 <= x0 || y1 <= y0) { CGPathRelease(target); uint32_t z = 0; return ct_emit(out_buf, out_cap, rep, &z, 4); }
        int64_t bw = (int64_t)x1 - x0, bh = (int64_t)y1 - y0;
        if (bw > 16384 || bh > 16384 || bw * bh > CT_MAX_IO) { CGPathRelease(target); return ASPF_CT_INVALID_ARG; }
        uint8_t *mask = (uint8_t *)calloc((size_t)(bw * bh), 1);
        CGColorSpaceRef cs = mask ? CGColorSpaceCreateDeviceGray() : NULL;
        CGContextRef ctx = cs ? CGBitmapContextCreate(mask, (size_t)bw, (size_t)bh, 8, (size_t)bw, cs, kCGImageAlphaNone) : NULL;
        if (cs) CGColorSpaceRelease(cs);
        if (!ctx) { free(mask); CGPathRelease(target); return ASPF_CT_UNAVAILABLE; }
        CGContextSetShouldAntialias(ctx, false);
        CGContextSetGrayFillColor(ctx, 1.0, 1.0);
        CGContextConcatCTM(ctx, CGAffineTransformMake(1, 0, 0, -1, -(CGFloat)x0, (CGFloat)(bh + y0)));
        CGContextAddPath(ctx, target);
        if (winding || stroke) CGContextFillPath(ctx); else CGContextEOFillPath(ctx);
        CGContextRelease(ctx); CGPathRelease(target);
        CtBuf b = {0}; cb_u32(&b, 0); uint32_t rcnt = 0;
        for (int64_t y = 0; y < bh && !b.err; y++) {
            const uint8_t *row = mask + y * bw;
            int64_t x = 0;
            while (x < bw) {
                while (x < bw && row[x] < 128) x++;
                if (x >= bw) break;
                int64_t s = x;
                while (x < bw && row[x] >= 128) x++;
                cb_i32(&b, (int32_t)(x0 + s)); cb_i32(&b, (int32_t)(y0 + y));
                cb_i32(&b, (int32_t)(x0 + x)); cb_i32(&b, (int32_t)(y0 + y + 1));
                rcnt++;
            }
        }
        free(mask);
        if (b.err) { cb_free(&b); return ASPF_CT_INVALID_ARG; }
        memcpy(b.data, &rcnt, 4);
        int32_t rc = ct_emit(out_buf, out_cap, rep, b.data, b.len);
        cb_free(&b); return rc;
    }
    if (subop == 25 || subop == 26) { // ICM_MAPPER_CREATE / BETWEEN
        CtIcmObj *o = (CtIcmObj *)calloc(1, sizeof(*o));
        if (!o) return ASPF_CT_UNAVAILABLE;
        bool ok = false;
        if (subop == 25 && in_len >= 68) {
            uint32_t cstype = rd_u32(in_buf + 12);
            if (cstype == 0x73524742u || cstype == 0x57696E20u) {
                ok = init_srgb_model(&o->src);
            } else if (cstype == 0u) {
                const double s = 1.0 / (double)(1u << 30);
                for (int i = 0; i < 3; i++) {
                    for (int r = 0; r < 3; r++) o->src.to_xyz[r][i] = (double)rd_i32(in_buf + 20 + (i * 3 + r) * 4) * s;
                    uint32_t g = rd_u32(in_buf + 56 + i * 4);
                    o->src.trc[i].kind = g ? 2 : 5;
                    o->src.trc[i].p[0] = (double)g / 65536.0;
                }
                ok = invert_3x3(o->src.to_xyz, o->src.from_xyz);
            }
            if (ok) ok = parse_icc_rgb(in_buf + 68, in_len - 68, &o->dst);
        } else if (subop == 26 && in_len >= 4) {
            uint32_t sl = rd_u32(in_buf);
            if (4 + (size_t)sl <= in_len) {
                ok = parse_icc_rgb(in_buf + 4, sl, &o->src) && parse_icc_rgb(in_buf + 4 + sl, in_len - 4 - sl, &o->dst);
            }
        }
        if (!ok) { obj_destroy(CTAG_ICM, o); return ASPF_CT_INVALID_ARG; }
        uint64_t h = slab_insert(CTAG_ICM, o);
        if (!h) { obj_destroy(CTAG_ICM, o); return ASPF_CT_UNAVAILABLE; }
        rep[0] = h; return ASPF_CT_OK;
    }
    if (subop == 27) { slab_remove(a0, CTAG_ICM); return ASPF_CT_OK; }
    if (subop == 28) { // ICM_MAPPER_IN_GAMUT
        CtIcmObj *o = (CtIcmObj *)slab_retain(a0, CTAG_ICM);
        if (!o) return ASPF_CT_NOT_FOUND;
        double rgb[3] = { (a1 & 0xFFu) / 255.0, ((a1 >> 8) & 0xFFu) / 255.0, ((a1 >> 16) & 0xFFu) / 255.0 };
        double lin[3], xyz[3] = {0, 0, 0}, dev[3] = {0, 0, 0};
        for (int i = 0; i < 3; i++) lin[i] = curve_eval(&o->src.trc[i], rgb[i]);
        for (int r = 0; r < 3; r++) for (int c = 0; c < 3; c++) xyz[r] += o->src.to_xyz[r][c] * lin[c];
        for (int r = 0; r < 3; r++) for (int c = 0; c < 3; c++) dev[r] += o->dst.from_xyz[r][c] * xyz[c];
        bool in_g = true;
        const double tol = 1.0 / 65536.0;
        for (int i = 0; i < 3; i++) {
            if (o->dst.trc[i].kind == 0 || dev[i] < curve_eval(&o->dst.trc[i], 0.0) - tol || dev[i] > curve_eval(&o->dst.trc[i], 1.0) + tol) {
                in_g = false; break;
            }
        }
        obj_unref(CTAG_ICM, o);
        rep[0] = in_g ? 1u : 0u; return ASPF_CT_OK;
    }
    if (subop == 29) { // ICM_COMPILE_CMYK_LUT33
        const size_t need = 33 * 33 * 33 * 4 * sizeof(float);
        rep[4] = need;
        if (out_cap < need) return ASPF_CT_BUFFER_TOO_SMALL;
        CFDataRef cd = CFDataCreate(NULL, in_buf, (CFIndex)in_len);
        CGColorSpaceRef sp = cd ? CGColorSpaceCreateWithICCData(cd) : NULL;
        if (cd) CFRelease(cd);
        if (!sp || CGColorSpaceGetModel(sp) != kCGColorSpaceModelCMYK) {
            if (sp) CGColorSpaceRelease(sp);
            rep[5] = GP_INVALID_PARAMETER; return ASPF_CT_INVALID_ARG;
        }
        float *dst = (float *)malloc(need);
        if (!dst) { CGColorSpaceRelease(sp); rep[5] = GP_OUT_OF_MEMORY; return ASPF_CT_UNAVAILABLE; }
        size_t pos = 0; bool ok = true;
        for (int r = 0; r < 33 && ok; r++) {
            for (int g = 0; g < 33 && ok; g++) {
                for (int bv = 0; bv < 33 && ok; bv++) {
                    CGColorRef rgb = CGColorCreateSRGB((CGFloat)r / 32.0, (CGFloat)g / 32.0, (CGFloat)bv / 32.0, 1.0);
                    CGColorRef ink = rgb ? CGColorCreateCopyByMatchingToColorSpace(sp, kCGRenderingIntentDefault, rgb, NULL) : NULL;
                    if (rgb) CGColorRelease(rgb);
                    const CGFloat *cs = (ink && CGColorGetNumberOfComponents(ink) == 5) ? CGColorGetComponents(ink) : NULL;
                    if (!cs) { if (ink) CGColorRelease(ink); ok = false; break; }
                    for (int k = 0; k < 4; k++) {
                        if (!isfinite(cs[k])) { ok = false; break; }
                        dst[pos++] = (1.0f - (float)clamp01(cs[k])) * 255.0f;
                    }
                    CGColorRelease(ink);
                }
            }
        }
        CGColorSpaceRelease(sp);
        if (!ok) { free(dst); rep[5] = GP_GENERIC_ERROR; return ASPF_CT_INVALID_ARG; }
        memcpy(out_buf, dst, need); free(dst);
        return ASPF_CT_OK;
    }
    if (subop == 30) { // ICU_BIDI_VISUAL_ORDER
        icu_ensure();
        if (!g_icu.open || !g_icu.setPara || !g_icu.countRuns || !g_icu.getVisualRun || !g_icu.close) return ASPF_CT_NOT_SUPPORTED;
        if (in_len & 1u) return ASPF_CT_INVALID_ARG;
        size_t n = in_len / 2;
        if (n > CT_MAX_UNITS) return ASPF_CT_INVALID_ARG;
        size_t need = n * 8; rep[4] = need;
        if (need > out_cap) return ASPF_CT_BUFFER_TOO_SMALL;
        if (n == 0) return ASPF_CT_OK;
        uint16_t *u = (uint16_t *)malloc(in_len);
        if (!u) return ASPF_CT_UNAVAILABLE;
        memcpy(u, in_buf, in_len);
        void *bidi = g_icu.open();
        int32_t err = 0;
        if (bidi) g_icu.setPara(bidi, u, (int32_t)n, a0 ? 1u : 0u, NULL, &err);
        int32_t nruns = (bidi && err <= 0) ? g_icu.countRuns(bidi, &err) : -1;
        size_t out_i = 0;
        if (nruns >= 0 && err <= 0) {
            for (int32_t ri = 0; ri < nruns; ri++) {
                int32_t start = 0, len = 0;
                int32_t dir = g_icu.getVisualRun(bidi, ri, &start, &len);
                uint32_t rtl = (dir == 1) ? 1u : 0u;
                for (int32_t k = 0; k < len && out_i < n; k++) {
                    uint32_t li = (uint32_t)(rtl ? (start + len - 1 - k) : (start + k));
                    memcpy(out_buf + out_i * 8, &li, 4);
                    memcpy(out_buf + out_i * 8 + 4, &rtl, 4);
                    out_i++;
                }
            }
        }
        if (bidi) g_icu.close(bidi);
        free(u);
        return (out_i == n && err <= 0) ? ASPF_CT_OK : ASPF_CT_INVALID_ARG;
    }
    if (subop == 31) { // ICU_CHAR_PROPS
        icu_ensure();
        if (!g_icu.dir || !g_icu.mirror) return ASPF_CT_NOT_SUPPORTED;
        int32_t ch = (int32_t)(a0 & 0xFFFFu);
        rep[0] = (uint64_t)(uint32_t)g_icu.dir(ch);
        int32_t m = g_icu.mirror(ch);
        rep[1] = (m >= 0 && m <= 0xFFFF) ? (uint64_t)m : (a0 & 0xFFFFu);
        return ASPF_CT_OK;
    }
    if (subop == 32) { // CT_PLACEMENT_LAYOUT
        CtRd r = {in_buf, in_len, 0}; CtGdiFontReq req; uint32_t nu = 0;
        if (!parse_gdi_font_req(&r, &req) || !cr_u32(&r, &nu) || nu > CT_MAX_UNITS) return ASPF_CT_INVALID_ARG;
        const uint8_t *ub; if (!cr_take(&r, (size_t)nu * 2, &ub)) return ASPF_CT_INVALID_ARG;
        if (a0 > 0) req.height = -(int32_t)a0;
        CTFontRef font = open_gdi_ctfont(&req);
        if (!font) return ASPF_CT_NOT_FOUND;
        UniChar *u = nu ? (UniChar *)malloc((size_t)nu * 2) : NULL;
        if (nu && !u) { CFRelease(font); return ASPF_CT_UNAVAILABLE; }
        if (nu) memcpy(u, ub, (size_t)nu * 2);
        CFStringRef str = CFStringCreateWithCharacters(NULL, u ? u : &k_empty_u16, (CFIndex)nu);
        int32_t lig_v = (a1 > 0) ? 1 : 0;
        CFNumberRef lig_n = CFNumberCreate(NULL, kCFNumberSInt32Type, &lig_v);
        double kv = 0.0; CFNumberRef kern_n = (a2 == 0) ? CFNumberCreate(NULL, kCFNumberFloat64Type, &kv) : NULL;
        const void *ks[3] = {kCTFontAttributeName, kCTLigatureAttributeName, kCTKernAttributeName};
        const void *vs[3] = {font, lig_n, kern_n};
        CFDictionaryRef at = (str && lig_n) ? CFDictionaryCreate(NULL, ks, vs, kern_n ? 3 : 2, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks) : NULL;
        CFAttributedStringRef as = at ? CFAttributedStringCreate(NULL, str, at) : NULL;
        CTLineRef ln = as ? CTLineCreateWithAttributedString(as) : NULL;
        if (as) CFRelease(as); if (at) CFRelease(at); if (lig_n) CFRelease(lig_n); if (kern_n) CFRelease(kern_n); if (str) CFRelease(str);
        if (!ln) { free(u); CFRelease(font); return ASPF_CT_NOT_FOUND; }
        CtBuf bg = {0}, bi = {0}, bk = {0}, bm = {0};
        uint32_t ng_tot = 0, ni_tot = 0;
        CFArrayRef runs = CTLineGetGlyphRuns(ln);
        for (CFIndex ri = 0; runs && ri < CFArrayGetCount(runs); ri++) {
            CTRunRef run = (CTRunRef)CFArrayGetValueAtIndex(runs, ri);
            CFIndex gn = CTRunGetGlyphCount(run);
            if (gn <= 0) continue;
            CGGlyph *gs = (CGGlyph *)malloc((size_t)gn * 2);
            CFIndex *si = (CFIndex *)malloc((size_t)gn * sizeof(CFIndex));
            CGSize *ra = (CGSize *)malloc((size_t)gn * sizeof(CGSize));
            CGSize *ua = (CGSize *)calloc((size_t)gn, sizeof(CGSize));
            if (gs && si && ra && ua) {
                CTRunGetGlyphs(run, CFRangeMake(0, gn), gs);
                CTRunGetStringIndices(run, CFRangeMake(0, gn), si);
                CTRunGetAdvances(run, CFRangeMake(0, gn), ra);
                CTFontGetAdvancesForGlyphs(font, kCTFontOrientationHorizontal, gs, ua, gn);
                for (CFIndex j = 0; j < gn; j++) {
                    cb_u16(&bg, gs[j]);
                    cb_i32(&bk, a2 ? clamp_i32_d(ra[j].width - ua[j].width) : 0);
                    uint32_t ci = (si[j] >= 0 && (uint32_t)si[j] < nu) ? u[si[j]] : 0;
                    cb_u8(&bm, is_combining_mark(ci) ? 1 : 0);
                    cb_u32(&bi, (uint32_t)(si[j] >= 0 ? si[j] : 0));
                    ng_tot++; ni_tot++;
                }
            }
            free(gs); free(si); free(ra); free(ua);
        }
        CFRelease(ln); free(u); CFRelease(font);
        CtBuf out = {0}; cb_u32(&out, ng_tot); cb_u32(&out, ni_tot);
        cb_put(&out, bg.data, bg.len); cb_put(&out, bi.data, bi.len);
        cb_put(&out, bk.data, bk.len); cb_put(&out, bm.data, bm.len);
        cb_free(&bg); cb_free(&bi); cb_free(&bk); cb_free(&bm);
        int32_t rc = out.err ? ASPF_CT_INVALID_ARG : ct_emit(out_buf, out_cap, rep, out.data, out.len);
        cb_free(&out); return rc;
    }
    return ASPF_CT_NOT_SUPPORTED;
}


#endif // ASPF_RUNNER_CORETEXT_BRIDGE_CORE_H
