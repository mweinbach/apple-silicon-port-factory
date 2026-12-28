#!/usr/bin/env bash
# Build a pinned, minimal, LGPL-2.1+ FFmpeg 9.0.1 dylib set for Apple Silicon
# (libavutil 61, libavcodec 63, libavformat 63, libswscale 10, libswresample 7)
# with only the decoders, demuxers, parsers, and bitstream filters referenced by
# the Blood `win32-*` media packages and `blood/packages/port-runner/native/ffmpeg_opt_bridge.c`.
#
# Avoids Homebrew's GPLv3/version3 FFmpeg build and its external codec/TLS tree,
# pins MACOSX_DEPLOYMENT_TARGET (default 27.0), rewrites inter-library links to
# @loader_path so the dylibs are relocatable, and verifies every ABI major
# version, struct size/offset, symbol, component, and LGPL license string.
#
# Usage:
#   scripts/build_ffmpeg.sh [--archives DIR]
#   PREFIX=/opt/ffmpeg-9.0.1 MACOSX_DEPLOYMENT_TARGET=27.0 scripts/build_ffmpeg.sh
#
# Select the built libraries at runtime via:
#   PORT_FFMPEG_LIB_DIR="$PREFIX/lib"
set -euo pipefail

FFMPEG_VERSION=${FFMPEG_VERSION:-9.0.1}
# Verified against upstream ffmpeg-9.0.1.tar.xz (Homebrew/homebrew-core 9989cb082e65).
FFMPEG_SHA256=${FFMPEG_SHA256:-cf38e0e28c7e5605942c4a77755349b0145804a397af37eb1fb4c77cb237f635}
FFMPEG_URL=${FFMPEG_URL:-"https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz"}

ARCHIVES=
while [[ $# -gt 0 ]]; do
    case "$1" in
        --archives)
            [[ $# -ge 2 ]] || { echo "error: --archives requires a directory" >&2; exit 2; }
            ARCHIVES=$(cd "$2" && pwd)
            shift 2
            ;;
        -h|--help)
            sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            exit 2
            ;;
    esac
done

ARCH=${ARCH:-arm64}
case "$ARCH" in
    arm64|aarch64)
        CLANG_ARCH=arm64
        FF_ARCH=aarch64
        ARCH_FLAGS=(--enable-neon)
        ;;
    *)
        echo "error: unsupported ARCH=$ARCH (expected arm64)" >&2
        exit 2
        ;;
esac

MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-27.0}
WORK=${WORK:-"$HOME/.local/src/ffmpeg-${FFMPEG_VERSION}"}
PREFIX=${PREFIX:-"$HOME/.local/opt/ffmpeg-${FFMPEG_VERSION}"}
JOBS=${JOBS:-"$(sysctl -n hw.ncpu)"}

for tool in clang make tar shasum install_name_tool otool codesign python3; do
    command -v "$tool" >/dev/null || { echo "error: $tool not found" >&2; exit 1; }
done
if [[ -z $ARCHIVES ]]; then
    command -v curl >/dev/null || { echo "error: curl not found" >&2; exit 1; }
fi
VTOOL=$(command -v vtool || xcrun -f vtool 2>/dev/null || true)
[[ -n $VTOOL ]] || { echo "error: vtool not found" >&2; exit 1; }

mkdir -p "$WORK"
TARBALL="$WORK/ffmpeg-${FFMPEG_VERSION}.tar.xz"
if [[ ! -f $TARBALL ]]; then
    if [[ -n $ARCHIVES ]]; then
        cp "$ARCHIVES/ffmpeg-${FFMPEG_VERSION}.tar.xz" "$TARBALL"
    else
        echo "== downloading $FFMPEG_URL"
        curl --fail --location --retry 3 "$FFMPEG_URL" -o "$TARBALL.part"
        mv "$TARBALL.part" "$TARBALL"
    fi
fi

