// SPDX-License-Identifier: MIT OR Apache-2.0
// Internal `IcuCoreHost` (subops 10..=169) dispatcher fragment included
// solely from `icu_bridge.c` (keeps every native file <= 1,500 LOC).
#ifndef ASPF_ICU_BRIDGE_INTERNAL
#error "icu_bridge_core.h is private to icu_bridge.c"
#endif

// ---- `IcuCoreHost` subop dispatcher (10..169) ----

static int32_t dispatch_core(
    uint32_t subop, const uint64_t a[8], Rd *r, uint8_t *ob, uint32_t oc, uint64_t *rep
) {
    char sym[96];
    int32_t err = 0;
    switch (subop) {
    case 10: { // call_status
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        err = (int32_t)a[0]; FN(void(*)(int32_t*), fn)(&err);
        rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 11: { // call_i32_ret
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        rep[0] = (uint32_t)FN(int32_t(*)(void), fn)(); return ASPF_ICU_OK;
    }
    case 12: { // call_i32_1
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        int w = ret_width_core(sym); int32_t x = (int32_t)a[0]; int32_t v;
        if (w == 1) v = FN(int8_t(*)(int32_t), fn)(x) != 0 ? 1 : 0;
        else if (w == 2) v = (int32_t)FN(uint8_t(*)(int32_t), fn)(x);
        else if (w == 3) v = (int32_t)FN(int8_t(*)(int32_t), fn)(x);
        else v = FN(int32_t(*)(int32_t), fn)(x);
        rep[0] = (uint32_t)v; return ASPF_ICU_OK;
    }
    case 13: { // call_i32_2
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        int w = ret_width_core(sym); int32_t x = (int32_t)a[0], y = (int32_t)a[1];
        int32_t v = (w == 1) ? (FN(int8_t(*)(int32_t,int32_t), fn)(x, y) != 0 ? 1 : 0)
                             : FN(int32_t(*)(int32_t,int32_t), fn)(x, y);
        rep[0] = (uint32_t)v; return ASPF_ICU_OK;
    }
    case 14: { // call_i32_1_status
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        err = (int32_t)a[1];
        rep[0] = (uint32_t)FN(int32_t(*)(int32_t,int32_t*), fn)((int32_t)a[0], &err);
        rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 15: case 16: { // call_f64_0, call_f64_i32
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        double d = (subop == 15) ? FN(double(*)(void), fn)() : FN(double(*)(int32_t), fn)((int32_t)a[0]);
        rep[0] = f64_bits(d); return ASPF_ICU_OK;
    }
    case 17: case 18: case 19: case 20: { // call_ver_*
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint8_t v[4] = {0,0,0,0};
        if (subop == 17) FN(void(*)(uint8_t*), fn)(v);
        else if (subop == 18) FN(void(*)(int32_t,uint8_t*), fn)((int32_t)a[0], v);
        else if (subop == 19) { err = (int32_t)a[0]; FN(void(*)(uint8_t*,int32_t*), fn)(v, &err); rep[5] = (uint32_t)err; }
        else { void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG; FN(void(*)(void*,uint8_t*), fn)(h, v); }
        rep[0] = (uint64_t)v[0] | ((uint64_t)v[1]<<8) | ((uint64_t)v[2]<<16) | ((uint64_t)v[3]<<24);
        return ASPF_ICU_OK;
    }
    case 21: case 22: case 23: case 24: case 25: { // call_str_*
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        const char *s = NULL;
        if (subop == 21) s = FN(const char*(*)(void), fn)();
        else if (subop == 22) { err = (int32_t)a[0]; s = FN(const char*(*)(int32_t*), fn)(&err); rep[5] = (uint32_t)err; }
        else if (subop == 23) s = FN(const char*(*)(int32_t), fn)((int32_t)a[0]);
        else if (subop == 24) s = FN(const char*(*)(int32_t,int32_t), fn)((int32_t)a[0], (int32_t)a[1]);
        else s = FN(const char*(*)(int32_t,int32_t,int32_t), fn)((int32_t)a[0], (int32_t)a[1], (int32_t)a[2]);
        rep[0] = s ? 1 : 0;
        return reply_bytes(s, s ? strlen(s) : 0, ob, oc, rep);
    }
    case 26: { // call_str_list_0
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        const char *const *lst = FN(const char*const*(*)(void), fn)();
        Wr w = {0}; uint32_t cnt = 0;
        if (lst) { while (lst[cnt]) cnt++; }
        wr_u32(&w, cnt);
        for (uint32_t i = 0; i < cnt; i++) wr_lp8(&w, lst[i], (uint32_t)strlen(lst[i]));
        return reply_wr(&w, ob, oc, rep);
    }
    case 27: case 28: case 29: case 30: { // call_*cstr_to_i32*
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s = NULL; bool opt = (subop == 27 || subop == 30);
        if (!rd_cstr_alloc(r, &s, NULL, opt, NULL)) return ASPF_ICU_INVALID_ARG;
        int w = ret_width_core(sym); int32_t v = 0;
        if (subop == 27) v = (w == 1) ? (FN(int8_t(*)(const char*), fn)(s) != 0 ? 1 : 0) : FN(int32_t(*)(const char*), fn)(s);
        else if (subop == 28) v = FN(int32_t(*)(int32_t,const char*), fn)((int32_t)a[0], s);
        else if (subop == 29) { err = (int32_t)a[1]; v = FN(int32_t(*)(int32_t,const char*,int32_t*), fn)((int32_t)a[0], s, &err); rep[5] = (uint32_t)err; }
        else { err = (int32_t)a[0]; v = FN(int32_t(*)(const char*,int32_t*), fn)(s, &err); rep[5] = (uint32_t)err; }
        free(s); rep[0] = (uint32_t)v; return ASPF_ICU_OK;
    }
    case 31: case 32: { // call_cstr_to_cstr, call_cstr2_to_cstr
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s1 = NULL, *s2 = NULL;
        if (!rd_cstr_alloc(r, &s1, NULL, subop == 31, NULL)) return ASPF_ICU_INVALID_ARG;
        if (subop == 32 && !rd_cstr_alloc(r, &s2, NULL, false, NULL)) { free(s1); return ASPF_ICU_INVALID_ARG; }
        const char *res = (subop == 31) ? FN(const char*(*)(const char*), fn)(s1)
                                        : FN(const char*(*)(const char*,const char*), fn)(s1, s2);
        bool same = res && ((subop == 31 && res == s1) || (subop == 32 && res == s2));
        rep[0] = res ? 1 : 0; rep[1] = same ? 1 : 0;
        int32_t rc = reply_bytes(res, res ? strlen(res) : 0, ob, oc, rep);
        free(s1); free(s2); return rc;
    }
    case 33: { // call_cstr2_to_i32
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s1 = NULL, *s2 = NULL;
        if (!rd_cstr_alloc(r, &s1, NULL, false, NULL) || !rd_cstr_alloc(r, &s2, NULL, false, NULL)) { free(s1); free(s2); return ASPF_ICU_INVALID_ARG; }
        rep[0] = (uint32_t)FN(int32_t(*)(const char*,const char*), fn)(s1, s2);
        free(s1); free(s2); return ASPF_ICU_OK;
    }
    case 34: case 35: case 36: case 37: case 38: case 39: case 40: { // call_*_fmt_u8 & lang_tag & keyword
        if (subop <= 36) { if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG; }
        else if (subop == 37) strcpy(sym, "uloc_toLanguageTag");
        else if (subop == 38) strcpy(sym, "uloc_forLanguageTag");
        else if (subop == 39) strcpy(sym, "uloc_getKeywordValue");
        else strcpy(sym, "uloc_setKeywordValue");
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s1 = NULL, *s2 = NULL, *s3 = NULL; uint32_t n3 = 0;
        int32_t cap = 0, len = 0, parsed = -1;
        if (subop == 34 || subop == 37 || subop == 38) {
            if (!rd_cstr_alloc(r, &s1, NULL, subop == 34, NULL)) return ASPF_ICU_INVALID_ARG;
            cap = (int32_t)a[0]; err = (int32_t)a[subop == 37 ? 2 : 1];
        } else if (subop == 35) { cap = (int32_t)a[1]; err = (int32_t)a[2]; }
        else if (subop == 36) { cap = (int32_t)a[2]; err = (int32_t)a[3]; }
        else if (subop == 39) {
            if (!rd_cstr_alloc(r, &s1, NULL, false, NULL) || !rd_cstr_alloc(r, &s2, NULL, false, NULL)) { free(s1); free(s2); return ASPF_ICU_INVALID_ARG; }
            cap = (int32_t)a[0]; err = (int32_t)a[1];
        } else {
            if (!rd_cstr_alloc(r, &s1, NULL, false, NULL) || !rd_cstr_alloc(r, &s2, NULL, true, NULL)
                || !rd_cstr_alloc(r, &s3, &n3, false, NULL)) { free(s1); free(s2); free(s3); return ASPF_ICU_INVALID_ARG; }
            cap = (int32_t)a[0]; err = (int32_t)a[1];
        }
        uint32_t c = clamp_cap(cap);
        char *buf = c ? (char*)calloc(c, 1) : NULL;
        if (subop == 40 && buf && s3) { uint32_t cp = n3 < c ? n3 : c; memcpy(buf, s3, cp); }
        if (subop == 34) len = FN(int32_t(*)(const char*,char*,int32_t,int32_t*), fn)(s1, buf, (int32_t)c, &err);
        else if (subop == 35) len = FN(int32_t(*)(uint32_t,char*,int32_t,int32_t*), fn)((uint32_t)a[0], buf, (int32_t)c, &err);
        else if (subop == 36) len = FN(int32_t(*)(int32_t,int32_t,char*,int32_t,int32_t*), fn)((int32_t)a[0], (int32_t)a[1], buf, (int32_t)c, &err);
        else if (subop == 37) len = FN(int32_t(*)(const char*,char*,int32_t,int8_t,int32_t*), fn)(s1, buf, (int32_t)c, (int8_t)a[1], &err);
        else if (subop == 38) len = FN(int32_t(*)(const char*,char*,int32_t,int32_t*,int32_t*), fn)(s1, buf, (int32_t)c, &parsed, &err);
        else if (subop == 39) len = FN(int32_t(*)(const char*,const char*,char*,int32_t,int32_t*), fn)(s1, s2, buf, (int32_t)c, &err);
        else len = FN(int32_t(*)(const char*,const char*,char*,int32_t,int32_t*), fn)(s1, s2, buf, (int32_t)c, &err);
        rep[0] = (uint32_t)len; rep[1] = (uint32_t)parsed; rep[5] = (uint32_t)err;
        size_t rn = u16_ret_units(c, len, err);
        int32_t rc = reply_bytes(buf, rn, ob, oc, rep);
        free(buf); free(s1); free(s2); free(s3); return rc;
    }
    case 41: { // call_paper_size
        void *fn = icu_sym("ulocdata_getPaperSize"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *loc = NULL; if (!rd_cstr_alloc(r, &loc, NULL, true, NULL)) return ASPF_ICU_INVALID_ARG;
        int32_t h = 0, w = 0; err = (int32_t)a[0];
        FN(void(*)(const char*,int32_t*,int32_t*,int32_t*), fn)(loc, &h, &w, &err);
        free(loc); rep[0] = (uint32_t)h; rep[1] = (uint32_t)w; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 42: { // call_i32_fmt_u16
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[1], NULL, 0, &c);
        err = (int32_t)a[2];
        int32_t len = FN(int32_t(*)(int32_t,uint16_t*,int32_t,int32_t*), fn)((int32_t)a[0], buf, (int32_t)c, &err);
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        free(buf); return rc;
    }
    case 43: case 44: { // call_{i32,cstr}_fmt_i32s
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s = NULL;
        if (subop == 44 && !rd_cstr_alloc(r, &s, NULL, false, NULL)) return ASPF_ICU_INVALID_ARG;
        uint32_t c = clamp_cap((int32_t)a[subop == 43 ? 1 : 0]);
        err = (int32_t)a[subop == 43 ? 2 : 1];
        int32_t *buf = c ? (int32_t*)calloc(c, 4) : NULL;
        int32_t len = (subop == 43) ? FN(int32_t(*)(int32_t,int32_t*,int32_t,int32_t*), fn)((int32_t)a[0], buf, (int32_t)c, &err)
                                    : FN(int32_t(*)(const char*,int32_t*,int32_t,int32_t*), fn)(s, buf, (int32_t)c, &err);
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        size_t rn = (len > 0 && (err <= 0 || err == U_BUF_OVERFLOW_ERR)) ? ((uint32_t)len < c ? (uint32_t)len : c) : 0;
        int32_t rc = reply_bytes(buf, rn * 4, ob, oc, rep);
        free(buf); free(s); return rc;
    }
    case 45: case 46: { // call_cstr{2,3}_fmt_u16
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *s1 = NULL, *s2 = NULL, *s3 = NULL; uint16_t *init = NULL; uint32_t in_n = 0;
        if (!rd_cstr_alloc(r, &s1, NULL, true, NULL) || !rd_cstr_alloc(r, &s2, NULL, subop == 45, NULL)
            || (subop == 46 && !rd_cstr_alloc(r, &s3, NULL, true, NULL))
            || !rd_u16_alloc(r, &init, &in_n, false, NULL, false)) {
            free(s1); free(s2); free(s3); free(init); return ASPF_ICU_INVALID_ARG;
        }
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[0], init, in_n, &c);
        err = (int32_t)a[1];
        int32_t len = (subop == 45)
            ? FN(int32_t(*)(const char*,const char*,uint16_t*,int32_t,int32_t*), fn)(s1, s2, buf, (int32_t)c, &err)
            : FN(int32_t(*)(const char*,const char*,const char*,uint16_t*,int32_t,int32_t*), fn)(s1, s2, s3, buf, (int32_t)c, &err);
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        free(buf); free(s1); free(s2); free(s3); free(init); return rc;
    }
    case 47: { // call_u16_to_i32
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *u = NULL; uint32_t un = 0;
        if (!rd_u16_alloc(r, &u, &un, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
        int32_t v = (ret_width_core(sym) == 1)
            ? (FN(int8_t(*)(const uint16_t*,int32_t,int32_t), fn)(u, (int32_t)un, (int32_t)a[0]) != 0 ? 1 : 0)
            : FN(int32_t(*)(const uint16_t*,int32_t,int32_t), fn)(u, (int32_t)un, (int32_t)a[0]);
        free(u); rep[0] = (uint32_t)v; return ASPF_ICU_OK;
    }
    case 48: { // call_u16_2_u32_status
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *u1 = NULL, *u2 = NULL; uint32_t n1 = 0, n2 = 0;
        if (!rd_u16_alloc(r, &u1, &n1, false, NULL, true) || !rd_u16_alloc(r, &u2, &n2, false, NULL, true)) {
            free(u1); free(u2); return ASPF_ICU_INVALID_ARG;
        }
        err = (int32_t)a[1];
        rep[0] = (uint32_t)FN(int32_t(*)(const uint16_t*,int32_t,const uint16_t*,int32_t,uint32_t,int32_t*), fn)(
            u1, (int32_t)n1, u2, (int32_t)n2, (uint32_t)a[0], &err);
        rep[5] = (uint32_t)err; free(u1); free(u2); return ASPF_ICU_OK;
    }
    case 49: case 50: case 51: case 52: { // fold/shapeArabic, case_map, str_to_title, get_default_tz
        if (subop == 49 || subop == 50) { if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG; }
        else if (subop == 51) strcpy(sym, "u_strToTitle");
        else strcpy(sym, "ucal_getDefaultTimeZone");
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *src = NULL, *init = NULL; uint32_t sn = 0, in_n = 0; char *loc = NULL;
        if (subop != 52 && !rd_u16_alloc(r, &src, &sn, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
        if ((subop == 50 || subop == 51) && !rd_cstr_alloc(r, &loc, NULL, true, NULL)) { free(src); return ASPF_ICU_INVALID_ARG; }
        if (!rd_u16_alloc(r, &init, &in_n, false, NULL, false)) { free(src); free(loc); return ASPF_ICU_INVALID_ARG; }
        uint32_t c = 0;
        int cap_i = (subop == 49 || subop == 51) ? 1 : 0;
        uint16_t *buf = alloc_init_u16((int32_t)a[cap_i], init, in_n, &c);
        err = (int32_t)a[cap_i + 1];
        int32_t len = 0;
        if (subop == 49) {
            if (strcmp(sym, "u_shapeArabic") == 0)
                len = FN(int32_t(*)(const uint16_t*,int32_t,uint16_t*,int32_t,uint32_t,int32_t*), fn)(src, (int32_t)sn, buf, (int32_t)c, (uint32_t)a[0], &err);
            else
                len = FN(int32_t(*)(uint16_t*,int32_t,const uint16_t*,int32_t,uint32_t,int32_t*), fn)(buf, (int32_t)c, src, (int32_t)sn, (uint32_t)a[0], &err);
        } else if (subop == 50) {
            len = FN(int32_t(*)(uint16_t*,int32_t,const uint16_t*,int32_t,const char*,int32_t*), fn)(buf, (int32_t)c, src, (int32_t)sn, loc, &err);
        } else if (subop == 51) {
            void *it = a[0] ? slab_get(a[0], NULL, NULL) : NULL;
            len = FN(int32_t(*)(uint16_t*,int32_t,const uint16_t*,int32_t,void*,const char*,int32_t*), fn)(buf, (int32_t)c, src, (int32_t)sn, it, loc, &err);
        } else {
            len = FN(int32_t(*)(uint16_t*,int32_t,int32_t*), fn)(buf, (int32_t)c, &err);
        }
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        free(buf); free(src); free(loc); free(init); return rc;
    }
    case 60: case 61: case 62: case 63: case 64: case 65:
    case 66: case 67: case 68: case 69: case 70: case 71: case 72: { // open_*
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint8_t owned = 1; uint16_t tag = core_open_tag(sym, &owned);
        void *raw = NULL, *aux1 = NULL;
        if (subop == 60) {
            err = (int32_t)a[0];
            if (strcmp(sym, "ures_openAvailableLocales") == 0) raw = FN(void*(*)(const char*,int32_t*), fn)(NULL, &err);
            else raw = FN(void*(*)(int32_t*), fn)(&err);
        } else if (subop == 61) {
            err = (int32_t)a[1]; raw = FN(void*(*)(int32_t,int32_t*), fn)((int32_t)a[0], &err);
        } else if (subop == 62) {
            err = (int32_t)a[2]; raw = FN(void*(*)(uint32_t,uint32_t,int32_t*), fn)((uint32_t)a[0], (uint32_t)a[1], &err);
        } else if (subop == 63) {
            char *s = NULL; if (!rd_cstr_alloc(r, &s, NULL, true, NULL)) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[0];
            if (strcmp(sym, "ures_open") == 0 || strcmp(sym, "ures_openDirect") == 0 || strcmp(sym, "ures_openU") == 0)
                raw = FN(void*(*)(const void*,const char*,int32_t*), fn)(NULL, s, &err);
            else raw = FN(void*(*)(const char*,int32_t*), fn)(s, &err);
            free(s);
        } else if (subop == 64) {
            char *s = NULL; if (!rd_cstr_alloc(r, &s, NULL, true, NULL)) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[1];
            if (strcmp(sym, "unorm2_getInstance") == 0)
                raw = FN(void*(*)(const char*,const char*,int32_t,int32_t*), fn)(NULL, s, (int32_t)a[0], &err);
            else raw = FN(void*(*)(const char*,int32_t,int32_t*), fn)(s, (int32_t)a[0], &err);
            free(s);
        } else if (subop == 65) {
            char *s = NULL; int32_t *it = NULL; uint32_t ni = 0;
            if (!rd_cstr_alloc(r, &s, NULL, true, NULL) || !rd_i32_alloc(r, &it, &ni)) { free(s); free(it); return ASPF_ICU_INVALID_ARG; }
            err = (int32_t)a[0];
            raw = FN(void*(*)(const char*,int32_t*,int32_t,int32_t*), fn)(s, it, (int32_t)ni, &err);
            free(s); free(it);
        } else {
            void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
            if (subop == 66) {
                err = (int32_t)a[1];
                if (strcmp(sym, "ucol_safeClone") == 0) raw = FN(void*(*)(void*,void*,int32_t*,int32_t*), fn)(h, NULL, NULL, &err);
                else if (strcmp(sym, "ures_getNextResource") == 0) raw = FN(void*(*)(void*,void*,int32_t*), fn)(h, NULL, &err);
                else raw = FN(void*(*)(void*,int32_t*), fn)(h, &err);
            } else if (subop == 67) {
                err = (int32_t)a[2];
                if (strcmp(sym, "ures_getByIndex") == 0) raw = FN(void*(*)(void*,int32_t,void*,int32_t*), fn)(h, (int32_t)a[1], NULL, &err);
                else raw = FN(void*(*)(void*,int32_t,int32_t*), fn)(h, (int32_t)a[1], &err);
            } else if (subop == 68) {
                err = (int32_t)a[3]; raw = FN(void*(*)(void*,int32_t,int32_t,int32_t*), fn)(h, (int32_t)a[1], (int32_t)a[2], &err);
            } else if (subop == 69) {
                char *s = NULL; if (!rd_cstr_alloc(r, &s, NULL, false, NULL)) return ASPF_ICU_INVALID_ARG;
                err = (int32_t)a[1];
                raw = FN(void*(*)(void*,const char*,void*,int32_t*), fn)(h, s, NULL, &err);
                free(s);
            } else if (subop == 70) {
                uint16_t *u = NULL; uint32_t un = 0;
                if (!rd_u16_alloc(r, &u, &un, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
                err = (int32_t)a[1];
                raw = FN(void*(*)(void*,const uint16_t*,int32_t,int32_t*), fn)(h, u, (int32_t)un, &err);
                if (raw && err <= 0) aux1 = u; else free(u);
            } else if (subop == 71) {
                raw = FN(void*(*)(void*), fn)(h);
            } else {
                raw = FN(void*(*)(void*,int32_t), fn)(h, (int32_t)a[1]);
            }
        }
        uint64_t sh = 0;
        if (raw && err <= 0) sh = owned ? slab_alloc(tag, raw, 1, aux1, NULL, NULL) : slab_intern_borrowed(tag, raw);
        else { if (raw && owned) { const char *cs = tag_close_sym(tag); void *cf = cs ? icu_sym(cs) : NULL; if (cf) FN(void(*)(void*), cf)(raw); } free(aux1); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 73: { // open_enum_chars
        void *fn = icu_sym("uenum_openCharStringsEnumeration"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint32_t cnt = 0; if (!rd_u32(r, &cnt) || cnt > 65536) return ASPF_ICU_INVALID_ARG;
        size_t save = r->off, str_bytes = 0;
        for (uint32_t i = 0; i < cnt; i++) { uint32_t n; const uint8_t *p; if (!rd_bytes(r, &p, &n)) return ASPF_ICU_INVALID_ARG; str_bytes += (size_t)n + 1; }
        r->off = save;
        size_t ptr_bytes = (size_t)cnt * sizeof(char*);
        char *blk = (char*)malloc(ptr_bytes + str_bytes + 1); if (!blk) return ASPF_ICU_UNAVAILABLE;
        char **ptrs = (char**)blk, *cur = blk + ptr_bytes;
        for (uint32_t i = 0; i < cnt; i++) {
            uint32_t n; const uint8_t *p; rd_bytes(r, &p, &n);
            ptrs[i] = cur; if (n) memcpy(cur, p, n); cur[n] = '\0'; cur += n + 1;
        }
        err = (int32_t)a[0];
        void *raw = FN(void*(*)(const char*const*,int32_t,int32_t*), fn)((const char*const*)ptrs, (int32_t)cnt, &err);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_ENUM, raw, 1, blk, NULL, NULL) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("uenum_close"); if (cf) FN(void(*)(void*), cf)(raw); } free(blk); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 74: { // open_enum_uchars
        void *fn = icu_sym("uenum_openUCharStringsEnumeration"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint32_t cnt = 0; if (!rd_u32(r, &cnt) || cnt > 65536) return ASPF_ICU_INVALID_ARG;
        size_t save = r->off, u_units = 0;
        for (uint32_t i = 0; i < cnt; i++) { uint32_t n; if (!rd_u32(r, &n) || (size_t)n > (r->len - r->off)/2) return ASPF_ICU_INVALID_ARG; r->off += (size_t)n * 2; u_units += (size_t)n + 1; }
        r->off = save;
        size_t ptr_bytes = (size_t)cnt * sizeof(uint16_t*);
        uint8_t *blk = (uint8_t*)malloc(ptr_bytes + u_units * 2 + 2); if (!blk) return ASPF_ICU_UNAVAILABLE;
        uint16_t **ptrs = (uint16_t**)blk, *cur = (uint16_t*)(blk + ptr_bytes);
        for (uint32_t i = 0; i < cnt; i++) {
            uint32_t n; rd_u32(r, &n);
            ptrs[i] = cur; if (n) { memcpy(cur, r->p + r->off, (size_t)n * 2); r->off += (size_t)n * 2; }
            cur[n] = 0; cur += n + 1;
        }
        err = (int32_t)a[0];
        void *raw = FN(void*(*)(const uint16_t*const*,int32_t,int32_t*), fn)((const uint16_t*const*)ptrs, (int32_t)cnt, &err);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_ENUM, raw, 1, blk, NULL, NULL) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("uenum_close"); if (cf) FN(void(*)(void*), cf)(raw); } free(blk); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 75: { // open_filtered_norm
        void *fn = icu_sym("unorm2_openFiltered"), *fz = icu_sym("uset_freeze"), *uc = icu_sym("uset_close");
        if (!fn || !fz || !uc) return ASPF_ICU_NOT_SUPPORTED;
        void *base = a[0] ? slab_get(a[0], NULL, NULL) : NULL;
        int32_t berr = 0; void *set = uset_build(r, &berr);
        if (!set) return berr == U_UNSUP_ERR ? ASPF_ICU_NOT_SUPPORTED : ASPF_ICU_INVALID_ARG;
        FN(void(*)(void*), fz)(set);
        err = (int32_t)a[1];
        void *raw = FN(void*(*)(const void*,void*,int32_t*), fn)(base, set, &err);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_NORM, raw, 1, NULL, NULL, set) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("unorm2_close"); if (cf) FN(void(*)(void*), cf)(raw); } FN(void(*)(void*), uc)(set); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 76: { // open_ubrk
        void *fn = icu_sym("ubrk_open"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *loc = NULL; uint16_t *txt = NULL; uint32_t tn = 0; bool ht = false;
        if (!rd_cstr_alloc(r, &loc, NULL, true, NULL) || !rd_u16_alloc(r, &txt, &tn, true, &ht, true)) { free(loc); free(txt); return ASPF_ICU_INVALID_ARG; }
        err = (int32_t)a[1];
        void *raw = FN(void*(*)(int32_t,const char*,const uint16_t*,int32_t,int32_t*), fn)(
            (int32_t)a[0], loc, ht ? txt : NULL, ht ? (int32_t)tn : 0, &err);
        free(loc);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_BRK, raw, 1, txt, NULL, NULL) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("ubrk_close"); if (cf) FN(void(*)(void*), cf)(raw); } free(txt); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 77: { // open_udat
        void *fn = icu_sym("udat_open"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        char *loc = NULL; uint16_t *tz = NULL, *pat = NULL; uint32_t tzn = 0, pn = 0; bool htz = false, hp = false;
        if (!rd_cstr_alloc(r, &loc, NULL, true, NULL) || !rd_u16_alloc(r, &tz, &tzn, true, &htz, true)
            || !rd_u16_alloc(r, &pat, &pn, true, &hp, true)) { free(loc); free(tz); free(pat); return ASPF_ICU_INVALID_ARG; }
        err = (int32_t)a[2];
        void *raw = FN(void*(*)(int32_t,int32_t,const char*,const uint16_t*,int32_t,const uint16_t*,int32_t,int32_t*), fn)(
            (int32_t)a[0], (int32_t)a[1], loc, htz ? tz : NULL, htz ? (int32_t)tzn : 0, hp ? pat : NULL, hp ? (int32_t)pn : 0, &err);
        free(loc); free(tz); free(pat);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_DATE, raw, 1, NULL, NULL, NULL) : 0;
        if (!sh && raw) { void *cf = icu_sym("udat_close"); if (cf) FN(void(*)(void*), cf)(raw); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 78: case 81: { // open_unum, open_umsg
        void *fn = icu_sym(subop == 78 ? "unum_open" : "umsg_open"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *pat = NULL; uint32_t pn = 0; bool hp = true; char *loc = NULL;
        const uint8_t *pe_in = NULL; uint32_t pe_n = 0;
        if (!rd_u16_alloc(r, &pat, &pn, subop == 78, &hp, true) || !rd_cstr_alloc(r, &loc, NULL, true, NULL)
            || !rd_bytes(r, &pe_in, &pe_n)) { free(pat); free(loc); return ASPF_ICU_INVALID_ARG; }
        uint8_t pe[ICU_PARSE_ERR_BYTES]; bool has_pe = (pe_n == ICU_PARSE_ERR_BYTES);
        if (has_pe) memcpy(pe, pe_in, ICU_PARSE_ERR_BYTES); else memset(pe, 0, sizeof(pe));
        err = (int32_t)a[subop == 78 ? 1 : 0];
        void *raw = (subop == 78)
            ? FN(void*(*)(int32_t,const uint16_t*,int32_t,const char*,void*,int32_t*), fn)((int32_t)a[0], hp ? pat : NULL, hp ? (int32_t)pn : 0, loc, has_pe ? pe : NULL, &err)
            : FN(void*(*)(const uint16_t*,int32_t,const char*,void*,int32_t*), fn)(pat, (int32_t)pn, loc, has_pe ? pe : NULL, &err);
        free(pat); free(loc);
        uint16_t tag = (subop == 78) ? TAG_NUM : TAG_MSG;
        uint64_t sh = (raw && err <= 0) ? slab_alloc(tag, raw, 1, NULL, NULL, NULL) : 0;
        if (!sh && raw) { const char *cs = tag_close_sym(tag); void *cf = icu_sym(cs); if (cf) FN(void(*)(void*), cf)(raw); }
        rep[0] = sh; rep[5] = (uint32_t)err;
        return reply_bytes(has_pe ? pe : NULL, has_pe ? ICU_PARSE_ERR_BYTES : 0, ob, oc, rep);
    }
    case 79: { // open_ucal
        void *fn = icu_sym("ucal_open"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *tz = NULL; uint32_t tzn = 0; bool htz = false; char *loc = NULL;
        if (!rd_u16_alloc(r, &tz, &tzn, true, &htz, true) || !rd_cstr_alloc(r, &loc, NULL, true, NULL)) { free(tz); free(loc); return ASPF_ICU_INVALID_ARG; }
        err = (int32_t)a[1];
        void *raw = FN(void*(*)(const uint16_t*,int32_t,const char*,int32_t,int32_t*), fn)(htz ? tz : NULL, htz ? (int32_t)tzn : 0, loc, (int32_t)a[0], &err);
        free(tz); free(loc);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_CAL, raw, 1, NULL, NULL, NULL) : 0;
        if (!sh && raw) { void *cf = icu_sym("ucal_close"); if (cf) FN(void(*)(void*), cf)(raw); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 80: { // open_usearch
        void *fn = icu_sym("usearch_openFromCollator"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *pat = NULL, *src = NULL; uint32_t pn = 0, sn = 0;
        if (!rd_u16_alloc(r, &pat, &pn, false, NULL, true) || !rd_u16_alloc(r, &src, &sn, false, NULL, true)) { free(pat); free(src); return ASPF_ICU_INVALID_ARG; }
        void *col = slab_get(a[0], NULL, NULL); if (!col) { free(pat); free(src); return ASPF_ICU_INVALID_ARG; }
        err = (int32_t)a[1];
        void *raw = FN(void*(*)(const uint16_t*,int32_t,const uint16_t*,int32_t,const void*,void*,int32_t*), fn)(
            pat, (int32_t)pn, src, (int32_t)sn, col, NULL, &err);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_SEARCH, raw, 1, pat, src, NULL) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("usearch_close"); if (cf) FN(void(*)(void*), cf)(raw); } free(pat); free(src); }
        rep[0] = sh; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 82: { // open_trie_binary
        void *fn = icu_sym("ucptrie_openFromBinary"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        const uint8_t *dp = NULL; uint32_t dn = 0;
        if (!rd_bytes(r, &dp, &dn)) return ASPF_ICU_INVALID_ARG;
        uint8_t *cp = (uint8_t*)malloc(dn ? dn : 1); if (!cp) return ASPF_ICU_UNAVAILABLE;
        if (dn) memcpy(cp, dp, dn);
        int32_t actual = 0; err = (int32_t)a[2];
        void *raw = FN(void*(*)(int32_t,int32_t,const void*,int32_t,int32_t*,int32_t*), fn)(
            (int32_t)a[0], (int32_t)a[1], cp, (int32_t)dn, &actual, &err);
        uint64_t sh = (raw && err <= 0) ? slab_alloc(TAG_TRIE, raw, 1, cp, NULL, NULL) : 0;
        if (!sh) { if (raw) { void *cf = icu_sym("ucptrie_close"); if (cf) FN(void(*)(void*), cf)(raw); } free(cp); }
        rep[0] = sh; rep[1] = (uint32_t)actual; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    default: break;
    }
    return ASPF_ICU_NOT_FOUND;
}

static int32_t dispatch_core_h(
    uint32_t subop, const uint64_t a[8], Rd *r, uint8_t *ob, uint32_t oc, uint64_t *rep
) {
    char sym[96];
    int32_t err = 0;
    if (subop >= 90 && subop <= 119 && subop != 106) {
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        int w = ret_width_core(sym);
        switch (subop) {
        case 90: FN(void(*)(void*), fn)(h); return ASPF_ICU_OK;
        case 91: err = (int32_t)a[1]; FN(void(*)(void*,int32_t*), fn)(h, &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 92:
            if (strcmp(sym, "ulocdata_setNoSubstitute") == 0) FN(void(*)(void*,int8_t), fn)(h, (int8_t)a[1]);
            else FN(void(*)(void*,int32_t), fn)(h, (int32_t)a[1]);
            return ASPF_ICU_OK;
        case 93: FN(void(*)(void*,int32_t,int32_t), fn)(h, (int32_t)a[1], (int32_t)a[2]); return ASPF_ICU_OK;
        case 94: FN(void(*)(void*,int32_t,double), fn)(h, (int32_t)a[1], bits_f64(a[2])); return ASPF_ICU_OK;
        case 95: { void *o = slab_get(a[1], NULL, NULL); if (!o) return ASPF_ICU_INVALID_ARG; FN(void(*)(void*,const void*), fn)(h, o); return ASPF_ICU_OK; }
        case 96: err = (int32_t)a[2]; FN(void(*)(void*,double,int32_t*), fn)(h, bits_f64(a[1]), &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 97: err = (int32_t)a[2]; FN(void(*)(void*,int32_t,int32_t*), fn)(h, (int32_t)a[1], &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 98: err = (int32_t)a[3]; FN(void(*)(void*,int32_t,int32_t,int32_t*), fn)(h, (int32_t)a[1], (int32_t)a[2], &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 99: err = (int32_t)a[4]; FN(void(*)(void*,int32_t,int32_t,int32_t,int32_t*), fn)(h, (int32_t)a[1], (int32_t)a[2], (int32_t)a[3], &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 100: err = (int32_t)a[7]; FN(void(*)(void*,int32_t,int32_t,int32_t,int32_t,int32_t,int32_t,int32_t*), fn)(h, (int32_t)a[1], (int32_t)a[2], (int32_t)a[3], (int32_t)a[4], (int32_t)a[5], (int32_t)a[6], &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 101: {
            int32_t v = (w == 1) ? (FN(int8_t(*)(void*), fn)(h) != 0 ? 1 : 0)
                      : (w == 3) ? (int32_t)FN(int8_t(*)(void*), fn)(h)
                      : FN(int32_t(*)(void*), fn)(h);
            rep[0] = (uint32_t)v; return ASPF_ICU_OK;
        }
        case 102: {
            err = (int32_t)a[1];
            int32_t v = (w == 1) ? (FN(int8_t(*)(void*,int32_t*), fn)(h, &err) != 0 ? 1 : 0) : FN(int32_t(*)(void*,int32_t*), fn)(h, &err);
            rep[0] = (uint32_t)v; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        }
        case 103: {
            int32_t x = (int32_t)a[1];
            int32_t v = (w == 1) ? (FN(int8_t(*)(void*,int32_t), fn)(h, x) != 0 ? 1 : 0)
                      : (w == 2) ? (int32_t)FN(uint8_t(*)(void*,int32_t), fn)(h, x)
                      : FN(int32_t(*)(void*,int32_t), fn)(h, x);
            rep[0] = (uint32_t)v; return ASPF_ICU_OK;
        }
        case 104: rep[0] = (uint32_t)FN(int32_t(*)(void*,int32_t,int32_t), fn)(h, (int32_t)a[1], (int32_t)a[2]); return ASPF_ICU_OK;
        case 105: rep[0] = (uint32_t)FN(int32_t(*)(void*,int32_t,uint8_t,uint8_t), fn)(h, (int32_t)a[1], (uint8_t)a[2], (uint8_t)a[3]); return ASPF_ICU_OK;
        case 107: err = (int32_t)a[2]; rep[0] = (uint32_t)FN(int32_t(*)(void*,int32_t,int32_t*), fn)(h, (int32_t)a[1], &err); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 108: err = (int32_t)a[1]; rep[0] = f64_bits(FN(double(*)(void*,int32_t*), fn)(h, &err)); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        case 109: rep[0] = f64_bits(FN(double(*)(void*,int32_t), fn)(h, (int32_t)a[1])); return ASPF_ICU_OK;
        case 110: {
            err = (int32_t)a[3];
            int32_t v = (strcmp(sym, "ucal_isWeekend") == 0)
                ? (FN(int8_t(*)(void*,double,int32_t*), fn)(h, bits_f64(a[1]), &err) != 0 ? 1 : 0)
                : FN(int32_t(*)(void*,double,int32_t,int32_t*), fn)(h, bits_f64(a[1]), (int32_t)a[2], &err);
            rep[0] = (uint32_t)v; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        }
        case 111: {
            void *b = slab_get(a[1], NULL, NULL); if (!b) return ASPF_ICU_INVALID_ARG;
            int32_t v = (w == 1) ? (FN(int8_t(*)(void*,void*), fn)(h, b) != 0 ? 1 : 0) : FN(int32_t(*)(void*,void*), fn)(h, b);
            rep[0] = (uint32_t)v; return ASPF_ICU_OK;
        }
        case 112: {
            int32_t *it = NULL; uint32_t ni = 0; if (!rd_i32_alloc(r, &it, &ni)) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[1];
            rep[0] = (uint32_t)FN(int32_t(*)(void*,const int32_t*,int32_t,int32_t*), fn)(h, it, (int32_t)ni, &err);
            rep[5] = (uint32_t)err; free(it); return ASPF_ICU_OK;
        }
        case 113: {
            const char *s = FN(const char*(*)(void*), fn)(h);
            rep[0] = s ? 1 : 0; return reply_bytes(s, s ? strlen(s) : 0, ob, oc, rep);
        }
        case 114: {
            err = (int32_t)a[1]; int32_t len = 0; const char *s = NULL;
            if (strcmp(sym, "ucnv_getName") == 0) {
                s = FN(const char*(*)(void*,int32_t*), fn)(h, &err); len = s ? (int32_t)strlen(s) : 0;
            } else {
                s = FN(const char*(*)(void*,int32_t*,int32_t*), fn)(h, &len, &err);
            }
            rep[0] = s ? 1 : 0; rep[1] = (uint32_t)len; rep[5] = (uint32_t)err;
            return reply_bytes(s, (s && len > 0) ? (size_t)len : 0, ob, oc, rep);
        }
        case 115: {
            err = (int32_t)a[2];
            const char *s = FN(const char*(*)(void*,int32_t,int32_t*), fn)(h, (int32_t)a[1], &err);
            rep[0] = s ? 1 : 0; rep[5] = (uint32_t)err;
            return reply_bytes(s, s ? strlen(s) : 0, ob, oc, rep);
        }
        case 116: {
            err = (int32_t)a[1]; int32_t len = 0;
            const int32_t *v = FN(const int32_t*(*)(void*,int32_t*,int32_t*), fn)(h, &len, &err);
            rep[0] = v ? 1 : 0; rep[1] = (uint32_t)len; rep[5] = (uint32_t)err;
            return reply_bytes(v, (v && len > 0) ? (size_t)len * 4 : 0, ob, oc, rep);
        }
        case 117: case 118: case 119: {
            int32_t len = 0; const uint16_t *u = NULL;
            if (subop == 117) { err = (int32_t)a[1]; u = FN(const uint16_t*(*)(void*,int32_t*,int32_t*), fn)(h, &len, &err); }
            else if (subop == 118) { err = (int32_t)a[2]; u = FN(const uint16_t*(*)(void*,int32_t,int32_t*,int32_t*), fn)(h, (int32_t)a[1], &len, &err); }
            else {
                char *s = NULL; if (!rd_cstr_alloc(r, &s, NULL, false, NULL)) return ASPF_ICU_INVALID_ARG;
                err = (int32_t)a[1]; u = FN(const uint16_t*(*)(void*,const char*,int32_t*,int32_t*), fn)(h, s, &len, &err);
                free(s);
            }
            rep[0] = u ? 1 : 0; rep[1] = (uint32_t)len; rep[5] = (uint32_t)err;
            return reply_bytes(u, (u && len > 0) ? (size_t)len * 2 : 0, ob, oc, rep);
        }
        }
    }
    switch (subop) {
    case 106: { // h_trie_u8_prev
        void *fn = icu_sym("ucptrie_internalU8PrevIndex"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); const uint8_t *bp = NULL; uint32_t bn = 0;
        if (!h || !rd_bytes(r, &bp, &bn) || bn == 0) return ASPF_ICU_INVALID_ARG;
        rep[0] = (uint32_t)FN(int32_t(*)(void*,int32_t,const uint8_t*,const uint8_t*), fn)(h, (int32_t)a[1], bp, bp + bn - 1);
        return ASPF_ICU_OK;
    }
    case 120: { // h_res_next_str
        void *fn = icu_sym("ures_getNextString"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        int32_t len = 0; const char *key = NULL; err = (int32_t)a[1];
        const uint16_t *u = FN(const uint16_t*(*)(void*,int32_t*,const char**,int32_t*), fn)(h, &len, &key, &err);
        rep[0] = (u ? 1u : 0u) | (key ? 2u : 0u); rep[5] = (uint32_t)err;
        Wr w = {0};
        wr_lp8(&w, key, key ? (uint32_t)strlen(key) : 0);
        wr_lp16(&w, u, (u && len > 0) ? (uint32_t)len : 0);
        return reply_wr(&w, ob, oc, rep);
    }
    case 121: { // h_res_utf8
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        char *key = NULL; if (!rd_cstr_alloc(r, &key, NULL, false, NULL)) return ASPF_ICU_INVALID_ARG;
        int32_t cap = (int32_t)a[2]; bool has_len = (a[3] & 1u) != 0; int8_t fc = (int8_t)((a[3] >> 8) & 0xFFu);
        uint32_t c = has_len ? clamp_cap(cap) : 0;
        char *dst = c ? (char*)calloc(c, 1) : NULL;
        int32_t len = (int32_t)c; err = (int32_t)a[4];
        int32_t *lp = has_len ? &len : NULL;
        const char *res = NULL;
        if (strcmp(sym, "ures_getUTF8String") == 0)
            res = FN(const char*(*)(void*,char*,int32_t*,int8_t,int32_t*), fn)(h, dst, lp, fc, &err);
        else if (strcmp(sym, "ures_getUTF8StringByIndex") == 0)
            res = FN(const char*(*)(void*,int32_t,char*,int32_t*,int8_t,int32_t*), fn)(h, (int32_t)a[1], dst, lp, fc, &err);
        else
            res = FN(const char*(*)(void*,const char*,char*,int32_t*,int8_t,int32_t*), fn)(h, key, dst, lp, fc, &err);
        bool in_dest = (res && dst && res == dst);
        size_t rn = 0;
        if (res && err <= 0) {
            if (has_len) rn = (len > 0) ? (in_dest ? ((uint32_t)len < c ? (uint32_t)len : c) : (size_t)len) : 0;
            else rn = strlen(res);
        }
        rep[0] = (res ? 1u : 0u) | (in_dest ? 2u : 0u); rep[1] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(res, rn, ob, oc, rep);
        free(dst); free(key); return rc;
    }
    case 122: { // h_trie_to_binary
        void *fn = icu_sym("ucptrie_toBinary"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        err = 0; int32_t need = FN(int32_t(*)(const void*,void*,int32_t,int32_t*), fn)(h, NULL, 0, &err);
        if (need <= 0 || (err > 0 && err != U_BUF_OVERFLOW_ERR)) { rep[0] = (uint32_t)need; rep[5] = (uint32_t)err; return ASPF_ICU_OK; }
        uint8_t *buf = (uint8_t*)malloc((size_t)need); if (!buf) return ASPF_ICU_UNAVAILABLE;
        err = 0; int32_t got = FN(int32_t(*)(const void*,void*,int32_t,int32_t*), fn)(h, buf, need, &err);
        rep[0] = (uint32_t)got; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, (got > 0 && err <= 0) ? (size_t)got : 0, ob, oc, rep);
        free(buf); return rc;
    }
    case 123: case 124: case 125: case 126: case 127: case 128: { // cnv / col sort key
        if (subop <= 124) { if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG; }
        else if (subop == 125) strcpy(sym, "ucnv_convert");
        else if (subop == 126) strcpy(sym, "ucnv_toUnicode");
        else if (subop == 127) strcpy(sym, "ucnv_fromUnicode");
        else strcpy(sym, "ucol_keyHashCode");
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        if (subop == 128) {
            const uint8_t *kp = NULL; uint32_t kn = 0; if (!rd_bytes(r, &kp, &kn)) return ASPF_ICU_INVALID_ARG;
            rep[0] = (uint32_t)FN(int32_t(*)(const uint8_t*,int32_t), fn)(kp, (int32_t)kn); return ASPF_ICU_OK;
        }
        if (subop == 123) {
            void *h = slab_get(a[0], NULL, NULL); uint16_t *src = NULL; uint32_t sn = 0;
            if (!h || !rd_u16_alloc(r, &src, &sn, false, NULL, true)) { free(src); return ASPF_ICU_INVALID_ARG; }
            uint32_t c = clamp_cap((int32_t)a[1]); uint8_t *buf = c ? (uint8_t*)calloc(c, 1) : NULL;
            err = (int32_t)a[2]; int32_t len = 0;
            if (strcmp(sym, "ucol_getSortKey") == 0)
                len = FN(int32_t(*)(const void*,const uint16_t*,int32_t,uint8_t*,int32_t), fn)(h, src, (int32_t)sn, buf, (int32_t)c);
            else
                len = FN(int32_t(*)(void*,char*,int32_t,const uint16_t*,int32_t,int32_t*), fn)(h, (char*)buf, (int32_t)c, src, (int32_t)sn, &err);
            rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
            size_t rn = (strcmp(sym, "ucol_getSortKey") == 0) ? (len > 0 ? ((uint32_t)len < c ? (uint32_t)len : c) : 0) : u16_ret_units(c, len, err);
            int32_t rc = reply_bytes(buf, rn, ob, oc, rep); free(buf); free(src); return rc;
        }
        if (subop == 124) {
            void *h = slab_get(a[0], NULL, NULL); const uint8_t *sp = NULL; uint32_t sn = 0;
            if (!h || !rd_bytes(r, &sp, &sn)) return ASPF_ICU_INVALID_ARG;
            uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[1], NULL, 0, &c);
            err = (int32_t)a[2];
            int32_t len = FN(int32_t(*)(void*,uint16_t*,int32_t,const char*,int32_t,int32_t*), fn)(h, buf, (int32_t)c, (const char*)sp, (int32_t)sn, &err);
            rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
            int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep); free(buf); return rc;
        }
        if (subop == 125) {
            char *to = NULL, *fr = NULL; const uint8_t *sp = NULL; uint32_t sn = 0;
            if (!rd_cstr_alloc(r, &to, NULL, true, NULL) || !rd_cstr_alloc(r, &fr, NULL, true, NULL) || !rd_bytes(r, &sp, &sn)) {
                free(to); free(fr); return ASPF_ICU_INVALID_ARG;
            }
            uint32_t c = clamp_cap((int32_t)a[0]); char *buf = c ? (char*)calloc(c, 1) : NULL;
            err = (int32_t)a[1];
            int32_t len = FN(int32_t(*)(const char*,const char*,char*,int32_t,const char*,int32_t,int32_t*), fn)(to, fr, buf, (int32_t)c, (const char*)sp, (int32_t)sn, &err);
            rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
            int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err), ob, oc, rep); free(buf); free(to); free(fr); return rc;
        }
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        if (subop == 126) {
            const uint8_t *sp = NULL; uint32_t sn = 0; if (!rd_bytes(r, &sp, &sn)) return ASPF_ICU_INVALID_ARG;
            uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[1], NULL, 0, &c);
            uint16_t dummy = 0; uint16_t *tgt = buf ? buf : &dummy;
            const char *src = (const char*)sp; err = (int32_t)a[3];
            FN(void(*)(void*,uint16_t**,const uint16_t*,const char**,const char*,int32_t*,int8_t,int32_t*), fn)(
                h, &tgt, tgt + c, &src, (const char*)sp + sn, NULL, (int8_t)a[2], &err);
            rep[0] = (uint64_t)(src - (const char*)sp); rep[5] = (uint32_t)err;
            int32_t rc = reply_bytes(buf, (size_t)(tgt - (buf ? buf : &dummy)) * 2, ob, oc, rep); free(buf); return rc;
        }
        uint16_t *sp = NULL; uint32_t sn = 0; if (!rd_u16_alloc(r, &sp, &sn, false, NULL, false)) return ASPF_ICU_INVALID_ARG;
        uint32_t c = clamp_cap((int32_t)a[1]); char *buf = c ? (char*)calloc(c, 1) : NULL;
        char dummy = 0; char *tgt = buf ? buf : &dummy;
        const uint16_t *src = sp; err = (int32_t)a[3];
        FN(void(*)(void*,char**,const char*,const uint16_t**,const uint16_t*,int32_t*,int8_t,int32_t*), fn)(
            h, &tgt, tgt + c, &src, sp ? sp + sn : NULL, NULL, (int8_t)a[2], &err);
        rep[0] = (uint64_t)(sp ? (src - sp) : 0); rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, (size_t)(tgt - (buf ? buf : &dummy)), ob, oc, rep); free(buf); free(sp); return rc;
    }
    case 129: case 130: case 131: case 132: case 133: case 134: { // h_*_fmt_u16
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        char *s1 = NULL, *s2 = NULL; uint16_t *src = NULL, *init = NULL; uint32_t sn = 0, in_n = 0;
        if ((subop == 129 || subop == 130) && !rd_cstr_alloc(r, &s1, NULL, false, NULL)) return ASPF_ICU_INVALID_ARG;
        if (subop == 130 && !rd_cstr_alloc(r, &s2, NULL, false, NULL)) { free(s1); return ASPF_ICU_INVALID_ARG; }
        if (subop == 134 && !rd_u16_alloc(r, &src, &sn, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
        if (!rd_u16_alloc(r, &init, &in_n, false, NULL, false)) { free(s1); free(s2); free(src); return ASPF_ICU_INVALID_ARG; }
        int ci = (subop == 132) ? 2 : (subop == 133) ? 3 : 1;
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[ci], init, in_n, &c);
        err = (int32_t)a[ci + 1]; int32_t len = 0;
        if (subop == 129) len = FN(int32_t(*)(void*,const char*,uint16_t*,int32_t,int32_t*), fn)(h, s1, buf, (int32_t)c, &err);
        else if (subop == 130) len = FN(int32_t(*)(void*,const char*,const char*,uint16_t*,int32_t,int32_t*), fn)(h, s1, s2, buf, (int32_t)c, &err);
        else if (subop == 131) len = FN(int32_t(*)(void*,uint16_t*,int32_t,int32_t*), fn)(h, buf, (int32_t)c, &err);
        else if (subop == 132) {
            if (strcmp(sym, "udat_toPattern") == 0 || strcmp(sym, "unum_toPattern") == 0)
                len = FN(int32_t(*)(void*,int8_t,uint16_t*,int32_t,int32_t*), fn)(h, (int8_t)a[1], buf, (int32_t)c, &err);
            else len = FN(int32_t(*)(void*,int32_t,uint16_t*,int32_t,int32_t*), fn)(h, (int32_t)a[1], buf, (int32_t)c, &err);
        } else if (subop == 133) {
            len = FN(int32_t(*)(void*,int32_t,int32_t,uint16_t*,int32_t,int32_t*), fn)(h, (int32_t)a[1], (int32_t)a[2], buf, (int32_t)c, &err);
        } else {
            if (strcmp(sym, "unorm2_append") == 0 || strcmp(sym, "unorm2_normalizeSecondAndAppend") == 0)
                len = FN(int32_t(*)(void*,uint16_t*,int32_t,int32_t,const uint16_t*,int32_t,int32_t*), fn)(h, buf, (int32_t)in_n, (int32_t)c, src, (int32_t)sn, &err);
            else
                len = FN(int32_t(*)(void*,const uint16_t*,int32_t,uint16_t*,int32_t,int32_t*), fn)(h, src, (int32_t)sn, buf, (int32_t)c, &err);
        }
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        free(buf); free(s1); free(s2); free(src); free(init); return rc;
    }
    case 135: case 136: case 137: case 138: { // h_u16_status, h_i32_u16_status, h_u16_2_i32, h_u8_2_i32_status
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        if (subop == 135) {
            uint16_t *u = NULL; uint32_t un = 0; if (!rd_u16_alloc(r, &u, &un, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[1]; int32_t v = 0;
            if (strcmp(sym, "ubrk_setText") == 0) {
                FN(void(*)(void*,const uint16_t*,int32_t,int32_t*), fn)(h, u, (int32_t)un, &err);
                if (err <= 0) { free(slab_swap_aux1(a[0], u)); u = NULL; }
            } else if (ret_width_core(sym) == 1) {
                v = FN(int8_t(*)(void*,const uint16_t*,int32_t,int32_t*), fn)(h, u, (int32_t)un, &err) != 0 ? 1 : 0;
            } else {
                v = FN(int32_t(*)(void*,const uint16_t*,int32_t,int32_t*), fn)(h, u, (int32_t)un, &err);
            }
            free(u); rep[0] = (uint32_t)v; rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        }
        if (subop == 136) {
            uint16_t *u = NULL; uint32_t un = 0; if (!rd_u16_alloc(r, &u, &un, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[2];
            if (strcmp(sym, "udat_applyPattern") == 0) FN(void(*)(void*,int8_t,const uint16_t*,int32_t), fn)(h, (int8_t)a[1], u, (int32_t)un);
            else FN(void(*)(void*,int32_t,const uint16_t*,int32_t,int32_t*), fn)(h, (int32_t)a[1], u, (int32_t)un, &err);
            free(u); rep[5] = (uint32_t)err; return ASPF_ICU_OK;
        }
        if (subop == 137) {
            uint16_t *u1 = NULL, *u2 = NULL; uint32_t n1 = 0, n2 = 0;
            if (!rd_u16_alloc(r, &u1, &n1, false, NULL, true) || !rd_u16_alloc(r, &u2, &n2, false, NULL, true)) { free(u1); free(u2); return ASPF_ICU_INVALID_ARG; }
            rep[0] = (uint32_t)FN(int32_t(*)(void*,const uint16_t*,int32_t,const uint16_t*,int32_t), fn)(h, u1, (int32_t)n1, u2, (int32_t)n2);
            free(u1); free(u2); return ASPF_ICU_OK;
        }
        const uint8_t *p1 = NULL, *p2 = NULL; uint32_t n1 = 0, n2 = 0;
        if (!rd_bytes(r, &p1, &n1) || !rd_bytes(r, &p2, &n2)) return ASPF_ICU_INVALID_ARG;
        err = (int32_t)a[1];
        rep[0] = (uint32_t)FN(int32_t(*)(void*,const char*,int32_t,const char*,int32_t,int32_t*), fn)(h, (const char*)p1, (int32_t)n1, (const char*)p2, (int32_t)n2, &err);
        rep[5] = (uint32_t)err; return ASPF_ICU_OK;
    }
    case 139: case 140: case 141: { // fmt_i32, fmt_i64, fmt_f64
        if (subop == 139) strcpy(sym, "unum_format");
        else if (subop == 140) strcpy(sym, "unum_formatInt64");
        else if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        uint16_t *cur = NULL, *init = NULL; uint32_t cn = 0, in_n = 0;
        if (subop == 141 && !rd_u16_alloc(r, &cur, &cn, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
        if (!rd_u16_alloc(r, &init, &in_n, false, NULL, false)) { free(cur); return ASPF_ICU_INVALID_ARG; }
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[2], init, in_n, &c);
        struct { int32_t field, begin, end; } fp = { (int32_t)a[4], 0, 0 };
        void *fpp = a[3] ? &fp : NULL; err = (int32_t)a[5]; int32_t len = -1;
        if (subop == 139) len = FN(int32_t(*)(void*,int32_t,uint16_t*,int32_t,void*,int32_t*), fn)(h, (int32_t)a[1], buf, (int32_t)c, fpp, &err);
        else if (subop == 140) len = FN(int32_t(*)(void*,int64_t,uint16_t*,int32_t,void*,int32_t*), fn)(h, (int64_t)a[1], buf, (int32_t)c, fpp, &err);
        else if (strcmp(sym, "unum_formatDoubleCurrency") == 0)
            len = FN(int32_t(*)(void*,double,uint16_t*,uint16_t*,int32_t,void*,int32_t*), fn)(h, bits_f64(a[1]), cur, buf, (int32_t)c, fpp, &err);
        else len = FN(int32_t(*)(void*,double,uint16_t*,int32_t,void*,int32_t*), fn)(h, bits_f64(a[1]), buf, (int32_t)c, fpp, &err);
        rep[0] = (uint32_t)len; rep[1] = (uint64_t)(uint32_t)fp.begin | ((uint64_t)(uint32_t)fp.end << 32); rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        free(buf); free(cur); free(init); return rc;
    }
    case 142: case 143: case 144: case 145: { // parse_*
        if (subop == 142) strcpy(sym, "unum_parse");
        else if (subop == 143) strcpy(sym, "unum_parseInt64");
        else if (subop == 144) { if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG; }
        else strcpy(sym, "unum_parseToUFormattable");
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        uint16_t *txt = NULL; uint32_t tn = 0;
        if (!rd_u16_alloc(r, &txt, &tn, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
        if (subop == 142 || subop == 143) {
            int32_t pos = (int32_t)a[2]; int32_t *pp = a[1] ? &pos : NULL; err = (int32_t)a[3];
            rep[0] = (subop == 142) ? (uint32_t)FN(int32_t(*)(void*,const uint16_t*,int32_t,int32_t*,int32_t*), fn)(h, txt, (int32_t)tn, pp, &err)
                                    : (uint64_t)FN(int64_t(*)(void*,const uint16_t*,int32_t,int32_t*,int32_t*), fn)(h, txt, (int32_t)tn, pp, &err);
            rep[1] = (uint32_t)pos; rep[5] = (uint32_t)err;
        } else if (subop == 144) {
            int32_t rlen = (int32_t)a[1]; int32_t pos = (int32_t)a[3]; int32_t *pp = a[2] ? &pos : NULL; err = (int32_t)a[4];
            uint16_t cur[4] = {0,0,0,0}; double d = 0.0;
            int32_t pass_len = (rlen == -1) ? -1 : (int32_t)tn;
            if (strcmp(sym, "unum_parseDoubleCurrency") == 0)
                d = FN(double(*)(void*,const uint16_t*,int32_t,int32_t*,uint16_t*,int32_t*), fn)(h, txt, pass_len, pp, cur, &err);
            else d = FN(double(*)(void*,const uint16_t*,int32_t,int32_t*,int32_t*), fn)(h, txt, pass_len, pp, &err);
            rep[0] = f64_bits(d); rep[1] = (uint32_t)pos;
            rep[2] = (uint64_t)cur[0] | ((uint64_t)cur[1]<<16) | ((uint64_t)cur[2]<<32) | ((uint64_t)cur[3]<<48);
            rep[5] = (uint32_t)err;
        } else {
            void *fo = icu_sym("ufmt_open"), *fc = icu_sym("ufmt_close"), *ft = icu_sym("ufmt_getType");
            void *fd = icu_sym("ufmt_getDouble"), *fl = icu_sym("ufmt_getLong"), *fi = icu_sym("ufmt_getInt64");
            if (!fo || !fc || !ft || !fd || !fl || !fi) { free(txt); return ASPF_ICU_NOT_SUPPORTED; }
            int32_t pos = (int32_t)a[1]; err = (int32_t)a[2];
            int32_t oe = 0; void *uf = FN(void*(*)(int32_t*), fo)(&oe);
            if (!uf || oe > 0) { free(txt); rep[5] = (uint32_t)(oe ? oe : U_MEM_ALLOC_ERR); return ASPF_ICU_OK; }
            FN(void*(*)(void*,void*,const uint16_t*,int32_t,int32_t*,int32_t*), fn)(h, uf, txt, (int32_t)tn, &pos, &err);
            int32_t kind = 0; uint64_t bits = 0;
            if (err <= 0) {
                kind = FN(int32_t(*)(const void*,int32_t*), ft)(uf, &err);
                if (kind == 1) bits = f64_bits(FN(double(*)(void*,int32_t*), fd)(uf, &err));
                else if (kind == 2) bits = (uint32_t)FN(int32_t(*)(void*,int32_t*), fl)(uf, &err);
                else if (kind == 5) bits = (uint64_t)FN(int64_t(*)(void*,int32_t*), fi)(uf, &err);
            }
            FN(void(*)(void*), fc)(uf);
            rep[0] = bits; rep[1] = (uint64_t)(uint32_t)kind | ((uint64_t)(uint32_t)pos << 32); rep[5] = (uint32_t)err;
        }
        free(txt); return ASPF_ICU_OK;
    }
    case 146: { // idna_call
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        uint16_t *u16 = NULL, *init = NULL; uint32_t u16n = 0, in_n = 0; const uint8_t *u8 = NULL; uint32_t u8n = 0;
        if (!rd_u16_alloc(r, &u16, &u16n, false, NULL, true) || !rd_bytes(r, &u8, &u8n)
            || !rd_u16_alloc(r, &init, &in_n, false, NULL, false)) { free(u16); free(init); return ASPF_ICU_INVALID_ARG; }
        struct { int16_t size; int8_t trans; int8_t r3; uint32_t errs; int32_t i2, i3; } info = {16, 0, 0, 0, 0, 0};
        err = (int32_t)a[3]; int32_t len = 0; int32_t rc = ASPF_ICU_OK;
        if (a[1]) {
            uint32_t c = clamp_cap((int32_t)a[2]); char *buf = c ? (char*)calloc(c, 1) : NULL;
            len = FN(int32_t(*)(const void*,const char*,int32_t,char*,int32_t,void*,int32_t*), fn)(h, (const char*)u8, (int32_t)u8n, buf, (int32_t)c, &info, &err);
            rep[0] = (uint32_t)len; rep[1] = (uint64_t)info.errs | ((uint64_t)(uint8_t)info.trans << 32); rep[5] = (uint32_t)err;
            rc = reply_bytes(buf, u16_ret_units(c, len, err), ob, oc, rep); free(buf);
        } else {
            uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[2], init, in_n, &c);
            len = FN(int32_t(*)(const void*,const uint16_t*,int32_t,uint16_t*,int32_t,void*,int32_t*), fn)(h, u16, (int32_t)u16n, buf, (int32_t)c, &info, &err);
            rep[0] = (uint32_t)len; rep[1] = (uint64_t)info.errs | ((uint64_t)(uint8_t)info.trans << 32); rep[5] = (uint32_t)err;
            rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep); free(buf);
        }
        free(u16); free(init); return rc;
    }
    case 147: case 148: { // accept_language, accept_language_http
        void *fn = icu_sym(subop == 147 ? "uloc_acceptLanguage" : "uloc_acceptLanguageFromHTTP");
        if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *en = a[1] ? slab_get(a[1], NULL, NULL) : NULL;
        uint32_t c = clamp_cap((int32_t)a[0]); char *buf = c ? (char*)calloc(c, 1) : NULL;
        int32_t out_res = -1; err = (int32_t)a[2]; int32_t len = 0;
        if (subop == 147) {
            uint32_t cnt = 0; if (!rd_u32(r, &cnt) || cnt > 4096) { free(buf); return ASPF_ICU_INVALID_ARG; }
            char **ptrs = cnt ? (char**)calloc(cnt, sizeof(char*)) : NULL;
            for (uint32_t i = 0; i < cnt; i++) {
                if (!rd_cstr_alloc(r, &ptrs[i], NULL, false, NULL)) {
                    for (uint32_t j = 0; j < i; j++) free(ptrs[j]);
                    free(ptrs); free(buf); return ASPF_ICU_INVALID_ARG;
                }
            }
            len = FN(int32_t(*)(char*,int32_t,int32_t*,const char*const*,int32_t,void*,int32_t*), fn)(buf, (int32_t)c, &out_res, (const char*const*)ptrs, (int32_t)cnt, en, &err);
            for (uint32_t i = 0; i < cnt; i++) free(ptrs[i]);
            free(ptrs);
        } else {
            char *hdr = NULL; if (!rd_cstr_alloc(r, &hdr, NULL, false, NULL)) { free(buf); return ASPF_ICU_INVALID_ARG; }
            len = FN(int32_t(*)(char*,int32_t,int32_t*,const char*,void*,int32_t*), fn)(buf, (int32_t)c, &out_res, hdr, en, &err);
            free(hdr);
        }
        rep[0] = (uint32_t)len; rep[1] = (uint32_t)out_res; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err), ob, oc, rep); free(buf); return rc;
    }
    case 149: { // msg_vformat (Apple ARM64 va_list is flat char* of 8-byte slots)
        void *fn = icu_sym("umsg_vformat"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        uint16_t *init = NULL; uint32_t in_n = 0, nargs = 0;
        if (!rd_u16_alloc(r, &init, &in_n, false, NULL, false) || !rd_u32(r, &nargs) || nargs > 256) { free(init); return ASPF_ICU_INVALID_ARG; }
        uint64_t *words = (uint64_t*)calloc(nargs ? nargs : 1, 8);
        uint16_t **strs = (uint16_t**)calloc(nargs ? nargs : 1, sizeof(uint16_t*));
        for (uint32_t i = 0; i < nargs; i++) {
            uint8_t k = 0; uint64_t v = 0;
            if (!rd_u8(r, &k) || !rd_u64(r, &v)) { for (uint32_t j = 0; j < i; j++) free(strs[j]); free(strs); free(words); free(init); return ASPF_ICU_INVALID_ARG; }
            if (k == 1) {
                uint32_t sl = 0;
                if (!rd_u16_alloc(r, &strs[i], &sl, false, NULL, true)) { for (uint32_t j = 0; j < i; j++) free(strs[j]); free(strs); free(words); free(init); return ASPF_ICU_INVALID_ARG; }
                words[i] = (uint64_t)(uintptr_t)strs[i];
            } else if (k == 2) { words[i] = (uint64_t)(uint32_t)v; }
            else { words[i] = v; }
        }
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[1], init, in_n, &c);
        err = (int32_t)a[2];
        int32_t len = FN(int32_t(*)(const void*,uint16_t*,int32_t,char*,int32_t*), fn)(h, buf, (int32_t)c, (char*)words, &err);
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep);
        for (uint32_t i = 0; i < nargs; i++) free(strs[i]);
        free(strs); free(words); free(buf); free(init); return rc;
    }
    case 160: case 161: case 162: case 163: case 164: case 165: case 166: { // uset_*
        void *f_open = icu_sym("uset_openEmpty"), *f_close = icu_sym("uset_close");
        if (!f_open || !f_close) return ASPF_ICU_NOT_SUPPORTED;
        const void *set = NULL; bool own = true; int32_t consumed = 0;
        if (subop == 160) {
            void *fn = icu_sym("u_getBinaryPropertySet"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            err = (int32_t)a[1]; set = FN(const void*(*)(int32_t,int32_t*), fn)((int32_t)a[0], &err); own = false;
        } else if (subop == 161) {
            void *fn = icu_sym("ulocdata_getExemplarSet"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            void *ld = slab_get(a[0], NULL, NULL); if (!ld) return ASPF_ICU_INVALID_ARG;
            err = (int32_t)a[3]; set = FN(void*(*)(void*,void*,uint32_t,int32_t,int32_t*), fn)(ld, NULL, (uint32_t)a[1], (int32_t)a[2], &err);
        } else if (subop == 162) {
            void *fn = icu_sym("ucol_getContractionsAndExpansions"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            void *col = slab_get(a[0], NULL, NULL); if (!col) return ASPF_ICU_INVALID_ARG;
            void *ms = FN(void*(*)(void), f_open)(); if (!ms) return ASPF_ICU_UNAVAILABLE;
            err = (int32_t)a[2];
            FN(void(*)(const void*,void*,void*,int8_t,int32_t*), fn)(col, ms, NULL, (int8_t)a[1], &err);
            set = ms;
        } else if (subop == 163) {
            void *fn = icu_sym("uset_applyPattern"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            uint16_t *pat = NULL; uint32_t pn = 0; if (!rd_u16_alloc(r, &pat, &pn, false, NULL, true)) return ASPF_ICU_INVALID_ARG;
            void *ms = FN(void*(*)(void), f_open)(); if (!ms) { free(pat); return ASPF_ICU_UNAVAILABLE; }
            err = (int32_t)a[1]; consumed = FN(int32_t(*)(void*,const uint16_t*,int32_t,uint32_t,int32_t*), fn)(ms, pat, (int32_t)pn, (uint32_t)a[0], &err);
            free(pat); set = ms;
        } else if (subop == 164) {
            void *fn = icu_sym("uset_applyIntPropertyValue"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            void *ms = FN(void*(*)(void), f_open)(); if (!ms) return ASPF_ICU_UNAVAILABLE;
            err = (int32_t)a[2]; FN(void(*)(void*,int32_t,int32_t,int32_t*), fn)(ms, (int32_t)a[0], (int32_t)a[1], &err); set = ms;
        } else if (subop == 165) {
            void *fn = icu_sym("uset_applyPropertyAlias"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            uint16_t *p = NULL, *v = NULL; uint32_t pn = 0, vn = 0;
            if (!rd_u16_alloc(r, &p, &pn, false, NULL, true) || !rd_u16_alloc(r, &v, &vn, false, NULL, true)) { free(p); free(v); return ASPF_ICU_INVALID_ARG; }
            void *ms = FN(void*(*)(void), f_open)(); if (!ms) { free(p); free(v); return ASPF_ICU_UNAVAILABLE; }
            err = (int32_t)a[0]; FN(void(*)(void*,const uint16_t*,int32_t,const uint16_t*,int32_t,int32_t*), fn)(ms, p, (int32_t)pn, v, (int32_t)vn, &err);
            free(p); free(v); set = ms;
        } else {
            void *fn = icu_sym("uset_closeOver"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
            int32_t berr = 0; void *ms = uset_build(r, &berr);
            if (!ms) return berr == U_UNSUP_ERR ? ASPF_ICU_NOT_SUPPORTED : ASPF_ICU_INVALID_ARG;
            FN(void(*)(void*,int32_t), fn)(ms, (int32_t)a[0]); set = ms;
        }
        Wr w = {0}; int32_t drc = ASPF_ICU_OK;
        if (set && err <= 0) drc = uset_dump(set, &w, &err);
        if (own && set) FN(void(*)(void*), f_close)((void*)(uintptr_t)set);
        if (drc != ASPF_ICU_OK) { free(w.p); return drc; }
        rep[0] = (subop == 163) ? (uint32_t)consumed : (set && err <= 0 ? 1u : 0u);
        rep[5] = (uint32_t)err;
        return reply_wr(&w, ob, oc, rep);
    }
    case 167: { // uset_to_pattern
        void *f_tp = icu_sym("uset_toPattern"), *f_close = icu_sym("uset_close");
        if (!f_tp || !f_close) return ASPF_ICU_NOT_SUPPORTED;
        uint16_t *pat = NULL; uint32_t pn = 0; bool hp = false;
        if (!rd_u16_alloc(r, &pat, &pn, true, &hp, true)) return ASPF_ICU_INVALID_ARG;
        int32_t berr = 0; void *set = uset_build(r, &berr);
        if (!set) { free(pat); return berr == U_UNSUP_ERR ? ASPF_ICU_NOT_SUPPORTED : ASPF_ICU_INVALID_ARG; }
        err = (int32_t)a[3];
        if (hp && err <= 0) {
            void *f_op = icu_sym("uset_openPatternOptions");
            if (f_op) {
                int32_t pe = 0; void *ps = FN(void*(*)(const uint16_t*,int32_t,uint32_t,int32_t*), f_op)(pat, (int32_t)pn, (uint32_t)a[0], &pe);
                if (ps && pe <= 0) { FN(void(*)(void*), f_close)(set); set = ps; }
                else if (ps) FN(void(*)(void*), f_close)(ps);
            }
        }
        free(pat);
        uint32_t c = 0; uint16_t *buf = alloc_init_u16((int32_t)a[2], NULL, 0, &c);
        int32_t len = FN(int32_t(*)(const void*,uint16_t*,int32_t,int8_t,int32_t*), f_tp)(set, buf, (int32_t)c, (int8_t)a[1], &err);
        FN(void(*)(void*), f_close)(set);
        rep[0] = (uint32_t)len; rep[5] = (uint32_t)err;
        int32_t rc = reply_bytes(buf, u16_ret_units(c, len, err) * 2, ob, oc, rep); free(buf); return rc;
    }
    case 168: { // get_range_unfiltered
        if (!rd_cstr_buf(r, sym, sizeof(sym))) return ASPF_ICU_INVALID_ARG;
        void *fn = icu_sym(sym); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        void *h = slab_get(a[0], NULL, NULL); if (!h) return ASPF_ICU_INVALID_ARG;
        uint32_t val = 0;
        int32_t end = FN(int32_t(*)(const void*,int32_t,int32_t,uint32_t,void*,const void*,uint32_t*), fn)(
            h, (int32_t)a[1], (int32_t)a[2], (uint32_t)a[3], NULL, NULL, &val);
        rep[0] = (uint32_t)end; rep[1] = val; return ASPF_ICU_OK;
    }
    case 169: { // next_char_name
        void *fn = icu_sym("u_enumCharNames"); if (!fn) return ASPF_ICU_NOT_SUPPORTED;
        CharNameCap cap; memset(&cap, 0, sizeof(cap)); err = (int32_t)a[3];
        FN(void(*)(int32_t,int32_t,void*,void*,int32_t,int32_t*), fn)((int32_t)a[0], (int32_t)a[1], (void*)(uintptr_t)char_name_cb, &cap, (int32_t)a[2], &err);
        rep[0] = cap.found ? 1 : 0; rep[1] = (uint32_t)cap.code; rep[5] = (uint32_t)err;
        return reply_bytes(cap.found ? cap.name : NULL, cap.found ? strlen(cap.name) : 0, ob, oc, rep);
    }
    default: return ASPF_ICU_NOT_FOUND;
    }
}

// ---- `IcuBHost` typed 149-signature dispatcher & callback trampolines ----

