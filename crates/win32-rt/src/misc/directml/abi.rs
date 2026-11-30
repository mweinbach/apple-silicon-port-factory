//! DirectML Win64 ABI constants, IIDs, and `#[repr(C)]` descriptor layouts
//! (verified against `DirectML.h` 1.15.4 / WinMD).

use std::ffi::c_void;

use crate::com::{guid, Guid};
use crate::types::BOOL;

// ============================================================================
// Official DirectML IIDs & ABI Constants (verified against DirectML.h / WinMD)
// ============================================================================

pub const IID_IDMLObject: Guid = guid("c8263aac-9e0c-4a2d-9b8e-007521a3317c");
pub const IID_IDMLDevice: Guid = guid("6dbd6437-96fd-423f-a98c-ae5e7c2a573f");
pub const IID_IDMLDevice1: Guid = guid("a0884f9a-d2be-4355-aa5d-5901281ad1d2");
pub const IID_IDMLDeviceChild: Guid = guid("27e83142-8165-49e3-974e-2fd66e4cb69d");
pub const IID_IDMLPageable: Guid = guid("b1ab0825-4542-4a4b-8617-6dde6e8f6201");
pub const IID_IDMLDispatchable: Guid = guid("dcb821a8-1039-441e-9f1c-b1759c2f3cec");
pub const IID_IDMLOperator: Guid = guid("26caae7a-3081-4633-9581-226fbe57695d");
pub const IID_IDMLCompiledOperator: Guid = guid("6b15e56a-bf5c-4902-92d8-da3a650afea4");
pub const IID_IDMLOperatorInitializer: Guid = guid("427c1113-435c-469c-8676-4d5dd072f813");
pub const IID_IDMLBindingTable: Guid = guid("29c687dc-de74-4e3b-ab00-1168f2fc3cfc");
pub const IID_IDMLCommandRecorder: Guid = guid("e6857a76-2e3e-4fdd-bff4-5d2ba10fb453");

// DML_CREATE_DEVICE_FLAGS
pub const DML_CREATE_DEVICE_FLAG_NONE: u32 = 0;
pub const DML_CREATE_DEVICE_FLAG_DEBUG: u32 = 1;

// DML_FEATURE
pub const DML_FEATURE_TENSOR_DATA_TYPE_SUPPORT: u32 = 0;
pub const DML_FEATURE_FEATURE_LEVELS: u32 = 1;

// DML_FEATURE_LEVEL
pub const DML_FEATURE_LEVEL_1_0: u32 = 0x1000;
pub const DML_FEATURE_LEVEL_2_0: u32 = 0x2000;
pub const DML_FEATURE_LEVEL_2_1: u32 = 0x2100;
pub const DML_FEATURE_LEVEL_3_0: u32 = 0x3000;
pub const DML_FEATURE_LEVEL_3_1: u32 = 0x3100;
pub const DML_FEATURE_LEVEL_4_0: u32 = 0x4000;
pub const DML_FEATURE_LEVEL_4_1: u32 = 0x4100;
pub const DML_FEATURE_LEVEL_5_0: u32 = 0x5000;
pub const DML_FEATURE_LEVEL_5_1: u32 = 0x5100;
pub const DML_FEATURE_LEVEL_5_2: u32 = 0x5200;
pub const DML_FEATURE_LEVEL_6_0: u32 = 0x6000;
pub const DML_FEATURE_LEVEL_6_1: u32 = 0x6100;
pub const DML_FEATURE_LEVEL_6_2: u32 = 0x6200;
pub const DML_FEATURE_LEVEL_6_3: u32 = 0x6300;
pub const DML_FEATURE_LEVEL_6_4: u32 = 0x6400;
pub(super) const MAX_SUPPORTED_FEATURE_LEVEL: u32 = DML_FEATURE_LEVEL_6_4;

// DML_TENSOR_DATA_TYPE
pub const DML_TENSOR_DATA_TYPE_UNKNOWN: u32 = 0;
pub const DML_TENSOR_DATA_TYPE_FLOAT32: u32 = 1;
pub const DML_TENSOR_DATA_TYPE_FLOAT16: u32 = 2;
pub const DML_TENSOR_DATA_TYPE_UINT32: u32 = 3;
pub const DML_TENSOR_DATA_TYPE_UINT16: u32 = 4;
pub const DML_TENSOR_DATA_TYPE_UINT8: u32 = 5;
pub const DML_TENSOR_DATA_TYPE_INT32: u32 = 6;
pub const DML_TENSOR_DATA_TYPE_INT16: u32 = 7;
pub const DML_TENSOR_DATA_TYPE_INT8: u32 = 8;
pub const DML_TENSOR_DATA_TYPE_FLOAT64: u32 = 9;
pub const DML_TENSOR_DATA_TYPE_UINT64: u32 = 10;
pub const DML_TENSOR_DATA_TYPE_INT64: u32 = 11;
pub const DML_TENSOR_DATA_TYPE_UINT4: u32 = 12;
pub const DML_TENSOR_DATA_TYPE_INT4: u32 = 13;

// DML_TENSOR_TYPE
pub const DML_TENSOR_TYPE_INVALID: u32 = 0;
pub const DML_TENSOR_TYPE_BUFFER: u32 = 1;

// DML_TENSOR_FLAGS
pub const DML_TENSOR_FLAG_NONE: u32 = 0;
pub const DML_TENSOR_FLAG_OWNED_BY_DML: u32 = 1;

// DML_BINDING_TYPE
pub const DML_BINDING_TYPE_NONE: u32 = 0;
pub const DML_BINDING_TYPE_BUFFER: u32 = 1;
pub const DML_BINDING_TYPE_BUFFER_ARRAY: u32 = 2;

// DML_MATRIX_TRANSFORM
pub const DML_MATRIX_TRANSFORM_NONE: u32 = 0;
pub const DML_MATRIX_TRANSFORM_TRANSPOSE: u32 = 1;

// DML_CONVOLUTION_MODE / DIRECTION
pub const DML_CONVOLUTION_MODE_CONVOLUTION: u32 = 0;
pub const DML_CONVOLUTION_MODE_CROSS_CORRELATION: u32 = 1;
pub const DML_CONVOLUTION_DIRECTION_FORWARD: u32 = 0;
pub const DML_CONVOLUTION_DIRECTION_BACKWARD: u32 = 1;

// DML_PADDING_MODE
pub const DML_PADDING_MODE_CONSTANT: u32 = 0;
pub const DML_PADDING_MODE_EDGE: u32 = 1;
pub const DML_PADDING_MODE_REFLECTION: u32 = 2;
pub const DML_PADDING_MODE_SYMMETRIC: u32 = 3;
pub const DML_PADDING_MODE_WRAP: u32 = 4;

// DML_INTERPOLATION_MODE
pub const DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR: u32 = 0;
pub const DML_INTERPOLATION_MODE_LINEAR: u32 = 1;

// DML_RECURRENT_NETWORK_DIRECTION
pub const DML_RECURRENT_NETWORK_DIRECTION_FORWARD: u32 = 0;
pub const DML_RECURRENT_NETWORK_DIRECTION_BACKWARD: u32 = 1;
pub const DML_RECURRENT_NETWORK_DIRECTION_BIDIRECTIONAL: u32 = 2;