echo "== verifying SHA-256 of $(basename "$TARBALL")"
printf '%s  %s\n' "$FFMPEG_SHA256" "$TARBALL" | shasum -a 256 -c -

SRC="$WORK/src"
BUILD="$WORK/build-${CLANG_ARCH}"
if [[ ! -f $SRC/configure ]]; then
    echo "== extracting source into $SRC"
    rm -rf "$SRC"
    mkdir -p "$SRC"
    tar -xJf "$TARBALL" -C "$SRC" --strip-components=1
fi

rm -rf "$BUILD" "$PREFIX"
mkdir -p "$BUILD"

# Decoders referenced by win32-rt:
# - mediadecoders (Cohtml), mp3dmod, l3codeca_acm: h264, vp8, vp9, mp3float, mp3, aac, vorbis, opus
# - winegstreamer: indeo5
# - wmadmod: wmav1, wmav2, wmapro, wmalossless
# - winedmo probing of uncompressed WAV/AVI tracks: pcm_*, rawvideo
DECODERS="h264,vp8,vp9,mp3float,mp3,aac,vorbis,opus,indeo5,wmav1,wmav2,wmapro,wmalossless,pcm_u8,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,rawvideo"
# Demuxers referenced by mediadecoders/demuxer.rs and winedmo/av.rs
# (matroska covers matroska+webm; mov covers mov+mp4+m4a+3gp+3g2+mj2; mpegps registers name "mpeg").
DEMUXERS="matroska,mov,avi,wav,asf,mpegps,mp3"
# Parsers needed by avformat_find_stream_info across the enabled containers.
PARSERS="h264,vp8,vp9,aac,aac_latm,mpegaudio,mpegvideo,vorbis,opus"
# Bitstream filters referenced by winedmo/av.rs.
BSFS="h264_mp4toannexb"

echo "== configuring minimal LGPL-2.1+ FFmpeg $FFMPEG_VERSION ($CLANG_ARCH, macOS $MACOSX_DEPLOYMENT_TARGET)"
(
    cd "$BUILD"
    "$SRC/configure" \
        --prefix="$PREFIX" \
        --cc=clang \
        --cxx=clang++ \
        --arch="$FF_ARCH" \
        --target-os=darwin \
        --extra-cflags="-arch $CLANG_ARCH -mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET" \
        --extra-ldflags="-arch $CLANG_ARCH -mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET" \
        "${ARCH_FLAGS[@]}" \
        --disable-gpl \
        --disable-nonfree \
        --disable-version3 \
        --disable-everything \
        --disable-programs \
        --disable-doc \
        --disable-network \
        --disable-autodetect \
        --disable-debug \
        --disable-avdevice \
        --disable-avfilter \
        --disable-videotoolbox \
        --disable-audiotoolbox \
        --disable-coreimage \
        --disable-appkit \
        --disable-avfoundation \
        --disable-iconv \
        --disable-bzlib \
        --disable-lzma \
        --enable-pthreads \
        --enable-zlib \
        --enable-shared \
        --disable-static \
        --enable-pic \
        --enable-avutil \
        --enable-avcodec \
        --enable-avformat \
        --enable-swscale \
        --enable-swresample \
        --enable-decoder="$DECODERS" \
        --enable-demuxer="$DEMUXERS" \
        --enable-parser="$PARSERS" \
        --enable-bsf="$BSFS"
)

echo "== building ($JOBS jobs)"
make -C "$BUILD" -j"$JOBS"
echo "== installing to $PREFIX"
make -C "$BUILD" install

DYLIBS=(
    libavutil.61.dylib
    libavcodec.63.dylib
    libavformat.63.dylib
    libswscale.10.dylib
    libswresample.7.dylib
)

