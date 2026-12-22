//! Wwise Convolution Reverb preprocessed IR media parser (`00 04 02 00` / `00 04 00 00` and
//! `RIFF`/`WAVE`) and partitioned overlap-add FFT convolution engine.
//!
//! Format verified from `AkConvolutionReverbFX::Init` (`0x1414ef170`),
//! `CAkHalfPrecisionConvolutionEngine::Init` / `Execute` (`0x1414f3480` / `0x1414f2f90`),
//! `CAkPartitionedConvolutionEngine::Init` / `Execute` (`0x1414f2a10` / `0x1414f2570`), and the
//! bfloat16 pack/MAC kernels (`0x1414f6c50` / `0x1414f69e0`):
//!
//! ```text
//! Offset  Size  Type   Field
//! 0x00    2     u16    uBlockLength (e.g. 0x0400 = 1024 samples per partition)
//! 0x02    2     u16    uMediaType (0 = Float32 partitioned FFT, 2 = BFloat16 half-precision FFT)
//! 0x04    4     u32    uFFTLength (power of two, 2 * uBlockLength, e.g. 2048)
//! 0x08    4     u32    uSampleRate (e.g. 48000 Hz)
//! 0x0c    4     u32    uChannelConfig (AkChannelConfig; low byte = channel count)
//! 0x10    4     u32    uOrigPartitions / flags
//! 0x14    4     f32    fIrDurationOrMetric
//! 0x18    4     f32    fIrLevelDb (authoring normalization metadata; already baked into bins)
//! 0x1c    4     u32    uNumPartitions (> 0)
//! 0x20    4     u32    uChannelStrideBins (total complex bins stored per channel = sum(part_bins))
//! 0x24    2     u16    uMaxBinsPerPartition (typically uFFTLength / 2, e.g. 1024)
//! 0x26    10    bytes  reserved
//! 0x30    2*P   u16[]  per-partition stored complex bin counts (high-freq tail truncation)
//! align16(...)         channel 0..C partitioned FFT spectra, each channel occupying
//!                      uChannelStrideBins * (4 for BFloat16, 8 for Float32) bytes:
//!                      - BFloat16 (type 2): per bin `(re_bf16: u16, im_bf16: u16)`, unpacked via
//!                        `f32::from_bits((bits as u32) << 16)` (upper 16 bits of IEEE-754 f32).
//!                      - Float32  (type 0): per bin `(re: f32, im: f32)`.
//! ```
//!
//! Each partition spectrum is the standard unscaled forward real-to-complex DFT
//! `H[k] = sum_{n=0}^{B-1} h[n] * exp(-j * 2*pi*k*n / N)` of the zero-padded `B`-sample
//! time-domain IR slice (`N = uFFTLength = 2 * B`), convolved via overlap-add with `1/N` IFFT.

#[cfg(any(not(target_vendor = "apple"), test))]
use std::f32::consts::PI;

#[cfg(target_vendor = "apple")]
mod vdsp {
    use super::Complex32;
    use std::collections::HashMap;
    use std::ffi::{c_int, c_ulong};
    use std::fmt;
    use std::sync::{Arc, Mutex, OnceLock};

    pub(super) type VdspLength = c_ulong;
    #[cfg(all(target_arch = "aarch64", not(target_pointer_width = "64")))]
    pub(super) type VdspStride = std::ffi::c_longlong;
    #[cfg(not(all(target_arch = "aarch64", not(target_pointer_width = "64"))))]
    pub(super) type VdspStride = std::ffi::c_long;
    pub(super) type FftDirection = c_int;
    pub(super) type FftRadix = c_int;

    pub(super) const FFT_FORWARD: FftDirection = 1;
    pub(super) const FFT_INVERSE: FftDirection = -1;
    pub(super) const FFT_RADIX2: FftRadix = 0;

    #[repr(C)]
    pub(super) struct OpaqueFftSetup {
        _private: [u8; 0],
    }

    pub(super) type FftSetup = *mut OpaqueFftSetup;

    #[repr(C)]
    pub(super) struct DspComplex {
        pub(super) real: f32,
        pub(super) imag: f32,
    }

    const _: () = {
        assert!(std::mem::size_of::<Complex32>() == std::mem::size_of::<DspComplex>());
        assert!(std::mem::align_of::<Complex32>() == std::mem::align_of::<DspComplex>());
    };

    #[repr(C)]
    pub(super) struct DspSplitComplex {
        pub(super) realp: *mut f32,
        pub(super) imagp: *mut f32,
    }

    #[link(name = "Accelerate", kind = "framework")]
    extern "C" {
        fn vDSP_create_fftsetup(log2n: VdspLength, radix: FftRadix) -> FftSetup;
        fn vDSP_destroy_fftsetup(setup: FftSetup);
        fn vDSP_ctoz(
            c: *const DspComplex,
            ic: VdspStride,
            z: *const DspSplitComplex,
            iz: VdspStride,
            n: VdspLength,
        );
        fn vDSP_ztoc(
            z: *const DspSplitComplex,
            iz: VdspStride,
            c: *mut DspComplex,
            ic: VdspStride,
            n: VdspLength,
        );
        fn vDSP_fft_zip(
            setup: FftSetup,
            c: *const DspSplitComplex,
            ic: VdspStride,
            log2n: VdspLength,
            direction: FftDirection,
        );
        fn vDSP_fft_zrip(
            setup: FftSetup,
            c: *const DspSplitComplex,
            ic: VdspStride,
            log2n: VdspLength,
            direction: FftDirection,
        );
        fn vDSP_zvma(
            a: *const DspSplitComplex,
            ia: VdspStride,
            b: *const DspSplitComplex,
            ib: VdspStride,
            c: *const DspSplitComplex,
            ic: VdspStride,
            d: *const DspSplitComplex,
            id: VdspStride,
            n: VdspLength,
        );
        fn vDSP_vsmul(
            a: *const f32,
            ia: VdspStride,
            b: *const f32,
            c: *mut f32,
            ic: VdspStride,
            n: VdspLength,
        );
    }

    /// Read-only, thread-safe wrapper around Apple's `FFTSetup` with `Drop` cleanup.
    pub(super) struct VdspFftSetup {
        raw: FftSetup,
        log2_n: u32,
    }

    // Apple's Accelerate documentation guarantees `FFTSetup` is immutable after creation and
    // safe to share concurrently across threads.
    unsafe impl Send for VdspFftSetup {}
    unsafe impl Sync for VdspFftSetup {}

