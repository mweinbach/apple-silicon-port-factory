// Freestanding C++ test, compiled for x86_64-pc-windows-msvc.
// Direct imports exercise compiler-emitted MSVC names and hidden result slots.
// Dynamic calls additionally cover the VC6 alternate decorations and VC8.
using Dword = unsigned long;
#define IMPORT __declspec(dllimport)
extern "C" {
IMPORT void *LoadLibraryA(const char *);
IMPORT void *GetProcAddress(void *, const char *);
IMPORT void *GetStdHandle(Dword);
IMPORT int WriteFile(void *, const void *, Dword, Dword *, void *);
IMPORT __declspec(noreturn) void ExitProcess(Dword);
int _fltused = 1;
}

template <unsigned N> static void say(const char (&text)[N]) {
    Dword written;
    WriteFile(GetStdHandle(Dword(-11)), text, N - 1, &written, nullptr);
}
[[noreturn]] __declspec(noinline) static void fail(unsigned line) {
    char text[] = "FAIL msvcp_complex 000\n";
    constexpr unsigned i = sizeof(text) - 5;
    text[i] = char('0' + line / 100 % 10);
    text[i + 1] = char('0' + line / 10 % 10);
    text[i + 2] = char('0' + line % 10);
    say(text);
    ExitProcess(line);
}
#define CHECK(expr)         \
    do {                    \
        if (!(expr))        \
            fail(__LINE__); \
    } while (0)
template <class T> static T load(void *dll, const char *name) {
    void *ptr = GetProcAddress(dll, name);
    CHECK(ptr);
    return reinterpret_cast<T>(ptr);
}

struct _C_float_complex {
    float val[2];
};
struct _C_double_complex {
    double val[2];
};
struct _C_ldouble_complex {
    long double val[2];
};
template <typename T> struct Carrier;
template <> struct Carrier<float> {
    using type = _C_float_complex;
};
template <> struct Carrier<double> {
    using type = _C_double_complex;
};
template <> struct Carrier<long double> {
    using type = _C_ldouble_complex;
};

namespace std {
template <typename T, typename C> class _Complex_base : public C {
  public:
    IMPORT T real() const;
    IMPORT T imag() const;
    IMPORT T imag(const T &);
};
template <typename T> class complex : public _Complex_base<T, typename Carrier<T>::type> {
  public:
    IMPORT complex(const T &, const T &);
    IMPORT complex &operator*=(const complex &);
};
template <typename T> IMPORT complex<T> operator*(const complex<T> &, const complex<T> &);
template <typename T> IMPORT complex<T> operator/(const complex<T> &, const complex<T> &);
template <typename T> IMPORT complex<T> pow(const complex<T> &, int);
template <typename T> IMPORT complex<T> sqrt(const complex<T> &);
template <typename T> IMPORT T abs(const complex<T> &);
template <typename T> IMPORT T _Fabs(const complex<T> &, int *);
} // namespace std
using std::complex;
static_assert(sizeof(complex<float>) == 8 && sizeof(complex<double>) == 16);
static_assert(sizeof(complex<long double>) == 16);
template <typename T> static bool equal(const complex<T> &z, double x, double y) {
    double eps = sizeof(T) == 4 ? 1e-5 : 1e-11;
    return z.val[0] > x - eps && z.val[0] < x + eps && z.val[1] > y - eps && z.val[1] < y + eps;
}
template <typename T> __declspec(noinline) static void direct() {
    complex<T> z(T(3), T(4)), w(T(2), T(-1));
    CHECK(equal(z, 3, 4) && z.real() == 3 && z.imag() == 4);
    CHECK(std::abs(z) == T(5));
    int e = 0;
    CHECK(std::_Fabs(z, &e) == T(1.25) && e == 2);
    CHECK(equal(z * w, 10, 5));
    CHECK(equal(z / w, 0.4, 2.2));
    CHECK(equal(std::sqrt(z), 2, 1));
    CHECK(equal(std::pow(w, -2), 0.12, 0.16));
    auto result = z / complex<T>(T(0), T(0));
    CHECK(result.val[0] != result.val[0] && result.val[1] != result.val[1]);
    CHECK(&(z *= z) == &z && equal(z, -7, 24));
    CHECK(equal(std::sqrt(complex<T>(T(-4), T(-0.0))), 0, -2));
    auto nan_scale = std::_Fabs(result, &e);
    CHECK(nan_scale != nan_scale && e == 0);
    CHECK(std::_Fabs(complex<T>(T(__builtin_inf()), T(1)), &e) == T(__builtin_inf()) && e == 2);
    CHECK(z.imag(T(8)) == T(8) && equal(z, -7, 8));
}
struct Names {
    const char *ctor, *mul, *pow, *pow6, *sin, *arg, *scale;
};
#define DECORATED(T) "?$complex@" T "@"
#define RESULT(T) "YA?AV" DECORATED(T) "0@AEBV10@"
#define NAMES(T)                                           \
    {"??0" DECORATED(T) "std@@QEAA@AEB" T "0@Z",           \
     "??$?D" T "@std@@" RESULT(T) "0@Z",                   \
     "??$pow@" T "@std@@" RESULT(T) "AEB" T "@Z",          \
     "?pow@std@@YA?AV" DECORATED(T) "1@AEBV21@AEB" T "@Z", \
     "??$sin@" T "@std@@" RESULT(T) "@Z",                  \
     "??$arg@" T "@std@@YA" T "AEBV" DECORATED(T) "0@@Z",  \
     "??$_Fabs@" T "@std@@YA" T "AEBV" DECORATED(T) "0@PEAH@Z"}
