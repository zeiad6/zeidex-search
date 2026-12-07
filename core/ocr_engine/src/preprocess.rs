//! Optional page preprocessing for difficult scans.
//!
//! The default is [`PreprocessConfig::auto`]: every step is *allowed*, but each
//! one runs only when a measurement on the page says it is needed. A clean
//! 300 DPI scan therefore comes back byte-identical, which is the property that
//! keeps this layer from quietly costing accuracy. [`PreprocessConfig::off`]
//! disables it entirely and [`PreprocessConfig::manual`] applies chosen steps
//! unconditionally for experiments.
//!
//! The measurements and the corrections both run on the full-resolution page.
//! A downscaled probe was tried first and rejected: it melts the two-pixel
//! strokes the denoise and sharpen gates look for, so every clean scan read as
//! washed out and was "corrected" anyway. Geometry-changing steps (upscale,
//! deskew) return a new page size, and the pipeline reports that size so region
//! boxes and the preview stay in one frame.
//!
//! Perspective correction is deliberately absent. It needs the page's four
//! corners, and the detector exposes axis-aligned line boxes, not a document
//! quad; warping on a guessed quad would distort exactly the pages it claims to
//! help. Illumination and shadow removal cover the lighting half of the same
//! problem.

use image::{DynamicImage, GrayImage, Rgb, RgbImage};
use serde::{Deserialize, Serialize};

/// One correction that was applied. Short names so the IPC payload stays small.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Upscale,
    Illumination,
    Denoise,
    Contrast,
    Sharpen,
    Deskew,
}

/// Which corrections are allowed.
#[derive(Clone, Copy, Debug)]
pub struct Steps {
    pub upscale: bool,
    pub illumination: bool,
    pub denoise: bool,
    pub contrast: bool,
    pub sharpen: bool,
    pub deskew: bool,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            upscale: true,
            illumination: true,
            denoise: true,
            contrast: true,
            sharpen: true,
            deskew: true,
        }
    }
}

/// How the pipeline prepares a page before detection.
#[derive(Clone, Copy, Debug)]
pub struct PreprocessConfig {
    pub enabled: bool,
    /// When true, a step runs only if its quality gate fires. When false, the
    /// enabled steps run unconditionally.
    pub auto: bool,
    pub steps: Steps,
}

impl Default for PreprocessConfig {
    fn default() -> Self {
        Self::auto()
    }
}

impl PreprocessConfig {
    /// Conservative default: measure, then correct only what is wrong.
    pub fn auto() -> Self {
        Self {
            enabled: true,
            auto: true,
            steps: Steps::default(),
        }
    }

    /// Leave every pixel untouched.
    pub fn off() -> Self {
        Self {
            enabled: false,
            auto: false,
            steps: Steps {
                upscale: false,
                illumination: false,
                denoise: false,
                contrast: false,
                sharpen: false,
                deskew: false,
            },
        }
    }

    /// Apply exactly these steps, without asking whether the page needs them.
    pub fn manual(steps: Steps) -> Self {
        Self {
            enabled: true,
            auto: false,
            steps,
        }
    }
}

/// The page after preprocessing, plus the steps that changed it.
pub struct Processed {
    /// `None` means every pixel is unchanged; callers should keep their own
    /// image instead of paying for a full-page copy.
    pub image: Option<DynamicImage>,
    pub steps: Vec<Step>,
}

impl Processed {
    fn unchanged() -> Self {
        Self {
            image: None,
            steps: Vec::new(),
        }
    }
}

/// The image the next step reads: the previous step's output, or the original.
fn source<'a>(current: &'a Option<DynamicImage>, original: &'a DynamicImage) -> &'a DynamicImage {
    current.as_ref().unwrap_or(original)
}

