//! HLSL built-in intrinsics and resource method lowering onto SM 4/5 DXBC
//! instructions accepted by `dxil-metal::native_dxbc`.

use super::ast::Expr;
use super::encode::{Mod, Opnd, REG_RESOURCE, REG_SAMPLER, REG_TGSM, REG_UAV, SWIZ_XYZW, mask_for};
use super::lower::{Lowerer, Place, Val, op, swiz_splat};
use super::types::{ResKind, Scalar, Type, TypeEnv};
use super::{HlslError, Stage};
use super::Span;

const PI: f32 = std::f32::consts::PI;

impl<'a> Lowerer<'a> {
    pub(super) fn lower_intrinsic(
        &mut self,
        name: &str,
        args: &[Expr],
        span: &Span,
    ) -> Result<Option<Val>, HlslError> {
        // Group/device barriers & atomics
        match name {
            "GroupMemoryBarrier"
            | "GroupMemoryBarrierWithGroupSync"
            | "DeviceMemoryBarrier"
            | "DeviceMemoryBarrierWithGroupSync"
            | "AllMemoryBarrier"
            | "AllMemoryBarrierWithGroupSync" => {
                self.expect_argc(name, args, 0, span)?;
                if self.profile.stage != Stage::Compute {
                    return Err(HlslError::diag(span, format!("{name} requires a compute shader")));
                }
                let flags = match name {
                    "GroupMemoryBarrier" => 0x1000,
                    "GroupMemoryBarrierWithGroupSync" => 0x1800,
                    "DeviceMemoryBarrier" => 0x4000,
                    "DeviceMemoryBarrierWithGroupSync" => 0x4800,
                    "AllMemoryBarrier" => 0x5000,
                    _ => 0x5800,
                };
                self.code.emit(op::SYNC, flags, &[], &[]);
                return Ok(Some(Val::void()));
            }
            "InterlockedAdd" | "InterlockedAnd" | "InterlockedOr" | "InterlockedXor"
            | "InterlockedMin" | "InterlockedMax" | "InterlockedExchange"
            | "InterlockedCompareStore" | "InterlockedCompareExchange" => {
                let (min_a, max_a) = match name {
                    "InterlockedExchange" | "InterlockedCompareStore" => (3, 3),
                    "InterlockedCompareExchange" => (4, 4),
                    _ => (2, 3),
                };
                if args.len() < min_a || args.len() > max_a {
                    return Err(HlslError::diag(span, format!("{name} expects {min_a}..={max_a} argument(s)")));
                }
                let place = self.lower_place(&args[0])?;
                let (handle, coord_r, s) = match place {
                    Place::Shared { tgsm, byte_off_const, byte_off_reg, ty, swiz } => {
                        let lane = match swiz.as_deref() {
                            None => 0u32,
                            Some([l]) => u32::from(*l),
                            _ => return Err(HlslError::diag(span, format!("{name} requires a scalar target"))),
                        };
                        if !matches!(ty, Type::Scalar(Scalar::Int | Scalar::Uint)) {
                            return Err(HlslError::diag(span, format!("{name} requires a scalar int/uint target")));
                        }
                        let off_r = self.shared_byte_addr(byte_off_const + lane * 4, byte_off_reg);
                        (Opnd::reg_none(REG_TGSM, tgsm), off_r, ty.scalar().unwrap())
                    }
                    Place::Buf { res_idx, elem_reg, byte_off, ty, swiz } => {
                        if !self.resources[res_idx].kind.is_uav() {
                            return Err(HlslError::diag(span, format!("{name} requires a writable UAV target")));
                        }
                        let lane = match swiz.as_deref() {
                            None => 0u32,
                            Some([l]) => u32::from(*l),
                            _ => return Err(HlslError::diag(span, format!("{name} requires a scalar target"))),
                        };
                        if !matches!(ty, Type::Scalar(Scalar::Int | Scalar::Uint)) {
                            return Err(HlslError::diag(span, format!("{name} requires a scalar int/uint target")));
                        }
                        self.resources[res_idx].used = true;
                        let slot = self.resources[res_idx].slot;
                        let cr = self.alloc_temp();
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(cr, 1), Opnd::tmp_src(elem_reg, [0; 4])], &[]);
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(cr, 2), Opnd::imm1(byte_off + lane * 4)], &[]);
                        (Opnd::reg_none(REG_UAV, slot), cr, ty.scalar().unwrap())
                    }
                    Place::Typed { .. } => {
                        return Err(HlslError::unsupported(span, format!("typed/texture {name}")));
                    }
                    _ => return Err(HlslError::diag(span, format!("{name} requires a groupshared or RWStructuredBuffer target"))),
                };
                self.emit_interlocked(name, handle, coord_r, s, &args[1..], span)?;
                return Ok(Some(Val::void()));
            }
            "EvaluateAttributeAtCentroid" | "EvaluateAttributeAtSample"
            | "EvaluateAttributeSnapped" | "Process2DQuadTessFactorsAvg" | "ProcessTriTessFactorsAvg"
            | "WaveGetLaneIndex" | "WaveGetLaneCount" | "WaveActiveSum" | "WaveActiveAllTrue"
            | "WaveActiveAnyTrue" | "WaveReadLaneFirst" | "WaveReadLaneAt" | "QuadReadLaneAt" => {
                return Err(HlslError::unsupported(span, format!("intrinsic '{name}'")));
            }
            "sincos" => {
                self.expect_argc(name, args, 3, span)?;
                let x = self.lower_expr(&args[0])?;
                let sp = self.lower_place(&args[1])?;
                let cp = self.lower_place(&args[2])?;
                let fty = self.to_float_type(&x.ty, span)?;
                let n = fty.lanes().unwrap();
                let xv = self.convert_val(x, &fty, span)?;
                let sr = self.alloc_temp();
                let cr = self.alloc_temp();
                self.code.emit(
                    op::SINCOS,
                    0,
                    &[Opnd::tmp_dst(sr, mask_for(n)), Opnd::tmp_dst(cr, mask_for(n)), Opnd::tmp_src(xv.reg, SWIZ_XYZW)],
                    &[],
                );
                self.store_place(&sp, Val::new(sr, fty.clone()), span)?;
                self.store_place(&cp, Val::new(cr, fty), span)?;
                return Ok(Some(Val::void()));
            }
            "clip" => {
                self.expect_argc(name, args, 1, span)?;
                if self.profile.stage != Stage::Pixel {
                    return Err(HlslError::diag(span, "clip() is only valid in a pixel shader"));
                }
                let x = self.lower_expr(&args[0])?;
                let fty = self.to_float_type(&x.ty, span)?;
                let n = fty.lanes().unwrap();
                let xv = self.convert_val(x, &fty, span)?;
                let lt = self.alloc_temp();
                self.code.emit(op::LT, 0, &[Opnd::tmp_dst(lt, mask_for(n)), Opnd::tmp_src(xv.reg, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                let any = self.reduce_lanes(lt, n, op::OR);
                self.code.emit(op::DISCARD, op::TEST_NZ, &[Opnd::tmp_sel1(any, 0)], &[]);
                return Ok(Some(Val::void()));
            }
            _ => {}
        }

        // Bitcasts
        if matches!(name, "asfloat" | "asint" | "asuint") {
            if name == "asuint" && args.len() == 3 {
                return Err(HlslError::unsupported(span, "asuint(double, out uint, out uint)"));
            }
            self.expect_argc(name, args, 1, span)?;
            let v = self.lower_expr(&args[0])?;
            let dst_s = match name {
                "asfloat" => Scalar::Float,
                "asint" => Scalar::Int,
                _ => Scalar::Uint,
            };
            let dst_ty = match v.ty {
                Type::Scalar(_) => Type::Scalar(dst_s),
                Type::Vec(_, n) => Type::Vec(dst_s, n),
                Type::Mat(_, r, c) => Type::Mat(dst_s, r, c),
                _ => return Err(HlslError::diag(span, format!("{name} requires a numeric operand"))),
            };
            return Ok(Some(Val::new(v.reg, dst_ty)));
        }

        // Reductions
        if matches!(name, "any" | "all") {
            self.expect_argc(name, args, 1, span)?;
            let v = self.lower_expr(&args[0])?;
            let opc = if name == "any" { op::OR } else { op::AND };
            let r = match v.ty {
                Type::Scalar(_) | Type::Vec(..) => {
                    let n = v.ty.lanes().unwrap();
                    let b = self.convert_val(v, &Type::vec(Scalar::Bool, n), span)?;
                    self.reduce_lanes(b.reg, n, opc)
                }
                Type::Mat(_, rows, cols) => {
                    let mut acc = None;
                    for row in 0..u32::from(rows) {
                        let rv = Val::new(v.reg + row, Type::vec(v.ty.scalar().unwrap(), cols));
                        let b = self.convert_val(rv, &Type::vec(Scalar::Bool, cols), span)?;
                        let rr = self.reduce_lanes(b.reg, cols, opc);
                        acc = Some(match acc {
                            None => rr,
                            Some(prev) => {
                                let d = self.alloc_temp();
                                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(prev, SWIZ_XYZW), Opnd::tmp_src(rr, SWIZ_XYZW)], &[]);
                                d
                            }
                        });
                    }
                    acc.unwrap()
                }
                _ => return Err(HlslError::diag(span, format!("{name} requires a numeric operand"))),
            };
            return Ok(Some(Val::new(r, Type::Scalar(Scalar::Bool))));
        }

        // Matrix transpose & mul
        if name == "transpose" {
            self.expect_argc(name, args, 1, span)?;
            let v = self.lower_expr(&args[0])?;
            let Type::Mat(s, r, c) = v.ty else {
                return Err(HlslError::diag(span, "transpose requires a matrix"));
            };
            let dst = self.alloc_temps(u32::from(c));
            for i in 0..r {
                for j in 0..c {
                    self.code.emit(
                        op::MOV,
                        0,
                        &[Opnd::tmp_dst(dst + u32::from(j), 1 << i), Opnd::tmp_src(v.reg + u32::from(i), swiz_splat(j))],
                        &[],
                    );
                }
            }
            return Ok(Some(Val::new(dst, if c == 1 { Type::vec(s, r) } else { Type::Mat(s, c, r) })));
        }
        if name == "mul" {
            self.expect_argc(name, args, 2, span)?;
            let a = self.lower_expr(&args[0])?;
            let b = self.lower_expr(&args[1])?;
            return Ok(Some(self.lower_mul(a, b, span)?));
        }

        // Simple unary float/int intrinsics
        match name {
            "abs" => {
                self.expect_argc(name, args, 1, span)?;
                let v = self.lower_expr(&args[0])?;
                let (s, n) = self.expect_num_sv(&v.ty, name, span)?;
                let d = self.alloc_temp();
                let m = mask_for(n);
                match s {
                    Scalar::Float => self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_mod(v.reg, SWIZ_XYZW, Mod::Abs)], &[]),
                    Scalar::Int => {
                        let neg = self.alloc_temp();
                        self.code.emit(op::INEG, 0, &[Opnd::tmp_dst(neg, m), Opnd::tmp_src(v.reg, SWIZ_XYZW)], &[]);
                        self.code.emit(op::IMAX, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::tmp_src(neg, SWIZ_XYZW)], &[]);
                    }
                    Scalar::Uint | Scalar::Bool => {
                        let uv = self.convert_val(v, &Type::vec(Scalar::Uint, n), span)?;
                        return Ok(Some(uv));
                    }
                }
                return Ok(Some(Val::new(d, v.ty)));
            }
            "saturate" => {
                self.expect_argc(name, args, 1, span)?;
                let v = self.lower_expr(&args[0])?;
                let (fv, n) = self.as_float_sv(v, span)?;
                let d = self.alloc_temp();
                self.code.emit(op::MOV, op::SAT, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "floor" | "ceil" | "round" | "trunc" | "frac" | "sqrt" | "rsqrt" | "rcp" | "exp2" | "log2"
            | "ddx" | "ddy" | "ddx_coarse" | "ddy_coarse" | "ddx_fine" | "ddy_fine" => {
                self.expect_argc(name, args, 1, span)?;
                if matches!(name, "ddx" | "ddy" | "ddx_coarse" | "ddy_coarse" | "ddx_fine" | "ddy_fine")
                    && self.profile.stage != Stage::Pixel
                {
                    return Err(HlslError::diag(span, format!("{name} requires a pixel shader")));
                }
                let v = self.lower_expr(&args[0])?;
                let (fv, n) = self.as_float_sv(v, span)?;
                let opc = match name {
                    "floor" => op::ROUND_NI,
                    "ceil" => op::ROUND_PI,
                    "round" => op::ROUND_NE,
                    "trunc" => op::ROUND_Z,
                    "frac" => op::FRC,
                    "sqrt" => op::SQRT,
                    "rsqrt" => op::RSQ,
                    "rcp" => op::RCP,
                    "exp2" => op::EXP,
                    "log2" => op::LOG,
                    "ddx" => op::DDX,
                    "ddy" => op::DDY,
                    "ddx_coarse" => op::DERIV_RTX_COARSE,
                    "ddy_coarse" => op::DERIV_RTY_COARSE,
                    "ddx_fine" => op::DERIV_RTX_FINE,
                    _ => op::DERIV_RTY_FINE,
                };
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "exp" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let k = self.imm_f32(std::f32::consts::LOG2_E);
                let t = self.emit_fbin(op::MUL, fv.reg, k, n);
                let d = self.emit_fun(op::EXP, t, n);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "log" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let t = self.emit_fun(op::LOG, fv.reg, n);
                let k = self.imm_f32(std::f32::consts::LN_2);
                let d = self.emit_fbin(op::MUL, t, k, n);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "log10" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let t = self.emit_fun(op::LOG, fv.reg, n);
                let k = self.imm_f32(std::f32::consts::LOG10_2);
                let d = self.emit_fbin(op::MUL, t, k, n);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "sin" | "cos" | "tan" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let m = mask_for(n);
                match name {
                    "sin" => {
                        let d = self.alloc_temp();
                        self.code.emit(op::SINCOS, 0, &[Opnd::tmp_dst(d, m), Opnd::null(), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                        return Ok(Some(Val::new(d, fv.ty)));
                    }
                    "cos" => {
                        let d = self.alloc_temp();
                        self.code.emit(op::SINCOS, 0, &[Opnd::null(), Opnd::tmp_dst(d, m), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                        return Ok(Some(Val::new(d, fv.ty)));
                    }
                    _ => {
                        let s = self.alloc_temp();
                        let c = self.alloc_temp();
                        self.code.emit(op::SINCOS, 0, &[Opnd::tmp_dst(s, m), Opnd::tmp_dst(c, m), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                        let d = self.emit_fbin(op::DIV, s, c, n);
                        return Ok(Some(Val::new(d, fv.ty)));
                    }
                }
            }
            "sinh" | "cosh" | "tanh" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let k = self.imm_f32(std::f32::consts::LOG2_E);
                let pk = self.emit_fbin(op::MUL, fv.reg, k, n);
                let ep = self.emit_fun(op::EXP, pk, n);
                let neg = self.emit_fneg(fv.reg, n);
                let nk = self.emit_fbin(op::MUL, neg, k, n);
                let em = self.emit_fun(op::EXP, nk, n);
                let half = self.imm_f32(0.5);
                let sum = self.emit_fbin(op::ADD, ep, em, n);
                let diff = self.emit_fsub(ep, em, n);
                let d = match name {
                    "sinh" => self.emit_fbin(op::MUL, diff, half, n),
                    "cosh" => self.emit_fbin(op::MUL, sum, half, n),
                    _ => self.emit_fbin(op::DIV, diff, sum, n),
                };
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "asin" | "acos" | "atan" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let d = match name {
                    "atan" => self.emit_atan(fv.reg, n),
                    "asin" => {
                        let x2 = self.emit_fbin(op::MUL, fv.reg, fv.reg, n);
                        let one = self.imm_f32(1.0);
                        let zero = self.imm_f32(0.0);
                        let sub = self.emit_fsub(one, x2, n);
                        let omx2 = self.emit_fbin(op::MAX, sub, zero, n);
                        let denom = self.emit_fun(op::SQRT, omx2, n);
                        self.emit_atan2(fv.reg, denom, n)
                    }
                    _ => {
                        let x2 = self.emit_fbin(op::MUL, fv.reg, fv.reg, n);
                        let one = self.imm_f32(1.0);
                        let zero = self.imm_f32(0.0);
                        let sub = self.emit_fsub(one, x2, n);
                        let omx2 = self.emit_fbin(op::MAX, sub, zero, n);
                        let num = self.emit_fun(op::SQRT, omx2, n);
                        self.emit_atan2(num, fv.reg, n)
                    }
                };
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "atan2" => {
                self.expect_argc(name, args, 2, span)?;
                let (y, x, n) = self.binary_float_sv(args, span)?;
                let d = self.emit_atan2(y.reg, x.reg, n);
                return Ok(Some(Val::new(d, y.ty)));
            }
            "degrees" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let k = self.imm_f32(180.0 / PI);
                let d = self.emit_fbin(op::MUL, fv.reg, k, n);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "radians" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let k = self.imm_f32(PI / 180.0);
                let d = self.emit_fbin(op::MUL, fv.reg, k, n);
                return Ok(Some(Val::new(d, fv.ty)));
            }
            "sign" => {
                self.expect_argc(name, args, 1, span)?;
                let v = self.lower_expr(&args[0])?;
                let (s, n) = self.expect_num_sv(&v.ty, name, span)?;
                let m = mask_for(n);
                let pos = self.alloc_temp();
                let neg = self.alloc_temp();
                match s {
                    Scalar::Float => {
                        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(pos, m), Opnd::imm1(0), Opnd::tmp_src(v.reg, SWIZ_XYZW)], &[]);
                        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(neg, m), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                    }
                    Scalar::Int => {
                        self.code.emit(op::ILT, 0, &[Opnd::tmp_dst(pos, m), Opnd::imm1(0), Opnd::tmp_src(v.reg, SWIZ_XYZW)], &[]);
                        self.code.emit(op::ILT, 0, &[Opnd::tmp_dst(neg, m), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                    }
                    Scalar::Uint | Scalar::Bool => {
                        self.code.emit(op::INE, 0, &[Opnd::tmp_dst(pos, m), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(neg, m), Opnd::imm1(0)], &[]);
                    }
                }
                let t = self.alloc_temp();
                let d = self.alloc_temp();
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(t, m), Opnd::tmp_src(pos, SWIZ_XYZW), Opnd::imm1(1), Opnd::imm1(0)], &[]);
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(neg, SWIZ_XYZW), Opnd::imm1(u32::MAX), Opnd::tmp_src(t, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, Type::vec(Scalar::Int, n))));
            }
            "isnan" | "isinf" | "isfinite" => {
                self.expect_argc(name, args, 1, span)?;
                let (fv, n) = self.lower_float_sv(&args[0], span)?;
                let m = mask_for(n);
                let d = self.alloc_temp();
                match name {
                    "isnan" => self.code.emit(op::NE, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(fv.reg, SWIZ_XYZW), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]),
                    "isinf" => self.code.emit(op::EQ, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_mod(fv.reg, SWIZ_XYZW, Mod::Abs), Opnd::imm1(f32::INFINITY.to_bits())], &[]),
                    _ => self.code.emit(op::LT, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_mod(fv.reg, SWIZ_XYZW, Mod::Abs), Opnd::imm1(f32::INFINITY.to_bits())], &[]),
                }
                return Ok(Some(Val::new(d, Type::vec(Scalar::Bool, n))));
            }
            "f32tof16" | "f16tof32" => {
                self.expect_argc(name, args, 1, span)?;
                let v = self.lower_expr(&args[0])?;
                let (_, n) = self.expect_num_sv(&v.ty, name, span)?;
                let d = self.alloc_temp();
                if name == "f32tof16" {
                    let fv = self.convert_val(v, &Type::vec(Scalar::Float, n), span)?;
                    self.code.emit(op::F32TOF16, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(fv.reg, SWIZ_XYZW)], &[]);
                    return Ok(Some(Val::new(d, Type::vec(Scalar::Uint, n))));
                } else {
                    let uv = self.convert_val(v, &Type::vec(Scalar::Uint, n), span)?;
                    self.code.emit(op::F16TOF32, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(uv.reg, SWIZ_XYZW)], &[]);
                    return Ok(Some(Val::new(d, Type::vec(Scalar::Float, n))));
                }
            }
            "countbits" | "reversebits" | "firstbitlow" | "firstbithigh" => {
                self.expect_argc(name, args, 1, span)?;
                let v = self.lower_expr(&args[0])?;
                let (s, n) = self.expect_num_sv(&v.ty, name, span)?;
                let opc = match name {
                    "countbits" => op::COUNTBITS,
                    "reversebits" => op::BFREV,
                    "firstbitlow" => op::FIRSTBIT_LO,
                    _ if s == Scalar::Int => op::FIRSTBIT_SHI,
                    _ => op::FIRSTBIT_HI,
                };
                let target_s = if name == "firstbithigh" && s == Scalar::Int { Scalar::Int } else { Scalar::Uint };
                let iv = self.convert_val(v, &Type::vec(target_s, n), span)?;
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(iv.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, Type::vec(Scalar::Uint, n))));
            }
            "min" | "max" => {
                self.expect_argc(name, args, 2, span)?;
                let (a, b, s, n) = self.binary_num_sv(args, span)?;
                let opc = match (name == "min", s) {
                    (true, Scalar::Float) => op::MIN,
                    (true, Scalar::Int) => op::IMIN,
                    (true, _) => op::UMIN,
                    (false, Scalar::Float) => op::MAX,
                    (false, Scalar::Int) => op::IMAX,
                    (false, _) => op::UMAX,
                };
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(a.reg, SWIZ_XYZW), Opnd::tmp_src(b.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, a.ty)));
            }
            "clamp" => {
                self.expect_argc(name, args, 3, span)?;
                let (x, lo, hi, s, n) = self.ternary_num_sv(args, span)?;
                let (min_op, max_op) = match s {
                    Scalar::Float => (op::MIN, op::MAX),
                    Scalar::Int => (op::IMIN, op::IMAX),
                    _ => (op::UMIN, op::UMAX),
                };
                let t = self.alloc_temp();
                let d = self.alloc_temp();
                let m = mask_for(n);
                self.code.emit(max_op, 0, &[Opnd::tmp_dst(t, m), Opnd::tmp_src(x.reg, SWIZ_XYZW), Opnd::tmp_src(lo.reg, SWIZ_XYZW)], &[]);
                self.code.emit(min_op, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(t, SWIZ_XYZW), Opnd::tmp_src(hi.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "lerp" => {
                self.expect_argc(name, args, 3, span)?;
                let (a, b, t, n) = self.ternary_float_sv(args, span)?;
                let diff = self.emit_fsub(b.reg, a.reg, n);
                let d = self.alloc_temp();
                self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(t.reg, SWIZ_XYZW), Opnd::tmp_src(diff, SWIZ_XYZW), Opnd::tmp_src(a.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, a.ty)));
            }
            "mad" => {
                self.expect_argc(name, args, 3, span)?;
                let (a, b, c, s, n) = self.ternary_num_sv(args, span)?;
                let opc = match s {
                    Scalar::Float => op::MAD,
                    Scalar::Int => op::IMAD,
                    _ => op::UMAD,
                };
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(a.reg, SWIZ_XYZW), Opnd::tmp_src(b.reg, SWIZ_XYZW), Opnd::tmp_src(c.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, a.ty)));
            }
            "pow" => {
                self.expect_argc(name, args, 2, span)?;
                let (x, y, n) = self.binary_float_sv(args, span)?;
                let lg = self.emit_fun(op::LOG, x.reg, n);
                let p = self.emit_fbin(op::MUL, lg, y.reg, n);
                let d = self.emit_fun(op::EXP, p, n);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "ldexp" => {
                self.expect_argc(name, args, 2, span)?;
                let (x, e, n) = self.binary_float_sv(args, span)?;
                let p = self.emit_fun(op::EXP, e.reg, n);
                let d = self.emit_fbin(op::MUL, x.reg, p, n);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "fmod" => {
                self.expect_argc(name, args, 2, span)?;
                let (x, y, n) = self.binary_float_sv(args, span)?;
                let div = self.emit_fbin(op::DIV, x.reg, y.reg, n);
                let q = self.emit_fun(op::ROUND_Z, div, n);
                let qy = self.emit_fbin(op::MUL, q, y.reg, n);
                let d = self.emit_fsub(x.reg, qy, n);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "step" => {
                self.expect_argc(name, args, 2, span)?;
                let (y, x, n) = self.binary_float_sv(args, span)?;
                let m = mask_for(n);
                let cmp = self.alloc_temp();
                let d = self.alloc_temp();
                self.code.emit(op::GE, 0, &[Opnd::tmp_dst(cmp, m), Opnd::tmp_src(x.reg, SWIZ_XYZW), Opnd::tmp_src(y.reg, SWIZ_XYZW)], &[]);
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(cmp, SWIZ_XYZW), Opnd::imm1(1.0f32.to_bits()), Opnd::imm1(0)], &[]);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "smoothstep" => {
                self.expect_argc(name, args, 3, span)?;
                let (lo, hi, x, n) = self.ternary_float_sv(args, span)?;
                let num = self.emit_fsub(x.reg, lo.reg, n);
                let den = self.emit_fsub(hi.reg, lo.reg, n);
                let t = self.alloc_temp();
                self.code.emit(op::DIV, op::SAT, &[Opnd::tmp_dst(t, mask_for(n)), Opnd::tmp_src(num, SWIZ_XYZW), Opnd::tmp_src(den, SWIZ_XYZW)], &[]);
                let t2 = self.emit_fbin(op::MUL, t, t, n);
                let two = self.imm_f32(2.0);
                let three = self.imm_f32(3.0);
                let two_t = self.emit_fbin(op::MUL, two, t, n);
                let three_m = self.emit_fsub(three, two_t, n);
                let d = self.emit_fbin(op::MUL, t2, three_m, n);
                return Ok(Some(Val::new(d, x.ty)));
            }
            "dot" => {
                self.expect_argc(name, args, 2, span)?;
                let (a, b, s, n) = self.binary_num_sv(args, span)?;
                let d = self.emit_dot(a.reg, b.reg, s, n);
                return Ok(Some(Val::new(d, Type::Scalar(s))));
            }
            "length" => {
                self.expect_argc(name, args, 1, span)?;
                let (v, n) = self.lower_float_sv(&args[0], span)?;
                let dd = self.emit_dot(v.reg, v.reg, Scalar::Float, n);
                let d = self.emit_fun(op::SQRT, dd, 1);
                return Ok(Some(Val::new(d, Type::Scalar(Scalar::Float))));
            }
            "distance" => {
                self.expect_argc(name, args, 2, span)?;
                let (a, b, n) = self.binary_float_sv(args, span)?;
                let diff = self.emit_fsub(a.reg, b.reg, n);
                let dd = self.emit_dot(diff, diff, Scalar::Float, n);
                let d = self.emit_fun(op::SQRT, dd, 1);
                return Ok(Some(Val::new(d, Type::Scalar(Scalar::Float))));
            }
            "normalize" => {
                self.expect_argc(name, args, 1, span)?;
                let (v, n) = self.lower_float_sv(&args[0], span)?;
                let dd = self.emit_dot(v.reg, v.reg, Scalar::Float, n);
                let inv = self.emit_fun(op::RSQ, dd, 1);
                let d = self.alloc_temp();
                self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(v.reg, SWIZ_XYZW), Opnd::tmp_src(inv, [0; 4])], &[]);
                return Ok(Some(Val::new(d, v.ty)));
            }
            "cross" => {
                self.expect_argc(name, args, 2, span)?;
                let a = self.lower_as(&args[0], &Type::Vec(Scalar::Float, 3), span)?;
                let b = self.lower_as(&args[1], &Type::Vec(Scalar::Float, 3), span)?;
                let t = self.alloc_temp();
                let d = self.alloc_temp();
                self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(t, 7), Opnd::tmp_src(a.reg, [1, 2, 0, 0]), Opnd::tmp_src(b.reg, [2, 0, 1, 0])], &[]);
                self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(d, 7), Opnd::tmp_mod(a.reg, [2, 0, 1, 0], Mod::Neg), Opnd::tmp_src(b.reg, [1, 2, 0, 0]), Opnd::tmp_src(t, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, Type::Vec(Scalar::Float, 3))));
            }
            "reflect" => {
                self.expect_argc(name, args, 2, span)?;
                let (i, nrm, n) = self.binary_float_sv(args, span)?;
                let dd = self.emit_dot(nrm.reg, i.reg, Scalar::Float, n);
                let m2 = self.imm_f32(-2.0);
                let k = self.emit_fbin(op::MUL, m2, dd, 1);
                let d = self.alloc_temp();
                self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(nrm.reg, SWIZ_XYZW), Opnd::tmp_src(k, [0; 4]), Opnd::tmp_src(i.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, i.ty)));
            }
            "refract" => {
                self.expect_argc(name, args, 3, span)?;
                let (i, nrm, n) = self.binary_float_sv(&args[0..2], span)?;
                let eta = self.lower_as(&args[2], &Type::Scalar(Scalar::Float), span)?;
                let ndoti = self.emit_dot(nrm.reg, i.reg, Scalar::Float, n);
                let eta2 = self.emit_fbin(op::MUL, eta.reg, eta.reg, 1);
                let one = self.imm_f32(1.0);
                let zero = self.imm_f32(0.0);
                let nd2 = self.emit_fbin(op::MUL, ndoti, ndoti, 1);
                let om = self.emit_fsub(one, nd2, 1);
                let e2om = self.emit_fbin(op::MUL, eta2, om, 1);
                let k = self.emit_fsub(one, e2om, 1);
                let kpos = self.emit_fbin(op::MAX, k, zero, 1);
                let sq = self.emit_fun(op::SQRT, kpos, 1);
                let en = self.emit_fbin(op::MUL, eta.reg, ndoti, 1);
                let c = self.emit_fbin(op::ADD, en, sq, 1);
                let m = mask_for(n);
                let t = self.alloc_temp();
                let r = self.alloc_temp();
                self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(t, m), Opnd::tmp_src(eta.reg, [0; 4]), Opnd::tmp_src(i.reg, SWIZ_XYZW)], &[]);
                self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(r, m), Opnd::tmp_mod(c, [0; 4], Mod::Neg), Opnd::tmp_src(nrm.reg, SWIZ_XYZW), Opnd::tmp_src(t, SWIZ_XYZW)], &[]);
                let neg = self.alloc_temp();
                self.code.emit(op::LT, 0, &[Opnd::tmp_dst(neg, 1), Opnd::tmp_src(k, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                let d = self.alloc_temp();
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(neg, [0; 4]), Opnd::imm1(0), Opnd::tmp_src(r, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, i.ty)));
            }
            "faceforward" => {
                self.expect_argc(name, args, 3, span)?;
                let (nrm, i, ng, n) = self.ternary_float_sv(args, span)?;
                let dd = self.emit_dot(i.reg, ng.reg, Scalar::Float, n);
                let cmp = self.alloc_temp();
                self.code.emit(op::LT, 0, &[Opnd::tmp_dst(cmp, 1), Opnd::tmp_src(dd, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                let d = self.alloc_temp();
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(cmp, [0; 4]), Opnd::tmp_src(nrm.reg, SWIZ_XYZW), Opnd::tmp_mod(nrm.reg, SWIZ_XYZW, Mod::Neg)], &[]);
                return Ok(Some(Val::new(d, nrm.ty)));
            }
            "dst" => {
                self.expect_argc(name, args, 2, span)?;
                let a = self.lower_as(&args[0], &Type::Vec(Scalar::Float, 4), span)?;
                let b = self.lower_as(&args[1], &Type::Vec(Scalar::Float, 4), span)?;
                let d = self.alloc_temp();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1), Opnd::imm1(1.0f32.to_bits())], &[]);
                self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(d, 2), Opnd::tmp_src(a.reg, SWIZ_XYZW), Opnd::tmp_src(b.reg, SWIZ_XYZW)], &[]);
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 4), Opnd::tmp_src(a.reg, SWIZ_XYZW)], &[]);
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 8), Opnd::tmp_src(b.reg, SWIZ_XYZW)], &[]);
                return Ok(Some(Val::new(d, Type::Vec(Scalar::Float, 4))));
            }
            "lit" => {
                self.expect_argc(name, args, 3, span)?;
                let nl = self.lower_as(&args[0], &Type::Scalar(Scalar::Float), span)?;
                let nh = self.lower_as(&args[1], &Type::Scalar(Scalar::Float), span)?;
                let mexp = self.lower_as(&args[2], &Type::Scalar(Scalar::Float), span)?;
                let zero = self.imm_f32(0.0);
                let diff = self.emit_fbin(op::MAX, nl.reg, zero, 1);
                let nhp = self.emit_fbin(op::MAX, nh.reg, zero, 1);
                let lg = self.emit_fun(op::LOG, nhp, 1);
                let lge = self.emit_fbin(op::MUL, lg, mexp.reg, 1);
                let p = self.emit_fun(op::EXP, lge, 1);
                let nl_pos = self.alloc_temp();
                self.code.emit(op::LT, 0, &[Opnd::tmp_dst(nl_pos, 1), Opnd::imm1(0), Opnd::tmp_src(nl.reg, SWIZ_XYZW)], &[]);
                let spec = self.alloc_temp();
                self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(spec, 1), Opnd::tmp_src(nl_pos, SWIZ_XYZW), Opnd::tmp_src(p, SWIZ_XYZW), Opnd::imm1(0)], &[]);
                let d = self.alloc_temp();
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 9), Opnd::imm1(1.0f32.to_bits())], &[]);
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 2), Opnd::tmp_src(diff, [0; 4])], &[]);
                self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 4), Opnd::tmp_src(spec, [0; 4])], &[]);
                return Ok(Some(Val::new(d, Type::Vec(Scalar::Float, 4))));
            }
            _ => Ok(None),
        }
    }

    pub(super) fn lower_resource_method(
        &mut self,
        res_idx: usize,
        name: &str,
        args: &[Expr],
        span: &Span,
    ) -> Result<Val, HlslError> {
        let kind = self.resources[res_idx].kind.clone();
        let slot = self.resources[res_idx].slot;
        let stride = self.resources[res_idx].stride;
        self.resources[res_idx].used = true;

        match (&kind, name) {
            // Structured UAV counters
            (ResKind::RwStructuredBuffer { .. }, "IncrementCounter" | "DecrementCounter") => {
                self.expect_argc(name, args, 0, span)?;
                if !matches!(self.profile.stage, Stage::Compute | Stage::Vertex | Stage::Pixel) {
                    return Err(HlslError::unsupported(span, "UAV counter in linked pre-raster stage"));
                }
                self.resources[res_idx].used_counter = true;
                self.resources[res_idx].has_opc = true;
                let opc = if name == "IncrementCounter" { op::IMM_ATOMIC_ALLOC } else { op::IMM_ATOMIC_CONSUME };
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, 1), Opnd::reg_none(REG_UAV, slot)], &[]);
                Ok(Val::new(d, Type::Scalar(Scalar::Uint)))
            }
            (ResKind::AppendStructuredBuffer { elem }, "Append") => {
                self.expect_argc(name, args, 1, span)?;
                if !matches!(self.profile.stage, Stage::Compute | Stage::Vertex | Stage::Pixel) {
                    return Err(HlslError::unsupported(span, "AppendStructuredBuffer in linked pre-raster stage"));
                }
                self.resources[res_idx].used_counter = true;
                let val = self.lower_expr(&args[0])?;
                let val = self.convert_val(val, elem, span)?;
                let idx = self.alloc_temp();
                self.code.emit(op::IMM_ATOMIC_ALLOC, 0, &[Opnd::tmp_dst(idx, 1), Opnd::reg_none(REG_UAV, slot)], &[]);
                self.store_structured_val(slot, idx, 0, val, span)?;
                Ok(Val::void())
            }
            (ResKind::ConsumeStructuredBuffer { elem }, "Consume") => {
                self.expect_argc(name, args, 0, span)?;
                if !matches!(self.profile.stage, Stage::Compute | Stage::Vertex | Stage::Pixel) {
                    return Err(HlslError::unsupported(span, "ConsumeStructuredBuffer in linked pre-raster stage"));
                }
                self.resources[res_idx].used_counter = true;
                let idx = self.alloc_temp();
                self.code.emit(op::IMM_ATOMIC_CONSUME, 0, &[Opnd::tmp_dst(idx, 1), Opnd::reg_none(REG_UAV, slot)], &[]);
                self.load_structured_val(REG_UAV, slot, idx, 0, elem)
            }
            // StructuredBuffer.Load(index)
            (ResKind::StructuredBuffer { elem } | ResKind::RwStructuredBuffer { elem }, "Load") => {
                self.expect_argc(name, args, 1, span)?;
                let idx = self.lower_as(&args[0], &Type::Scalar(Scalar::Int), span)?;
                let rf = if kind.is_uav() { REG_UAV } else { REG_RESOURCE };
                self.load_structured_val(rf, slot, idx.reg, 0, elem)
            }
            // Raw buffers
            (ResKind::ByteAddressBuffer | ResKind::RwByteAddressBuffer, "Load" | "Load2" | "Load3" | "Load4") => {
                self.expect_argc(name, args, 1, span)?;
                let n = match name { "Load" => 1, "Load2" => 2, "Load3" => 3, _ => 4 };
                let addr = self.lower_as(&args[0], &Type::Scalar(Scalar::Uint), span)?;
                let rf = if kind.is_uav() { REG_UAV } else { REG_RESOURCE };
                let d = self.alloc_temp();
                self.code.emit(op::LD_RAW, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(addr.reg, SWIZ_XYZW), Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None)], &[]);
                Ok(Val::new(d, Type::vec(Scalar::Uint, n)))
            }
            (ResKind::RwByteAddressBuffer, "Store" | "Store2" | "Store3" | "Store4") => {
                self.expect_argc(name, args, 2, span)?;
                let n = match name { "Store" => 1, "Store2" => 2, "Store3" => 3, _ => 4 };
                let addr = self.lower_as(&args[0], &Type::Scalar(Scalar::Uint), span)?;
                let val = self.lower_as(&args[1], &Type::vec(Scalar::Uint, n), span)?;
                self.code.emit(op::STORE_RAW, 0, &[Opnd::reg_mask(REG_UAV, slot, mask_for(n)), Opnd::tmp_src(addr.reg, SWIZ_XYZW), Opnd::tmp_src(val.reg, SWIZ_XYZW)], &[]);
                Ok(Val::void())
            }
            (
                ResKind::RwByteAddressBuffer,
                "InterlockedAdd" | "InterlockedAnd" | "InterlockedOr" | "InterlockedXor"
                | "InterlockedMin" | "InterlockedMax" | "InterlockedExchange"
                | "InterlockedCompareStore" | "InterlockedCompareExchange",
            ) => {
                let (min_a, max_a) = match name {
                    "InterlockedExchange" | "InterlockedCompareStore" => (3, 3),
                    "InterlockedCompareExchange" => (4, 4),
                    _ => (2, 3),
                };
                if args.len() < min_a || args.len() > max_a {
                    return Err(HlslError::diag(span, format!("RWByteAddressBuffer.{name} expects {min_a}..={max_a} argument(s)")));
                }
                let addr = self.lower_as(&args[0], &Type::Scalar(Scalar::Uint), span)?;
                self.emit_interlocked(name, Opnd::reg_none(REG_UAV, slot), addr.reg, Scalar::Uint, &args[1..], span)?;
                Ok(Val::void())
            }
            // Typed Buffer / Texture Load
            (ResKind::Buffer { elem, comps } | ResKind::RwBuffer { elem, comps }, "Load") => {
                self.expect_argc(name, args, 1, span)?;
                let idx = self.lower_as(&args[0], &Type::Scalar(Scalar::Int), span)?;
                let (rf, opc) = if kind.is_uav() { (REG_UAV, op::LD_UAV_TYPED) } else { (REG_RESOURCE, op::LD) };
                let d = self.alloc_temp();
                self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(idx.reg, SWIZ_XYZW), Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None)], &[]);
                Ok(Val::new(d, Type::vec(*elem, *comps)))
            }
            (ResKind::Texture2D { elem, comps } | ResKind::Texture2DArray { elem, comps }, "Load") => {
                if !(1..=2).contains(&args.len()) {
                    return Err(HlslError::diag(span, "Load expects 1 or 2 arguments"));
                }
                let array = matches!(kind, ResKind::Texture2DArray { .. });
                let loc = self.lower_as(&args[0], &Type::Vec(Scalar::Int, if array { 4 } else { 3 }), span)?;
                // native_dxbc `ld` reads mip from lane w (.w). Texture2D passes mip in .z.
                let loc_swiz = if array { SWIZ_XYZW } else { [0, 1, 2, 2] };
                let off = if args.len() == 2 { Some(self.eval_const_int2(&args[1])?) } else { None };
                let d = self.alloc_temp();
                let ops = [Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(loc.reg, loc_swiz), Opnd::reg_swiz(REG_RESOURCE, slot, SWIZ_XYZW, Mod::None)];
                self.emit_with_opt_offset(op::LD, 0, off, &ops);
                Ok(Val::new(d, Type::vec(*elem, *comps)))
            }
            (ResKind::RwTexture2D { elem, comps } | ResKind::RwTexture2DArray { elem, comps }, "Load") => {
                self.expect_argc(name, args, 1, span)?;
                let array = matches!(kind, ResKind::RwTexture2DArray { .. });
                let loc = self.lower_as(&args[0], &Type::Vec(Scalar::Int, if array { 3 } else { 2 }), span)?;
                let d = self.alloc_temp();
                self.code.emit(op::LD_UAV_TYPED, 0, &[Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(loc.reg, SWIZ_XYZW), Opnd::reg_swiz(REG_UAV, slot, SWIZ_XYZW, Mod::None)], &[]);
                Ok(Val::new(d, Type::vec(*elem, *comps)))
            }
            // Sampling & Gather
            (
                ResKind::Texture2D { elem, comps }
                | ResKind::Texture2DArray { elem, comps }
                | ResKind::TextureCube { elem, comps },
                "Sample" | "SampleLevel" | "SampleBias" | "SampleGrad"
                | "Gather" | "GatherRed" | "GatherGreen" | "GatherBlue" | "GatherAlpha",
            ) => {
                if *elem != Scalar::Float {
                    return Err(HlslError::unsupported(span, "sampling non-float texture"));
                }
                let (uv_dim, grad_dim, is_cube) = match kind {
                    ResKind::Texture2D { .. } => (2u8, 2u8, false),
                    ResKind::Texture2DArray { .. } => (3u8, 2u8, false),
                    _ => (3u8, 3u8, true),
                };
                if args.len() < 2 {
                    return Err(HlslError::diag(span, format!("{name} requires sampler and coordinate")));
                }
                let sam_slot = self.expect_sampler_arg(&args[0], false)?;
                let uv = self.lower_as(&args[1], &Type::Vec(Scalar::Float, uv_dim), span)?;
                let d = self.alloc_temp();
                let tex_op = Opnd::reg_swiz(REG_RESOURCE, slot, SWIZ_XYZW, Mod::None);
                let sam_op = Opnd::reg_none(REG_SAMPLER, sam_slot);
                match name {
                    "Sample" => {
                        if args.len() > 3 {
                            return Err(HlslError::unsupported(span, "Sample with clamp/status argument"));
                        }
                        if self.profile.stage != Stage::Pixel {
                            return Err(HlslError::unsupported(span, "Sample with implicit LOD outside pixel shader"));
                        }
                        let off = if args.len() == 3 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube.Sample does not accept offset")); }
                            Some(self.eval_const_int2(&args[2])?)
                        } else { None };
                        self.emit_with_opt_offset(op::SAMPLE, 0, off, &[Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_op]);
                        Ok(Val::new(d, Type::vec(*elem, *comps)))
                    }
                    "SampleLevel" | "SampleBias" => {
                        if !(3..=4).contains(&args.len()) {
                            return Err(HlslError::diag(span, format!("{name} expects 3 or 4 arguments")));
                        }
                        if name == "SampleBias" && self.profile.stage != Stage::Pixel {
                            return Err(HlslError::unsupported(span, "SampleBias outside pixel shader"));
                        }
                        let lod = self.lower_as(&args[2], &Type::Scalar(Scalar::Float), span)?;
                        let off = if args.len() == 4 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube does not accept offset")); }
                            Some(self.eval_const_int2(&args[3])?)
                        } else { None };
                        let opc = if name == "SampleLevel" { op::SAMPLE_L } else { op::SAMPLE_B };
                        self.emit_with_opt_offset(opc, 0, off, &[Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_op, Opnd::tmp_src(lod.reg, [0; 4])]);
                        Ok(Val::new(d, Type::vec(*elem, *comps)))
                    }
                    "SampleGrad" => {
                        if !(4..=5).contains(&args.len()) {
                            return Err(HlslError::diag(span, "SampleGrad expects 4 or 5 arguments"));
                        }
                        let ddx = self.lower_as(&args[2], &Type::Vec(Scalar::Float, grad_dim), span)?;
                        let ddy = self.lower_as(&args[3], &Type::Vec(Scalar::Float, grad_dim), span)?;
                        let off = if args.len() == 5 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube does not accept offset")); }
                            Some(self.eval_const_int2(&args[4])?)
                        } else { None };
                        self.emit_with_opt_offset(op::SAMPLE_D, 0, off, &[Opnd::tmp_dst(d, mask_for(*comps)), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_op, Opnd::tmp_src(ddx.reg, SWIZ_XYZW), Opnd::tmp_src(ddy.reg, SWIZ_XYZW)]);
                        Ok(Val::new(d, Type::vec(*elem, *comps)))
                    }
                    _ => {
                        let ch = match name {
                            "GatherGreen" => 1,
                            "GatherBlue" => 2,
                            "GatherAlpha" => 3,
                            _ => 0,
                        };
                        if args.len() > 3 {
                            return Err(HlslError::unsupported(span, format!("{name} with >3 arguments")));
                        }
                        let sam_ch = Opnd::reg_sel1(REG_SAMPLER, sam_slot, ch);
                        if args.len() == 3 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube.Gather does not accept offset")); }
                            if let Ok(off) = self.eval_const_int2(&args[2]) {
                                self.emit_with_opt_offset(op::GATHER4, 0, Some(off), &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_ch]);
                            } else {
                                let off_v = self.lower_as(&args[2], &Type::Vec(Scalar::Int, 2), span)?;
                                self.code.emit(op::GATHER4_PO, 0, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), Opnd::tmp_src(off_v.reg, SWIZ_XYZW), tex_op, sam_ch], &[]);
                            }
                        } else {
                            self.code.emit(op::GATHER4, 0, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_ch], &[]);
                        }
                        Ok(Val::new(d, Type::Vec(*elem, 4)))
                    }
                }
            }
            (
                ResKind::Texture2D { elem, .. }
                | ResKind::Texture2DArray { elem, .. }
                | ResKind::TextureCube { elem, .. },
                "SampleCmp" | "SampleCmpLevelZero" | "GatherCmp" | "GatherCmpRed",
            ) => {
                if *elem != Scalar::Float {
                    return Err(HlslError::unsupported(span, "comparison sampling non-float texture"));
                }
                let (uv_dim, is_cube) = match kind {
                    ResKind::Texture2D { .. } => (2u8, false),
                    _ => (3u8, matches!(kind, ResKind::TextureCube { .. })),
                };
                if !(3..=4).contains(&args.len()) {
                    return Err(HlslError::diag(span, format!("{name} expects 3 or 4 arguments")));
                }
                if name == "SampleCmp" && self.profile.stage != Stage::Pixel {
                    return Err(HlslError::unsupported(span, "SampleCmp with implicit LOD outside pixel shader"));
                }
                let sam_slot = self.expect_sampler_arg(&args[0], true)?;
                let uv = self.lower_as(&args[1], &Type::Vec(Scalar::Float, uv_dim), span)?;
                let cmp = self.lower_as(&args[2], &Type::Scalar(Scalar::Float), span)?;
                let d = self.alloc_temp();
                let tex_op = Opnd::reg_swiz(REG_RESOURCE, slot, SWIZ_XYZW, Mod::None);
                let cmp_op = Opnd::tmp_src(cmp.reg, [0; 4]);
                match name {
                    "SampleCmp" | "SampleCmpLevelZero" => {
                        let off = if args.len() == 4 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube does not accept offset")); }
                            Some(self.eval_const_int2(&args[3])?)
                        } else {
                            None
                        };
                        let opc = if name == "SampleCmp" { op::SAMPLE_C } else { op::SAMPLE_C_LZ };
                        let sam_op = Opnd::reg_none(REG_SAMPLER, sam_slot);
                        self.emit_with_opt_offset(opc, 0, off, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_op, cmp_op]);
                        Ok(Val::new(d, Type::Scalar(Scalar::Float)))
                    }
                    _ => {
                        let sam_ch = Opnd::reg_sel1(REG_SAMPLER, sam_slot, 0);
                        if args.len() == 4 {
                            if is_cube { return Err(HlslError::diag(span, "TextureCube.GatherCmp does not accept offset")); }
                            if let Ok(off) = self.eval_const_int2(&args[3]) {
                                self.emit_with_opt_offset(op::GATHER4_C, 0, Some(off), &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_ch, cmp_op]);
                            } else {
                                let off_v = self.lower_as(&args[3], &Type::Vec(Scalar::Int, 2), span)?;
                                self.code.emit(op::GATHER4_PO_C, 0, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), Opnd::tmp_src(off_v.reg, SWIZ_XYZW), tex_op, sam_ch, cmp_op], &[]);
                            }
                        } else {
                            self.code.emit(op::GATHER4_C, 0, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(uv.reg, SWIZ_XYZW), tex_op, sam_ch, cmp_op], &[]);
                        }
                        Ok(Val::new(d, Type::Vec(Scalar::Float, 4)))
                    }
                }
            }
            (_, "GatherCmpGreen" | "GatherCmpBlue" | "GatherCmpAlpha" | "CalculateLevelOfDetail" | "CalculateLevelOfDetailUnclamped") => {
                Err(HlslError::unsupported(span, format!("resource method '{name}'")))
            }
            // GetDimensions
            (_, "GetDimensions") => {
                self.lower_get_dimensions(&kind, slot, stride, args, span)?;
                Ok(Val::void())
            }
            _ => Err(HlslError::unsupported(span, format!("method '{name}' on resource"))),
        }
    }

    fn lower_get_dimensions(
        &mut self,
        kind: &ResKind,
        slot: u32,
        stride: u32,
        args: &[Expr],
        span: &Span,
    ) -> Result<(), HlslError> {
        let rf = if kind.is_uav() { REG_UAV } else { REG_RESOURCE };
        let h = Opnd::reg_swiz(rf, slot, SWIZ_XYZW, Mod::None);
        let write_out = |this: &mut Self, expr: &Expr, src_reg: u32, lane: u8, s: Scalar| -> Result<(), HlslError> {
            let p = this.lower_place(expr)?;
            let tmp = this.alloc_temp();
            this.code.emit(op::MOV, 0, &[Opnd::tmp_dst(tmp, 1), Opnd::tmp_src(src_reg, swiz_splat(lane))], &[]);
            this.store_place(&p, Val::new(tmp, Type::Scalar(s)), span)
        };
        match kind {
            ResKind::StructuredBuffer { .. }
            | ResKind::RwStructuredBuffer { .. }
            | ResKind::AppendStructuredBuffer { .. }
            | ResKind::ConsumeStructuredBuffer { .. } => {
                self.expect_argc("GetDimensions", args, 2, span)?;
                let d = self.alloc_temp();
                self.code.emit(op::BUFINFO, 0, &[Opnd::tmp_dst(d, 1), h], &[]);
                write_out(self, &args[0], d, 0, Scalar::Uint)?;
                let sr = self.imm_u32(stride);
                write_out(self, &args[1], sr, 0, Scalar::Uint)
            }
            ResKind::ByteAddressBuffer
            | ResKind::RwByteAddressBuffer
            | ResKind::Buffer { .. }
            | ResKind::RwBuffer { .. } => {
                self.expect_argc("GetDimensions", args, 1, span)?;
                let d = self.alloc_temp();
                self.code.emit(op::BUFINFO, 0, &[Opnd::tmp_dst(d, 1), h], &[]);
                write_out(self, &args[0], d, 0, Scalar::Uint)
            }
            ResKind::Texture2D { .. } | ResKind::RwTexture2D { .. } | ResKind::TextureCube { .. } => {
                let (mip_r, out_args, has_mips) = match args.len() {
                    2 => (self.imm_u32(0), &args[0..2], false),
                    4 if !kind.is_uav() => (
                        self.lower_as(&args[0], &Type::Scalar(Scalar::Uint), span)?.reg,
                        &args[1..4],
                        true,
                    ),
                    _ => return Err(HlslError::diag(span, "invalid GetDimensions argument count")),
                };
                let d = self.alloc_temp();
                self.code.emit(op::RESINFO, 2 << 11, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(mip_r, SWIZ_XYZW), h], &[]);
                write_out(self, &out_args[0], d, 0, Scalar::Uint)?;
                write_out(self, &out_args[1], d, 1, Scalar::Uint)?;
                if has_mips {
                    write_out(self, &out_args[2], d, 3, Scalar::Uint)?;
                }
                Ok(())
            }
            ResKind::Texture2DArray { .. } | ResKind::RwTexture2DArray { .. } => {
                let (mip_r, out_args, has_mips) = match args.len() {
                    3 => (self.imm_u32(0), &args[0..3], false),
                    5 if !kind.is_uav() => (
                        self.lower_as(&args[0], &Type::Scalar(Scalar::Uint), span)?.reg,
                        &args[1..5],
                        true,
                    ),
                    _ => return Err(HlslError::diag(span, "invalid GetDimensions argument count")),
                };
                let d = self.alloc_temp();
                self.code.emit(op::RESINFO, 2 << 11, &[Opnd::tmp_dst(d, 15), Opnd::tmp_src(mip_r, SWIZ_XYZW), h], &[]);
                write_out(self, &out_args[0], d, 0, Scalar::Uint)?;
                write_out(self, &out_args[1], d, 1, Scalar::Uint)?;
                write_out(self, &out_args[2], d, 2, Scalar::Uint)?;
                if has_mips {
                    write_out(self, &out_args[3], d, 3, Scalar::Uint)?;
                }
                Ok(())
            }
            ResKind::Sampler | ResKind::SamplerComparison => Err(HlslError::diag(span, "Sampler has no GetDimensions")),
            ResKind::Stream { .. } | ResKind::InputPatch { .. } | ResKind::OutputPatch { .. } => {
                Err(HlslError::diag(span, "GetDimensions is not valid on stream or patch"))
            }
        }
    }

    fn emit_interlocked(
        &mut self,
        name: &str,
        handle: Opnd,
        coord_r: u32,
        s: Scalar,
        rest: &[Expr],
        span: &Span,
    ) -> Result<(), HlslError> {
        let is_cmp = matches!(name, "InterlockedCompareStore" | "InterlockedCompareExchange");
        let (cmp_expr, val_expr, orig_expr) = if is_cmp {
            (Some(&rest[0]), &rest[1], rest.get(2))
        } else {
            (None, &rest[0], rest.get(1))
        };
        let cmp_v = match cmp_expr {
            Some(e) => Some(self.lower_as(e, &Type::Scalar(s), span)?),
            None => None,
        };
        let val_v = self.lower_as(val_expr, &Type::Scalar(s), span)?;
        let signed = s == Scalar::Int;
        let orig = match orig_expr {
            Some(e) => Some(self.lower_place(e)?),
            None => None,
        };
        let opc = match (name, orig.is_some(), signed) {
            ("InterlockedAnd", false, _) => op::ATOMIC_AND,
            ("InterlockedOr", false, _) => op::ATOMIC_OR,
            ("InterlockedXor", false, _) => op::ATOMIC_XOR,
            ("InterlockedCompareStore", false, _) => op::ATOMIC_CMP_STORE,
            ("InterlockedAdd", false, _) => op::ATOMIC_IADD,
            ("InterlockedMax", false, true) => op::ATOMIC_IMAX,
            ("InterlockedMin", false, true) => op::ATOMIC_IMIN,
            ("InterlockedMax", false, false) => op::ATOMIC_UMAX,
            ("InterlockedMin", false, false) => op::ATOMIC_UMIN,
            ("InterlockedAdd", true, _) => op::IMM_ATOMIC_IADD,
            ("InterlockedAnd", true, _) => op::IMM_ATOMIC_AND,
            ("InterlockedOr", true, _) => op::IMM_ATOMIC_OR,
            ("InterlockedXor", true, _) => op::IMM_ATOMIC_XOR,
            ("InterlockedExchange", true, _) => op::IMM_ATOMIC_EXCH,
            ("InterlockedCompareExchange", true, _) => op::IMM_ATOMIC_CMP_EXCH,
            ("InterlockedMax", true, true) => op::IMM_ATOMIC_IMAX,
            ("InterlockedMin", true, true) => op::IMM_ATOMIC_IMIN,
            ("InterlockedMax", true, false) => op::IMM_ATOMIC_UMAX,
            ("InterlockedMin", true, false) => op::IMM_ATOMIC_UMIN,
            _ => unreachable!(),
        };
        let mut ops = Vec::with_capacity(5);
        let orig_r = if orig.is_some() {
            let r = self.alloc_temp();
            ops.push(Opnd::tmp_dst(r, 1));
            Some(r)
        } else {
            None
        };
        ops.push(handle);
        ops.push(Opnd::tmp_src(coord_r, SWIZ_XYZW));
        if let Some(cv) = cmp_v {
            ops.push(Opnd::tmp_src(cv.reg, SWIZ_XYZW));
        }
        ops.push(Opnd::tmp_src(val_v.reg, SWIZ_XYZW));
        self.code.emit(opc, 0, &ops, &[]);
        if let (Some(pl), Some(r)) = (orig, orig_r) {
            self.store_place(&pl, Val::new(r, Type::Scalar(s)), span)?;
        }
        Ok(())
    }

    fn emit_with_opt_offset(&mut self, opc: u32, flags: u32, off: Option<[i32; 2]>, ops: &[Opnd]) {
        if let Some([x, y]) = off {
            self.code.emit_ext_offset(opc, flags, [x, y, 0], ops);
        } else {
            self.code.emit(opc, flags, ops, &[]);
        }
    }

    fn expect_sampler_arg(&mut self, expr: &Expr, comparison: bool) -> Result<u32, HlslError> {
        let p = self.lower_place(expr)?;
        if let Place::Resource(idx) = p {
            let ok = if comparison {
                matches!(self.resources[idx].kind, ResKind::SamplerComparison)
            } else {
                matches!(self.resources[idx].kind, ResKind::Sampler)
            };
            if ok {
                self.resources[idx].used = true;
                return Ok(self.resources[idx].slot);
            }
        }
        Err(HlslError::diag(
            &expr.span,
            if comparison { "expected SamplerComparisonState argument" } else { "expected SamplerState argument" },
        ))
    }

    fn lower_mul(&mut self, a: Val, b: Val, span: &Span) -> Result<Val, HlslError> {
        let (Some(sa), Some(sb)) = (a.ty.scalar(), b.ty.scalar()) else {
            return Err(HlslError::diag(span, "mul requires numeric operands"));
        };
        let s = TypeEnv::promote_scalar(sa, sb);
        match (&a.ty, &b.ty) {
            (Type::Scalar(_), _) | (_, Type::Scalar(_)) => self.lower_bin_vals(super::ast::BinOp::Mul, a, b, span),
            (Type::Vec(_, na), Type::Vec(_, nb)) if na == nb => {
                let n = *na;
                let a = self.convert_val(a, &Type::vec(s, n), span)?;
                let b = self.convert_val(b, &Type::vec(s, n), span)?;
                let d = self.emit_dot(a.reg, b.reg, s, n);
                Ok(Val::new(d, Type::Scalar(s)))
            }
            (Type::Mat(_, r, c), Type::Vec(_, n)) if c == n => {
                let (r, c) = (*r, *c);
                let a = self.convert_val(a, &Type::Mat(s, r, c), span)?;
                let b = self.convert_val(b, &Type::vec(s, c), span)?;
                let d = self.alloc_temp();
                for i in 0..r {
                    let dp = self.emit_dot(a.reg + u32::from(i), b.reg, s, c);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1 << i), Opnd::tmp_src(dp, [0; 4])], &[]);
                }
                Ok(Val::new(d, Type::vec(s, r)))
            }
            (Type::Vec(_, n), Type::Mat(_, r, c)) if n == r => {
                let (r, c) = (*r, *c);
                let a = self.convert_val(a, &Type::vec(s, r), span)?;
                let b = self.convert_val(b, &Type::Mat(s, r, c), span)?;
                let d = self.vec_mat_row(a.reg, b.reg, r, c, s);
                Ok(Val::new(d, Type::vec(s, c)))
            }
            (Type::Mat(_, r, k1), Type::Mat(_, k2, c)) if k1 == k2 => {
                let (r, k, c) = (*r, *k1, *c);
                let a = self.convert_val(a, &Type::Mat(s, r, k), span)?;
                let b = self.convert_val(b, &Type::Mat(s, k, c), span)?;
                let dst = self.alloc_temps(u32::from(r));
                for i in 0..r {
                    let row = self.vec_mat_row(a.reg + u32::from(i), b.reg, k, c, s);
                    self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(dst + u32::from(i), mask_for(c)), Opnd::tmp_src(row, SWIZ_XYZW)], &[]);
                }
                Ok(Val::new(dst, Type::Mat(s, r, c)))
            }
            _ => Err(HlslError::diag(span, "incompatible dimensions for mul()")),
        }
    }

    fn vec_mat_row(&mut self, v_reg: u32, m_reg: u32, r: u8, c: u8, s: Scalar) -> u32 {
        let m = mask_for(c);
        let acc = self.alloc_temp();
        if s == Scalar::Float {
            self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(acc, m), Opnd::tmp_src(v_reg, [0; 4]), Opnd::tmp_src(m_reg, SWIZ_XYZW)], &[]);
            for i in 1..r {
                self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(acc, m), Opnd::tmp_src(v_reg, swiz_splat(i)), Opnd::tmp_src(m_reg + u32::from(i), SWIZ_XYZW), Opnd::tmp_src(acc, SWIZ_XYZW)], &[]);
            }
        } else {
            let mad = if s == Scalar::Int { op::IMAD } else { op::UMAD };
            self.code.emit(op::IMUL, 0, &[Opnd::null(), Opnd::tmp_dst(acc, m), Opnd::tmp_src(v_reg, [0; 4]), Opnd::tmp_src(m_reg, SWIZ_XYZW)], &[]);
            for i in 1..r {
                self.code.emit(mad, 0, &[Opnd::tmp_dst(acc, m), Opnd::tmp_src(v_reg, swiz_splat(i)), Opnd::tmp_src(m_reg + u32::from(i), SWIZ_XYZW), Opnd::tmp_src(acc, SWIZ_XYZW)], &[]);
            }
        }
        acc
    }

    pub(super) fn emit_dot(&mut self, a: u32, b: u32, s: Scalar, n: u8) -> u32 {
        let d = self.alloc_temp();
        if s == Scalar::Float {
            match n {
                1 => self.code.emit(op::MUL, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
                2 => self.code.emit(op::DP2, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
                3 => self.code.emit(op::DP3, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
                _ => self.code.emit(op::DP4, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]),
            }
        } else {
            let p = self.alloc_temp();
            self.code.emit(op::IMUL, 0, &[Opnd::null(), Opnd::tmp_dst(p, mask_for(n)), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
            let sum = self.reduce_lanes(p, n, op::IADD);
            self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, 1), Opnd::tmp_src(sum, SWIZ_XYZW)], &[]);
        }
        d
    }

    pub(super) fn reduce_lanes(&mut self, src: u32, n: u8, opc: u32) -> u32 {
        if n <= 1 {
            return src;
        }
        let mut acc = self.alloc_temp();
        self.code.emit(opc, 0, &[Opnd::tmp_dst(acc, 1), Opnd::tmp_src(src, [0; 4]), Opnd::tmp_src(src, [1; 4])], &[]);
        for lane in 2..n {
            let next = self.alloc_temp();
            self.code.emit(opc, 0, &[Opnd::tmp_dst(next, 1), Opnd::tmp_src(acc, [0; 4]), Opnd::tmp_src(src, swiz_splat(lane))], &[]);
            acc = next;
        }
        acc
    }

    fn emit_fun(&mut self, opc: u32, a: u32, n: u8) -> u32 {
        let d = self.alloc_temp();
        self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(a, SWIZ_XYZW)], &[]);
        d
    }

    fn emit_fbin(&mut self, opc: u32, a: u32, b: u32, n: u8) -> u32 {
        let d = self.alloc_temp();
        self.code.emit(opc, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_src(b, SWIZ_XYZW)], &[]);
        d
    }

    fn emit_fsub(&mut self, a: u32, b: u32, n: u8) -> u32 {
        let d = self.alloc_temp();
        self.code.emit(op::ADD, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_src(a, SWIZ_XYZW), Opnd::tmp_mod(b, SWIZ_XYZW, Mod::Neg)], &[]);
        d
    }

    fn emit_fneg(&mut self, a: u32, n: u8) -> u32 {
        let d = self.alloc_temp();
        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(d, mask_for(n)), Opnd::tmp_mod(a, SWIZ_XYZW, Mod::Neg)], &[]);
        d
    }

    /// Minimax polynomial `atan(x)` accurate to ~1e-6 across all finite floats.
    fn emit_atan(&mut self, x: u32, n: u8) -> u32 {
        let m = mask_for(n);
        let ax = self.alloc_temp();
        self.code.emit(op::MOV, 0, &[Opnd::tmp_dst(ax, m), Opnd::tmp_mod(x, SWIZ_XYZW, Mod::Abs)], &[]);
        let gt1 = self.alloc_temp();
        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(gt1, m), Opnd::imm1(1.0f32.to_bits()), Opnd::tmp_src(ax, SWIZ_XYZW)], &[]);
        let inv = self.emit_fun(op::RCP, ax, n);
        let t = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(t, m), Opnd::tmp_src(gt1, SWIZ_XYZW), Opnd::tmp_src(inv, SWIZ_XYZW), Opnd::tmp_src(ax, SWIZ_XYZW)], &[]);
        let t2 = self.emit_fbin(op::MUL, t, t, n);
        // Horner evaluation of odd polynomial on [0, 1]
        let mut p = self.imm_f32(0.0028662257);
        for c in [-0.016165737f32, 0.042909614, -0.07528964, 0.10656264, -0.142089, 0.1999355, -0.33333147, 1.0] {
            let np = self.alloc_temp();
            self.code.emit(op::MAD, 0, &[Opnd::tmp_dst(np, m), Opnd::tmp_src(p, SWIZ_XYZW), Opnd::tmp_src(t2, SWIZ_XYZW), Opnd::imm1(c.to_bits())], &[]);
            p = np;
        }
        let r = self.emit_fbin(op::MUL, p, t, n);
        let hpi = self.imm_f32(PI * 0.5);
        let fold = self.emit_fsub(hpi, r, n);
        let mag = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(mag, m), Opnd::tmp_src(gt1, SWIZ_XYZW), Opnd::tmp_src(fold, SWIZ_XYZW), Opnd::tmp_src(r, SWIZ_XYZW)], &[]);
        let neg = self.alloc_temp();
        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(neg, m), Opnd::tmp_src(x, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        let d = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(neg, SWIZ_XYZW), Opnd::tmp_mod(mag, SWIZ_XYZW, Mod::Neg), Opnd::tmp_src(mag, SWIZ_XYZW)], &[]);
        d
    }

    fn emit_atan2(&mut self, y: u32, x: u32, n: u8) -> u32 {
        let m = mask_for(n);
        let ratio = self.emit_fbin(op::DIV, y, x, n);
        let base = self.emit_atan(ratio, n);
        let x_pos = self.alloc_temp();
        let x_neg = self.alloc_temp();
        let y_ge0 = self.alloc_temp();
        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(x_pos, m), Opnd::imm1(0), Opnd::tmp_src(x, SWIZ_XYZW)], &[]);
        self.code.emit(op::LT, 0, &[Opnd::tmp_dst(x_neg, m), Opnd::tmp_src(x, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        self.code.emit(op::GE, 0, &[Opnd::tmp_dst(y_ge0, m), Opnd::tmp_src(y, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        let pi_adj = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(pi_adj, m), Opnd::tmp_src(y_ge0, SWIZ_XYZW), Opnd::imm1(PI.to_bits()), Opnd::imm1((-PI).to_bits())], &[]);
        let neg_res = self.emit_fbin(op::ADD, base, pi_adj, n);
        let y_nz = self.alloc_temp();
        self.code.emit(op::NE, 0, &[Opnd::tmp_dst(y_nz, m), Opnd::tmp_src(y, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        let half_pi = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(half_pi, m), Opnd::tmp_src(y_ge0, SWIZ_XYZW), Opnd::imm1((PI * 0.5).to_bits()), Opnd::imm1((-PI * 0.5).to_bits())], &[]);
        let zero_res = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(zero_res, m), Opnd::tmp_src(y_nz, SWIZ_XYZW), Opnd::tmp_src(half_pi, SWIZ_XYZW), Opnd::imm1(0)], &[]);
        let t = self.alloc_temp();
        let d = self.alloc_temp();
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(t, m), Opnd::tmp_src(x_neg, SWIZ_XYZW), Opnd::tmp_src(neg_res, SWIZ_XYZW), Opnd::tmp_src(zero_res, SWIZ_XYZW)], &[]);
        self.code.emit(op::MOVC, 0, &[Opnd::tmp_dst(d, m), Opnd::tmp_src(x_pos, SWIZ_XYZW), Opnd::tmp_src(base, SWIZ_XYZW), Opnd::tmp_src(t, SWIZ_XYZW)], &[]);
        d
    }

    fn expect_argc(&self, name: &str, args: &[Expr], want: usize, span: &Span) -> Result<(), HlslError> {
        if args.len() != want {
            Err(HlslError::diag(span, format!("{name} expects {want} argument(s), got {}", args.len())))
        } else {
            Ok(())
        }
    }

    fn expect_num_sv(&self, ty: &Type, name: &str, span: &Span) -> Result<(Scalar, u8), HlslError> {
        match *ty {
            Type::Scalar(s) => Ok((s, 1)),
            Type::Vec(s, n) => Ok((s, n)),
            _ => Err(HlslError::diag(span, format!("{name} requires scalar or vector operand"))),
        }
    }

    fn to_float_type(&self, ty: &Type, span: &Span) -> Result<Type, HlslError> {
        match *ty {
            Type::Scalar(_) => Ok(Type::Scalar(Scalar::Float)),
            Type::Vec(_, n) => Ok(Type::Vec(Scalar::Float, n)),
            _ => Err(HlslError::diag(span, "expected scalar or vector float operand")),
        }
    }

    fn lower_float_sv(&mut self, e: &Expr, span: &Span) -> Result<(Val, u8), HlslError> {
        let v = self.lower_expr(e)?;
        self.as_float_sv(v, span)
    }

    fn as_float_sv(&mut self, v: Val, span: &Span) -> Result<(Val, u8), HlslError> {
        let ty = self.to_float_type(&v.ty, span)?;
        let n = ty.lanes().unwrap();
        let fv = self.convert_val(v, &ty, span)?;
        Ok((fv, n))
    }

    fn broadcast_width(widths: &[u8], span: &Span) -> Result<u8, HlslError> {
        let mut out = 1u8;
        for &w in widths {
            if w != 1 && out != 1 && w != out {
                return Err(HlslError::diag(span, format!("vector width mismatch ({out} vs {w})")));
            }
            out = out.max(w);
        }
        Ok(out)
    }

    fn binary_num_sv(&mut self, args: &[Expr], span: &Span) -> Result<(Val, Val, Scalar, u8), HlslError> {
        let a = self.lower_expr(&args[0])?;
        let b = self.lower_expr(&args[1])?;
        let (sa, na) = self.expect_num_sv(&a.ty, "intrinsic", span)?;
        let (sb, nb) = self.expect_num_sv(&b.ty, "intrinsic", span)?;
        let s = TypeEnv::promote_scalar(sa, sb);
        let n = Self::broadcast_width(&[na, nb], span)?;
        let ty = Type::vec(s, n);
        Ok((self.convert_val(a, &ty, span)?, self.convert_val(b, &ty, span)?, s, n))
    }

    fn binary_float_sv(&mut self, args: &[Expr], span: &Span) -> Result<(Val, Val, u8), HlslError> {
        let a = self.lower_expr(&args[0])?;
        let b = self.lower_expr(&args[1])?;
        let (_, na) = self.expect_num_sv(&a.ty, "intrinsic", span)?;
        let (_, nb) = self.expect_num_sv(&b.ty, "intrinsic", span)?;
        let n = Self::broadcast_width(&[na, nb], span)?;
        let ty = Type::vec(Scalar::Float, n);
        Ok((self.convert_val(a, &ty, span)?, self.convert_val(b, &ty, span)?, n))
    }

    fn ternary_num_sv(&mut self, args: &[Expr], span: &Span) -> Result<(Val, Val, Val, Scalar, u8), HlslError> {
        let a = self.lower_expr(&args[0])?;
        let b = self.lower_expr(&args[1])?;
        let c = self.lower_expr(&args[2])?;
        let (sa, na) = self.expect_num_sv(&a.ty, "intrinsic", span)?;
        let (sb, nb) = self.expect_num_sv(&b.ty, "intrinsic", span)?;
        let (sc, nc) = self.expect_num_sv(&c.ty, "intrinsic", span)?;
        let s = TypeEnv::promote_scalar(TypeEnv::promote_scalar(sa, sb), sc);
        let n = Self::broadcast_width(&[na, nb, nc], span)?;
        let ty = Type::vec(s, n);
        Ok((self.convert_val(a, &ty, span)?, self.convert_val(b, &ty, span)?, self.convert_val(c, &ty, span)?, s, n))
    }

    fn ternary_float_sv(&mut self, args: &[Expr], span: &Span) -> Result<(Val, Val, Val, u8), HlslError> {
        let a = self.lower_expr(&args[0])?;
        let b = self.lower_expr(&args[1])?;
        let c = self.lower_expr(&args[2])?;
        let (_, na) = self.expect_num_sv(&a.ty, "intrinsic", span)?;
        let (_, nb) = self.expect_num_sv(&b.ty, "intrinsic", span)?;
        let (_, nc) = self.expect_num_sv(&c.ty, "intrinsic", span)?;
        let n = Self::broadcast_width(&[na, nb, nc], span)?;
        let ty = Type::vec(Scalar::Float, n);
        Ok((self.convert_val(a, &ty, span)?, self.convert_val(b, &ty, span)?, self.convert_val(c, &ty, span)?, n))
    }
}
