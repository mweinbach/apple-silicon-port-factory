//! One ordinary masked access per four words. For a longer vector we may
//! advance a proven byte offset, never wrap a dynamic i32 address. Keep the
//! structured element index unchanged. Do not synthesize residency results.
use super::*;

fn load_element(r: &Import, id: Id) -> Result<(usize, usize, usize)> {
    let Type::Struct(name, fields) = &r.types[r.value_types[id]] else {
        return Err(invalid("vector load result must be a resource return"));
    };
    let &[v, status] = fields.as_slice() else {
        return Err(invalid("vector load fields"));
    };
    let Some(&Type::Vector(elem, n)) = r.types.get(v) else {
        return Err(invalid("vector load data field"));
    };
    let n = width(n)?;
    let suffix = verify::overload(r.shape(elem)?)?.1;
    if *name != format!("dx.types.ResRet.v{n}{suffix}") || r.shape(status)? != UINT {
        return Err(invalid("vector load return overload or residency type"));
    }
    Ok((elem, n, status))
}

impl Calls {
    pub(super) fn prepare_load(&mut self, r: &mut Import, id: Id) -> Result<()> {
        let (elem, n, status) = load_element(r, id)?;
        let suffix = verify::overload(r.shape(elem)?)?.1;
        let reply = r.intern(Type::Struct(
            format!("dx.types.ResRet.{suffix}"),
            vec![elem, elem, elem, elem, status],
        ))?;
        let chunks = (0..n.div_ceil(4))
            .map(|_| r.push(reply, Data::Result))
            .collect::<Result<_>>()?;
        self.loads.insert(id, chunks);
        Ok(())
    }
}

fn advance(r: &mut Import, address: &mut [Id], alignment: Id, bytes: u32) -> Result<Id> {
    if bytes == 0 {
        return Ok(alignment);
    }
    // DXIL raw buffers use index as the byte offset and leave the element
    // offset undef. The generated access must still pass that binding check.
    let pos = if r.ir.undef(address[2]) { 1 } else { 2 };
    let old = address[pos];
    let off =
        r.ir.uint(old)
            .map_err(|_| unsupported("wide vector needs a constant byte offset"))?;
    let off = off
        .checked_add(bytes)
        .ok_or_else(|| unsupported("wide vector byte offset overflow"))?;
    let align = r.ir.uint(alignment)?;
    if !align.is_power_of_two() || align < 4 {
        return Err(unsupported("wide vector alignment"));
    }
    let align = align.min(1u32 << bytes.trailing_zeros());
    address[pos] = r.push(r.value_types[old], Data::Bits(off.into()))?;
    r.push(r.value_types[alignment], Data::Bits(align.into()))
}

impl Lanes {
    pub(super) fn buffer(
        &mut self,
        r: &mut Import,
        i: &Inst,
        load: bool,
        callee: Id,
        out: &mut Vec<Inst>,
    ) -> Result<()> {
        let bad = || invalid("vector buffer signature");
        let (elem, n) = if load {
            if i.args.len() != 4 {
                return Err(bad());
            }
            let (elem, n, _) = load_element(r, i.result.ok_or_else(bad)?)?;
            (elem, n)
        } else {
            if i.result.is_some() || i.args.len() != 5 {
                return Err(bad());
            }
            let (elem, n) = vector(r, i.args[3]).ok_or_else(bad)?;
            (elem, width(n)?)
        };
        let suffix = verify::overload(r.shape(elem)?)?.1;
        let Data::Function(name) = &r.ir.value(callee)?.data else {
            return Err(bad());
        };
        let (opcode, family, original) = if load {
            (139, "rawBufferLoad", "rawBufferVectorLoad")
        } else {
            (140, "rawBufferStore", "rawBufferVectorStore")
        };
        overload(name, original, n, suffix)?;
        let byte = r.intern(Type::Plain(BYTE))?;
        for start in (0..n).step_by(4) {
            let count = (n - start).min(4);
            let mut args = i.args[..3].to_vec();
            let align = advance(r, &mut args, *i.args.last().unwrap(), start as u32 * 4)?;
            let result = if load {
                Some(self.dx.loads[&i.result.unwrap()][start / 4])
            } else {
                args.extend(&self.ids[&i.args[3]][start..start + count]);
                while args.len() < 7 {
                    args.push(r.push(elem, Data::Undef)?);
                }
                None
            };
            args.extend([r.push(byte, Data::Bits((1 << count) - 1))?, align]);
            out.push(self.dx.call(
                r,
                i.loc,
                opcode,
                &format!("{family}.{suffix}"),
                result,
                args,
            )?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_offsets_preserve_the_structured_index_and_reduce_alignment() {
        let mut r = Import::with_types(vec![Type::Plain(UINT)], false).unwrap();
        let zero = r.push(0, Data::Zero).unwrap();
        let align = r.push(0, Data::Bits(64)).unwrap();
        let off = r.push(0, Data::Bits(128)).unwrap();
        let index = r.push(0, Data::Result).unwrap();
        let unused = r.push(0, Data::Undef).unwrap();
        for (step, want) in [(16, 16), (32, 32), (48, 16)] {
            let mut structured = [zero, index, off];
            let a = advance(&mut r, &mut structured, align, step).unwrap();
            assert_eq!(structured[1], index);
            assert_eq!(r.ir.uint(structured[2]).unwrap(), 128 + step);
            assert_eq!(r.ir.uint(a).unwrap(), want);
            let mut raw = [zero, off, unused];
            advance(&mut r, &mut raw, align, step).unwrap();
            assert_eq!(r.ir.uint(raw[1]).unwrap(), 128 + step);
            assert_eq!(raw[2], unused);
        }
        let end = r.push(0, Data::Bits(0xffff_fff0)).unwrap();
        for mut address in [
            [zero, index, unused],
            [zero, end, unused],
            [zero, index, end],
        ] {
            assert!(advance(&mut r, &mut address, align, 16)
                .unwrap_err()
                .is_unsupported());
        }
    }

    #[test]
    fn reject_forged_resource_results_and_observed_status() {
        let mut r = Import::with_types(
            vec![
                Type::Plain(UINT),
                Type::Plain(FLOAT),
                Type::Vector(1, 3),
                Type::Struct("dx.types.ResRet.v3i32".into(), vec![2, 0]),
                Type::Struct("dx.types.ResRet.v3f32".into(), vec![2, 1]),
            ],
            false,
        )
        .unwrap();
        for t in [3, 4] {
            let v = r.push(t, Data::Result).unwrap();
            assert!(!load_element(&r, v).unwrap_err().is_unsupported());
        }
        let i = Inst {
            loc: Location {
                block: 0,
                instruction: 0,
            },
            result: Some(1),
            op: Op::Extract(1),
            args: vec![0],
        };
        let e = Lanes::default().extract_load(&i, &mut vec![]).unwrap_err();
        assert!(e.is_unsupported() && e.to_string().contains("residency"));
    }
}
