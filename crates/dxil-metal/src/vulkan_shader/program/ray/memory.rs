//! Keep logical thread words, byte-addressed buffer spans and descriptor
//! indices distinct. A descriptor load captures the index at that instruction.
use super::*;
use emit::Body;
use spirv::Decoration as D;

#[derive(Clone)]
pub(super) struct Place {
    pub expr: String,
    pub layout: Option<Layout>,
    pub slots: Vec<usize>,
    read: bool,
    write: bool,
}

fn buffer(s: Sc) -> bool {
    matches!(
        s,
        Sc::Uniform | Sc::PushConstant | Sc::StorageBuffer | Sc::ShaderRecordBufferKHR
    )
}

impl Body<'_> {
    pub fn place(&self, id: Id) -> Result<Place> {
        if let Some(p) = self.places.get(&id) {
            return Ok(p.clone());
        }
        let (s, t) = self.m.ptr(id)?;
        let read = self.m.dec.get(id, D::NonReadable).is_none();
        let write = self.m.dec.get(id, D::NonWritable).is_none();
        if s == Sc::Function || s == Sc::PhysicalStorageBuffer {
            let layout = if s == Sc::Function {
                self.m.logical(t)?
            } else {
                self.m.external(t)?
            };
            return Ok(Place {
                expr: format!("v{id}"),
                layout: Some(layout),
                slots: vec![],
                read,
                write,
            });
        }
        let v = self
            .stage()
            .variables
            .iter()
            .find(|v| v.id == id)
            .ok_or_else(|| invalid("unresolved pointer"))?;
        let expr = match s {
            Sc::IncomingRayPayloadKHR | Sc::IncomingCallableDataKHR => "f.payload.words".into(),
            Sc::HitAttributeKHR if self.m.model == IntersectionKHR => "f.scratch".into(),
            Sc::HitAttributeKHR => "f.h.attr".into(),
            Sc::UniformConstant => "0u".into(),
            Sc::ShaderRecordBufferKHR => "c.args->records[f.h.record]".into(),
            Sc::Uniform | Sc::StorageBuffer | Sc::PushConstant => {
                format!("c.args->b{}", v.bindings[0])
            }
            _ => format!("g.p{id}"),
        };
        Ok(Place {
            expr,
            layout: v.layout.clone(),
            slots: v.bindings.clone(),
            read,
            write,
        })
    }

    pub fn local(&mut self, t: Id, id: Id, s: u32, init: &[Id]) -> Result<()> {
        let m = self.m;
        let (space, element) = m.ptr(id)?;
        ensure(
            m.tid(id)? == t && space == Sc::Function && s == space as u32 && init.len() <= 1,
            "function variable",
        )?;
        if m.ty(element)? == &Ty::HitObject {
            ensure(init.is_empty(), "hit object initializer")?;
            writeln!(self.decl, "Hit v{id} = {{}};").unwrap();
            return Ok(());
        }
        let n = m.logical(element)?.words()?;
        writeln!(self.decl, "uint v{id}[{n}];").unwrap();
        if let Some(&v) = init.first() {
            ensure(
                m.constants.iter().any(|i| i.a[1] == v),
                "nonconstant initializer",
            )?;
            self.transfer(id, v, true, &[])?;
        } else {
            writeln!(self.out, "fresh(v{id},{n});").unwrap();
        }
        Ok(())
    }

    pub fn access(&mut self, id: Id, base: Id, indices: &[Id]) -> Result<()> {
        let m = self.m;
        let (space, mut t) = m.ptr(base)?;
        let mut place = self.place(base)?;
        place.read &= m.dec.get(id, D::NonReadable).is_none();
        place.write &= m.dec.get(id, D::NonWritable).is_none();
        ensure(!indices.is_empty(), "empty access chain")?;
        if space == Sc::UniformConstant {
            let Ty::Array(element, n) = *m.ty(t)? else {
                return Err(unsupported("descriptor indexing shape"));
            };
            ensure(indices.len() == 1 && n != 0, "descriptor rank")?;
            let idx = indices[0];
            m.integer(idx)?;

            writeln!(self.decl, "uint v{id};").unwrap();
            writeln!(self.out, "v{id} = uint(v{idx});").unwrap();
            t = element;
        } else {
            let mut layout = place
                .layout
                .take()
                .ok_or_else(|| invalid("pointer layout"))?;
            let mut offsets = vec![];
            let mut valid = vec!["true".to_owned()];
            for &idx in indices {
                m.integer(idx)?;
                if matches!(m.ty(t)?, Ty::Struct(_)) {
                    let i = m.constant_index(idx)?;
                    place.read &= m.dec.member(t, i, D::NonReadable).is_none();
                    place.write &= m.dec.member(t, i, D::NonWritable).is_none();
                    let (off, child) = layout.child(i)?;
                    t = m.child_type(t, i)?;
                    offsets.push(format!("{off}ul"));
                    layout = child.clone();
                } else {
                    let (count, stride, child) = layout.indexed()?;
                    if space == Sc::HitAttributeKHR
                        && self.stage().triangle_adapter.as_deref()
                            == Some("vec3_constant_xy_access_only")
                    {
                        ensure(
                            m.constant_index(idx)? < 2,
                            "triangle attribute reads unavailable lane",
                        )?;
                    }
                    if count != 0 && space != Sc::PhysicalStorageBuffer {
                        valid.push(format!("uint(v{idx}) < {count}u"));
                    }
                    // SPIR-V access-chain indices are sign-extended. Physical
                    // references can move backwards inside a permitted range.
                    let signed = format!("long(as_type<int>(uint(v{idx})))");
                    if space != Sc::PhysicalStorageBuffer && count == 0 {
                        valid.push(format!("{signed} >= 0"));
                    }
                    offsets.push(format!("ulong({signed}) * {stride}ul"));
                    t = m.child_type(t, 0)?;
                    layout = child.clone();
                }
            }
            ensure(m.ptr(id)? == (space, t), "access chain result pointer")?;
            let offset = offsets.join(" + ");
            // OpAccessChain can form a pointer that is never dereferenced.
            // Carry a null sentinel until an actual access needs a valid view.
            let valid = valid.join(" && ");
            let src = &place.expr;
            if buffer(space) {
                writeln!(self.decl, "Span v{id};").unwrap();
                writeln!(
                    self.out,
                    "v{id} = {valid} ? advance({src},{offset}) : Span{{}};"
                )
                .unwrap();
            } else if space == Sc::PhysicalStorageBuffer {
                writeln!(self.decl, "ulong v{id};").unwrap();
                writeln!(self.out, "v{id} = {src} + ({offset});").unwrap();
            } else {
                writeln!(self.decl, "thread uint* v{id};").unwrap();
                writeln!(self.out, "v{id} = subobject({src}, {valid}, {offset});").unwrap();
            }
            place.layout = Some(layout);
        }
        ensure(m.ptr(id)? == (space, t), "access chain result pointer")?;
        place.expr = format!("v{id}");
        self.places.insert(id, place);
        Ok(())
    }

    pub fn transfer(&mut self, ptr: Id, v: Id, store: bool, flags: &[u32]) -> Result<()> {
        let m = self.m;
        let (s, t) = m.ptr(ptr)?;
        ensure(m.tid(v)? == t, "load/store type")?;
        if s == Sc::UniformConstant && !store && flags.is_empty() {
            return self.resource_load(ptr, v);
        }
        if store {
            if let Ty::Pointer(Sc::PhysicalStorageBuffer, pointee) = *m.ty(t)? {
                // A stored pointer retains its address and pointee type only.
                // A projected row-major column, for example, also needs a
                // stride inherited from the containing matrix member.
                ensure(
                    self.place(v)?.layout == Some(m.external(pointee)?),
                    "stored pointer loses inherited layout",
                )?;
            }
            ensure(
                matches!(
                    s,
                    Sc::Function
                        | Sc::Private
                        | Sc::RayPayloadKHR
                        | Sc::IncomingRayPayloadKHR
                        | Sc::CallableDataKHR
                        | Sc::IncomingCallableDataKHR
                        | Sc::StorageBuffer
                ) || (s == Sc::HitAttributeKHR && m.model == IntersectionKHR),
                "store destination",
            )?;
            ensure(
                s != Sc::StorageBuffer || m.model != IntersectionKHR,
                "intersection external effects",
            )?;
        } else {
            if s == Sc::HitAttributeKHR
                && self.stage().triangle_adapter.as_deref() == Some("vec3_constant_xy_access_only")
            {
                ensure(m.ty(t)? == &Ty::F32, "whole vec3 triangle attribute load")?;
            }
            self.declare(t, v)?;
        }
        let align = match flags {
            [] | [0] if s != Sc::PhysicalStorageBuffer => 1,
            &[2, a] if a.is_power_of_two() && (buffer(s) || s == Sc::PhysicalStorageBuffer) => a,
            _ => return Err(unsupported("load/store memory operands")),
        };
        let place = self.place(ptr)?;
        let (allowed, forbidden) = if store {
            (place.write, D::NonWritable)
        } else {
            (place.read, D::NonReadable)
        };
        ensure(
            allowed && !m.has_member_decoration(t, forbidden, &mut Set::new())?,
            "access contradicts resource decorations",
        )?;
        let layout = place.layout.ok_or_else(|| invalid("memory layout"))?;
        let mut expr = place.expr;
        if buffer(s) || s == Sc::PhysicalStorageBuffer {
            let bytes = layout.bytes()?;
            self.out.push_str("{\n");
            if s == Sc::PhysicalStorageBuffer {
                writeln!(self.out, "Span mem = physical(c,{expr},{bytes}ul);").unwrap();
            } else {
                writeln!(self.out, "Span mem = {expr};").unwrap();
            }
            self.guard(
                &format!("!covers(mem,{bytes}ul) || (mem.address & {}ul)", align - 1),
                1,
            );
            let qualifier = if store { "" } else { "const " };
            writeln!(self.out,"{qualifier}device uint* data = reinterpret_cast<{qualifier}device uint*>(mem.address);").unwrap();
            expr = "data".into();
        } else if self.places.contains_key(&ptr) || s == Sc::Function {
            self.guard(&format!("missing({expr})"), 1);
        }
        self.out
            .push_str(&m.copy_words(t, &layout, &expr, &format!("v{v}"), store)?);
        if buffer(s) || s == Sc::PhysicalStorageBuffer {
            self.out.push_str("}\n");
        }
        Ok(())
    }

    fn resource_load(&mut self, ptr: Id, v: Id) -> Result<()> {
        let p = self.place(ptr)?;
        ensure(
            !matches!(self.m.value(v)?, Ty::Array(..)),
            "cannot load descriptor array as a value",
        )?;
        let mut resources = Map::new();
        for slot in p.slots {
            let binding = &self.plan.bindings[slot];
            let kind = binding.kind;
            if kind == Kind::StorageImage {
                ensure(p.write, "non-writable storage image")?;
            } else {
                ensure(p.read, "non-readable descriptor")?;
            }
            if p.expr != "0u" {
                self.guard(&format!("{} >= {}u", p.expr, binding.count), 1);
            }
            let expr = if kind == Kind::Scene {
                format!("c.args->b{slot}")
            } else {
                format!("c.args->b{slot}[{}]", p.expr)
            };
            resources.insert(kind, expr);
        }
        self.resources.insert(v, resources);
        Ok(())
    }
    pub fn resource(&self, id: Id, kind: Kind) -> Result<String> {
        self.resources
            .get(&id)
            .and_then(|r| r.get(&kind))
            .cloned()
            .ok_or_else(|| invalid(format!("expected {kind:?} resource")))
    }
    pub fn combine(&mut self, t: Id, v: Id, image: Id, sampler: Id) -> Result<()> {
        ensure(
            self.m.ty(t)? == &Ty::Sampled(self.m.tid(image)?)
                && self.m.value(sampler)? == &Ty::Sampler,
            "sampled image type",
        )?;
        let pair = Map::from([
            (Kind::Texture, self.resource(image, Kind::Texture)?),
            (Kind::Sampler, self.resource(sampler, Kind::Sampler)?),
        ]);
        self.resources.insert(v, pair);
        Ok(())
    }
    pub fn sample(&mut self, t: Id, v: Id, image: Id, uv: Id, lod: Id) -> Result<()> {
        let m = self.m;
        ensure(
            matches!(m.value(image)?, Ty::Sampled(_))
                && m.is_f32(v, 4)?
                && m.is_f32(uv, 2)?
                && m.is_f32(lod, 1)?,
            "sample types",
        )?;
        let tex = self.resource(image, Kind::Texture)?;
        let smp = self.resource(image, Kind::Sampler)?;
        self.declare(t, v)?;
        writeln!(self.out, "v{v} = {tex}.sample({smp},v{uv},level(v{lod}));").unwrap();
        Ok(())
    }
    pub fn write_image(&mut self, image: Id, xy: Id, v: Id) -> Result<()> {
        ensure(
            self.m.model != IntersectionKHR,
            "intersection external effects",
        )?;
        ensure(
            self.m.is_int(xy, 2)? && self.m.is_f32(v, 4)?,
            "storage image operands",
        )?;
        let tex = self.resource(image, Kind::StorageImage)?;
        // Vulkan discards out-of-range storage image writes.
        writeln!(self.out,"if (all(uint2(v{xy}) < uint2({tex}.get_width(),{tex}.get_height()))) {tex}.write(v{v},uint2(v{xy}));").unwrap();
        Ok(())
    }
}

