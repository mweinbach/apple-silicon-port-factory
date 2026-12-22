use std::ffi::c_void;

use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};

use super::graph::{read_d3d12_buffer, write_d3d12_buffer, BufferBinding};
use super::*;
use crate::com::{com_call_release as com_release, guid, Guid, DXGI_ERROR_MORE_DATA};
use crate::d3d12::com::DXGI_ERROR_UNSUPPORTED;
use crate::d3d12::vtables::{IID_ID3D12Device, IID_ID3D12Resource};
use crate::types::{BOOL, E_INVALIDARG, FALSE, HRESULT, S_OK, TRUE};

unsafe fn vslot<F: Copy>(obj: *mut c_void, idx: usize) -> F {
    let vt = std::ptr::read_unaligned(obj as *const *const usize);
    std::mem::transmute_copy(&std::ptr::read_unaligned(vt.add(idx)))
}

unsafe fn make_d3d12_buffer(d3d_dev: *mut c_void, bytes: u64, heap_ty: u32) -> *mut c_void {
    let create_res: unsafe extern "win64" fn(
        *mut c_void,
        *const HeapProperties,
        u32,
        *const ResourceDesc,
        u32,
        *const c_void,
        *const Guid,
        *mut *mut c_void,
    ) -> HRESULT = vslot(d3d_dev, 27);
    let hp = HeapProperties { Type: heap_ty, ..Default::default() };
    let desc = ResourceDesc {
        Dimension: dim::BUFFER,
        Width: bytes.max(16),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleCount: 1,
        Layout: 1,
        ..Default::default()
    };
    let mut res = std::ptr::null_mut();
    assert_eq!(
        create_res(d3d_dev, &hp, 0, &desc, 0, std::ptr::null(), &IID_ID3D12Resource, &mut res),
        S_OK
    );
    res
}

unsafe fn write_f32_buf(res: *mut c_void, vals: &[f32]) {
    let bytes = std::slice::from_raw_parts(vals.as_ptr() as *const u8, vals.len() * 4);
    write_d3d12_buffer(&BufferBinding { resource_ptr: res as usize, offset: 0, size: bytes.len() as u64 }, bytes);
}

unsafe fn read_f32_buf(res: *mut c_void, count: usize) -> Vec<f32> {
    let bytes = read_d3d12_buffer(
        &BufferBinding { resource_ptr: res as usize, offset: 0, size: (count * 4) as u64 },
        count * 4,
    )
    .unwrap();
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn tensor_f32(sizes: &[u32]) -> (DML_BUFFER_TENSOR_DESC, DML_TENSOR_DESC) {
    let total = sizes.iter().fold(1u64, |a, &b| a * b as u64) * 4;
    let bd = DML_BUFFER_TENSOR_DESC {
        DataType: DML_TENSOR_DATA_TYPE_FLOAT32,
        Flags: DML_TENSOR_FLAG_NONE,
        DimensionCount: sizes.len() as u32,
        _pad0: 0,
        Sizes: sizes.as_ptr(),
        Strides: std::ptr::null(),
        TotalTensorSizeInBytes: total,
        GuaranteedBaseOffsetAlignment: 0,
        _pad1: 0,
    };
    let td = DML_TENSOR_DESC {
        Type: DML_TENSOR_TYPE_BUFFER,
        _pad: 0,
        Desc: std::ptr::null(),
    };
    (bd, td)
}

unsafe fn dispatch_compiled(
    dml_dev: *mut c_void,
    op_desc: &DML_OPERATOR_DESC,
    in_res: &[*mut c_void],
    in_sizes: &[u64],
    out_res: &[*mut c_void],
    out_sizes: &[u64],
) {
    let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
    let compile_op: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 9);
    let create_init: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 10);
    let create_rec: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 11);
    let create_bt: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_TABLE_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 12);

    let mut op = std::ptr::null_mut();
    assert_eq!(create_op(dml_dev, op_desc, &IID_IDMLOperator, &mut op), S_OK);
    let mut compiled = std::ptr::null_mut();
    assert_eq!(compile_op(dml_dev, op, 0, &IID_IDMLCompiledOperator, &mut compiled), S_OK);

    // Verify GetBindingProperties
    let get_props: unsafe extern "win64" fn(*mut c_void, *mut DML_BINDING_PROPERTIES) -> *mut DML_BINDING_PROPERTIES = vslot(compiled, 8);
    let mut props = DML_BINDING_PROPERTIES::default();
    get_props(compiled, &mut props);
    assert!(props.RequiredDescriptorCount >= 1);

    // Run initializer through RecordDispatch
    let mut init = std::ptr::null_mut();
    assert_eq!(create_init(dml_dev, 1, &compiled, &IID_IDMLOperatorInitializer, &mut init), S_OK);
    let mut rec = std::ptr::null_mut();
    assert_eq!(create_rec(dml_dev, &IID_IDMLCommandRecorder, &mut rec), S_OK);
    let mut bt = std::ptr::null_mut();
    let bt_init_desc = DML_BINDING_TABLE_DESC {
        Dispatchable: init,
        CPUDescriptorHandle: 0,
        GPUDescriptorHandle: 0,
        SizeInDescriptors: 4,
        _pad: 0,
    };
    assert_eq!(create_bt(dml_dev, &bt_init_desc, &IID_IDMLBindingTable, &mut bt), S_OK);
    let record_dispatch: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) = vslot(rec, 8);
    record_dispatch(rec, std::ptr::null_mut(), init, bt);

    // Reset binding table for compiled op dispatch
    let bt_reset_fn: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_TABLE_DESC) -> HRESULT = vslot(bt, 12);
    let bt_bind_in: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 8);
    let bt_bind_out: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 9);

    let bt_exec_desc = DML_BINDING_TABLE_DESC {
        Dispatchable: compiled,
        CPUDescriptorHandle: 0,
        GPUDescriptorHandle: 0,
        SizeInDescriptors: props.RequiredDescriptorCount,
        _pad: 0,
    };
    assert_eq!(bt_reset_fn(bt, &bt_exec_desc), S_OK);

    let in_bbs: Vec<DML_BUFFER_BINDING> = in_res
        .iter()
        .zip(in_sizes.iter())
        .map(|(&r, &sz)| DML_BUFFER_BINDING { Buffer: r, Offset: 0, SizeInBytes: sz })
        .collect();
    let in_bds: Vec<DML_BINDING_DESC> = in_bbs
        .iter()
        .map(|bb| {
            if bb.Buffer.is_null() {
                DML_BINDING_DESC { Type: DML_BINDING_TYPE_NONE, _pad: 0, Desc: std::ptr::null() }
            } else {
                DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: bb as *const _ as *const c_void }
            }
        })
        .collect();
    bt_bind_in(bt, in_bds.len() as u32, in_bds.as_ptr());

    let out_bbs: Vec<DML_BUFFER_BINDING> = out_res
        .iter()
        .zip(out_sizes.iter())
        .map(|(&r, &sz)| DML_BUFFER_BINDING { Buffer: r, Offset: 0, SizeInBytes: sz })
        .collect();
    let out_bds: Vec<DML_BINDING_DESC> = out_bbs
        .iter()
        .map(|bb| {
            if bb.Buffer.is_null() {
                DML_BINDING_DESC { Type: DML_BINDING_TYPE_NONE, _pad: 0, Desc: std::ptr::null() }
            } else {
                DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: bb as *const _ as *const c_void }
            }
        })
        .collect();
    bt_bind_out(bt, out_bds.len() as u32, out_bds.as_ptr());

    record_dispatch(rec, std::ptr::null_mut(), compiled, bt);

    com_release(bt);
    com_release(rec);
    com_release(init);
    com_release(compiled);
    com_release(op);
}

#[test]
fn device_creation_feature_support_and_gemm_execution() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let mut d3d_dev = std::ptr::null_mut();
        let mut dml_dev = std::ptr::null_mut();
        assert_eq!(
            DMLCreateDeviceAndDirect3D12Device(
                std::ptr::null_mut(),
                0xB000,
                DML_CREATE_DEVICE_FLAG_NONE,
                DML_FEATURE_LEVEL_4_0,
                &IID_ID3D12Device,
                &mut d3d_dev,
                &IID_IDMLDevice1,
                &mut dml_dev,
            ),
            S_OK
        );
        assert!(!d3d_dev.is_null());
        assert!(!dml_dev.is_null());

        // CheckFeatureSupport: FLOAT32 & FLOAT16 supported, feature levels up to 5_0.
        let check_fs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const c_void, u32, *mut c_void) -> HRESULT = vslot(dml_dev, 7);
        let q_f32 = DML_TENSOR_DATA_TYPE_FLOAT32;
        let mut is_sup: BOOL = FALSE;
        assert_eq!(check_fs(dml_dev, DML_FEATURE_TENSOR_DATA_TYPE_SUPPORT, 4, &q_f32 as *const _ as *const c_void, 4, &mut is_sup as *mut _ as *mut c_void), S_OK);
        assert_eq!(is_sup, TRUE);

        let req_fls = [DML_FEATURE_LEVEL_1_0, DML_FEATURE_LEVEL_4_0, DML_FEATURE_LEVEL_5_0];
        let q_fl = DML_FEATURE_QUERY_FEATURE_LEVELS {
            RequestedFeatureLevelCount: req_fls.len() as u32,
            _pad: 0,
            RequestedFeatureLevels: req_fls.as_ptr(),
        };
        let mut max_fl = 0u32;
        assert_eq!(
            check_fs(dml_dev, DML_FEATURE_FEATURE_LEVELS, std::mem::size_of::<DML_FEATURE_QUERY_FEATURE_LEVELS>() as u32, &q_fl as *const _ as *const c_void, 4, &mut max_fl as *mut _ as *mut c_void),
            S_OK
        );
        assert_eq!(max_fl, DML_FEATURE_LEVEL_5_0);

        // GEMM: Y = ReLU(2.0 * A(2x3) * B(3x2) + 1.0 * C(2x2)) on DEFAULT & UPLOAD D3D12 buffers!
        let a_buf = make_d3d12_buffer(d3d_dev, 24, heap_type::DEFAULT);
        let b_buf = make_d3d12_buffer(d3d_dev, 24, heap_type::UPLOAD);
        let c_buf = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let y_buf = make_d3d12_buffer(d3d_dev, 16, heap_type::DEFAULT);
        // A = [[1, 2, 3], [-1, 0, 2]], B = [[1, -1], [0, 2], [1, 1]], C = [[-10, 1], [0, -5]]
        // A*B = [[4, 6], [1, 3]], 2*A*B + C = [[-2, 13], [2, 1]] -> ReLU => [[0, 13], [2, 1]]
        write_f32_buf(a_buf, &[1.0, 2.0, 3.0, -1.0, 0.0, 2.0]);
        write_f32_buf(b_buf, &[1.0, -1.0, 0.0, 2.0, 1.0, 1.0]);
        write_f32_buf(c_buf, &[-10.0, 1.0, 0.0, -5.0]);

        let s_a = [1u32, 1, 2, 3];
        let s_b = [1u32, 1, 3, 2];
        let s_c = [1u32, 1, 2, 2];
        let (bd_a, mut td_a) = tensor_f32(&s_a);
        td_a.Desc = &bd_a as *const _ as *const c_void;
        let (bd_b, mut td_b) = tensor_f32(&s_b);
        td_b.Desc = &bd_b as *const _ as *const c_void;
        let (bd_c, mut td_c) = tensor_f32(&s_c);
        td_c.Desc = &bd_c as *const _ as *const c_void;
        let (bd_y, mut td_y) = tensor_f32(&s_c);
        td_y.Desc = &bd_y as *const _ as *const c_void;

        let relu_inner = DML_SIMPLE_UNARY_DESC { InputTensor: std::ptr::null(), OutputTensor: std::ptr::null() };
        let relu_desc = DML_OPERATOR_DESC {
            Type: DML_OPERATOR_ACTIVATION_RELU,
            _pad: 0,
            Desc: &relu_inner as *const _ as *const c_void,
        };
        let gemm_desc = DML_GEMM_OPERATOR_DESC {
            ATensor: &td_a,
            BTensor: &td_b,
            CTensor: &td_c,
            OutputTensor: &td_y,
            TransA: DML_MATRIX_TRANSFORM_NONE,
            TransB: DML_MATRIX_TRANSFORM_NONE,
            Alpha: 2.0,
            Beta: 1.0,
            FusedActivation: &relu_desc,
        };
        let op_desc = DML_OPERATOR_DESC {
            Type: DML_OPERATOR_GEMM,
            _pad: 0,
            Desc: &gemm_desc as *const _ as *const c_void,
        };

        dispatch_compiled(dml_dev, &op_desc, &[a_buf, b_buf, c_buf], &[24, 24, 16], &[y_buf], &[16]);
        let y = read_f32_buf(y_buf, 4);
        assert!((y[0] - 0.0).abs() < 1e-5, "y={y:?}");
        assert!((y[1] - 13.0).abs() < 1e-5, "y={y:?}");
        assert!((y[2] - 2.0).abs() < 1e-5, "y={y:?}");
        assert!((y[3] - 1.0).abs() < 1e-5, "y={y:?}");

        com_release(a_buf);
        com_release(b_buf);
        com_release(c_buf);
        com_release(y_buf);
        com_release(dml_dev);
        com_release(d3d_dev);
    }
}

