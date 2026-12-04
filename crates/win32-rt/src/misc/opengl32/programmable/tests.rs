use super::super::*;
use std::ptr;

#[test]
fn procedures_are_opt_in_and_follow_the_current_context() {
    // Environment and compiler policy are process-wide. Keep the ordinary
    // OpenGL tests on their original defaults, even if the parent opts in.
    if std::env::var_os("PORT_TEST_GL_CONTEXT_CHILD").is_none() {
        let dir = std::env::temp_dir().join(format!("gl-empty-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "procedures_are_opt_in_and_follow_the_current_context",
                "--test-threads=1",
            ])
            .env("PORT_TEST_GL_CONTEXT_CHILD", "1")
            .env_remove("PORT_GL_PROGRAMMABLE")
            .env("PORT_SHADER_CACHE", &dir)
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_COMPILER", "native")
            .env(
                "PORT_SHADER_FINGERPRINT",
                "pf2-native-00000000000000000000000000000000",
            )
            .status()
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
        return;
    }
    unsafe {
        let dc = crate::misc::gdi32::CreateCompatibleDC(0);
        let legacy = wglCreateContext(dc);
        assert_ne!(wglMakeCurrent(dc, legacy), FALSE);
        let name = b"glCreateShader\0".as_ptr();
        assert!(crate::lookup("opengl32.dll", "glCreateShader").is_none());
        assert!(wglGetProcAddress(name).is_null());
        assert!(wglGetDefaultProcAddress(name).is_null());
        let version = glGetString(GL_VERSION);
        std::env::set_var("PORT_GL_PROGRAMMABLE", "1");
        assert!(wglGetProcAddress(name).is_null());
        let a = wglCreateContext(dc);
        let b = wglCreateContext(dc);
        assert_ne!(wglShareLists(a, b), FALSE);
        assert_ne!(wglMakeCurrent(dc, a), FALSE);
        assert_eq!(glGetString(GL_VERSION), version);
        assert!(wglGetProcAddress(b"glCreateShaderProgramv\0".as_ptr()).is_null());
        assert_eq!(wglGetProcAddress(name), wglGetDefaultProcAddress(name));
        let create =
            std::mem::transmute::<_, unsafe extern "win64" fn(u32) -> u32>(wglGetProcAddress(name));
        let context = std::mem::transmute::<
            _,
            unsafe extern "win64" fn(usize, usize, *const i32) -> usize,
        >(wglGetProcAddress(b"wglCreateContextAttribsARB\0".as_ptr()));
        assert_eq!(context(dc, 0, [0x2091, 4, 0x2092, 6, 0].as_ptr()), 0);
        let shader = create(0x8b31);
        assert_ne!(shader, 0);
        assert_eq!(create(0), 0);
        assert_eq!(glGetError(), GL_INVALID_ENUM);
        assert_ne!(wglMakeCurrent(dc, legacy), FALSE);
        assert_eq!(create(0x8b31), 0);
        assert_eq!(glGetError(), GL_INVALID_OPERATION);
        assert_ne!(wglMakeCurrent(dc, b), FALSE);
        use super::objects::*;
        assert_eq!(is_shader(shader), 1);

        // Explicit lengths can contain NUL. Negative lengths terminate. Every
        // pointer table, length and integer output here can be unaligned.
        let mut storage = [0u8; 80];
        let base = storage.as_mut_ptr().add(1);
        let strings = base.cast::<*const u8>();
        let lengths = base.add(20).cast::<i32>();
        strings.write_unaligned(b"ab\0c".as_ptr());
        strings.add(1).write_unaligned(b"de\0z".as_ptr());
        lengths.write_unaligned(4);
        lengths.add(1).write_unaligned(-1);
        shader_source(shader, 2, strings, lengths);
        shader_iv(shader, 0x8b88, lengths);
        assert_eq!(lengths.read_unaligned(), 7);
        let mut out = [0xaau8; 8];
        get_source(shader, 7, lengths, out.as_mut_ptr());
        assert_eq!(&out, b"ab\0cde\0\xaa");
        assert_eq!(lengths.read_unaligned(), 6);
        compile(shader);
        shader_iv(shader, 0x8b81, lengths);
        assert_eq!(lengths.read_unaligned(), 0);
        let mut log = [0; 512];
        shader_log(shader, 512, lengths, log.as_mut_ptr());
        assert!(String::from_utf8_lossy(&log).contains("cache-only lookup"));
        shader_log(shader, 4, lengths, out.as_mut_ptr());
        assert_eq!(lengths.read_unaligned(), 3);
        assert_eq!(out[3], 0);
        let program = create_program();
        attach(program, shader);
        attach(program, shader);
        assert_eq!(glGetError(), GL_INVALID_OPERATION);
        delete_shader(shader);
        assert_eq!(is_shader(shader), 1);
        link(program);
        program_iv(program, 0x8b82, lengths);
        assert_eq!(lengths.read_unaligned(), 0);
        use_program(program);
        assert_eq!(glGetError(), GL_INVALID_OPERATION);
        detach(program, shader);
        assert_eq!(is_shader(shader), 0);
        delete_program(program);
        assert_eq!(is_program(program), 0);

        use super::buffers::*;
        let ids = base.cast::<u32>();
        gen_buffers(1, ids);
        let buffer = ids.read_unaligned();
        bind_buffer(0x8892, buffer);
        buffer_data(0x8892, 4, b"wxyz".as_ptr().cast(), 0x88e4);
        sub_data(0x8892, isize::MAX, 2, ptr::null());
        assert_eq!(glGetError(), GL_INVALID_VALUE);
        get_sub_data(0x8892, 0, 4, base.cast());
        assert_eq!(
            base.cast::<u32>().read_unaligned(),
            u32::from_le_bytes(*b"wxyz")
        );
        glVertexPointer(2, GL_FLOAT, 0, 4usize as *const _);
        assert_eq!(glGetError(), GL_INVALID_OPERATION);
        assert_ne!(wglMakeCurrent(dc, a), FALSE);
        assert_eq!(is_buffer(buffer), 1);
        glGetIntegerv(0x8894, lengths);
        assert_eq!(lengths.read_unaligned(), 0);
        delete_buffers(1, &buffer);
        assert_eq!(is_buffer(buffer), 0);
        assert_ne!(wglMakeCurrent(dc, b), FALSE);
        get_sub_data(0x8892, 1, 2, base.cast());
        assert_eq!(
            base.cast::<u16>().read_unaligned(),
            u16::from_le_bytes(*b"xy")
        );
        bind_buffer(0x8892, 0);
        assert_eq!(glGetError(), GL_NO_ERROR);
        pixel_stores();
        wglMakeCurrent(0, 0);
        for c in [a, b, legacy] {
            assert_ne!(wglDeleteContext(c), FALSE);
        }
        crate::misc::gdi32::DeleteDC(dc);
    }
}