    impl fmt::Debug for VdspFftSetup {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("VdspFftSetup")
                .field("log2_n", &self.log2_n)
                .finish()
        }
    }

    impl Drop for VdspFftSetup {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                unsafe { vDSP_destroy_fftsetup(self.raw) };
            }
        }
    }

    impl VdspFftSetup {
        pub(super) fn new(log2_n: u32) -> Self {
            let raw = unsafe { vDSP_create_fftsetup(log2_n as VdspLength, FFT_RADIX2) };
            assert!(!raw.is_null(), "vDSP_create_fftsetup failed for log2_n={log2_n}");
            Self { raw, log2_n }
        }
    }

    pub(super) fn cached_setup(log2_n: u32) -> Arc<VdspFftSetup> {
        static CACHE: OnceLock<Mutex<HashMap<u32, Arc<VdspFftSetup>>>> = OnceLock::new();
        let mut map = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap();
        map.entry(log2_n)
            .or_insert_with(|| Arc::new(VdspFftSetup::new(log2_n)))
            .clone()
    }

    /// Complex in-place FFT via `vDSP_fft_zip`.
    /// Note: despite the `1/N` comment in newer `vDSP.h` headers, `vDSP_fft_zip` is unscaled
    /// (factor `1`) in both directions, so `inverse` scales by `1/N` explicitly.
    pub(super) fn fft_complex_inplace(setup: &VdspFftSetup, data: &mut [Complex32], log2_n: u32, inverse: bool) {
        let n = 1usize << log2_n;
        debug_assert_eq!(data.len(), n);
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        let split = DspSplitComplex {
            realp: re.as_mut_ptr(),
            imagp: im.as_mut_ptr(),
        };
        let dir = if inverse { FFT_INVERSE } else { FFT_FORWARD };
        unsafe {
            // `vDSP_ctoz`/`vDSP_ztoc` strides on interleaved complex data are in scalar floats (2 = contiguous).
            vDSP_ctoz(
                data.as_ptr().cast::<DspComplex>(),
                2,
                &split,
                1,
                n as VdspLength,
            );
            vDSP_fft_zip(setup.raw, &split, 1, log2_n as VdspLength, dir);
            if inverse {
                let scale = 1.0f32 / (n as f32);
                vDSP_vsmul(re.as_ptr(), 1, &scale, re.as_mut_ptr(), 1, n as VdspLength);
                vDSP_vsmul(im.as_ptr(), 1, &scale, im.as_mut_ptr(), 1, n as VdspLength);
            }
            vDSP_ztoc(
                &split,
                1,
                data.as_mut_ptr().cast::<DspComplex>(),
                2,
                n as VdspLength,
            );
        }
    }

    /// Zero-padded real-to-complex forward FFT via `vDSP_fft_zrip` into packed split-complex form
    /// (`(Re(DC), Re(Nyquist))` at bin 0, bins `1..N/2` at `1..N/2`).
    /// Note: `vDSP_fft_zrip` forward applies an extra factor of `2`; callers fold the matching
    /// `0.5` factor into `fft_real_packed_inverse`'s `scale` (`0.5 / N`).
    #[inline]
    pub(super) fn fft_real_packed_forward(
        setup: &VdspFftSetup,
        src_real: &[f32],
        dst_re: &mut [f32],
        dst_im: &mut [f32],
        log2_n: u32,
    ) {
        let nyq = 1usize << (log2_n - 1);
        let b = src_real.len();
        debug_assert!(b <= nyq * 2);
        debug_assert!(dst_re.len() >= nyq && dst_im.len() >= nyq);
        let pairs = b / 2;
        let split = DspSplitComplex {
            realp: dst_re.as_mut_ptr(),
            imagp: dst_im.as_mut_ptr(),
        };
        unsafe {
            if pairs > 0 {
                vDSP_ctoz(
                    src_real.as_ptr().cast::<DspComplex>(),
                    2,
                    &split,
                    1,
                    pairs as VdspLength,
                );
            }
            if b & 1 != 0 {
                dst_re[pairs] = src_real[b - 1];
                dst_im[pairs] = 0.0;
                if pairs + 1 < nyq {
                    dst_re[pairs + 1..nyq].fill(0.0);
                    dst_im[pairs + 1..nyq].fill(0.0);
                }
            } else if pairs < nyq {
                dst_re[pairs..nyq].fill(0.0);
                dst_im[pairs..nyq].fill(0.0);
            }
            vDSP_fft_zrip(setup.raw, &split, 1, log2_n as VdspLength, FFT_FORWARD);
        }
    }

    /// Packed split-complex to real inverse FFT via `vDSP_fft_zrip` (overwrites `spec_re`/`spec_im`),
    /// unpacking into `dst_real[0..N]` and scaling `dst_real[0..scale_len]` by `scale`.
    /// Note: `vDSP_fft_zrip` inverse is unscaled (factor `1`), so pass `0.5 / N` when paired with
    /// `fft_real_packed_forward` (which scales by `2`).
    #[inline]
    pub(super) fn fft_real_packed_inverse(
        setup: &VdspFftSetup,
        spec_re: &mut [f32],
        spec_im: &mut [f32],
        dst_real: &mut [f32],
        log2_n: u32,
        scale_len: usize,
        scale: f32,
    ) {
        let nyq = 1usize << (log2_n - 1);
        debug_assert!(spec_re.len() >= nyq && spec_im.len() >= nyq);
        debug_assert!(dst_real.len() >= nyq * 2);
        debug_assert!(scale_len <= dst_real.len());
        let split = DspSplitComplex {
            realp: spec_re.as_mut_ptr(),
            imagp: spec_im.as_mut_ptr(),
        };
        unsafe {
            vDSP_fft_zrip(setup.raw, &split, 1, log2_n as VdspLength, FFT_INVERSE);
            vDSP_ztoc(
                &split,
                1,
                dst_real.as_mut_ptr().cast::<DspComplex>(),
                2,
                nyq as VdspLength,
            );
            if scale_len > 0 {
                vDSP_vsmul(
                    dst_real.as_ptr(),
                    1,
                    &scale,
                    dst_real.as_mut_ptr(),
                    1,
                    scale_len as VdspLength,
                );
            }
        }
    }

    /// Complex multiply-accumulate `acc += x * h` via `vDSP_zvma` (`D = A * B + C`, in-place on `C`).
    #[inline]
    pub(super) fn complex_mac_slice(
        xr: &[f32],
        xi: &[f32],
        hr: &[f32],
        hi: &[f32],
        acc_re: &mut [f32],
        acc_im: &mut [f32],
    ) {
        let len = xr.len();
        if len == 0 {
            return;
        }
        assert!(
            xi.len() >= len
                && hr.len() >= len
                && hi.len() >= len
                && acc_re.len() >= len
                && acc_im.len() >= len
        );
        // `vDSP_zvma` treats A and B as read-only despite C `DSPSplitComplex` lacking `const`.
        let a = DspSplitComplex {
            realp: xr.as_ptr().cast_mut(),
            imagp: xi.as_ptr().cast_mut(),
        };
        let b = DspSplitComplex {
            realp: hr.as_ptr().cast_mut(),
            imagp: hi.as_ptr().cast_mut(),
        };
        let c = DspSplitComplex {
            realp: acc_re.as_mut_ptr(),
            imagp: acc_im.as_mut_ptr(),
        };
        unsafe {
            vDSP_zvma(&a, 1, &b, 1, &c, 1, &c, 1, len as VdspLength);
        }
    }
}

/// Header size of Wwise's preprocessed Convolution Reverb IR binary format.
pub const WWISE_IR_HEADER_SIZE: usize = 0x30;

/// Spectral bin storage precision inside a Wwise preprocessed IR blob (`uMediaType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrPrecision {
    /// `uMediaType == 0`: IEEE-754 `f32` complex pairs `(re, im)` (8 bytes/bin).
    Float32 = 0,
    /// `uMediaType == 2`: bfloat16 (`f32` upper 16 bits) complex pairs `(re, im)` (4 bytes/bin).
    BFloat16 = 2,
}

impl IrPrecision {
    pub fn from_media_type(media_type: u16) -> Option<Self> {
        match media_type {
            0 => Some(Self::Float32),
            2 => Some(Self::BFloat16),
            _ => None,
        }
    }

    pub fn bytes_per_bin(self) -> usize {
        match self {
            Self::Float32 => 8,
            Self::BFloat16 => 4,
        }
    }
}

#[inline]
pub fn bf16_to_f32(bits: u16) -> f32 {
    f32::from_bits((bits as u32) << 16)
}

#[inline]
pub fn f32_to_bf16(v: f32) -> u16 {
    (v.to_bits() >> 16) as u16
}

/// Complex number `(re, im)` used by the partitioned FFT convolver.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Complex32 {
    pub re: f32,
    pub im: f32,
}

impl Complex32 {
    #[inline]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }
}

/// Parsed impulse response ready for partitioned overlap-add FFT convolution.
#[derive(Debug, Clone)]
pub struct PreprocessedIr {
    pub block_length: usize,
    pub precision: IrPrecision,
    pub fft_length: usize,
    pub sample_rate: u32,
    pub channel_config: u32,
    pub num_channels: usize,
    pub orig_partitions: u32,
    pub ir_metric: f32,
    pub ir_level_db: f32,
    pub num_partitions: usize,
    pub channel_stride_bins: usize,
    pub max_bins_per_partition: usize,
    /// Number of stored complex frequency bins for each partition `0..num_partitions`.
    pub partition_bins: Vec<u16>,
    /// Partition start bin offset within each channel's flat spectrum buffer (`len == num_partitions`).
    pub partition_offsets: Vec<usize>,
    /// Decoded complex spectra per channel: `channels[ch][partition_offsets[p] + k]` for `k < partition_bins[p]`.
    pub channels: Vec<Vec<Complex32>>,
}

