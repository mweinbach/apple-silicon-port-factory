//! A submitted pass and a positive guest query are both insufficient.
use super::*;
use d3d12_metal::metal::{encstats, query};
use std::sync::atomic::Ordering::Relaxed;

fn finish_writer(q: &Queue, f: &Images, mut l: CommandList, width: u32) {
    let pixels = snapshot(&mut l, &f.old, 4);
    l.barrier_list(&[transition(&f.old, 4, 0x40)]);
    execute(q, l);
    assert!(pixels.read() == stripes(OLD, width, 0x3c00, false));
}

fn no_witness(q: &Queue) {
    // Each setup has actually submitted an initialization of both owners.
    // Neither a completed startup clear nor a bound attachment is a vote.
    let f = Images::new(q);
    finish_writer(q, &f, begin(&f.a), 0);
    f.refused(q, NO_WRITE);

    let mut l = begin(&f.a);
    l.barrier_list(&[transition(&f.old, 0x40, 4)]);
    f.draw(&mut l, &f.old, 0);
    finish_writer(q, &f, l, 0);
    f.refused(q, NO_WRITE);

    let mut f = Images::new(q);
    let normal = std::mem::replace(&mut f.draw, pipeline(0));
    let mut l = begin(&f.a);
    f.draw(&mut l, &f.old, 7);
    finish_writer(q, &f, l, 0);
    f.draw = normal;
    f.refused(q, NO_WRITE);

    // The original RTV mip was truncated to zero by the ordinary view.
    // Even a real red sample on that view cannot prove the exact request.
    let f = Images::new(q);
    let v = TargetView::rtv(&f.old, Some(&[54, 4, 65536, 0, 0, 0])).unwrap();
    let mut l = begin(&f.a);
    f.bind_draw(&mut l, &f.old, v, 7);
    l.draw(3, 1, 0, 0).unwrap();
    finish_writer(q, &f, l, 7);
    f.refused(q, NO_WRITE);

    let f = Images::new(q);
    let pred = buffer_with_flags(&[1, 0], 0);
    let mut l = begin(&f.a);
    l.set_predication_buffer(IndirectBuffer::new(&pred, 0).unwrap(), 0)
        .unwrap();
    f.draw(&mut l, &f.old, 7);
    l.set_predication(None);
    finish_writer(q, &f, l, 7);
    f.refused(q, NO_WRITE);
}

fn guest_query(q: &Queue) {
    let f = Images::new(q);
    let heap = query::QueryHeap::new(query::heap_type::OCCLUSION, 2).unwrap();
    let counts = buffer_with_flags(&[0xabababab; 6], 0);
    let mut l = begin(&f.a);
    // Zero samples in the private count. The guest must get just its
    // draws, with both result words and the trailing sentinel intact.
    f.draw(&mut l, &f.old, 0);
    for (i, width) in [(0, 7), (1, 2)] {
        l.begin_occlusion(&heap, i, false).unwrap();
        f.draw(&mut l, &f.old, width);
        l.end_occlusion(&heap, i).unwrap();
    }
    l.resolve_occlusion(&heap, 0, 2, &counts, 0).unwrap();
    finish_writer(q, &f, l, 7);
    assert_eq!(
        read::<6>(&counts),
        [7 * OLD[1], 0, 2 * OLD[1], 0, 0xabababab, 0xabababab]
    );
    f.refused(q, NO_WRITE);
}

// Compare the ordinary encoder count with an independent placement.
// A later ineligible draw must not add any samples to the opening draw.
fn uninterrupted(q: &Queue) {
    let f = Images::new(q);
    let unrelated = placed(f.old.desc, None);
    let mut l = begin(&f.a);
    clear(&mut l, &unrelated, 1.);
    // Keep this initialization in a tracked list, outside either measured pass.
    execute(q, l);
    let run = |r: &Resource| {
        let mut l = begin(&f.a);
        let before = encstats::c::draw_pass.load(Relaxed);
        f.draw(&mut l, r, 0);
        l.set_scissors(vec![Rect {
            left: 0,
            top: 0,
            right: 7,
            bottom: OLD[1] as i32,
        }]);
        l.draw(3, 2, 0, 0).unwrap();
        let passes = encstats::c::draw_pass.load(Relaxed) - before;
        let output = snapshot(&mut l, r, 4);
        l.barrier_list(&[transition(r, 4, 0x40)]);
        execute(q, l);
        assert!(output.read() == stripes(OLD, 7, 0x3c00, false));
        passes
    };
    let ordinary = run(&unrelated);
    let observed = run(&f.old);
    if encstats::active() {
        eprintln!("ordinary draw passes={ordinary}, observed draw passes={observed}");
        assert!(ordinary > 0);
        assert_eq!(observed, ordinary);
    }
    f.refused(q, NO_WRITE);
}

