#include "vdsp_fft.h"

#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __APPLE__

#include <Accelerate/Accelerate.h>
#include <stdatomic.h>

enum {
    ASPF_VDSP_MIN_LOG2 = 1U,
    ASPF_VDSP_MAX_LOG2 = 20U
};

/*
 * Process-lifetime cache of immutable FFTSetup objects indexed by log2_n
 * (1..=20, max N = 1,048,576). Fast path is a single acquire load (lock-free
 * on the audio thread). On a miss, the winning thread publishes via CAS and
 * any losing thread destroys its duplicate immediately.
 */
static _Atomic(FFTSetup) g_setups[21];

static FFTSetup aspf_vdsp_get_setup(uint32_t log2_n) {
    if (log2_n < ASPF_VDSP_MIN_LOG2 || log2_n > ASPF_VDSP_MAX_LOG2) {
        return NULL;
    }
    FFTSetup cached = atomic_load_explicit(&g_setups[log2_n], memory_order_acquire);
    if (cached != NULL) {
        return cached;
    }
    FFTSetup mine = vDSP_create_fftsetup((vDSP_Length)log2_n, (FFTRadix)kFFTRadix2);
    if (mine == NULL) {
        return NULL;
    }
    FFTSetup expected = NULL;
    if (atomic_compare_exchange_strong_explicit(
            &g_setups[log2_n],
            &expected,
            mine,
            memory_order_acq_rel,
            memory_order_acquire)) {
        return mine;
    }
    vDSP_destroy_fftsetup(mine);
    return expected;
}

int32_t aspf_vdsp_available(void) {
    return 1;
}

int32_t aspf_vdsp_fft_complex(
    uint32_t log2_n,
    int32_t inverse,
    float *interleaved_ri,
    uint64_t complex_len,
    float *scratch_re,
    float *scratch_im,
    uint64_t scratch_len) {
    if (log2_n < ASPF_VDSP_MIN_LOG2 || log2_n > ASPF_VDSP_MAX_LOG2) {
        return -1;
    }
    uint64_t n = 1ULL << log2_n;
    if (complex_len < n || scratch_len < n) {
        return -1;
    }
    if (interleaved_ri == NULL || scratch_re == NULL || scratch_im == NULL) {
        return -1;
    }
    if (scratch_re == scratch_im || interleaved_ri == scratch_re || interleaved_ri == scratch_im) {
        return -1;
    }
    FFTSetup setup = aspf_vdsp_get_setup(log2_n);
    if (setup == NULL) {
        return -1;
    }
    DSPSplitComplex split;
    split.realp = scratch_re;
    split.imagp = scratch_im;
    FFTDirection dir = (inverse != 0) ? (FFTDirection)kFFTDirection_Inverse : (FFTDirection)kFFTDirection_Forward;
    vDSP_ctoz((const DSPComplex *)interleaved_ri, 2, &split, 1, (vDSP_Length)n);
    vDSP_fft_zip(setup, &split, 1, (vDSP_Length)log2_n, dir);
    if (inverse != 0) {
        float scale = 1.0f / (float)n;
        vDSP_vsmul(scratch_re, 1, &scale, scratch_re, 1, (vDSP_Length)n);
        vDSP_vsmul(scratch_im, 1, &scale, scratch_im, 1, (vDSP_Length)n);
    }
    vDSP_ztoc(&split, 1, (DSPComplex *)interleaved_ri, 2, (vDSP_Length)n);
    return 0;
}

int32_t aspf_vdsp_fft_real_fwd(
    uint32_t log2_n,
    const float *time_in,
    uint64_t time_len,
    float *dst_re,
    float *dst_im,
    uint64_t half_len) {
    if (log2_n < ASPF_VDSP_MIN_LOG2 || log2_n > ASPF_VDSP_MAX_LOG2) {
        return -1;
    }
    uint64_t n = 1ULL << log2_n;
    uint64_t nyq = n >> 1;
    if (time_len > n || half_len < nyq) {
        return -1;
    }
    if ((time_len > 0ULL && time_in == NULL) || dst_re == NULL || dst_im == NULL || dst_re == dst_im) {
        return -1;
    }
    FFTSetup setup = aspf_vdsp_get_setup(log2_n);
    if (setup == NULL) {
        return -1;
    }
    DSPSplitComplex split;
    split.realp = dst_re;
    split.imagp = dst_im;
    uint64_t pairs = time_len >> 1;
    if (pairs > 0ULL) {
        vDSP_ctoz((const DSPComplex *)time_in, 2, &split, 1, (vDSP_Length)pairs);
    }
    uint64_t filled = pairs;
    if ((time_len & 1ULL) != 0ULL) {
        dst_re[filled] = time_in[time_len - 1ULL];
        dst_im[filled] = 0.0f;
        filled += 1ULL;
    }
    if (filled < nyq) {
        size_t zero_bytes = (size_t)(nyq - filled) * sizeof(float);
        memset(dst_re + filled, 0, zero_bytes);
        memset(dst_im + filled, 0, zero_bytes);
    }
    vDSP_fft_zrip(setup, &split, 1, (vDSP_Length)log2_n, (FFTDirection)kFFTDirection_Forward);
    return 0;
}