impl Module {
    // Accessing an entire aggregate also accesses each decorated member.
    fn has_member_decoration(&self, t: Id, d: D, seen: &mut Set<Id>) -> Result<bool> {
        if !seen.insert(t) {
            return Ok(false);
        }
        match self.ty(t)? {
            Ty::Array(e, _) => self.has_member_decoration(*e, d, seen),
            Ty::Struct(fields) => {
                for (i, &field) in fields.iter().enumerate() {
                    if self.dec.member(t, i as u32, d).is_some()
                        || self.has_member_decoration(field, d, seen)?
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }
    pub fn copy_words(
        &self,
        t: Id,
        l: &Layout,
        words: &str,
        value: &str,
        store: bool,
    ) -> Result<String> {
        let mut out = String::new();
        for (s, suffix, offset) in self.leaves(t, l)? {
            let i = offset / 4;
            let x = format!("{value}{suffix}");
            let a = format!("{words}[{i}]");
            let b = format!("{words}[{}]", i + 1);
            match (self.ty(s)?, store) {
                (Ty::U64 | Ty::Pointer(Sc::PhysicalStorageBuffer, _), true) => {
                    writeln!(out, "{a} = uint({x}); {b} = uint({x} >> 32);")
                }
                (Ty::U64 | Ty::Pointer(Sc::PhysicalStorageBuffer, _), false) => {
                    writeln!(out, "{x} = wide({a},{b});")
                }
                (Ty::Bool, true) => writeln!(out, "{a} = uint({x});"),
                (Ty::Bool, false) => writeln!(out, "{x} = bool({a});"),
                (_, true) => writeln!(out, "{a} = as_type<uint>({x});"),
                (_, false) => writeln!(out, "{x} = as_type<{}>({a});", self.msl_type(s)?),
            }
            .unwrap();
        }
        Ok(out)
    }
}
