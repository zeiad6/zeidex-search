//! Right-angle page orientation.
//!
//! A scan or a phone photo can arrive rotated by 90, 180 or 270 degrees. Text
//! detection then finds nothing useful and the page reads as empty, or worse,
//! the recognizer returns plausible-looking garbage. This module decides which
//! clockwise rotation makes the page upright *before* detection runs.
//!
//! Two independent signals are available:
//!
//! - [`detect_heuristic`] needs no model. Upright text has line structure: a
//!   row through a gap between two lines is empty, a row through a line is
//!   dense. A page turned by 90 degrees has the opposite profile, because every
//!   row then cuts across all the vertical lines and carries a similar amount
//!   of ink. The share of near-empty rows inside the text block therefore
//!   decides 0/90/270. For the 180 ambiguity, where that share is identical,
//!   it measures whether the ink inside each text band sits above or below the
//!   band's centre: a printed baseline is bottom-heavy (Arabic and Latin
//!   alike), an upside-down line is top-heavy.
//! - [`classify_with_model`] runs PP-LCNet_x1_0_doc_ori when the optional
//!   `doc_ori.onnx` file is present. Its four labels are the clockwise rotation
//!   the page has undergone (PaddleX corrects by rotating counter-clockwise by
//!   the label), so the correction here is `(360 - label) % 360`.
//!
//! The heuristic never rotates on weak evidence: a page of graphics, a blank
//! sheet or an all-caps line with no baseline offset comes back as
//! [`Rotation::None`] rather than being turned by a guess.

use image::{DynamicImage, GrayImage, Luma};
use serde::{Deserialize, Serialize};

use crate::error::OcrResult;
use crate::onnx::ModelSet;

/// Long side of the grayscale probe the heuristic measures. Small enough that a
/// 300 DPI A4 page costs a fraction of a millisecond to classify, large enough
/// that letters survive as separate ink runs.
const PROBE_MAX_SIDE: u32 = 320;

/// Below this the probe has too few pixels for the line statistics to mean
/// anything.
const MIN_PROBE_SIDE: u32 = 48;

/// A page with less ink than this is blank; one with more is a photo or an
/// inverted scan whose "text" statistics are meaningless.
const MIN_INK_SHARE: f32 = 0.003;
const MAX_INK_SHARE: f32 = 0.5;

/// Weight of the baseline-offset term relative to the line-structure term. The
/// structure is the strong signal (typically 0.15 sideways, 0.5 upright); the
/// baseline offset is a fraction of the line height (typically 0.05–0.2). Both
/// must point the same way for a confident 180 decision.
const BASELINE_WEIGHT: f32 = 0.8;

/// How much better the winner must score than the runner-up before a rotation
/// is applied.
const MIN_MARGIN: f32 = 0.06;

/// Minimum share of near-empty rows inside the text block for the winning
/// candidate. Upright prose measures around 0.5, a sideways page around 0.15;
/// below this the page has no line structure (a photo, a chart, a single line)
/// and must not be rotated.
const MIN_LINE_STRUCTURE: f32 = 0.25;

/// Confidence below which a model prediction is ignored.
///
/// The PP-LCNet classifier returns one probability per right angle. On the
/// fixture pages the correct rotation lands at 0.897–0.926 while a rejected
/// candidate sits near 0.25, so a 0.90 gate threw away correct answers by a
/// hair. 0.85 keeps a wide margin over the 0.25 chance level.
pub const MODEL_MIN_CONFIDENCE: f32 = 0.85;

/// Confidence below which a heuristic decision is not applied.
pub const MIN_CONFIDENCE: f32 = 0.30;

/// A clockwise rotation that makes a page upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rotation {
    #[default]
    None,
    Cw90,
    Cw180,
    Cw270,
}

impl Rotation {
    /// The clockwise rotation in degrees.
    pub fn degrees(self) -> u16 {
        match self {
            Self::None => 0,
            Self::Cw90 => 90,
            Self::Cw180 => 180,
            Self::Cw270 => 270,
        }
    }

    pub fn is_none(self) -> bool {
        self == Self::None
    }

    fn from_degrees(degrees: u16) -> Self {
        match degrees % 360 {
            90 => Self::Cw90,
            180 => Self::Cw180,
            270 => Self::Cw270,
            _ => Self::None,
        }
    }