template <typename T> __declspec(noinline) static void dynamic(void *dll, bool vc6, Names n) {
    using Z = complex<T>;
    using Binary = Z (*)(const Z &, const Z &);
    using Pow = Z (*)(const Z &, const T &);
    using Unary = Z (*)(const Z &);
    using Scalar = T (*)(const Z &);
    using Ctor = void *(*)(void *, const T &, const T &);
    using Scale = T (*)(const void *, void *);
    Z z(T(3), T(4)), w(T(2), T(-1));
    CHECK(equal(load<Binary>(dll, n.mul)(z, w), 10, 5));
    CHECK(equal(load<Pow>(dll, n.pow)(z, T(0.5)), 2, 1));
    if (vc6)
        CHECK(equal(load<Pow>(dll, n.pow6)(z, T(0.5)), 2, 1));
    CHECK(equal(load<Unary>(dll, n.sin)(Z(T(0.5), T(-1.25))), 0.9053586344209573, -1.4058162504314684));
    auto theta = load<Scalar>(dll, n.arg)(z);
    CHECK(theta > 0.92729 && theta < 0.92730);
    alignas(8) unsigned char bytes[sizeof(Z) + 2], exponent[6];
    bytes[0] = bytes[sizeof(bytes) - 1] = 0x55;
    exponent[0] = exponent[5] = 0xaa;
    CHECK(load<Ctor>(dll, n.ctor)(bytes + 1, T(3), T(4)) == bytes + 1);
    CHECK(load<Scale>(dll, n.scale)(bytes + 1, exponent + 1) == T(1.25));
    using RawBinary = void *(*)(void *, const void *, const void *);
    auto mul = load<RawBinary>(dll, n.mul);
    alignas(8) unsigned char odd[sizeof(Z) + 2];
    odd[0] = odd[sizeof(odd) - 1] = 0x77;
    CHECK(mul(odd + 1, bytes + 1, &w) == odd + 1);
    T xy[2];
    __builtin_memcpy(xy, odd + 1, sizeof(xy));
    CHECK(xy[0] == 10 && xy[1] == 5);
    CHECK(odd[0] == 0x77 && odd[sizeof(odd) - 1] == 0x77);
    CHECK(exponent[1] == 2 && !(exponent[2] | exponent[3] | exponent[4]));
    CHECK(bytes[0] == 0x55 && bytes[sizeof(bytes) - 1] == 0x55);
    CHECK(exponent[0] == 0xaa && exponent[5] == 0xaa);
}
extern "C" void entry() {
    direct<float>();
    direct<double>();
    direct<long double>();
    for (unsigned i = 0; i < 3; ++i) {
        void *dll = LoadLibraryA(i == 0 ? "msvcp60.dll" : i == 1 ? "msvcp80.dll" : "msvcp90.dll");
        CHECK(dll);
        dynamic<float>(dll, i == 0, NAMES("M"));
        dynamic<double>(dll, i == 0, NAMES("N"));
        dynamic<long double>(dll, i == 0, NAMES("O"));
    }
    say("PASS msvcp_complex\n");
    ExitProcess(0);
}
