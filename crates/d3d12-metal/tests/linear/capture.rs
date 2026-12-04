//! Private corpus controls. Only the second test dispatches and it requires a
//! specifically audited kernel, its expected writes and an explicit test invocation.

use dxil_metal::{
    linear::Kind,
    pso_manifest::{PortablePsoManifest, PsoRecipe},
};
use std::{collections::BTreeSet, env, fs};

use super::*;

struct Input {
    hash: u128,
    rs: Arc<RootSignature>,
    bytes: Vec<u8>,
    pin: bool,
    immutable: bool,
}

impl Input {
    fn pair(&self) -> Result<(Arc<ComputePipeline>, LinearCompute), String> {
        let base = Arc::new(ComputePipeline::new_with_all_opts(
            self.rs.clone(),
            &self.bytes,
            "captured compute",
            self.pin,
            self.immutable,
        )?);
        let flat = LinearCompute::build(&self.rs, &self.bytes, self.pin, self.immutable)?;
        assert_ne!(base.shader.key, flat.shader_key);
        assert_eq!(base.threadgroup, flat.threadgroup);
        Ok((base, flat))
    }
}

fn hash(s: &str) -> u128 {
    assert_eq!(s.len(), 32, "expected a compute blob hash");
    u128::from_str_radix(s, 16).unwrap()
}

fn inputs(wanted: BTreeSet<u128>) -> Vec<Input> {
    assert!(!wanted.is_empty());
    let m = PortablePsoManifest::load(
        env::var_os("PORT_TEST_LINEAR_MANIFEST").expect("portable recipe directory"),
    )
    .unwrap();
    assert!(m.clean_tail);
    let mut found = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut inputs = vec![];
    for e in &m.entries {
        let PsoRecipe::Compute {
            cs_hash,
            rs_hash,
            pin_tg,
            immut_opt,
        } = e.recipe
        else {
            continue;
        };
        if !wanted.contains(&cs_hash) || !seen.insert(e.key) {
            continue;
        }
        found.insert(cs_hash);
        let desc = RootSignatureDesc::from_blob(&m.read_blob(rs_hash).unwrap()).unwrap();
        inputs.push(Input {
            hash: cs_hash,
            rs: RootSignature::new_deferred(desc),
            bytes: m.read_blob(cs_hash).unwrap(),
            pin: pin_tg,
            immutable: immut_opt,
        });
    }
    assert!(
        found == wanted,
        "missing requested shaders: {:?}",
        wanted.difference(&found)
    );
    eprintln!(
        "manifest {:032x}, {} selected shaders, {} distinct compute recipes",
        m.content_digest(),
        found.len(),
        inputs.len()
    );
    inputs
}

#[test]
#[ignore = "physical Metal 4, PORT_TEST_LINEAR_MANIFEST and PORT_TEST_LINEAR_LIST"]
fn build_selected_recipes() {
    let _q = gpu();
    let list = fs::read_to_string(
        env::var_os("PORT_TEST_LINEAR_LIST").expect("one compute blob hash per line"),
    )
    .unwrap();
    let mut built = 0;
    let mut frozen = 0;
    let mut sizes = vec![];
    let mut errors = 0;
    for i in inputs(
        list.lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(hash)
            .collect(),
    ) {
        match i.pair() {
            Ok((base, flat)) => {
                built += 1;
                // The live gate runs before speculative conversion. Replay preparation
                // may succeed even when the runtime must preserve late table updates.
                match base.linear_trial().unwrap().wait() {
                    Err(e) if e.contains("volatile") => frozen += 1,
                    Err(e) => panic!("unexpected live decline {:032x}: {e}", i.hash),
                    Ok(p) => assert_eq!(p.device_key, flat.device_key),
                }
                let plan = flat.encoder.plan();
                sizes.push((plan.image_bytes(), plan.upload_bytes()));
            }
            Err(e) => {
                eprintln!("declined {:032x}: {e}", i.hash);
                errors += 1;
            }
        }
    }
    sizes.sort_unstable();
    eprintln!("{built} explicit and linear PSO pairs, {frozen} replay-only, {errors} declines, zero dispatches");
    if !sizes.is_empty() {
        eprintln!(
            "(image bytes, upload bytes) ordered by image size, min {:?}, median {:?}, max {:?}",
            sizes[0],
            sizes[sizes.len() / 2],
            sizes.last().unwrap()
        );
    }
    assert_eq!(errors, 0, "some selected recipe pairs did not build");
}

fn supplied(name: &str) -> Option<Vec<u32>> {
    env::var(name)
        .ok()
        .map(|s| s.split(',').map(|v| v.trim().parse().unwrap()).collect())
}

fn input(values: Option<&[u32]>, count: usize) -> Option<Arc<Resource>> {
    values.map(|v| {
        assert!(v.len() <= count);
        let b = buffer(count, false);
        fill(&b, |i| v.get(i).copied().unwrap_or(0));
        b
    })
}