    /// Applies the rotation, returning the image unchanged for [`Self::None`].
    pub fn apply(self, image: &DynamicImage) -> DynamicImage {
        match self {
            Self::None => image.clone(),
            Self::Cw90 => image.rotate90(),
            Self::Cw180 => image.rotate180(),
            Self::Cw270 => image.rotate270(),
        }
    }
}

/// What the orientation stage decided, and why.
#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub rotation: Rotation,
    /// 0–1. The pipeline keeps the page as-is when this is low.
    pub confidence: f32,
    /// `heuristic`, `model` or `model+heuristic`; surfaced in the report and
    /// useful when a page is rotated the wrong way.
    pub source: &'static str,
}

impl Decision {
    fn none() -> Self {
        Self {
            rotation: Rotation::None,
            confidence: 0.0,
            source: "heuristic",
        }
    }

    /// True when the pipeline should actually turn the page.
    pub fn should_rotate(self) -> bool {
        !self.rotation.is_none() && self.confidence >= MIN_CONFIDENCE
    }
}

/// Detects orientation without any model.
pub fn detect_heuristic(image: &DynamicImage) -> Decision {
    let Some(probe) = Probe::new(image) else {
        return Decision::none();
    };

    // Score every candidate by rotating the probe so that *this* candidate
    // would be the upright frame, then measuring how much the result looks like
    // horizontal text. The candidate with the best score is the correction.
    let candidates = [
        Rotation::None,
        Rotation::Cw90,
        Rotation::Cw180,
        Rotation::Cw270,
    ];
    let mut scores = [(Rotation::None, 0.0f32, 0.0f32); 4];
    for (slot, rotation) in candidates.into_iter().enumerate() {
        let rotated = probe.rotated(rotation);
        let (score, structure) = rotated.text_score();
        scores[slot] = (rotation, score, structure);
    }

    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (best, best_score, best_structure) = scores[0];
    let (_, second_score, _) = scores[1];

    let margin = best_score - second_score;
    if best.is_none()
        || best_structure < MIN_LINE_STRUCTURE
        || margin < MIN_MARGIN
        || best_score <= 0.0
    {
        return Decision::none();
    }

    // Map the margin onto 0–1 without pretending it is a probability: a margin
    // of 0.30 is already a decisive separation on this scale.
    let confidence = (margin / 0.30).clamp(0.0, 1.0);
    Decision {
        rotation: best,
        confidence,
        source: "heuristic",
    }
}

/// Runs the optional orientation classifier.
///
/// Returns `Ok(None)` when the model was not downloaded, which is the normal
/// case for the bundled CPU pack. A model that fails to run is also reported as
/// absent: orientation is an improvement, never a reason to fail a page.
pub fn classify_with_model(
    models: &ModelSet,
    image: &DynamicImage,
) -> OcrResult<Option<(Rotation, f32)>> {
    let Some(session) = models.doc_ori.as_ref() else {
        return Ok(None);
    };

    let input = model_input(image);
    let tensor = ort::value::Tensor::from_array(([1usize, 3, 224, 224], input))?;
    let mut session = session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let outputs = session.run(ort::inputs![tensor])?;
    let (_, data) = outputs[0].try_extract_tensor::<f32>()?;
    if data.len() < 4 {
        return Ok(None);
    }

    // The PP-LCNet export ends in Softmax. Another export might stop at the
    // logits, so detect which one this is rather than softening twice: a
    // double softmax turns a 0.93 decision into a 0.45 one and the model then
    // never clears the confidence gate.
    let values = [data[0], data[1], data[2], data[3]];
    let sum: f32 = values.iter().sum();
    let looks_normalized =
        (sum - 1.0).abs() <= 0.02 && values.iter().all(|&value| (0.0..=1.0).contains(&value));
    let probabilities = if looks_normalized {
        values
    } else {
        let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let exps = values.map(|value| (value - max).exp());
        let total: f32 = exps.iter().sum();
        if !total.is_finite() || total <= 0.0 {
            return Ok(None);
        }
        exps.map(|value| value / total)
    };
    let mut best = 0usize;
    for index in 1..4 {
        if probabilities[index] > probabilities[best] {
            best = index;
        }
    }
    let confidence = probabilities[best];
    // The classifier predicts the clockwise rotation already present in the
    // page; the correction turns the other way. See the module docs.
    let present = [0u16, 90, 180, 270][best];
    Ok(Some((
        Rotation::from_degrees((360 - present) % 360),
        confidence,
    )))
}