unsafe fn pixel_stores() {
    let mut texture = 0;
    glGenTextures(1, &mut texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glBindTexture(GL_TEXTURE_1D, texture);
    assert_eq!(glGetError(), GL_INVALID_OPERATION);
    for (key, value) in [
        (GL_UNPACK_ALIGNMENT, 8),
        (GL_UNPACK_ROW_LENGTH, 3),
        (GL_UNPACK_SKIP_ROWS, 1),
        (GL_UNPACK_SKIP_PIXELS, 1),
        (GL_PACK_ALIGNMENT, 8),
        (GL_PACK_ROW_LENGTH, 3),
        (GL_PACK_SKIP_ROWS, 1),
        (GL_PACK_SKIP_PIXELS, 1),
    ] {
        glPixelStorei(key, value);
    }
    let mut src = [0u8; 48];
    src[20..24].copy_from_slice(&[1, 2, 3, 4]);
    src[36..40].copy_from_slice(&[5, 6, 7, 8]);
    glTexImage2D(
        GL_TEXTURE_2D,
        0,
        0x8058,
        2,
        2,
        0,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        src.as_ptr().cast(),
    );
    glTexSubImage2D(
        GL_TEXTURE_2D,
        0,
        1,
        0,
        1,
        2,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        src.as_ptr().cast(),
    );
    let mut dst = [99u8; 48];
    glGetTexImage(
        GL_TEXTURE_2D,
        0,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        dst.as_mut_ptr().cast(),
    );
    assert_eq!(glGetError(), GL_NO_ERROR);
    assert_eq!(&dst[20..28], &[1, 2, 3, 4, 1, 2, 3, 4]);
    assert_eq!(&dst[36..44], &[5, 6, 7, 8, 5, 6, 7, 8]);
    assert_eq!(dst.iter().filter(|&&v| v == 99).count(), 32);
    glTexSubImage2D(
        GL_TEXTURE_2D,
        0,
        i32::MAX,
        0,
        1,
        1,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        src.as_ptr().cast(),
    );
    assert_eq!(glGetError(), GL_INVALID_VALUE);
    glCopyTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 0, 0, 1, 1, 0);
    assert_eq!(glGetError(), GL_INVALID_OPERATION);
    glReadPixels(
        0,
        0,
        1,
        1,
        GL_RGBA,
        GL_UNSIGNED_INT,
        dst.as_mut_ptr().cast(),
    );
    assert_eq!(glGetError(), GL_INVALID_OPERATION);
    glPixelStorei(GL_PACK_ROW_LENGTH, i32::MAX);
    glPixelStorei(GL_PACK_SKIP_ROWS, i32::MAX);
    glReadPixels(
        0,
        0,
        1,
        1,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        dst.as_mut_ptr().cast(),
    );
    assert_eq!(glGetError(), GL_INVALID_VALUE);
    glDeleteTextures(1, &texture);
}