/// Runs the configured corrections.
pub fn apply(config: &PreprocessConfig, image: &DynamicImage) -> Processed {
    if !config.enabled {
        return Processed::unchanged();
    }

    let mut steps = Vec::new();
    let mut current: Option<DynamicImage> = None;

    // Measurements describe the page as it arrived. A deskew later rotates it,
    // but the gates below are about lighting, noise, contrast and blur, which
    // a fraction of a degree does not change.
    let metrics = Metrics::measure(image);

    if config.steps.upscale && (!config.auto || metrics.needs_upscale) {
        let (width, height) = (image.width(), image.height());
        let long_side = width.max(height);
        let factor = if long_side < 900 {
            3
        } else if long_side < 1600 {
            2
        } else {
            1
        };
        if factor > 1 {
            current = Some(source(&current, image).resize_exact(
                width * factor,
                height * factor,
                image::imageops::FilterType::Lanczos3,
            ));
            steps.push(Step::Upscale);
        }
    }

    if config.steps.illumination && (!config.auto || metrics.needs_illumination) {
        current = Some(illumination_correct(source(&current, image)));
        steps.push(Step::Illumination);
    }

    if config.steps.denoise && (!config.auto || metrics.needs_denoise) {
        current = Some(denoise(source(&current, image)));
        steps.push(Step::Denoise);
    }

    if config.steps.contrast && (!config.auto || metrics.needs_contrast) {
        current = Some(contrast_stretch(
            source(&current, image),
            metrics.low,
            metrics.high,
        ));
        steps.push(Step::Contrast);
    }

    if config.steps.sharpen && (!config.auto || metrics.needs_sharpen) {
        current = Some(unsharp(source(&current, image)));
        steps.push(Step::Sharpen);
    }

    if config.steps.deskew {
        let estimate = estimate_skew(source(&current, image));
        let threshold = if config.auto { 0.5 } else { MIN_SKEW_DEGREES };
        if estimate.abs() >= threshold {
            current = Some(rotate(source(&current, image), estimate));
            steps.push(Step::Deskew);
        }
    }

    match current {
        Some(image) => Processed {
            image: Some(image),
            steps,
        },
        None => Processed::unchanged(),
    }
}

/// Smaller tilts are within the recognizer's tolerance and rotating them only
/// blurs the page once more.
const MIN_SKEW_DEGREES: f32 = 0.35;

/// A long side below this is a thumbnail or a 72 DPI export; detection cannot
/// recover line structure that is not there, so it is enlarged first.
const UPSCALE_BELOW: u32 = 900;

/// Contrast range (2nd–98th percentile) below which the page is washed out.
const LOW_CONTRAST_RANGE: f32 = 110.0;

/// Isolated dark specks per pixel above which the page is speckled. A clean
/// scan is below 0.0005; salt noise and scanner dust are far above it.
const SPECKLE_LIMIT: f32 = 0.0012;

/// Background unevenness: the 90th–10th percentile spread of block paper
/// levels, as a fraction of full scale.
const UNEVEN_LIMIT: f32 = 0.09;

/// Edge gradient (mean |dx| + |dy| on ink pixels) below which text is soft.
const SHARPEN_BELOW: f32 = 46.0;

/// Darkest-to-paper spread below which a page has no ink at all.
const INK_SPAN_MIN: f32 = 20.0;

/// Paper level below which the page is a dark background or a photo, not a
/// document to clean.
const INK_MIN_PAPER: f32 = 60.0;