/// Combines both signals. The model wins when it is confident; a low-confidence
/// model is ignored and the heuristic decides.
pub fn decide(image: &DynamicImage, model: Option<(Rotation, f32)>) -> Decision {
    let heuristic = detect_heuristic(image);
    let Some((rotation, confidence)) = model else {
        return heuristic;
    };
    if confidence < MODEL_MIN_CONFIDENCE {
        return heuristic;
    }
    if rotation == heuristic.rotation && heuristic.confidence >= MIN_CONFIDENCE {
        return Decision {
            rotation,
            confidence: confidence.max(heuristic.confidence),
            source: "model+heuristic",
        };
    }
    Decision {
        rotation,
        confidence,
        source: "model",
    }
}

/// Detects and applies the correction. Returns the page and what was done.
pub fn upright(image: &DynamicImage, model: Option<(Rotation, f32)>) -> (DynamicImage, Decision) {
    let decision = decide(image, model);
    if decision.should_rotate() {
        (decision.rotation.apply(image), decision)
    } else {
        (
            image.clone(),
            Decision {
                confidence: decision.confidence,
                ..decision
            },
        )
    }
}

/// 0–255 grayscale, downscaled so the long side is at most [`PROBE_MAX_SIDE`].
struct Probe {
    gray: GrayImage,
    /// Threshold that separated ink from paper in `gray`.
    threshold: u8,
}

impl Probe {
    fn new(image: &DynamicImage) -> Option<Self> {
        let (width, height) = (image.width(), image.height());
        if width.max(height) < MIN_PROBE_SIDE {
            return None;
        }
        let scale = (PROBE_MAX_SIDE as f32 / width.max(height) as f32).min(1.0);
        let probe_width = ((width as f32 * scale).round() as u32).max(1);
        let probe_height = ((height as f32 * scale).round() as u32).max(1);
        let gray = if scale < 1.0 {
            let source = image.to_luma8();
            image::imageops::resize(
                &source,
                probe_width,
                probe_height,
                image::imageops::FilterType::Triangle,
            )
        } else {
            image.to_luma8()
        };

        let threshold = otsu_threshold(&gray);
        let ink = |pixel: &Luma<u8>| pixel.0[0] <= threshold;
        let mut ink_pixels = 0u64;
        for pixel in gray.pixels() {
            if ink(pixel) {
                ink_pixels += 1;
            }
        }
        let total = (gray.width() as u64 * gray.height() as u64).max(1);
        let share = ink_pixels as f32 / total as f32;
        if share < MIN_INK_SHARE {
            // A blank page has nothing to orient.
            return None;
        }
        if share > MAX_INK_SHARE {
            // Mostly ink means a dark page or a photo with a dark background.
            // Inverting would turn the paper into "ink" and the statistics
            // would describe the background, not the text.
            return None;
        }
        Some(Self { gray, threshold })
    }

    fn rotated(&self, rotation: Rotation) -> Self {
        let gray = match rotation {
            Rotation::None => self.gray.clone(),
            Rotation::Cw90 => image::imageops::rotate90(&self.gray),
            Rotation::Cw180 => image::imageops::rotate180(&self.gray),
            Rotation::Cw270 => image::imageops::rotate270(&self.gray),
        };
        Self {
            gray,
            threshold: self.threshold,
        }
    }

    /// `(combined score, line structure)` for this candidate.
    fn text_score(&self) -> (f32, f32) {
        let (width, height) = (self.gray.width() as usize, self.gray.height() as usize);
        let binary: Vec<bool> = self
            .gray
            .pixels()
            .map(|pixel| pixel.0[0] <= self.threshold)
            .collect();
        let structure = line_structure(&binary, width, height);
        let baseline = baseline_offset(&binary, width, height);
        (structure + BASELINE_WEIGHT * baseline, structure)
    }
}