echo "== rewriting install names to @loader_path and re-signing"
for lib in "${DYLIBS[@]}"; do
    target="$PREFIX/lib/$lib"
    [[ -e $target ]] || { echo "error: missing expected library $target" >&2; exit 1; }
    real=$(cd "$PREFIX/lib" && python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$target")
    install_name_tool -id "@rpath/$lib" "$real"
    for dep in "${DYLIBS[@]}"; do
        install_name_tool -change "$PREFIX/lib/$dep" "@loader_path/$dep" "$real" 2>/dev/null || true
    done
    codesign --force --sign - --timestamp=none "$real"
done

echo "== checking Mach-O minos and linked dependencies"
for lib in "${DYLIBS[@]}"; do
    target="$PREFIX/lib/$lib"
    "$VTOOL" -show-build "$target" | grep -q "minos ${MACOSX_DEPLOYMENT_TARGET}$" || {
        echo "error: unexpected minos in $lib:" >&2
        "$VTOOL" -show-build "$target" >&2
        exit 1
    }
    bad=$(otool -L "$target" | tail -n +3 | awk '{print $1}' | grep -Ev '^(@loader_path/lib(avutil\.61|avcodec\.63|avformat\.63|swscale\.10|swresample\.7)\.dylib|/usr/lib/lib(System\.B|z\.1)\.dylib|/System/Library/Frameworks/(CoreFoundation|CoreVideo|CoreMedia)\.framework/Versions/A/(CoreFoundation|CoreVideo|CoreMedia))$' || true)
    if [[ -n $bad ]]; then
        echo "error: unexpected dynamic dependency in $lib: $bad" >&2
        exit 1
    fi
    codesign --verify --strict "$target"
done

echo "== verifying FFmpeg 9.0.1 ABI offsets, symbols, components, and LGPL license"
PROBE_C="$BUILD/abi_probe.c"
PROBE_BIN="$BUILD/abi_probe"
cat > "$PROBE_C" <<'EOF'
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <libavutil/avutil.h>
#include <libavutil/channel_layout.h>
#include <libavutil/dict.h>
#include <libavutil/error.h>
#include <libavutil/frame.h>
#include <libavutil/mem.h>
#include <libavutil/rational.h>
#include <libavutil/version.h>
#include <libavcodec/avcodec.h>
#include <libavcodec/bsf.h>
#include <libavcodec/codec_par.h>
#include <libavcodec/packet.h>
#include <libavcodec/version_major.h>
#include <libavformat/avformat.h>
#include <libavformat/avio.h>
#include <libavformat/version_major.h>
#include <libswscale/swscale.h>
#include <libswscale/version_major.h>
#include <libswresample/swresample.h>
#include <libswresample/version_major.h>

_Static_assert(LIBAVUTIL_VERSION_MAJOR == 61, "avutil major");
_Static_assert(LIBAVCODEC_VERSION_MAJOR == 63, "avcodec major");
_Static_assert(LIBAVFORMAT_VERSION_MAJOR == 63, "avformat major");
_Static_assert(LIBSWSCALE_VERSION_MAJOR == 10, "swscale major");
_Static_assert(LIBSWRESAMPLE_VERSION_MAJOR == 7, "swresample major");
_Static_assert(AV_INPUT_BUFFER_PADDING_SIZE == 64, "AV_INPUT_BUFFER_PADDING_SIZE");
_Static_assert(sizeof(AVChannelLayout) == 24, "AVChannelLayout size");
_Static_assert(sizeof(AVRational) == 8, "AVRational size");

_Static_assert(sizeof(AVFrame) == 424, "AVFrame size");
_Static_assert(offsetof(AVFrame, data) == 0, "AVFrame.data");
_Static_assert(offsetof(AVFrame, linesize) == 64, "AVFrame.linesize");
_Static_assert(offsetof(AVFrame, extended_data) == 96, "AVFrame.extended_data");
_Static_assert(offsetof(AVFrame, width) == 104, "AVFrame.width");
_Static_assert(offsetof(AVFrame, height) == 108, "AVFrame.height");
_Static_assert(offsetof(AVFrame, nb_samples) == 112, "AVFrame.nb_samples");
_Static_assert(offsetof(AVFrame, format) == 116, "AVFrame.format");
_Static_assert(offsetof(AVFrame, pts) == 136, "AVFrame.pts");
_Static_assert(offsetof(AVFrame, sample_rate) == 180, "AVFrame.sample_rate");
_Static_assert(offsetof(AVFrame, ch_layout) == 384, "AVFrame.ch_layout");

_Static_assert(sizeof(AVPacket) == 104, "AVPacket size");
_Static_assert(offsetof(AVPacket, pts) == 8, "AVPacket.pts");
_Static_assert(offsetof(AVPacket, dts) == 16, "AVPacket.dts");
_Static_assert(offsetof(AVPacket, data) == 24, "AVPacket.data");
_Static_assert(offsetof(AVPacket, size) == 32, "AVPacket.size");
_Static_assert(offsetof(AVPacket, stream_index) == 36, "AVPacket.stream_index");
_Static_assert(offsetof(AVPacket, flags) == 40, "AVPacket.flags");
_Static_assert(offsetof(AVPacket, side_data) == 48, "AVPacket.side_data");
_Static_assert(offsetof(AVPacket, side_data_elems) == 56, "AVPacket.side_data_elems");
_Static_assert(offsetof(AVPacket, duration) == 64, "AVPacket.duration");

_Static_assert(sizeof(AVPacketSideData) == 24, "AVPacketSideData size");
_Static_assert(offsetof(AVPacketSideData, data) == 0, "AVPacketSideData.data");
_Static_assert(offsetof(AVPacketSideData, size) == 8, "AVPacketSideData.size");
_Static_assert(offsetof(AVPacketSideData, type) == 16, "AVPacketSideData.type");

_Static_assert(sizeof(AVCodecContext) == 864, "AVCodecContext size");
_Static_assert(offsetof(AVCodecContext, codec_tag) == 28, "AVCodecContext.codec_tag");
_Static_assert(offsetof(AVCodecContext, bit_rate) == 56, "AVCodecContext.bit_rate");
_Static_assert(offsetof(AVCodecContext, extradata) == 72, "AVCodecContext.extradata");
_Static_assert(offsetof(AVCodecContext, extradata_size) == 80, "AVCodecContext.extradata_size");
_Static_assert(offsetof(AVCodecContext, pkt_timebase) == 92, "AVCodecContext.pkt_timebase");
_Static_assert(offsetof(AVCodecContext, width) == 112, "AVCodecContext.width");
_Static_assert(offsetof(AVCodecContext, height) == 116, "AVCodecContext.height");
_Static_assert(offsetof(AVCodecContext, sample_rate) == 344, "AVCodecContext.sample_rate");
_Static_assert(offsetof(AVCodecContext, ch_layout) == 352, "AVCodecContext.ch_layout");
_Static_assert(offsetof(AVCodecContext, block_align) == 380, "AVCodecContext.block_align");
_Static_assert(offsetof(AVCodecContext, bits_per_coded_sample) == 648, "AVCodecContext.bits_per_coded_sample");
_Static_assert(offsetof(AVCodecContext, thread_count) == 656, "AVCodecContext.thread_count");

_Static_assert(sizeof(AVFormatContext) == 480, "AVFormatContext size");
_Static_assert(offsetof(AVFormatContext, iformat) == 8, "AVFormatContext.iformat");
_Static_assert(offsetof(AVFormatContext, pb) == 32, "AVFormatContext.pb");
_Static_assert(offsetof(AVFormatContext, nb_streams) == 44, "AVFormatContext.nb_streams");
_Static_assert(offsetof(AVFormatContext, streams) == 48, "AVFormatContext.streams");
_Static_assert(offsetof(AVFormatContext, duration) == 104, "AVFormatContext.duration");
_Static_assert(offsetof(AVFormatContext, flags) == 128, "AVFormatContext.flags");
_Static_assert(offsetof(AVFormatContext, format_whitelist) == 344, "AVFormatContext.format_whitelist");
_Static_assert(offsetof(AVFormatContext, io_open) == 448, "AVFormatContext.io_open");

_Static_assert(sizeof(AVStream) == 216, "AVStream size");
_Static_assert(offsetof(AVStream, codecpar) == 16, "AVStream.codecpar");
_Static_assert(offsetof(AVStream, time_base) == 32, "AVStream.time_base");
_Static_assert(offsetof(AVStream, duration) == 48, "AVStream.duration");
_Static_assert(offsetof(AVStream, sample_aspect_ratio) == 72, "AVStream.sample_aspect_ratio");
_Static_assert(offsetof(AVStream, metadata) == 80, "AVStream.metadata");
_Static_assert(offsetof(AVStream, avg_frame_rate) == 88, "AVStream.avg_frame_rate");

_Static_assert(sizeof(AVCodecParameters) == 184, "AVCodecParameters size");
_Static_assert(offsetof(AVCodecParameters, codec_type) == 0, "AVCodecParameters.codec_type");
_Static_assert(offsetof(AVCodecParameters, codec_id) == 4, "AVCodecParameters.codec_id");
_Static_assert(offsetof(AVCodecParameters, codec_tag) == 8, "AVCodecParameters.codec_tag");
_Static_assert(offsetof(AVCodecParameters, extradata) == 16, "AVCodecParameters.extradata");
_Static_assert(offsetof(AVCodecParameters, extradata_size) == 24, "AVCodecParameters.extradata_size");
_Static_assert(offsetof(AVCodecParameters, format) == 44, "AVCodecParameters.format");
_Static_assert(offsetof(AVCodecParameters, bit_rate) == 48, "AVCodecParameters.bit_rate");
_Static_assert(offsetof(AVCodecParameters, bits_per_coded_sample) == 56, "AVCodecParameters.bits_per_coded_sample");
_Static_assert(offsetof(AVCodecParameters, bits_per_raw_sample) == 60, "AVCodecParameters.bits_per_raw_sample");
_Static_assert(offsetof(AVCodecParameters, width) == 72, "AVCodecParameters.width");
_Static_assert(offsetof(AVCodecParameters, height) == 76, "AVCodecParameters.height");
_Static_assert(offsetof(AVCodecParameters, sample_aspect_ratio) == 80, "AVCodecParameters.sample_aspect_ratio");
_Static_assert(offsetof(AVCodecParameters, ch_layout) == 128, "AVCodecParameters.ch_layout");
_Static_assert(offsetof(AVCodecParameters, sample_rate) == 152, "AVCodecParameters.sample_rate");
_Static_assert(offsetof(AVCodecParameters, block_align) == 156, "AVCodecParameters.block_align");

_Static_assert(offsetof(AVIOContext, buffer) == 8, "AVIOContext.buffer");
_Static_assert(offsetof(AVBSFContext, par_in) == 24, "AVBSFContext.par_in");
_Static_assert(offsetof(AVBSFContext, par_out) == 32, "AVBSFContext.par_out");
_Static_assert(offsetof(AVBSFContext, time_base_in) == 40, "AVBSFContext.time_base_in");

int main(void) {
    const char *lic = avutil_license();
    if (!lic || !strstr(lic, "LGPL version 2.1")) {
        fprintf(stderr, "unexpected license: %s\n", lic ? lic : "(null)");
        return 1;
    }
    if ((avutil_version() >> 16) != 61 || (avcodec_version() >> 16) != 63 ||
        (avformat_version() >> 16) != 63 || (swscale_version() >> 16) != 10 ||
        (swresample_version() >> 16) != 7) {
        fprintf(stderr, "runtime major version mismatch\n");
        return 1;
    }
    const enum AVCodecID codecs[] = {
        AV_CODEC_ID_H264, AV_CODEC_ID_VP8, AV_CODEC_ID_VP9, AV_CODEC_ID_MP3,
        AV_CODEC_ID_AAC, AV_CODEC_ID_VORBIS, AV_CODEC_ID_OPUS, AV_CODEC_ID_INDEO5,
        AV_CODEC_ID_WMAV1, AV_CODEC_ID_WMAV2, AV_CODEC_ID_WMAPRO, AV_CODEC_ID_WMALOSSLESS,
    };
    for (size_t i = 0; i < sizeof(codecs) / sizeof(codecs[0]); i++) {
        if (!avcodec_find_decoder(codecs[i])) {
            fprintf(stderr, "missing decoder for codec_id %d\n", codecs[i]);
            return 1;
        }
    }
    const char *demuxers[] = {"matroska", "webm", "mp4", "mov", "avi", "wav", "asf", "mpeg", "mp3"};
    for (size_t i = 0; i < sizeof(demuxers) / sizeof(demuxers[0]); i++) {
        if (!av_find_input_format(demuxers[i])) {
            fprintf(stderr, "missing demuxer %s\n", demuxers[i]);
            return 1;
        }
    }
    if (!av_bsf_get_by_name("h264_mp4toannexb")) {
        fprintf(stderr, "missing bsf h264_mp4toannexb\n");
        return 1;
    }
    const void *volatile syms[] = {
        (void *)av_malloc, (void *)av_mallocz, (void *)av_free,
        (void *)av_frame_alloc, (void *)av_frame_free, (void *)av_frame_unref,
        (void *)av_channel_layout_default, (void *)av_channel_layout_uninit, (void *)av_strerror,
        (void *)av_dict_get, (void *)avcodec_alloc_context3, (void *)avcodec_free_context,
        (void *)avcodec_open2, (void *)avcodec_send_packet, (void *)avcodec_receive_frame,
        (void *)avcodec_flush_buffers, (void *)av_packet_alloc, (void *)av_packet_free,
        (void *)av_packet_unref, (void *)av_new_packet, (void *)av_get_bits_per_sample,
        (void *)avcodec_parameters_copy, (void *)av_bsf_alloc, (void *)av_bsf_init,
        (void *)av_bsf_send_packet, (void *)av_bsf_receive_packet, (void *)av_bsf_flush,
        (void *)av_bsf_free, (void *)avformat_alloc_context, (void *)avformat_free_context,
        (void *)avformat_open_input, (void *)avformat_find_stream_info, (void *)avformat_close_input,
        (void *)av_read_frame, (void *)avformat_seek_file, (void *)av_codec_get_tag,
        (void *)avformat_get_riff_audio_tags, (void *)avformat_get_mov_audio_tags,
        (void *)avformat_get_riff_video_tags, (void *)avformat_get_mov_video_tags,
        (void *)avio_alloc_context, (void *)avio_context_free,
        (void *)sws_getContext, (void *)sws_scale, (void *)sws_freeContext,
        (void *)swr_alloc_set_opts2, (void *)swr_init, (void *)swr_convert, (void *)swr_free,
    };
    (void)syms;
    printf("ABI probe OK (%s)\n", lic);
    return 0;
}
EOF
clang -arch "$CLANG_ARCH" -std=c11 -I"$PREFIX/include" "$PROBE_C" \
    -L"$PREFIX/lib" -Wl,-rpath,"$PREFIX/lib" \
    -lavutil -lavcodec -lavformat -lswscale -lswresample \
    -o "$PROBE_BIN"
"$PROBE_BIN"
rm -f "$PROBE_C" "$PROBE_BIN"

echo "== installed minimal LGPL-2.1+ FFmpeg $FFMPEG_VERSION into $PREFIX/lib"
echo "   export PORT_FFMPEG_LIB_DIR=\"$PREFIX/lib\""