impl PreprocessedIr {
    /// Parse a Convolution Reverb IR asset from either:
    /// - Wwise's preprocessed partitioned FFT format (`00 04 02 00` bfloat16 or `00 04 00 00` float32), or
    /// - A standard `RIFF`/`WAVE` impulse response (PCM16, IEEE float32, WAVEFORMATEXTENSIBLE, or Wwise `.wem`).
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
            return Self::parse_riff_wave(bytes, 1024);
        }
        Self::parse_wwise_preprocessed(bytes)
    }

    /// Parse Wwise's 48-byte-header preprocessed Convolution Reverb IR media (`uMediaType` 0 or 2).
    pub fn parse_wwise_preprocessed(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() <= WWISE_IR_HEADER_SIZE {
            return Err(format!(
                "Wwise IR media too small ({} bytes, need > {})",
                bytes.len(),
                WWISE_IR_HEADER_SIZE
            ));
        }
        let u16_at = |off: usize| u16::from_le_bytes(bytes[off..off + 2].try_into().unwrap());
        let u32_at = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let f32_at = |off: usize| f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());

        let block_length = u16_at(0x00) as usize;
        let media_type = u16_at(0x02);
        let precision = IrPrecision::from_media_type(media_type)
            .ok_or_else(|| format!("unsupported Wwise IR media type {media_type}"))?;
        let fft_length = u32_at(0x04) as usize;
        let sample_rate = u32_at(0x08);
        let channel_config = u32_at(0x0c);
        let num_channels = (channel_config & 0xFF) as usize;
        let orig_partitions = u32_at(0x10);
        let ir_metric = f32_at(0x14);
        let ir_level_db = f32_at(0x18);
        let num_partitions = u32_at(0x1c) as usize;
        let channel_stride_bins = u32_at(0x20) as usize;
        let max_bins_per_partition = u16_at(0x24) as usize;

        if block_length == 0 || !block_length.is_power_of_two() {
            return Err(format!("invalid Wwise IR block_length {block_length}"));
        }
        if fft_length < block_length * 2 || !fft_length.is_power_of_two() || fft_length > 65_536 {
            return Err(format!(
                "invalid Wwise IR fft_length {fft_length} for block_length {block_length}"
            ));
        }
        if sample_rate == 0 {
            return Err("invalid Wwise IR sample_rate 0".into());
        }
        if num_channels == 0 || num_channels > 16 {
            return Err(format!("invalid Wwise IR channel count {num_channels} (cfg {channel_config:#x})"));
        }
        if num_partitions == 0 || num_partitions > 65_536 {
            return Err(format!("invalid Wwise IR num_partitions {num_partitions}"));
        }

        let table_bytes = num_partitions
            .checked_mul(2)
            .ok_or_else(|| "Wwise IR partition table overflow".to_string())?;
        let data_offset = WWISE_IR_HEADER_SIZE
            .checked_add((table_bytes + 15) & !15)
            .ok_or_else(|| "Wwise IR data offset overflow".to_string())?;
        if bytes.len() < data_offset {
            return Err(format!(
                "truncated Wwise IR partition table (len {}, need >= {})",
                bytes.len(),
                data_offset
            ));
        }

        let mut partition_bins = Vec::with_capacity(num_partitions);
        let mut partition_offsets = Vec::with_capacity(num_partitions);
        let mut total_bins = 0usize;
        let bin_cap = fft_length / 2 + 1;
        for p in 0..num_partitions {
            let nb = u16_at(WWISE_IR_HEADER_SIZE + p * 2);
            if (nb as usize) > bin_cap {
                return Err(format!(
                    "Wwise IR partition {p} bin count {nb} exceeds FFT half-spectrum {bin_cap}"
                ));
            }
            partition_offsets.push(total_bins);
            partition_bins.push(nb);
            total_bins = total_bins
                .checked_add(nb as usize)
                .ok_or_else(|| "Wwise IR bin count overflow".to_string())?;
        }
        if channel_stride_bins < total_bins {
            return Err(format!(
                "Wwise IR channel_stride_bins {channel_stride_bins} < sum(partition_bins) {total_bins}"
            ));
        }

        let bpb = precision.bytes_per_bin();
        let ch_bytes = channel_stride_bins
            .checked_mul(bpb)
            .ok_or_else(|| "Wwise IR channel byte size overflow".to_string())?;
        let payload_bytes = num_channels
            .checked_mul(ch_bytes)
            .ok_or_else(|| "Wwise IR payload size overflow".to_string())?;
        let needed = data_offset
            .checked_add(payload_bytes)
            .ok_or_else(|| "Wwise IR total size overflow".to_string())?;
        if bytes.len() < needed {
            return Err(format!(
                "truncated Wwise IR spectral payload (len {}, need {})",
                bytes.len(),
                needed
            ));
        }

        let mut channels = Vec::with_capacity(num_channels);
        for c in 0..num_channels {
            let ch_base = data_offset + c * ch_bytes;
            let mut bins = Vec::with_capacity(total_bins);
            match precision {
                IrPrecision::BFloat16 => {
                    for k in 0..total_bins {
                        let off = ch_base + k * 4;
                        let re = bf16_to_f32(u16_at(off));
                        let im = bf16_to_f32(u16_at(off + 2));
                        bins.push(Complex32::new(re, im));
                    }
                }
                IrPrecision::Float32 => {
                    for k in 0..total_bins {
                        let off = ch_base + k * 8;
                        let re = f32_at(off);
                        let im = f32_at(off + 4);
                        bins.push(Complex32::new(re, im));
                    }
                }
            }
            channels.push(bins);
        }

        Ok(Self {
            block_length,
            precision,
            fft_length,
            sample_rate,
            channel_config,
            num_channels,
            orig_partitions,
            ir_metric,
            ir_level_db,
            num_partitions,
            channel_stride_bins,
            max_bins_per_partition: if max_bins_per_partition == 0 {
                fft_length / 2
            } else {
                max_bins_per_partition
            },
            partition_bins,
            partition_offsets,
            channels,
        })
    }

    /// Parse a standard `RIFF`/`WAVE` (or Wwise `.wem`) impulse response into partitioned FFT form.
    pub fn parse_riff_wave(bytes: &[u8], block_length: usize) -> Result<Self, String> {
        let mut pos = 12usize;
        let mut format_tag = 0u16;
        let mut num_channels = 0u16;
        let mut sample_rate = 0u32;
        let mut bits_per_sample = 0u16;
        let mut subformat_tag = 0u16;
        let mut data_slice: Option<&[u8]> = None;

        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let sz = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let body_start = pos + 8;
            let body_end = body_start.saturating_add(sz).min(bytes.len());
            let body = &bytes[body_start..body_end];
            if id == b"fmt " && body.len() >= 16 {
                format_tag = u16::from_le_bytes(body[0..2].try_into().unwrap());
                num_channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                sample_rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                bits_per_sample = u16::from_le_bytes(body[14..16].try_into().unwrap());
                if format_tag == 0xFFFE && body.len() >= 26 {
                    subformat_tag = u16::from_le_bytes(body[24..26].try_into().unwrap());
                }
            } else if id == b"data" {
                data_slice = Some(body);
            }
            pos = body_start.saturating_add(sz + (sz & 1));
        }

        let eff_tag = if format_tag == 0xFFFE && subformat_tag != 0 {
            subformat_tag
        } else {
            format_tag
        };

        // Decode standard PCM16 / IEEE float32 directly, or delegate Wwise-coded `.wem` to `decode_wem`.
        let (sr, planar) = match (eff_tag, bits_per_sample) {
            (1, 16) | (0xFFFE, 16) => {
                let nch = num_channels as usize;
                let data = data_slice.ok_or_else(|| "RIFF/WAVE IR missing data chunk".to_string())?;
                if nch == 0 || sample_rate == 0 {
                    return Err("RIFF/WAVE IR missing valid fmt chunk".into());
                }
                let frames = data.len() / (nch * 2);
                let mut chs = vec![Vec::with_capacity(frames); nch];
                for f in 0..frames {
                    for (c, ch) in chs.iter_mut().enumerate() {
                        let off = (f * nch + c) * 2;
                        let s = i16::from_le_bytes(data[off..off + 2].try_into().unwrap());
                        ch.push(s as f32 / 32768.0);
                    }
                }
                (sample_rate, chs)
            }
            (3, 32) => {
                let nch = num_channels as usize;
                let data = data_slice.ok_or_else(|| "RIFF/WAVE IR missing data chunk".to_string())?;
                if nch == 0 || sample_rate == 0 {
                    return Err("RIFF/WAVE IR missing valid fmt chunk".into());
                }
                let frames = data.len() / (nch * 4);
                let mut chs = vec![Vec::with_capacity(frames); nch];
                for f in 0..frames {
                    for (c, ch) in chs.iter_mut().enumerate() {
                        let off = (f * nch + c) * 4;
                        let s = f32::from_le_bytes(data[off..off + 4].try_into().unwrap());
                        ch.push(s);
                    }
                }
                (sample_rate, chs)
            }
            _ => {
                let dec = crate::codec::decode_wem(bytes)?;
                let nch = dec.channels as usize;
                if nch == 0 {
                    return Err("decoded WEM IR has 0 channels".into());
                }
                let frames = dec.samples.len() / nch;
                let mut chs = vec![Vec::with_capacity(frames); nch];
                for f in 0..frames {
                    for (c, ch) in chs.iter_mut().enumerate() {
                        ch.push(dec.samples[f * nch + c]);
                    }
                }
                (dec.sample_rate, chs)
            }
        };

        Self::from_time_domain(sr, block_length, &planar, IrPrecision::Float32)
    }

    /// Build a [`PreprocessedIr`] by partitioning planar time-domain impulse responses into
    /// `block_length`-sample zero-padded FFT blocks (`fft_length = 2 * block_length`).
    pub fn from_time_domain(
        sample_rate: u32,
        block_length: usize,
        time_channels: &[Vec<f32>],
        precision: IrPrecision,
    ) -> Result<Self, String> {
        if !block_length.is_power_of_two() || block_length < 16 {
            return Err(format!("block_length must be a power of two >= 16, got {block_length}"));
        }
        if time_channels.is_empty() {
            return Err("time-domain IR must have at least 1 channel".into());
        }
        let max_len = time_channels.iter().map(|c| c.len()).max().unwrap_or(0);
        if max_len == 0 {
            return Err("time-domain IR has 0 samples".into());
        }

        let fft_length = block_length * 2;
        let num_bins = fft_length / 2; // matches Wwise's uMaxBinsPerPartition = N/2
        let num_partitions = max_len.div_ceil(block_length);
        let fft = Radix2Fft::new(fft_length);

        let partition_bins = vec![num_bins as u16; num_partitions];
        let partition_offsets: Vec<usize> = (0..num_partitions).map(|p| p * num_bins).collect();
        let channel_stride_bins = num_partitions * num_bins;

        let mut channels = Vec::with_capacity(time_channels.len());
        let mut buf = vec![Complex32::default(); fft_length];
        for tc in time_channels {
            let mut ch_spec = Vec::with_capacity(channel_stride_bins);
            for p in 0..num_partitions {
                buf.fill(Complex32::default());
                let start = p * block_length;
                if start < tc.len() {
                    let take = (tc.len() - start).min(block_length);
                    for i in 0..take {
                        buf[i].re = tc[start + i];
                    }
                }
                fft.forward(&mut buf);
                // Packed real-FFT layout (`uMaxBinsPerPartition = N/2`): bin 0 carries
                // `(Re(DC), Re(Nyquist))` and bins `1..N/2` carry standard complex pairs.
                buf[0].im = buf[num_bins].re;
                for &bin in &buf[..num_bins] {
                    match precision {
                        IrPrecision::Float32 => ch_spec.push(bin),
                        IrPrecision::BFloat16 => ch_spec.push(Complex32::new(
                            bf16_to_f32(f32_to_bf16(bin.re)),
                            bf16_to_f32(f32_to_bf16(bin.im)),
                        )),
                    }
                }
            }
            channels.push(ch_spec);
        }

        let nch = time_channels.len() as u32;
        let mask = match nch {
            1 => 0x0004,
            2 => 0x0003,
            4 => 0x0033,
            6 => 0x060F,
            _ => 0,
        };
        let channel_config = nch | (1 << 8) | (mask << 12);

        Ok(Self {
            block_length,
            precision,
            fft_length,
            sample_rate,
            channel_config,
            num_channels: time_channels.len(),
            orig_partitions: num_partitions as u32,
            ir_metric: max_len as f32 / sample_rate.max(1) as f32,
            ir_level_db: 0.0,
            num_partitions,
            channel_stride_bins,
            max_bins_per_partition: num_bins,
            partition_bins,
            partition_offsets,
            channels,
        })
    }

    /// Serialize this IR in Wwise's exact binary preprocessed IR container format
    /// (`00 04 02 00` for `BFloat16` with `block_length == 1024`, or `00 04 00 00` for `Float32`).
    pub fn encode_wwise_bytes(&self, precision: IrPrecision) -> Vec<u8> {
        let table_bytes = self.num_partitions * 2;
        let data_offset = WWISE_IR_HEADER_SIZE + ((table_bytes + 15) & !15);
        let bpb = precision.bytes_per_bin();
        let total_size = data_offset + self.num_channels * self.channel_stride_bins * bpb;
        let mut out = vec![0u8; total_size];

        out[0x00..0x02].copy_from_slice(&(self.block_length as u16).to_le_bytes());
        out[0x02..0x04].copy_from_slice(&(precision as u16).to_le_bytes());
        out[0x04..0x08].copy_from_slice(&(self.fft_length as u32).to_le_bytes());
        out[0x08..0x0c].copy_from_slice(&self.sample_rate.to_le_bytes());
        out[0x0c..0x10].copy_from_slice(&self.channel_config.to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.orig_partitions.to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.ir_metric.to_le_bytes());
        out[0x18..0x1c].copy_from_slice(&self.ir_level_db.to_le_bytes());
        out[0x1c..0x20].copy_from_slice(&(self.num_partitions as u32).to_le_bytes());
        out[0x20..0x24].copy_from_slice(&(self.channel_stride_bins as u32).to_le_bytes());
        out[0x24..0x26].copy_from_slice(&(self.max_bins_per_partition as u16).to_le_bytes());

        for (p, &nb) in self.partition_bins.iter().enumerate() {
            let off = WWISE_IR_HEADER_SIZE + p * 2;
            out[off..off + 2].copy_from_slice(&nb.to_le_bytes());
        }

        let ch_bytes = self.channel_stride_bins * bpb;
        for (c, ch) in self.channels.iter().enumerate() {
            let ch_base = data_offset + c * ch_bytes;
            match precision {
                IrPrecision::BFloat16 => {
                    for (k, bin) in ch.iter().enumerate() {
                        let off = ch_base + k * 4;
                        out[off..off + 2].copy_from_slice(&f32_to_bf16(bin.re).to_le_bytes());
                        out[off + 2..off + 4].copy_from_slice(&f32_to_bf16(bin.im).to_le_bytes());
                    }
                }
                IrPrecision::Float32 => {
                    for (k, bin) in ch.iter().enumerate() {
                        let off = ch_base + k * 8;
                        out[off..off + 4].copy_from_slice(&bin.re.to_le_bytes());
                        out[off + 4..off + 8].copy_from_slice(&bin.im.to_le_bytes());
                    }
                }
            }
        }
        out
    }

    /// Total time-domain impulse length in samples (`block_length * num_partitions`).
    pub fn total_samples(&self) -> usize {
        self.block_length * self.num_partitions
    }
}