int32_t aspf_vdsp_fft_real_inv(
    uint32_t log2_n,
    float *spec_re,
    float *spec_im,
    uint64_t half_len,
    float *dst_real,
    uint64_t dst_len,
    uint64_t scale_len,
    float scale) {
    if (log2_n < ASPF_VDSP_MIN_LOG2 || log2_n > ASPF_VDSP_MAX_LOG2) {
        return -1;
    }
    uint64_t n = 1ULL << log2_n;
    uint64_t nyq = n >> 1;
    if (half_len < nyq || dst_len < n || scale_len > n || scale_len > dst_len) {
        return -1;
    }
    if (spec_re == NULL || spec_im == NULL || dst_real == NULL) {
        return -1;
    }
    if (spec_re == spec_im || dst_real == spec_re || dst_real == spec_im) {
        return -1;
    }
    FFTSetup setup = aspf_vdsp_get_setup(log2_n);
    if (setup == NULL) {
        return -1;
    }
    DSPSplitComplex split;
    split.realp = spec_re;
    split.imagp = spec_im;
    vDSP_fft_zrip(setup, &split, 1, (vDSP_Length)log2_n, (FFTDirection)kFFTDirection_Inverse);
    vDSP_ztoc(&split, 1, (DSPComplex *)dst_real, 2, (vDSP_Length)nyq);
    if (scale_len > 0ULL) {
        vDSP_vsmul(dst_real, 1, &scale, dst_real, 1, (vDSP_Length)scale_len);
    }
    return 0;
}

int32_t aspf_vdsp_zvma(
    const float *a_re,
    const float *a_im,
    const float *b_re,
    const float *b_im,
    float *acc_re,
    float *acc_im,
    uint64_t len) {
    if (len == 0ULL) {
        return 0;
    }
    if (len > (uint64_t)ULONG_MAX || len > (uint64_t)SIZE_MAX / sizeof(float)) {
        return -1;
    }
    if (a_re == NULL || a_im == NULL || b_re == NULL || b_im == NULL || acc_re == NULL || acc_im == NULL) {
        return -1;
    }
    /* vDSP_zvma treats A and B as read-only despite DSPSplitComplex lacking const. */
    DSPSplitComplex a;
    DSPSplitComplex b;
    DSPSplitComplex c;
    a.realp = (float *)(uintptr_t)a_re;
    a.imagp = (float *)(uintptr_t)a_im;
    b.realp = (float *)(uintptr_t)b_re;
    b.imagp = (float *)(uintptr_t)b_im;
    c.realp = acc_re;
    c.imagp = acc_im;
    vDSP_zvma(&a, 1, &b, 1, &c, 1, &c, 1, (vDSP_Length)len);
    return 0;
}

#else

int32_t aspf_vdsp_available(void) {
    return 0;
}

int32_t aspf_vdsp_fft_complex(
    uint32_t log2_n,
    int32_t inverse,
    float *interleaved_ri,
    uint64_t complex_len,
    float *scratch_re,
    float *scratch_im,
    uint64_t scratch_len) {
    (void)log2_n;
    (void)inverse;
    (void)interleaved_ri;
    (void)complex_len;
    (void)scratch_re;
    (void)scratch_im;
    (void)scratch_len;
    return -1;
}

int32_t aspf_vdsp_fft_real_fwd(
    uint32_t log2_n,
    const float *time_in,
    uint64_t time_len,
    float *dst_re,
    float *dst_im,
    uint64_t half_len) {
    (void)log2_n;
    (void)time_in;
    (void)time_len;
    (void)dst_re;
    (void)dst_im;
    (void)half_len;
    return -1;
}

int32_t aspf_vdsp_fft_real_inv(
    uint32_t log2_n,
    float *spec_re,
    float *spec_im,
    uint64_t half_len,
    float *dst_real,
    uint64_t dst_len,
    uint64_t scale_len,
    float scale) {
    (void)log2_n;
    (void)spec_re;
    (void)spec_im;
    (void)half_len;
    (void)dst_real;
    (void)dst_len;
    (void)scale_len;
    (void)scale;
    return -1;
}

int32_t aspf_vdsp_zvma(
    const float *a_re,
    const float *a_im,
    const float *b_re,
    const float *b_im,
    float *acc_re,
    float *acc_im,
    uint64_t len) {
    (void)a_re;
    (void)a_im;
    (void)b_re;
    (void)b_im;
    (void)acc_re;
    (void)acc_im;
    (void)len;
    return -1;
}

#endif