// DML_ROUNDING_MODE
pub const DML_ROUNDING_MODE_HALVES_TO_NEAREST_EVEN: u32 = 0;
pub const DML_ROUNDING_MODE_TOWARD_ZERO: u32 = 1;
pub const DML_ROUNDING_MODE_TOWARD_INFINITY: u32 = 2;

// DML_IS_INFINITY_MODE
pub const DML_IS_INFINITY_MODE_EITHER: u32 = 0;
pub const DML_IS_INFINITY_MODE_POSITIVE: u32 = 1;
pub const DML_IS_INFINITY_MODE_NEGATIVE: u32 = 2;

// DML_AXIS_DIRECTION
pub const DML_AXIS_DIRECTION_INCREASING: u32 = 0;
pub const DML_AXIS_DIRECTION_DECREASING: u32 = 1;

// DML_DEPTH_SPACE_ORDER
pub const DML_DEPTH_SPACE_ORDER_DEPTH_COLUMN_ROW: u32 = 0;
pub const DML_DEPTH_SPACE_ORDER_COLUMN_ROW_DEPTH: u32 = 1;

// DML_RANDOM_GENERATOR_TYPE
pub const DML_RANDOM_GENERATOR_TYPE_PHILOX_4X32_10: u32 = 0;

// DML_MULTIHEAD_ATTENTION_MASK_TYPE
pub const DML_MULTIHEAD_ATTENTION_MASK_TYPE_NONE: u32 = 0;
pub const DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_SEQUENCE_LENGTH: u32 = 1;
pub const DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_SEQUENCE_END_START: u32 = 2;
pub const DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_QUERY_SEQUENCE_LENGTH_START_END: u32 = 3;
pub const DML_MULTIHEAD_ATTENTION_MASK_TYPE_BOOLEAN: u32 = 4;

// DML_QUANTIZATION_TYPE
pub const DML_QUANTIZATION_TYPE_NONE: u32 = 0;
pub const DML_QUANTIZATION_TYPE_SCALE: u32 = 1;
pub const DML_QUANTIZATION_TYPE_SCALE_ZERO_POINT: u32 = 2;

// DML_REDUCE_FUNCTION
pub const DML_REDUCE_FUNCTION_ARGMAX: u32 = 0;
pub const DML_REDUCE_FUNCTION_ARGMIN: u32 = 1;
pub const DML_REDUCE_FUNCTION_AVERAGE: u32 = 2;
pub const DML_REDUCE_FUNCTION_L1: u32 = 3;
pub const DML_REDUCE_FUNCTION_L2: u32 = 4;
pub const DML_REDUCE_FUNCTION_LOG_SUM: u32 = 5;
pub const DML_REDUCE_FUNCTION_LOG_SUM_EXP: u32 = 6;
pub const DML_REDUCE_FUNCTION_MAX: u32 = 7;
pub const DML_REDUCE_FUNCTION_MIN: u32 = 8;
pub const DML_REDUCE_FUNCTION_MULTIPLY: u32 = 9;
pub const DML_REDUCE_FUNCTION_SUM: u32 = 10;
pub const DML_REDUCE_FUNCTION_SUM_SQUARE: u32 = 11;

// DML_GRAPH_NODE_TYPE / DML_GRAPH_EDGE_TYPE
pub const DML_GRAPH_NODE_TYPE_OPERATOR: u32 = 1;
pub const DML_GRAPH_NODE_TYPE_CONSTANT: u32 = 2;
pub const DML_GRAPH_EDGE_TYPE_INPUT: u32 = 1;
pub const DML_GRAPH_EDGE_TYPE_OUTPUT: u32 = 2;
pub const DML_GRAPH_EDGE_TYPE_INTERMEDIATE: u32 = 3;