/// Iterative radix-2 Cooley-Tukey FFT/IFFT with precomputed bit-reversal and twiddle tables.
#[cfg(any(not(target_vendor = "apple"), test))]
#[derive(Debug, Clone)]
struct ReferenceFft {
    n: usize,
    bit_rev: Vec<usize>,
    /// Stage twiddles for forward (`exp(-j 2*pi*k/len)`); inverse uses conjugate.
    twiddles_fwd: Vec<Vec<Complex32>>,
}

#[cfg(any(not(target_vendor = "apple"), test))]
impl ReferenceFft {
    fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2, "FFT size must be a power of 2 >= 2");
        let bits = n.trailing_zeros();
        let bit_rev: Vec<usize> = (0..n)
            .map(|i| (i.reverse_bits()) >> (usize::BITS - bits))
            .collect();

        let mut twiddles_fwd = Vec::with_capacity(bits as usize);
        let mut half = 1usize;
        while half < n {
            let len = half * 2;
            let step = -2.0 * PI / (len as f32);
            let stage: Vec<Complex32> = (0..half)
                .map(|k| {
                    let ang = step * (k as f32);
                    Complex32::new(ang.cos(), ang.sin())
                })
                .collect();
            twiddles_fwd.push(stage);
            half = len;
        }
        Self { n, bit_rev, twiddles_fwd }
    }

    fn forward(&self, data: &mut [Complex32]) {
        self.transform::<false>(data);
    }

    fn inverse(&self, data: &mut [Complex32]) {
        self.transform::<true>(data);
        let inv_n = 1.0f32 / (self.n as f32);
        #[cfg(target_arch = "aarch64")]
        {
            use core::arch::aarch64::*;
            let total_f32 = data.len() * 2;
            let ptr = data.as_mut_ptr().cast::<f32>();
            let mut i = 0usize;
            unsafe {
                let vs = vdupq_n_f32(inv_n);
                while i + 8 <= total_f32 {
                    vst1q_f32(ptr.add(i), vmulq_f32(vld1q_f32(ptr.add(i)), vs));
                    vst1q_f32(ptr.add(i + 4), vmulq_f32(vld1q_f32(ptr.add(i + 4)), vs));
                    i += 8;
                }
                while i + 4 <= total_f32 {
                    vst1q_f32(ptr.add(i), vmulq_f32(vld1q_f32(ptr.add(i)), vs));
                    i += 4;
                }
            }
            for c in &mut data[i / 2..] {
                c.re *= inv_n;
                c.im *= inv_n;
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        for c in data.iter_mut() {
            c.re *= inv_n;
            c.im *= inv_n;
        }
    }

    #[cfg(test)]
    fn transform_scalar<const INVERSE: bool>(&self, data: &mut [Complex32]) {
        assert_eq!(data.len(), self.n);
        for i in 0..self.n {
            let j = self.bit_rev[i];
            if i < j {
                data.swap(i, j);
            }
        }
        let mut half = 1usize;
        for stage in &self.twiddles_fwd {
            let len = half * 2;
            let mut base = 0usize;
            while base < self.n {
                for k in 0..half {
                    let w = stage[k];
                    let w_im = if INVERSE { -w.im } else { w.im };
                    let u = data[base + k];
                    let v = data[base + k + half];
                    let t_re = v.re * w.re - v.im * w_im;
                    let t_im = v.re * w_im + v.im * w.re;
                    data[base + k] = Complex32::new(u.re + t_re, u.im + t_im);
                    data[base + k + half] = Complex32::new(u.re - t_re, u.im - t_im);
                }
                base += len;
            }
            half = len;
        }
    }

    fn transform<const INVERSE: bool>(&self, data: &mut [Complex32]) {
        assert_eq!(data.len(), self.n);
        for i in 0..self.n {
            let j = self.bit_rev[i];
            if i < j {
                data.swap(i, j);
            }
        }
        let mut half = 1usize;
        for stage in &self.twiddles_fwd {
            let len = half * 2;
            #[cfg(target_arch = "aarch64")]
            if half >= 4 {
                use core::arch::aarch64::*;
                let dp = data.as_mut_ptr().cast::<f32>();
                let wp = stage.as_ptr().cast::<f32>();
                let mut base = 0usize;
                while base < self.n {
                    let mut k = 0usize;
                    while k < half {
                        unsafe {
                            let w = vld2q_f32(wp.add(k * 2));
                            let w_re = w.0;
                            let w_im = if INVERSE { vnegq_f32(w.1) } else { w.1 };
                            let up = dp.add((base + k) * 2);
                            let vp = dp.add((base + k + half) * 2);
                            let u = vld2q_f32(up);
                            let v = vld2q_f32(vp);
                            let t_re = vfmsq_f32(vmulq_f32(v.0, w_re), v.1, w_im);
                            let t_im = vfmaq_f32(vmulq_f32(v.1, w_re), v.0, w_im);
                            vst2q_f32(up, float32x4x2_t(vaddq_f32(u.0, t_re), vaddq_f32(u.1, t_im)));
                            vst2q_f32(vp, float32x4x2_t(vsubq_f32(u.0, t_re), vsubq_f32(u.1, t_im)));
                        }
                        k += 4;
                    }
                    base += len;
                }
                half = len;
                continue;
            }
            let mut base = 0usize;
            while base < self.n {
                for k in 0..half {
                    let w = stage[k];
                    let w_im = if INVERSE { -w.im } else { w.im };
                    let u = data[base + k];
                    let v = data[base + k + half];
                    let t_re = v.re * w.re - v.im * w_im;
                    let t_im = v.re * w_im + v.im * w.re;
                    data[base + k] = Complex32::new(u.re + t_re, u.im + t_im);
                    data[base + k + half] = Complex32::new(u.re - t_re, u.im - t_im);
                }
                base += len;
            }
            half = len;
        }
    }
}

/// Power-of-two FFT/IFFT backed by Apple Accelerate `vDSP` on Apple platforms and an iterative
/// radix-2 Cooley-Tukey implementation elsewhere.
#[derive(Debug, Clone)]
pub struct Radix2Fft {
    n: usize,
    #[cfg(target_vendor = "apple")]
    log2_n: u32,
    #[cfg(target_vendor = "apple")]
    setup: std::sync::Arc<vdsp::VdspFftSetup>,
    #[cfg(not(target_vendor = "apple"))]
    inner: ReferenceFft,
}

impl Radix2Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2, "FFT size must be a power of 2 >= 2");
        #[cfg(target_vendor = "apple")]
        {
            let log2_n = n.trailing_zeros();
            let setup = vdsp::cached_setup(log2_n);
            Self { n, log2_n, setup }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            Self {
                n,
                inner: ReferenceFft::new(n),
            }
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.n
    }

    /// In-place unscaled forward DFT: `X[k] = sum_n x[n] * exp(-j 2*pi*k*n / N)`.
    pub fn forward(&self, data: &mut [Complex32]) {
        assert_eq!(data.len(), self.n);
        #[cfg(target_vendor = "apple")]
        vdsp::fft_complex_inplace(&self.setup, data, self.log2_n, false);
        #[cfg(not(target_vendor = "apple"))]
        self.inner.forward(data);
    }

    /// In-place scaled inverse DFT: `x[n] = (1/N) * sum_k X[k] * exp(+j 2*pi*k*n / N)`.
    pub fn inverse(&self, data: &mut [Complex32]) {
        assert_eq!(data.len(), self.n);
        #[cfg(target_vendor = "apple")]
        vdsp::fft_complex_inplace(&self.setup, data, self.log2_n, true);
        #[cfg(not(target_vendor = "apple"))]
        self.inner.inverse(data);
    }
}

