#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
// Independent integer model. Coordinates are the snapped 8-bit fractions.
// Each active finite value is in units of 2^-24. The weights add 16 bits.
#include <algorithm>
#include <array>
#include <bit>
#include <cstdint>
#include <cstdio>
#include <cstdlib>

using Word = uint32_t;
using Vec = std::array<Word, 4>;
struct Input {
    Vec values[4];
    Vec config;
};
struct Output {
    Vec color, unchecked, check;
};
static_assert(sizeof(Input) == 80 && sizeof(Output) == 48);
constexpr Word rows = 1u << 17;
constexpr Word sign = 0x80000000u;
constexpr Word inf = 0x7f800000u;
constexpr Word nanBits = 0x7fc00000u;
static void require(bool ok, const char *what) {
    if (!ok) {
        std::fprintf(stderr, "%s\n", what);
        std::exit(1);
    }
}

// Every packed half, E5M6 and E5M5 code, preserving the zero sign.
// Quiet NaN payloads are deliberately distinct from canonical NaNs.
static Word expand(Word code, Word p, bool half) {
    Word s = half ? (code >> 15) << 31 : 0u;
    Word exp = (code >> p) & 31u;
    Word frac = (code & ((1u << p) - 1u)) << (23u - p);
    if (exp == 31u) return s | inf | frac | (frac ? 1u << 22 : 0u);
    if (exp == 0 && frac == 0) return s;
    if (exp == 0) {
        Word n = std::countl_zero(frac) - 8;
        return s | ((113u - n) << 23) | ((frac << n) & 0x7fffffu);
    }
    return s | ((exp + 112u) << 23) | frac;
}

static uint64_t finiteUnits(Word bits) {
    Word e = (bits >> 23) & 255u;
    if (!e) return 0;
    require(e >= 103 && e <= 142, "component outside packed finite range");
    return uint64_t(0x800000u | (bits & 0x7fffffu)) << (e - 103u) >> 23u;
}

static Word rounded(int64_t units, bool allNegativeZero) {
    if (units == 0) return allNegativeZero ? sign : 0u;
    uint64_t n = units < 0 ? -units : units;
    int top = 63 - std::countl_zero(n);
    int shift = top - 23;
    uint64_t sig = shift > 0 ? n >> shift : n << (-shift);
    if (shift > 0) {
        uint64_t midpoint = uint64_t(1) << (shift - 1);
        uint64_t tail = n - (sig << shift);
        if (tail > midpoint || (tail == midpoint && (sig & 1))) ++sig;
    }
    // Addition also carries an overflowing significand into the exponent.
    return (units < 0 ? sign : 0u) | (Word((top - 40 + 126) << 23) + Word(sig));
}

struct Expected {
    Vec color;
    Word mask;
    bool eligible;
};
static Expected oracle(const Input &in) {
    auto [x, y, rgb, kind] = in.config;
    require(kind <= 7 && x < 256 && y < 256 && rgb <= 1, "invalid case");
    Expected out = {{}, 0, (x | y) != 0};
    for (Word lane = 0; lane < 4; ++lane) {
        int64_t sum = 0;
        bool allNegativeZero = true;
        Word special = 0, lo = 255, hi = 0;
        for (Word i = 0; i < 4; ++i) {
            Word w = ((i & 1) ? x : 256 - x) * ((i & 2) ? y : 256 - y);
            if (!w) continue;
            Word raw = in.values[i][lane], v = raw & ~sign;
            out.mask |= 1u << i;
            if (v >= inf) {
                special |= v > inf ? 3u : (raw & sign) ? 2u : 1u;
                continue;
            }
            if (v != 0) {
                lo = std::min(lo, v >> 23);
                hi = std::max(hi, v >> 23);
            }
            int64_t term = int64_t(finiteUnits(v) * w);
            sum += (raw & sign) ? -term : term;
            allNegativeZero &= raw == sign;
        }
        if (special || hi > std::max(lo, 113u) + (rgb ? 9u : 4u)) out.eligible = false;
        out.color[lane] = !x && !y ? in.values[0][lane]
            : special == 3 ? nanBits : special == 2 ? sign | inf
            : special == 1 ? inf : rounded(sum, allNegativeZero);
    }
    return out;
}

static Word nextWord(Word &n) {
    n ^= n << 13;
    n ^= n >> 17;
    n ^= n << 5;
    return n;
}