struct Metrics {
    low: f32,
    high: f32,
    needs_upscale: bool,
    needs_illumination: bool,
    needs_denoise: bool,
    needs_contrast: bool,
    needs_sharpen: bool,
}
impl Metrics {
    fn measure(image: &DynamicImage) -> Self {
        let gray = image.to_luma8();
        let (width, height) = (gray.width().max(1), gray.height().max(1));
        let histogram = histogram(&gray);
        let total = (width as f32 * height as f32).max(1.0);
        let low = percentile(&histogram, total, 0.02);
        let high = percentile(&histogram, total, 0.98);
        let paper = percentile(&histogram, total, 0.75);
        let span = (paper - low).max(0.0);
        // A page whose darkest 2% is almost as bright as its paper has no ink
        // to measure: blank sheets, white-on-white exports and dark photos all
        // land here and must not collect contrast or sharpen steps.
        let has_ink = span >= INK_SPAN_MIN && paper >= INK_MIN_PAPER;

        // Speckles and edge gradient are measured at full resolution. A probe
        // downscaled from a 300 DPI scan melts a two-pixel stroke into its
        // neighbours, which is precisely the evidence both gates look for;
        // on the probe every clean page reads as washed out.
        let dark_limit = paper - 70.0;
        let ink_limit = low + span * 0.25;
        let mut speckles = 0u64;
        let mut gradient = 0.0f64;
        let mut gradient_samples = 0u64;
        for y in 0..height {
            for x in 0..width {
                let value = gray.get_pixel(x, y).0[0] as f32;
                if value < dark_limit {
                    let mut neighbours_dark = 0u32;
                    for dy in -1i32..=1 {
                        for dx in -1i32..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            let px = (x as i32 + dx).clamp(0, width as i32 - 1) as u32;
                            let py = (y as i32 + dy).clamp(0, height as i32 - 1) as u32;
                            if (gray.get_pixel(px, py).0[0] as f32) < dark_limit {
                                neighbours_dark += 1;
                            }
                        }
                    }
                    if neighbours_dark == 0 {
                        speckles += 1;
                    }
                }
                if has_ink && value <= ink_limit && x + 1 < width && y + 1 < height {
                    let dx = value - gray.get_pixel(x + 1, y).0[0] as f32;
                    let dy = value - gray.get_pixel(x, y + 1).0[0] as f32;
                    gradient += (dx.abs() + dy.abs()) as f64;
                    gradient_samples += 1;
                }
            }
        }
        let speckle_share = speckles as f32 / total;
        let gradient = if gradient_samples > 0 {
            (gradient / gradient_samples as f64) as f32
        } else {
            255.0
        };

        // Illumination is a low-frequency effect, so the probe is the right
        // input here: block paper levels on the full page cost more and say
        // the same thing.
        let probe = probe(image, 512);
        let block = (width.min(height) / 18).clamp(16, 64);
        let (_, _, levels) = block_levels(&probe, block);
        let mut sorted = levels;
        sorted.sort_by(f32::total_cmp);
        let uneven = if sorted.is_empty() {
            0.0
        } else {
            let low = sorted[sorted.len() / 10];
            let high = sorted[(sorted.len() * 9 / 10).min(sorted.len() - 1)];
            (high - low) / 255.0
        };

        Self {
            low,
            high,
            needs_upscale: width.max(height) < UPSCALE_BELOW,
            needs_illumination: uneven > UNEVEN_LIMIT && paper > 120.0,
            needs_denoise: speckle_share > SPECKLE_LIMIT,
            needs_contrast: has_ink && span < LOW_CONTRAST_RANGE,
            needs_sharpen: has_ink && gradient < SHARPEN_BELOW && paper > 120.0,
        }
    }
}

fn probe(image: &DynamicImage, max_side: u32) -> GrayImage {
    let gray = image.to_luma8();
    let long = gray.width().max(gray.height());
    if long <= max_side {
        return gray;
    }
    let scale = max_side as f32 / long as f32;
    let width = ((gray.width() as f32 * scale).round() as u32).max(1);
    let height = ((gray.height() as f32 * scale).round() as u32).max(1);
    image::imageops::resize(&gray, width, height, image::imageops::FilterType::Triangle)
}

fn histogram(gray: &GrayImage) -> [u32; 256] {
    let mut histogram = [0u32; 256];
    for pixel in gray.pixels() {
        histogram[pixel.0[0] as usize] += 1;
    }
    histogram
}

fn percentile(histogram: &[u32; 256], total: f32, fraction: f32) -> f32 {
    let target = total * fraction;
    let mut seen = 0u32;
    for (value, &count) in histogram.iter().enumerate() {
        seen += count;
        if seen as f32 >= target {
            return value as f32;
        }
    }
    255.0
}

/// Paper level per block, used to undo a lighting gradient without touching
/// ink. The 75th percentile ignores the dark minority (text) in a block.
fn block_levels(gray: &GrayImage, block: u32) -> (u32, u32, Vec<f32>) {
    let block = block.max(8);
    let columns = gray.width().div_ceil(block).max(1);
    let rows = gray.height().div_ceil(block).max(1);
    let mut levels = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        for column in 0..columns {
            let x0 = column * block;
            let y0 = row * block;
            let x1 = (x0 + block).min(gray.width());
            let y1 = (y0 + block).min(gray.height());
            let mut histogram = [0u32; 256];
            let mut count = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    histogram[gray.get_pixel(x, y).0[0] as usize] += 1;
                    count += 1;
                }
            }
            levels.push(percentile(&histogram, count.max(1) as f32, 0.75));
        }
    }
    (columns, rows, levels)
}