#[test]
#[ignore = "physical Metal 4, one audited buffer kernel and expected output"]
fn readback_buffer_kernel() {
    // Shape checks alone cannot establish that arbitrary DXIL writes in bounds.
    // Inspect the original shader first. Dispatch exactly one group. The optional
    // inputs are zero-extended, the single output must write only the given prefix.
    use DescriptorRangeType as Class;
    const N: usize = 3072;
    const PAD: usize = 48;
    const PER_TABLE: usize = 256;
    const CB_WORDS: usize = 16384;
    let q = gpu();
    let mut selected = inputs([hash(&env::var("PORT_TEST_LINEAR_CS").unwrap())].into());
    assert_eq!(selected.len(), 1);
    let i = selected.pop().unwrap();
    let expected = supplied("PORT_TEST_LINEAR_EXPECT").expect("expected output words");
    assert!(!expected.is_empty() && expected.len() <= N && expected.iter().any(|&x| x != GUARD));
    let cb = input(supplied("PORT_TEST_LINEAR_CONSTANTS").as_deref(), CB_WORDS);
    let src = input(supplied("PORT_TEST_LINEAR_INPUT").as_deref(), N);
    let out = buffer(N + 2 * PAD, true);
    let mut oracle = vec![GUARD; N + 2 * PAD];
    oracle[PAD..PAD + expected.len()].copy_from_slice(&expected);
    let (base, flat) = i.pair().unwrap();
    let trial = base.linear_trial().unwrap();
    let replay_only = match trial.wait() {
        Ok(_) => false,
        Err(e) if e.contains("volatile") => true,
        Err(e) => panic!("unexpected live decline: {e}"),
    };
    let params = &i.rs.layout().parameters;
    let mut entries = vec![Entry::NULL; params.len() * PER_TABLE];
    let heap = DescriptorHeap::new(
        heap_kind::CBV_SRV_UAV,
        entries.len() as u32,
        true,
        "audited inputs",
    )
    .unwrap();
    let mut tables = BTreeSet::new();
    let mut descriptors = vec![];
    let mut cbv = cb
        .as_ref()
        .map(|b| Entry::buffer(b.gpu_va, (CB_WORDS * 4) as u64));
    let mut srv = src
        .as_ref()
        .map(|b| Entry::buffer(b.gpu_va, (N * 4) as u64));
    let mut uav = Some(Entry::buffer(out.gpu_va + (PAD * 4) as u64, (N * 4) as u64));
    let param = |offset| params.iter().position(|p| p.offset == offset).unwrap();
    for b in flat.encoder.plan().bindings() {
        let entry = match (b.slot.register.class, b.kind) {
            (Class::Cbv, Kind::Cbv) => cbv.take(),
            (Class::Srv, Kind::Raw | Kind::Structured) => srv.take(),
            (Class::Uav, Kind::Raw | Kind::Structured) => uav.take(),
            _ => None,
        }
        .unwrap_or_else(|| panic!("missing or unsupported input {b:?}"));
        match b.source {
            Source::RootBuffer { offset } => descriptors.push((param(offset) as u32, entry.gpu_va)),
            Source::Table { offset, index, .. } => {
                let p = param(offset);
                assert!(index < PER_TABLE as u32);
                let at = p * PER_TABLE + index as usize;
                assert_eq!(entries[at], Entry::NULL);
                entries[at] = entry;
                put(&heap, at, entry.to_bytes());
                tables.insert(p);
            }
            _ => panic!("expected buffer descriptors"),
        }
    }
    assert!(
        cbv.is_none() && srv.is_none() && uav.is_none(),
        "unused inputs or missing output"
    );
    let bind = |root: &mut RootState| {
        root.set_root_signature(i.rs.clone()).unwrap();
        for &p in &tables {
            root.set_table(p as u32, heap.gpu_base + (p * PER_TABLE * 24) as u64)
                .unwrap();
        }
        for &(p, va) in &descriptors {
            root.set_descriptor(p, va).unwrap();
        }
    };
    let check = || {
        for (idx, (actual, want)) in words(&out).iter().zip(&oracle).enumerate() {
            assert_eq!(actual, want, "output or guard word {idx}");
        }
    };
    let mut root = RootState::default();
    bind(&mut root);
    let mut ring = UploadRing::default();
    // A volatile root exercises the renderer's compatible path. For a live-eligible
    // recipe explicitly dispatch the compatible PSO as the comparison.
    if replay_only {
        record(
            &q,
            |list| {
                list.set_compute_pipeline(base.clone());
                list.set_descriptor_heaps(heap.gpu_base, 0);
                bind(&mut list.compute_root);
                list.dispatch(1, 1, 1).unwrap();
            },
            || {},
        );
        assert_eq!((trial.stats().declined, trial.stats().encoded), (1, 0));
    } else {
        dispatch(
            &q,
            &base.pso,
            root.flush(&mut ring).unwrap(),
            base.threadgroup,
        );
    }
    check();
    fill(&out, |_| GUARD);
    let va = flat
        .encoder
        .upload_snapshot(
            &mut ring,
            &root,
            [
                Some(HeapImage {
                    base: heap.gpu_base,
                    entries: &entries,
                }),
                None,
            ],
        )
        .unwrap();
    dispatch(&q, &flat.pso, va, flat.threadgroup);
    check();
    eprintln!("original {:032x}, explicit {:032x}, linear {:032x}, group {:?}, {} expected words, all remaining words and guards intact, bindings {:?}",
        i.hash,base.shader.key,flat.shader_key,base.threadgroup,expected.len(),flat.encoder.plan().bindings());
}