// DML_OPERATOR_TYPE (complete DirectML 1.x / FL 1.0..6.4 enum, values 0..=177)
pub const DML_OPERATOR_INVALID: u32 = 0;
pub const DML_OPERATOR_ELEMENT_WISE_IDENTITY: u32 = 1;
pub const DML_OPERATOR_ELEMENT_WISE_ABS: u32 = 2;
pub const DML_OPERATOR_ELEMENT_WISE_ACOS: u32 = 3;
pub const DML_OPERATOR_ELEMENT_WISE_ADD: u32 = 4;
pub const DML_OPERATOR_ELEMENT_WISE_ASIN: u32 = 5;
pub const DML_OPERATOR_ELEMENT_WISE_ATAN: u32 = 6;
pub const DML_OPERATOR_ELEMENT_WISE_CEIL: u32 = 7;
pub const DML_OPERATOR_ELEMENT_WISE_CLIP: u32 = 8;
pub const DML_OPERATOR_ELEMENT_WISE_COS: u32 = 9;
pub const DML_OPERATOR_ELEMENT_WISE_DIVIDE: u32 = 10;
pub const DML_OPERATOR_ELEMENT_WISE_EXP: u32 = 11;
pub const DML_OPERATOR_ELEMENT_WISE_FLOOR: u32 = 12;
pub const DML_OPERATOR_ELEMENT_WISE_LOG: u32 = 13;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_AND: u32 = 14;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_EQUALS: u32 = 15;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN: u32 = 16;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN: u32 = 17;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_NOT: u32 = 18;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_OR: u32 = 19;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_XOR: u32 = 20;
pub const DML_OPERATOR_ELEMENT_WISE_MAX: u32 = 21;
pub const DML_OPERATOR_ELEMENT_WISE_MEAN: u32 = 22;
pub const DML_OPERATOR_ELEMENT_WISE_MIN: u32 = 23;
pub const DML_OPERATOR_ELEMENT_WISE_MULTIPLY: u32 = 24;
pub const DML_OPERATOR_ELEMENT_WISE_POW: u32 = 25;
pub const DML_OPERATOR_ELEMENT_WISE_CONSTANT_POW: u32 = 26;
pub const DML_OPERATOR_ELEMENT_WISE_RECIP: u32 = 27;
pub const DML_OPERATOR_ELEMENT_WISE_SIN: u32 = 28;
pub const DML_OPERATOR_ELEMENT_WISE_SQRT: u32 = 29;
pub const DML_OPERATOR_ELEMENT_WISE_SUBTRACT: u32 = 30;
pub const DML_OPERATOR_ELEMENT_WISE_TAN: u32 = 31;
pub const DML_OPERATOR_ELEMENT_WISE_THRESHOLD: u32 = 32;
pub const DML_OPERATOR_ELEMENT_WISE_QUANTIZE_LINEAR: u32 = 33;
pub const DML_OPERATOR_ELEMENT_WISE_DEQUANTIZE_LINEAR: u32 = 34;
pub const DML_OPERATOR_ACTIVATION_ELU: u32 = 35;
pub const DML_OPERATOR_ACTIVATION_HARDMAX: u32 = 36;
pub const DML_OPERATOR_ACTIVATION_HARD_SIGMOID: u32 = 37;
pub const DML_OPERATOR_ACTIVATION_IDENTITY: u32 = 38;
pub const DML_OPERATOR_ACTIVATION_LEAKY_RELU: u32 = 39;
pub const DML_OPERATOR_ACTIVATION_LINEAR: u32 = 40;
pub const DML_OPERATOR_ACTIVATION_LOG_SOFTMAX: u32 = 41;
pub const DML_OPERATOR_ACTIVATION_PARAMETERIZED_RELU: u32 = 42;
pub const DML_OPERATOR_ACTIVATION_PARAMETRIC_SOFTPLUS: u32 = 43;
pub const DML_OPERATOR_ACTIVATION_RELU: u32 = 44;
pub const DML_OPERATOR_ACTIVATION_SCALED_ELU: u32 = 45;
pub const DML_OPERATOR_ACTIVATION_SCALED_TANH: u32 = 46;
pub const DML_OPERATOR_ACTIVATION_SIGMOID: u32 = 47;
pub const DML_OPERATOR_ACTIVATION_SOFTMAX: u32 = 48;
pub const DML_OPERATOR_ACTIVATION_SOFTPLUS: u32 = 49;
pub const DML_OPERATOR_ACTIVATION_SOFTSIGN: u32 = 50;
pub const DML_OPERATOR_ACTIVATION_TANH: u32 = 51;
pub const DML_OPERATOR_ACTIVATION_THRESHOLDED_RELU: u32 = 52;
pub const DML_OPERATOR_CONVOLUTION: u32 = 53;
pub const DML_OPERATOR_GEMM: u32 = 54;
pub const DML_OPERATOR_REDUCE: u32 = 55;
pub const DML_OPERATOR_AVERAGE_POOLING: u32 = 56;
pub const DML_OPERATOR_LP_POOLING: u32 = 57;
pub const DML_OPERATOR_MAX_POOLING: u32 = 58;
pub const DML_OPERATOR_ROI_POOLING: u32 = 59;
pub const DML_OPERATOR_SLICE: u32 = 60;
pub const DML_OPERATOR_CAST: u32 = 61;
pub const DML_OPERATOR_SPLIT: u32 = 62;
pub const DML_OPERATOR_JOIN: u32 = 63;
pub const DML_OPERATOR_PADDING: u32 = 64;
pub const DML_OPERATOR_VALUE_SCALE_2D: u32 = 65;
pub const DML_OPERATOR_UPSAMPLE_2D: u32 = 66;
pub const DML_OPERATOR_GATHER: u32 = 67;
pub const DML_OPERATOR_SPACE_TO_DEPTH: u32 = 68;
pub const DML_OPERATOR_DEPTH_TO_SPACE: u32 = 69;
pub const DML_OPERATOR_TILE: u32 = 70;
pub const DML_OPERATOR_TOP_K: u32 = 71;
pub const DML_OPERATOR_BATCH_NORMALIZATION: u32 = 72;
pub const DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION: u32 = 73;
pub const DML_OPERATOR_LOCAL_RESPONSE_NORMALIZATION: u32 = 74;
pub const DML_OPERATOR_LP_NORMALIZATION: u32 = 75;
pub const DML_OPERATOR_RNN: u32 = 76;
pub const DML_OPERATOR_LSTM: u32 = 77;
pub const DML_OPERATOR_GRU: u32 = 78;
pub const DML_OPERATOR_ELEMENT_WISE_SIGN: u32 = 79;
pub const DML_OPERATOR_ELEMENT_WISE_IS_NAN: u32 = 80;
pub const DML_OPERATOR_ELEMENT_WISE_ERF: u32 = 81;
pub const DML_OPERATOR_ELEMENT_WISE_SINH: u32 = 82;
pub const DML_OPERATOR_ELEMENT_WISE_COSH: u32 = 83;
pub const DML_OPERATOR_ELEMENT_WISE_TANH: u32 = 84;
pub const DML_OPERATOR_ELEMENT_WISE_ASINH: u32 = 85;
pub const DML_OPERATOR_ELEMENT_WISE_ACOSH: u32 = 86;
pub const DML_OPERATOR_ELEMENT_WISE_ATANH: u32 = 87;
pub const DML_OPERATOR_ELEMENT_WISE_IF: u32 = 88;
pub const DML_OPERATOR_ELEMENT_WISE_ADD1: u32 = 89;
pub const DML_OPERATOR_ACTIVATION_SHRINK: u32 = 90;
pub const DML_OPERATOR_MAX_POOLING1: u32 = 91;
pub const DML_OPERATOR_MAX_UNPOOLING: u32 = 92;
pub const DML_OPERATOR_DIAGONAL_MATRIX: u32 = 93;
pub const DML_OPERATOR_SCATTER_ELEMENTS: u32 = 94;
pub const DML_OPERATOR_SCATTER: u32 = 94;
pub const DML_OPERATOR_ONE_HOT: u32 = 95;
pub const DML_OPERATOR_RESAMPLE: u32 = 96;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_LEFT: u32 = 97;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_RIGHT: u32 = 98;
pub const DML_OPERATOR_ELEMENT_WISE_ROUND: u32 = 99;
pub const DML_OPERATOR_ELEMENT_WISE_IS_INFINITY: u32 = 100;
pub const DML_OPERATOR_ELEMENT_WISE_MODULUS_TRUNCATE: u32 = 101;
pub const DML_OPERATOR_ELEMENT_WISE_MODULUS_FLOOR: u32 = 102;
pub const DML_OPERATOR_FILL_VALUE_CONSTANT: u32 = 103;
pub const DML_OPERATOR_FILL_VALUE_SEQUENCE: u32 = 104;
pub const DML_OPERATOR_CUMULATIVE_SUMMATION: u32 = 105;
pub const DML_OPERATOR_REVERSE_SUBSEQUENCES: u32 = 106;
pub const DML_OPERATOR_GATHER_ELEMENTS: u32 = 107;
pub const DML_OPERATOR_GATHER_ND: u32 = 108;
pub const DML_OPERATOR_SCATTER_ND: u32 = 109;
pub const DML_OPERATOR_MAX_POOLING2: u32 = 110;
pub const DML_OPERATOR_SLICE1: u32 = 111;
pub const DML_OPERATOR_TOP_K1: u32 = 112;
pub const DML_OPERATOR_DEPTH_TO_SPACE1: u32 = 113;
pub const DML_OPERATOR_SPACE_TO_DEPTH1: u32 = 114;
pub const DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION1: u32 = 115;
pub const DML_OPERATOR_RESAMPLE1: u32 = 116;
pub const DML_OPERATOR_MATRIX_MULTIPLY_INTEGER: u32 = 117;
pub const DML_OPERATOR_QUANTIZED_LINEAR_MATRIX_MULTIPLY: u32 = 118;
pub const DML_OPERATOR_CONVOLUTION_INTEGER: u32 = 119;
pub const DML_OPERATOR_QUANTIZED_LINEAR_CONVOLUTION: u32 = 120;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_AND: u32 = 121;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_OR: u32 = 122;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_XOR: u32 = 123;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_NOT: u32 = 124;
pub const DML_OPERATOR_ELEMENT_WISE_BIT_COUNT: u32 = 125;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN_OR_EQUAL: u32 = 126;
pub const DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN_OR_EQUAL: u32 = 127;
pub const DML_OPERATOR_ACTIVATION_CELU: u32 = 128;
pub const DML_OPERATOR_ACTIVATION_RELU_GRAD: u32 = 129;
pub const DML_OPERATOR_AVERAGE_POOLING_GRAD: u32 = 130;
pub const DML_OPERATOR_MAX_POOLING_GRAD: u32 = 131;
pub const DML_OPERATOR_RANDOM_GENERATOR: u32 = 132;
pub const DML_OPERATOR_NONZERO_COORDINATES: u32 = 133;
pub const DML_OPERATOR_RESAMPLE_GRAD: u32 = 134;
pub const DML_OPERATOR_SLICE_GRAD: u32 = 135;
pub const DML_OPERATOR_ADAM_OPTIMIZER: u32 = 136;
pub const DML_OPERATOR_ARGMIN: u32 = 137;
pub const DML_OPERATOR_ARGMAX: u32 = 138;
pub const DML_OPERATOR_ROI_ALIGN: u32 = 139;
pub const DML_OPERATOR_GATHER_ND1: u32 = 140;
pub const DML_OPERATOR_ELEMENT_WISE_ATAN_YX: u32 = 141;
pub const DML_OPERATOR_ELEMENT_WISE_CLIP_GRAD: u32 = 142;
pub const DML_OPERATOR_ELEMENT_WISE_DIFFERENCE_SQUARE: u32 = 143;
pub const DML_OPERATOR_LOCAL_RESPONSE_NORMALIZATION_GRAD: u32 = 144;
pub const DML_OPERATOR_CUMULATIVE_PRODUCT: u32 = 145;
pub const DML_OPERATOR_BATCH_NORMALIZATION_GRAD: u32 = 146;
pub const DML_OPERATOR_ELEMENT_WISE_QUANTIZED_LINEAR_ADD: u32 = 147;
pub const DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR: u32 = 148;
pub const DML_OPERATOR_ROI_ALIGN1: u32 = 149;
pub const DML_OPERATOR_ROI_ALIGN_GRAD: u32 = 150;
pub const DML_OPERATOR_BATCH_NORMALIZATION_TRAINING: u32 = 151;
pub const DML_OPERATOR_BATCH_NORMALIZATION_TRAINING_GRAD: u32 = 152;
pub const DML_OPERATOR_ELEMENT_WISE_CLIP1: u32 = 153;
pub const DML_OPERATOR_ELEMENT_WISE_CLIP_GRAD1: u32 = 154;
pub const DML_OPERATOR_PADDING1: u32 = 155;
pub const DML_OPERATOR_ELEMENT_WISE_NEGATE: u32 = 156;
pub const DML_OPERATOR_ACTIVATION_GELU: u32 = 157;
pub const DML_OPERATOR_ACTIVATION_SOFTMAX1: u32 = 158;
pub const DML_OPERATOR_ACTIVATION_LOG_SOFTMAX1: u32 = 159;
pub const DML_OPERATOR_ACTIVATION_HARDMAX1: u32 = 160;
pub const DML_OPERATOR_RESAMPLE2: u32 = 161;
pub const DML_OPERATOR_RESAMPLE_GRAD1: u32 = 162;
pub const DML_OPERATOR_DIAGONAL_MATRIX1: u32 = 163;
pub const DML_OPERATOR_MULTIHEAD_ATTENTION: u32 = 164;
pub const DML_OPERATOR_LP_POOLING1: u32 = 165;
pub const DML_OPERATOR_AVERAGE_POOLING1: u32 = 166;
pub const DML_OPERATOR_ACTIVATION_SWISH: u32 = 167;
pub const DML_OPERATOR_ACTIVATION_HARD_SWISH: u32 = 168;
pub const DML_OPERATOR_QUANTIZED_LINEAR_AVERAGE_POOLING: u32 = 169;
pub const DML_OPERATOR_MATRIX_MULTIPLY_INTEGER_TO_FLOAT: u32 = 170;
pub const DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2: u32 = 171;
pub const DML_OPERATOR_MULTIHEAD_ATTENTION1: u32 = 172;
pub const DML_OPERATOR_QUANTIZE: u32 = 173;
pub const DML_OPERATOR_DEQUANTIZE: u32 = 174;
pub const DML_OPERATOR_RESAMPLE3: u32 = 175;
pub const DML_OPERATOR_FOLD: u32 = 176;
pub const DML_OPERATOR_UNFOLD: u32 = 177;