static Input makeInput(Word row) {
    Input in = {};
    Word state = 0x413fb1u + row;
    Word kind = row >> 14;
    Word rgb = kind >= 5;
    Word x = row & 255u, y = ((row >> 8) + row * 17u) & 255u;
    for (Word i = 0; i < 4; ++i) {
        for (Word k = 0; k < 4; ++k) {
            Word r = nextWord(state);
            Word p = rgb ? (k == 2 ? 5u : 6u) : 10u;
            Word bits;
            if (kind == 0) {
                bits = expand(row * 4 + ((i + k) & 3u), p, true);
            } else if (kind == 1 || kind == 5) {
                Word gap = rgb ? 9u : 4u;
                Word e = 1u + ((i == 0) ? 0u : (i == 1) ? gap : (r >> 10) % (gap + 1u));
                bits = expand((e << p) | (r & ((1u << p) - 1u)), p, !rgb);
                if (!rgb) bits |= r & sign;
            } else if (kind == 2) {
                // RGB9E5. The value is an integer times 2^(shared - 24).
                Word shared = (row + i) & 31u;
                Word mantissa = r & 511u;
                bits = rounded(int64_t(mantissa) << (shared + 16u), false);
            } else if (kind == 3) {
                bits = ((row >> i) & 1u) ? sign : 0u;
                if (k == 1) bits = sign;
                if (k == 2) bits = (i & 1) ? 0xbc800000u : 0x3c800000u;
                if (k == 3) bits = expand(r & 1023u, 10, true) | (r & sign);
            } else if (kind == 4 || kind == 6) {
                bits = expand(r & 0xffffu, p, !rgb);
            } else {
                bits = expand((row * 4 + k + i) & 2047u, p, false);
            }
            in.values[i][k] = bits;
        }
    }
    if (row % 512u == 0) x = y = 0;
    if (kind == 3 && (row & 1u)) x = y = 128u;
    if (row == 1 || row == 2) {
        // The final difference needs 25 bits, one too many. Every
        // input is representable, including the R11 values after scaling.
        constexpr int a[] = {-34592, -1423, 51840, 63328};
        constexpr int b[] = {71, 68608, 119808, 86016};
        rgb = row == 2;
        x = rgb ? 103u : 159u;
        y = rgb ? 184u : 98u;
        for (Word i = 0; i < 4; ++i) {
            in.values[i].fill(0x3f800000u);
            float value = rgb ? float(b[i]) * 0.25f : float(a[i]);
            in.values[i][0] = std::bit_cast<Word>(value);
        }
    }
    in.config = {x, y, rgb, kind};
    return in;
}

static void check(id<MTLDevice> device, NSString *name) {
    NSError *error = nil;
    NSURL *url = [NSURL fileURLWithPath:name];
    auto lib = [device newLibraryWithURL:url error:&error];
    if (!lib) std::fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
    require(lib != nil, "load shader library");
    auto entry = [lib newFunctionWithName:@"plane"];
    require(entry != nil, "missing plane kernel");
    auto pipeline = [device newComputePipelineStateWithFunction:entry error:&error];
    if (!pipeline) std::fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
    require(pipeline && pipeline.maxTotalThreadsPerThreadgroup >= 64, "create compute pipeline");
    auto inputs = [device newBufferWithLength:sizeof(Input) * rows options:MTLResourceStorageModeShared];
    auto outputs = [device newBufferWithLength:sizeof(Output) * rows options:MTLResourceStorageModeShared];
    require(inputs && outputs, "allocate buffers");
    auto in = static_cast<Input *>(inputs.contents);
    auto out = static_cast<Output *>(outputs.contents);
    for (Word n = 0; n < rows; ++n) in[n] = makeInput(n);
    auto queue = [device newCommandQueue];
    auto command = [queue commandBuffer];
    auto enc = [command computeCommandEncoder];
    require(enc != nil, "create compute encoder");
    require(enc != nil, "create encoder");
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:inputs offset:0 atIndex:0];
    [enc setBuffer:outputs offset:0 atIndex:1];
    [enc dispatchThreadgroups:MTLSizeMake(rows / 64, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
    [enc endEncoding];
    [command commit];
    [command waitUntilCompleted];
    if (command.error) std::fprintf(stderr, "%s\n", command.error.localizedDescription.UTF8String);
    require(command.status == MTLCommandBufferStatusCompleted && !command.error, "complete dispatch");
    Word errors = 0, eligible = 0, visits = 0;
    for (Word n = 0; n < rows; ++n) {
        Input test = makeInput(n);
        auto ref = oracle(test);
        Word taps = std::popcount(ref.mask);
        require(out[n].check == Vec{ref.mask, taps, n, test.config[3]}, "tap mask or visit mismatch");
        eligible += ref.eligible;
        visits += taps;
        if (n == 1 || n == 2) {
            Word exact = n == 1 ? 0x4659d586u : 0x46a449b8u;
            Word bad = n == 1 ? 0x4659d584u : 0x46a449b7u;
            require(!ref.eligible && ref.color[0] == exact, "boundary reference changed");
            require(out[n].unchecked[0] == bad, "unchecked blend failed to separate");
            std::printf("boundary=%u expected=%08x unchecked=%08x\n", n, exact, bad);
        }
        for (Word k = 0; k < 4; ++k) {
            if (out[n].color[k] == ref.color[k]) continue;
            ++errors;
            if (errors <= 8) {
                std::fprintf(stderr, "case %u lane %u expected %08x got %08x eligible %d\n",
                             n, k, ref.color[k], out[n].color[k], ref.eligible);
            }
        }
    }
    std::printf("library=%s rows=%u visits=%u eligible=%u strict_errors=%u\n",
                name.UTF8String, rows, visits, eligible, errors);
    require(eligible && eligible < rows && errors == 0, "guarded result failed");
}

int main() {
    @autoreleasepool {
        auto device = MTLCreateSystemDefaultDevice();
        require(device != nil, "no physical Metal device");
        std::printf("device=%s\n", device.name.UTF8String);
        check(device, @"macosx.words.metallib");
        check(device, @"macosx.wide.metallib");
    }
}