/// Divides out the paper level, a smooth low-frequency estimate of the
/// illumination. Ink keeps its shape and the paper becomes white.
fn illumination_correct(image: &DynamicImage) -> DynamicImage {
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let gray = image.to_luma8();
    let block = (width.min(height) / 18).clamp(16, 64);
    let (columns, rows, levels) = block_levels(&gray, block);
    let mut out = RgbImage::new(width, height);
    for y in 0..height {
        let gy = (y as f32 / block as f32 - 0.5).clamp(0.0, rows as f32 - 1.0);
        let y0 = gy.floor() as u32;
        let y1 = (y0 + 1).min(rows - 1);
        let fy = gy - y0 as f32;
        for x in 0..width {
            let gx = (x as f32 / block as f32 - 0.5).clamp(0.0, columns as f32 - 1.0);
            let x0 = gx.floor() as u32;
            let x1 = (x0 + 1).min(columns - 1);
            let fx = gx - x0 as f32;
            let top = levels[(y0 * columns + x0) as usize] * (1.0 - fx)
                + levels[(y0 * columns + x1) as usize] * fx;
            let bottom = levels[(y1 * columns + x0) as usize] * (1.0 - fx)
                + levels[(y1 * columns + x1) as usize] * fx;
            let background = (top * (1.0 - fy) + bottom * fy).clamp(80.0, 255.0);
            let gain = 255.0 / background;
            let pixel = rgb.get_pixel(x, y);
            out.put_pixel(
                x,
                y,
                Rgb([
                    (pixel.0[0] as f32 * gain).clamp(0.0, 255.0) as u8,
                    (pixel.0[1] as f32 * gain).clamp(0.0, 255.0) as u8,
                    (pixel.0[2] as f32 * gain).clamp(0.0, 255.0) as u8,
                ]),
            );
        }
    }
    DynamicImage::ImageRgb8(out)
}

/// 3×3 median per channel. Removes scanner speckle and JPEG mosquito noise
/// without the edge softening a blur would cause.
fn denoise(image: &DynamicImage) -> DynamicImage {
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let mut out = RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let mut channels = [[0u8; 9]; 3];
            let mut index = 0usize;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let sample = rgb.get_pixel(
                        (x as i32 + dx).clamp(0, width as i32 - 1) as u32,
                        (y as i32 + dy).clamp(0, height as i32 - 1) as u32,
                    );
                    for (channel, values) in channels.iter_mut().enumerate() {
                        values[index] = sample.0[channel];
                    }
                    index += 1;
                }
            }
            for values in &mut channels {
                values.sort_unstable();
            }
            out.put_pixel(x, y, Rgb([channels[0][4], channels[1][4], channels[2][4]]));
        }
    }
    DynamicImage::ImageRgb8(out)
}

fn contrast_stretch(image: &DynamicImage, low: f32, high: f32) -> DynamicImage {
    let span = (high - low).max(1.0);
    let mut rgb = image.to_rgb8();
    for pixel in rgb.pixels_mut() {
        for value in &mut pixel.0 {
            *value = ((*value as f32 - low) / span * 255.0).clamp(0.0, 255.0) as u8;
        }
    }
    DynamicImage::ImageRgb8(rgb)
}

/// Unsharp mask: add a fraction of the difference between the page and a 3×3
/// box blur back to the page. Small amount; the goal is to recover scanner
/// softness, not to invent edges.
fn unsharp(image: &DynamicImage) -> DynamicImage {
    const AMOUNT: f32 = 0.55;
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let mut out = RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let center = rgb.get_pixel(x, y);
            let mut sum = [0u32; 3];
            let mut count = 0u32;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let sample = rgb.get_pixel(
                        (x as i32 + dx).clamp(0, width as i32 - 1) as u32,
                        (y as i32 + dy).clamp(0, height as i32 - 1) as u32,
                    );
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += sample.0[channel] as u32;
                    }
                    count += 1;
                }
            }
            let mut pixel = [0u8; 3];
            for channel in 0..3 {
                let blur = sum[channel] as f32 / count as f32;
                let value = center.0[channel] as f32 + AMOUNT * (center.0[channel] as f32 - blur);
                pixel[channel] = value.clamp(0.0, 255.0) as u8;
            }
            out.put_pixel(x, y, Rgb(pixel));
        }
    }
    DynamicImage::ImageRgb8(out)
}

