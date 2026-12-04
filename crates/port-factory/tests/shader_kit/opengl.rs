use super::*;
use dxil_metal::{formats::decode_aw2s, spirv_metal::opengl as gl};

fn number(v: &Value, k: &str) -> u64 {
    field(v, k).as_u64().unwrap()
}

#[test]
fn guest_layout_and_diagnostics_do_not_depend_on_apple_tools() {
    let mut k = Kit::new();
    k.put("guest.vert", GL_VERTEX);
    k.put("guest.frag", GL_FRAGMENT);
    k.put("guest.comp", GL_COMPUTE);
    k.put("vulkan.comp", GLSL);
    k.put("other.wgsl", WGSL);
    let source = ["--compiler", "opengl", "--msl-only"];
    let vs = k.convert(&[&["guest.vert"][..], &source].concat());
    assert_eq!(text(&vs, "source_entry"), "main");
    assert_eq!(text(&vs, "compiler_requested"), "opengl");
    assert_eq!(text(&vs, "producer"), "naga");
    assert!(text(&vs, "msl").contains("vertex "));
    let layout = field(&vs, "native_bindings");
    assert_eq!(text(layout, "kind"), "opengl");
    assert_eq!(field(layout, "build"), &Value::Null);
    assert_eq!(number(&array(layout, "inputs")[0], "location"), 2);
    let fs = k.convert(&[&["guest.frag"][..], &source].concat());
    let sampler = &array(field(&fs, "native_bindings"), "uniforms")[0];
    assert_eq!(text(sampler, "name"), "image");
    assert_eq!(number(sampler, "initial_unit"), 2);
    assert_eq!(number(sampler, "metal_texture"), 0);
    assert_eq!(number(sampler, "metal_sampler"), 0);
    assert_eq!(field(sampler, "metal_buffer"), &Value::Null);
    let cs = k.convert(&[&["guest.comp", "--no-optimize"][..], &source].concat());
    let layout = field(&cs, "native_bindings");
    assert_eq!(field(layout, "optimize"), &Value::Bool(false));
    assert_eq!(field(layout, "original_hash"), field(&cs, "input_hash"));
    assert_eq!(number(&array(layout, "uniforms")[0], "location"), 3);
    assert_eq!(number(&array(layout, "blocks")[0], "binding"), 5);
    assert_eq!(number(layout, "sizes_words"), 1);
    let guest = array(layout, "threadgroup_memory");
    let metal = array(metadata(&cs), "threadgroup_memory");
    assert_eq!(guest.len(), 1);
    assert_eq!(metal.len(), 1);
    for name in ["index", "length"] {
        assert_eq!(field(&guest[0], name), field(&metal[0], name));
    }

    k.fail(&["guest.vert", "--msl-only"], 1);
    k.fail(&[&["vulkan.comp"][..], &source].concat(), 1);
    k.fail(&[&["other.wgsl"][..], &source].concat(), 2);
    k.fail(
        &[&["guest.vert", "--entry", "wrong"][..], &source].concat(),
        1,
    );
    k.fail(
        &[&["guest.comp", "--sizes-buffer", "29"][..], &source].concat(),
        2,
    );
    let error = k.fail(
        &[&["guest.vert", "--stage", "geometry"][..], &source].concat(),
        1,
    );
    assert_eq!(text(field(&error, "data"), "kind"), "unsupported");
    k.cache_only = true;
    k.fail(&[&["guest.comp"][..], &source].concat(), 1);
    k.fail(&["guest.comp", "--compiler", "opengl", "--out", "miss"], 1);
    assert!(!k.dir.join("miss").exists());
}

#[test]
#[ignore = "requires Xcode Metal tools and the simulator SDK"]
fn guest_stages_link_and_reopen_with_the_original_cache_key() {
    let mut k = Kit::new();
    k.tools = true;
    let args = ["--compiler", "opengl", "--target", "ios-simulator-26.0"];
    let mut stages = Vec::new();
    for (file, source) in [("guest.vert", GL_VERTEX), ("guest.frag", GL_FRAGMENT)] {
        k.put(file, source);
        let report = k.convert(
            &[
                &args[..],
                &[
                    file,
                    "--aw2s-out",
                    "stage.aw2s",
                    "--out",
                    "lib",
                    "--msl-out",
                    "source.metal",
                ],
            ]
            .concat(),
        );
        assert_eq!(text(&report, "action"), "compile");
        assert!(!text(&report, "toolchain").is_empty());
        assert!(!k.read("source.metal").is_empty());
        let shader = decode_aw2s(&k.read("stage.aw2s")).unwrap();
        let layout = field(&report, "native_bindings");
        let build = field(layout, "build");
        assert_eq!(text(build, "target"), "ios-simulator-26.0");
        assert_eq!(text(build, "policy"), "native");
        assert_eq!(
            field(build, "library_hash"),
            field(&report, "metallib_hash")
        );
        assert_eq!(
            shader.key,
            gl::stage_key(text(build, "namespace"), source, shader.stage, true)
        );
        let copy = round_trip(&k, "stage.aw2s", 4, &k.read("lib"), "naga");
        assert_eq!(field(&copy, "native_bindings"), layout);
        assert_eq!(field(&copy, "toolchain"), field(&report, "toolchain"));
        stages.push(shader);
    }
    let linked = gl::link(&[&stages[0], &stages[1]]).unwrap();
    assert_eq!(linked.attributes[0].name, "position");
    assert!(linked
        .uniforms
        .values()
        .any(|u| u.name == "image" && u.unit == 2));
    k.cache_only = true;
    k.tools = false;
    let hit = k.convert(&[&args[..], &["guest.frag", "--out", "cached"]].concat());
    assert_eq!(text(&hit, "action"), "cache-hit");
    assert_eq!(field(&hit, "msl_hash"), &Value::Null);
    assert_eq!(k.read("cached"), stages[1].metallib);
    assert_eq!(
        field(&hit, "native_bindings"),
        field(field(&k.inspect("stage.aw2s"), "cache"), "native_bindings")
    );
    k.fail(&[&args[..], &["guest.frag", "--no-optimize"]].concat(), 1);
    k.put("guest.frag", format!("{GL_FRAGMENT}\n"));
    k.fail(&[&args[..], &["guest.frag"]].concat(), 1);
}

#[cfg(target_os = "macos")]
pub(super) fn readback(k: &Kit, verify: &std::path::Path) {
    k.put("guest.comp", GL_COMPUTE);
    let report = k.convert(&[
        "guest.comp",
        "--compiler",
        "opengl",
        "--out",
        "guest.metallib",
    ]);
    let layout = field(&report, "native_bindings");
    let block = &array(layout, "blocks")[0];
    let uniform = &array(layout, "uniforms")[0];
    assert_eq!(text(uniform, "name"), "addend");
    assert_eq!(number(block, "binding"), 5);
    assert_eq!(number(layout, "sizes_words"), 1);
    assert_eq!(number(block, "size_index"), 0);
    let mut run = Command::new(verify);
    run.current_dir(&k.dir)
        .env("MTL_DEBUG_LAYER", "1")
        .arg("guest.metallib")
        .arg(text(field(&report, "reflection"), "metal_entry"))
        .arg(number(block, "metal_buffer").to_string())
        .args(["4", "1", "opengl"])
        .arg(number(uniform, "metal_buffer").to_string())
        .arg(number(layout, "sizes_buffer").to_string());
    for arg in array(layout, "threadgroup_memory") {
        run.arg(number(arg, "index").to_string())
            .arg(number(arg, "length").to_string());
    }
    assert!(run.status().unwrap().success());
}
