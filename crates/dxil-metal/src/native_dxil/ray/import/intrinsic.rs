//! Validate the opcode, exact overload spelling, operands and calling stage
//! together. A declaration with a plausible name alone is insufficient.
use super::*;

struct Call<'a> {
    reader: &'a Import,
    i: &'a Inst,
    name: &'a str,
    kind: ProgramKind,
}
impl Call<'_> {
    fn signature(&self, name: &str, ty: Ty, params: &[Ty]) -> Result<()> {
        let ir = &self.reader.ir;
        let ret = self
            .i
            .result
            .map(|id| ir.ty(id))
            .transpose()?
            .unwrap_or(Ty::Void);
        if self.name.strip_prefix("dx.op.") != Some(name)
            || ret != ty
            || params.len() != self.i.args.len()
        {
            return Err(invalid(format!(
                "expected dx.op.{name} {params:?} -> {ty:?}"
            )));
        }
        for (&arg, &ty) in self.i.args.iter().zip(params) {
            if ir.ty(arg)? != ty {
                return Err(invalid(format!("expected {ty:?} for %{arg}")));
            }
            ir.defined(arg)?;
        }
        Ok(())
    }

    fn require(&self, condition: bool) -> Result<()> {
        if condition {
            Ok(())
        } else {
            Err(unsupported(format!("operation in {:?} stage", self.kind)))
        }
    }

    fn record(&self, name: &str, ty: Ty, params: &[Ty]) -> Result<u32> {
        let &id = self
            .i
            .args
            .last()
            .ok_or_else(|| invalid("missing record argument"))?;
        let (record, size) = structure(self.reader, id)?;
        let mut types = params.to_vec();
        types.push(self.reader.ir.ty(id)?);
        self.signature(&format!("{name}.{record}"), ty, &types)?;
        Ok(size)
    }

    fn system(&self, op: u32) -> Result<RayOp> {
        let hit = matches!(self.kind, ClosestHit | AnyHit | Intersection);
        let ray = hit || self.kind == Miss;
        let (name, ty, expr, arity, allowed) = match op {
            141 => ("instanceID.i32", UINT, "hit.user", 0, hit),
            142 => ("instanceIndex.i32", UINT, "hit.instance", 0, hit),
            143 => (
                "hitKind.i32",
                UINT,
                "hit.kind",
                0,
                matches!(self.kind, ClosestHit | AnyHit),
            ),
            144 => ("rayFlags.i32", UINT, "r.flags", 0, ray),
            145 => ("dispatchRaysIndex.i32", UINT, "ctx.index", 1, true),
            146 => ("dispatchRaysDimensions.i32", UINT, "", 1, true),
            147 => ("worldRayOrigin.f32", FLOAT, "r.origin", 1, ray),
            148 => ("worldRayDirection.f32", FLOAT, "r.direction", 1, ray),
            149 => ("objectRayOrigin.f32", FLOAT, "hit.origin", 1, hit),
            150 => ("objectRayDirection.f32", FLOAT, "hit.direction", 1, hit),
            151 => ("objectToWorld.f32", FLOAT, "hit.objectToWorld", 2, hit),
            152 => ("worldToObject.f32", FLOAT, "hit.worldToObject", 2, hit),
            153 => ("rayTMin.f32", FLOAT, "r.tmin", 0, ray),
            154 => ("rayTCurrent.f32", FLOAT, "hit.t", 0, ray),
            161 => ("primitiveIndex.i32", UINT, "hit.primitive", 0, hit),
            213 => ("geometryIndex.i32", UINT, "hit.geometry", 0, hit),
            _ => return Err(unsupported("intrinsic in native ray stage")),
        };
        self.require(allowed)?;
        self.signature(
            name,
            ty,
            match arity {
                0 => &[],
                1 => &[BYTE],
                _ => &[UINT, BYTE],
            },
        )?;
        let component = |j: usize, max: u32| {
            let c = self.reader.ir.uint(self.i.args[j])?;
            if c >= max {
                Err(invalid("system value component"))
            } else {
                Ok(c)
            }
        };
        Ok(RayOp::System(match arity {
            0 => expr.into(),
            1 if op == 146 => format!(
                "ctx.args->{}",
                ["width", "height", "depth"][component(0, 3)? as usize]
            ),
            1 => format!("{expr}[{}]", component(0, 3)?),
            _ => format!("{expr}[{}][{}]", component(1, 4)?, component(0, 3)?),
        }))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    reader: &Import,
    plan: &mut Plan,
    loaded: &BTreeMap<Id, usize>,
    i: &Inst,
    op: u32,
    name: &str,
    kind: ProgramKind,
    minor: u8,
    p: &Pipeline<'_>,
) -> Result<RayOp> {
    let call = Call {
        reader,
        i,
        name,
        kind,
    };
    Ok(match op {
        155 | 156 => {
            call.require(kind == AnyHit)?;
            call.signature(
                if op == 155 {
                    "ignoreHit"
                } else {
                    "acceptHitAndEndSearch"
                },
                Ty::Void,
                &[],
            )?;
            let b = &reader.ir.blocks[i.loc.block];
            if i.loc.instruction + 1 != b.code.len() || !matches!(b.exit, Exit::Return) {
                return Err(invalid("nonterminal any-hit termination"));
            }
            if op == 155 {
                RayOp::Ignore
            } else {
                RayOp::End
            }
        }
        157 => {
            call.require(matches!(kind, RayGeneration | Miss | ClosestHit | Callable))?;
            let size = call.record(
                "traceRay",
                Ty::Void,
                &[
                    Ty::Handle,
                    UINT,
                    UINT,
                    UINT,
                    UINT,
                    UINT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                    FLOAT,
                ],
            )?;
            if size > p.max_payload_bytes {
                return Err(invalid(format!(
                    "TraceRay needs {size} payload bytes, configured {}",
                    p.max_payload_bytes
                )));
            }
            let &index = plan
                .handles
                .get(&i.args[0])
                .ok_or_else(|| invalid("unresolved TraceRay scene"))?;
            let access = &mut plan.access[index];
            if access.kind != ResourceKind::AccelerationStructure {
                return Err(invalid("TraceRay requires an acceleration structure SRV"));
            }
            access.read = true;
            RayOp::Trace(size / 4)
        }
        158 => {
            call.require(kind == Intersection)?;
            let size = call.record("reportHit", BOOL, &[FLOAT, UINT])?;
            if size > p.max_attribute_bytes {
                return Err(invalid(format!(
                    "ReportHit needs {size} attribute bytes, configured {}",
                    p.max_attribute_bytes
                )));
            }
            RayOp::Report(size / 4)
        }
        159 => {
            if kind == Callable {
                return Err(unsupported(
                    "nested CallShader requires an independent callable depth bound",
                ));
            }
            call.require(matches!(kind, RayGeneration | Miss | ClosestHit))?;
            RayOp::Call(call.record("callShader", Ty::Void, &[UINT])? / 4)
        }
        160 => {
            let &[arg] = &i.args[..] else {
                return Err(invalid("expected one library resource"));
            };
            let &index = loaded
                .get(&arg)
                .ok_or_else(|| unsupported("library handle without a direct resource load"))?;
            let Some(Type::Struct(name, _)) = reader.types.get(reader.value_types[arg]) else {
                return Err(invalid("expected resource object"));
            };
            call.signature(
                &format!("createHandleForLib.{name}"),
                Ty::Handle,
                &[if minor >= 6 { Ty::Handle } else { Ty::Other }],
            )?;
            let result = i.result.ok_or_else(|| invalid("void library handle"))?;
            if minor >= 6 {
                plan.selections.library(result, index);
            } else {
                plan.handles.insert(result, index);
            }
            RayOp::Handle
        }
        _ => call.system(op)?,
    })
}
