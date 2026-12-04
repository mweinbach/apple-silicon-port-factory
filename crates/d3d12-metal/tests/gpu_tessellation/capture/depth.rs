use super::*;
use std::io::{BufWriter, Write};

// Key order in the output matches the input file, for offline cross-compiler comparisons.
pub(super) struct Depth {
    expected: Vec<u8>,
    tolerance: f32,
    dump: Option<BufWriter<fs::File>>,
}

impl Depth {
    pub(super) fn load(dir: &Path) -> Self {
        let expected = fs::read(dir.join("depth.f32")).unwrap();
        assert_eq!(expected.len(), (SIZE * SIZE * 4) as usize);
        let tolerance: f32 = fs::read_to_string(dir.join("tolerance"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(tolerance.is_finite() && tolerance >= 0.);
        let dump = std::env::var_os("PORT_TEST_TESS_DEPTH_DUMP")
            .map(|file| std::io::BufWriter::new(fs::File::create_new(file).unwrap()));

        Self {
            expected,
            tolerance,
            dump,
        }
    }

    pub(super) fn compare(&mut self, key: &str, actual: &[f32]) {
        assert_eq!(actual.len(), (SIZE * SIZE) as usize);
        let tolerance = self.tolerance;
        let mut covered = 0;
        let mut max_error = 0f32;
        for (i, b) in self.expected.chunks_exact(4).enumerate() {
            let (x, y) = (i as u32 % SIZE, i as u32 / SIZE);
            let want = f32::from_le_bytes(b.try_into().unwrap());
            let got = actual[i];
            assert!(
                (0.0..=1.0).contains(&want)
                    && (0.0..=1.0).contains(&got)
                    && (got < 1.) == (want < 1.),
                "{key} coverage or range at {x},{y}: {got}, expected {want}"
            );
            max_error = max_error.max((got - want).abs());
            covered += usize::from(got < 1.);
            if let Some(out) = &mut self.dump {
                out.write_all(&got.to_le_bytes()).unwrap();
            }
        }
        assert!(covered > 0, "probe must exercise raster output");
        eprintln!(
            "{key} depth, {covered}/{} pixels covered, max absolute error {max_error}, tolerance {tolerance}",
            SIZE * SIZE
        );
        assert!(max_error <= tolerance);
        if let Some(out) = &mut self.dump {
            out.flush().unwrap();
        }
    }
}