/// Complex multiply-accumulate `acc += x * h` over equal-length split-complex slices (NEON/scalar).
#[cfg(any(not(target_vendor = "apple"), test))]
#[inline]
fn complex_mac_slice_ref(
    xr: &[f32],
    xi: &[f32],
    hr: &[f32],
    hi: &[f32],
    acc_re: &mut [f32],
    acc_im: &mut [f32],
) {
    let len = xr.len();
    assert!(
        xi.len() >= len && hr.len() >= len && hi.len() >= len && acc_re.len() >= len && acc_im.len() >= len
    );
    let mut i = 0usize;
    #[cfg(target_arch = "aarch64")]
    unsafe {
        use core::arch::aarch64::*;
        let xrp = xr.as_ptr();
        let xip = xi.as_ptr();
        let hrp = hr.as_ptr();
        let hip = hi.as_ptr();
        let arp = acc_re.as_mut_ptr();
        let aip = acc_im.as_mut_ptr();
        while i + 4 <= len {
            let ar = vld1q_f32(arp.add(i));
            let ai = vld1q_f32(aip.add(i));
            let xrv = vld1q_f32(xrp.add(i));
            let xiv = vld1q_f32(xip.add(i));
            let hrv = vld1q_f32(hrp.add(i));
            let hiv = vld1q_f32(hip.add(i));
            let nr = vfmsq_f32(vfmaq_f32(ar, xrv, hrv), xiv, hiv);
            let ni = vfmaq_f32(vfmaq_f32(ai, xrv, hiv), xiv, hrv);
            vst1q_f32(arp.add(i), nr);
            vst1q_f32(aip.add(i), ni);
            i += 4;
        }
    }
    while i < len {
        let a = xr[i];
        let b = xi[i];
        let c = hr[i];
        let d = hi[i];
        acc_re[i] += a * c - b * d;
        acc_im[i] += a * d + b * c;
        i += 1;
    }
}

/// Complex multiply-accumulate `acc += x * h` over equal-length split-complex slices.
#[inline]
fn complex_mac_slice(
    xr: &[f32],
    xi: &[f32],
    hr: &[f32],
    hi: &[f32],
    acc_re: &mut [f32],
    acc_im: &mut [f32],
) {
    #[cfg(target_vendor = "apple")]
    vdsp::complex_mac_slice(xr, xi, hr, hi, acc_re, acc_im);
    #[cfg(not(target_vendor = "apple"))]
    complex_mac_slice_ref(xr, xi, hr, hi, acc_re, acc_im);
}

/// Power-of-two circular `f32` buffer supporting contiguous slice push/pop without per-sample
/// `VecDeque` bookkeeping.
#[derive(Debug, Clone)]
struct SampleRing {
    buf: Vec<f32>,
    head: usize,
    len: usize,
}