fn pending(q: &Queue, src: Size, dst: Size) {
    let f = Images::sized(q, src, dst);
    let mut writer = begin(&f.a);
    f.draw(&mut writer, &f.old, 1);
    writer.barrier_list(&[transition(&f.old, 4, 0x40)]);
    writer.close().unwrap();
    let fx = temporal::Temporal::new();
    let r = f.returning(&fx, 9);
    let gate = Gate::hold(q);
    q.try_submit(&[&writer.cb]).unwrap();
    drop(writer);
    decline(q, &r.l, NO_WRITE);
    drop(gate);
    q.wait_idle();
    after_feedback(|| q.try_submit(&[&r.l.cb]));
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    temporal::Temporal::check(r.scaled);
    assert!(r.mirror.read() == stripes(src, 1, 0x3c00, true));
    assert!(r.output.read() == stripes(dst, 9, 0, false));
}

fn stale(q: &Queue, src: Size, dst: Size) {
    let f = Images::sized(q, src, dst);
    let mut writer = begin(&f.a);
    f.draw(&mut writer, &f.old, 1);
    writer.barrier_list(&[transition(&f.old, 4, 0x40)]);
    writer.close().unwrap();
    // The earlier positive result arrives *after* this later incoming
    // contact. Callback order must not make the old admission newer.
    let gate = Gate::hold(q);
    q.try_submit(&[&writer.cb]).unwrap();
    q.try_submit(&[&named(&f.a, &f.new).cb]).unwrap();
    drop(gate);
    q.wait_idle();
    assert_eq!(q.take_submission_error(), None);
    f.refused(q, NO_WRITE);
}

#[test]
fn ordered_render_load_writers() {
    if !supported() {
        return;
    }
    cached_images(
        "handoff::clear_growth::render_load::writers::ordered_render_load_writers",
        |q| {
            no_witness(q);
            guest_query(q);
            uninterrupted(q);
            for (src, dst) in RESIZES {
                let f = Images::sized(q, src, dst);
                f.writer(q, 0);
                f.refused(q, NO_WRITE);
                pending(q, src, dst);
                stale(q, src, dst);
            }
        },
    );
}

// Compile the project-owned sources once. The loose and sealed readers
// receive those same input bytes, including the original control flow.
fn source_pixel(entry: &str) -> Vec<u8> {
    let namespace = std::path::PathBuf::from(env::var_os("PORT_TEST_NATIVE_CHILD").unwrap());
    let dir = namespace.parent().unwrap();
    let dxil = dir.join(format!("{entry}.dxil"));
    if env::var("PORT_SHADER_BACKEND").unwrap() == "inprocess" {
        let source = dir.join("guards.hlsl");
        fs::write(
            &source,
            include_str!("../../../../fixtures/ordered_render_load.hlsl"),
        )
        .unwrap();
        assert!(Command::new("dxc")
            .args([
                "-E",
                entry,
                "-T",
                "ps_6_6",
                "-validator-version",
                "1.7",
                "-Qstrip_debug",
                "-Qstrip_reflect",
                "-O3",
                "-Fo"
            ])
            .arg(&dxil)
            .arg(source)
            .status()
            .expect("dxc on PATH")
            .success());
    }
    fs::read(dxil).unwrap()
}

#[test]
#[ignore = "requires dxc on PATH for the producer only"]
fn ordered_render_load_source() {
    if !supported() {
        return;
    }
    cached_images(
        "handoff::clear_growth::render_load::writers::ordered_render_load_source",
        |q| {
            for entry in ["Partial", "Kill"] {
                let mut f = Images::new(q);
                let ps = source_pixel(entry);
                let p = pipeline_with_pixel(1, &ps);
                let dxil_metal::StageInfo::LinkedFragment { outputs, discards } =
                    p.ps.as_ref().unwrap().reflection.info
                else {
                    panic!("expected linked fragment")
                };
                assert_eq!(outputs.colors[0].unwrap().mask & 1, 1);
                assert_eq!(discards, entry == "Kill");
                assert_eq!(
                    outputs.possibly_unwritten[0] & 1,
                    u8::from(entry == "Partial")
                );
                let normal = std::mem::replace(&mut f.draw, p);
                let mut l = begin(&f.a);
                f.draw(&mut l, &f.old, 3);
                let pixels = snapshot(&mut l, &f.old, 4);
                l.barrier_list(&[transition(&f.old, 4, 0x40)]);
                execute(q, l);
                // Both PSOs actually write column 1. Even columns in the
                // partial shader's scissor have no promised source value.
                for (i, bytes) in pixels.read().chunks_exact(2).enumerate() {
                    let x = i as u32 % OLD[0];
                    let value: u16 = match (entry, x) {
                        ("Partial", 0 | 2) => continue,
                        ("Partial", 1) => 0x3e00,
                        ("Kill", 1) => 0x3800,
                        _ => 0x3c00,
                    };
                    assert_eq!(bytes, value.to_le_bytes(), "{entry} pixel {i}");
                }
                f.draw = normal;
                f.refused(q, NO_WRITE);
            }
        },
    );
}