/// Share of near-empty rows inside the vertical extent of the text block.
///
/// Upright text is a stack of dense rows separated by empty ones, so a large
/// share of the rows between the first and the last ink row carry almost no
/// ink. Turn the page by 90 degrees and every row cuts through all the lines,
/// so the profile flattens and the share collapses. This is the signal that
/// distinguishes 0/180 from 90/270 on dense Arabic, where counting ink runs
/// per row does not separate the axes.
fn line_structure(binary: &[bool], width: usize, height: usize) -> f32 {
    if width == 0 || height == 0 {
        return 0.0;
    }
    let mut profile = vec![0u32; height];
    for y in 0..height {
        let row = &binary[y * width..(y + 1) * width];
        profile[y] = row.iter().filter(|&&ink| ink).count() as u32;
    }
    let Some(first) = profile.iter().position(|&ink| ink > 0) else {
        return 0.0;
    };
    let last = profile.iter().rposition(|&ink| ink > 0).unwrap_or(first);
    let block = &profile[first..=last];
    let max = block.iter().copied().max().unwrap_or(0);
    if max == 0 || block.len() < 4 {
        return 0.0;
    }
    let empty_limit = (max as f32 * 0.10) as u32;
    let empty = block.iter().filter(|&&ink| ink <= empty_limit).count();
    empty as f32 / block.len() as f32
}

/// Signed ink centroid offset inside each text band.
///
/// Positive means the ink sits below the band's centre (a normal baseline);
/// negative means above (the page is upside down). Bands taller than a quarter
/// of the page are skipped: they are photos, charts or a single giant glyph,
/// not text lines.
fn baseline_offset(binary: &[bool], width: usize, height: usize) -> f32 {
    let mut profile = vec![0u32; height];
    for y in 0..height {
        let mut count = 0u32;
        for x in 0..width {
            if binary[y * width + x] {
                count += 1;
            }
        }
        profile[y] = count;
    }
    let max = profile.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return 0.0;
    }
    let band_threshold = ((max as f32) * 0.10).ceil() as u32;
    let max_band_height = (height / 4).max(2);

    let mut weighted = 0.0f64;
    let mut weight = 0.0f64;
    let mut y = 0usize;
    while y < height {
        if profile[y] < band_threshold {
            y += 1;
            continue;
        }
        let start = y;
        while y < height && profile[y] >= band_threshold {
            y += 1;
        }
        let end = y; // exclusive
        let band_height = end - start;
        if band_height < 3 || band_height > max_band_height {
            continue;
        }
        let ink: u64 = profile[start..end].iter().map(|&value| value as u64).sum();
        if ink < 32 {
            continue;
        }
        let mut moment = 0.0f64;
        for (offset, &count) in profile[start..end].iter().enumerate() {
            moment += (start + offset) as f64 * count as f64 + 0.5 * count as f64;
        }
        let centroid = moment / ink as f64;
        let centre = (start as f64 + end as f64) / 2.0;
        let offset = (centroid - centre) / band_height as f64;
        weighted += offset * ink as f64;
        weight += ink as f64;
    }
    if weight <= 0.0 {
        return 0.0;
    }
    (weighted / weight).clamp(-0.5, 0.5) as f32
}

/// Otsu's threshold: the split that maximises the variance between the two
/// luminance classes. A fixed threshold fails on grey paper and on scans whose
/// white point is not 255.
pub(crate) fn otsu_threshold(gray: &GrayImage) -> u8 {
    let mut histogram = [0u32; 256];
    for pixel in gray.pixels() {
        histogram[pixel.0[0] as usize] += 1;
    }
    let total: u32 = histogram.iter().sum();
    if total == 0 {
        return 127;
    }
    let sum: f64 = (0..256)
        .map(|value| value as f64 * histogram[value] as f64)
        .sum();
    let mut sum_background = 0.0f64;
    let mut weight_background = 0u32;
    let mut best = 0.0f64;
    let mut threshold = 127u8;
    for (value, &count) in histogram.iter().enumerate() {
        weight_background += count;
        if weight_background == 0 {
            continue;
        }
        let weight_foreground = total - weight_background;
        if weight_foreground == 0 {
            break;
        }
        sum_background += value as f64 * count as f64;
        let mean_background = sum_background / weight_background as f64;
        let mean_foreground = (sum - sum_background) / weight_foreground as f64;
        let between = weight_background as f64
            * weight_foreground as f64
            * (mean_background - mean_foreground).powi(2);
        if between > best {
            best = between;
            threshold = value as u8;
        }
    }
    threshold
}

