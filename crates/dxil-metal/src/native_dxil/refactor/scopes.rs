use super::super::memory::Access;
use super::*;

// This only establishes absence of precise metadata. Never use the names
// or scope graph as evidence that two runtime resources don't alias.
pub(in crate::native_dxil) fn allowed(
    module: &stream::Block,
    md: &Metadata<'_>,
    flags: u64,
    ir: &Shader,
) -> bool {
    if flags & 3 != 0 || module.children(ATTACHMENTS).next().is_some() {
        return false;
    }
    let Ok(body) = module.one(FUNCTION_BLOCK) else {
        return false;
    };
    let Ok(a) = body.one(ATTACHMENTS) else {
        return false;
    };
    body.children(METADATA_BLOCK).next().is_none()
        && verify(module, body, &a.records, md, ir).is_some()
}

fn verify(
    module: &stream::Block,
    body: &stream::Block,
    tags: &[stream::Record],
    md: &Metadata<'_>,
    ir: &Shader,
) -> Option<()> {
    let mut kinds = BTreeSet::new();
    let (mut tbaa, mut noalias) = (None, None);
    for rec in module
        .children(METADATA_BLOCK)
        .flat_map(|b| &b.records)
        .filter(|r| r.code == 6)
    {
        let (&id, name) = rec.data.split_first()?;
        if !kinds.insert(id) {
            return None;
        }
        match stream::string(name).ok()?.as_str() {
            "tbaa" if tbaa.replace(id).is_some() => return None,
            "noalias" if noalias.replace(id).is_some() => return None,
            _ => {}
        }
    }
    let (alias, scope) = (tbaa?, noalias?);
    // A scalar import has one code entry per non-terminator. Reject
    // vector lowering and any change to the mapping of source locations.
    let raw = body
        .records
        .iter()
        .skip(1)
        .filter(|r| !matches!(r.code, 33 | 35));
    if raw.clone().count() != ir.blocks.iter().map(|b| b.code.len() + 1).sum::<usize>() {
        return None;
    }
    let mut instructions = raw
        .zip(ir.blocks.iter().enumerate().flat_map(|(block, b)| {
            b.code
                .iter()
                .enumerate()
                .map(move |(idx, i)| (block, idx, Some(i)))
                .chain(std::iter::once((block, b.code.len(), None)))
        }))
        .enumerate();
    let mut observed = false;
    for r in tags {
        let (&index, pairs) = r.data.split_first()?;
        if r.code != 11 {
            return None;
        }
        let (_, (target, (block, idx, inst))) = instructions.find(|&(n, _)| n as u64 == index)?;
        let i = inst?;
        if i.loc.block != block || i.loc.instruction != idx {
            return None;
        }
        let list = match (pairs, target.code, &i.op) {
            ([k, node], 34, Op::Memory(Access::Lifetime)) if *k == scope => node,
            ([k, a, l, node], 20, Op::Memory(Access::Load))
                if *k == alias && *l == scope && ir.ty(i.result?).ok()? == UINT =>
            {
                super::scalar_tag(md, ir, a.checked_add(1)?, "int")?;
                observed = true;
                node
            }
            ([k, a, l, node], 44, Op::Memory(Access::Store))
                if *k == alias && *l == scope && ir.ty(*i.args.get(1)?).ok()? == UINT =>
            {
                super::scalar_tag(md, ir, a.checked_add(1)?, "int")?;
                observed = true;
                node
            }
            _ => return None,
        };
        let scopes = md.node(list.checked_add(1)?).ok()?;
        if !(1..=8).contains(&scopes.len()) {
            return None;
        }
        let mut seen = BTreeSet::new();
        for &id in scopes {
            let [back, domain, label] = *md.node(id).ok()? else {
                return None;
            };
            let [parent, name] = *md.node(domain).ok()? else {
                return None;
            };
            if back != id
                || parent != domain
                || !seen.insert(id)
                || md.string(name).ok()?.is_empty()
                || md.string(label).ok()?.is_empty()
            {
                return None;
            }
        }
    }
    observed.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_memory_metadata() {
        let bytes = include_bytes!("../fixtures/quantized.dxil");
        let c = crate::dxbc::Container::parse(bytes).unwrap();
        let m = stream::module(
            crate::bitcode::dxil_part_bitcode(c.part(crate::dxbc::FOURCC_DXIL).unwrap()).unwrap(),
        )
        .unwrap();
        let md = Metadata::parse(&m).unwrap();
        let ir = crate::native_dxil::decode::import(&m, &c, c.program().unwrap()).unwrap();
        assert!(!ir.can_refactor_float);
        assert!(allowed(&m, &md, 0, &ir));
        for flags in 1..=3 {
            assert!(!allowed(&m, &md, flags, &ir));
        }
        let body = m.one(FUNCTION_BLOCK).unwrap();
        let a = &body.one(ATTACHMENTS).unwrap().records;
        assert_eq!(a.len(), 6);
        for n in 0..a.len() {
            for j in 0..a[n].data.len() + 3 {
                let mut altered = a
                    .iter()
                    .map(|r| stream::Record {
                        code: r.code,
                        data: r.data.clone(),
                    })
                    .collect::<Vec<_>>();
                let words = &mut altered[n].data;
                let len = words.len();
                if j < len {
                    words[j] = u64::MAX;
                } else if j == len {
                    words.extend([0, 1]);
                } else if j == len + 1 {
                    words[0] = 0;
                } else {
                    words.pop();
                }
                assert!(verify(&m, body, &altered, &md, &ir).is_none(), "{n} {j}");
            }
        }
    }
}