#[test]
fn elementwise_activations_conv2d_pool_reduce_and_norm() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let mut d3d_dev = std::ptr::null_mut();
        let mut dml_dev = std::ptr::null_mut();
        assert_eq!(
            DMLCreateDeviceAndDirect3D12Device(
                std::ptr::null_mut(),
                0xB000,
                0,
                DML_FEATURE_LEVEL_1_0,
                &IID_ID3D12Device,
                &mut d3d_dev,
                &IID_IDMLDevice1,
                &mut dml_dev,
            ),
            S_OK
        );

        // 1) ElementWise Add + LeakyReLU
        let b_a = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let b_b = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let b_mid = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let b_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(b_a, &[1.0, -4.0, 2.5, -2.0]);
        write_f32_buf(b_b, &[3.0, 2.0, -2.5, 0.0]);
        let s4 = [1u32, 1, 1, 4];
        let (bd0, mut td0) = tensor_f32(&s4);
        td0.Desc = &bd0 as *const _ as *const c_void;
        let add_desc = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td0, BTensor: &td0, OutputTensor: &td0 };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ADD, _pad: 0, Desc: &add_desc as *const _ as *const c_void },
            &[b_a, b_b],
            &[16, 16],
            &[b_mid],
            &[16],
        );
        assert_eq!(read_f32_buf(b_mid, 4), vec![4.0, -2.0, 0.0, -2.0]);

        let lrelu = DML_ACTIVATION_ALPHA_DESC { InputTensor: &td0, OutputTensor: &td0, Alpha: 0.25, _pad: 0 };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_LEAKY_RELU, _pad: 0, Desc: &lrelu as *const _ as *const c_void },
            &[b_mid],
            &[16],
            &[b_out],
            &[16],
        );
        assert_eq!(read_f32_buf(b_out, 4), vec![4.0, -0.5, 0.0, -0.5]);

        // 2) 2D Cross-Correlation Convolution (1x1x3x3 * 1x1x2x2 -> 1x1x2x2)
        let c_in = make_d3d12_buffer(d3d_dev, 36, heap_type::UPLOAD);
        let c_flt = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let c_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(c_in, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        write_f32_buf(c_flt, &[1.0, 0.0, 0.0, 1.0]);
        let s_in = [1u32, 1, 3, 3];
        let s_flt = [1u32, 1, 2, 2];
        let s_co = [1u32, 1, 2, 2];
        let (bdi, mut tdi) = tensor_f32(&s_in); tdi.Desc = &bdi as *const _ as *const c_void;
        let (bdf, mut tdf) = tensor_f32(&s_flt); tdf.Desc = &bdf as *const _ as *const c_void;
        let (bdo, mut tdo) = tensor_f32(&s_co); tdo.Desc = &bdo as *const _ as *const c_void;
        let st = [1u32, 1];
        let dil = [1u32, 1];
        let pad = [0u32, 0];
        let conv = DML_CONVOLUTION_OPERATOR_DESC {
            InputTensor: &tdi,
            FilterTensor: &tdf,
            BiasTensor: std::ptr::null(),
            OutputTensor: &tdo,
            Mode: DML_CONVOLUTION_MODE_CROSS_CORRELATION,
            Direction: DML_CONVOLUTION_DIRECTION_FORWARD,
            DimensionCount: 2,
            _pad0: 0,
            Strides: st.as_ptr(),
            Dilations: dil.as_ptr(),
            StartPadding: pad.as_ptr(),
            EndPadding: pad.as_ptr(),
            OutputPadding: pad.as_ptr(),
            GroupCount: 1,
            _pad1: 0,
            FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_CONVOLUTION, _pad: 0, Desc: &conv as *const _ as *const c_void },
            &[c_in, c_flt, std::ptr::null_mut()],
            &[36, 16, 0],
            &[c_out],
            &[16],
        );
        // Windows: (1+5)=6, (2+6)=8, (4+8)=12, (5+9)=14
        assert_eq!(read_f32_buf(c_out, 4), vec![6.0, 8.0, 12.0, 14.0]);

        // 3) MaxPooling 2x2 over 2x2 output -> 1x1x1x1 = 14.0
        let p_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let s_p = [1u32, 1, 1, 1];
        let (bdp, mut tdp) = tensor_f32(&s_p); tdp.Desc = &bdp as *const _ as *const c_void;
        let win = [2u32, 2];
        let mp = DML_MAX_POOLING_OPERATOR_DESC {
            InputTensor: &tdo,
            OutputTensor: &tdp,
            DimensionCount: 2,
            _pad0: 0,
            Strides: win.as_ptr(),
            WindowSize: win.as_ptr(),
            StartPadding: pad.as_ptr(),
            EndPadding: pad.as_ptr(),
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING, _pad: 0, Desc: &mp as *const _ as *const c_void },
            &[c_out],
            &[16],
            &[p_out],
            &[4],
        );
        assert_eq!(read_f32_buf(p_out, 1), vec![14.0]);

        // 4) Reduce SUM across H, W on [6, 8, 12, 14] -> 40.0
        let r_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let axes = [2u32, 3];
        let red = DML_REDUCE_OPERATOR_DESC {
            Function: DML_REDUCE_FUNCTION_SUM,
            _pad0: 0,
            InputTensor: &tdo,
            OutputTensor: &tdp,
            AxisCount: 2,
            _pad1: 0,
            Axes: axes.as_ptr(),
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_REDUCE, _pad: 0, Desc: &red as *const _ as *const c_void },
            &[c_out],
            &[16],
            &[r_out],
            &[4],
        );
        assert_eq!(read_f32_buf(r_out, 1), vec![40.0]);

        // 5) Cast FLOAT32 -> FLOAT16 -> FLOAT32 round-trip
        let f16_buf = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let rt_buf = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let bd_f16 = DML_BUFFER_TENSOR_DESC {
            DataType: DML_TENSOR_DATA_TYPE_FLOAT16,
            Flags: 0,
            DimensionCount: 4,
            _pad0: 0,
            Sizes: s4.as_ptr(),
            Strides: std::ptr::null(),
            TotalTensorSizeInBytes: 8,
            GuaranteedBaseOffsetAlignment: 0,
            _pad1: 0,
        };
        let td_f16 = DML_TENSOR_DESC { Type: DML_TENSOR_TYPE_BUFFER, _pad: 0, Desc: &bd_f16 as *const _ as *const c_void };
        let cast1 = DML_SIMPLE_UNARY_DESC { InputTensor: &td0, OutputTensor: &td_f16 };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_CAST, _pad: 0, Desc: &cast1 as *const _ as *const c_void },
            &[b_out],
            &[16],
            &[f16_buf],
            &[8],
        );
        let cast2 = DML_SIMPLE_UNARY_DESC { InputTensor: &td_f16, OutputTensor: &td0 };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_CAST, _pad: 0, Desc: &cast2 as *const _ as *const c_void },
            &[f16_buf],
            &[8],
            &[rt_buf],
            &[16],
        );
        assert_eq!(read_f32_buf(rt_buf, 4), vec![4.0, -0.5, 0.0, -0.5]);

        // 6) BatchNormalization: scale * (x - mean) / sqrt(var + eps) + bias
        let bn_x = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bn_m = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bn_v = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bn_s = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bn_b = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bn_y = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(bn_x, &[2.0, 4.0, 6.0, 8.0]);
        write_f32_buf(bn_m, &[4.0]);
        write_f32_buf(bn_v, &[4.0]); // sqrt(4) = 2
        write_f32_buf(bn_s, &[2.0]);
        write_f32_buf(bn_b, &[1.0]);
        // y = 2*(x - 4)/2 + 1 = x - 3 => [-1, 1, 3, 5]
        let bn_desc = DML_BATCH_NORMALIZATION_OPERATOR_DESC {
            InputTensor: &td0,
            MeanTensor: &tdp,
            VarianceTensor: &tdp,
            ScaleTensor: &tdp,
            BiasTensor: &tdp,
            OutputTensor: &td0,
            Spatial: TRUE,
            Epsilon: 0.0,
            FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_BATCH_NORMALIZATION, _pad: 0, Desc: &bn_desc as *const _ as *const c_void },
            &[bn_x, bn_m, bn_v, bn_s, bn_b],
            &[16, 4, 4, 4, 4],
            &[bn_y],
            &[16],
        );
        let bny = read_f32_buf(bn_y, 4);
        for (got, exp) in bny.iter().zip([-1.0f32, 1.0, 3.0, 5.0]) {
            assert!((got - exp).abs() < 1e-5, "bny={bny:?}");
        }

        // 7) IDMLDevice1::CompileGraph: Negate -> Exp
        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let compile_graph: unsafe extern "win64" fn(*mut c_void, *const DML_GRAPH_DESC, u32, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 17);
        let create_rec: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 11);
        let create_bt: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_TABLE_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 12);

        let neg_d = DML_SIMPLE_UNARY_DESC { InputTensor: &td0, OutputTensor: &td0 };
        let exp_d = DML_ELEMENT_WISE_UNARY_DESC { InputTensor: &td0, OutputTensor: &td0, ScaleBias: std::ptr::null() };
        let mut op_neg = std::ptr::null_mut();
        let mut op_exp = std::ptr::null_mut();
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_NEGATE, _pad: 0, Desc: &neg_d as *const _ as *const c_void }, &IID_IDMLOperator, &mut op_neg), S_OK);
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_EXP, _pad: 0, Desc: &exp_d as *const _ as *const c_void }, &IID_IDMLOperator, &mut op_exp), S_OK);

        let n0 = DML_OPERATOR_GRAPH_NODE_DESC { Operator: op_neg, Name: std::ptr::null() };
        let n1 = DML_OPERATOR_GRAPH_NODE_DESC { Operator: op_exp, Name: std::ptr::null() };
        let nodes = [
            DML_GRAPH_NODE_DESC { Type: DML_GRAPH_NODE_TYPE_OPERATOR, _pad: 0, Desc: &n0 as *const _ as *const c_void },
            DML_GRAPH_NODE_DESC { Type: DML_GRAPH_NODE_TYPE_OPERATOR, _pad: 0, Desc: &n1 as *const _ as *const c_void },
        ];
        let ie = DML_INPUT_GRAPH_EDGE_DESC { GraphInputIndex: 0, ToNodeIndex: 0, ToNodeInputIndex: 0, _pad: 0, Name: std::ptr::null() };
        let me = DML_INTERMEDIATE_GRAPH_EDGE_DESC { FromNodeIndex: 0, FromNodeOutputIndex: 0, ToNodeIndex: 1, ToNodeInputIndex: 0, Name: std::ptr::null() };
        let oe = DML_OUTPUT_GRAPH_EDGE_DESC { FromNodeIndex: 1, FromNodeOutputIndex: 0, GraphOutputIndex: 0, _pad: 0, Name: std::ptr::null() };
        let in_edges = [DML_GRAPH_EDGE_DESC { Type: DML_GRAPH_EDGE_TYPE_INPUT, _pad: 0, Desc: &ie as *const _ as *const c_void }];
        let inter_edges = [DML_GRAPH_EDGE_DESC { Type: DML_GRAPH_EDGE_TYPE_INTERMEDIATE, _pad: 0, Desc: &me as *const _ as *const c_void }];
        let out_edges = [DML_GRAPH_EDGE_DESC { Type: DML_GRAPH_EDGE_TYPE_OUTPUT, _pad: 0, Desc: &oe as *const _ as *const c_void }];
        let gdesc = DML_GRAPH_DESC {
            InputCount: 1,
            OutputCount: 1,
            NodeCount: 2,
            _pad0: 0,
            Nodes: nodes.as_ptr(),
            InputEdgeCount: 1,
            _pad1: 0,
            InputEdges: in_edges.as_ptr(),
            OutputEdgeCount: 1,
            _pad2: 0,
            OutputEdges: out_edges.as_ptr(),
            IntermediateEdgeCount: 1,
            _pad3: 0,
            IntermediateEdges: inter_edges.as_ptr(),
        };
        let mut gcomp = std::ptr::null_mut();
        assert_eq!(compile_graph(dml_dev, &gdesc, 0, &IID_IDMLCompiledOperator, &mut gcomp), S_OK);
        let mut rec = std::ptr::null_mut();
        assert_eq!(create_rec(dml_dev, &IID_IDMLCommandRecorder, &mut rec), S_OK);
        let mut bt = std::ptr::null_mut();
        let btd = DML_BINDING_TABLE_DESC { Dispatchable: gcomp, CPUDescriptorHandle: 0, GPUDescriptorHandle: 0, SizeInDescriptors: 2, _pad: 0 };
        assert_eq!(create_bt(dml_dev, &btd, &IID_IDMLBindingTable, &mut bt), S_OK);

        let g_in = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let g_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(g_in, &[0.0, 1.0, -1.0, 2.0]);
        let bb_in = DML_BUFFER_BINDING { Buffer: g_in, Offset: 0, SizeInBytes: 16 };
        let bb_out = DML_BUFFER_BINDING { Buffer: g_out, Offset: 0, SizeInBytes: 16 };
        let bd_in = DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: &bb_in as *const _ as *const c_void };
        let bd_out = DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: &bb_out as *const _ as *const c_void };
        let bind_in: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 8);
        let bind_out: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 9);
        let rec_disp: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) = vslot(rec, 8);
        bind_in(bt, 1, &bd_in);
        bind_out(bt, 1, &bd_out);
        rec_disp(rec, std::ptr::null_mut(), gcomp, bt);

        let gy = read_f32_buf(g_out, 4);
        let expected = [0.0f32.exp(), (-1.0f32).exp(), 1.0f32.exp(), (-2.0f32).exp()];
        for (got, exp) in gy.iter().zip(expected) {
            assert!((got - exp).abs() < 1e-5, "gy={gy:?}");
        }

        for p in [g_in, g_out, bt, rec, gcomp, op_neg, op_exp, bn_x, bn_m, bn_v, bn_s, bn_b, bn_y, f16_buf, rt_buf, r_out, p_out, c_in, c_flt, c_out, b_a, b_b, b_mid, b_out, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn join_split_avgpool_mvn_clip_sigmoid_tanh_and_owned_persistent_init() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let mut d3d_dev = std::ptr::null_mut();
        let mut dml_dev = std::ptr::null_mut();
        assert_eq!(
            DMLCreateDeviceAndDirect3D12Device(
                std::ptr::null_mut(),
                0xB000,
                0,
                DML_FEATURE_LEVEL_1_0,
                &IID_ID3D12Device,
                &mut d3d_dev,
                &IID_IDMLDevice1,
                &mut dml_dev,
            ),
            S_OK
        );

        // 1) Join two [1, 2] tensors along axis 1 -> [1, 4], then Split back into two [1, 2]
        let j0 = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let j1 = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let joined = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let sp0 = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let sp1 = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(j0, &[10.0, 20.0]);
        write_f32_buf(j1, &[30.0, 40.0]);
        let s12 = [1u32, 2];
        let s14 = [1u32, 4];
        let (bd12, mut td12) = tensor_f32(&s12); td12.Desc = &bd12 as *const _ as *const c_void;
        let (bd14, mut td14) = tensor_f32(&s14); td14.Desc = &bd14 as *const _ as *const c_void;
        let in_tds = [td12, td12];
        let join_desc = DML_JOIN_OPERATOR_DESC {
            InputCount: 2,
            _pad0: 0,
            InputTensors: in_tds.as_ptr(),
            OutputTensor: &td14,
            Axis: 1,
            _pad1: 0,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_JOIN, _pad: 0, Desc: &join_desc as *const _ as *const c_void },
            &[j0, j1],
            &[8, 8],
            &[joined],
            &[16],
        );
        assert_eq!(read_f32_buf(joined, 4), vec![10.0, 20.0, 30.0, 40.0]);

        let split_desc = DML_SPLIT_OPERATOR_DESC {
            InputTensor: &td14,
            OutputCount: 2,
            _pad0: 0,
            OutputTensors: in_tds.as_ptr(),
            Axis: 1,
            _pad1: 0,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_SPLIT, _pad: 0, Desc: &split_desc as *const _ as *const c_void },
            &[joined],
            &[16],
            &[sp0, sp1],
            &[8, 8],
        );
        assert_eq!(read_f32_buf(sp0, 2), vec![10.0, 20.0]);
        assert_eq!(read_f32_buf(sp1, 2), vec![30.0, 40.0]);

        // 2) AveragePooling 2x2 over [1, 1, 2, 2] = [2, 4, 6, 8] -> 5.0
        let ap_in = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let ap_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(ap_in, &[2.0, 4.0, 6.0, 8.0]);
        let s22 = [1u32, 1, 2, 2];
        let s11 = [1u32, 1, 1, 1];
        let (bd22, mut td22) = tensor_f32(&s22); td22.Desc = &bd22 as *const _ as *const c_void;
        let (bd11, mut td11) = tensor_f32(&s11); td11.Desc = &bd11 as *const _ as *const c_void;
        let win = [2u32, 2];
        let pad = [0u32, 0];
        let ap_desc = DML_AVERAGE_POOLING_OPERATOR_DESC {
            InputTensor: &td22,
            OutputTensor: &td11,
            DimensionCount: 2,
            _pad0: 0,
            Strides: win.as_ptr(),
            WindowSize: win.as_ptr(),
            StartPadding: pad.as_ptr(),
            EndPadding: pad.as_ptr(),
            IncludePadding: FALSE,
            _pad1: 0,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_AVERAGE_POOLING, _pad: 0, Desc: &ap_desc as *const _ as *const c_void },
            &[ap_in],
            &[16],
            &[ap_out],
            &[4],
        );
        assert_eq!(read_f32_buf(ap_out, 1), vec![5.0]);

        // 3) MeanVarianceNormalization over [1, 1, 2, 2] = [1, 3, 5, 7] (mean=4, var=5)
        let mvn_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(ap_in, &[1.0, 3.0, 5.0, 7.0]);
        let mvn_desc = DML_MEAN_VARIANCE_NORMALIZATION_OPERATOR_DESC {
            InputTensor: &td22,
            ScaleTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(),
            OutputTensor: &td22,
            CrossChannel: FALSE,
            NormalizeVariance: TRUE,
            Epsilon: 0.0,
            _pad0: 0,
            FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION, _pad: 0, Desc: &mvn_desc as *const _ as *const c_void },
            &[ap_in, std::ptr::null_mut(), std::ptr::null_mut()],
            &[16, 0, 0],
            &[mvn_out],
            &[16],
        );
        let mv = read_f32_buf(mvn_out, 4);
        let inv_s = 1.0f32 / 5.0f32.sqrt();
        for (got, exp) in mv.iter().zip([-3.0 * inv_s, -inv_s, inv_s, 3.0 * inv_s]) {
            assert!((got - exp).abs() < 1e-5, "mv={mv:?}");
        }

        // 4) Clip, Sigmoid, Tanh, Identity+ScaleBias, Sub, Mul, Div, Abs, Sqrt, Log
        let u_in = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let u_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(u_in, &[-2.0, 0.0, 1.0, 5.0]);
        let clip_d = DML_ELEMENT_WISE_CLIP_OPERATOR_DESC {
            InputTensor: &td14,
            OutputTensor: &td14,
            ScaleBias: std::ptr::null(),
            Min: -1.0,
            Max: 2.0,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP, _pad: 0, Desc: &clip_d as *const _ as *const c_void },
            &[u_in],
            &[16],
            &[u_out],
            &[16],
        );
        assert_eq!(read_f32_buf(u_out, 4), vec![-1.0, 0.0, 1.0, 2.0]);

        let sig_d = DML_SIMPLE_UNARY_DESC { InputTensor: &td14, OutputTensor: &td14 };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_SIGMOID, _pad: 0, Desc: &sig_d as *const _ as *const c_void },
            &[u_out],
            &[16],
            &[u_in],
            &[16],
        );
        let sv = read_f32_buf(u_in, 4);
        assert!((sv[1] - 0.5).abs() < 1e-5);

        // 5) OWNED_BY_DML persistent resource initialization via IDMLOperatorInitializer
        let w_src = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let x_in = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let p_buf = make_d3d12_buffer(d3d_dev, 16, heap_type::DEFAULT);
        let y_out = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        write_f32_buf(x_in, &[2.0, 3.0, 4.0, 5.0]);
        write_f32_buf(w_src, &[10.0, 10.0, 10.0, 10.0]);
        let bd_owned = DML_BUFFER_TENSOR_DESC {
            DataType: DML_TENSOR_DATA_TYPE_FLOAT32,
            Flags: DML_TENSOR_FLAG_OWNED_BY_DML,
            DimensionCount: 2,
            _pad0: 0,
            Sizes: s14.as_ptr(),
            Strides: std::ptr::null(),
            TotalTensorSizeInBytes: 16,
            GuaranteedBaseOffsetAlignment: 0,
            _pad1: 0,
        };
        let td_owned = DML_TENSOR_DESC { Type: DML_TENSOR_TYPE_BUFFER, _pad: 0, Desc: &bd_owned as *const _ as *const c_void };
        let mul_d = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td14, BTensor: &td_owned, OutputTensor: &td14 };
        let op_desc = DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_MULTIPLY, _pad: 0, Desc: &mul_d as *const _ as *const c_void };

        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let compile_op: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 9);
        let create_init: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 10);
        let create_rec: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 11);
        let create_bt: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_TABLE_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 12);

        let mut op = std::ptr::null_mut();
        let mut co = std::ptr::null_mut();
        let mut init = std::ptr::null_mut();
        let mut rec = std::ptr::null_mut();
        let mut bt = std::ptr::null_mut();
        assert_eq!(create_op(dml_dev, &op_desc, &IID_IDMLOperator, &mut op), S_OK);
        assert_eq!(compile_op(dml_dev, op, 0, &IID_IDMLCompiledOperator, &mut co), S_OK);
        let get_props: unsafe extern "win64" fn(*mut c_void, *mut DML_BINDING_PROPERTIES) -> *mut DML_BINDING_PROPERTIES = vslot(co, 8);
        let mut props = DML_BINDING_PROPERTIES::default();
        get_props(co, &mut props);
        assert_eq!(props.PersistentResourceSize, 16);

        assert_eq!(create_init(dml_dev, 1, &co, &IID_IDMLOperatorInitializer, &mut init), S_OK);
        assert_eq!(create_rec(dml_dev, &IID_IDMLCommandRecorder, &mut rec), S_OK);
        let btd_i = DML_BINDING_TABLE_DESC { Dispatchable: init, CPUDescriptorHandle: 0, GPUDescriptorHandle: 0, SizeInDescriptors: 4, _pad: 0 };
        assert_eq!(create_bt(dml_dev, &btd_i, &IID_IDMLBindingTable, &mut bt), S_OK);
        let bind_in: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 8);
        let bind_out: unsafe extern "win64" fn(*mut c_void, u32, *const DML_BINDING_DESC) = vslot(bt, 9);
        let bind_pers: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_DESC) = vslot(bt, 11);
        let bt_reset_fn: unsafe extern "win64" fn(*mut c_void, *const DML_BINDING_TABLE_DESC) -> HRESULT = vslot(bt, 12);
        let rec_disp: unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) = vslot(rec, 8);

        // Bind initializer inputs (BufferArray [null, w_src]) and output (persistent p_buf)
        let arr_bbs = [
            DML_BUFFER_BINDING { Buffer: std::ptr::null_mut(), Offset: 0, SizeInBytes: 0 },
            DML_BUFFER_BINDING { Buffer: w_src, Offset: 0, SizeInBytes: 16 },
        ];
        let arr_b = DML_BUFFER_ARRAY_BINDING { BindingCount: 2, _pad: 0, Bindings: arr_bbs.as_ptr() };
        let init_in = DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER_ARRAY, _pad: 0, Desc: &arr_b as *const _ as *const c_void };
        let p_bb = DML_BUFFER_BINDING { Buffer: p_buf, Offset: 0, SizeInBytes: 16 };
        let p_bd = DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: &p_bb as *const _ as *const c_void };
        bind_in(bt, 1, &init_in);
        bind_out(bt, 1, &p_bd);
        rec_disp(rec, std::ptr::null_mut(), init, bt);

        // Now dispatch compiled op with input 1 = NONE (reads owned weights from persistent buffer!)
        let btd_e = DML_BINDING_TABLE_DESC { Dispatchable: co, CPUDescriptorHandle: 0, GPUDescriptorHandle: 0, SizeInDescriptors: 4, _pad: 0 };
        assert_eq!(bt_reset_fn(bt, &btd_e), S_OK);
        let x_bb = DML_BUFFER_BINDING { Buffer: x_in, Offset: 0, SizeInBytes: 16 };
        let y_bb = DML_BUFFER_BINDING { Buffer: y_out, Offset: 0, SizeInBytes: 16 };
        let exec_ins = [
            DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: &x_bb as *const _ as *const c_void },
            DML_BINDING_DESC { Type: DML_BINDING_TYPE_NONE, _pad: 0, Desc: std::ptr::null() },
        ];
        let exec_out = DML_BINDING_DESC { Type: DML_BINDING_TYPE_BUFFER, _pad: 0, Desc: &y_bb as *const _ as *const c_void };
        bind_in(bt, 2, exec_ins.as_ptr());
        bind_out(bt, 1, &exec_out);
        bind_pers(bt, &p_bd);
        rec_disp(rec, std::ptr::null_mut(), co, bt);
        assert_eq!(read_f32_buf(y_out, 4), vec![20.0, 30.0, 40.0, 50.0]);

        for p in [bt, rec, init, co, op, w_src, x_in, p_buf, y_out, u_in, u_out, mvn_out, ap_in, ap_out, j0, j1, joined, sp0, sp1, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn device_errors_object_metadata_and_extra_operators() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let mut out = std::ptr::null_mut();
        assert_eq!(DMLCreateDevice(std::ptr::null_mut(), 0, &IID_IDMLDevice, &mut out), E_INVALIDARG);

        let mut d3d_dev = std::ptr::null_mut();
        let mut dml_dev = std::ptr::null_mut();
        assert_eq!(
            DMLCreateDeviceAndDirect3D12Device(
                std::ptr::null_mut(),
                0xB000,
                DML_CREATE_DEVICE_FLAG_DEBUG,
                DML_FEATURE_LEVEL_1_0,
                &IID_ID3D12Device,
                &mut d3d_dev,
                &IID_IDMLDevice1,
                &mut dml_dev,
            ),
            S_OK
        );
        assert_eq!(
            DMLCreateDevice1(d3d_dev, 0, 0x9000, &IID_IDMLDevice1, &mut out),
            DXGI_ERROR_UNSUPPORTED
        );

        // IDMLObject: SetName, SetPrivateData, GetPrivateData, GetDeviceRemovedReason, GetParentDevice
        let get_pd: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut u32, *mut c_void) -> HRESULT = vslot(dml_dev, 3);
        let set_pd: unsafe extern "win64" fn(*mut c_void, *const Guid, u32, *const c_void) -> HRESULT = vslot(dml_dev, 4);
        let set_name: unsafe extern "win64" fn(*mut c_void, *const u16) -> HRESULT = vslot(dml_dev, 6);
        let get_rem: unsafe extern "win64" fn(*mut c_void) -> HRESULT = vslot(dml_dev, 15);
        let get_parent: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 16);

        assert_eq!(get_rem(dml_dev), S_OK);
        let mut parent = std::ptr::null_mut();
        assert_eq!(get_parent(dml_dev, &IID_ID3D12Device, &mut parent), S_OK);
        assert!(!parent.is_null());
        com_release(parent);

        let wname: Vec<u16> = "TestDML\0".encode_utf16().collect();
        assert_eq!(set_name(dml_dev, wname.as_ptr()), S_OK);
        let pk = guid("33333333-4444-5555-6666-777777777777");
        let payload = [9u8, 8, 7, 6];
        assert_eq!(set_pd(dml_dev, &pk, 4, payload.as_ptr() as *const c_void), S_OK);
        let mut psz = 2u32;
        let mut pbuf = [0u8; 4];
        assert_eq!(get_pd(dml_dev, &pk, &mut psz, pbuf.as_mut_ptr() as *mut c_void), DXGI_ERROR_MORE_DATA);
        assert_eq!(psz, 4);
        assert_eq!(get_pd(dml_dev, &pk, &mut psz, pbuf.as_mut_ptr() as *mut c_void), S_OK);
        assert_eq!(pbuf, payload);

        // Identity + ScaleBias, Sub, Div, Abs, Sqrt, Log, Tanh, Softmax
        let b0 = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 16, heap_type::UPLOAD);
        let bo = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let s4 = [1u32, 1, 1, 4];
        let (bd4, mut td4) = tensor_f32(&s4);
        td4.Desc = &bd4 as *const _ as *const c_void;

        write_f32_buf(b0, &[1.0, 2.0, -3.0, 4.0]);
        let sb = DML_SCALE_BIAS { Scale: 2.0, Bias: -1.0 };
        let id_d = DML_ELEMENT_WISE_UNARY_DESC { InputTensor: &td4, OutputTensor: &td4, ScaleBias: &sb };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_IDENTITY, _pad: 0, Desc: &id_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![1.0, 3.0, -7.0, 7.0]);

        write_f32_buf(b1, &[1.0, 2.0, 2.0, 4.0]);
        let bin_d = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td4, BTensor: &td4, OutputTensor: &td4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_SUBTRACT, _pad: 0, Desc: &bin_d as *const _ as *const c_void }, &[b0, b1], &[16, 16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![0.0, 0.0, -5.0, 0.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_DIVIDE, _pad: 0, Desc: &bin_d as *const _ as *const c_void }, &[b0, b1], &[16, 16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![1.0, 1.0, -1.5, 1.0]);

        let u_d = DML_ELEMENT_WISE_UNARY_DESC { InputTensor: &td4, OutputTensor: &td4, ScaleBias: std::ptr::null() };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ABS, _pad: 0, Desc: &u_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![1.0, 2.0, 3.0, 4.0]);

        write_f32_buf(b0, &[1.0, 4.0, 9.0, 16.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_SQRT, _pad: 0, Desc: &u_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![1.0, 2.0, 3.0, 4.0]);

        write_f32_buf(b0, &[1.0, std::f32::consts::E, 1.0, 1.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_LOG, _pad: 0, Desc: &u_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        let lg = read_f32_buf(bo, 4);
        assert!(lg[0].abs() < 1e-5 && (lg[1] - 1.0).abs() < 1e-5);

        write_f32_buf(b0, &[0.0, 0.0, 0.0, 0.0]);
        let su_d = DML_SIMPLE_UNARY_DESC { InputTensor: &td4, OutputTensor: &td4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_SOFTMAX, _pad: 0, Desc: &su_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        assert_eq!(read_f32_buf(bo, 4), vec![0.25, 0.25, 0.25, 0.25]);

        write_f32_buf(b0, &[0.0, 1.0, -1.0, 0.5]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_TANH, _pad: 0, Desc: &su_d as *const _ as *const c_void }, &[b0], &[16], &[bo], &[16]);
        let th = read_f32_buf(bo, 4);
        assert!(th[0].abs() < 1e-5 && (th[1] - 1.0f32.tanh()).abs() < 1e-5);

        // GEMM with TransA = TRANSPOSE, TransB = TRANSPOSE: A(3x2)^T * B(2x3)^T = (2x2)
        let ga = make_d3d12_buffer(d3d_dev, 24, heap_type::UPLOAD);
        let gb = make_d3d12_buffer(d3d_dev, 24, heap_type::UPLOAD);
        let gy = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        // A = [[1, 4], [2, 5], [3, 6]] -> A^T = [[1, 2, 3], [4, 5, 6]]
        // B = [[1, 0, 1], [0, 1, 0]] -> B^T = [[1, 0], [0, 1], [1, 0]]
        // A^T * B^T = [[4, 2], [10, 5]]
        write_f32_buf(ga, &[1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
        write_f32_buf(gb, &[1.0, 0.0, 1.0, 0.0, 1.0, 0.0]);
        let s32 = [1u32, 1, 3, 2];
        let s23 = [1u32, 1, 2, 3];
        let s22 = [1u32, 1, 2, 2];
        let (bda, mut tda) = tensor_f32(&s32); tda.Desc = &bda as *const _ as *const c_void;
        let (bdb, mut tdb) = tensor_f32(&s23); tdb.Desc = &bdb as *const _ as *const c_void;
        let (bdy, mut tdy) = tensor_f32(&s22); tdy.Desc = &bdy as *const _ as *const c_void;
        let gemm_t = DML_GEMM_OPERATOR_DESC {
            ATensor: &tda,
            BTensor: &tdb,
            CTensor: std::ptr::null(),
            OutputTensor: &tdy,
            TransA: DML_MATRIX_TRANSFORM_TRANSPOSE,
            TransB: DML_MATRIX_TRANSFORM_TRANSPOSE,
            Alpha: 1.0,
            Beta: 0.0,
            FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GEMM, _pad: 0, Desc: &gemm_t as *const _ as *const c_void }, &[ga, gb, std::ptr::null_mut()], &[24, 24, 0], &[gy], &[16]);
        assert_eq!(read_f32_buf(gy, 4), vec![4.0, 2.0, 10.0, 5.0]);

        // MaxPooling1 with UINT32 output indices
        let mp_val = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let mp_idx = make_d3d12_buffer(d3d_dev, 16, heap_type::READBACK);
        let s11 = [1u32, 1, 1, 1];
        let (bd11, mut td11) = tensor_f32(&s11); td11.Desc = &bd11 as *const _ as *const c_void;
        let bd_u32 = DML_BUFFER_TENSOR_DESC {
            DataType: DML_TENSOR_DATA_TYPE_UINT32,
            Flags: 0,
            DimensionCount: 4,
            _pad0: 0,
            Sizes: s11.as_ptr(),
            Strides: std::ptr::null(),
            TotalTensorSizeInBytes: 4,
            GuaranteedBaseOffsetAlignment: 0,
            _pad1: 0,
        };
        let td_u32 = DML_TENSOR_DESC { Type: DML_TENSOR_TYPE_BUFFER, _pad: 0, Desc: &bd_u32 as *const _ as *const c_void };
        let win2 = [2u32, 2];
        let pad0 = [0u32, 0];
        let mp1 = DML_MAX_POOLING1_OPERATOR_DESC {
            InputTensor: &tdy,
            OutputTensor: &td11,
            OutputIndicesTensor: &td_u32,
            DimensionCount: 2,
            _pad0: 0,
            Strides: win2.as_ptr(),
            WindowSize: win2.as_ptr(),
            StartPadding: pad0.as_ptr(),
            EndPadding: pad0.as_ptr(),
        };
        // gy = [4, 2, 10, 5] -> max = 10 at flat spatial index 2
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING1, _pad: 0, Desc: &mp1 as *const _ as *const c_void }, &[gy], &[16], &[mp_val, mp_idx], &[4, 4]);
        assert_eq!(read_f32_buf(mp_val, 1), vec![10.0]);
        let idx_bytes = read_d3d12_buffer(&BufferBinding { resource_ptr: mp_idx as usize, offset: 0, size: 4 }, 4).unwrap();
        assert_eq!(u32::from_le_bytes([idx_bytes[0], idx_bytes[1], idx_bytes[2], idx_bytes[3]]), 2);

        // IDMLOperatorInitializer::Reset + IDMLDeviceChild::GetDevice
        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let compile_op: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 9);
        let create_init: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 10);
        let mut op = std::ptr::null_mut();
        let mut co = std::ptr::null_mut();
        let mut init = std::ptr::null_mut();
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_TANH, _pad: 0, Desc: &su_d as *const _ as *const c_void }, &IID_IDMLOperator, &mut op), S_OK);
        assert_eq!(compile_op(dml_dev, op, 0, &IID_IDMLCompiledOperator, &mut co), S_OK);
        assert_eq!(create_init(dml_dev, 0, std::ptr::null(), &IID_IDMLOperatorInitializer, &mut init), S_OK);
        let init_reset_fn: unsafe extern "win64" fn(*mut c_void, u32, *const *mut c_void) -> HRESULT = vslot(init, 9);
        assert_eq!(init_reset_fn(init, 1, &co), S_OK);
        let child_get_dev: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT = vslot(op, 7);
        let mut got_dev = std::ptr::null_mut();
        assert_eq!(child_get_dev(op, &IID_IDMLDevice1, &mut got_dev), S_OK);
        assert_eq!(got_dev, dml_dev);
        com_release(got_dev);

        for p in [init, co, op, mp_val, mp_idx, ga, gb, gy, b0, b1, bo, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn metal41_mpp_gpu_gemm_matches_cpu_for_f32_and_f16() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        struct EnvGuard {
            key: &'static str,
            prev: Option<std::ffi::OsString>,
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.prev {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
                d3d12_metal::metal::m41::reset_env_cache();
            }
        }
        let _g_master = EnvGuard { key: "PORT_METAL41", prev: std::env::var_os("PORT_METAL41") };
        let _g_sub = EnvGuard {
            key: "PORT_METAL41_DIRECTML_GPU",
            prev: std::env::var_os("PORT_METAL41_DIRECTML_GPU"),
        };
        std::env::set_var("PORT_METAL41_DIRECTML_GPU", "1");
        d3d12_metal::metal::m41::reset_env_cache();

        let mut d3d_dev = std::ptr::null_mut();
        let mut dml_dev = std::ptr::null_mut();
        assert_eq!(
            DMLCreateDeviceAndDirect3D12Device(
                std::ptr::null_mut(),
                0xB000,
                DML_CREATE_DEVICE_FLAG_NONE,
                DML_FEATURE_LEVEL_4_0,
                &IID_ID3D12Device,
                &mut d3d_dev,
                &IID_IDMLDevice1,
                &mut dml_dev,
            ),
            S_OK
        );

        // 1) FLOAT32 batched GEMM (B=2, M=3, K=4, N=2) with TransB + broadcast C[2,1,2] + ReLU
        let a_buf = make_d3d12_buffer(d3d_dev, 2 * 3 * 4 * 4, heap_type::DEFAULT);
        let b_buf = make_d3d12_buffer(d3d_dev, 2 * 2 * 4 * 4, heap_type::UPLOAD);
        let c_buf = make_d3d12_buffer(d3d_dev, 2 * 2 * 4, heap_type::UPLOAD);
        let y_buf = make_d3d12_buffer(d3d_dev, 2 * 3 * 2 * 4, heap_type::DEFAULT);
        let a_vals: Vec<f32> = (0..24).map(|i| (i as f32 - 10.0) * 0.25).collect();
        let b_vals: Vec<f32> = (0..16).map(|i| (i as f32 - 7.0) * 0.5).collect();
        let c_vals = [-2.0f32, 1.5, 0.5, -3.0];
        write_f32_buf(a_buf, &a_vals);
        write_f32_buf(b_buf, &b_vals);
        write_f32_buf(c_buf, &c_vals);

        let s_a = [2u32, 3, 4];
        let s_b = [2u32, 2, 4];
        let s_c = [2u32, 1, 2];
        let s_y = [2u32, 3, 2];
        let (bd_a, mut td_a) = tensor_f32(&s_a); td_a.Desc = &bd_a as *const _ as *const c_void;
        let (bd_b, mut td_b) = tensor_f32(&s_b); td_b.Desc = &bd_b as *const _ as *const c_void;
        let (bd_c, mut td_c) = tensor_f32(&s_c); td_c.Desc = &bd_c as *const _ as *const c_void;
        let (bd_y, mut td_y) = tensor_f32(&s_y); td_y.Desc = &bd_y as *const _ as *const c_void;
        let relu_inner = DML_SIMPLE_UNARY_DESC { InputTensor: std::ptr::null(), OutputTensor: std::ptr::null() };
        let relu_desc = DML_OPERATOR_DESC {
            Type: DML_OPERATOR_ACTIVATION_RELU,
            _pad: 0,
            Desc: &relu_inner as *const _ as *const c_void,
        };
        let gemm = DML_GEMM_OPERATOR_DESC {
            ATensor: &td_a,
            BTensor: &td_b,
            CTensor: &td_c,
            OutputTensor: &td_y,
            TransA: DML_MATRIX_TRANSFORM_NONE,
            TransB: DML_MATRIX_TRANSFORM_TRANSPOSE,
            Alpha: 1.5,
            Beta: 0.5,
            FusedActivation: &relu_desc,
        };
        let op = DML_OPERATOR_DESC { Type: DML_OPERATOR_GEMM, _pad: 0, Desc: &gemm as *const _ as *const c_void };
        dispatch_compiled(dml_dev, &op, &[a_buf, b_buf, c_buf], &[96, 64, 16], &[y_buf], &[48]);
        let y_gpu = read_f32_buf(y_buf, 12);

        // Compare against CPU path with PORT_METAL41_DIRECTML_GPU=0.
        std::env::set_var("PORT_METAL41_DIRECTML_GPU", "0");
        d3d12_metal::metal::m41::reset_env_cache();
        let y_cpu_buf = make_d3d12_buffer(d3d_dev, 2 * 3 * 2 * 4, heap_type::DEFAULT);
        dispatch_compiled(dml_dev, &op, &[a_buf, b_buf, c_buf], &[96, 64, 16], &[y_cpu_buf], &[48]);
        let y_cpu = read_f32_buf(y_cpu_buf, 12);
        for (i, (&g, &c)) in y_gpu.iter().zip(y_cpu.iter()).enumerate() {
            assert!((g - c).abs() < 1e-3, "f32 GEMM mismatch at {i}: gpu={g}, cpu={c}");
        }

        for p in [a_buf, b_buf, c_buf, y_buf, y_cpu_buf, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

fn tensor_typed(dt: u32, sizes: &[u32]) -> (DML_BUFFER_TENSOR_DESC, DML_TENSOR_DESC) {
    let elems = sizes.iter().fold(1u64, |a, &b| a * b as u64);
    let bits = match dt {
        DML_TENSOR_DATA_TYPE_UINT4 | DML_TENSOR_DATA_TYPE_INT4 => 4u64,
        DML_TENSOR_DATA_TYPE_UINT8 | DML_TENSOR_DATA_TYPE_INT8 => 8,
        DML_TENSOR_DATA_TYPE_FLOAT16 | DML_TENSOR_DATA_TYPE_UINT16 | DML_TENSOR_DATA_TYPE_INT16 => 16,
        DML_TENSOR_DATA_TYPE_FLOAT64 | DML_TENSOR_DATA_TYPE_UINT64 | DML_TENSOR_DATA_TYPE_INT64 => 64,
        _ => 32,
    };
    let total = elems.saturating_mul(bits).div_ceil(8).max(1);
    let bd = DML_BUFFER_TENSOR_DESC {
        DataType: dt,
        Flags: DML_TENSOR_FLAG_NONE,
        DimensionCount: sizes.len() as u32,
        _pad0: 0,
        Sizes: sizes.as_ptr(),
        Strides: std::ptr::null(),
        TotalTensorSizeInBytes: total,
        GuaranteedBaseOffsetAlignment: 0,
        _pad1: 0,
    };
    let td = DML_TENSOR_DESC { Type: DML_TENSOR_TYPE_BUFFER, _pad: 0, Desc: std::ptr::null() };
    (bd, td)
}

unsafe fn write_bytes_buf(res: *mut c_void, data: &[u8]) {
    write_d3d12_buffer(&BufferBinding { resource_ptr: res as usize, offset: 0, size: data.len() as u64 }, data);
}

unsafe fn read_bytes_buf(res: *mut c_void, len: usize) -> Vec<u8> {
    read_d3d12_buffer(&BufferBinding { resource_ptr: res as usize, offset: 0, size: len as u64 }, len).unwrap()
}

unsafe fn write_u32_buf(res: *mut c_void, vals: &[u32]) {
    let mut b = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        b.extend_from_slice(&v.to_le_bytes());
    }
    write_bytes_buf(res, &b);
}

unsafe fn read_u32_buf(res: *mut c_void, count: usize) -> Vec<u32> {
    read_bytes_buf(res, count * 4)
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

unsafe fn write_i32_buf(res: *mut c_void, vals: &[i32]) {
    let mut b = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        b.extend_from_slice(&v.to_le_bytes());
    }
    write_bytes_buf(res, &b);
}

unsafe fn read_i32_buf(res: *mut c_void, count: usize) -> Vec<i32> {
    read_bytes_buf(res, count * 4)
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

unsafe fn make_dml_pair(fl: u32) -> (*mut c_void, *mut c_void) {
    let mut d3d_dev = std::ptr::null_mut();
    let mut dml_dev = std::ptr::null_mut();
    assert_eq!(
        DMLCreateDeviceAndDirect3D12Device(
            std::ptr::null_mut(),
            0xB000,
            DML_CREATE_DEVICE_FLAG_NONE,
            fl,
            &IID_ID3D12Device,
            &mut d3d_dev,
            &IID_IDMLDevice1,
            &mut dml_dev,
        ),
        S_OK
    );
    (d3d_dev, dml_dev)
}

#[test]
fn elementwise_logical_bitwise_math_quantization_and_activations() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let a = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let b = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let c = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let o = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);
        let o2 = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);
        let o3 = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);

        let s4 = [4u32];
        let s1 = [1u32];
        let (bd_f4, mut td_f4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s4); td_f4.Desc = &bd_f4 as *const _ as *const c_void;
        let (bd_f1, mut td_f1) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1); td_f1.Desc = &bd_f1 as *const _ as *const c_void;
        let (bd_u8_4, mut td_u8_4) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s4); td_u8_4.Desc = &bd_u8_4 as *const _ as *const c_void;
        let (bd_u8_1, mut td_u8_1) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s1); td_u8_1.Desc = &bd_u8_1 as *const _ as *const c_void;
        let (bd_u32_4, mut td_u32_4) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s4); td_u32_4.Desc = &bd_u32_4 as *const _ as *const c_void;
        let (bd_i4_4, mut td_i4_4) = tensor_typed(DML_TENSOR_DATA_TYPE_INT4, &s4); td_i4_4.Desc = &bd_i4_4 as *const _ as *const c_void;

        // Logical AND / OR / XOR / NOT / comparisons
        write_bytes_buf(a, &[1, 1, 0, 0]);
        write_bytes_buf(b, &[1, 0, 1, 0]);
        let bin_u8 = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td_u8_4, BTensor: &td_u8_4, OutputTensor: &td_u8_4 };
        for (ty, exp) in [
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_AND, [1u8, 0, 0, 0]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_OR, [1, 1, 1, 0]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_XOR, [0, 1, 1, 0]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_EQUALS, [1, 0, 0, 1]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN, [0, 1, 0, 0]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN, [0, 0, 1, 0]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_GREATER_THAN_OR_EQUAL, [1, 1, 0, 1]),
            (DML_OPERATOR_ELEMENT_WISE_LOGICAL_LESS_THAN_OR_EQUAL, [1, 0, 1, 1]),
        ] {
            dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: ty, _pad: 0, Desc: &bin_u8 as *const _ as *const c_void }, &[a, b], &[4, 4], &[o], &[4]);
            assert_eq!(read_bytes_buf(o, 4), exp, "logical op {ty}");
        }
        let not_d = DML_SIMPLE_UNARY_DESC { InputTensor: &td_u8_4, OutputTensor: &td_u8_4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_LOGICAL_NOT, _pad: 0, Desc: &not_d as *const _ as *const c_void }, &[a], &[4], &[o], &[4]);
        assert_eq!(read_bytes_buf(o, 4), vec![0, 0, 1, 1]);

        // Bitwise AND / OR / XOR / NOT / COUNT / SHL / SHR
        write_u32_buf(a, &[0xF0, 0x0F, 0xAA, 0x05]);
        write_u32_buf(b, &[0x0F, 0x03, 0x55, 0x01]);
        let bin_u32 = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td_u32_4, BTensor: &td_u32_4, OutputTensor: &td_u32_4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_AND, _pad: 0, Desc: &bin_u32 as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![0x00, 0x03, 0x00, 0x01]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_OR, _pad: 0, Desc: &bin_u32 as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![0xFF, 0x0F, 0xFF, 0x05]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_XOR, _pad: 0, Desc: &bin_u32 as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![0xFF, 0x0C, 0xFF, 0x04]);
        let u_u32 = DML_SIMPLE_UNARY_DESC { InputTensor: &td_u32_4, OutputTensor: &td_u32_4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_NOT, _pad: 0, Desc: &u_u32 as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![!0xF0u32, !0x0Fu32, !0xAAu32, !0x05u32]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_COUNT, _pad: 0, Desc: &u_u32 as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![4, 4, 4, 2]);
        write_u32_buf(b, &[1, 2, 0, 3]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_LEFT, _pad: 0, Desc: &bin_u32 as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![0x1E0, 0x3C, 0xAA, 0x28]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_BIT_SHIFT_RIGHT, _pad: 0, Desc: &bin_u32 as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_u32_buf(o, 4), vec![0x78, 0x03, 0xAA, 0x00]);

        // Sign (16-byte struct!), IsNan, IsInfinity, Round modes, Erf, Hyperbolic, Modulus, AtanYx, DiffSquare, If, Clip1
        write_f32_buf(a, &[-2.5, 0.0, 2.5, f32::NAN]);
        let su_f = DML_SIMPLE_UNARY_DESC { InputTensor: &td_f4, OutputTensor: &td_f4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_SIGN, _pad: 0, Desc: &su_f as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        let sg = read_f32_buf(o, 4);
        assert_eq!((sg[0], sg[1], sg[2]), (-1.0, 0.0, 1.0));
        assert!(sg[3].is_nan());

        let isnan_d = DML_SIMPLE_UNARY_DESC { InputTensor: &td_f4, OutputTensor: &td_u8_4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_IS_NAN, _pad: 0, Desc: &isnan_d as *const _ as *const c_void }, &[a], &[16], &[o], &[4]);
        assert_eq!(read_bytes_buf(o, 4), vec![0, 0, 0, 1]);

        write_f32_buf(a, &[f32::INFINITY, f32::NEG_INFINITY, 1.0, f32::NAN]);
        let isinf_d = DML_ELEMENT_WISE_IS_INFINITY_OPERATOR_DESC { InputTensor: &td_f4, OutputTensor: &td_u8_4, InfinityMode: DML_IS_INFINITY_MODE_POSITIVE, _pad: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_IS_INFINITY, _pad: 0, Desc: &isinf_d as *const _ as *const c_void }, &[a], &[16], &[o], &[4]);
        assert_eq!(read_bytes_buf(o, 4), vec![1, 0, 0, 0]);

        write_f32_buf(a, &[2.5, -2.5, 1.5, -1.5]);
        let rnd_even = DML_ELEMENT_WISE_ROUND_OPERATOR_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, RoundingMode: DML_ROUNDING_MODE_HALVES_TO_NEAREST_EVEN, _pad: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ROUND, _pad: 0, Desc: &rnd_even as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![2.0, -2.0, 2.0, -2.0]);
        let rnd_inf = DML_ELEMENT_WISE_ROUND_OPERATOR_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, RoundingMode: DML_ROUNDING_MODE_TOWARD_INFINITY, _pad: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ROUND, _pad: 0, Desc: &rnd_inf as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![3.0, -3.0, 2.0, -2.0]);

        write_f32_buf(a, &[-7.0, 7.0, -7.0, 7.0]);
        write_f32_buf(b, &[4.0, 4.0, -4.0, -4.0]);
        let bin_f = DML_ELEMENT_WISE_BINARY_DESC { ATensor: &td_f4, BTensor: &td_f4, OutputTensor: &td_f4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_MODULUS_TRUNCATE, _pad: 0, Desc: &bin_f as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![-3.0, 3.0, -3.0, 3.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_MODULUS_FLOOR, _pad: 0, Desc: &bin_f as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![1.0, 3.0, -3.0, -1.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_DIFFERENCE_SQUARE, _pad: 0, Desc: &bin_f as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![121.0, 9.0, 9.0, 121.0]);
        write_f32_buf(a, &[0.0, 1.0, 0.0, -1.0]);
        write_f32_buf(b, &[1.0, 0.0, -1.0, 0.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ATAN_YX, _pad: 0, Desc: &bin_f as *const _ as *const c_void }, &[a, b], &[16, 16], &[o], &[16]);
        let at = read_f32_buf(o, 4);
        assert!((at[1] - std::f32::consts::FRAC_PI_2).abs() < 1e-5 && (at[2] - std::f32::consts::PI).abs() < 1e-5);

        // ElementWise If & Clip1 & Hyperbolic & Erf
        write_bytes_buf(c, &[1, 0, 1, 0]);
        let if_d = DML_ELEMENT_WISE_IF_OPERATOR_DESC { ConditionTensor: &td_u8_4, ATensor: &td_f4, BTensor: &td_f4, OutputTensor: &td_f4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_IF, _pad: 0, Desc: &if_d as *const _ as *const c_void }, &[c, a, b], &[4, 16, 16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![0.0, 0.0, 0.0, 0.0]);

        write_f32_buf(a, &[-5.0, 0.0, 1.0, 10.0]);
        let clip1_d = DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC {
            InputTensor: &td_f4, OutputTensor: &td_f4, ScaleBias: std::ptr::null(),
            MinMaxDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad: 0,
            Min: DML_SCALAR_UNION::from_f32(-1.0), Max: DML_SCALAR_UNION::from_f32(2.0),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP1, _pad: 0, Desc: &clip1_d as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![-1.0, 0.0, 1.0, 2.0]);

        let eu_f = DML_ELEMENT_WISE_UNARY_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, ScaleBias: std::ptr::null() };
        write_f32_buf(a, &[0.0, 1.0, -1.0, 0.5]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_SINH, _pad: 0, Desc: &eu_f as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert!((read_f32_buf(o, 4)[1] - 1.0f32.sinh()).abs() < 1e-5);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_ERF, _pad: 0, Desc: &eu_f as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert!((read_f32_buf(o, 4)[1] - 0.8427008).abs() < 1e-4);

        // QuantizeLinear -> DequantizeLinear, DynamicQuantizeLinear, and FL 6.3 INT4 Quantize/Dequantize
        write_f32_buf(a, &[-2.0, 0.0, 2.0, 6.0]);
        write_f32_buf(b, &[0.5]);
        write_bytes_buf(c, &[10]);
        let ql_d = DML_ELEMENT_WISE_QUANTIZE_LINEAR_OPERATOR_DESC { InputTensor: &td_f4, ScaleTensor: &td_f1, ZeroPointTensor: &td_u8_1, OutputTensor: &td_u8_4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_QUANTIZE_LINEAR, _pad: 0, Desc: &ql_d as *const _ as *const c_void }, &[a, b, c], &[16, 4, 1], &[o], &[4]);
        assert_eq!(read_bytes_buf(o, 4), vec![6, 10, 14, 22]);

        let dql_d = DML_ELEMENT_WISE_DEQUANTIZE_LINEAR_OPERATOR_DESC { InputTensor: &td_u8_4, ScaleTensor: &td_f1, ZeroPointTensor: &td_u8_1, OutputTensor: &td_f4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_DEQUANTIZE_LINEAR, _pad: 0, Desc: &dql_d as *const _ as *const c_void }, &[o, b, c], &[4, 4, 1], &[o2], &[16]);
        assert_eq!(read_f32_buf(o2, 4), vec![-2.0, 0.0, 2.0, 6.0]);

        let dyn_d = DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC { InputTensor: &td_f4, OutputTensor: &td_u8_4, OutputScaleTensor: &td_f1, OutputZeroPointTensor: &td_u8_1 };
        write_f32_buf(a, &[0.0, 2.0, 4.0, 255.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR, _pad: 0, Desc: &dyn_d as *const _ as *const c_void }, &[a], &[16], &[o, o2, o3], &[4, 4, 1]);
        assert_eq!(read_bytes_buf(o, 4), vec![0, 2, 4, 255]);
        assert!((read_f32_buf(o2, 1)[0] - 1.0).abs() < 1e-5);
        assert_eq!(read_bytes_buf(o3, 1), vec![0]);

        // FL 6.3 INT4 Quantize + Dequantize (packed 2 elements per byte!)
        write_f32_buf(a, &[-4.0, -1.0, 2.0, 7.0]);
        write_f32_buf(b, &[1.0]);
        let q_tds = [td_f1];
        let q_i4 = DML_QUANTIZE_OPERATOR_DESC {
            InputTensor: &td_f4, QuantizationType: DML_QUANTIZATION_TYPE_SCALE,
            QuantizationTensorCount: 1, QuantizationTensors: q_tds.as_ptr(), OutputTensor: &td_i4_4,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_QUANTIZE, _pad: 0, Desc: &q_i4 as *const _ as *const c_void }, &[a, b], &[16, 4], &[o], &[2]);
        let dq_i4 = DML_DEQUANTIZE_OPERATOR_DESC {
            InputTensor: &td_i4_4, QuantizationType: DML_QUANTIZATION_TYPE_SCALE,
            QuantizationTensorCount: 1, QuantizationTensors: q_tds.as_ptr(), OutputTensor: &td_f4,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DEQUANTIZE, _pad: 0, Desc: &dq_i4 as *const _ as *const c_void }, &[o, b], &[2, 4], &[o2], &[16]);
        assert_eq!(read_f32_buf(o2, 4), vec![-4.0, -1.0, 2.0, 7.0]);

        // Activations: Hardmax, Softmax1 (axis 0), Shrink, Swish, HardSwish, ParametricSoftplus
        write_f32_buf(a, &[1.0, 5.0, 5.0, 2.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_HARDMAX, _pad: 0, Desc: &su_f as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![0.0, 1.0, 0.0, 0.0]);

        let sh_d = DML_ACTIVATION_ALPHA_BETA_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, Alpha: 1.0, Beta: 2.0 };
        write_f32_buf(a, &[-3.0, -1.0, 1.5, 4.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_SHRINK, _pad: 0, Desc: &sh_d as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![-2.0, 0.0, 0.0, 3.0]);

        let sw_d = DML_ACTIVATION_ALPHA_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, Alpha: 1.0, _pad: 0 };
        write_f32_buf(a, &[0.0, 2.0, -2.0, 1.0]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_SWISH, _pad: 0, Desc: &sw_d as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        let sw_v = read_f32_buf(o, 4);
        assert!(sw_v[0].abs() < 1e-5 && (sw_v[1] - 2.0 / (1.0 + (-2.0f32).exp())).abs() < 1e-5);

        let hsw_d = DML_ACTIVATION_ALPHA_BETA_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, Alpha: 0.5, Beta: 0.5 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_HARD_SWISH, _pad: 0, Desc: &hsw_d as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![0.0, 2.0, 0.0, 1.0]);

        // Softmax1 on 2x2 along axis 0
        let s22 = [2u32, 2];
        let (bd22, mut td22) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s22); td22.Desc = &bd22 as *const _ as *const c_void;
        write_f32_buf(a, &[0.0, 0.0, 0.0, 0.0]);
        let ax0 = [0u32];
        let sm1_d = DML_ACTIVATION_SOFTMAX1_OPERATOR_DESC { InputTensor: &td22, OutputTensor: &td22, AxisCount: 1, _pad: 0, Axes: ax0.as_ptr() };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_SOFTMAX1, _pad: 0, Desc: &sm1_d as *const _ as *const c_void }, &[a], &[16], &[o], &[16]);
        assert_eq!(read_f32_buf(o, 4), vec![0.5, 0.5, 0.5, 0.5]);

        for p in [a, b, c, o, o2, o3, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn tensor_layout_gather_scatter_resample_philox_and_norms() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let b2 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 256, heap_type::READBACK);
        let o1 = make_d3d12_buffer(d3d_dev, 256, heap_type::READBACK);

        // 1) Slice1 with negative stride (reverses [10, 20, 30, 40] -> [40, 30, 20, 10])
        let s4 = [4u32];
        let (bd4, mut td4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s4); td4.Desc = &bd4 as *const _ as *const c_void;
        write_f32_buf(b0, &[10.0, 20.0, 30.0, 40.0]);
        let off0 = [0u32]; let sz4 = [4u32]; let neg1 = [-1i32];
        let sl1 = DML_SLICE1_OPERATOR_DESC {
            InputTensor: &td4, OutputTensor: &td4, DimensionCount: 1, _pad0: 0,
            InputWindowOffsets: off0.as_ptr(), InputWindowSizes: sz4.as_ptr(), InputWindowStrides: neg1.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_SLICE1, _pad: 0, Desc: &sl1 as *const _ as *const c_void }, &[b0], &[16], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![40.0, 30.0, 20.0, 10.0]);

        // 2) Padding (REFLECTION & CONSTANT via Padding1)
        let s3 = [3u32]; let s5 = [5u32];
        let (bd3, mut td3) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s3); td3.Desc = &bd3 as *const _ as *const c_void;
        let (bd5, mut td5) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s5); td5.Desc = &bd5 as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 2.0, 3.0]);
        let p1 = [1u32];
        let pad_ref = DML_PADDING_OPERATOR_DESC {
            InputTensor: &td3, OutputTensor: &td5, PaddingMode: DML_PADDING_MODE_REFLECTION, PaddingValue: 0.0,
            DimensionCount: 1, _pad0: 0, StartPadding: p1.as_ptr(), EndPadding: p1.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_PADDING, _pad: 0, Desc: &pad_ref as *const _ as *const c_void }, &[b0], &[12], &[o0], &[20]);
        assert_eq!(read_f32_buf(o0, 5), vec![2.0, 1.0, 2.0, 3.0, 2.0]);

        let pad1 = DML_PADDING1_OPERATOR_DESC {
            InputTensor: &td3, OutputTensor: &td5, PaddingMode: DML_PADDING_MODE_CONSTANT,
            PaddingValueDataType: DML_TENSOR_DATA_TYPE_FLOAT32, PaddingValue: DML_SCALAR_UNION::from_f32(9.0),
            DimensionCount: 1, _pad0: 0, StartPadding: p1.as_ptr(), EndPadding: p1.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_PADDING1, _pad: 0, Desc: &pad1 as *const _ as *const c_void }, &[b0], &[12], &[o0], &[20]);
        assert_eq!(read_f32_buf(o0, 5), vec![9.0, 1.0, 2.0, 3.0, 9.0]);

        // 3) Gather + ScatterElements + TopK1 + ArgMax + OneHot
        let s2 = [2u32];
        let (bd_i2, mut td_i2) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s2); td_i2.Desc = &bd_i2 as *const _ as *const c_void;
        let (bd_f2, mut td_f2) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s2); td_f2.Desc = &bd_f2 as *const _ as *const c_void;
        write_f32_buf(b0, &[10.0, 20.0, 30.0, 40.0]);
        write_i32_buf(b1, &[3, -3]); // 3 -> 40.0, -3 -> idx 1 -> 20.0
        let gath_d = DML_GATHER_OPERATOR_DESC { InputTensor: &td4, IndicesTensor: &td_i2, OutputTensor: &td_f2, Axis: 0, IndexDimensions: 1 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER, _pad: 0, Desc: &gath_d as *const _ as *const c_void }, &[b0, b1], &[16, 8], &[o0], &[8]);
        assert_eq!(read_f32_buf(o0, 2), vec![40.0, 20.0]);

        write_f32_buf(b2, &[99.0, 88.0]);
        let scat_d = DML_SCATTER_OPERATOR_DESC { InputTensor: &td4, IndicesTensor: &td_i2, UpdatesTensor: &td_f2, OutputTensor: &td4, Axis: 0, _pad0: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_SCATTER_ELEMENTS, _pad: 0, Desc: &scat_d as *const _ as *const c_void }, &[b0, b1, b2], &[16, 8, 8], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![10.0, 88.0, 30.0, 99.0]);

        // TopK1 (smallest 2 of [10, 88, 30, 99] -> [10, 30] at indices [0, 2])
        let (bd_u2, mut td_u2) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s2); td_u2.Desc = &bd_u2 as *const _ as *const c_void;
        let topk1_d = DML_TOP_K1_OPERATOR_DESC { InputTensor: &td4, OutputValueTensor: &td_f2, OutputIndexTensor: &td_u2, Axis: 0, K: 2, AxisDirection: DML_AXIS_DIRECTION_INCREASING, _pad0: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_TOP_K1, _pad: 0, Desc: &topk1_d as *const _ as *const c_void }, &[o0], &[16], &[o1, b1], &[8, 8]);
        assert_eq!(read_f32_buf(o1, 2), vec![10.0, 30.0]);
        assert_eq!(read_u32_buf(b1, 2), vec![0, 2]);

        // 4) SpaceToDepth1 -> DepthToSpace1 round-trip (CRD order)
        let s_img = [1u32, 1, 2, 2];
        let s_dpt = [1u32, 4, 1, 1];
        let (bd_img, mut td_img) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_img); td_img.Desc = &bd_img as *const _ as *const c_void;
        let (bd_dpt, mut td_dpt) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_dpt); td_dpt.Desc = &bd_dpt as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0]);
        let s2d = DML_SPACE_TO_DEPTH1_OPERATOR_DESC { InputTensor: &td_img, OutputTensor: &td_dpt, BlockSize: 2, Order: DML_DEPTH_SPACE_ORDER_COLUMN_ROW_DEPTH };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_SPACE_TO_DEPTH1, _pad: 0, Desc: &s2d as *const _ as *const c_void }, &[b0], &[16], &[o0], &[16]);
        let d2s = DML_DEPTH_TO_SPACE1_OPERATOR_DESC { InputTensor: &td_dpt, OutputTensor: &td_img, BlockSize: 2, Order: DML_DEPTH_SPACE_ORDER_COLUMN_ROW_DEPTH };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DEPTH_TO_SPACE1, _pad: 0, Desc: &d2s as *const _ as *const c_void }, &[o0], &[16], &[o1], &[16]);
        assert_eq!(read_f32_buf(o1, 4), vec![1.0, 2.0, 3.0, 4.0]);

        // 5) FillValueSequence + CumulativeSummation + ReverseSubsequences + DiagonalMatrix1
        let fseq_d = DML_FILL_VALUE_SEQUENCE_OPERATOR_DESC {
            OutputTensor: &td4, ValueDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad0: 0,
            ValueStart: DML_SCALAR_UNION::from_f32(1.0), ValueDelta: DML_SCALAR_UNION::from_f32(2.0),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_FILL_VALUE_SEQUENCE, _pad: 0, Desc: &fseq_d as *const _ as *const c_void }, &[], &[], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![1.0, 3.0, 5.0, 7.0]);

        let csum_d = DML_CUMULATIVE_SUMMATION_OPERATOR_DESC { InputTensor: &td4, OutputTensor: &td4, Axis: 0, AxisDirection: DML_AXIS_DIRECTION_INCREASING, HasExclusiveSum: FALSE, _pad0: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_CUMULATIVE_SUMMATION, _pad: 0, Desc: &csum_d as *const _ as *const c_void }, &[o0], &[16], &[o1], &[16]);
        assert_eq!(read_f32_buf(o1, 4), vec![1.0, 4.0, 9.0, 16.0]);

        // 6) Philox-4x32-10 RandomGenerator: deterministic, non-trivial, advances counter
        let s6 = [6u32];
        let (bd_st, mut td_st) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s6); td_st.Desc = &bd_st as *const _ as *const c_void;
        let (bd_u4, mut td_u4) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s4); td_u4.Desc = &bd_u4 as *const _ as *const c_void;
        write_u32_buf(b0, &[0, 0, 0, 0, 0x1234_5678, 0x9ABC_DEF0]);
        let rng_d = DML_RANDOM_GENERATOR_OPERATOR_DESC { InputStateTensor: &td_st, OutputTensor: &td_u4, OutputStateTensor: &td_st, Type: DML_RANDOM_GENERATOR_TYPE_PHILOX_4X32_10, _pad0: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_RANDOM_GENERATOR, _pad: 0, Desc: &rng_d as *const _ as *const c_void }, &[b0], &[24], &[o0, o1], &[16, 24]);
        let r_vals = read_u32_buf(o0, 4);
        let next_st = read_u32_buf(o1, 6);
        assert!(r_vals.iter().any(|&v| v != 0), "Philox output must be non-zero");
        assert_eq!(next_st, vec![1, 0, 0, 0, 0x1234_5678, 0x9ABC_DEF0]);

        // 7) NonZeroCoordinates on [0, 5, 0, 7] -> count=2, coords=[1, 3]
        write_f32_buf(b0, &[0.0, 5.0, 0.0, 7.0]);
        let s1 = [1u32]; let s41 = [4u32, 1];
        let (bd_cnt, mut td_cnt) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s1); td_cnt.Desc = &bd_cnt as *const _ as *const c_void;
        let (bd_crd, mut td_crd) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s41); td_crd.Desc = &bd_crd as *const _ as *const c_void;
        let nz_d = DML_NONZERO_COORDINATES_OPERATOR_DESC { InputTensor: &td4, OutputCountTensor: &td_cnt, OutputCoordinatesTensor: &td_crd };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_NONZERO_COORDINATES, _pad: 0, Desc: &nz_d as *const _ as *const c_void }, &[b0], &[16], &[o0, o1], &[4, 16]);
        assert_eq!(read_u32_buf(o0, 1), vec![2]);
        assert_eq!(&read_u32_buf(o1, 2), &[1, 3]);

        // 8) Resample3 linear upsampling [1, 2] -> [1, 4]
        let s12 = [1u32, 2]; let s14 = [1u32, 4];
        let (bd12, mut td12) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s12); td12.Desc = &bd12 as *const _ as *const c_void;
        let (bd14, mut td14) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s14); td14.Desc = &bd14 as *const _ as *const c_void;
        write_f32_buf(b0, &[0.0, 4.0]);
        let sc = [1.0f32, 2.0]; let ioff = [0.5f32, 0.5]; let ooff = [-0.5f32, -0.5];
        let rs3 = DML_RESAMPLE3_OPERATOR_DESC {
            InputTensor: &td12, OutputTensor: &td14, InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
            RoundingDirection: DML_AXIS_DIRECTION_DECREASING, DimensionCount: 2, _pad0: 0,
            Scales: sc.as_ptr(), InputPixelOffsets: ioff.as_ptr(), OutputPixelOffsets: ooff.as_ptr(),
            Antialiased: TRUE, _pad1: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE3, _pad: 0, Desc: &rs3 as *const _ as *const c_void }, &[b0], &[8], &[o0], &[16]);
        let rv = read_f32_buf(o0, 4);
        assert!((rv[0] - 0.0).abs() < 1e-5 && (rv[1] - 1.0).abs() < 1e-5 && (rv[2] - 3.0).abs() < 1e-5 && (rv[3] - 4.0).abs() < 1e-5, "rv={rv:?}");

        // 9) MVN2 RMSNorm (UseMean=FALSE, UseVariance=TRUE) on [3.0, 4.0] -> RMS = sqrt(12.5)
        write_f32_buf(b0, &[3.0, 4.0]);
        let ax1 = [1u32];
        let mvn2 = DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC {
            InputTensor: &td12, ScaleTensor: std::ptr::null(), BiasTensor: std::ptr::null(), OutputTensor: &td12,
            AxisCount: 1, _pad0: 0, Axes: ax1.as_ptr(), UseMean: FALSE, UseVariance: TRUE, Epsilon: 0.0, _pad1: 0,
            FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2, _pad: 0, Desc: &mvn2 as *const _ as *const c_void }, &[b0, std::ptr::null_mut(), std::ptr::null_mut()], &[8, 0, 0], &[o0], &[8]);
        let rms = 12.5f32.sqrt();
        let mv2 = read_f32_buf(o0, 2);
        assert!((mv2[0] - 3.0 / rms).abs() < 1e-5 && (mv2[1] - 4.0 / rms).abs() < 1e-5);

        // 10) LpNormalization (L2 along axis 1 on [3.0, 4.0] -> [0.6, 0.8])
        let lpn = DML_LP_NORMALIZATION_OPERATOR_DESC { InputTensor: &td12, OutputTensor: &td12, Axis: 1, Epsilon: 1e-6, P: 2, _pad0: 0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_LP_NORMALIZATION, _pad: 0, Desc: &lpn as *const _ as *const c_void }, &[b0], &[8], &[o0], &[8]);
        let lp_v = read_f32_buf(o0, 2);
        assert!((lp_v[0] - 0.6).abs() < 1e-5 && (lp_v[1] - 0.8).abs() < 1e-5);

        for p in [b0, b1, b2, o0, o1, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn nn_quantized_roi_rnn_lstm_gru_mha_and_fold_unfold() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let b2 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let b3 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 256, heap_type::READBACK);
        let o1 = make_d3d12_buffer(d3d_dev, 256, heap_type::READBACK);

        // 1) MatrixMultiplyInteger: [[1, 2], [3, 4]] * [[2, 0], [1, 2]] = [[4, 4], [10, 8]]
        let s22 = [2u32, 2];
        let (bd_u8, mut td_u8) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s22); td_u8.Desc = &bd_u8 as *const _ as *const c_void;
        let (bd_i32, mut td_i32) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s22); td_i32.Desc = &bd_i32 as *const _ as *const c_void;
        write_bytes_buf(b0, &[1, 2, 3, 4]);
        write_bytes_buf(b1, &[2, 0, 1, 2]);
        let mmi = DML_MATRIX_MULTIPLY_INTEGER_OPERATOR_DESC {
            ATensor: &td_u8, AZeroPointTensor: std::ptr::null(), BTensor: &td_u8, BZeroPointTensor: std::ptr::null(), OutputTensor: &td_i32,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MATRIX_MULTIPLY_INTEGER, _pad: 0, Desc: &mmi as *const _ as *const c_void }, &[b0, std::ptr::null_mut(), b1, std::ptr::null_mut()], &[4, 0, 4, 0], &[o0], &[16]);
        assert_eq!(read_i32_buf(o0, 4), vec![4, 4, 10, 8]);

        // 2) LSTM (seq=2, batch=1, in=1, hidden=1) verifying IOFC gate math
        let s_in = [1u32, 2, 1, 1];
        let s_w = [1u32, 1, 4, 1];
        let s_out_seq = [2u32, 1, 1, 1];
        let s_out_sng = [1u32, 1, 1, 1];
        let (bd_in, mut td_in) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_in); td_in.Desc = &bd_in as *const _ as *const c_void;
        let (bd_w, mut td_w) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_w); td_w.Desc = &bd_w as *const _ as *const c_void;
        let (bd_os, mut td_os) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_out_seq); td_os.Desc = &bd_os as *const _ as *const c_void;
        let (bd_on, mut td_on) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_out_sng); td_on.Desc = &bd_on as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 0.0]); // X: t=0 -> 1.0, t=1 -> 0.0
        write_f32_buf(b1, &[0.0, 0.0, 0.0, 1.0]); // W_[iofc]: only cell gate W_c = 1.0
        write_f32_buf(b2, &[0.0, 0.0, 0.0, 0.0]); // R = 0
        let lstm = DML_LSTM_OPERATOR_DESC {
            InputTensor: &td_in, WeightTensor: &td_w, RecurrenceTensor: &td_w,
            BiasTensor: std::ptr::null(), HiddenInitTensor: std::ptr::null(), CellMemInitTensor: std::ptr::null(),
            SequenceLengthsTensor: std::ptr::null(), PeepholeTensor: std::ptr::null(),
            OutputSequenceTensor: &td_os, OutputSingleTensor: &td_on, OutputCellSingleTensor: std::ptr::null(),
            ActivationDescCount: 0, _pad0: 0, ActivationDescs: std::ptr::null(),
            Direction: DML_RECURRENT_NETWORK_DIRECTION_FORWARD, ClipThreshold: 0.0, UseClipThreshold: FALSE, CoupleInputForget: FALSE,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_LSTM, _pad: 0, Desc: &lstm as *const _ as *const c_void },
            &[b0, b1, b2, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()],
            &[8, 16, 16, 0, 0, 0, 0, 0],
            &[o0, o1, std::ptr::null_mut()],
            &[8, 4, 0],
        );
        // t=0: i=0.5, o=0.5, f=0.5, c_cand=tanh(1) -> c0=0.5*tanh(1), h0=0.5*tanh(c0)
        // t=1: i=0.5, o=0.5, f=0.5, c_cand=0 -> c1=0.5*c0, h1=0.5*tanh(c1)
        let c0 = 0.5 * 1.0f32.tanh();
        let h0 = 0.5 * c0.tanh();
        let h1 = 0.5 * (0.5 * c0).tanh();
        let seq_out = read_f32_buf(o0, 2);
        let sng_out = read_f32_buf(o1, 1);
        assert!((seq_out[0] - h0).abs() < 1e-5 && (seq_out[1] - h1).abs() < 1e-5, "seq={seq_out:?}");
        assert!((sng_out[0] - h1).abs() < 1e-5);

        // 3) MultiheadAttention1 (Grouped-Query Attention: Q heads=2, KV heads=1, B=1, S=2, D=2)
        let sq_sz = [1u32, 2, 4]; // B=1, S=2, Hq*D=4
        let skv_sz = [1u32, 2, 2]; // B=1, S=2, Hkv*D=2
        let (bd_q, mut td_q) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &sq_sz); td_q.Desc = &bd_q as *const _ as *const c_void;
        let (bd_kv, mut td_kv) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &skv_sz); td_kv.Desc = &bd_kv as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0]);
        write_f32_buf(b1, &[1.0, 0.0, 0.0, 1.0]);
        write_f32_buf(b2, &[10.0, 20.0, 30.0, 40.0]);
        let mha1 = DML_MULTIHEAD_ATTENTION1_OPERATOR_DESC {
            QueryTensor: &td_q, KeyTensor: &td_kv, ValueTensor: &td_kv,
            StackedQueryKeyTensor: std::ptr::null(), StackedKeyValueTensor: std::ptr::null(), StackedQueryKeyValueTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(), MaskTensor: std::ptr::null(), RelativePositionBiasTensor: std::ptr::null(),
            PastKeyTensor: std::ptr::null(), PastValueTensor: std::ptr::null(), PastSequenceLengthsTensor: std::ptr::null(),
            OutputTensor: &td_q, OutputPresentKeyTensor: std::ptr::null(), OutputPresentValueTensor: std::ptr::null(),
            Scale: 100.0, MaskFilterValue: -1e9, QueryHeadCount: 2, KeyValueHeadCount: 1,
            MaskType: DML_MULTIHEAD_ATTENTION_MASK_TYPE_NONE, _pad0: 0,
        };
        let mut mha_ins = [std::ptr::null_mut(); 12];
        mha_ins[0] = b0; mha_ins[1] = b1; mha_ins[2] = b2;
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_MULTIHEAD_ATTENTION1, _pad: 0, Desc: &mha1 as *const _ as *const c_void },
            &mha_ins,
            &[32, 16, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            &[o0, std::ptr::null_mut(), std::ptr::null_mut()],
            &[32, 0, 0],
        );
        // High scale=100 selects sharp argmax: Q0h0=[1,0]->V0=[10,20], Q0h1=[0,1]->V1=[30,40]
        let mha_y = read_f32_buf(o0, 8);
        assert!((mha_y[0] - 10.0).abs() < 1e-3 && (mha_y[1] - 20.0).abs() < 1e-3 && (mha_y[2] - 30.0).abs() < 1e-3 && (mha_y[3] - 40.0).abs() < 1e-3, "mha={mha_y:?}");

        // 4) Unfold -> Fold overlap accumulation check on 1x1x3x3 with 2x2 window
        let s_img = [1u32, 1, 3, 3];
        let s_col = [1u32, 4, 4];
        let (bd_im, mut td_im) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_img); td_im.Desc = &bd_im as *const _ as *const c_void;
        let (bd_cl, mut td_cl) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_col); td_cl.Desc = &bd_cl as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0; 9]);
        let w2 = [2u32, 2]; let st1 = [1u32, 1]; let p0 = [0u32, 0];
        let unf = DML_UNFOLD_OPERATOR_DESC {
            InputTensor: &td_im, OutputTensor: &td_cl, DimensionCount: 2, _pad0: 0,
            WindowSizes: w2.as_ptr(), Strides: st1.as_ptr(), Dilations: st1.as_ptr(), StartPadding: p0.as_ptr(), EndPadding: p0.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_UNFOLD, _pad: 0, Desc: &unf as *const _ as *const c_void }, &[b0], &[36], &[o0], &[64]);
        let fld = DML_FOLD_OPERATOR_DESC {
            InputTensor: &td_cl, OutputTensor: &td_im, DimensionCount: 2, _pad0: 0,
            WindowSizes: w2.as_ptr(), Strides: st1.as_ptr(), Dilations: st1.as_ptr(), StartPadding: p0.as_ptr(), EndPadding: p0.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_FOLD, _pad: 0, Desc: &fld as *const _ as *const c_void }, &[o0], &[64], &[o1], &[36]);
        // Overlap counts of 2x2 sliding window over 3x3: [[1,2,1],[2,4,2],[1,2,1]]
        assert_eq!(read_f32_buf(o1, 9), vec![1.0, 2.0, 1.0, 2.0, 4.0, 2.0, 1.0, 2.0, 1.0]);

        // 5) RoIAlign1 over 1x1x2x2 = [[1, 2], [3, 4]] with full-image ROI [0, 0, 2, 2] -> 1x1x1x1 average = 2.5
        let s1122 = [1u32, 1, 2, 2]; let s14 = [1u32, 4]; let s1 = [1u32]; let s1111 = [1u32, 1, 1, 1];
        let (bd_ra_i, mut td_ra_i) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1122); td_ra_i.Desc = &bd_ra_i as *const _ as *const c_void;
        let (bd_roi, mut td_roi) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s14); td_roi.Desc = &bd_roi as *const _ as *const c_void;
        let (bd_bi, mut td_bi) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s1); td_bi.Desc = &bd_bi as *const _ as *const c_void;
        let (bd_ra_o, mut td_ra_o) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1111); td_ra_o.Desc = &bd_ra_o as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0]);
        write_f32_buf(b1, &[0.0, 0.0, 2.0, 2.0]);
        write_u32_buf(b2, &[0]);
        let ra1 = DML_ROI_ALIGN1_OPERATOR_DESC {
            InputTensor: &td_ra_i, ROITensor: &td_roi, BatchIndicesTensor: &td_bi, OutputTensor: &td_ra_o,
            ReductionFunction: DML_REDUCE_FUNCTION_AVERAGE, InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
            SpatialScaleX: 1.0, SpatialScaleY: 1.0, InputPixelOffset: -0.5, OutputPixelOffset: 0.5,
            OutOfBoundsInputValue: 0.0, MinimumSamplesPerOutput: 2, MaximumSamplesPerOutput: 2, AlignRegionsToCorners: FALSE,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ROI_ALIGN1, _pad: 0, Desc: &ra1 as *const _ as *const c_void }, &[b0, b1, b2], &[16, 16, 4], &[o0], &[4]);
        assert!((read_f32_buf(o0, 1)[0] - 2.5).abs() < 1e-4);

        for p in [b0, b1, b2, b3, o0, o1, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn gradient_ops_adam_optimizer_and_invalid_enum_rejection() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let b2 = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let b3 = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let b4 = make_d3d12_buffer(d3d_dev, 64, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);
        let o1 = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);
        let o2 = make_d3d12_buffer(d3d_dev, 64, heap_type::READBACK);

        let s4 = [4u32]; let s1 = [1u32];
        let (bd4, mut td4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s4); td4.Desc = &bd4 as *const _ as *const c_void;
        let (bd1, mut td1) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1); td1.Desc = &bd1 as *const _ as *const c_void;
        let (bd_u1, mut td_u1) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s1); td_u1.Desc = &bd_u1 as *const _ as *const c_void;

        // 1) ReluGrad & ClipGrad
        write_f32_buf(b0, &[-2.0, 0.0, 1.0, 5.0]);
        write_f32_buf(b1, &[10.0, 20.0, 30.0, 40.0]);
        let rg_d = DML_ACTIVATION_RELU_GRAD_OPERATOR_DESC { InputTensor: &td4, InputGradientTensor: &td4, OutputGradientTensor: &td4 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ACTIVATION_RELU_GRAD, _pad: 0, Desc: &rg_d as *const _ as *const c_void }, &[b0, b1], &[16, 16], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![0.0, 0.0, 30.0, 40.0]);

        let cg_d = DML_ELEMENT_WISE_CLIP_GRAD_OPERATOR_DESC { InputTensor: &td4, InputGradientTensor: &td4, OutputGradientTensor: &td4, Min: 0.0, Max: 5.0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP_GRAD, _pad: 0, Desc: &cg_d as *const _ as *const c_void }, &[b0, b1], &[16, 16], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![0.0, 0.0, 30.0, 0.0]);

        // 2) BatchNormalizationTraining + BatchNormalizationTrainingGrad checked against finite differences
        let s1122 = [1u32, 1, 2, 2]; let s1111 = [1u32, 1, 1, 1];
        let (bd_x, mut td_x) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1122); td_x.Desc = &bd_x as *const _ as *const c_void;
        let (bd_s, mut td_s) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1111); td_s.Desc = &bd_s as *const _ as *const c_void;
        let x_vals = [1.0f32, 2.0, 4.0, 5.0];
        let dy_vals = [0.5f32, -1.0, 2.0, 0.25];
        write_f32_buf(b0, &x_vals);
        write_f32_buf(b1, &[2.0]); // scale
        write_f32_buf(b2, &[0.5]); // bias
        let bnt = DML_BATCH_NORMALIZATION_TRAINING_OPERATOR_DESC {
            InputTensor: &td_x, ScaleTensor: &td_s, BiasTensor: &td_s, FusedAddTensor: std::ptr::null(),
            OutputTensor: &td_x, OutputMeanTensor: &td_s, OutputVarianceTensor: &td_s,
            Epsilon: 1e-4, _pad0: 0, FusedActivation: std::ptr::null(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_BATCH_NORMALIZATION_TRAINING, _pad: 0, Desc: &bnt as *const _ as *const c_void }, &[b0, b1, b2, std::ptr::null_mut()], &[16, 4, 4, 0], &[o0, o1, o2], &[16, 4, 4]);
        let mu = read_f32_buf(o1, 1)[0];
        let var = read_f32_buf(o2, 1)[0];
        assert!((mu - 3.0).abs() < 1e-5 && (var - 2.5).abs() < 1e-5);

        write_f32_buf(b3, &dy_vals);
        let bng = DML_BATCH_NORMALIZATION_TRAINING_GRAD_OPERATOR_DESC {
            InputTensor: &td_x, InputGradientTensor: &td_x, MeanTensor: &td_s, VarianceTensor: &td_s,
            ScaleTensor: &td_s, OutputGradientTensor: &td_x, OutputScaleGradientTensor: &td_s, OutputBiasGradientTensor: &td_s,
            Epsilon: 1e-4, _pad0: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_BATCH_NORMALIZATION_TRAINING_GRAD, _pad: 0, Desc: &bng as *const _ as *const c_void }, &[b0, b3, o1, o2, b1], &[16, 16, 4, 4, 4], &[o0, b4, b2], &[16, 4, 4]);
        let dx_analytic = read_f32_buf(o0, 4);
        let dbias = read_f32_buf(b2, 1)[0];
        assert!((dbias - dy_vals.iter().sum::<f32>()).abs() < 1e-4);
        // Finite-difference check on loss L = sum(y * dy) using f64 perturbations
        let eval_loss = |xs: [f64; 4]| -> f64 {
            let m: f64 = xs.iter().sum::<f64>() / 4.0;
            let v: f64 = xs.iter().map(|&x| (x - m).powi(2)).sum::<f64>() / 4.0;
            let inv = 1.0 / (v + 1e-4).sqrt();
            xs.iter().zip(dy_vals.iter()).map(|(&x, &d)| (2.0 * (x - m) * inv + 0.5) * d as f64).sum()
        };
        let h = 1e-6f64;
        let x64 = x_vals.map(|v| v as f64);
        for i in 0..4 {
            let mut xp = x64; xp[i] += h;
            let mut xm = x64; xm[i] -= h;
            let num_g = (eval_loss(xp) - eval_loss(xm)) / (2.0 * h);
            assert!((dx_analytic[i] as f64 - num_g).abs() < 1e-5, "bn grad[{i}]: analytic={}, num={num_g}", dx_analytic[i]);
        }

        // 2b) Lrn + LrnGrad checked against finite differences on 1x3x1x1 (CrossChannel=TRUE)
        let s1311 = [1u32, 3, 1, 1];
        let (bd_lrn, mut td_lrn) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1311); td_lrn.Desc = &bd_lrn as *const _ as *const c_void;
        let lrn_x = [1.0f32, 2.0, -1.5];
        let lrn_dy = [0.5f32, -0.75, 1.25];
        write_f32_buf(b0, &lrn_x);
        write_f32_buf(b1, &lrn_dy);
        let lrn_g = DML_LOCAL_RESPONSE_NORMALIZATION_GRAD_OPERATOR_DESC {
            InputTensor: &td_lrn, InputGradientTensor: &td_lrn, OutputGradientTensor: &td_lrn,
            CrossChannel: TRUE, LocalSize: 3, Alpha: 0.6, Beta: 0.75, Bias: 1.0, _pad0: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_LOCAL_RESPONSE_NORMALIZATION_GRAD, _pad: 0, Desc: &lrn_g as *const _ as *const c_void }, &[b0, b1], &[12, 12], &[o0], &[12]);
        let lrn_dx = read_f32_buf(o0, 3);
        let eval_lrn_loss = |xs: [f64; 3]| -> f64 {
            let mut loss = 0.0;
            for c in 0usize..3 {
                let c0 = c.saturating_sub(1);
                let c1 = (c + 1).min(2);
                let sq: f64 = (c0..=c1).map(|k| xs[k] * xs[k]).sum();
                let y = xs[c] * (1.0f64 + (0.6 / 3.0) * sq).powf(-0.75);
                loss += y * lrn_dy[c] as f64;
            }
            loss
        };
        let lx64 = lrn_x.map(|v| v as f64);
        for i in 0..3 {
            let mut xp = lx64; xp[i] += h;
            let mut xm = lx64; xm[i] -= h;
            let num_g = (eval_lrn_loss(xp) - eval_lrn_loss(xm)) / (2.0 * h);
            assert!((lrn_dx[i] as f64 - num_g).abs() < 1e-5, "lrn grad[{i}]: analytic={}, num={num_g}", lrn_dx[i]);
        }

        // 2c) AvgPoolGrad, MaxPoolGrad, SliceGrad, ResampleGrad1
        let win2 = [2u32, 2]; let pad0 = [0u32, 0]; let dil1 = [1u32, 1];
        write_f32_buf(b0, &[4.0]);
        let apg = DML_AVERAGE_POOLING_GRAD_OPERATOR_DESC {
            InputTensor: &td_s, OutputTensor: &td_x, DimensionCount: 2, _pad0: 0,
            Strides: win2.as_ptr(), WindowSize: win2.as_ptr(), StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
            IncludePadding: FALSE, _pad1: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_AVERAGE_POOLING_GRAD, _pad: 0, Desc: &apg as *const _ as *const c_void }, &[b0], &[4], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![1.0, 1.0, 1.0, 1.0]);

        write_f32_buf(b1, &[1.0, 9.0, 3.0, 2.0]);
        let mpg = DML_MAX_POOLING_GRAD_OPERATOR_DESC {
            InputTensor: &td_x, InputGradientTensor: &td_s, OutputGradientTensor: &td_x, DimensionCount: 2, _pad0: 0,
            Strides: win2.as_ptr(), WindowSize: win2.as_ptr(), StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
            Dilations: dil1.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING_GRAD, _pad: 0, Desc: &mpg as *const _ as *const c_void }, &[b1, b0], &[16, 4], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![0.0, 4.0, 0.0, 0.0]);

        let s2 = [2u32];
        let (bd2, mut td2) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s2); td2.Desc = &bd2 as *const _ as *const c_void;
        write_f32_buf(b0, &[7.0, 8.0]);
        let off1 = [1u32]; let sz2 = [2u32]; let st1 = [1i32];
        let slg = DML_SLICE_GRAD_OPERATOR_DESC {
            InputTensor: &td2, OutputTensor: &td4, DimensionCount: 1, _pad0: 0,
            InputWindowOffsets: off1.as_ptr(), InputWindowSizes: sz2.as_ptr(), InputWindowStrides: st1.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_SLICE_GRAD, _pad: 0, Desc: &slg as *const _ as *const c_void }, &[b0], &[8], &[o0], &[16]);
        assert_eq!(read_f32_buf(o0, 4), vec![0.0, 7.0, 8.0, 0.0]);

        // 3) AdamOptimizer (step=1, m1=0, m2=0, g=2.0, lr=0.1, b1=0.9, b2=0.999, eps=0) -> p_new = p - 0.1
        write_f32_buf(b0, &[5.0]);
        write_f32_buf(b1, &[0.0]);
        write_f32_buf(b2, &[0.0]);
        write_f32_buf(b3, &[2.0]);
        write_u32_buf(b4, &[1]);
        let adam = DML_ADAM_OPTIMIZER_OPERATOR_DESC {
            InputParametersTensor: &td1, InputFirstMomentTensor: &td1, InputSecondMomentTensor: &td1,
            GradientTensor: &td1, TrainingStepTensor: &td_u1,
            OutputParametersTensor: &td1, OutputFirstMomentTensor: &td1, OutputSecondMomentTensor: &td1,
            LearningRate: 0.1, Beta1: 0.9, Beta2: 0.999, Epsilon: 0.0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ADAM_OPTIMIZER, _pad: 0, Desc: &adam as *const _ as *const c_void }, &[b0, b1, b2, b3, b4], &[4, 4, 4, 4, 4], &[o0, o1, o2], &[4, 4, 4]);
        assert!((read_f32_buf(o0, 1)[0] - 4.9).abs() < 1e-5);
        assert!((read_f32_buf(o1, 1)[0] - 0.2).abs() < 1e-5);
        assert!((read_f32_buf(o2, 1)[0] - 0.004).abs() < 1e-5);

        // 4) Invalid / out-of-range DML_OPERATOR_TYPE enum rejection -> E_INVALIDARG (no stub!)
        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let dummy = DML_SIMPLE_UNARY_DESC { InputTensor: &td4, OutputTensor: &td4 };
        for bad_ty in [DML_OPERATOR_INVALID, 178, 999, u32::MAX] {
            let bad = DML_OPERATOR_DESC { Type: bad_ty, _pad: 0, Desc: &dummy as *const _ as *const c_void };
            let mut out_op = std::ptr::null_mut();
            assert_eq!(create_op(dml_dev, &bad, &IID_IDMLOperator, &mut out_op), E_INVALIDARG, "bad_ty={bad_ty}");
            assert!(out_op.is_null());
        }

        // 5) CheckFeatureSupport: INT4/UINT4 & FL 6.4 supported, unknown data type rejected
        let check_fs: unsafe extern "win64" fn(*mut c_void, u32, u32, *const c_void, u32, *mut c_void) -> HRESULT = vslot(dml_dev, 7);
        for (dt, exp) in [(DML_TENSOR_DATA_TYPE_INT4, TRUE), (DML_TENSOR_DATA_TYPE_UINT4, TRUE), (99, FALSE)] {
            let mut sup: BOOL = FALSE;
            assert_eq!(check_fs(dml_dev, DML_FEATURE_TENSOR_DATA_TYPE_SUPPORT, 4, &dt as *const _ as *const c_void, 4, &mut sup as *mut _ as *mut c_void), S_OK);
            assert_eq!(sup, exp);
        }

        for p in [b0, b1, b2, b3, b4, o0, o1, o2, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn review_edge_cases_and_guest_input_validation() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b2 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b3 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b4 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b5 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 512, heap_type::READBACK);
        let o1 = make_d3d12_buffer(d3d_dev, 512, heap_type::READBACK);
        let o2 = make_d3d12_buffer(d3d_dev, 512, heap_type::READBACK);

        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let compile_op: unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 9);

        // 1) Multi-batch & multi-channel MaxPool1 -> MaxUnpool full-tensor flat indices
        let s2222 = [2u32, 2, 2, 2];
        let s2211 = [2u32, 2, 1, 1];
        let (bd_mp_in, mut td_mp_in) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s2222); td_mp_in.Desc = &bd_mp_in as *const _ as *const c_void;
        let (bd_mp_out, mut td_mp_out) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s2211); td_mp_out.Desc = &bd_mp_out as *const _ as *const c_void;
        let (bd_mp_idx, mut td_mp_idx) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s2211); td_mp_idx.Desc = &bd_mp_idx as *const _ as *const c_void;
        write_f32_buf(b0, &[
            1.0, 2.0, 3.0, 9.0, // (0,0): max=9 at flat 3
            4.0, 8.0, 1.0, 2.0, // (0,1): max=8 at flat 5
            2.0, 1.0, 7.0, 3.0, // (1,0): max=7 at flat 10
            6.0, 1.0, 2.0, 5.0, // (1,1): max=6 at flat 12
        ]);
        let st2 = [2u32, 2]; let pad0 = [0u32, 0]; let dil1 = [1u32, 1];
        let mp1 = DML_MAX_POOLING1_OPERATOR_DESC {
            InputTensor: &td_mp_in, OutputTensor: &td_mp_out, OutputIndicesTensor: &td_mp_idx,
            DimensionCount: 2, _pad0: 0, Strides: st2.as_ptr(), WindowSize: st2.as_ptr(),
            StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING1, _pad: 0, Desc: &mp1 as *const _ as *const c_void }, &[b0], &[64], &[o0, o1], &[16, 16]);
        assert_eq!(read_f32_buf(o0, 4), vec![9.0, 8.0, 7.0, 6.0]);
        assert_eq!(read_u32_buf(o1, 4), vec![3, 5, 10, 12]);

        let unp = DML_MAX_UNPOOLING_OPERATOR_DESC { InputTensor: &td_mp_out, IndicesTensor: &td_mp_idx, OutputTensor: &td_mp_in };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_UNPOOLING, _pad: 0, Desc: &unp as *const _ as *const c_void }, &[o0, o1], &[16, 16], &[o2], &[64]);
        let mut expected_unp = vec![0.0f32; 16];
        expected_unp[3] = 9.0;
        expected_unp[5] = 8.0;
        expected_unp[10] = 7.0;
        expected_unp[12] = 6.0;
        assert_eq!(read_f32_buf(o2, 16), expected_unp);

        // 2) ConvInt & QLinearConv per-channel FilterZeroPointTensor / FilterScaleTensor ({1, C_out, 1, 1})
        let s1211 = [1u32, 2, 1, 1];
        let s2211_f = [2u32, 2, 1, 1];
        let s1111 = [1u32, 1, 1, 1];
        let (bd_cu8_in, mut td_cu8_in) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s1211); td_cu8_in.Desc = &bd_cu8_in as *const _ as *const c_void;
        let (bd_cu8_flt, mut td_cu8_flt) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s2211_f); td_cu8_flt.Desc = &bd_cu8_flt as *const _ as *const c_void;
        let (bd_ci32_out, mut td_ci32_out) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s1211); td_ci32_out.Desc = &bd_ci32_out as *const _ as *const c_void;
        let (bd_cf_s1, mut td_cf_s1) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1111); td_cf_s1.Desc = &bd_cf_s1 as *const _ as *const c_void;
        let (bd_cf_s2, mut td_cf_s2) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1211); td_cf_s2.Desc = &bd_cf_s2 as *const _ as *const c_void;
        write_bytes_buf(b0, &[10, 20]); // input [1, 2, 1, 1]
        write_bytes_buf(b1, &[3, 4, 5, 6]); // filter [2, 2, 1, 1]
        write_bytes_buf(b2, &[1, 4]); // filter zp [1, 2, 1, 1]: oc0=1, oc1=4
        let st1 = [1u32, 1];
        let ci = DML_CONVOLUTION_INTEGER_OPERATOR_DESC {
            InputTensor: &td_cu8_in, InputZeroPointTensor: std::ptr::null(),
            FilterTensor: &td_cu8_flt, FilterZeroPointTensor: &td_cu8_in,
            OutputTensor: &td_ci32_out, DimensionCount: 2, _pad0: 0,
            Strides: st1.as_ptr(), Dilations: dil1.as_ptr(), StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
            GroupCount: 1, _pad1: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_CONVOLUTION_INTEGER, _pad: 0, Desc: &ci as *const _ as *const c_void }, &[b0, std::ptr::null_mut(), b1, b2], &[2, 0, 4, 2], &[o0], &[8]);
        // oc0: 10*(3-1) + 20*(4-1) = 80; oc1: 10*(5-4) + 20*(6-4) = 50
        assert_eq!(read_i32_buf(o0, 2), vec![80, 50]);

        write_f32_buf(b3, &[1.0]); // input & output scale
        write_f32_buf(b4, &[0.5, 2.0]); // filter scale [1, 2, 1, 1]: oc0=0.5, oc1=2.0
        let qlc = DML_QUANTIZED_LINEAR_CONVOLUTION_OPERATOR_DESC {
            InputTensor: &td_cu8_in, InputScaleTensor: &td_cf_s1, InputZeroPointTensor: std::ptr::null(),
            FilterTensor: &td_cu8_flt, FilterScaleTensor: &td_cf_s2, FilterZeroPointTensor: &td_cu8_in,
            BiasTensor: std::ptr::null(), OutputScaleTensor: &td_cf_s1, OutputZeroPointTensor: std::ptr::null(),
            OutputTensor: &td_cu8_in, DimensionCount: 2, _pad0: 0,
            Strides: st1.as_ptr(), Dilations: dil1.as_ptr(), StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
            GroupCount: 1, _pad1: 0,
        };
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_QUANTIZED_LINEAR_CONVOLUTION, _pad: 0, Desc: &qlc as *const _ as *const c_void },
            &[b0, b3, std::ptr::null_mut(), b1, b4, b2, std::ptr::null_mut(), b3, std::ptr::null_mut()],
            &[2, 4, 0, 4, 8, 2, 0, 4, 0],
            &[o0],
            &[2],
        );
        // oc0: 80 * 0.5 = 40; oc1: 50 * 2.0 = 100
        assert_eq!(read_bytes_buf(o0, 2), vec![40, 100]);

        // 3) DiagonalMatrix (Offset=0) and DiagonalMatrix1 half-open [begin, end) + inverted bounds
        let s33 = [3u32, 3];
        let (bd33, mut td33) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s33); td33.Desc = &bd33 as *const _ as *const c_void;
        let dm0 = DML_DIAGONAL_MATRIX_OPERATOR_DESC { OutputTensor: &td33, Offset: 0, Value: 5.0 };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DIAGONAL_MATRIX, _pad: 0, Desc: &dm0 as *const _ as *const c_void }, &[], &[], &[o0], &[36]);
        assert_eq!(read_f32_buf(o0, 9), vec![5.0, 0.0, 0.0, 0.0, 5.0, 0.0, 0.0, 0.0, 5.0]);

        let dm1_id = DML_DIAGONAL_MATRIX1_OPERATOR_DESC {
            InputTensor: std::ptr::null(), OutputTensor: &td33,
            ValueDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad0: 0,
            Value: DML_SCALAR_UNION::from_f32(1.0), DiagonalFillBegin: 0, DiagonalFillEnd: 1,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DIAGONAL_MATRIX1, _pad: 0, Desc: &dm1_id as *const _ as *const c_void }, &[std::ptr::null_mut()], &[0], &[o0], &[36]);
        assert_eq!(read_f32_buf(o0, 9), vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);

        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        let dm1_empty = DML_DIAGONAL_MATRIX1_OPERATOR_DESC {
            InputTensor: &td33, OutputTensor: &td33,
            ValueDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad0: 0,
            Value: DML_SCALAR_UNION::from_f32(99.0), DiagonalFillBegin: 0, DiagonalFillEnd: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DIAGONAL_MATRIX1, _pad: 0, Desc: &dm1_empty as *const _ as *const c_void }, &[b0], &[36], &[o0], &[36]);
        assert_eq!(read_f32_buf(o0, 9), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);

        let dm1_inv = DML_DIAGONAL_MATRIX1_OPERATOR_DESC {
            InputTensor: &td33, OutputTensor: &td33,
            ValueDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad0: 0,
            Value: DML_SCALAR_UNION::from_f32(-1.0), DiagonalFillBegin: 1, DiagonalFillEnd: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_DIAGONAL_MATRIX1, _pad: 0, Desc: &dm1_inv as *const _ as *const c_void }, &[b0], &[36], &[o0], &[36]);
        assert_eq!(read_f32_buf(o0, 9), vec![1.0, -1.0, -1.0, -1.0, 5.0, -1.0, -1.0, -1.0, 9.0]);

        // 4) MultiheadAttention 1D packed mask KEY_QUERY_SEQUENCE_LENGTH_START_END ([3 * B + 2])
        let s_mha_q = [2u32, 2, 2]; // B=2, Sq=2, D=2
        let s_mha_kv = [2u32, 3, 2]; // B=2, Sk=3, D=2
        let s_mask8 = [8u32]; // 3 * 2 + 2 = 8
        let (bd_mq, mut td_mq) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_mha_q); td_mq.Desc = &bd_mq as *const _ as *const c_void;
        let (bd_mkv, mut td_mkv) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_mha_kv); td_mkv.Desc = &bd_mkv as *const _ as *const c_void;
        let (bd_m8, mut td_m8) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s_mask8); td_m8.Desc = &bd_m8 as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 0.0, 1.0, 0.0,  1.0, 0.0, 1.0, 0.0]);
        write_f32_buf(b1, &[1.0, 0.0, 1.0, 0.0, 1.0, 0.0,  1.0, 0.0, 1.0, 0.0, 1.0, 0.0]);
        write_f32_buf(b2, &[10.0, 0.0, 20.0, 0.0, 30.0, 0.0,  100.0, 0.0, 200.0, 0.0, 300.0, 0.0]);
        // [keyLength=[1, 2], queryStart=[0, 2, 4], keyStart=[0, 1, 3]]
        write_u32_buf(b3, &[1, 2, 0, 2, 4, 0, 1, 3]);
        let mha_mask = DML_MULTIHEAD_ATTENTION_OPERATOR_DESC {
            QueryTensor: &td_mq, KeyTensor: &td_mkv, ValueTensor: &td_mkv,
            StackedQueryKeyTensor: std::ptr::null(), StackedKeyValueTensor: std::ptr::null(), StackedQueryKeyValueTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(), MaskTensor: &td_m8, RelativePositionBiasTensor: std::ptr::null(),
            PastKeyTensor: std::ptr::null(), PastValueTensor: std::ptr::null(),
            OutputTensor: &td_mq, OutputPresentKeyTensor: std::ptr::null(), OutputPresentValueTensor: std::ptr::null(),
            Scale: 1.0, MaskFilterValue: -1e4, HeadCount: 1,
            MaskType: DML_MULTIHEAD_ATTENTION_MASK_TYPE_KEY_QUERY_SEQUENCE_LENGTH_START_END,
        };
        let mut mha_ins = [std::ptr::null_mut(); 11];
        mha_ins[0] = b0; mha_ins[1] = b1; mha_ins[2] = b2; mha_ins[7] = b3;
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_MULTIHEAD_ATTENTION, _pad: 0, Desc: &mha_mask as *const _ as *const c_void },
            &mha_ins,
            &[32, 48, 48, 0, 0, 0, 0, 32, 0, 0, 0],
            &[o0, std::ptr::null_mut(), std::ptr::null_mut()],
            &[32, 0, 0],
        );
        let mha_out = read_f32_buf(o0, 8);
        // Batch 0 attends only to key 0 -> 10.0; Batch 1 attends equally to keys 0,1 -> avg(100,200) = 150.0
        assert!((mha_out[0] - 10.0).abs() < 1e-3 && (mha_out[2] - 10.0).abs() < 1e-3, "mha b0={mha_out:?}");
        assert!((mha_out[4] - 150.0).abs() < 1e-3 && (mha_out[6] - 150.0).abs() < 1e-3, "mha b1={mha_out:?}");

        // 5) AdamOptimizer with non-zero Epsilon: X -= lr * (sqrt(1-b2^t)/(1-b1^t)) * M / (sqrt(V) + eps)
        let s1 = [1u32];
        let (bd_f1, mut td_f1) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1); td_f1.Desc = &bd_f1 as *const _ as *const c_void;
        let (bd_u1, mut td_u1) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s1); td_u1.Desc = &bd_u1 as *const _ as *const c_void;
        write_f32_buf(b0, &[5.0]);
        write_f32_buf(b1, &[0.0]);
        write_f32_buf(b2, &[0.0]);
        write_f32_buf(b3, &[2.0]);
        write_u32_buf(b4, &[1]);
        let adam_eps = DML_ADAM_OPTIMIZER_OPERATOR_DESC {
            InputParametersTensor: &td_f1, InputFirstMomentTensor: &td_f1, InputSecondMomentTensor: &td_f1,
            GradientTensor: &td_f1, TrainingStepTensor: &td_u1,
            OutputParametersTensor: &td_f1, OutputFirstMomentTensor: &td_f1, OutputSecondMomentTensor: &td_f1,
            LearningRate: 0.1, Beta1: 0.9, Beta2: 0.999, Epsilon: 0.01,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ADAM_OPTIMIZER, _pad: 0, Desc: &adam_eps as *const _ as *const c_void }, &[b0, b1, b2, b3, b4], &[4, 4, 4, 4, 4], &[o0, o1, o2], &[4, 4, 4]);
        let exp_alpha = (1.0f64 - 0.999f64).sqrt() / (1.0f64 - 0.9f64);
        let exp_p = 5.0f64 - 0.1 * exp_alpha * 0.2 / (0.004f64.sqrt() + 0.01);
        assert!((read_f32_buf(o0, 1)[0] as f64 - exp_p).abs() < 1e-5, "got={} expected={exp_p}", read_f32_buf(o0, 1)[0]);

        // 6) Optional trailing output binding slots preserved in GetBindingProperties
        let check_req_descs = |desc: &DML_OPERATOR_DESC, expected: u32| {
            let mut op = std::ptr::null_mut();
            assert_eq!(create_op(dml_dev, desc, &IID_IDMLOperator, &mut op), S_OK);
            let mut compiled = std::ptr::null_mut();
            assert_eq!(compile_op(dml_dev, op, 0, &IID_IDMLCompiledOperator, &mut compiled), S_OK);
            let get_props: unsafe extern "win64" fn(*mut c_void, *mut DML_BINDING_PROPERTIES) -> *mut DML_BINDING_PROPERTIES = vslot(compiled, 8);
            let mut props = DML_BINDING_PROPERTIES::default();
            get_props(compiled, &mut props);
            assert_eq!(props.RequiredDescriptorCount, expected, "op type={}", desc.Type);
            com_release(compiled);
            com_release(op);
        };
        let mp0 = DML_MAX_POOLING_OPERATOR_DESC {
            InputTensor: &td_mp_in, OutputTensor: &td_mp_out, DimensionCount: 2, _pad0: 0,
            Strides: st2.as_ptr(), WindowSize: st2.as_ptr(), StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(),
        };
        check_req_descs(&DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING, _pad: 0, Desc: &mp0 as *const _ as *const c_void }, 2);
        let mp1_noidx = DML_MAX_POOLING1_OPERATOR_DESC { OutputIndicesTensor: std::ptr::null(), ..mp1 };
        check_req_descs(&DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING1, _pad: 0, Desc: &mp1_noidx as *const _ as *const c_void }, 3);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING1, _pad: 0, Desc: &mp1_noidx as *const _ as *const c_void }, &[b0], &[64], &[o0, std::ptr::null_mut()], &[16, 0]);
        let mp2_noidx = DML_MAX_POOLING2_OPERATOR_DESC {
            InputTensor: &td_mp_in, OutputTensor: &td_mp_out, OutputIndicesTensor: std::ptr::null(),
            DimensionCount: 2, _pad0: 0, Strides: st2.as_ptr(), WindowSize: st2.as_ptr(),
            StartPadding: pad0.as_ptr(), EndPadding: pad0.as_ptr(), Dilations: dil1.as_ptr(),
        };
        check_req_descs(&DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING2, _pad: 0, Desc: &mp2_noidx as *const _ as *const c_void }, 3);
        let s6 = [6u32]; let s4 = [4u32];
        let (bd_st, mut td_st) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s6); td_st.Desc = &bd_st as *const _ as *const c_void;
        let (bd_u4, mut td_u4) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s4); td_u4.Desc = &bd_u4 as *const _ as *const c_void;
        let rng_nost = DML_RANDOM_GENERATOR_OPERATOR_DESC {
            InputStateTensor: &td_st, OutputTensor: &td_u4, OutputStateTensor: std::ptr::null(),
            Type: DML_RANDOM_GENERATOR_TYPE_PHILOX_4X32_10, _pad0: 0,
        };
        check_req_descs(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RANDOM_GENERATOR, _pad: 0, Desc: &rng_nost as *const _ as *const c_void }, 3);
        write_u32_buf(b5, &[0, 0, 0, 0, 1, 2]);
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_RANDOM_GENERATOR, _pad: 0, Desc: &rng_nost as *const _ as *const c_void }, &[b5], &[24], &[o0, std::ptr::null_mut()], &[16, 0]);

        // 7) RoiAlignGrad MAX + NEAREST_NEIGHBOR picks nearest-neighbor winner (0,0)=10.0 over (1,1)=9.0
        let s1122 = [1u32, 1, 2, 2]; let s14 = [1u32, 4];
        let (bd_ra_x, mut td_ra_x) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1122); td_ra_x.Desc = &bd_ra_x as *const _ as *const c_void;
        let (bd_ra_y, mut td_ra_y) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1111); td_ra_y.Desc = &bd_ra_y as *const _ as *const c_void;
        let (bd_roi, mut td_roi) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s14); td_roi.Desc = &bd_roi as *const _ as *const c_void;
        write_f32_buf(b0, &[10.0, 0.0, 0.0, 9.0]);
        write_f32_buf(b1, &[7.0]); // dy
        write_f32_buf(b2, &[0.2, 0.2, 2.0, 2.0]);
        write_u32_buf(b3, &[0]);
        let rag = DML_ROI_ALIGN_GRAD_OPERATOR_DESC {
            InputTensor: &td_ra_x, InputGradientTensor: &td_ra_y, ROITensor: &td_roi, BatchIndicesTensor: &td_u1,
            OutputGradientTensor: &td_ra_x, OutputROIGradientTensor: std::ptr::null(),
            ReductionFunction: DML_REDUCE_FUNCTION_MAX, InterpolationMode: DML_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            SpatialScaleX: 1.0, SpatialScaleY: 1.0, InputPixelOffset: -0.5, OutputPixelOffset: 0.5,
            MinimumSamplesPerOutput: 2, MaximumSamplesPerOutput: 2, AlignRegionsToCorners: FALSE, _pad0: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ROI_ALIGN_GRAD, _pad: 0, Desc: &rag as *const _ as *const c_void }, &[b0, b1, b2, b3], &[16, 4, 16, 4], &[o0, std::ptr::null_mut()], &[16, 0]);
        assert_eq!(read_f32_buf(o0, 4), vec![7.0, 0.0, 0.0, 0.0]);

        // 8) Guest-input validation & stride overflow safety (returns E_INVALIDARG / never panics)
        let mut bad_op = std::ptr::null_mut();
        let zero2 = [0u32, 2];
        let bad_mp_stride = DML_MAX_POOLING_OPERATOR_DESC { Strides: zero2.as_ptr(), ..mp0 };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING, _pad: 0, Desc: &bad_mp_stride as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_mp_rank = DML_MAX_POOLING_OPERATOR_DESC { OutputTensor: &td33, ..mp0 };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MAX_POOLING, _pad: 0, Desc: &bad_mp_rank as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_ge = DML_GATHER_ELEMENTS_OPERATOR_DESC { InputTensor: &td33, IndicesTensor: &td_u4, OutputTensor: &td33, Axis: 0, _pad0: 0 };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER_ELEMENTS, _pad: 0, Desc: &bad_ge as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_rnn = DML_RNN_OPERATOR_DESC {
            InputTensor: &td_ra_x, WeightTensor: &td33, RecurrenceTensor: &td33,
            BiasTensor: std::ptr::null(), HiddenInitTensor: std::ptr::null(), SequenceLengthsTensor: std::ptr::null(),
            OutputSequenceTensor: &td_ra_x, OutputSingleTensor: std::ptr::null(),
            ActivationDescCount: 0, _pad0: 0, ActivationDescs: std::ptr::null(),
            Direction: DML_RECURRENT_NETWORK_DIRECTION_FORWARD, _pad1: 0,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_RNN, _pad: 0, Desc: &bad_rnn as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_mha = DML_MULTIHEAD_ATTENTION_OPERATOR_DESC { QueryTensor: &td33, ..mha_mask };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MULTIHEAD_ATTENTION, _pad: 0, Desc: &bad_mha as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_rag = DML_ROI_ALIGN_GRAD_OPERATOR_DESC { InputGradientTensor: &td33, ..rag };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ROI_ALIGN_GRAD, _pad: 0, Desc: &bad_rag as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // Overflowing guest Strides must never panic on multiply/add
        let huge_strides = [u32::MAX, u32::MAX];
        let (mut bd_ovf, mut td_ovf) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s33);
        bd_ovf.Strides = huge_strides.as_ptr();
        td_ovf.Desc = &bd_ovf as *const _ as *const c_void;
        let ovf_copy = DML_ELEMENT_WISE_UNARY_DESC { InputTensor: &td_ovf, OutputTensor: &td33, ScaleBias: std::ptr::null() };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_IDENTITY, _pad: 0, Desc: &ovf_copy as *const _ as *const c_void }, &[b0], &[36], &[o0], &[36]);
        // Direct 64-bit overflow checks on elem_index_coords and read_bits/write_bits
        let ovf_desc = ops::TensorDesc {
            data_type: DML_TENSOR_DATA_TYPE_FLOAT32,
            flags: DML_TENSOR_FLAG_NONE,
            sizes: vec![u32::MAX, u32::MAX],
            strides: vec![u32::MAX, u32::MAX],
            total_bytes: 16,
        };
        let max_c = [u32::MAX as usize - 1, u32::MAX as usize - 1];
        assert_eq!(ovf_desc.elem_index_coords(&max_c), None);
        let mut scratch = [0xAAu8; 16];
        assert_eq!(ovf_desc.read_bits(&scratch, &max_c), 0);
        ovf_desc.write_bits(&mut scratch, &max_c, 0x1234_5678);
        assert_eq!(scratch, [0xAAu8; 16]);
        // Element index fits in usize, but byte offset (eidx * 4) overflows usize
        let mul_ovf_c = [u32::MAX as usize / 2, 0];
        assert!(ovf_desc.elem_index_coords(&mul_ovf_c).is_some());
        assert_eq!(ovf_desc.read_bits(&scratch, &mul_ovf_c), 0);
        ovf_desc.write_bits(&mut scratch, &mul_ovf_c, 0x1234_5678);
        assert_eq!(scratch, [0xAAu8; 16]);

        for p in [b0, b1, b2, b3, b4, b5, o0, o1, o2, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn review_round2_nd_clamp_oom_and_mha4d_layouts() {
    unsafe {
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b1 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let b2 = make_d3d12_buffer(d3d_dev, 512, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 512, heap_type::READBACK);
        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let mut bad_op = std::ptr::null_mut();

        // 1) 4D-padded GatherNd, GatherNd1 (with BatchDimensionCount), and ScatterNd
        let s1134 = [1u32, 1, 3, 4];
        let s1121 = [1u32, 1, 2, 1];
        let s1124 = [1u32, 1, 2, 4];
        let (bd_in4, mut td_in4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1134); td_in4.Desc = &bd_in4 as *const _ as *const c_void;
        let (bd_idx4, mut td_idx4) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s1121); td_idx4.Desc = &bd_idx4 as *const _ as *const c_void;
        let (bd_out4, mut td_out4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1124); td_out4.Desc = &bd_out4 as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0,  5.0, 6.0, 7.0, 8.0,  9.0, 10.0, 11.0, 12.0]);
        write_i32_buf(b1, &[2, 0]);
        let gnd = DML_GATHER_ND_OPERATOR_DESC {
            InputTensor: &td_in4, IndicesTensor: &td_idx4, OutputTensor: &td_out4,
            InputDimensionCount: 2, IndicesDimensionCount: 2,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER_ND, _pad: 0, Desc: &gnd as *const _ as *const c_void }, &[b0, b1], &[48, 8], &[o0], &[32]);
        assert_eq!(read_f32_buf(o0, 8), vec![9.0, 10.0, 11.0, 12.0, 1.0, 2.0, 3.0, 4.0]);

        let s1232 = [1u32, 2, 3, 2];
        let s1221 = [1u32, 2, 2, 1];
        let s1222 = [1u32, 2, 2, 2];
        let (bd_g1_in, mut td_g1_in) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1232); td_g1_in.Desc = &bd_g1_in as *const _ as *const c_void;
        let (bd_g1_idx, mut td_g1_idx) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s1221); td_g1_idx.Desc = &bd_g1_idx as *const _ as *const c_void;
        let (bd_g1_out, mut td_g1_out) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1222); td_g1_out.Desc = &bd_g1_out as *const _ as *const c_void;
        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0,  10.0, 20.0, 30.0, 40.0, 50.0, 60.0]);
        write_i32_buf(b1, &[2, 0,  1, 2]);
        let gnd1 = DML_GATHER_ND1_OPERATOR_DESC {
            InputTensor: &td_g1_in, IndicesTensor: &td_g1_idx, OutputTensor: &td_g1_out,
            InputDimensionCount: 3, IndicesDimensionCount: 3, BatchDimensionCount: 1, _pad0: 0,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER_ND1, _pad: 0, Desc: &gnd1 as *const _ as *const c_void }, &[b0, b1], &[48, 16], &[o0], &[32]);
        assert_eq!(read_f32_buf(o0, 8), vec![5.0, 6.0, 1.0, 2.0, 30.0, 40.0, 50.0, 60.0]);

        // GatherNd1 invalid BatchDimensionCount >= IndicesDimensionCount rejected
        let s21 = [2u32, 1];
        let (bd_idx21, mut td_idx21) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s21); td_idx21.Desc = &bd_idx21 as *const _ as *const c_void;
        let bad_gnd1 = DML_GATHER_ND1_OPERATOR_DESC {
            InputTensor: &td_in4, IndicesTensor: &td_idx21, OutputTensor: &td_out4,
            InputDimensionCount: 4, IndicesDimensionCount: 2, BatchDimensionCount: 2, _pad0: 0,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER_ND1, _pad: 0, Desc: &bad_gnd1 as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // 4D-padded ScatterNd
        write_f32_buf(b0, &[0.0; 12]);
        write_i32_buf(b1, &[2, 0]);
        write_f32_buf(b2, &[90.0, 91.0, 92.0, 93.0,  10.0, 11.0, 12.0, 13.0]);
        let snd = DML_SCATTER_ND_OPERATOR_DESC {
            InputTensor: &td_in4, IndicesTensor: &td_idx4, UpdatesTensor: &td_out4, OutputTensor: &td_in4,
            InputDimensionCount: 2, IndicesDimensionCount: 2,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_SCATTER_ND, _pad: 0, Desc: &snd as *const _ as *const c_void }, &[b0, b1, b2], &[48, 8, 32], &[o0], &[48]);
        assert_eq!(read_f32_buf(o0, 12), vec![10.0, 11.0, 12.0, 13.0,  0.0, 0.0, 0.0, 0.0,  90.0, 91.0, 92.0, 93.0]);

        // 2) Gather output rank < tail rejected
        let s234 = [2u32, 3, 4]; let s1 = [1u32]; let s4 = [4u32];
        let (bd234, mut td234) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s234); td234.Desc = &bd234 as *const _ as *const c_void;
        let (bd_i1, mut td_i1) = tensor_typed(DML_TENSOR_DATA_TYPE_INT32, &s1); td_i1.Desc = &bd_i1 as *const _ as *const c_void;
        let (bd_f4, mut td_f4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s4); td_f4.Desc = &bd_f4 as *const _ as *const c_void;
        let bad_gath = DML_GATHER_OPERATOR_DESC { InputTensor: &td234, IndicesTensor: &td_i1, OutputTensor: &td_f4, Axis: 0, IndexDimensions: 1 };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GATHER, _pad: 0, Desc: &bad_gath as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // 3) Invalid clamp bounds (Clip, Clip1, FusedAct::Clip, RoiAlign*, Lstm NaN ClipThreshold)
        let bad_clip = DML_ELEMENT_WISE_CLIP_OPERATOR_DESC { InputTensor: &td_f4, OutputTensor: &td_f4, ScaleBias: std::ptr::null(), Min: 5.0, Max: 1.0 };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP, _pad: 0, Desc: &bad_clip as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_clip_nan = DML_ELEMENT_WISE_CLIP_OPERATOR_DESC { Min: f32::NAN, Max: 1.0, ..bad_clip };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP, _pad: 0, Desc: &bad_clip_nan as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_clip1 = DML_ELEMENT_WISE_CLIP1_OPERATOR_DESC {
            InputTensor: &td_f4, OutputTensor: &td_f4, ScaleBias: std::ptr::null(),
            MinMaxDataType: DML_TENSOR_DATA_TYPE_FLOAT32, _pad: 0,
            Min: DML_SCALAR_UNION::from_f32(5.0), Max: DML_SCALAR_UNION::from_f32(1.0),
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP1, _pad: 0, Desc: &bad_clip1 as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_fused_clip = DML_OPERATOR_DESC { Type: DML_OPERATOR_ELEMENT_WISE_CLIP, _pad: 0, Desc: &bad_clip as *const _ as *const c_void };
        let s22 = [2u32, 2];
        let (bd22, mut td22) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s22); td22.Desc = &bd22 as *const _ as *const c_void;
        let bad_gemm_fused = DML_GEMM_OPERATOR_DESC {
            ATensor: &td22, BTensor: &td22, CTensor: std::ptr::null(), OutputTensor: &td22,
            TransA: DML_MATRIX_TRANSFORM_NONE, TransB: DML_MATRIX_TRANSFORM_NONE, Alpha: 1.0, Beta: 0.0,
            FusedActivation: &bad_fused_clip,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_GEMM, _pad: 0, Desc: &bad_gemm_fused as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        let s14 = [1u32, 4]; let s1111 = [1u32, 1, 1, 1];
        let (bd14, mut td14) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s14); td14.Desc = &bd14 as *const _ as *const c_void;
        let (bd1111, mut td1111) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1111); td1111.Desc = &bd1111 as *const _ as *const c_void;
        let (bd_u1, mut td_u1) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT32, &s1); td_u1.Desc = &bd_u1 as *const _ as *const c_void;
        for (min_s, max_s) in [(0u32, 2u32), (2, 0), (4, 2)] {
            let bad_ra = DML_ROI_ALIGN_OPERATOR_DESC {
                InputTensor: &td_in4, ROITensor: &td14, BatchIndicesTensor: &td_u1, OutputTensor: &td1111,
                ReductionFunction: DML_REDUCE_FUNCTION_AVERAGE, InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                SpatialScaleX: 1.0, SpatialScaleY: 1.0, OutOfBoundsInputValue: 0.0,
                MinimumSamplesPerOutput: min_s, MaximumSamplesPerOutput: max_s, _pad0: 0,
            };
            assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ROI_ALIGN, _pad: 0, Desc: &bad_ra as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
            let bad_rag = DML_ROI_ALIGN_GRAD_OPERATOR_DESC {
                InputTensor: &td_in4, InputGradientTensor: &td1111, ROITensor: &td14, BatchIndicesTensor: &td_u1,
                OutputGradientTensor: &td_in4, OutputROIGradientTensor: std::ptr::null(),
                ReductionFunction: DML_REDUCE_FUNCTION_AVERAGE, InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                SpatialScaleX: 1.0, SpatialScaleY: 1.0, InputPixelOffset: 0.0, OutputPixelOffset: 0.5,
                MinimumSamplesPerOutput: min_s, MaximumSamplesPerOutput: max_s, AlignRegionsToCorners: FALSE, _pad0: 0,
            };
            assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_ROI_ALIGN_GRAD, _pad: 0, Desc: &bad_rag as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        }

        let s1141 = [1u32, 1, 4, 1];
        let (bd1141, mut td1141) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1141); td1141.Desc = &bd1141 as *const _ as *const c_void;
        let bad_lstm_nan = DML_LSTM_OPERATOR_DESC {
            InputTensor: &td1111, WeightTensor: &td1141, RecurrenceTensor: &td1141,
            BiasTensor: std::ptr::null(), HiddenInitTensor: std::ptr::null(), CellMemInitTensor: std::ptr::null(),
            SequenceLengthsTensor: std::ptr::null(), PeepholeTensor: std::ptr::null(),
            OutputSequenceTensor: &td1111, OutputSingleTensor: std::ptr::null(), OutputCellSingleTensor: std::ptr::null(),
            ActivationDescCount: 0, _pad0: 0, ActivationDescs: std::ptr::null(),
            Direction: DML_RECURRENT_NETWORK_DIRECTION_FORWARD, ClipThreshold: f32::NAN, UseClipThreshold: TRUE, CoupleInputForget: FALSE,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_LSTM, _pad: 0, Desc: &bad_lstm_nan as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // 4) BatchNormTraining & BatchNormGrad higher-rank stat tensors rejected
        let bad_bnt = DML_BATCH_NORMALIZATION_TRAINING_OPERATOR_DESC {
            InputTensor: &td22, ScaleTensor: &td22, BiasTensor: &td22, FusedAddTensor: std::ptr::null(),
            OutputTensor: &td22, OutputMeanTensor: &td1111, OutputVarianceTensor: &td1111,
            Epsilon: 1e-4, _pad0: 0, FusedActivation: std::ptr::null(),
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_BATCH_NORMALIZATION_TRAINING, _pad: 0, Desc: &bad_bnt as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_bng = DML_BATCH_NORMALIZATION_GRAD_OPERATOR_DESC {
            InputTensor: &td22, InputGradientTensor: &td22, MeanTensor: &td22, VarianceTensor: &td22,
            ScaleTensor: &td22, OutputGradientTensor: &td22, OutputScaleGradientTensor: &td1111, OutputBiasGradientTensor: &td1111,
            Epsilon: 1e-4, _pad0: 0,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_BATCH_NORMALIZATION_GRAD, _pad: 0, Desc: &bad_bng as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // 5) Unbounded guest u32 counts rejected before allocation
        let ax0 = [0u32];
        let bad_red = DML_REDUCE_OPERATOR_DESC {
            Function: DML_REDUCE_FUNCTION_SUM, _pad0: 0, InputTensor: &td22, OutputTensor: &td22,
            AxisCount: u32::MAX, _pad1: 0, Axes: ax0.as_ptr(),
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_REDUCE, _pad: 0, Desc: &bad_red as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_lstm_acts = DML_LSTM_OPERATOR_DESC { ActivationDescCount: u32::MAX, ActivationDescs: &bad_fused_clip, UseClipThreshold: FALSE, ClipThreshold: 0.0, ..bad_lstm_nan };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_LSTM, _pad: 0, Desc: &bad_lstm_acts as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_q = DML_QUANTIZE_OPERATOR_DESC {
            InputTensor: &td_f4, QuantizationType: DML_QUANTIZATION_TYPE_SCALE,
            QuantizationTensorCount: u32::MAX, QuantizationTensors: &td_f4, OutputTensor: &td_f4,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_QUANTIZE, _pad: 0, Desc: &bad_q as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_vs = DML_VALUE_SCALE_2D_OPERATOR_DESC {
            InputTensor: &td_in4, OutputTensor: &td_in4, Scale: 1.0, ChannelCount: u32::MAX, Bias: std::ptr::null(),
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_VALUE_SCALE_2D, _pad: 0, Desc: &bad_vs as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);
        let bad_join = DML_JOIN_OPERATOR_DESC {
            InputCount: u32::MAX, _pad0: 0, InputTensors: &td22, OutputTensor: &td22, Axis: 0, _pad1: 0,
        };
        assert_eq!(create_op(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_JOIN, _pad: 0, Desc: &bad_join as *const _ as *const c_void }, &IID_IDMLOperator, &mut bad_op), E_INVALIDARG);

        // 6) MultiheadAttention 4D-padded {1, B, S, H*D} with B == HeadCount == 2 (no BHSD misclassification!)
        let s_mha3 = [2u32, 2, 4]; // [B=2, S=2, H*D=4]
        let s_mha4 = [1u32, 2, 2, 4]; // {1, B=2, S=2, H*D=4}
        let (bd_m3, mut td_m3) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_mha3); td_m3.Desc = &bd_m3 as *const _ as *const c_void;
        let (bd_m4, mut td_m4) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s_mha4); td_m4.Desc = &bd_m4 as *const _ as *const c_void;
        // Sharp identity Q/K for both batches:
        //   B0: S0=[h0:(1,0), h1:(0,1)], S1=[h0:(0,1), h1:(1,0)]
        //   B1: S0=[h0:(1,0), h1:(0,1)], S1=[h0:(0,1), h1:(1,0)]
        let qk_vals = [
            1.0f32, 0.0, 0.0, 1.0,   0.0, 1.0, 1.0, 0.0,
            1.0, 0.0, 0.0, 1.0,      0.0, 1.0, 1.0, 0.0,
        ];
        // Distinct V for B0 vs B1 (each S has h0=(v0,v1), h1=(v2,v3)):
        let v_vals = [
            10.0f32, 20.0, 30.0, 40.0,    50.0, 60.0, 70.0, 80.0,
            100.0, 200.0, 300.0, 400.0,   500.0, 600.0, 700.0, 800.0,
        ];
        write_f32_buf(b0, &qk_vals);
        write_f32_buf(b1, &qk_vals);
        write_f32_buf(b2, &v_vals);
        let mut mha_ins = [std::ptr::null_mut(); 11];
        mha_ins[0] = b0; mha_ins[1] = b1; mha_ins[2] = b2;

        // 6a) 3D Q/K/V + 4D-padded Output {1, 2, 2, 4} with HeadCount=2
        let mha_3_4 = DML_MULTIHEAD_ATTENTION_OPERATOR_DESC {
            QueryTensor: &td_m3, KeyTensor: &td_m3, ValueTensor: &td_m3,
            StackedQueryKeyTensor: std::ptr::null(), StackedKeyValueTensor: std::ptr::null(), StackedQueryKeyValueTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(), MaskTensor: std::ptr::null(), RelativePositionBiasTensor: std::ptr::null(),
            PastKeyTensor: std::ptr::null(), PastValueTensor: std::ptr::null(),
            OutputTensor: &td_m4, OutputPresentKeyTensor: std::ptr::null(), OutputPresentValueTensor: std::ptr::null(),
            Scale: 100.0, MaskFilterValue: -1e9, HeadCount: 2, MaskType: DML_MULTIHEAD_ATTENTION_MASK_TYPE_NONE,
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MULTIHEAD_ATTENTION, _pad: 0, Desc: &mha_3_4 as *const _ as *const c_void }, &mha_ins, &[64, 64, 64, 0, 0, 0, 0, 0, 0, 0, 0], &[o0, std::ptr::null_mut(), std::ptr::null_mut()], &[64, 0, 0]);
        let y_3_4 = read_f32_buf(o0, 16);
        for (i, (&got, &exp)) in y_3_4.iter().zip(v_vals.iter()).enumerate() {
            assert!((got - exp).abs() < 1e-2, "mha 3D->4D[{i}]: got={got}, exp={exp}");
        }

        // 6b) All-4D-padded Q/K/V/Output {1, 2, 2, 4} with HeadCount=2
        let mha_4_4 = DML_MULTIHEAD_ATTENTION_OPERATOR_DESC {
            QueryTensor: &td_m4, KeyTensor: &td_m4, ValueTensor: &td_m4, OutputTensor: &td_m4, ..mha_3_4
        };
        dispatch_compiled(dml_dev, &DML_OPERATOR_DESC { Type: DML_OPERATOR_MULTIHEAD_ATTENTION, _pad: 0, Desc: &mha_4_4 as *const _ as *const c_void }, &mha_ins, &[64, 64, 64, 0, 0, 0, 0, 0, 0, 0, 0], &[o0, std::ptr::null_mut(), std::ptr::null_mut()], &[64, 0, 0]);
        let y_4_4 = read_f32_buf(o0, 16);
        for (i, (&got, &exp)) in y_4_4.iter().zip(v_vals.iter()).enumerate() {
            assert!((got - exp).abs() < 1e-2, "mha 4D->4D[{i}]: got={got}, exp={exp}");
        }

        for p in [b0, b1, b2, o0, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}

#[test]
fn review_round3_dql_resample_scales_and_mvn_null_axes() {
    unsafe {
        let s1 = [1u32];
        let s4 = [4u32];
        let s22 = [2u32, 2];
        let s23 = [2u32, 3];
        let s122 = [1u32, 2, 2];
        let s14 = [1u32, 4];
        let s12 = [1u32, 2];

        let (bd_f1, mut td_f1) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s1); td_f1.Desc = &bd_f1 as *const _ as *const c_void;
        let (bd_u1, mut td_u1) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s1); td_u1.Desc = &bd_u1 as *const _ as *const c_void;
        let (bd_f22, mut td_f22) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s22); td_f22.Desc = &bd_f22 as *const _ as *const c_void;
        let (bd_u22, mut td_u22) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s22); td_u22.Desc = &bd_u22 as *const _ as *const c_void;
        let (bd_u4, mut td_u4) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s4); td_u4.Desc = &bd_u4 as *const _ as *const c_void;
        let (bd_u23, mut td_u23) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s23); td_u23.Desc = &bd_u23 as *const _ as *const c_void;
        let (bd_u122, mut td_u122) = tensor_typed(DML_TENSOR_DATA_TYPE_UINT8, &s122); td_u122.Desc = &bd_u122 as *const _ as *const c_void;
        let (bd_f14, mut td_f14) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s14); td_f14.Desc = &bd_f14 as *const _ as *const c_void;
        let (bd_f12, mut td_f12) = tensor_typed(DML_TENSOR_DATA_TYPE_FLOAT32, &s12); td_f12.Desc = &bd_f12 as *const _ as *const c_void;

        // 1) DynamicQuantizeLinear: mismatched output rank or sizes must fail with E_INVALIDARG
        for bad_out in [&td_u4, &td_u23, &td_u122] {
            let dql = DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC {
                InputTensor: &td_f22,
                OutputTensor: bad_out,
                OutputScaleTensor: &td_f1,
                OutputZeroPointTensor: &td_u1,
            };
            let desc = DML_OPERATOR_DESC {
                Type: DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR,
                _pad: 0,
                Desc: &dql as *const _ as *const c_void,
            };
            assert_eq!(ops::OpSpec::parse(&desc).unwrap_err(), E_INVALIDARG);
        }
        let ok_dql = DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC {
            InputTensor: &td_f22,
            OutputTensor: &td_u22,
            OutputScaleTensor: &td_f1,
            OutputZeroPointTensor: &td_u1,
        };
        assert!(ops::OpSpec::parse(&DML_OPERATOR_DESC {
            Type: DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR,
            _pad: 0,
            Desc: &ok_dql as *const _ as *const c_void,
        })
        .is_ok());

        // 2a) Resample* / ResampleGrad*: non-positive or non-finite scales must return E_INVALIDARG
        let ioff = [0.5f32, 0.5];
        let ooff = [-0.5f32, -0.5];
        for bad_s in [0.0f32, -0.0, f32::NAN, -1.0, f32::INFINITY, f32::NEG_INFINITY] {
            let sc = [1.0f32, bad_s];
            let r0 = DML_RESAMPLE_OPERATOR_DESC {
                InputTensor: &td_f14,
                OutputTensor: &td_f12,
                InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                ScaleCount: 2,
                Scales: sc.as_ptr(),
            };
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE, _pad: 0, Desc: &r0 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE bad_s={bad_s:?}"
            );

            let r1 = DML_RESAMPLE1_OPERATOR_DESC {
                InputTensor: &td_f14,
                OutputTensor: &td_f12,
                InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                DimensionCount: 2,
                Scales: sc.as_ptr(),
                InputPixelOffsets: ioff.as_ptr(),
                OutputPixelOffsets: ooff.as_ptr(),
            };
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE1, _pad: 0, Desc: &r1 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE1 bad_s={bad_s:?}"
            );
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE_GRAD, _pad: 0, Desc: &r1 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE_GRAD bad_s={bad_s:?}"
            );

            let r2 = DML_RESAMPLE2_OPERATOR_DESC {
                InputTensor: &td_f14,
                OutputTensor: &td_f12,
                InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                RoundingDirection: DML_AXIS_DIRECTION_DECREASING,
                DimensionCount: 2,
                _pad0: 0,
                Scales: sc.as_ptr(),
                InputPixelOffsets: ioff.as_ptr(),
                OutputPixelOffsets: ooff.as_ptr(),
            };
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE2, _pad: 0, Desc: &r2 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE2 bad_s={bad_s:?}"
            );
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE_GRAD1, _pad: 0, Desc: &r2 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE_GRAD1 bad_s={bad_s:?}"
            );

            let r3 = DML_RESAMPLE3_OPERATOR_DESC {
                InputTensor: &td_f14,
                OutputTensor: &td_f12,
                InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
                RoundingDirection: DML_AXIS_DIRECTION_DECREASING,
                DimensionCount: 2,
                _pad0: 0,
                Scales: sc.as_ptr(),
                InputPixelOffsets: ioff.as_ptr(),
                OutputPixelOffsets: ooff.as_ptr(),
                Antialiased: TRUE,
                _pad1: 0,
            };
            assert_eq!(
                ops::OpSpec::parse(&DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE3, _pad: 0, Desc: &r3 as *const _ as *const c_void }).unwrap_err(),
                E_INVALIDARG,
                "RESAMPLE3 bad_s={bad_s:?}"
            );
        }

        // 2b) Tiny positive antialiased scale (1e-20f32) completes instantly without hanging or overflowing
        for tiny_scale in [1e-20f32, f32::MIN_POSITIVE] {
            for out_coord in 0..4 {
                let w = ops_tensor::resample_axis_weights(
                    out_coord,
                    4,
                    tiny_scale,
                    0.5,
                    -0.5,
                    DML_INTERPOLATION_MODE_LINEAR,
                    DML_AXIS_DIRECTION_DECREASING,
                    true,
                );
                assert!(!w.is_empty() && w.len() <= 4, "tiny_scale={tiny_scale} out_coord={out_coord} w={w:?}");
                let sum: f64 = w.iter().map(|&(idx, wt)| {
                    assert!(idx < 4);
                    assert!(wt.is_finite() && wt >= 0.0);
                    wt
                }).sum();
                assert!((sum - 1.0).abs() < 1e-6, "sum={sum}");
            }
        }

        // 3) MeanVarianceNormalization1 & 2: AxisCount > 0 with Axes == NULL must return E_INVALIDARG
        let mvn1_bad = DML_MEAN_VARIANCE_NORMALIZATION1_OPERATOR_DESC {
            InputTensor: &td_f22,
            ScaleTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(),
            OutputTensor: &td_f22,
            AxisCount: 1,
            _pad0: 0,
            Axes: std::ptr::null(),
            NormalizeVariance: TRUE,
            Epsilon: 1e-5,
            FusedActivation: std::ptr::null(),
        };
        assert_eq!(
            ops::OpSpec::parse(&DML_OPERATOR_DESC {
                Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION1,
                _pad: 0,
                Desc: &mvn1_bad as *const _ as *const c_void,
            })
            .unwrap_err(),
            E_INVALIDARG
        );
        let mvn1_empty = DML_MEAN_VARIANCE_NORMALIZATION1_OPERATOR_DESC { AxisCount: 0, ..mvn1_bad };
        assert!(ops::OpSpec::parse(&DML_OPERATOR_DESC {
            Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION1,
            _pad: 0,
            Desc: &mvn1_empty as *const _ as *const c_void,
        })
        .is_ok());

        let mvn2_bad = DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC {
            InputTensor: &td_f22,
            ScaleTensor: std::ptr::null(),
            BiasTensor: std::ptr::null(),
            OutputTensor: &td_f22,
            AxisCount: 1,
            _pad0: 0,
            Axes: std::ptr::null(),
            UseMean: TRUE,
            UseVariance: TRUE,
            Epsilon: 1e-5,
            _pad1: 0,
            FusedActivation: std::ptr::null(),
        };
        assert_eq!(
            ops::OpSpec::parse(&DML_OPERATOR_DESC {
                Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2,
                _pad: 0,
                Desc: &mvn2_bad as *const _ as *const c_void,
            })
            .unwrap_err(),
            E_INVALIDARG
        );
        let mvn2_empty = DML_MEAN_VARIANCE_NORMALIZATION2_OPERATOR_DESC { AxisCount: 0, ..mvn2_bad };
        assert!(ops::OpSpec::parse(&DML_OPERATOR_DESC {
            Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2,
            _pad: 0,
            Desc: &mvn2_empty as *const _ as *const c_void,
        })
        .is_ok());

        // End-to-end COM CreateOperator & RecordDispatch verification (when Metal device is available)
        if d3d12_metal::metal::device().is_none() {
            return;
        }
        let (d3d_dev, dml_dev) = make_dml_pair(DML_FEATURE_LEVEL_6_4);
        let b0 = make_d3d12_buffer(d3d_dev, 256, heap_type::UPLOAD);
        let o0 = make_d3d12_buffer(d3d_dev, 256, heap_type::READBACK);
        let create_op: unsafe extern "win64" fn(*mut c_void, *const DML_OPERATOR_DESC, *const Guid, *mut *mut c_void) -> HRESULT = vslot(dml_dev, 8);
        let mut bad_op = std::ptr::null_mut();

        // DQL mismatched output via CreateOperator
        let dql_bad = DML_DYNAMIC_QUANTIZE_LINEAR_OPERATOR_DESC {
            InputTensor: &td_f22,
            OutputTensor: &td_u23,
            OutputScaleTensor: &td_f1,
            OutputZeroPointTensor: &td_u1,
        };
        assert_eq!(
            create_op(
                dml_dev,
                &DML_OPERATOR_DESC { Type: DML_OPERATOR_DYNAMIC_QUANTIZE_LINEAR, _pad: 0, Desc: &dql_bad as *const _ as *const c_void },
                &IID_IDMLOperator,
                &mut bad_op,
            ),
            E_INVALIDARG
        );

        // MVN1 & MVN2 AxisCount > 0 with NULL Axes via CreateOperator
        assert_eq!(
            create_op(
                dml_dev,
                &DML_OPERATOR_DESC { Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION1, _pad: 0, Desc: &mvn1_bad as *const _ as *const c_void },
                &IID_IDMLOperator,
                &mut bad_op,
            ),
            E_INVALIDARG
        );
        assert_eq!(
            create_op(
                dml_dev,
                &DML_OPERATOR_DESC { Type: DML_OPERATOR_MEAN_VARIANCE_NORMALIZATION2, _pad: 0, Desc: &mvn2_bad as *const _ as *const c_void },
                &IID_IDMLOperator,
                &mut bad_op,
            ),
            E_INVALIDARG
        );

        // Resample3 invalid scale via CreateOperator + tiny antialiased scale 1e-20f32 full dispatch
        let bad_sc = [1.0f32, 0.0];
        let r3_bad = DML_RESAMPLE3_OPERATOR_DESC {
            InputTensor: &td_f14,
            OutputTensor: &td_f12,
            InterpolationMode: DML_INTERPOLATION_MODE_LINEAR,
            RoundingDirection: DML_AXIS_DIRECTION_DECREASING,
            DimensionCount: 2,
            _pad0: 0,
            Scales: bad_sc.as_ptr(),
            InputPixelOffsets: ioff.as_ptr(),
            OutputPixelOffsets: ooff.as_ptr(),
            Antialiased: TRUE,
            _pad1: 0,
        };
        assert_eq!(
            create_op(
                dml_dev,
                &DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE3, _pad: 0, Desc: &r3_bad as *const _ as *const c_void },
                &IID_IDMLOperator,
                &mut bad_op,
            ),
            E_INVALIDARG
        );

        let tiny_sc = [1.0f32, 1e-20f32];
        let r3_tiny = DML_RESAMPLE3_OPERATOR_DESC { Scales: tiny_sc.as_ptr(), ..r3_bad };
        write_f32_buf(b0, &[1.0, 2.0, 3.0, 4.0]);
        dispatch_compiled(
            dml_dev,
            &DML_OPERATOR_DESC { Type: DML_OPERATOR_RESAMPLE3, _pad: 0, Desc: &r3_tiny as *const _ as *const c_void },
            &[b0],
            &[16],
            &[o0],
            &[8],
        );
        let rv = read_f32_buf(o0, 2);
        assert!(rv.iter().all(|v| v.is_finite()), "rv={rv:?}");
        assert!((rv[0] - 2.5).abs() < 1e-4 && (rv[1] - 4.0).abs() < 1e-4, "rv={rv:?}");

        for p in [b0, o0, dml_dev, d3d_dev] {
            com_release(p);
        }
    }
}