/// Estimates the clockwise tilt of the text lines, in degrees.
///
/// Rotating the page by the returned angle makes the row profile sharpest,
/// which is what straight horizontal lines produce. A page with no text-like
/// structure returns 0 rather than a random angle.
pub fn estimate_skew(image: &DynamicImage) -> f32 {
    const RANGE: f32 = 4.0;
    const STEP: f32 = 0.25;
    let gray = probe(image, 320);
    if gray.width().min(gray.height()) < 32 {
        return 0.0;
    }
    let histogram = histogram(&gray);
    let total = (gray.width() * gray.height()) as f32;
    let threshold = crate::orientation::otsu_threshold(&gray);
    let ink: u64 = histogram[..=threshold as usize]
        .iter()
        .map(|&count| count as u64)
        .sum();
    let share = ink as f32 / total.max(1.0);
    if !(0.003..=0.5).contains(&share) {
        return 0.0;
    }
    let binary: Vec<bool> = gray.pixels().map(|pixel| pixel.0[0] <= threshold).collect();
    let width = gray.width() as usize;
    let height = gray.height() as usize;
    let base = profile_sharpness(&binary, width, height);
    if base < 1.0 {
        return 0.0;
    }
    let mut best_angle = 0.0f32;
    let mut best_score = base;
    let mut angle = -RANGE;
    while angle <= RANGE + f32::EPSILON {
        if angle.abs() > 0.01 {
            let rotated = rotate_binary(&binary, width, height, angle);
            let score = profile_sharpness(&rotated.binary, rotated.width, rotated.height);
            if score > best_score * 1.02 {
                best_score = score;
                best_angle = angle;
            }
        }
        angle += STEP;
    }
    best_angle
}

fn profile_sharpness(binary: &[bool], width: usize, height: usize) -> f32 {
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
    let mean = profile.iter().map(|&value| value as f64).sum::<f64>() / height as f64;
    let variance = profile
        .iter()
        .map(|&value| {
            let delta = value as f64 - mean;
            delta * delta
        })
        .sum::<f64>()
        / height as f64;
    variance as f32
}

struct RotatedBinary {
    binary: Vec<bool>,
    width: usize,
    height: usize,
}

/// Nearest-neighbour rotation used only by the skew estimator, so the estimate
/// and the full-resolution correction share one sign convention: positive is
/// clockwise.
fn rotate_binary(binary: &[bool], width: usize, height: usize, degrees: f32) -> RotatedBinary {
    let theta = degrees.to_radians();
    let (sin, cos) = theta.sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let corners = [
        rotate_point(0.0, 0.0, cx, cy, sin, cos),
        rotate_point(width as f32, 0.0, cx, cy, sin, cos),
        rotate_point(0.0, height as f32, cx, cy, sin, cos),
        rotate_point(width as f32, height as f32, cx, cy, sin, cos),
    ];
    let min_x = corners
        .iter()
        .map(|point| point.0)
        .fold(f32::INFINITY, f32::min);
    let min_y = corners
        .iter()
        .map(|point| point.1)
        .fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|point| point.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners
        .iter()
        .map(|point| point.1)
        .fold(f32::NEG_INFINITY, f32::max);
    let out_width = (max_x - min_x).ceil().max(1.0) as usize;
    let out_height = (max_y - min_y).ceil().max(1.0) as usize;
    let mut out = vec![false; out_width * out_height];
    let out_cx = out_width as f32 / 2.0;
    let out_cy = out_height as f32 / 2.0;
    for y in 0..out_height {
        for x in 0..out_width {
            let (sx, sy) = rotate_point(
                x as f32 + 0.5 - out_cx,
                y as f32 + 0.5 - out_cy,
                0.0,
                0.0,
                -sin,
                cos,
            );
            let sx = sx + cx;
            let sy = sy + cy;
            if sx >= 0.0 && sy >= 0.0 && sx < width as f32 && sy < height as f32 {
                let index = sy as usize * width + sx as usize;
                out[y * out_width + x] = binary[index];
            }
        }
    }
    RotatedBinary {
        binary: out,
        width: out_width,
        height: out_height,
    }
}