/// The classifier's preprocessing: resize the short side to 256, centre-crop
/// 224, ImageNet normalisation. This is the PP-LCNet recipe the export was
/// trained with; feeding it a stretched 224 square loses accuracy.
fn model_input(image: &DynamicImage) -> Vec<f32> {
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width().max(1), rgb.height().max(1));
    let scale = 256.0 / width.min(height) as f32;
    let resized_width = ((width as f32 * scale).round() as u32).max(224);
    let resized_height = ((height as f32 * scale).round() as u32).max(224);
    let resized = image::imageops::resize(
        &rgb,
        resized_width,
        resized_height,
        image::imageops::FilterType::Triangle,
    );
    let left = (resized_width - 224) / 2;
    let top = (resized_height - 224) / 2;
    let cropped = image::imageops::crop_imm(&resized, left, top, 224, 224).to_image();

    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];
    let mut data = Vec::with_capacity(3 * 224 * 224);
    for (&mean, &std) in MEAN.iter().zip(STD.iter()) {
        for y in 0..224 {
            for x in 0..224 {
                let pixel = cropped.get_pixel(x, y).0;
                let channel = MEAN
                    .iter()
                    .position(|&candidate| candidate == mean)
                    .unwrap_or(0);
                let value = pixel[channel] as f32 / 255.0;
                data.push((value - mean) / std);
            }
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Rotation, decide, detect_heuristic};
    use image::{DynamicImage, GenericImageView};

    fn fixture(name: &str) -> DynamicImage {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name);
        image::open(path).expect("fixture opens")
    }

    #[test]
    fn every_right_angle_is_recovered_on_a_real_text_page() {
        let upright = fixture("arabic_lines.png");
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
            let decision = detect_heuristic(&image);
            assert_eq!(
                decision.rotation, expected,
                "{quarter_turns} clockwise turn(s): confidence {} source {}",
                decision.confidence, decision.source
            );
            // An upright page is a deliberate zero: it needs no correction, so
            // there is no rotation confidence to report. Only a page that does
            // need turning must clear the threshold.
            if !expected.is_none() {
                assert!(
                    decision.confidence >= super::MIN_CONFIDENCE,
                    "{quarter_turns} turn(s): confidence {}",
                    decision.confidence
                );
            }
        }
    }

    #[test]
    fn a_blank_page_is_left_alone() {
        let blank = DynamicImage::new_rgb8(600, 800);
        let decision = detect_heuristic(&blank);
        assert_eq!(decision.rotation, Rotation::None);
        assert!(!decision.should_rotate());
    }

    #[test]
    fn a_page_of_solid_ink_is_not_given_a_direction() {
        // A photo or a black frame has no text lines; rotating it would be a
        // guess, and the line-structure gate must refuse.
        let mut image = DynamicImage::new_luma8(400, 400);
        for pixel in image.as_mut_luma8().expect("luma").pixels_mut() {
            pixel.0[0] = 0;
        }
        let decision = detect_heuristic(&image);
        assert_eq!(decision.rotation, Rotation::None);
    }

    #[test]
    fn a_low_confidence_model_does_not_override_the_heuristic() {
        let upright = fixture("arabic_lines.png");
        let decision = decide(&upright, Some((Rotation::Cw90, 0.40)));
        assert_eq!(decision.rotation, Rotation::None);
        assert_eq!(decision.source, "heuristic");

        let confident = decide(&upright, Some((Rotation::Cw90, 0.97)));
        assert_eq!(confident.rotation, Rotation::Cw90);
        assert_eq!(confident.source, "model");
    }

    #[test]
    fn a_rotated_page_is_turned_back_by_applying_the_decision() {
        let upright = fixture("arabic_lines.png");
        let sideways = upright.rotate90();
        let decision = detect_heuristic(&sideways);
        assert_eq!(decision.rotation, Rotation::Cw270);
        let corrected = decision.rotation.apply(&sideways);
        assert_eq!(corrected.dimensions(), upright.dimensions());
        // The pixels are a rotation of the original, not a resample.
        assert_eq!(corrected.to_rgb8().into_raw(), upright.to_rgb8().into_raw());
    }
}
