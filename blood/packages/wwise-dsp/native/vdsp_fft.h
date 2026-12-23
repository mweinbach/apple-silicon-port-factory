#ifndef ASPF_WWISE_DSP_VDSP_FFT_H
#define ASPF_WWISE_DSP_VDSP_FFT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Returns 1 when Apple Accelerate vDSP FFT acceleration is compiled in, else 0. */
int32_t aspf_vdsp_available(void);

/*
 * In-place interleaved complex radix-2 FFT of length N = 1 << log2_n
 * (log2_n in 1..=20). Forward is unscaled (factor 1); inverse scales by 1/N.
 * `interleaved_ri` holds at least `complex_len` (re, im) pairs with
 * `complex_len >= N`. `scratch_re` and `scratch_im` hold at least `scratch_len`
 * floats with `scratch_len >= N`. Returns 0 on success, -1 on error/unavailable.
 */
int32_t aspf_vdsp_fft_complex(
    uint32_t log2_n,
    int32_t inverse,
    float *interleaved_ri,
    uint64_t complex_len,
    float *scratch_re,
    float *scratch_im,
    uint64_t scratch_len);

/*
 * Zero-padded real-to-complex forward FFT of length N = 1 << log2_n
 * (log2_n in 1..=20) using vDSP packed split-complex layout:
 * bin 0 stores (Re(DC), Re(Nyquist)), bins 1..N/2-1 store complex pairs.
 * Note: vDSP_fft_zrip forward scales by 2 relative to the unscaled DFT.
 * Requires `time_len <= N` and `half_len >= N/2`. Returns 0 on success, -1 else.
 */
int32_t aspf_vdsp_fft_real_fwd(
    uint32_t log2_n,
    const float *time_in,
    uint64_t time_len,
    float *dst_re,
    float *dst_im,
    uint64_t half_len);

/*
 * Packed split-complex to real inverse FFT of length N = 1 << log2_n
 * (log2_n in 1..=20), overwriting `spec_re`/`spec_im`, unpacking N floats into
 * `dst_real`, and scaling `dst_real[0..scale_len]` by `scale`.
 * Note: vDSP_fft_zrip inverse is unscaled (factor 1), so pass `0.5f / N` when
 * paired with `aspf_vdsp_fft_real_fwd`.
 * Requires `half_len >= N/2`, `dst_len >= N`, and `scale_len <= N`.
 * Returns 0 on success, -1 on error/unavailable.
 */
int32_t aspf_vdsp_fft_real_inv(
    uint32_t log2_n,
    float *spec_re,
    float *spec_im,
    uint64_t half_len,
    float *dst_real,
    uint64_t dst_len,
    uint64_t scale_len,
    float scale);

/*
 * Split-complex multiply-accumulate: acc[i] += a[i] * b[i] for i in 0..len.
 * On Apple, `len == 0` returns 0 without dereferencing any pointer.
 * Returns 0 on success, -1 on error/unavailable.
 */
int32_t aspf_vdsp_zvma(
    const float *a_re,
    const float *a_im,
    const float *b_re,
    const float *b_im,
    float *acc_re,
    float *acc_im,
    uint64_t len);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WWISE_DSP_VDSP_FFT_H */
