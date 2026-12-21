//! Instruction types are fixed by the opcode, even when the same temporary
//! holds an integer, a mask and a float at different program points.
use super::Scalar;
use super::Scalar::{Float as F, Int as I, Uint as U};

impl Scalar {
    pub(super) fn msl(self) -> &'static str {
        match self {
            F => "float",
            I => "int",
            U => "uint",
        }
    }

    pub(super) fn vector(self, width: u32) -> String {
        if width == 1 {
            self.msl().into()
        } else {
            format!("{}{width}", self.msl())
        }
    }
}

// Bits for moves and conditional values are carried as uint. Signed add,
// negate and low multiply use unsigned arithmetic for modulo-2^32 behavior.
macro_rules! alu {
    ($($code:literal => $name:ident ($($arg:ident),*) -> $result:ident = $expr:expr;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum Alu { $($name,)+ }
        impl Alu {
            pub fn decode(opcode: u32) -> Option<Self> {
                Some(match opcode { $($code => Self::$name,)+ _ => return None })
            }
            pub fn inputs(self) -> &'static [Scalar] {
                match self { $(Self::$name => &[$($arg),*],)+ }
            }
            pub fn result(self) -> Scalar { match self { $(Self::$name => $result,)+ } }
            pub fn expression(self) -> &'static str { match self { $(Self::$name => $expr,)+ } }
        }
    }
}

alu! {
    0 => Add(F,F) -> F = "a + b";
    1 => And(U,U) -> U = "a & b";
    11 => Ddx(F) -> F = "dfdx(a)";
    12 => Ddy(F) -> F = "dfdy(a)";
    14 => Div(F,F) -> F = "a / b";
    15 => Dp2(F,F) -> F = "pf_dot(a, b, 2)";
    16 => Dp3(F,F) -> F = "pf_dot(a, b, 3)";
    17 => Dp4(F,F) -> F = "pf_dot(a, b, 4)";
    24 => Eq(F,F) -> U = "pf_mask(a == b)";
    25 => Exp(F) -> F = "exp2(a)";
    26 => Frc(F) -> F = "fract(a)";
    27 => Ftoi(F) -> I = "pf_ftoi(a)";
    28 => Ftou(F) -> U = "pf_ftou(a)";
    29 => Ge(F,F) -> U = "pf_mask(a >= b)";
    30 => Iadd(U,U) -> U = "a + b";
    32 => Ieq(U,U) -> U = "pf_mask(a == b)";
    33 => Ige(I,I) -> U = "pf_mask(a >= b)";
    34 => Ilt(I,I) -> U = "pf_mask(a < b)";
    35 => Imad(U,U,U) -> U = "a * b + c";
    36 => Imax(I,I) -> I = "max(a, b)";
    37 => Imin(I,I) -> I = "min(a, b)";
    38 => Imul(I,I) -> I = "mulhi(a, b)";
    39 => Ine(U,U) -> U = "pf_mask(a != b)";
    40 => Ineg(U) -> U = "0u - a";
    41 => Ishl(U,U) -> U = "a << (b & 31u)";
    42 => Ishr(I,U) -> I = "a >> int4(b & 31u)";
    43 => Itof(I) -> F = "float4(a)";
    47 => Log(F) -> F = "log2(a)";
    49 => Lt(F,F) -> U = "pf_mask(a < b)";
    50 => Mad(F,F,F) -> F = "pf_ftz(a * b) + c";
    51 => Min(F,F) -> F = "fmin(a, b)";
    52 => Max(F,F) -> F = "fmax(a, b)";
    54 => Mov(U) -> U = "a";
    55 => Movc(U,U,U) -> U = "select(c, b, a != 0u)";
    56 => Mul(F,F) -> F = "a * b";
    57 => Ne(F,F) -> U = "pf_mask(a != b)";
    59 => Not(U) -> U = "~a";
    60 => Or(U,U) -> U = "a | b";
    64 => RoundNe(F) -> F = "rint(a)";
    65 => RoundNi(F) -> F = "floor(a)";
    66 => RoundPi(F) -> F = "ceil(a)";
    67 => RoundZ(F) -> F = "trunc(a)";
    68 => Rsq(F) -> F = "rsqrt(a)";
    75 => Sqrt(F) -> F = "sqrt(a)";
    77 => SinCos(F) -> F = "sin(a)";
    78 => Udiv(U,U) -> U = "select(a / max(b, 1u), uint4(~0u), b == 0u)";
    79 => Ult(U,U) -> U = "pf_mask(a < b)";
    80 => Uge(U,U) -> U = "pf_mask(a >= b)";
    81 => Umul(U,U) -> U = "mulhi(a, b)";
    82 => Umad(U,U,U) -> U = "a * b + c";
    83 => Umax(U,U) -> U = "max(a, b)";
    84 => Umin(U,U) -> U = "min(a, b)";
    85 => Ushr(U,U) -> U = "a >> (b & 31u)";
    86 => Utof(U) -> F = "float4(a)";
    87 => Xor(U,U) -> U = "a ^ b";
    122 => CoarseX(F) -> F = "quad_broadcast_first(dfdx(a))";
    123 => FineX(F) -> F = "dfdx(a)";
    124 => CoarseY(F) -> F = "quad_broadcast_first(dfdy(a))";
    125 => FineY(F) -> F = "dfdy(a)";
    129 => Rcp(F) -> F = "1.0f / a";
    130 => F32to16(F) -> U = "pf_pack_half(a)";
    131 => F16to32(U) -> F = "pf_unpack_half(a)";
    134 => CountBits(U) -> U = "popcount(a)";
    135 => FirstHi(U) -> U = "pf_first_hi(a)";
    136 => FirstLo(U) -> U = "select(ctz(a), uint4(~0u), a == 0u)";
    137 => FirstSignedHi(U) -> U = "pf_first_hi(select(a, ~a, a >= 0x80000000u))";
    138 => Ubfe(U,U,U) -> U = "pf_ubfe(a, b, c)";
    139 => Ibfe(U,U,U) -> U = "pf_ibfe(a, b, c)";
    140 => Bfi(U,U,U,U) -> U = "pf_bfi(a, b, c, d)";
    141 => Reverse(U) -> U = "reverse_bits(a)";
}

impl Alu {
    pub fn second(self) -> Option<&'static str> {
        match self {
            Self::Imul | Self::Umul => Some("as_type<uint4>(a) * as_type<uint4>(b)"),
            Self::SinCos => Some("cos(a)"),
            Self::Udiv => Some("select(a % max(b, 1u), uint4(~0u), b == 0u)"),
            _ => None,
        }
    }

    pub fn move_bits(self, operand: usize) -> bool {
        self == Self::Mov || (self == Self::Movc && operand > 0)
    }

    pub fn read_mask(self, written: u8) -> u8 {
        match self {
            Self::Dp2 => 3,
            Self::Dp3 => 7,
            Self::Dp4 => 15,
            _ => written,
        }
    }
}