impl SampleRing {
    fn with_capacity(cap: usize) -> Self {
        let cap = cap.max(1).next_power_of_two();
        Self {
            buf: vec![0.0; cap],
            head: 0,
            len: 0,
        }
    }

    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    fn ensure_spare(&mut self, extra: usize) {
        let need = self.len + extra;
        let cap = self.buf.len();
        if need <= cap {
            return;
        }
        let new_cap = need.next_power_of_two();
        let mut next = vec![0.0; new_cap];
        let first = self.len.min(cap - self.head);
        next[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        if self.len > first {
            next[first..self.len].copy_from_slice(&self.buf[..self.len - first]);
        }
        self.buf = next;
        self.head = 0;
    }

    fn push_slice(&mut self, src: &[f32]) {
        if src.is_empty() {
            return;
        }
        self.ensure_spare(src.len());
        let cap = self.buf.len();
        let tail = (self.head + self.len) & (cap - 1);
        let first = src.len().min(cap - tail);
        self.buf[tail..tail + first].copy_from_slice(&src[..first]);
        if src.len() > first {
            self.buf[..src.len() - first].copy_from_slice(&src[first..]);
        }
        self.len += src.len();
    }

    #[cfg(not(target_vendor = "apple"))]
    fn push_overlap_add(&mut self, fft: &[Complex32], ov: &mut [f32]) {
        let b = ov.len();
        self.ensure_spare(b);
        let cap = self.buf.len();
        let tail = (self.head + self.len) & (cap - 1);
        let first = b.min(cap - tail);
        let dst0 = &mut self.buf[tail..tail + first];
        for i in 0..first {
            dst0[i] = fft[i].re + ov[i];
            ov[i] = fft[b + i].re;
        }
        if b > first {
            let rem = b - first;
            let dst1 = &mut self.buf[..rem];
            for j in 0..rem {
                let i = first + j;
                dst1[j] = fft[i].re + ov[i];
                ov[i] = fft[b + i].re;
            }
        }
        self.len += b;
    }

    #[cfg(target_vendor = "apple")]
    fn push_overlap_add_real(&mut self, time: &[f32], ov: &mut [f32]) {
        let b = ov.len();
        self.ensure_spare(b);
        let cap = self.buf.len();
        let tail = (self.head + self.len) & (cap - 1);
        let first = b.min(cap - tail);
        let dst0 = &mut self.buf[tail..tail + first];
        for i in 0..first {
            dst0[i] = time[i] + ov[i];
            ov[i] = time[b + i];
        }
        if b > first {
            let rem = b - first;
            let dst1 = &mut self.buf[..rem];
            for j in 0..rem {
                let i = first + j;
                dst1[j] = time[i] + ov[i];
                ov[i] = time[b + i];
            }
        }
        self.len += b;
    }

    fn pop_into(&mut self, dst: &mut [f32]) {
        let n = dst.len();
        debug_assert!(n <= self.len);
        let cap = self.buf.len();
        let first = n.min(cap - self.head);
        dst[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        if n > first {
            dst[first..].copy_from_slice(&self.buf[..n - first]);
        }
        self.head = (self.head + n) & (cap - 1);
        self.len -= n;
    }
}

/// Uniformly partitioned overlap-add FFT convolution engine matching Wwise's
/// `CAkHalfPrecisionConvolutionEngine` / `CAkPartitionedConvolutionEngine`.
#[derive(Debug, Clone)]
pub struct PartitionedConvolver {
    ir: PreprocessedIr,
    /// Split-complex copies of `ir.channels` for contiguous SIMD complex MAC.
    ir_re: Vec<Vec<f32>>,
    ir_im: Vec<Vec<f32>>,
    fft: Radix2Fft,
    /// Number of packed half-spectrum bins tracked in the FDL (`fft_length / 2`).
    half_bins: usize,
    /// Per-IR-channel input staging buffer (accumulates up to `block_length` samples).
    in_buf: Vec<Vec<f32>>,
    in_len: usize,
    /// Per-IR-channel ready output sample ring buffer.
    out_ring: Vec<SampleRing>,
    /// Per-IR-channel frequency-domain delay line in split-complex form: `fdl_{re,im}[ch][slot][bin]`.
    fdl_re: Vec<Vec<Vec<f32>>>,
    fdl_im: Vec<Vec<Vec<f32>>>,
    /// Per-IR-channel energy flag per FDL slot (skip zero input partitions like AK's silence check).
    fdl_active: Vec<Vec<bool>>,
    /// Next write slot in `fdl` (`0..num_partitions`).
    fdl_head: usize,
    /// Per-IR-channel overlap tail (`block_length` samples).
    overlap: Vec<Vec<f32>>,
    /// Scratch real time-domain FFT buffer (`fft_length` samples) on Apple vDSP real-FFT path.
    #[cfg(target_vendor = "apple")]
    time_scratch: Vec<f32>,
    /// Scratch FFT buffer (`fft_length` complex samples) on non-Apple complex-FFT path.
    #[cfg(not(target_vendor = "apple"))]
    fft_scratch: Vec<Complex32>,
    /// Scratch split-complex accumulator (`half_bins` samples).
    acc_re: Vec<f32>,
    acc_im: Vec<f32>,
}

impl PartitionedConvolver {
    pub fn new(ir: PreprocessedIr) -> Self {
        let nch = ir.num_channels;
        let b = ir.block_length;
        let n = ir.fft_length;
        let half_bins = n / 2;
        let np = ir.num_partitions;
        let fft = Radix2Fft::new(n);
        let ir_re: Vec<Vec<f32>> = ir.channels.iter().map(|ch| ch.iter().map(|c| c.re).collect()).collect();
        let ir_im: Vec<Vec<f32>> = ir.channels.iter().map(|ch| ch.iter().map(|c| c.im).collect()).collect();

        Self {
            ir,
            ir_re,
            ir_im,
            fft,
            half_bins,
            in_buf: vec![vec![0.0f32; b]; nch],
            in_len: 0,
            out_ring: vec![SampleRing::with_capacity(b * 2); nch],
            fdl_re: vec![vec![vec![0.0f32; half_bins]; np]; nch],
            fdl_im: vec![vec![vec![0.0f32; half_bins]; np]; nch],
            fdl_active: vec![vec![false; np]; nch],
            fdl_head: 0,
            overlap: vec![vec![0.0f32; b]; nch],
            #[cfg(target_vendor = "apple")]
            time_scratch: vec![0.0f32; n],
            #[cfg(not(target_vendor = "apple"))]
            fft_scratch: vec![Complex32::default(); n],
            acc_re: vec![0.0f32; half_bins],
            acc_im: vec![0.0f32; half_bins],
        }
    }

    pub fn ir(&self) -> &PreprocessedIr {
        &self.ir
    }

    pub fn num_channels(&self) -> usize {
        self.ir.num_channels
    }

    pub fn block_length(&self) -> usize {
        self.ir.block_length
    }

    pub fn reset(&mut self) {
        self.in_len = 0;
        self.fdl_head = 0;
        for b in &mut self.in_buf {
            b.fill(0.0);
        }
        for q in &mut self.out_ring {
            q.clear();
        }
        for ch in &mut self.fdl_re {
            for slot in ch {
                slot.fill(0.0);
            }
        }
        for ch in &mut self.fdl_im {
            for slot in ch {
                slot.fill(0.0);
            }
        }
        for ch in &mut self.fdl_active {
            ch.fill(false);
        }
        for ov in &mut self.overlap {
            ov.fill(0.0);
        }
    }

    /// Convolve `input[ch][0..frames]` into `output[ch][0..frames]` (one channel per IR channel).
    ///
    /// When `frames < block_length` (e.g. 512-sample engine frames with a 1024-sample Wwise IR
    /// block), the first `block_length - frames` samples output silence while the initial block
    /// accumulates, matching `AkConvolutionReverbFX`'s buffering latency (`uLatency = B - frames`).
    /// When `frames >= block_length` and is a multiple of `block_length`, latency is zero.
    pub fn process_channels(&mut self, input: &[Vec<f32>], output: &mut [Vec<f32>], frames: usize) {
        let nch = self.ir.num_channels;
        debug_assert_eq!(input.len(), nch);
        debug_assert_eq!(output.len(), nch);
        if frames == 0 {
            return;
        }
        let b = self.ir.block_length;
        let mut cursor = 0usize;
        while cursor < frames {
            let space = b - self.in_len;
            let take = (frames - cursor).min(space);
            for c in 0..nch {
                self.in_buf[c][self.in_len..self.in_len + take]
                    .copy_from_slice(&input[c][cursor..cursor + take]);
            }
            self.in_len += take;
            cursor += take;
            if self.in_len == b {
                self.process_partition_block();
                self.in_len = 0;
            }
        }

        for c in 0..nch {
            let q = &mut self.out_ring[c];
            let out_ch = &mut output[c][..frames];
            if q.len() >= frames {
                q.pop_into(out_ch);
            } else {
                // Initial priming frames before the first full `block_length` input block completes.
                let pad = frames - q.len();
                out_ch[..pad].fill(0.0);
                q.pop_into(&mut out_ch[pad..]);
            }
        }
    }

    fn process_partition_block(&mut self) {
        let nch = self.ir.num_channels;
        let b = self.ir.block_length;
        let n = self.ir.fft_length;
        let np = self.ir.num_partitions;
        let head = self.fdl_head;

        let nyq = self.half_bins;

        for c in 0..nch {
            let is_silent = self.in_buf[c].iter().all(|&x| x == 0.0);
            self.fdl_active[c][head] = !is_silent;
            if !is_silent {
                #[cfg(target_vendor = "apple")]
                {
                    // Zero-padded real-to-complex FFT directly into the FDL split-complex slot
                    // (packed `(Re(DC), Re(Nyquist))` at bin 0, scaled by 2; compensated by `0.5 / N` on inverse).
                    vdsp::fft_real_packed_forward(
                        &self.fft.setup,
                        &self.in_buf[c],
                        &mut self.fdl_re[c][head],
                        &mut self.fdl_im[c][head],
                        self.fft.log2_n,
                    );
                }
                #[cfg(not(target_vendor = "apple"))]
                {
                    // Zero-pad input block [in[0..B], 0..0] to fft_length and transform.
                    for i in 0..b {
                        self.fft_scratch[i] = Complex32::new(self.in_buf[c][i], 0.0);
                    }
                    self.fft_scratch[b..n].fill(Complex32::default());
                    self.fft.forward(&mut self.fft_scratch);
                    // Pack `(Re(DC), Re(Nyquist))` into bin 0 to match Wwise's `N/2`-bin real-FFT layout.
                    self.fft_scratch[0].im = self.fft_scratch[nyq].re;
                    let dst_re = &mut self.fdl_re[c][head];
                    let dst_im = &mut self.fdl_im[c][head];
                    for k in 0..nyq {
                        let v = self.fft_scratch[k];
                        dst_re[k] = v.re;
                        dst_im[k] = v.im;
                    }
                }
            }

            // Complex multiply-accumulate across all partitions in the FDL ring.
            self.acc_re.fill(0.0);
            self.acc_im.fill(0.0);
            let mut any_active = false;
            let ir_re_ch = &self.ir_re[c];
            let ir_im_ch = &self.ir_im[c];
            let mut slot = head;
            for p in 0..np {
                if self.fdl_active[c][slot] {
                    let nb = (self.ir.partition_bins[p] as usize).min(nyq);
                    if nb > 0 {
                        any_active = true;
                        let ir_off = self.ir.partition_offsets[p];
                        let xr = &self.fdl_re[c][slot];
                        let xi = &self.fdl_im[c][slot];
                        let hr = &ir_re_ch[ir_off..ir_off + nb];
                        let hi = &ir_im_ch[ir_off..ir_off + nb];
                        // Bin 0 stores two real values: `(DC, Nyquist)`.
                        self.acc_re[0] += xr[0] * hr[0];
                        self.acc_im[0] += xi[0] * hi[0];
                        if nb > 1 {
                            complex_mac_slice(
                                &xr[1..nb],
                                &xi[1..nb],
                                &hr[1..nb],
                                &hi[1..nb],
                                &mut self.acc_re[1..nb],
                                &mut self.acc_im[1..nb],
                            );
                        }
                    }
                }
                slot = if slot == 0 { np - 1 } else { slot - 1 };
            }

            let ov = &mut self.overlap[c];
            let q = &mut self.out_ring[c];
            if !any_active {
                q.push_slice(ov);
                ov.fill(0.0);
            } else {
                #[cfg(target_vendor = "apple")]
                {
                    // Inverse real FFT directly from packed split-complex accumulator, scaled by
                    // `0.5 / N` to cancel `vDSP_fft_zrip`'s forward `2x` and unscaled `N` DFT gain.
                    let inv_scale = 0.5f32 / (n as f32);
                    vdsp::fft_real_packed_inverse(
                        &self.fft.setup,
                        &mut self.acc_re,
                        &mut self.acc_im,
                        &mut self.time_scratch,
                        self.fft.log2_n,
                        b * 2,
                        inv_scale,
                    );
                    q.push_overlap_add_real(&self.time_scratch, ov);
                }
                #[cfg(not(target_vendor = "apple"))]
                {
                    // Reconstruct full Hermitian-symmetric spectrum and inverse FFT (scaled by 1/N).
                    self.fft_scratch[0] = Complex32::new(self.acc_re[0], 0.0);
                    for k in 1..nyq {
                        let re = self.acc_re[k];
                        let im = self.acc_im[k];
                        self.fft_scratch[k] = Complex32::new(re, im);
                        self.fft_scratch[n - k] = Complex32::new(re, -im);
                    }
                    self.fft_scratch[nyq] = Complex32::new(self.acc_im[0], 0.0);
                    self.fft.inverse(&mut self.fft_scratch);

                    // Overlap-add: emit first half + prior overlap, store second half as next overlap.
                    q.push_overlap_add(&self.fft_scratch, ov);
                }
            }
        }

        self.fdl_head = (head + 1) % np;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wwise_half_precision_00_04_02_00_roundtrip_and_exact_convolution() {
        // Build a synthetic 2-channel, 3-partition impulse response at block_length = 1024
        // (matching Wwise's exact `00 04 02 00` magic header!).
        let block_len = 1024usize;
        let ir_len = block_len * 2 + 300; // spans 3 partitions
        let mut ir_l = vec![0.0f32; ir_len];
        let mut ir_r = vec![0.0f32; ir_len];
        // Partition 0 impulses
        ir_l[0] = 0.8;
        ir_l[137] = -0.35;
        ir_r[12] = 0.65;
        ir_r[419] = 0.25;
        // Partition 1 impulse (at sample 1200)
        ir_l[1200] = 0.4;
        ir_r[1500] = -0.3;
        // Partition 2 impulse (at sample 2200)
        ir_l[2200] = 0.2;
        ir_r[2300] = 0.15;

        let ir = PreprocessedIr::from_time_domain(48_000, block_len, &[ir_l.clone(), ir_r.clone()], IrPrecision::BFloat16)
            .unwrap();
        let blob = ir.encode_wwise_bytes(IrPrecision::BFloat16);

        // Verify exact Wwise magic `00 04 02 00` and 48-byte header + 16-byte aligned payload!
        assert_eq!(&blob[0..4], &[0x00, 0x04, 0x02, 0x00]);
        let expected_data_off = 0x30 + ((3 * 2 + 15) & !15); // 0x40
        assert_eq!(expected_data_off, 0x40);
        assert_eq!(blob.len(), expected_data_off + 2 * (3 * 1024) * 4);

        // Parse back from raw `00 04 02 00` bytes
        let parsed = PreprocessedIr::parse(&blob).unwrap();
        assert_eq!(parsed.block_length, 1024);
        assert_eq!(parsed.fft_length, 2048);
        assert_eq!(parsed.sample_rate, 48_000);
        assert_eq!(parsed.precision, IrPrecision::BFloat16);
        assert_eq!(parsed.num_channels, 2);
        assert_eq!(parsed.num_partitions, 3);

        // Convolve a unit impulse streamed in 512-sample engine frames (latency = 1024 - 512 = 512).
        let mut conv = PartitionedConvolver::new(parsed);
        let total_frames = 8; // 8 * 512 = 4096 samples
        let mut out_l = Vec::new();
        let mut out_r = Vec::new();
        for f in 0..total_frames {
            let mut in_l = vec![0.0f32; 512];
            let mut in_r = vec![0.0f32; 512];
            if f == 0 {
                in_l[0] = 1.0;
                in_r[0] = 1.0;
            }
            let mut o = vec![vec![0.0f32; 512], vec![0.0f32; 512]];
            conv.process_channels(&[in_l, in_r], &mut o, 512);
            out_l.extend_from_slice(&o[0]);
            out_r.extend_from_slice(&o[1]);
        }

        // First 512 samples are the priming latency; samples 512..512+ir_len must match ir_l/ir_r!
        assert!(out_l[..512].iter().all(|&x| x == 0.0));
        let mut max_err_l = 0.0f32;
        let mut max_err_r = 0.0f32;
        for i in 0..ir_len {
            max_err_l = max_err_l.max((out_l[512 + i] - ir_l[i]).abs());
            max_err_r = max_err_r.max((out_r[512 + i] - ir_r[i]).abs());
        }
        assert!(
            max_err_l < 5e-3 && max_err_r < 5e-3,
            "bfloat16 partitioned convolution max err too large: L={max_err_l}, R={max_err_r}"
        );
        // Spot-check all multi-partition impulses landed at exact sample indices:
        assert!((out_l[512 + 0] - 0.8).abs() < 5e-3);
        assert!((out_l[512 + 137] - -0.35).abs() < 5e-3);
        assert!((out_l[512 + 1200] - 0.4).abs() < 5e-3);
        assert!((out_l[512 + 2200] - 0.2).abs() < 5e-3);
        assert!((out_r[512 + 12] - 0.65).abs() < 5e-3);
        assert!((out_r[512 + 1500] - -0.3).abs() < 5e-3);
        assert!((out_r[512 + 2300] - 0.15).abs() < 5e-3);
    }

    #[test]
    fn wwise_float32_00_04_00_00_and_truncated_tail_partitions_convolve_accurately() {
        // Test type 0 (Float32) with variable per-partition bin counts (tail frequency truncation)
        // and non-trivial multi-sample input signal compared against direct time-domain convolution.
        let block_len = 256usize;
        let ir_ch = {
            let mut h = vec![0.0f32; 400];
            for (i, s) in h.iter_mut().enumerate() {
                // Smooth low-frequency decaying IR so tail bin truncation stays accurate
                let t = i as f32 / 48_000.0;
                *s = (-t * 150.0).exp() * (2.0 * PI * 300.0 * t).cos() * 0.25;
            }
            h
        };
        let mut ir = PreprocessedIr::from_time_domain(48_000, block_len, &[ir_ch.clone()], IrPrecision::Float32)
            .unwrap();
        // Truncate partition 1 to 64 bins (out of 256) to verify variable `partition_bins[p]`!
        let p0_bins = ir.partition_bins[0] as usize;
        ir.partition_bins[1] = 64;
        ir.channels[0].truncate(p0_bins + 64);
        ir.channel_stride_bins = p0_bins + 64;

        let blob = ir.encode_wwise_bytes(IrPrecision::Float32);
        assert_eq!(&blob[0..4], &[0x00, 0x01, 0x00, 0x00]); // block=256 (0x0100), type=0 (Float32)
        let parsed = PreprocessedIr::parse(&blob).unwrap();
        assert_eq!(parsed.partition_bins, vec![256, 64]);
        assert_eq!(parsed.channel_stride_bins, 320);

        // Convolve a 512-sample low-freq sine burst (frames = 512 = 2 * block_len -> 0 latency!)
        let mut x = vec![0.0f32; 1024];
        for i in 0..512 {
            x[i] = (2.0 * PI * 220.0 * i as f32 / 48_000.0).sin();
        }
        let mut conv = PartitionedConvolver::new(parsed);
        let mut y = vec![vec![0.0f32; 512]];
        let mut out_all = Vec::new();
        for chunk in x.chunks(512) {
            conv.process_channels(&[chunk.to_vec()], &mut y, 512);
            out_all.extend_from_slice(&y[0]);
        }

        // Compare against direct convolution in partition 0 region (exact to f32 precision!)
        for n in 0..256 {
            let mut exact = 0.0f32;
            for k in 0..=n.min(ir_ch.len() - 1) {
                exact += x[n - k] * ir_ch[k];
            }
            assert!(
                (out_all[n] - exact).abs() < 1e-4,
                "sample {n}: conv={} exact={exact}",
                out_all[n]
            );
        }
    }

    #[test]
    fn riff_wave_ir_and_malformed_inputs() {
        // IEEE float32 stereo WAV IR: L = [0.5, 0.25], R = [0.75, -0.125]
        let mut wav = Vec::new();
        let data_bytes: Vec<u8> = [0.5f32, 0.75, 0.25, -0.125]
            .iter()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let riff_size = (4 + 8 + 16 + 8 + data_bytes.len()) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&riff_size.to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&3u16.to_le_bytes()); // IEEE_FLOAT
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&(48_000u32 * 8).to_le_bytes());
        wav.extend_from_slice(&8u16.to_le_bytes());
        wav.extend_from_slice(&32u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data_bytes);

        let ir = PreprocessedIr::parse(&wav).unwrap();
        assert_eq!(ir.sample_rate, 48_000);
        assert_eq!(ir.num_channels, 2);
        let mut conv = PartitionedConvolver::new(ir);
        let mut inp = vec![vec![0.0f32; 1024], vec![0.0f32; 1024]];
        inp[0][0] = 1.0;
        inp[1][0] = 1.0;
        let mut out = vec![vec![0.0f32; 1024], vec![0.0f32; 1024]];
        conv.process_channels(&inp, &mut out, 1024);
        assert!((out[0][0] - 0.5).abs() < 1e-4);
        assert!((out[0][1] - 0.25).abs() < 1e-4);
        assert!((out[1][0] - 0.75).abs() < 1e-4);
        assert!((out[1][1] - -0.125).abs() < 1e-4);

        // Reject garbage and truncated headers honestly
        assert!(PreprocessedIr::parse(b"NOPE").is_err());
        let mut trunc = [0u8; 48];
        trunc[0..4].copy_from_slice(&[0x00, 0x04, 0x02, 0x00]);
        assert!(PreprocessedIr::parse(&trunc).is_err());
    }

    #[test]
    fn fft_matches_scalar_and_ring_wraps_cleanly() {
        for n in [2usize, 4, 8, 16, 64, 512, 2048] {
            let fft = Radix2Fft::new(n);
            let ref_fft = ReferenceFft::new(n);
            let orig: Vec<Complex32> = (0..n)
                .map(|i| Complex32::new(((i as f32) * 0.23).sin(), ((i as f32) * 0.71).cos()))
                .collect();
            let mut fast = orig.clone();
            let mut slow = orig.clone();
            fft.forward(&mut fast);
            ref_fft.transform_scalar::<false>(&mut slow);
            for (k, (a, b)) in fast.iter().zip(&slow).enumerate() {
                let mag = (b.re * b.re + b.im * b.im).sqrt();
                let tol = 1e-4f32.max(1e-6 * mag);
                assert!(
                    (a.re - b.re).abs() < tol && (a.im - b.im).abs() < tol,
                    "n={n} bin={k} fwd mismatch: {a:?} vs {b:?} (tol={tol})"
                );
            }
            fft.inverse(&mut fast);
            for (k, (a, b)) in fast.iter().zip(&orig).enumerate() {
                assert!(
                    (a.re - b.re).abs() < 1e-5 && (a.im - b.im).abs() < 1e-5,
                    "n={n} idx={k} roundtrip mismatch: {a:?} vs {b:?}"
                );
            }
        }

        // Exercise SampleRing wrap-around and dynamic growth with frames > 2 * block_length.
        let mut ring = SampleRing::with_capacity(8);
        ring.push_slice(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        let mut tmp = [0.0f32; 3];
        ring.pop_into(&mut tmp);
        assert_eq!(tmp, [1.0, 2.0, 3.0]);
        ring.push_slice(&[6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
        let mut rest = vec![0.0f32; ring.len()];
        ring.pop_into(&mut rest);
        assert_eq!(rest, (4..=14).map(|x| x as f32).collect::<Vec<_>>());
    }

    fn convolve_reference(ir: &PreprocessedIr, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
        let nch = ir.num_channels;
        let b = ir.block_length;
        let n = ir.fft_length;
        let nyq = n / 2;
        let np = ir.num_partitions;
        let total = input[0].len();
        assert_eq!(total % b, 0);
        let fft = ReferenceFft::new(n);
        let mut fdl_re = vec![vec![vec![0.0f32; nyq]; np]; nch];
        let mut fdl_im = vec![vec![vec![0.0f32; nyq]; np]; nch];
        let mut overlap = vec![vec![0.0f32; b]; nch];
        let mut scratch = vec![Complex32::default(); n];
        let mut acc_re = vec![0.0f32; nyq];
        let mut acc_im = vec![0.0f32; nyq];
        let mut out = vec![vec![0.0f32; total]; nch];
        let mut head = 0usize;

        for blk in 0..(total / b) {
            let off = blk * b;
            for c in 0..nch {
                scratch.fill(Complex32::default());
                for i in 0..b {
                    scratch[i].re = input[c][off + i];
                }
                fft.forward(&mut scratch);
                scratch[0].im = scratch[nyq].re;
                for k in 0..nyq {
                    fdl_re[c][head][k] = scratch[k].re;
                    fdl_im[c][head][k] = scratch[k].im;
                }
                acc_re.fill(0.0);
                acc_im.fill(0.0);
                let mut slot = head;
                for p in 0..np {
                    let nb = (ir.partition_bins[p] as usize).min(nyq);
                    if nb > 0 {
                        let ir_off = ir.partition_offsets[p];
                        let h = &ir.channels[c][ir_off..ir_off + nb];
                        let hr: Vec<f32> = h.iter().map(|z| z.re).collect();
                        let hi: Vec<f32> = h.iter().map(|z| z.im).collect();
                        acc_re[0] += fdl_re[c][slot][0] * hr[0];
                        acc_im[0] += fdl_im[c][slot][0] * hi[0];
                        if nb > 1 {
                            complex_mac_slice_ref(
                                &fdl_re[c][slot][1..nb],
                                &fdl_im[c][slot][1..nb],
                                &hr[1..nb],
                                &hi[1..nb],
                                &mut acc_re[1..nb],
                                &mut acc_im[1..nb],
                            );
                        }
                    }
                    slot = if slot == 0 { np - 1 } else { slot - 1 };
                }
                scratch[0] = Complex32::new(acc_re[0], 0.0);
                for k in 1..nyq {
                    scratch[k] = Complex32::new(acc_re[k], acc_im[k]);
                    scratch[n - k] = Complex32::new(acc_re[k], -acc_im[k]);
                }
                scratch[nyq] = Complex32::new(acc_im[0], 0.0);
                fft.inverse(&mut scratch);
                for i in 0..b {
                    out[c][off + i] = scratch[i].re + overlap[c][i];
                    overlap[c][i] = scratch[b + i].re;
                }
            }
            head = (head + 1) % np;
        }
        out
    }

    #[test]
    fn fft_and_partitioned_convolver_match_reference_within_1e5() {
        // 1. Complex FFT/IFFT parity against NEON/scalar ReferenceFft on normalized inputs.
        for n in [2usize, 4, 8, 16, 64, 256, 1024, 2048, 4096] {
            let fft = Radix2Fft::new(n);
            let ref_fft = ReferenceFft::new(n);
            let scale = 1.0 / (n as f32).sqrt();
            let orig: Vec<Complex32> = (0..n)
                .map(|i| {
                    Complex32::new(
                        ((i as f32) * 0.31 + 0.1).sin() * scale,
                        ((i as f32) * 0.73 - 0.2).cos() * scale,
                    )
                })
                .collect();
            let mut got = orig.clone();
            let mut want = orig.clone();
            fft.forward(&mut got);
            ref_fft.forward(&mut want);
            let max_fwd = got
                .iter()
                .zip(&want)
                .fold(0.0f32, |m, (a, b)| m.max((a.re - b.re).abs()).max((a.im - b.im).abs()));
            assert!(max_fwd < 1e-5, "n={n} fwd max err {max_fwd} >= 1e-5");

            fft.inverse(&mut got);
            ref_fft.inverse(&mut want);
            let max_inv = got
                .iter()
                .zip(&want)
                .fold(0.0f32, |m, (a, b)| m.max((a.re - b.re).abs()).max((a.im - b.im).abs()));
            assert!(max_inv < 1e-5, "n={n} inv max err {max_inv} >= 1e-5");
        }

        // 2. PartitionedConvolver parity across multiple partition sizes, truncated tail bins,
        // silent/active alternation, FDL ring wrapping (> 4 full revolutions), and uneven chunk sizes.
        for &(block_len, num_parts, precision) in &[
            (16usize, 4usize, IrPrecision::Float32),
            (64, 5, IrPrecision::Float32),
            (256, 3, IrPrecision::BFloat16),
            (1024, 4, IrPrecision::Float32),
        ] {
            let ir_len = block_len * (num_parts - 1) + block_len / 2 + 3;
            let mut ir_ch0 = vec![0.0f32; ir_len];
            let mut ir_ch1 = vec![0.0f32; ir_len];
            for i in 0..ir_len {
                let t = i as f32 / (ir_len as f32);
                let env = (-t * 3.5).exp() * 0.08;
                ir_ch0[i] = env * ((i as f32) * 0.19).sin() + env * 0.3 * ((i as f32) * 1.13).cos();
                ir_ch1[i] = env * ((i as f32) * 0.41 + 0.5).cos() - env * 0.25 * ((i as f32) * 0.87).sin();
            }
            let mut ir = PreprocessedIr::from_time_domain(48_000, block_len, &[ir_ch0, ir_ch1], precision).unwrap();
            // Truncate the final partition's high-frequency tail bins.
            let last_p = ir.num_partitions - 1;
            let keep = (block_len / 3).max(1);
            let old_bins = ir.partition_bins[last_p] as usize;
            ir.partition_bins[last_p] = keep as u16;
            ir.channel_stride_bins -= old_bins - keep;
            for ch in &mut ir.channels {
                ch.truncate(ir.channel_stride_bins);
            }

            let num_blocks = num_parts * 4 + 3;
            let total = num_blocks * block_len;
            let mut inp = vec![vec![0.0f32; total]; 2];
            for blk in 0..num_blocks {
                // Leave a couple of silent blocks to exercise `fdl_active` gating and wrap-around.
                if blk == num_parts || blk == num_parts * 2 + 1 {
                    continue;
                }
                for i in 0..block_len {
                    let idx = blk * block_len + i;
                    inp[0][idx] = ((idx as f32) * 0.13).sin() * 0.25 + ((idx as f32) * 0.57).cos() * 0.1;
                    inp[1][idx] = ((idx as f32) * 0.29 + 0.7).cos() * 0.2 - ((idx as f32) * 0.91).sin() * 0.1;
                }
            }

            let want = convolve_reference(&ir, &inp);
            // Case A: variable multiples of `block_length` (0 latency; exercises `SampleRing` growth/wrap
            // when a call exceeds `2 * block_length`).
            let mut conv = PartitionedConvolver::new(ir.clone());
            let mut got = vec![Vec::with_capacity(total); 2];
            let chunk_pattern = [block_len, block_len * 3, block_len * 2, block_len];
            let mut pos = 0usize;
            let mut ci = 0usize;
            while pos < total {
                let take = chunk_pattern[ci % chunk_pattern.len()].min(total - pos);
                ci += 1;
                let in_slice = vec![inp[0][pos..pos + take].to_vec(), inp[1][pos..pos + take].to_vec()];
                let mut out_slice = vec![vec![0.0f32; take]; 2];
                conv.process_channels(&in_slice, &mut out_slice, take);
                got[0].extend_from_slice(&out_slice[0]);
                got[1].extend_from_slice(&out_slice[1]);
                pos += take;
            }
            for c in 0..2 {
                assert_eq!(got[c].len(), want[c].len());
                let max_err = got[c]
                    .iter()
                    .zip(&want[c])
                    .fold(0.0f32, |m, (&a, &b)| m.max((a - b).abs()));
                assert!(
                    max_err < 1e-5,
                    "block_len={block_len} parts={num_parts} {precision:?} ch={c} (multiples): max err {max_err} >= 1e-5"
                );
            }

            // Case B: fixed sub-block engine frames (`block_len / 2`, priming latency = `block_len / 2`).
            let sub = block_len / 2;
            let mut conv_sub = PartitionedConvolver::new(ir);
            let mut got_sub = vec![Vec::with_capacity(total); 2];
            for off in (0..total).step_by(sub) {
                let in_slice = vec![inp[0][off..off + sub].to_vec(), inp[1][off..off + sub].to_vec()];
                let mut out_slice = vec![vec![0.0f32; sub]; 2];
                conv_sub.process_channels(&in_slice, &mut out_slice, sub);
                got_sub[0].extend_from_slice(&out_slice[0]);
                got_sub[1].extend_from_slice(&out_slice[1]);
            }
            for c in 0..2 {
                assert!(got_sub[c][..sub].iter().all(|&x| x == 0.0));
                let max_err = got_sub[c][sub..]
                    .iter()
                    .zip(&want[c][..total - sub])
                    .fold(0.0f32, |m, (&a, &b)| m.max((a - b).abs()));
                assert!(
                    max_err < 1e-5,
                    "block_len={block_len} parts={num_parts} {precision:?} ch={c} (sub={sub}): max err {max_err} >= 1e-5"
                );
            }
        }
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn vdsp_fft_setup_is_send_sync_and_drops_cleanly() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<vdsp::VdspFftSetup>();
        assert_send_sync::<Radix2Fft>();

        // Verify owned setup Drop (calls vDSP_destroy_fftsetup) and concurrent cached FFT calls.
        let owned = vdsp::VdspFftSetup::new(8);
        drop(owned);

        let fft = std::sync::Arc::new(Radix2Fft::new(256));
        let handles: Vec<_> = (0..4)
            .map(|t| {
                let fft = fft.clone();
                std::thread::spawn(move || {
                    let mut buf: Vec<Complex32> = (0..256)
                        .map(|i| Complex32::new(((i + t) as f32 * 0.1).sin(), 0.0))
                        .collect();
                    let orig = buf.clone();
                    fft.forward(&mut buf);
                    fft.inverse(&mut buf);
                    for (a, b) in buf.iter().zip(&orig) {
                        assert!((a.re - b.re).abs() < 1e-5 && (a.im - b.im).abs() < 1e-5);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }
}
