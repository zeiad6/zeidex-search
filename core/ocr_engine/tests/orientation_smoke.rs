//! Real-model test for the optional document-orientation classifier.
//!
//! Skips unless `ZEIDEX_TEST_MODELS_DIR` and `ZEIDEX_TEST_IMAGE` are set and
//! `ORT_DYLIB_PATH` names an ONNX Runtime shared library. The model itself is
//! optional in production, so a folder without `doc_ori.onnx` is a skip, not a
//! failure.
//!
//! The fixture is a rendered document page (`table.png`), not a cropped line:
//! the classifier reads a whole page, and a single line is out of distribution
//! for it.

use zeidex_ocr::OcrResult;
use zeidex_ocr::onnx::{ModelPaths, load_models};
use zeidex_ocr::orientation::{MODEL_MIN_CONFIDENCE, Rotation, classify_with_model};

#[test]
fn the_orientation_model_recovers_every_right_angle() -> OcrResult<()> {
    let Ok(models_dir) = std::env::var("ZEIDEX_TEST_MODELS_DIR") else {
        eprintln!("skipping: ZEIDEX_TEST_MODELS_DIR not set");
        return Ok(());
    };
    let Ok(image_path) = std::env::var("ZEIDEX_TEST_IMAGE") else {
        eprintln!("skipping: ZEIDEX_TEST_IMAGE not set");
        return Ok(());
    };

    let models = load_models(&ModelPaths::from_dir(&models_dir))?;
    let upright = image::open(&image_path)?;

    for (quarter_turns, expected) in [
        (0u32, Rotation::None),
        (1, Rotation::Cw270),
        (2, Rotation::Cw180),
        (3, Rotation::Cw90),
    ] {
        let mut image = upright.clone();
        for _ in 0..quarter_turns {
            image = image.rotate90();
        }
        let Some((rotation, confidence)) = classify_with_model(&models, &image)? else {
            // The model is optional; a folder without it exercises the
            // heuristic elsewhere.
            eprintln!("skipping: doc_ori.onnx is not present");
            return Ok(());
        };
        eprintln!("{quarter_turns} turn(s): {rotation:?} at {confidence:.3}");
        assert!(
            confidence >= MODEL_MIN_CONFIDENCE,
            "{quarter_turns} turn(s): confidence {confidence:.3} below the {MODEL_MIN_CONFIDENCE:.2} gate"
        );
        assert_eq!(
            rotation, expected,
            "{quarter_turns} turn(s) classified as {rotation:?}"
        );
    }
    Ok(())
}