// ============================================================================
// Exact Win64 ABI Structures (DirectML.h 1.15.4)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_TENSOR_DESC {
    pub Type: u32,
    pub _pad: u32,
    pub Desc: *const c_void,
}
const _: () = assert!(std::mem::size_of::<DML_TENSOR_DESC>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BUFFER_TENSOR_DESC {
    pub DataType: u32,
    pub Flags: u32,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Sizes: *const u32,
    pub Strides: *const u32,
    pub TotalTensorSizeInBytes: u64,
    pub GuaranteedBaseOffsetAlignment: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_BUFFER_TENSOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_OPERATOR_DESC {
    pub Type: u32,
    pub _pad: u32,
    pub Desc: *const c_void,
}
const _: () = assert!(std::mem::size_of::<DML_OPERATOR_DESC>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DML_SCALE_BIAS {
    pub Scale: f32,
    pub Bias: f32,
}
const _: () = assert!(std::mem::size_of::<DML_SCALE_BIAS>() == 8);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DML_SIZE_2D {
    pub Width: u32,
    pub Height: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SIZE_2D>() == 8);

/// ABI-exact representation of `union DML_SCALAR_UNION` (size 8, align 8).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DML_SCALAR_UNION {
    pub Raw: u64,
}
const _: () = assert!(std::mem::size_of::<DML_SCALAR_UNION>() == 8);
const _: () = assert!(std::mem::align_of::<DML_SCALAR_UNION>() == 8);

impl DML_SCALAR_UNION {
    pub fn from_f32(v: f32) -> Self {
        Self { Raw: v.to_bits() as u64 }
    }
    pub fn from_f64(v: f64) -> Self {
        Self { Raw: v.to_bits() }
    }
    pub fn from_i32(v: i32) -> Self {
        Self { Raw: (v as u32) as u64 }
    }
    pub fn from_u32(v: u32) -> Self {
        Self { Raw: v as u64 }
    }
    pub fn from_i64(v: i64) -> Self {
        Self { Raw: v as u64 }
    }
    pub fn from_u64(v: u64) -> Self {
        Self { Raw: v }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DML_BINDING_PROPERTIES {
    pub RequiredDescriptorCount: u32,
    pub _pad: u32,
    pub TemporaryResourceSize: u64,
    pub PersistentResourceSize: u64,
}
const _: () = assert!(std::mem::size_of::<DML_BINDING_PROPERTIES>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BINDING_TABLE_DESC {
    pub Dispatchable: *mut c_void,
    pub CPUDescriptorHandle: usize,
    pub GPUDescriptorHandle: u64,
    pub SizeInDescriptors: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_BINDING_TABLE_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BINDING_DESC {
    pub Type: u32,
    pub _pad: u32,
    pub Desc: *const c_void,
}
const _: () = assert!(std::mem::size_of::<DML_BINDING_DESC>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BUFFER_BINDING {
    pub Buffer: *mut c_void,
    pub Offset: u64,
    pub SizeInBytes: u64,
}
const _: () = assert!(std::mem::size_of::<DML_BUFFER_BINDING>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BUFFER_ARRAY_BINDING {
    pub BindingCount: u32,
    pub _pad: u32,
    pub Bindings: *const DML_BUFFER_BINDING,
}
const _: () = assert!(std::mem::size_of::<DML_BUFFER_ARRAY_BINDING>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_FEATURE_QUERY_FEATURE_LEVELS {
    pub RequestedFeatureLevelCount: u32,
    pub _pad: u32,
    pub RequestedFeatureLevels: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_FEATURE_QUERY_FEATURE_LEVELS>() == 16);

// ============================================================================
// Element-Wise & Activation Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_UNARY_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_UNARY_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_BINARY_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_BINARY_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_ADD1_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_ADD1_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_CLIP_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
    pub Min: f32,
    pub Max: f32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_CLIP_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
    pub MinMaxDataType: u32,
    pub _pad: u32,
    pub Min: DML_SCALAR_UNION,
    pub Max: DML_SCALAR_UNION,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_CLIP_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub Min: f32,
    pub Max: f32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_CLIP_GRAD_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_CLIP_GRAD1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub MinMaxDataType: u32,
    pub _pad: u32,
    pub Min: DML_SCALAR_UNION,
    pub Max: DML_SCALAR_UNION,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_CLIP_GRAD1_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_POW_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ExponentTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_POW_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_CONSTANT_POW_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
    pub Exponent: f32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_CONSTANT_POW_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_THRESHOLD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleBias: *const DML_SCALE_BIAS,
    pub Min: f32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_THRESHOLD_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_ROUND_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub RoundingMode: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_ROUND_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_IS_INFINITY_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InfinityMode: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_IS_INFINITY_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_IF_OPERATOR_DESC {
    pub ConditionTensor: *const DML_TENSOR_DESC,
    pub ATensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_IF_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_QUANTIZE_LINEAR_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub ZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_QUANTIZE_LINEAR_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ELEMENT_WISE_QUANTIZED_LINEAR_ADD_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub AScaleTensor: *const DML_TENSOR_DESC,
    pub AZeroPointTensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub BScaleTensor: *const DML_TENSOR_DESC,
    pub BZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputScaleTensor: *const DML_TENSOR_DESC,
    pub OutputZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ELEMENT_WISE_QUANTIZED_LINEAR_ADD_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputScaleTensor: *const DML_TENSOR_DESC,
    pub OutputZeroPointTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_QUANTIZE_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub QuantizationType: u32,
    pub QuantizationTensorCount: u32,
    pub QuantizationTensors: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_QUANTIZE_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SIMPLE_UNARY_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_SIMPLE_UNARY_DESC>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ACTIVATION_ALPHA_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Alpha: f32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ACTIVATION_ALPHA_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ACTIVATION_ALPHA_BETA_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Alpha: f32,
    pub Beta: f32,
}
const _: () = assert!(std::mem::size_of::<DML_ACTIVATION_ALPHA_BETA_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ACTIVATION_PRELU_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub SlopeTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ACTIVATION_PRELU_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub AxisCount: u32,
    pub _pad: u32,
    pub Axes: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ACTIVATION_RELU_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_ACTIVATION_RELU_GRAD_OPERATOR_DESC>() == 24);

// ============================================================================
// GEMM, Convolution, and Quantized Linear Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GEMM_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub CTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub TransA: u32,
    pub TransB: u32,
    pub Alpha: f32,
    pub Beta: f32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_GEMM_OPERATOR_DESC>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MATRIX_MULTIPLY_INTEGER_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub AZeroPointTensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub BZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MATRIX_MULTIPLY_INTEGER_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_QUANTIZED_LINEAR_MATRIX_MULTIPLY_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub AScaleTensor: *const DML_TENSOR_DESC,
    pub AZeroPointTensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub BScaleTensor: *const DML_TENSOR_DESC,
    pub BZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputScaleTensor: *const DML_TENSOR_DESC,
    pub OutputZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_QUANTIZED_LINEAR_MATRIX_MULTIPLY_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MATRIX_MULTIPLY_INTEGER_TO_FLOAT_OPERATOR_DESC {
    pub ATensor: *const DML_TENSOR_DESC,
    pub AScaleTensor: *const DML_TENSOR_DESC,
    pub AZeroPointTensor: *const DML_TENSOR_DESC,
    pub BTensor: *const DML_TENSOR_DESC,
    pub BScaleTensor: *const DML_TENSOR_DESC,
    pub BZeroPointTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MATRIX_MULTIPLY_INTEGER_TO_FLOAT_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_CONVOLUTION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub FilterTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Mode: u32,
    pub Direction: u32,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub Dilations: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub OutputPadding: *const u32,
    pub GroupCount: u32,
    pub _pad1: u32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_CONVOLUTION_OPERATOR_DESC>() == 104);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_CONVOLUTION_INTEGER_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputZeroPointTensor: *const DML_TENSOR_DESC,
    pub FilterTensor: *const DML_TENSOR_DESC,
    pub FilterZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub Dilations: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub GroupCount: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_CONVOLUTION_INTEGER_OPERATOR_DESC>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_QUANTIZED_LINEAR_CONVOLUTION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputScaleTensor: *const DML_TENSOR_DESC,
    pub InputZeroPointTensor: *const DML_TENSOR_DESC,
    pub FilterTensor: *const DML_TENSOR_DESC,
    pub FilterScaleTensor: *const DML_TENSOR_DESC,
    pub FilterZeroPointTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputScaleTensor: *const DML_TENSOR_DESC,
    pub OutputZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub Dilations: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub GroupCount: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_QUANTIZED_LINEAR_CONVOLUTION_OPERATOR_DESC>() == 128);

// ============================================================================
// Pooling, Unpooling, and ROI Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_AVERAGE_POOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub IncludePadding: BOOL,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_AVERAGE_POOLING_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_AVERAGE_POOLING1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub Dilations: *const u32,
    pub IncludePadding: BOOL,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_AVERAGE_POOLING1_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_QUANTIZED_LINEAR_AVERAGE_POOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputScaleTensor: *const DML_TENSOR_DESC,
    pub InputZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputScaleTensor: *const DML_TENSOR_DESC,
    pub OutputZeroPointTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub Dilations: *const u32,
    pub IncludePadding: BOOL,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_QUANTIZED_LINEAR_AVERAGE_POOLING_OPERATOR_DESC>() == 104);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LP_POOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub P: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_LP_POOLING_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LP_POOLING1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub Dilations: *const u32,
    pub P: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_LP_POOLING1_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MAX_POOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_MAX_POOLING_OPERATOR_DESC>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MAX_POOLING1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputIndicesTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_MAX_POOLING1_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MAX_POOLING2_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputIndicesTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub Dilations: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_MAX_POOLING2_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MAX_POOLING_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Strides: *const u32,
    pub WindowSize: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
    pub Dilations: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_MAX_POOLING_GRAD_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MAX_UNPOOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MAX_UNPOOLING_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ROI_POOLING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ROITensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub SpatialScale: f32,
    pub PooledSize: DML_SIZE_2D,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ROI_POOLING_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ROI_ALIGN_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ROITensor: *const DML_TENSOR_DESC,
    pub BatchIndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ReductionFunction: u32,
    pub InterpolationMode: u32,
    pub SpatialScaleX: f32,
    pub SpatialScaleY: f32,
    pub OutOfBoundsInputValue: f32,
    pub MinimumSamplesPerOutput: u32,
    pub MaximumSamplesPerOutput: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ROI_ALIGN_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ROI_ALIGN1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ROITensor: *const DML_TENSOR_DESC,
    pub BatchIndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ReductionFunction: u32,
    pub InterpolationMode: u32,
    pub SpatialScaleX: f32,
    pub SpatialScaleY: f32,
    pub InputPixelOffset: f32,
    pub OutputPixelOffset: f32,
    pub OutOfBoundsInputValue: f32,
    pub MinimumSamplesPerOutput: u32,
    pub MaximumSamplesPerOutput: u32,
    pub AlignRegionsToCorners: BOOL,
}
const _: () = assert!(std::mem::size_of::<DML_ROI_ALIGN1_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ROI_ALIGN_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub ROITensor: *const DML_TENSOR_DESC,
    pub BatchIndicesTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputROIGradientTensor: *const DML_TENSOR_DESC,
    pub ReductionFunction: u32,
    pub InterpolationMode: u32,
    pub SpatialScaleX: f32,
    pub SpatialScaleY: f32,
    pub InputPixelOffset: f32,
    pub OutputPixelOffset: f32,
    pub MinimumSamplesPerOutput: u32,
    pub MaximumSamplesPerOutput: u32,
    pub AlignRegionsToCorners: BOOL,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ROI_ALIGN_GRAD_OPERATOR_DESC>() == 88);

// ============================================================================
// Tensor Shape, Sampling, Gather/Scatter, Reduction, and Generation Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_JOIN_OPERATOR_DESC {
    pub InputCount: u32,
    pub _pad0: u32,
    pub InputTensors: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_JOIN_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SPLIT_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputCount: u32,
    pub _pad0: u32,
    pub OutputTensors: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SPLIT_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_REDUCE_OPERATOR_DESC {
    pub Function: u32,
    pub _pad0: u32,
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub AxisCount: u32,
    pub _pad1: u32,
    pub Axes: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_REDUCE_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SLICE_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Offsets: *const u32,
    pub Sizes: *const u32,
    pub Strides: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_SLICE_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SLICE1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub InputWindowOffsets: *const u32,
    pub InputWindowSizes: *const u32,
    pub InputWindowStrides: *const i32,
}
const _: () = assert!(std::mem::size_of::<DML_SLICE1_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_PADDING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub PaddingMode: u32,
    pub PaddingValue: f32,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_PADDING_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_PADDING1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub PaddingMode: u32,
    pub PaddingValueDataType: u32,
    pub PaddingValue: DML_SCALAR_UNION,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_PADDING1_OPERATOR_DESC>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_VALUE_SCALE_2D_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Scale: f32,
    pub ChannelCount: u32,
    pub Bias: *const f32,
}
const _: () = assert!(std::mem::size_of::<DML_VALUE_SCALE_2D_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_UPSAMPLE_2D_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ScaleSize: DML_SIZE_2D,
    pub InterpolationMode: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_UPSAMPLE_2D_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RESAMPLE_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InterpolationMode: u32,
    pub ScaleCount: u32,
    pub Scales: *const f32,
}
const _: () = assert!(std::mem::size_of::<DML_RESAMPLE_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RESAMPLE1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InterpolationMode: u32,
    pub DimensionCount: u32,
    pub Scales: *const f32,
    pub InputPixelOffsets: *const f32,
    pub OutputPixelOffsets: *const f32,
}
const _: () = assert!(std::mem::size_of::<DML_RESAMPLE1_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RESAMPLE2_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InterpolationMode: u32,
    pub RoundingDirection: u32,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Scales: *const f32,
    pub InputPixelOffsets: *const f32,
    pub OutputPixelOffsets: *const f32,
}
const _: () = assert!(std::mem::size_of::<DML_RESAMPLE2_OPERATOR_DESC>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RESAMPLE3_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InterpolationMode: u32,
    pub RoundingDirection: u32,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub Scales: *const f32,
    pub InputPixelOffsets: *const f32,
    pub OutputPixelOffsets: *const f32,
    pub Antialiased: BOOL,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_RESAMPLE3_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GATHER_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub IndexDimensions: u32,
}
const _: () = assert!(std::mem::size_of::<DML_GATHER_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GATHER_ELEMENTS_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_GATHER_ELEMENTS_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GATHER_ND_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InputDimensionCount: u32,
    pub IndicesDimensionCount: u32,
}
const _: () = assert!(std::mem::size_of::<DML_GATHER_ND_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GATHER_ND1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InputDimensionCount: u32,
    pub IndicesDimensionCount: u32,
    pub BatchDimensionCount: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_GATHER_ND1_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SCATTER_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub UpdatesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SCATTER_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SCATTER_ND_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub UpdatesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub InputDimensionCount: u32,
    pub IndicesDimensionCount: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SCATTER_ND_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SPACE_TO_DEPTH_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub BlockSize: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SPACE_TO_DEPTH_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_SPACE_TO_DEPTH1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub BlockSize: u32,
    pub Order: u32,
}
const _: () = assert!(std::mem::size_of::<DML_SPACE_TO_DEPTH1_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_TILE_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub RepeatsCount: u32,
    pub _pad0: u32,
    pub Repeats: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_TILE_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_TOP_K_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputValueTensor: *const DML_TENSOR_DESC,
    pub OutputIndexTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub K: u32,
}
const _: () = assert!(std::mem::size_of::<DML_TOP_K_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_TOP_K1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputValueTensor: *const DML_TENSOR_DESC,
    pub OutputIndexTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub K: u32,
    pub AxisDirection: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_TOP_K1_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ONE_HOT_OPERATOR_DESC {
    pub IndicesTensor: *const DML_TENSOR_DESC,
    pub ValuesTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ONE_HOT_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_DIAGONAL_MATRIX_OPERATOR_DESC {
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Offset: i32,
    pub Value: f32,
}
const _: () = assert!(std::mem::size_of::<DML_DIAGONAL_MATRIX_OPERATOR_DESC>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_DIAGONAL_MATRIX1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ValueDataType: u32,
    pub _pad0: u32,
    pub Value: DML_SCALAR_UNION,
    pub DiagonalFillBegin: i32,
    pub DiagonalFillEnd: i32,
}
const _: () = assert!(std::mem::size_of::<DML_DIAGONAL_MATRIX1_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_FILL_VALUE_CONSTANT_OPERATOR_DESC {
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ValueDataType: u32,
    pub _pad0: u32,
    pub Value: DML_SCALAR_UNION,
}
const _: () = assert!(std::mem::size_of::<DML_FILL_VALUE_CONSTANT_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_FILL_VALUE_SEQUENCE_OPERATOR_DESC {
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub ValueDataType: u32,
    pub _pad0: u32,
    pub ValueStart: DML_SCALAR_UNION,
    pub ValueDelta: DML_SCALAR_UNION,
}
const _: () = assert!(std::mem::size_of::<DML_FILL_VALUE_SEQUENCE_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_CUMULATIVE_SUMMATION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub AxisDirection: u32,
    pub HasExclusiveSum: BOOL,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_CUMULATIVE_SUMMATION_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_REVERSE_SUBSEQUENCES_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub SequenceLengthsTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_REVERSE_SUBSEQUENCES_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ARGMIN_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub AxisCount: u32,
    pub _pad0: u32,
    pub Axes: *const u32,
    pub AxisDirection: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_ARGMIN_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RANDOM_GENERATOR_OPERATOR_DESC {
    pub InputStateTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputStateTensor: *const DML_TENSOR_DESC,
    pub Type: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_RANDOM_GENERATOR_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_NONZERO_COORDINATES_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputCountTensor: *const DML_TENSOR_DESC,
    pub OutputCoordinatesTensor: *const DML_TENSOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_NONZERO_COORDINATES_OPERATOR_DESC>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_FOLD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub DimensionCount: u32,
    pub _pad0: u32,
    pub WindowSizes: *const u32,
    pub Strides: *const u32,
    pub Dilations: *const u32,
    pub StartPadding: *const u32,
    pub EndPadding: *const u32,
}
const _: () = assert!(std::mem::size_of::<DML_FOLD_OPERATOR_DESC>() == 64);

// ============================================================================
// Normalization, Recurrent, Attention, and Optimizer Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MEAN_VARIANCE_NORMALIZATION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub CrossChannel: BOOL,
    pub NormalizeVariance: BOOL,
    pub Epsilon: f32,
    pub _pad0: u32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MEAN_VARIANCE_NORMALIZATION_OPERATOR_DESC>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MEAN_VARIANCE_NORMALIZATION1_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub AxisCount: u32,
    pub _pad0: u32,
    pub Axes: *const u32,
    pub NormalizeVariance: BOOL,
    pub Epsilon: f32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MEAN_VARIANCE_NORMALIZATION1_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub AxisCount: u32,
    pub _pad0: u32,
    pub Axes: *const u32,
    pub UseMean: BOOL,
    pub UseVariance: BOOL,
    pub Epsilon: f32,
    pub _pad1: u32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BATCH_NORMALIZATION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub MeanTensor: *const DML_TENSOR_DESC,
    pub VarianceTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Spatial: BOOL,
    pub Epsilon: f32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_BATCH_NORMALIZATION_OPERATOR_DESC>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BATCH_NORMALIZATION_TRAINING_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub FusedAddTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputMeanTensor: *const DML_TENSOR_DESC,
    pub OutputVarianceTensor: *const DML_TENSOR_DESC,
    pub Epsilon: f32,
    pub _pad0: u32,
    pub FusedActivation: *const DML_OPERATOR_DESC,
}
const _: () = assert!(std::mem::size_of::<DML_BATCH_NORMALIZATION_TRAINING_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_BATCH_NORMALIZATION_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub MeanTensor: *const DML_TENSOR_DESC,
    pub VarianceTensor: *const DML_TENSOR_DESC,
    pub ScaleTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputScaleGradientTensor: *const DML_TENSOR_DESC,
    pub OutputBiasGradientTensor: *const DML_TENSOR_DESC,
    pub Epsilon: f32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_BATCH_NORMALIZATION_GRAD_OPERATOR_DESC>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LOCAL_RESPONSE_NORMALIZATION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub CrossChannel: BOOL,
    pub LocalSize: u32,
    pub Alpha: f32,
    pub Beta: f32,
    pub Bias: f32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_LOCAL_RESPONSE_NORMALIZATION_OPERATOR_DESC>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LOCAL_RESPONSE_NORMALIZATION_GRAD_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub InputGradientTensor: *const DML_TENSOR_DESC,
    pub OutputGradientTensor: *const DML_TENSOR_DESC,
    pub CrossChannel: BOOL,
    pub LocalSize: u32,
    pub Alpha: f32,
    pub Beta: f32,
    pub Bias: f32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_LOCAL_RESPONSE_NORMALIZATION_GRAD_OPERATOR_DESC>() == 48);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LP_NORMALIZATION_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub Axis: u32,
    pub Epsilon: f32,
    pub P: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_LP_NORMALIZATION_OPERATOR_DESC>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_RNN_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub WeightTensor: *const DML_TENSOR_DESC,
    pub RecurrenceTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub HiddenInitTensor: *const DML_TENSOR_DESC,
    pub SequenceLengthsTensor: *const DML_TENSOR_DESC,
    pub OutputSequenceTensor: *const DML_TENSOR_DESC,
    pub OutputSingleTensor: *const DML_TENSOR_DESC,
    pub ActivationDescCount: u32,
    pub _pad0: u32,
    pub ActivationDescs: *const DML_OPERATOR_DESC,
    pub Direction: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<DML_RNN_OPERATOR_DESC>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_LSTM_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub WeightTensor: *const DML_TENSOR_DESC,
    pub RecurrenceTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub HiddenInitTensor: *const DML_TENSOR_DESC,
    pub CellMemInitTensor: *const DML_TENSOR_DESC,
    pub SequenceLengthsTensor: *const DML_TENSOR_DESC,
    pub PeepholeTensor: *const DML_TENSOR_DESC,
    pub OutputSequenceTensor: *const DML_TENSOR_DESC,
    pub OutputSingleTensor: *const DML_TENSOR_DESC,
    pub OutputCellSingleTensor: *const DML_TENSOR_DESC,
    pub ActivationDescCount: u32,
    pub _pad0: u32,
    pub ActivationDescs: *const DML_OPERATOR_DESC,
    pub Direction: u32,
    pub ClipThreshold: f32,
    pub UseClipThreshold: BOOL,
    pub CoupleInputForget: BOOL,
}
const _: () = assert!(std::mem::size_of::<DML_LSTM_OPERATOR_DESC>() == 120);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GRU_OPERATOR_DESC {
    pub InputTensor: *const DML_TENSOR_DESC,
    pub WeightTensor: *const DML_TENSOR_DESC,
    pub RecurrenceTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub HiddenInitTensor: *const DML_TENSOR_DESC,
    pub SequenceLengthsTensor: *const DML_TENSOR_DESC,
    pub OutputSequenceTensor: *const DML_TENSOR_DESC,
    pub OutputSingleTensor: *const DML_TENSOR_DESC,
    pub ActivationDescCount: u32,
    pub _pad0: u32,
    pub ActivationDescs: *const DML_OPERATOR_DESC,
    pub Direction: u32,
    pub LinearBeforeReset: BOOL,
}
const _: () = assert!(std::mem::size_of::<DML_GRU_OPERATOR_DESC>() == 88);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MULTIHEAD_ATTENTION_OPERATOR_DESC {
    pub QueryTensor: *const DML_TENSOR_DESC,
    pub KeyTensor: *const DML_TENSOR_DESC,
    pub ValueTensor: *const DML_TENSOR_DESC,
    pub StackedQueryKeyTensor: *const DML_TENSOR_DESC,
    pub StackedKeyValueTensor: *const DML_TENSOR_DESC,
    pub StackedQueryKeyValueTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub MaskTensor: *const DML_TENSOR_DESC,
    pub RelativePositionBiasTensor: *const DML_TENSOR_DESC,
    pub PastKeyTensor: *const DML_TENSOR_DESC,
    pub PastValueTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputPresentKeyTensor: *const DML_TENSOR_DESC,
    pub OutputPresentValueTensor: *const DML_TENSOR_DESC,
    pub Scale: f32,
    pub MaskFilterValue: f32,
    pub HeadCount: u32,
    pub MaskType: u32,
}
const _: () = assert!(std::mem::size_of::<DML_MULTIHEAD_ATTENTION_OPERATOR_DESC>() == 128);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_MULTIHEAD_ATTENTION1_OPERATOR_DESC {
    pub QueryTensor: *const DML_TENSOR_DESC,
    pub KeyTensor: *const DML_TENSOR_DESC,
    pub ValueTensor: *const DML_TENSOR_DESC,
    pub StackedQueryKeyTensor: *const DML_TENSOR_DESC,
    pub StackedKeyValueTensor: *const DML_TENSOR_DESC,
    pub StackedQueryKeyValueTensor: *const DML_TENSOR_DESC,
    pub BiasTensor: *const DML_TENSOR_DESC,
    pub MaskTensor: *const DML_TENSOR_DESC,
    pub RelativePositionBiasTensor: *const DML_TENSOR_DESC,
    pub PastKeyTensor: *const DML_TENSOR_DESC,
    pub PastValueTensor: *const DML_TENSOR_DESC,
    pub PastSequenceLengthsTensor: *const DML_TENSOR_DESC,
    pub OutputTensor: *const DML_TENSOR_DESC,
    pub OutputPresentKeyTensor: *const DML_TENSOR_DESC,
    pub OutputPresentValueTensor: *const DML_TENSOR_DESC,
    pub Scale: f32,
    pub MaskFilterValue: f32,
    pub QueryHeadCount: u32,
    pub KeyValueHeadCount: u32,
    pub MaskType: u32,
    pub _pad0: u32,
}
const _: () = assert!(std::mem::size_of::<DML_MULTIHEAD_ATTENTION1_OPERATOR_DESC>() == 144);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_ADAM_OPTIMIZER_OPERATOR_DESC {
    pub InputParametersTensor: *const DML_TENSOR_DESC,
    pub InputFirstMomentTensor: *const DML_TENSOR_DESC,
    pub InputSecondMomentTensor: *const DML_TENSOR_DESC,
    pub GradientTensor: *const DML_TENSOR_DESC,
    pub TrainingStepTensor: *const DML_TENSOR_DESC,
    pub OutputParametersTensor: *const DML_TENSOR_DESC,
    pub OutputFirstMomentTensor: *const DML_TENSOR_DESC,
    pub OutputSecondMomentTensor: *const DML_TENSOR_DESC,
    pub LearningRate: f32,
    pub Beta1: f32,
    pub Beta2: f32,
    pub Epsilon: f32,
}
const _: () = assert!(std::mem::size_of::<DML_ADAM_OPTIMIZER_OPERATOR_DESC>() == 80);

// ============================================================================
// Type Aliases for Layout-Identical DirectML Operator Descriptors
// ============================================================================

pub type DML_ELEMENT_WISE_DEQUANTIZE_LINEAR_OPERATOR_DESC = DML_ELEMENT_WISE_QUANTIZE_LINEAR_OPERATOR_DESC;
pub type DML_DEQUANTIZE_OPERATOR_DESC = DML_QUANTIZE_OPERATOR_DESC;
pub type DML_ACTIVATION_LOG_SOFTMAX1_OPERATOR_DESC = DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC;
pub type DML_ACTIVATION_HARDMAX1_OPERATOR_DESC = DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC;
pub type DML_AVERAGE_POOLING_GRAD_OPERATOR_DESC = DML_AVERAGE_POOLING_OPERATOR_DESC;
pub type DML_SLICE_GRAD_OPERATOR_DESC = DML_SLICE1_OPERATOR_DESC;
pub type DML_RESAMPLE_GRAD_OPERATOR_DESC = DML_RESAMPLE1_OPERATOR_DESC;
pub type DML_RESAMPLE_GRAD1_OPERATOR_DESC = DML_RESAMPLE2_OPERATOR_DESC;
pub type DML_DEPTH_TO_SPACE_OPERATOR_DESC = DML_SPACE_TO_DEPTH_OPERATOR_DESC;
pub type DML_DEPTH_TO_SPACE1_OPERATOR_DESC = DML_SPACE_TO_DEPTH1_OPERATOR_DESC;
pub type DML_CUMULATIVE_PRODUCT_OPERATOR_DESC = DML_CUMULATIVE_SUMMATION_OPERATOR_DESC;
pub type DML_ARGMAX_OPERATOR_DESC = DML_ARGMIN_OPERATOR_DESC;
pub type DML_UNFOLD_OPERATOR_DESC = DML_FOLD_OPERATOR_DESC;
pub type DML_BATCH_NORMALIZATION_TRAINING_GRAD_OPERATOR_DESC = DML_BATCH_NORMALIZATION_GRAD_OPERATOR_DESC;
pub type DML_SCATTER_ELEMENTS_OPERATOR_DESC = DML_SCATTER_OPERATOR_DESC;

// ============================================================================
// Graph Compilation Descriptors
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GRAPH_DESC {
    pub InputCount: u32,
    pub OutputCount: u32,
    pub NodeCount: u32,
    pub _pad0: u32,
    pub Nodes: *const DML_GRAPH_NODE_DESC,
    pub InputEdgeCount: u32,
    pub _pad1: u32,
    pub InputEdges: *const DML_GRAPH_EDGE_DESC,
    pub OutputEdgeCount: u32,
    pub _pad2: u32,
    pub OutputEdges: *const DML_GRAPH_EDGE_DESC,
    pub IntermediateEdgeCount: u32,
    pub _pad3: u32,
    pub IntermediateEdges: *const DML_GRAPH_EDGE_DESC,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GRAPH_NODE_DESC {
    pub Type: u32,
    pub _pad: u32,
    pub Desc: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_OPERATOR_GRAPH_NODE_DESC {
    pub Operator: *mut c_void,
    pub Name: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_GRAPH_EDGE_DESC {
    pub Type: u32,
    pub _pad: u32,
    pub Desc: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_INPUT_GRAPH_EDGE_DESC {
    pub GraphInputIndex: u32,
    pub ToNodeIndex: u32,
    pub ToNodeInputIndex: u32,
    pub _pad: u32,
    pub Name: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_OUTPUT_GRAPH_EDGE_DESC {
    pub FromNodeIndex: u32,
    pub FromNodeOutputIndex: u32,
    pub GraphOutputIndex: u32,
    pub _pad: u32,
    pub Name: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DML_INTERMEDIATE_GRAPH_EDGE_DESC {
    pub FromNodeIndex: u32,
    pub FromNodeOutputIndex: u32,
    pub ToNodeIndex: u32,
    pub ToNodeInputIndex: u32,
    pub Name: *const u8,
}