fn rotate_point(x: f32, y: f32, cx: f32, cy: f32, sin: f32, cos: f32) -> (f32, f32) {
    let dx = x - cx;
    let dy = y - cy;
    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
}

/// Bilinear clockwise rotation with a white canvas, used for the final deskew.
pub fn rotate(image: &DynamicImage, degrees: f32) -> DynamicImage {
    if degrees.abs() < f32::EPSILON {
        return image.clone();
    }
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    let theta = degrees.to_radians();
    let (sin, cos) = theta.sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let corners = [
        rotate_point(0.0, 0.0, cx, cy, sin, cos),
        rotate_point(width as f32, 0.0, cx, cy, sin, cos),
        rotate_point(0.0, height as f32, cx, cy, sin, cos),
        rotate_point(width as f32, height as f32, cx, cy, sin, cos),
    ];
    let min_x = corners.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    let max_x = corners
        .iter()
        .map(|p| p.0)
        .fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max);
    let out_width = (max_x - min_x).ceil().max(1.0) as u32;
    let out_height = (max_y - min_y).ceil().max(1.0) as u32;
    let out_cx = out_width as f32 / 2.0;
    let out_cy = out_height as f32 / 2.0;
    let mut out = RgbImage::from_pixel(out_width, out_height, Rgb([255, 255, 255]));
    for y in 0..out_height {
        for x in 0..out_width {
            let (sx, sy) = rotate_point(
                x as f32 + 0.5 - out_cx,
                y as f32 + 0.5 - out_cy,
                0.0,
                0.0,
                -sin,
                cos,
            );
            let sx = sx + cx;
            let sy = sy + cy;
            if sx < -1.0 || sy < -1.0 || sx > width as f32 || sy > height as f32 {
                continue;
            }
            let pixel = sample_bilinear(&rgb, sx - 0.5, sy - 0.5);
            out.put_pixel(x, y, pixel);
        }
    }
    DynamicImage::ImageRgb8(out)
}

fn sample_bilinear(image: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    let (width, height) = (image.width() as i32, image.height() as i32);
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let mut channels = [0u8; 3];
    for (channel, slot) in channels.iter_mut().enumerate() {
        let sample = |px: i32, py: i32| -> f32 {
            let px = px.clamp(0, width - 1);
            let py = py.clamp(0, height - 1);
            image.get_pixel(px as u32, py as u32).0[channel] as f32
        };
        let top = sample(x0, y0) * (1.0 - fx) + sample(x0 + 1, y0) * fx;
        let bottom = sample(x0, y0 + 1) * (1.0 - fx) + sample(x0 + 1, y0 + 1) * fx;
        *slot = (top * (1.0 - fy) + bottom * fy).clamp(0.0, 255.0) as u8;
    }
    Rgb(channels)
}

/// Writes a luma image for the tests; kept out of the production API.
#[cfg(test)]
fn test_page(width: u32, height: u32) -> DynamicImage {
    use image::Luma;
    let mut image = GrayImage::from_pixel(width, height, Luma([245]));
    for y in (60..height - 60).step_by(46) {
        for x in 60..width - 60 {
            image.put_pixel(x, y, Luma([30]));
            if x + 1 < width {
                image.put_pixel(x + 1, y, Luma([30]));
            }
        }
    }
    DynamicImage::ImageLuma8(image)
}

#[cfg(test)]
mod tests {
    use super::{
        DynamicImage, PreprocessConfig, Processed, Step, apply, estimate_skew, rotate, test_page,
    };
    use image::GenericImageView;

    fn output<'a>(processed: &'a Processed, original: &'a DynamicImage) -> &'a DynamicImage {
        processed.image.as_ref().unwrap_or(original)
    }

