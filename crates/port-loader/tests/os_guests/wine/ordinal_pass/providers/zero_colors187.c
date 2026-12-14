// Dynamic Win64 guest test for retail-verified mscms.dll!InternalGetPS2PreviewCRD
// implemented in mscms/colors187.rs (Win10 17763/19041 & Win11 26100 x64 ord #62).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define ERR_INVALID_PARAM_       87u
#define ERR_INSUFFICIENT_BUF_   122u
#define ERR_INVALID_PROFILE_   2011u

typedef BOOL (WINAPI *PFN_InternalGetPS2PreviewCRD)(
    const BYTE *lpOutputProfile,
    const BYTE *lpTargetProfile,
    DWORD dwIntent,
    BYTE *lpBuffer,
    DWORD *lpcbSize,
    BOOL *lpbBinary);

static void wr_be16(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v >> 8);
    p[1] = (BYTE)(v & 0xFFu);
}

static void wr_be32(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v >> 24);
    p[1] = (BYTE)((v >> 16) & 0xFFu);
    p[2] = (BYTE)((v >> 8) & 0xFFu);
    p[3] = (BYTE)(v & 0xFFu);
}

static uint32_t rd_le32_unaligned(const BYTE *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_le32_unaligned(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static uint32_t tag4(char a, char b, char c, char d) {
    return ((uint32_t)(BYTE)a << 24)
         | ((uint32_t)(BYTE)b << 16)
         | ((uint32_t)(BYTE)c << 8)
         | (uint32_t)(BYTE)d;
}

typedef struct {
    uint32_t sig;
    const BYTE *data;
    uint32_t len;
} IccTagSpec;

static BYTE *build_icc_profile(
    uint32_t data_space,
    uint32_t pcs_space,
    const IccTagSpec *tags,
    uint32_t tag_count,
    size_t *out_len)
{
    size_t offset = 132u + (size_t)tag_count * 12u;
    size_t total = offset;
    for (uint32_t i = 0; i < tag_count; ++i) {
        total += (tags[i].len + 3u) & ~3u;
    }
    BYTE *buf = (BYTE *)calloc(1u, total);
    if (!buf) {
        return NULL;
    }
    wr_be32(buf + 0, (uint32_t)total);
    wr_be32(buf + 4, tag4('M', 'S', 'F', 'T'));
    wr_be32(buf + 8, 0x02100000u);
    wr_be32(buf + 12, tag4('m', 'n', 't', 'r'));
    wr_be32(buf + 16, data_space);
    wr_be32(buf + 20, pcs_space);
    wr_be32(buf + 36, tag4('a', 'c', 's', 'p'));
    wr_be32(buf + 40, tag4('M', 'S', 'F', 'T'));
    wr_be32(buf + 68, 0x0000F6D6u); // D50 X
    wr_be32(buf + 72, 0x00010000u); // D50 Y
    wr_be32(buf + 76, 0x0000D32Du); // D50 Z
    wr_be32(buf + 128, tag_count);

    size_t cur = offset;
    for (uint32_t i = 0; i < tag_count; ++i) {
        BYTE *ent = buf + 132u + (size_t)i * 12u;
        wr_be32(ent + 0, tags[i].sig);
        wr_be32(ent + 4, (uint32_t)cur);
        wr_be32(ent + 8, tags[i].len);
        memcpy(buf + cur, tags[i].data, tags[i].len);
        cur += (tags[i].len + 3u) & ~3u;
    }
    *out_len = total;
    return buf;
}

static void make_xyz_tag(BYTE out[20], uint32_t x_s15, uint32_t y_s15, uint32_t z_s15) {
    memset(out, 0, 20);
    wr_be32(out + 0, tag4('X', 'Y', 'Z', ' '));
    wr_be32(out + 8, x_s15);
    wr_be32(out + 12, y_s15);
    wr_be32(out + 16, z_s15);
}

static void make_gamma_curv(BYTE out[14], uint16_t u8f8_gamma) {
    memset(out, 0, 14);
    wr_be32(out + 0, tag4('c', 'u', 'r', 'v'));
    wr_be32(out + 8, 1u);
    wr_be16(out + 12, u8f8_gamma);
}

static BYTE *build_rgb_gamma_profile(uint16_t u8f8_gamma, size_t *out_len) {
    BYTE wtpt[20], rxyz[20], gxyz[20], bxyz[20], trc[14];
    make_xyz_tag(wtpt, 0x0000F6D6u, 0x00010000u, 0x0000D32Du);
    make_xyz_tag(rxyz, 0x00006FA2u, 0x000038F5u, 0x00000390u); // sRGB D50 R
    make_xyz_tag(gxyz, 0x00006299u, 0x0000B785u, 0x000018DAu); // sRGB D50 G
    make_xyz_tag(bxyz, 0x000024A0u, 0x00000F84u, 0x0000B6CFu); // sRGB D50 B
    make_gamma_curv(trc, u8f8_gamma);

    IccTagSpec tags[7] = {
        { tag4('w', 't', 'p', 't'), wtpt, 20u },
        { tag4('r', 'X', 'Y', 'Z'), rxyz, 20u },
        { tag4('g', 'X', 'Y', 'Z'), gxyz, 20u },
        { tag4('b', 'X', 'Y', 'Z'), bxyz, 20u },
        { tag4('r', 'T', 'R', 'C'), trc, 14u },
        { tag4('g', 'T', 'R', 'C'), trc, 14u },
        { tag4('b', 'T', 'R', 'C'), trc, 14u },
    };
    return build_icc_profile(tag4('R', 'G', 'B', ' '), tag4('X', 'Y', 'Z', ' '), tags, 7u, out_len);
}

static BYTE *build_gray_profile(uint16_t u8f8_gamma, uint32_t wx, uint32_t wy, uint32_t wz, size_t *out_len) {
    BYTE wtpt[20], ktrc[14];
    make_xyz_tag(wtpt, wx, wy, wz);
    make_gamma_curv(ktrc, u8f8_gamma);
    IccTagSpec tags[2] = {
        { tag4('w', 't', 'p', 't'), wtpt, 20u },
        { tag4('k', 'T', 'R', 'C'), ktrc, 14u },
    };
    return build_icc_profile(tag4('G', 'R', 'A', 'Y'), tag4('X', 'Y', 'Z', ' '), tags, 2u, out_len);
}

static BYTE *make_mft1_const(BYTE in_ch, BYTE out_ch, BYTE grid, const BYTE *fill, uint32_t *out_len) {
    size_t pts = 1u;
    for (BYTE d = 0; d < in_ch; ++d) {
        pts *= grid;
    }
    size_t total = 48u + (size_t)in_ch * 256u + pts * out_ch + (size_t)out_ch * 256u;
    BYTE *buf = (BYTE *)calloc(1u, total);
    if (!buf) {
        return NULL;
    }
    memcpy(buf, "mft1", 4);
    buf[8] = in_ch;
    buf[9] = out_ch;
    buf[10] = grid;
    buf[11] = 0u;
    wr_be32(buf + 12, 0x00010000u);
    wr_be32(buf + 28, 0x00010000u);
    wr_be32(buf + 44, 0x00010000u);

    size_t pos = 48u;
    for (BYTE c = 0; c < in_ch; ++c) {
        for (size_t i = 0; i < 256u; ++i) {
            buf[pos++] = (BYTE)i;
        }
    }
    for (size_t p = 0; p < pts; ++p) {
        for (BYTE c = 0; c < out_ch; ++c) {
            buf[pos++] = fill[c];
        }
    }
    for (BYTE c = 0; c < out_ch; ++c) {
        for (size_t i = 0; i < 256u; ++i) {
            buf[pos++] = (BYTE)i;
        }
    }
    *out_len = (uint32_t)total;
    return buf;
}

static int hex_nibble(BYTE c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

static const BYTE *find_sub(const BYTE *hay, size_t hay_len, const char *needle) {
    size_t nlen = strlen(needle);
    if (nlen == 0 || nlen > hay_len) return NULL;
    for (size_t i = 0; i + nlen <= hay_len; ++i) {
        if (memcmp(hay + i, needle, nlen) == 0) {
            return hay + i;
        }
    }
    return NULL;
}

static int parse_render_table_lattice(
    const BYTE *crd,
    size_t crd_len,
    int binary,
    size_t *out_grid,
    size_t *out_ch,
    BYTE **out_lattice,
    size_t *out_lattice_len)
{
    const BYTE *rt = find_sub(crd, crd_len, "/RenderTable [");
    if (!rt) return 0;
    const BYTE *p = rt + strlen("/RenderTable [");
    const BYTE *end = crd + crd_len;
    unsigned n0 = 0u, n1 = 0u, n2 = 0u;
    if (sscanf((const char *)p, "%u %u %u", &n0, &n1, &n2) != 3 || n0 < 16u || n0 != n1 || n1 != n2) {
        return 0;
    }
    while (p < end && *p != '[') ++p;
    if (p >= end) return 0;
    ++p;

    size_t slice_len = 0u;
    BYTE *all = NULL;
    for (unsigned s = 0u; s < n0; ++s) {
        while (p < end && (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')) ++p;
        if (p >= end) { free(all); return 0; }
        if (binary) {
            if (*p != 0x8Fu || p + 3 > end) { free(all); return 0; }
            size_t len = ((size_t)p[1] << 8) | (size_t)p[2];
            p += 3;
            if (p + len > end) { free(all); return 0; }
            if (s == 0u) {
                slice_len = len;
                all = (BYTE *)malloc((size_t)n0 * slice_len);
                if (!all) return 0;
            } else if (len != slice_len) {
                free(all);
                return 0;
            }
            memcpy(all + (size_t)s * slice_len, p, len);
            p += len;
        } else {
            if (*p != '<') { free(all); return 0; }
            ++p;
            size_t cap = (size_t)n0 * (size_t)n0 * 4u + 16u;
            BYTE *tmp = (BYTE *)malloc(cap);
            if (!tmp) { free(all); return 0; }
            size_t cnt = 0u;
            while (p < end && *p != '>') {
                while (p < end && (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')) ++p;
                if (p < end && *p == '>') break;
                if (p + 2 > end) { free(tmp); free(all); return 0; }
                int hi = hex_nibble(p[0]);
                int lo = hex_nibble(p[1]);
                if (hi < 0 || lo < 0 || cnt >= cap) { free(tmp); free(all); return 0; }
                tmp[cnt++] = (BYTE)((hi << 4) | lo);
                p += 2;
            }
            if (p >= end || *p != '>') { free(tmp); free(all); return 0; }
            ++p;
            if (s == 0u) {
                slice_len = cnt;
                all = (BYTE *)malloc((size_t)n0 * slice_len);
                if (!all) { free(tmp); return 0; }
            } else if (cnt != slice_len) {
                free(tmp);
                free(all);
                return 0;
            }
            memcpy(all + (size_t)s * slice_len, tmp, cnt);
            free(tmp);
        }
    }
    while (p < end && (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n')) ++p;
    if (p >= end || *p != ']') { free(all); return 0; }
    ++p;
    unsigned ch = 0u;
    if (sscanf((const char *)p, "%u", &ch) != 1 || ch == 0u) { free(all); return 0; }
    if (slice_len != (size_t)n0 * (size_t)n0 * (size_t)ch) { free(all); return 0; }

    *out_grid = (size_t)n0;
    *out_ch = (size_t)ch;
    *out_lattice = all;
    *out_lattice_len = (size_t)n0 * slice_len;
    return 1;
}

static BYTE *run_preview_unaligned(
    PFN_InternalGetPS2PreviewCRD fn,
    const BYTE *out_prof, size_t out_len,
    const BYTE *tgt_prof, size_t tgt_len,
    DWORD intent,
    BOOL allow_binary,
    size_t *crd_len_out)
{
    BYTE *p1_slab = (BYTE *)malloc(out_len + 2u);
    BYTE *p2_slab = (BYTE *)malloc(tgt_len + 2u);
    if (!p1_slab || !p2_slab) {
        free(p1_slab);
        free(p2_slab);
        return NULL;
    }
    p1_slab[0] = 0xA1u; p1_slab[out_len + 1u] = 0xA1u;
    p2_slab[0] = 0xB2u; p2_slab[tgt_len + 1u] = 0xB2u;
    memcpy(p1_slab + 1u, out_prof, out_len);
    memcpy(p2_slab + 1u, tgt_prof, tgt_len);

    BYTE meta[12];
    memset(meta, 0xEE, sizeof(meta));
    DWORD *sz_ptr = (DWORD *)(void *)(meta + 1u);
    BOOL *bin_ptr = (BOOL *)(void *)(meta + 5u);
    wr_le32_unaligned(meta + 1u, 0u);
    wr_le32_unaligned(meta + 5u, allow_binary ? 5u : 0u);

    SetLastError(0x13572468u);
    BOOL ok1 = fn(p1_slab + 1u, p2_slab + 1u, intent, NULL, sz_ptr, bin_ptr);
    DWORD err1 = GetLastError();
    uint32_t required = rd_le32_unaligned(meta + 1u);
    uint32_t norm_bin = rd_le32_unaligned(meta + 5u);
    if (!ok1 || err1 != 0x13572468u || required < 1024u || norm_bin != (allow_binary ? 1u : 0u)) {
        free(p1_slab);
        free(p2_slab);
        return NULL;
    }

    BYTE *out_slab = (BYTE *)malloc((size_t)required + 2u);
    if (!out_slab) {
        free(p1_slab);
        free(p2_slab);
        return NULL;
    }
    memset(out_slab, 0xCC, (size_t)required + 2u);
    wr_le32_unaligned(meta + 1u, required - 1u);
    BOOL ok_short = fn(p1_slab + 1u, p2_slab + 1u, intent, out_slab + 1u, sz_ptr, bin_ptr);
    DWORD err_short = GetLastError();
    int untouched = 1;
    for (size_t i = 0; i < (size_t)required + 2u; ++i) {
        if (out_slab[i] != 0xCCu) { untouched = 0; break; }
    }
    if (ok_short || err_short != ERR_INSUFFICIENT_BUF_ || rd_le32_unaligned(meta + 1u) != required || !untouched) {
        free(out_slab);
        free(p1_slab);
        free(p2_slab);
        return NULL;
    }

    SetLastError(0x24681357u);
    BOOL ok2 = fn(p1_slab + 1u, p2_slab + 1u, intent, out_slab + 1u, sz_ptr, bin_ptr);
    DWORD err2 = GetLastError();
    if (!ok2 || err2 != 0x24681357u
        || rd_le32_unaligned(meta + 1u) != required
        || rd_le32_unaligned(meta + 5u) != (allow_binary ? 1u : 0u)
        || meta[0] != 0xEEu || meta[9] != 0xEEu || meta[10] != 0xEEu || meta[11] != 0xEEu
        || out_slab[0] != 0xCCu || out_slab[(size_t)required + 1u] != 0xCCu) {
        free(out_slab);
        free(p1_slab);
        free(p2_slab);
        return NULL;
    }

    BYTE *ret = (BYTE *)malloc((size_t)required + 1u);
    if (ret) {
        memcpy(ret, out_slab + 1u, required);
        ret[required] = 0u;
        *crd_len_out = required;
    }
    free(out_slab);
    free(p1_slab);
    free(p2_slab);
    return ret;
}

int main(void) {
    HMODULE mscms = LoadLibraryA("mscms.dll");
    CHECK(mscms != NULL);
    GET(mscms, PFN_InternalGetPS2PreviewCRD, InternalGetPS2PreviewCRD);

    size_t rgb22_len = 0u, lin_len = 0u, gray_len = 0u, warm_len = 0u, cmyk_len = 0u;
    BYTE *rgb22 = build_rgb_gamma_profile(0x0233u, &rgb22_len); // gamma ~2.2
    BYTE *rgblin = build_rgb_gamma_profile(0x0100u, &lin_len);  // gamma 1.0 (linear)
    BYTE *gray = build_gray_profile(0x0200u, 0x0000F6D6u, 0x00010000u, 0x0000D32Du, &gray_len);
    BYTE *warm = build_gray_profile(0x0100u, 0x0000E666u, 0x00010000u, 0x00008CCCu, &warm_len);
    CHECK(rgb22 && rgblin && gray && warm);

    // 1. Positive: ASCII vs Binary parity, PS2 CRD headers/footers, unaligned I/O, gamma math.
    size_t crd_a_len = 0u, crd_b_len = 0u, crd_l_len = 0u;
    BYTE *crd_a = run_preview_unaligned(pInternalGetPS2PreviewCRD, rgb22, rgb22_len, rgb22, rgb22_len, 1u, FALSE, &crd_a_len);
    BYTE *crd_b = run_preview_unaligned(pInternalGetPS2PreviewCRD, rgb22, rgb22_len, rgb22, rgb22_len, 1u, TRUE, &crd_b_len);
    CHECK(crd_a != NULL && crd_b != NULL);
    CHECK(crd_b_len < crd_a_len);
    CHECK(find_sub(crd_a, crd_a_len, "%** CRD Begin ") != NULL);
    CHECK(find_sub(crd_a, crd_a_len, "/ColorRenderingType 1 ") != NULL);
    CHECK(find_sub(crd_a, crd_a_len, "/RenderingIntent /RelativeColorimetric") != NULL);
    CHECK(find_sub(crd_a, crd_a_len, "%** CRD End ") != NULL);

    size_t na = 0u, cha = 0u, lena = 0u, nb = 0u, chb = 0u, lenb = 0u;
    BYTE *lata = NULL, *latb = NULL;
    CHECK(parse_render_table_lattice(crd_a, crd_a_len, 0, &na, &cha, &lata, &lena));
    CHECK(parse_render_table_lattice(crd_b, crd_b_len, 1, &nb, &chb, &latb, &lenb));
    CHECK(na == 16u && cha == 3u && nb == 16u && chb == 3u && lena == lenb);
    CHECK(memcmp(lata, latb, lena) == 0);

    // Black (0,0,0) == [0,0,0], White (15,15,15) == [255,255,255], Mid (8,8,8) ~= 191 (gamma 2.2).
    const BYTE *blk = lata;
    const BYTE *wht = lata + ((15u * 16u + 15u) * 16u + 15u) * 3u;
    const BYTE *mid = lata + ((8u * 16u + 8u) * 16u + 8u) * 3u;
    CHECK(blk[0] == 0u && blk[1] == 0u && blk[2] == 0u);
    CHECK(wht[0] == 255u && wht[1] == 255u && wht[2] == 255u);
    CHECK(mid[0] >= 188u && mid[0] <= 194u && mid[0] == mid[1] && mid[1] == mid[2]);

    // Proofing rgb22 on linear output shifts mid-gray to ~136 (8/15 * 255).
    BYTE *crd_l = run_preview_unaligned(pInternalGetPS2PreviewCRD, rgblin, lin_len, rgb22, rgb22_len, 1u, FALSE, &crd_l_len);
    CHECK(crd_l != NULL);
    size_t nl = 0u, chl = 0u, lenl = 0u;
    BYTE *latl = NULL;
    CHECK(parse_render_table_lattice(crd_l, crd_l_len, 0, &nl, &chl, &latl, &lenl));
    const BYTE *mid_l = latl + ((8u * 16u + 8u) * 16u + 8u) * 3u;
    CHECK(mid_l[0] >= 135u && mid_l[0] <= 137u && mid_l[0] != mid[0]);

    free(lata); free(latb); free(latl);
    free(crd_a); free(crd_b); free(crd_l);

    // 2. Positive: Asymmetry (rgb, gray) vs (gray, rgb).
    size_t rg_len = 0u, gr_len = 0u;
    BYTE *crd_rg = run_preview_unaligned(pInternalGetPS2PreviewCRD, rgb22, rgb22_len, gray, gray_len, 0u, FALSE, &rg_len);
    BYTE *crd_gr = run_preview_unaligned(pInternalGetPS2PreviewCRD, gray, gray_len, rgb22, rgb22_len, 0u, FALSE, &gr_len);
    CHECK(crd_rg != NULL && crd_gr != NULL);
    CHECK(find_sub(crd_rg, rg_len, "/RenderingIntent /Perceptual") != NULL);
    size_t nrg = 0u, chrg = 0u, lenrg = 0u, ngr = 0u, chgr = 0u, lengr = 0u;
    BYTE *latrg = NULL, *latgr = NULL;
    CHECK(parse_render_table_lattice(crd_rg, rg_len, 0, &nrg, &chrg, &latrg, &lenrg));
    CHECK(parse_render_table_lattice(crd_gr, gr_len, 0, &ngr, &chgr, &latgr, &lengr));
    CHECK(nrg == 16u && chrg == 3u && ngr == 16u && chgr == 1u);
    const BYTE *pure_x = latrg + ((15u * 16u + 0u) * 16u + 0u) * 3u;
    const BYTE *pure_y = latrg + ((0u * 16u + 15u) * 16u + 0u) * 3u;
    CHECK(pure_x[0] == 0u && pure_x[1] == 0u && pure_x[2] == 0u);
    CHECK(pure_y[0] == 255u && pure_y[1] == 255u && pure_y[2] == 255u);
    free(latrg); free(latgr); free(crd_rg); free(crd_gr);

    // 3. Positive: 4-channel CMYK mft1 LUT with per-intent B2A0 vs B2A1.
    const BYTE fill_a2b[3] = { 64u, 64u, 64u };
    const BYTE fill_b2a0[4] = { 10u, 20u, 30u, 40u };
    const BYTE fill_b2a1[4] = { 200u, 150u, 100u, 50u };
    uint32_t a2b_sz = 0u, b2a0_sz = 0u, b2a1_sz = 0u;
    BYTE *m_a2b = make_mft1_const(4u, 3u, 2u, fill_a2b, &a2b_sz);
    BYTE *m_b2a0 = make_mft1_const(3u, 4u, 2u, fill_b2a0, &b2a0_sz);
    BYTE *m_b2a1 = make_mft1_const(3u, 4u, 2u, fill_b2a1, &b2a1_sz);
    CHECK(m_a2b && m_b2a0 && m_b2a1);
    IccTagSpec cmyk_tags[3] = {
        { tag4('A', '2', 'B', '0'), m_a2b, a2b_sz },
        { tag4('B', '2', 'A', '0'), m_b2a0, b2a0_sz },
        { tag4('B', '2', 'A', '1'), m_b2a1, b2a1_sz },
    };
    BYTE *cmyk = build_icc_profile(tag4('C', 'M', 'Y', 'K'), tag4('X', 'Y', 'Z', ' '), cmyk_tags, 3u, &cmyk_len);
    CHECK(cmyk != NULL);
    free(m_a2b); free(m_b2a0); free(m_b2a1);

    size_t c0_len = 0u, c1_len = 0u;
    BYTE *crd_c0 = run_preview_unaligned(pInternalGetPS2PreviewCRD, cmyk, cmyk_len, rgb22, rgb22_len, 0u, TRUE, &c0_len);
    BYTE *crd_c1 = run_preview_unaligned(pInternalGetPS2PreviewCRD, cmyk, cmyk_len, rgb22, rgb22_len, 1u, TRUE, &c1_len);
    CHECK(crd_c0 != NULL && crd_c1 != NULL);
    size_t nc0 = 0u, chc0 = 0u, lenc0 = 0u, nc1 = 0u, chc1 = 0u, lenc1 = 0u;
    BYTE *latc0 = NULL, *latc1 = NULL;
    CHECK(parse_render_table_lattice(crd_c0, c0_len, 1, &nc0, &chc0, &latc0, &lenc0));
    CHECK(parse_render_table_lattice(crd_c1, c1_len, 1, &nc1, &chc1, &latc1, &lenc1));
    CHECK(nc0 == 16u && chc0 == 4u && nc1 == 16u && chc1 == 4u);
    const BYTE *c0_px = latc0 + ((8u * 16u + 8u) * 16u + 8u) * 4u;
    const BYTE *c1_px = latc1 + ((8u * 16u + 8u) * 16u + 8u) * 4u;
    CHECK(memcmp(c0_px, fill_b2a0, 4u) == 0);
    CHECK(memcmp(c1_px, fill_b2a1, 4u) == 0);
    free(latc0); free(latc1); free(crd_c0); free(crd_c1);

    // 4. Positive: AbsoluteColorimetric (intent 3) warm paper simulation.
    size_t abs_len = 0u;
    BYTE *crd_abs = run_preview_unaligned(pInternalGetPS2PreviewCRD, rgb22, rgb22_len, warm, warm_len, 3u, FALSE, &abs_len);
    CHECK(crd_abs != NULL);
    CHECK(find_sub(crd_abs, abs_len, "/RenderingIntent /AbsoluteColorimetric") != NULL);
    CHECK(find_sub(crd_abs, abs_len, "/TransformPQR [{ 5 1 roll") != NULL);
    size_t nabs = 0u, chabs = 0u, lenabs = 0u;
    BYTE *latabs = NULL;
    CHECK(parse_render_table_lattice(crd_abs, abs_len, 0, &nabs, &chabs, &latabs, &lenabs));
    const BYTE *abs_wht = latabs + ((15u * 16u + 15u) * 16u + 15u) * 3u;
    CHECK(abs_wht[0] > 235u && abs_wht[1] > 235u && abs_wht[2] < 225u);
    free(latabs); free(crd_abs);

    // 5. Negative: invalid arguments, corrupt profiles, unwritable / straddling pages.
    DWORD sz = 0x11223344u;
    BOOL bin = (BOOL)0x55667788u;
    CHECK(!pInternalGetPS2PreviewCRD(NULL, rgb22, 0u, NULL, &sz, &bin) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, NULL, 0u, NULL, &sz, &bin) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 4u, NULL, &sz, &bin) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, NULL, &bin) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, &sz, NULL) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(sz == 0x11223344u && bin == (BOOL)0x55667788u);

    BYTE *bad_icc = (BYTE *)malloc(rgb22_len);
    CHECK(bad_icc != NULL);
    memcpy(bad_icc, rgb22, rgb22_len);
    bad_icc[36] = 'X';
    CHECK(!pInternalGetPS2PreviewCRD(bad_icc, rgb22, 0u, NULL, &sz, &bin) && GetLastError() == ERR_INVALID_PROFILE_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, bad_icc, 0u, NULL, &sz, &bin) && GetLastError() == ERR_INVALID_PROFILE_);
    CHECK(sz == 0x11223344u && bin == (BOOL)0x55667788u);
    free(bad_icc);

    BYTE *tiny = (BYTE *)HeapAlloc(GetProcessHeap(), 0u, 3u);
    CHECK(tiny != NULL);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, (DWORD *)(void *)tiny, &bin) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, &sz, (BOOL *)(void *)tiny) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(HeapFree(GetProcessHeap(), 0u, tiny));

    DWORD need = 0u;
    BOOL bin_flag = TRUE;
    CHECK(pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, &need, &bin_flag) && need > 1024u);

    const size_t span = 0x20000u;
    const size_t half = 0x10000u;
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + half, half, PAGE_READONLY, &old_prot));

    DWORD cap = need;
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, pages + half, &cap, &bin_flag) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, pages + half - 64u, &cap, &bin_flag) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, (DWORD *)(void *)(pages + half), &bin_flag) && GetLastError() == ERR_INVALID_PARAM_);
    CHECK(!pInternalGetPS2PreviewCRD(rgb22, rgb22, 0u, NULL, &cap, (BOOL *)(void *)(pages + half)) && GetLastError() == ERR_INVALID_PARAM_);

    CHECK(VirtualProtect(pages + half, half, PAGE_NOACCESS, &old_prot));
    BYTE *straddle = pages + half - 160u;
    memcpy(straddle, rgb22, 160u);
    CHECK(!pInternalGetPS2PreviewCRD(straddle, rgb22, 0u, NULL, &cap, &bin_flag) && GetLastError() == ERR_INVALID_PROFILE_);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));

    free(cmyk);
    free(warm);
    free(gray);
    free(rgblin);
    free(rgb22);
    CHECK(FreeLibrary(mscms));
    puts("PASS zero_colors187");
    return 0;
}
