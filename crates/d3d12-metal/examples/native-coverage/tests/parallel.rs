use super::*;
use crate::cli::run_with;
use serde_json::Value;
use std::{env, ffi::OsString};

#[test]
fn job_limit_is_bounded_and_does_not_change_translation() {
    let c = Capture::new();
    c.write(&[frame(&c.compute(false))]);
    let run = |options: &[&str]| {
        let mut args = vec!["--json".into(), c.0.clone().into_os_string()];
        args.extend(options.iter().map(OsString::from));
        let mut json = vec![];
        run_with(args, &mut json).map(|code| (code, json))
    };
    for bad in ["", "0", "-1", "+2", "1.5", "65", "18446744073709551616"] {
        assert!(run(&["--jobs", bad]).unwrap_err().contains("--jobs"));
    }
    assert!(run(&["--jobs"]).unwrap_err().contains("--jobs"));
    assert!(run(&["--jobs", "1", "--jobs", "2"])
        .unwrap_err()
        .contains("duplicate"));
    let serial = run(&[]).unwrap();
    assert_eq!(serial.0, 0);
    for count in ["1", "2", "64"] {
        assert_eq!(run(&["--jobs", count]).unwrap(), serial);
    }
}

const TEST: &str = "tests::parallel::parallel_reports_match_serial";
const CHILD: &str = "PORT_COVERAGE_TEST_CHILD";

// A fresh process per report is essential. The pipeline, successful and
// negative entries, device counters and lifecycle window are process-wide.
fn compare(c: &Capture, flags: &[&str], code: u8, memory_mb: u32, break_scratch: bool) -> Value {
    let run = |parallel| {
        let output = Capture::new();
        let file = output.0.join("report.json");
        let scratch = output.0.join("worker-tmp");
        fs::create_dir_all(&scratch).unwrap();
        let mut args: Vec<_> = flags.iter().map(OsString::from).collect();
        if parallel {
            args.extend(["--jobs".into(), "2".into()]);
        }
        args.extend(["--json".into(), c.0.clone().into_os_string()]);
        let case = serde_json::to_string(&(&file, args, code, break_scratch)).unwrap();
        let status = isolated_command(&env::current_exe().unwrap())
            .env(CHILD, case)
            .env("TMPDIR", &scratch)
            .env("PORT_SHADER_CACHE_MEM_MB", memory_mb.to_string())
            .env_remove("PORT_SHADER_TARGET")
            .env("MTL_DEBUG_LAYER", "1")
            .args([
                "--ignored",
                "--exact",
                TEST,
                "--test-threads=1",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        fs::read_to_string(file).unwrap()
    };
    let serial = run(false);
    assert_eq!(run(true), serial);
    serde_json::from_str(&serial).unwrap()
}

#[test]
#[ignore = "requires Xcode Metal tools and a physical Metal 4 GPU"]
fn parallel_reports_match_serial() {
    if let Ok(case) = env::var(CHILD) {
        let (file, args, code, break_scratch): (PathBuf, Vec<OsString>, u8, bool) =
            serde_json::from_str(&case).unwrap();
        if break_scratch {
            // Discover real tools first. Removing our private scratch location
            // then causes a transient I/O failure for every attempted build.
            ShaderPipeline::global().unwrap();
            let scratch = file.with_file_name("worker-tmp");
            assert_eq!(env::temp_dir(), scratch);
            fs::rename(scratch, file.with_file_name("unavailable")).unwrap();
        }
        assert_eq!(
            run_with(args, fs::File::create(file).unwrap()).unwrap(),
            code
        );
        return;
    }

    let c = Capture::new();
    let plain = c.render(false, false);
    let icb = c.render(true, false);
    let compute = c.compute(false);
    let mut records = vec![
        frame(&plain),
        frame(&icb),
        frame(&compute),
        frame(&c.compute(true)),
        frame(&advanced::mesh(&c, true)),
        frame(&ray::linked(&c)),
        frame(&sm13::pair(&c)),
    ];
    records.extend(opengl::recipes(&c).iter().map(frame));
    c.write(&records);
    let report = compare(&c, &["--pso", "--require-all"], 0, 512, false);
    assert_eq!(report["coverage_complete"], true);
    assert_eq!(
        report["summary"]["compile_attempts"],
        report["summary"]["distinct_requests"]
    );
    assert!(report["device_variants"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["outcome"] == "memory_hit"));

    // The unselected primary ICB row earns no link even though the named
    // variant needs it. A note outside the selected set still rejects the scan.
    records.push(frame(&noted_compute(&c)));
    c.write(&records);
    let key = |r: &PsoRecipe| Key(hash128(&encode_recipe(r))).to_string();
    let report = compare(
        &c,
        &[
            "--pso",
            "--validate-recipe",
            &key(&icb),
            "--validate-recipe",
            &key(&compute),
            "--deny-source-notes",
        ],
        4,
        512,
        false,
    );
    let totals = &report["summary"]["totals"];
    assert_eq!(totals["recipes_with_notes"], 1);
    assert_eq!(totals["linked_psos"], 2);
    let rows = report["recipes"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .find(|r| r["portable_recipe_key"] == key(&plain))
            .unwrap()["linked_pso"],
        "not_run"
    );

    // With no space for libraries, successful compiles cannot satisfy a link.
    // Every repeated request is built again. No extra conversion is permitted.
    let mut third = c.compute(false);
    let PsoRecipe::Compute { immut_opt, .. } = &mut third else {
        unreachable!()
    };
    *immut_opt = true;
    c.write(&[
        frame(&compute),
        encode_framed_payload(&[RECORD_VERSION, 255]),
        frame(&c.compute(true)),
        frame(&third),
        frame(&c.render(false, true)),
    ]);
    let misses = compare(&c, &["--pso"], 4, 0, false);
    assert_eq!(misses["inventory_complete"], false);
    assert_eq!(misses["summary"]["totals"]["recipes"], 5);
    assert_eq!(misses["summary"]["totals"]["unsupported"], 1);
    assert_eq!(misses["summary"]["compile_attempts"], 4);
    assert_eq!(misses["summary"]["totals"]["metallibs"], 4);
    assert_eq!(misses["summary"]["totals"]["linked_psos"], 0);
    assert_eq!(misses["device_variants"], serde_json::json!([]));

    // The shared compute fails twice, then the renderer reuses its negative
    // entry. A disjoint vertex request still gets its own failed attempt.
    let errors = compare(&c, &["--metallib"], 4, 512, true);
    assert_eq!(errors["summary"]["compile_attempts"], 3);
    assert_eq!(errors["summary"]["compile_failures"], 3);
    assert_eq!(errors["summary"]["totals"]["metallibs"], 0);
    assert_eq!(errors["summary"]["totals"]["errors"], 4);
}