    #[test]
    fn a_clean_page_is_returned_untouched() {
        let page = test_page(1240, 1754);
        let processed = apply(&PreprocessConfig::auto(), &page);
        assert!(processed.steps.is_empty(), "{:?}", processed.steps);
        assert!(
            processed.image.is_none(),
            "an unchanged page must not be copied"
        );
        assert_eq!(output(&processed, &page).dimensions(), page.dimensions());
        assert_eq!(
            output(&processed, &page).to_luma8().into_raw(),
            page.to_luma8().into_raw()
        );
    }

    #[test]
    fn switching_preprocessing_off_is_a_guaranteed_no_op() {
        let page = test_page(600, 800);
        let processed = apply(&PreprocessConfig::off(), &page);
        assert!(processed.steps.is_empty());
        assert!(processed.image.is_none());
        assert_eq!(output(&processed, &page).dimensions(), page.dimensions());
    }

    #[test]
    fn a_small_page_is_enlarged_for_detection() {
        let page = test_page(500, 700);
        let processed = apply(
            &PreprocessConfig::manual(super::Steps {
                upscale: true,
                ..super::Steps::default()
            }),
            &page,
        );
        assert!(processed.steps.contains(&Step::Upscale));
        assert!(output(&processed, &page).width() > page.width());
    }

    #[test]
    fn a_dark_gradient_is_flattened() {
        let page = test_page(900, 1200);
        let mut rgb = page.to_rgb8();
        for pixel in rgb.pixels_mut() {
            // Left side sits in shadow, right side is lit.
            let shade = 0.72 + 0.28 * (pixel.0[0] as f32 / 900.0);
            for channel in 0..3 {
                pixel.0[channel] = (pixel.0[channel] as f32 * shade).clamp(0.0, 255.0) as u8;
            }
        }
        let shaded = DynamicImage::ImageRgb8(rgb);
        let processed = apply(
            &PreprocessConfig::manual(super::Steps {
                illumination: true,
                ..super::Steps::default()
            }),
            &shaded,
        );
        assert!(processed.steps.contains(&Step::Illumination));
        // The paper on the left and on the right must end up close together.
        let output = output(&processed, &shaded).to_luma8();
        let left = output.get_pixel(40, 40).0[0] as i32;
        let right = output.get_pixel(860, 40).0[0] as i32;
        assert!((left - right).abs() < 45, "left {left} right {right}");
    }

    #[test]
    fn isolated_speckle_is_cleaned_only_when_it_is_present() {
        let mut page = test_page(900, 1200).to_luma8();
        for (index, pixel) in page.pixels_mut().enumerate() {
            if index % 7 == 0 && pixel.0[0] > 200 {
                pixel.0[0] = 20;
            }
        }
        let noisy = DynamicImage::ImageLuma8(page);
        let processed = apply(&PreprocessConfig::auto(), &noisy);
        assert!(
            processed.steps.contains(&Step::Denoise),
            "{:?}",
            processed.steps
        );
    }

    #[test]
    fn a_soft_page_is_sharpened() {
        let sharp = test_page(900, 1200);
        // Downsample and blow back up: the lines survive but their edges are
        // spread over several pixels, which is what a soft scan looks like.
        let blurred = sharp
            .resize_exact(300, 400, image::imageops::FilterType::Triangle)
            .resize_exact(900, 1200, image::imageops::FilterType::Triangle);
        let processed = apply(&PreprocessConfig::auto(), &blurred);
        assert!(
            processed.steps.contains(&Step::Sharpen),
            "{:?}",
            processed.steps
        );
    }

    #[test]
    fn deskew_finds_and_removes_a_small_tilt() {
        let page = test_page(900, 1200);
        let tilted = rotate(&page, 2.0);
        let estimate = estimate_skew(&tilted);
        assert!(
            (estimate + 2.0).abs() <= 0.5,
            "estimated {estimate} for a +2° page"
        );
        let corrected = rotate(&tilted, estimate);
        assert!(
            estimate_skew(&corrected).abs() < 0.5,
            "residual skew after correction"
        );
    }

    #[test]
    fn a_page_without_lines_has_no_skew_estimate() {
        let blank = DynamicImage::new_luma8(600, 800);
        assert_eq!(estimate_skew(&blank), 0.0);
    }
}
