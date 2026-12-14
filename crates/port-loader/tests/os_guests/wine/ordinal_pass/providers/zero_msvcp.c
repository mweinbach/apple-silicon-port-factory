// Win64 guest test for all 42 VC6 msvcp60.dll basic_stream / basic_streambuf
// copy constructors and copy assignment operators resolved via GetProcAddress.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(RET, VAR, NAME, ...)                                       \
    RET(__cdecl *VAR)(__VA_ARGS__) = (void *)GetProcAddress(dll, NAME); \
    CHECK(VAR != NULL)

static void *read_ptr(const void *at) {
    void *value = NULL;
    memcpy(&value, at, sizeof(value));
    return value;
}

static void write_ptr(void *at, const void *value) {
    memcpy(at, &value, sizeof(value));
}

static void *stream_ios(uint8_t *stream) {
    const int *vb = (const int *)read_ptr(stream);
    if (!vb) return NULL;
    return stream + vb[1];
}

static int test_basic_ios(HMODULE dll, int wide) {
    const char *t = wide ? "G" : "D";
    char sym[160];

    snprintf(sym, sizeof(sym), "??0?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEAA@PEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@1@@Z", t, t, t, t);
    BIND(void *, ctor_sb, sym, void *, void *);
    snprintf(sym, sizeof(sym), "??0?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEAA@AEBV01@@Z", t, t);
    BIND(void *, copy_ctor, sym, void *, const void *);
    snprintf(sym, sizeof(sym), "??4?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", t, t);
    BIND(void *, copy_assign, sym, void *, const void *);
    snprintf(sym, sizeof(sym), "??1?$basic_ios@%sU?$char_traits@%s@std@@@std@@UEAA@XZ", t, t);
    BIND(void, dtor, sym, void *);
    snprintf(sym, sizeof(sym), "??_7?$basic_ios@%sU?$char_traits@%s@std@@@std@@6B@", t, t);
    void *vt = (void *)GetProcAddress(dll, sym);
    CHECK(vt != NULL);

    BIND(int64_t, set_width, "?width@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, get_width, "?width@ios_base@std@@QEBA_JXZ", const void *);
    BIND(int64_t, set_prec, "?precision@ios_base@std@@QEAA_JH@Z", void *, int);
    BIND(int64_t, get_prec, "?precision@ios_base@std@@QEBA_JXZ", const void *);
    BIND(int, get_state, "?rdstate@ios_base@std@@QEBAHXZ", const void *);
    BIND(void, set_state, "?setstate@ios_base@std@@QEAAXF@Z", void *, short);
    BIND(LONG *, iword, "?iword@ios_base@std@@QEAAAEAJH@Z", void *, int);
    snprintf(sym, sizeof(sym), "?rdbuf@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEBAPEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@2@XZ", t, t, t, t);
    BIND(void *, get_rdbuf, sym, const void *);
    snprintf(sym, sizeof(sym), "?tie@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEAAPEAV?$basic_ostream@%sU?$char_traits@%s@std@@@2@PEAV32@@Z", t, t, t, t);
    BIND(void *, set_tie, sym, void *, void *);
    snprintf(sym, sizeof(sym), "?tie@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEBAPEAV?$basic_ostream@%sU?$char_traits@%s@std@@@2@XZ", t, t, t, t);
    BIND(void *, get_tie, sym, const void *);
    snprintf(sym, sizeof(sym), "?fill@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEAA%s%s@Z", t, t, t, t);
    BIND(uint16_t, set_fill, sym, void *, uint16_t);
    snprintf(sym, sizeof(sym), "?fill@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEBA%sXZ", t, t, t);
    BIND(uint16_t, get_fill, sym, const void *);

    // Negative null checks.
    CHECK(copy_ctor(NULL, NULL) == NULL);
    CHECK(copy_assign(NULL, NULL) == NULL);

    uint8_t raw_a[98], raw_b[98], raw_c[98];
    memset(raw_a, 0xa1, sizeof(raw_a));
    memset(raw_b, 0xb2, sizeof(raw_b));
    memset(raw_c, 0xc3, sizeof(raw_c));
    void *a = raw_a + 1, *b = raw_b + 1, *c = raw_c + 1;
    void *fake_sb = (void *)(uintptr_t)0x11223344;
    void *fake_tie = (void *)(uintptr_t)0x55667788;

    CHECK(ctor_sb(a, fake_sb) == a);
    CHECK(copy_ctor(b, NULL) == NULL);
    set_width(a, 19);
    set_prec(a, 11);
    set_state(a, 2);
    set_tie(a, fake_tie);
    set_fill(a, wide ? 0x2605 : (uint16_t)'*');
    *iword(a, 5) = 1337;

    CHECK(copy_ctor(b, a) == b);
    CHECK(read_ptr(b) == vt);
    CHECK(get_width(b) == 19 && get_prec(b) == 11 && get_state(b) == 2);
    CHECK(get_rdbuf(b) == fake_sb && get_tie(b) == fake_tie);
    CHECK((wide ? get_fill(b) : (get_fill(b) & 0xff)) == (wide ? 0x2605 : '*'));
    CHECK(*iword(b, 5) == 1337);

    CHECK(ctor_sb(c, NULL) == c);
    CHECK(copy_assign(c, NULL) == c);
    CHECK(copy_assign(c, c) == c);
    CHECK(copy_assign(c, a) == c);
    CHECK(read_ptr(c) == vt);
    CHECK(get_width(c) == 19 && get_prec(c) == 11 && get_state(c) == 2);
    CHECK(get_rdbuf(c) == fake_sb && get_tie(c) == fake_tie);
    CHECK(*iword(c, 5) == 1337);

    // operator= deep-copies iword storage, isolated from a and b.
    *iword(c, 5) = 9001;
    CHECK(*iword(a, 5) == 1337);

    // Destroy original first, then copy-constructed b, then assigned c.
    dtor(a);
    CHECK(*iword(b, 5) == 1337);
    dtor(b);
    CHECK(*iword(c, 5) == 9001);
    dtor(c);
    CHECK(raw_a[0] == 0xa1 && raw_a[97] == 0xa1);
    CHECK(raw_b[0] == 0xb2 && raw_b[97] == 0xb2);
    CHECK(raw_c[0] == 0xc3 && raw_c[97] == 0xc3);
    return 0;
}

static int test_base_streams(HMODULE dll, int wide) {
    const char *t = wide ? "G" : "D";
    char sym[160];

    snprintf(sym, sizeof(sym), "??0?$basic_streambuf@%sU?$char_traits@%s@std@@@std@@IEAA@XZ", t, t);
    BIND(void *, sb_ctor, sym, void *);
    snprintf(sym, sizeof(sym), "??1?$basic_streambuf@%sU?$char_traits@%s@std@@@std@@UEAA@XZ", t, t);
    BIND(void, sb_dtor, sym, void *);
    snprintf(sym, sizeof(sym), "??0?$basic_ios@%sU?$char_traits@%s@std@@@std@@IEAA@XZ", t, t);
    BIND(void *, ios_ctor, sym, void *);
    snprintf(sym, sizeof(sym), "??1?$basic_ios@%sU?$char_traits@%s@std@@@std@@UEAA@XZ", t, t);
    BIND(void, ios_dtor, sym, void *);
    BIND(int64_t, set_width, "?width@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, get_width, "?width@ios_base@std@@QEBA_JXZ", const void *);
    BIND(void, set_state, "?setstate@ios_base@std@@QEAAXF@Z", void *, short);
    BIND(int, get_state, "?rdstate@ios_base@std@@QEBAHXZ", const void *);

    uint8_t sb_mem[106];
    memset(sb_mem, 0x55, sizeof(sb_mem));
    void *sb = sb_mem + 1;
    CHECK(sb_ctor(sb) == sb);

    // 1. basic_istream
    {
        snprintf(sym, sizeof(sym), "??0?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEAA@PEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@1@_N@Z", t, t, t, t);
        BIND(void *, ctor, sym, void *, void *, uint8_t, int);
        snprintf(sym, sizeof(sym), "??0?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEAA@AEBV01@@Z", t, t);
        BIND(void *, copy_ctor, sym, void *, const void *, int);
        snprintf(sym, sizeof(sym), "??4?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??_D?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEAAXXZ", t, t);
        BIND(void, vdtor, sym, void *);
        snprintf(sym, sizeof(sym), "?gcount@?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEBA_JXZ", t, t);
        BIND(int64_t, get_gcount, sym, const void *);
        snprintf(sym, sizeof(sym), "??_7?$basic_istream@%sU?$char_traits@%s@std@@@std@@6B@", t, t);
        void *vt = (void *)GetProcAddress(dll, sym);
        CHECK(vt != NULL);

        CHECK(copy_ctor(NULL, NULL, 1) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t bad_src[16] = {0};
        uint8_t raw_a[114], raw_b[114], raw_sub[170];
        memset(raw_a, 0xa2, sizeof(raw_a));
        memset(raw_b, 0xb3, sizeof(raw_b));
        memset(raw_sub, 0xc4, sizeof(raw_sub));
        uint8_t *a = raw_a + 1, *b = raw_b + 1, *sub = raw_sub + 1;
        CHECK(copy_ctor(b, bad_src, 1) == NULL); // null vbtable rejected

        CHECK(ctor(a, sb, 0, 1) == a);
        int64_t cnt = 47;
        memcpy(a + 8, &cnt, sizeof(cnt));
        set_width(stream_ios(a), 23);
        set_state(stream_ios(a), 1);

        CHECK(copy_ctor(b, a, 1) == b);
        CHECK(get_gcount(b) == 47);
        CHECK(read_ptr(stream_ios(b)) == vt);
        CHECK(get_width(stream_ios(b)) == 23 && get_state(stream_ios(b)) == 1);

        // most == 0 preserves caller's vbtable and pre-initialized virtual basic_ios.
        int custom_vb[2] = {0, 64};
        write_ptr(sub, custom_vb);
        void *sub_ios = sub + 64;
        CHECK(ios_ctor(sub_ios) == sub_ios);
        set_width(sub_ios, 77);
        CHECK(copy_ctor(sub, a, 0) == sub);
        CHECK(stream_ios(sub) == sub_ios && read_ptr(sub_ios) == vt);
        CHECK(get_gcount(sub) == 47 && get_width(sub_ios) == 77);

        CHECK(copy_assign(sub, NULL) == sub);
        CHECK(copy_assign(sub, sub) == sub);
        cnt = 91;
        memcpy(a + 8, &cnt, sizeof(cnt));
        CHECK(copy_assign(sub, a) == sub);
        CHECK(stream_ios(sub) == sub_ios && get_gcount(sub) == 91);
        CHECK(get_width(sub_ios) == 23 && get_state(sub_ios) == 1);

        vdtor(a);
        vdtor(b);
        ios_dtor(sub_ios);
        CHECK(raw_a[0] == 0xa2 && raw_a[113] == 0xa2);
        CHECK(raw_b[0] == 0xb3 && raw_b[113] == 0xb3);
    }

    // 2. basic_ostream
    {
        snprintf(sym, sizeof(sym), "??0?$basic_ostream@%sU?$char_traits@%s@std@@@std@@QEAA@PEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@1@_N1@Z", t, t, t, t);
        BIND(void *, ctor, sym, void *, void *, uint8_t, uint8_t, int);
        snprintf(sym, sizeof(sym), "??0?$basic_ostream@%sU?$char_traits@%s@std@@@std@@QEAA@AEBV01@@Z", t, t);
        BIND(void *, copy_ctor, sym, void *, const void *, int);
        snprintf(sym, sizeof(sym), "??4?$basic_ostream@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??_D?$basic_ostream@%sU?$char_traits@%s@std@@@std@@QEAAXXZ", t, t);
        BIND(void, vdtor, sym, void *);
        snprintf(sym, sizeof(sym), "??_7?$basic_ostream@%sU?$char_traits@%s@std@@@std@@6B@", t, t);
        void *vt = (void *)GetProcAddress(dll, sym);
        CHECK(vt != NULL);

        CHECK(copy_ctor(NULL, NULL, 1) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t bad_src[16] = {0};
        uint8_t raw_a[106], raw_b[106], raw_sub[160];
        memset(raw_a, 0xd1, sizeof(raw_a));
        memset(raw_b, 0xe2, sizeof(raw_b));
        memset(raw_sub, 0xf3, sizeof(raw_sub));
        uint8_t *a = raw_a + 1, *b = raw_b + 1, *sub = raw_sub + 1;
        CHECK(copy_ctor(b, bad_src, 1) == NULL);

        CHECK(ctor(a, sb, 0, 1, 1) == a);
        set_width(stream_ios(a), 31);
        set_state(stream_ios(a), 2);

        CHECK(copy_ctor(b, a, 1) == b);
        CHECK(read_ptr(stream_ios(b)) == vt);
        CHECK(get_width(stream_ios(b)) == 31 && get_state(stream_ios(b)) == 2);

        int custom_vb[2] = {0, 48};
        write_ptr(sub, custom_vb);
        void *sub_ios = sub + 48;
        CHECK(ios_ctor(sub_ios) == sub_ios);
        set_width(sub_ios, 66);
        CHECK(copy_ctor(sub, a, 0) == sub);
        CHECK(stream_ios(sub) == sub_ios && read_ptr(sub_ios) == vt && get_width(sub_ios) == 66);

        CHECK(copy_assign(sub, NULL) == sub);
        CHECK(copy_assign(sub, sub) == sub);
        CHECK(copy_assign(sub, a) == sub);
        CHECK(get_width(sub_ios) == 31 && get_state(sub_ios) == 2);

        vdtor(a);
        vdtor(b);
        ios_dtor(sub_ios);
        CHECK(raw_a[0] == 0xd1 && raw_a[105] == 0xd1);
        CHECK(raw_b[0] == 0xe2 && raw_b[105] == 0xe2);
    }

    // 3. basic_iostream
    {
        snprintf(sym, sizeof(sym), "??0?$basic_iostream@%sU?$char_traits@%s@std@@@std@@QEAA@PEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@1@@Z", t, t, t, t);
        BIND(void *, ctor, sym, void *, void *, int);
        snprintf(sym, sizeof(sym), "??0?$basic_iostream@%sU?$char_traits@%s@std@@@std@@QEAA@AEBV01@@Z", t, t);
        BIND(void *, copy_ctor, sym, void *, const void *, int);
        snprintf(sym, sizeof(sym), "??4?$basic_iostream@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??_D?$basic_iostream@%sU?$char_traits@%s@std@@@std@@QEAAXXZ", t, t);
        BIND(void, vdtor, sym, void *);
        snprintf(sym, sizeof(sym), "?gcount@?$basic_istream@%sU?$char_traits@%s@std@@@std@@QEBA_JXZ", t, t);
        BIND(int64_t, get_gcount, sym, const void *);
        snprintf(sym, sizeof(sym), "??_7?$basic_iostream@%sU?$char_traits@%s@std@@@std@@6B@", t, t);
        void *vt = (void *)GetProcAddress(dll, sym);
        CHECK(vt != NULL);

        CHECK(copy_ctor(NULL, NULL, 1) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t raw_a[122], raw_b[122], raw_c[122];
        memset(raw_a, 0xaa, sizeof(raw_a));
        memset(raw_b, 0xbb, sizeof(raw_b));
        memset(raw_c, 0xcc, sizeof(raw_c));
        uint8_t *a = raw_a + 1, *b = raw_b + 1, *c = raw_c + 1;

        CHECK(ctor(a, sb, 1) == a);
        int64_t cnt = 55;
        memcpy(a + 8, &cnt, sizeof(cnt));
        set_width(stream_ios(a), 41);
        set_state(stream_ios(a), 1);

        CHECK(copy_ctor(b, a, 1) == b);
        CHECK(stream_ios(b) == stream_ios(b + 16));
        CHECK(read_ptr(stream_ios(b)) == vt);
        CHECK(get_gcount(b) == 55 && get_width(stream_ios(b)) == 41 && get_state(stream_ios(b)) == 1);

        CHECK(ctor(c, sb, 1) == c);
        CHECK(copy_assign(c, NULL) == c);
        CHECK(copy_assign(c, c) == c);
        CHECK(copy_assign(c, a) == c);
        CHECK(stream_ios(c) == stream_ios(c + 16));
        CHECK(get_gcount(c) == 55 && get_width(stream_ios(c)) == 41 && get_state(stream_ios(c)) == 1);

        vdtor(a);
        vdtor(b);
        vdtor(c);
        CHECK(raw_a[0] == 0xaa && raw_a[121] == 0xaa);
        CHECK(raw_b[0] == 0xbb && raw_b[121] == 0xbb);
        CHECK(raw_c[0] == 0xcc && raw_c[121] == 0xcc);
    }

    sb_dtor(sb);
    return 0;
}

static int test_stringbuf_and_streams(HMODULE dll, int wide) {
    const char *t = wide ? "G" : "D";
    char sym[200];

    // String helpers (VC6 basic_string<D/G> takes trailing const allocator&).
    snprintf(sym, sizeof(sym), "??0?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAA@PEB%sAEBV?$allocator@%s@1@@Z", t, t, t, t, t);
    BIND(void *, str_ctor, sym, void *, const void *, const void *);
    snprintf(sym, sizeof(sym), "??1?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAA@XZ", t, t, t);
    BIND(void, str_dtor, sym, void *);
    snprintf(sym, sizeof(sym), "?c_str@?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEBAPEB%sXZ", t, t, t, t);
    BIND(const uint8_t *, str_cstr, sym, const void *);
    snprintf(sym, sizeof(sym), "?size@?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEBA_KXZ", t, t, t);
    BIND(size_t, str_size, sym, const void *);

    // basic_stringbuf
    {
        snprintf(sym, sizeof(sym), "??0?$basic_stringbuf@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAA@H@Z", t, t, t);
        BIND(void *, ctor, sym, void *, int);
        snprintf(sym, sizeof(sym), "??0?$basic_stringbuf@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAA@AEBV01@@Z", t, t, t);
        BIND(void *, copy_ctor, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??4?$basic_stringbuf@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAAAEAV01@AEBV01@@Z", t, t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??1?$basic_stringbuf@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@UEAA@XZ", t, t, t);
        BIND(void, dtor, sym, void *);
        snprintf(sym, sizeof(sym), "?str@?$basic_stringbuf@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEBA?AV?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@2@XZ", t, t, t, t, t, t);
        BIND(void *, get_str, sym, const void *, void *);
        snprintf(sym, sizeof(sym), "?sputc@?$basic_streambuf@%sU?$char_traits@%s@std@@@std@@QEAA%s%s@Z", t, t, wide ? "G" : "H", t);
        BIND(int, sputc, sym, void *, uint16_t);
        snprintf(sym, sizeof(sym), "?sbumpc@?$basic_streambuf@%sU?$char_traits@%s@std@@@std@@QEAA%sXZ", t, t, wide ? "G" : "H");
        BIND(int, sbumpc, sym, void *);
        snprintf(sym, sizeof(sym), "?eback@?$basic_streambuf@%sU?$char_traits@%s@std@@@std@@IEBAPEA%sXZ", t, t, t);
        BIND(void *, eback, sym, const void *);

        CHECK(copy_ctor(NULL, NULL) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t raw_a[138], raw_b[138], raw_c[138];
        memset(raw_a, 0xa3, sizeof(raw_a));
        memset(raw_b, 0xb4, sizeof(raw_b));
        memset(raw_c, 0xc5, sizeof(raw_c));
        void *a = raw_a + 1, *b = raw_b + 1, *c = raw_c + 1;

        CHECK(ctor(a, 3) == a);
        CHECK(sputc(a, 'H') == 'H' && sputc(a, 'i') == 'i' && sputc(a, '!') == '!');
        CHECK((wide ? (sbumpc(a) & 0xffff) : sbumpc(a)) == 'H');

        CHECK(copy_ctor(b, NULL) == NULL);
        CHECK(copy_ctor(b, a) == b);
        CHECK(eback(a) != NULL && eback(b) != NULL && eback(a) != eback(b));
        CHECK((wide ? (sbumpc(b) & 0xffff) : sbumpc(b)) == 'i');
        CHECK(sputc(b, '?') == '?');
        // a is completely unaffected by mutating b.
        CHECK((wide ? (sbumpc(a) & 0xffff) : sbumpc(a)) == 'i');

        CHECK(ctor(c, 3) == c);
        CHECK(sputc(c, 'X') == 'X');
        CHECK(copy_assign(c, NULL) == c);
        CHECK(copy_assign(c, c) == c);
        CHECK(copy_assign(c, b) == c);
        CHECK(eback(c) != NULL && eback(c) != eback(b));

        // Destroy a and b before reading c to verify zero aliasing/double-free.
        dtor(a);
        dtor(b);
        CHECK((wide ? (sbumpc(c) & 0xffff) : sbumpc(c)) == '!');

        uint8_t out_str[40];
        CHECK(get_str(c, out_str) == out_str);
        CHECK(str_size(out_str) == 4);
        const uint8_t *p = str_cstr(out_str);
        int w = wide ? 2 : 1;
        CHECK(p[0] == 'H' && p[w] == 'i' && p[2 * w] == '!' && p[3 * w] == '?');
        str_dtor(out_str);
        dtor(c);
        CHECK(raw_a[0] == 0xa3 && raw_a[137] == 0xa3);
        CHECK(raw_b[0] == 0xb4 && raw_b[137] == 0xb4);
        CHECK(raw_c[0] == 0xc5 && raw_c[137] == 0xc5);
    }

    // basic_istringstream, basic_ostringstream, basic_stringstream
    const char *names[3] = {"istringstream", "ostringstream", "stringstream"};
    const size_t buf_off[3] = {16, 8, 24};
    const size_t obj_sz[3] = {248, 240, 256};

    BIND(int64_t, set_width, "?width@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, get_width, "?width@ios_base@std@@QEBA_JXZ", const void *);
    BIND(void, set_state, "?setstate@ios_base@std@@QEAAXF@Z", void *, short);
    BIND(int, get_state, "?rdstate@ios_base@std@@QEBAHXZ", const void *);
    snprintf(sym, sizeof(sym), "?rdbuf@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEBAPEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@2@XZ", t, t, t, t);
    BIND(void *, ios_rdbuf, sym, const void *);

    uint8_t src_str[40], alloc_dummy = 0;
    const char init_narrow[] = "abc";
    const uint16_t init_wide[] = {'a', 'b', 'c', 0};
    CHECK(str_ctor(src_str, wide ? (const void *)init_wide : (const void *)init_narrow, &alloc_dummy) == src_str);

    for (int k = 0; k < 3; ++k) {
        snprintf(sym, sizeof(sym), "??_F?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAAXXZ", names[k], t, t, t);
        BIND(void *, def_ctor, sym, void *);
        snprintf(sym, sizeof(sym), "??0?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAA@AEBV01@@Z", names[k], t, t, t);
        BIND(void *, copy_ctor, sym, void *, const void *, int);
        snprintf(sym, sizeof(sym), "??4?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAAAEAV01@AEBV01@@Z", names[k], t, t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??_D?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAAXXZ", names[k], t, t, t);
        BIND(void, vdtor, sym, void *);
        snprintf(sym, sizeof(sym), "?str@?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEAAXAEBV?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@2@@Z", names[k], t, t, t, t, t, t);
        BIND(void, set_str, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "?str@?$basic_%s@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@std@@QEBA?AV?$basic_string@%sU?$char_traits@%s@std@@V?$allocator@%s@2@@2@XZ", names[k], t, t, t, t, t, t);
        BIND(void *, get_str, sym, const void *, void *);

        CHECK(copy_ctor(NULL, NULL, 1) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t raw_a[260], raw_b[260], raw_c[260];
        memset(raw_a, 0x91, sizeof(raw_a));
        memset(raw_b, 0x92, sizeof(raw_b));
        memset(raw_c, 0x93, sizeof(raw_c));
        uint8_t *a = raw_a + 1, *b = raw_b + 1, *c = raw_c + 1;

        CHECK(def_ctor(a) == a);
        set_str(a, src_str);
        set_width(stream_ios(a), 15 + k);
        set_state(stream_ios(a), 1);

        CHECK(copy_ctor(b, NULL, 1) == NULL);
        CHECK(copy_ctor(b, a, 1) == b);
        // Must rebind basic_ios::rdbuf to b's own embedded stringbuf, never a's.
        CHECK(ios_rdbuf(stream_ios(b)) == b + buf_off[k]);
        CHECK(get_width(stream_ios(b)) == 15 + k && get_state(stream_ios(b)) == 1);

        CHECK(def_ctor(c) == c);
        CHECK(copy_assign(c, NULL) == c);
        CHECK(copy_assign(c, c) == c);
        CHECK(copy_assign(c, b) == c);
        CHECK(ios_rdbuf(stream_ios(c)) == c + buf_off[k]);
        CHECK(get_width(stream_ios(c)) == 15 + k && get_state(stream_ios(c)) == 1);

        vdtor(a);
        vdtor(b);
        uint8_t out_str[40];
        CHECK(get_str(c, out_str) == out_str);
        CHECK(str_size(out_str) == 3);
        const uint8_t *p = str_cstr(out_str);
        int w = wide ? 2 : 1;
        CHECK(p[0] == 'a' && p[w] == 'b' && p[2 * w] == 'c');
        str_dtor(out_str);
        vdtor(c);
        CHECK(raw_a[0] == 0x91 && raw_a[1 + obj_sz[k]] == 0x91);
        CHECK(raw_b[0] == 0x92 && raw_b[1 + obj_sz[k]] == 0x92);
        CHECK(raw_c[0] == 0x93 && raw_c[1 + obj_sz[k]] == 0x93);
    }

    str_dtor(src_str);
    return 0;
}

static int test_filebuf_and_streams(HMODULE dll, int wide, const char *path_a, const char *path_b) {
    const char *t = wide ? "G" : "D";
    char sym[180];

    // basic_filebuf
    {
        snprintf(sym, sizeof(sym), "??0?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@QEAA@PEAU_iobuf@@@Z", t, t);
        BIND(void *, ctor, sym, void *, void *);
        snprintf(sym, sizeof(sym), "??0?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@QEAA@AEBV01@@Z", t, t);
        BIND(void *, copy_ctor, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "??4?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "?open@?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@QEAAPEAV12@PEBDH@Z", t, t);
        BIND(void *, open_file, sym, void *, const char *, int);
        snprintf(sym, sizeof(sym), "?is_open@?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@QEBA_NXZ", t, t);
        BIND(uint8_t, is_open, sym, const void *);
        snprintf(sym, sizeof(sym), "??1?$basic_filebuf@%sU?$char_traits@%s@std@@@std@@UEAA@XZ", t, t);
        BIND(void, dtor, sym, void *);

        CHECK(copy_ctor(NULL, NULL) == NULL);
        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t raw_a[156], raw_b[156], raw_c[156];
        memset(raw_a, 0x71, sizeof(raw_a));
        memset(raw_b, 0x72, sizeof(raw_b));
        memset(raw_c, 0x73, sizeof(raw_c));
        uint8_t *a = raw_a + 1, *b = raw_b + 1, *c = raw_c + 1;

        CHECK(ctor(a, NULL) == a && !is_open(a));
        CHECK(open_file(a, path_a, 0x33) == a && is_open(a) == 1);
        CHECK(a[128] == 1); // owns FILE*

        CHECK(copy_ctor(b, NULL) == NULL);
        CHECK(copy_ctor(b, a) == b && is_open(b) == 1);
        CHECK(read_ptr(b + 144) == read_ptr(a + 144));
        CHECK(b[128] == 0); // borrowed, no double-close

        CHECK(ctor(c, NULL) == c);
        CHECK(open_file(c, path_b, 0x33) == c && is_open(c) == 1 && c[128] == 1);
        CHECK(copy_assign(c, NULL) == c);
        CHECK(copy_assign(c, c) == c);
        // Assigning a into c closes c's owned file and borrows a's FILE*.
        CHECK(copy_assign(c, a) == c && is_open(c) == 1);
        CHECK(read_ptr(c + 144) == read_ptr(a + 144) && c[128] == 0);
        // Assigning b back into a preserves a's ownership of the same FILE*.
        CHECK(copy_assign(a, b) == a && a[128] == 1);

        dtor(b);
        dtor(c);
        CHECK(is_open(a) == 1);
        dtor(a);
        CHECK(raw_a[0] == 0x71 && raw_a[153] == 0x71);
        CHECK(raw_b[0] == 0x72 && raw_b[153] == 0x72);
        CHECK(raw_c[0] == 0x73 && raw_c[153] == 0x73);
    }

    // basic_ifstream, basic_ofstream, basic_fstream copy assignments
    const char *names[3] = {"ifstream", "ofstream", "fstream"};
    const size_t buf_off[3] = {16, 8, 24};
    const size_t obj_sz[3] = {264, 256, 272};
    const int modes[3] = {0x21, 0x32, 0x33};

    BIND(int64_t, set_width, "?width@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, get_width, "?width@ios_base@std@@QEBA_JXZ", const void *);
    BIND(void, set_state, "?setstate@ios_base@std@@QEAAXF@Z", void *, short);
    BIND(int, get_state, "?rdstate@ios_base@std@@QEBAHXZ", const void *);
    snprintf(sym, sizeof(sym), "?rdbuf@?$basic_ios@%sU?$char_traits@%s@std@@@std@@QEBAPEAV?$basic_streambuf@%sU?$char_traits@%s@std@@@2@XZ", t, t, t, t);
    BIND(void *, ios_rdbuf, sym, const void *);

    for (int k = 0; k < 3; ++k) {
        snprintf(sym, sizeof(sym), "??0?$basic_%s@%sU?$char_traits@%s@std@@@std@@QEAA@XZ", names[k], t, t);
        BIND(void *, ctor, sym, void *, int);
        snprintf(sym, sizeof(sym), "??4?$basic_%s@%sU?$char_traits@%s@std@@@std@@QEAAAEAV01@AEBV01@@Z", names[k], t, t);
        BIND(void *, copy_assign, sym, void *, const void *);
        snprintf(sym, sizeof(sym), "?open@?$basic_%s@%sU?$char_traits@%s@std@@@std@@QEAAXPEBDH@Z", names[k], t, t);
        BIND(void, open_stream, sym, void *, const char *, int);
        snprintf(sym, sizeof(sym), "?is_open@?$basic_%s@%sU?$char_traits@%s@std@@@std@@QEBA_NXZ", names[k], t, t);
        BIND(uint8_t, is_open, sym, const void *);
        snprintf(sym, sizeof(sym), "??_D?$basic_%s@%sU?$char_traits@%s@std@@@std@@QEAAXXZ", names[k], t, t);
        BIND(void, vdtor, sym, void *);

        CHECK(copy_assign(NULL, NULL) == NULL);

        uint8_t raw_a[280], raw_b[280];
        memset(raw_a, 0x81, sizeof(raw_a));
        memset(raw_b, 0x82, sizeof(raw_b));
        uint8_t *a = raw_a + 1, *b = raw_b + 1;

        CHECK(ctor(a, 1) == a && ctor(b, 1) == b);
        open_stream(a, path_a, modes[k]);
        CHECK(is_open(a) == 1);
        set_width(stream_ios(a), 27 + k);
        set_state(stream_ios(a), 1);

        CHECK(copy_assign(b, NULL) == b);
        CHECK(copy_assign(b, b) == b);
        CHECK(copy_assign(b, a) == b);
        // rdbuf must remain b's own embedded filebuf; FILE* is borrowed non-owning.
        CHECK(ios_rdbuf(stream_ios(b)) == b + buf_off[k]);
        CHECK(get_width(stream_ios(b)) == 27 + k && get_state(stream_ios(b)) == 1);
        CHECK(is_open(b) == 1);
        CHECK(read_ptr(b + buf_off[k] + 144) == read_ptr(a + buf_off[k] + 144));
        CHECK((b + buf_off[k])[128] == 0);
        CHECK((a + buf_off[k])[128] == 1);

        vdtor(b);
        CHECK(is_open(a) == 1);
        vdtor(a);
        CHECK(raw_a[0] == 0x81 && raw_a[1 + obj_sz[k]] == 0x81);
        CHECK(raw_b[0] == 0x82 && raw_b[1 + obj_sz[k]] == 0x82);
    }

    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"msvcp60.dll");
    CHECK(dll != NULL);

    char temp[MAX_PATH], path_a[MAX_PATH], path_b[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) != 0);
    CHECK(GetTempFileNameA(temp, "zm1", 0, path_a) != 0);
    CHECK(GetTempFileNameA(temp, "zm2", 0, path_b) != 0);

    for (int wide = 0; wide < 2; ++wide) {
        CHECK(test_basic_ios(dll, wide) == 0);
        CHECK(test_base_streams(dll, wide) == 0);
        CHECK(test_stringbuf_and_streams(dll, wide) == 0);
        CHECK(test_filebuf_and_streams(dll, wide, path_a, path_b) == 0);
    }

    CHECK(DeleteFileA(path_a));
    CHECK(DeleteFileA(path_b));
    CHECK(FreeLibrary(dll));
    puts("PASS zero_msvcp");
    return 0;
}
