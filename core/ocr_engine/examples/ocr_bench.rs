//! Times a page through the real OCR pipeline and prints peak memory.
//!
//! This is the measuring stick behind the numbers in the release report: it
//! loads the real models, reads one image or PDF with the production defaults,
//! and reports wall time per stage plus the process high-water RSS. Run it in
//! release mode for numbers worth quoting.
//!
//! ```text
//! ORT_DYLIB_PATH=... ZEIDEX_MODELS_DIR=... \
//!   cargo run --release -p zeidex-ocr --example ocr_bench -- page.png
//! ```
//!
//! `--off` disables preprocessing, which is the comparison for "what does the
//! new pixel work cost". A second positional argument is a repeat count.

use std::path::{Path, PathBuf};

use image::GenericImageView;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use zeidex_ocr::pipeline::{OcrEngine, OcrEngineConfig};
use zeidex_ocr::preprocess::PreprocessConfig;

/// The CPUs this process is actually allowed to run on.
///
/// A benchmark without this line is not reproducible: the same build measured
/// 1.5 s/page on eight cores and 9.2 s/page on three little ones. The mask is
/// what makes two runs comparable, so it is printed, not assumed.
fn cpu_mask() -> String {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(line) = status
            .lines()
            .find(|line| line.starts_with("Cpus_allowed_list:"))
        {
            return line.split_whitespace().nth(1).unwrap_or("?").to_string();
        }
    }
    format!(
        "{} logical",
        std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
    )
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|line| line.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

/// Peak resident set size in KiB, from the kernel's own counter.
fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse().ok())
}

fn format_duration(duration: Duration) -> String {
    if duration.as_secs() > 0 {
        format!("{:.2} s", duration.as_secs_f64())
    } else {
        format!("{:.0} ms", duration.as_secs_f64() * 1000.0)
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(page) = args.next() else {
        return Err("usage: ocr_bench <image|pdf> [repeats] [--off]".into());
    };
    let mut repeats = 1usize;
    let mut preprocess_off = false;
    for argument in args {
        if argument == "--off" {
            preprocess_off = true;
        } else {
            repeats = argument.parse().map_err(|_| "repeats must be a number")?;
        }
    }

    let models_dir =
        std::env::var("ZEIDEX_MODELS_DIR").unwrap_or_else(|_| "third_party/models".to_string());
    let pdfium = std::env::var("ZEIDEX_PDFIUM_LIB").ok().map(PathBuf::from);
    let config = OcrEngineConfig {
        models_dir: PathBuf::from(models_dir),
        pdfium_library: pdfium.clone(),
        ..Default::default()
    };

    let load_start = Instant::now();
    let mut engine = OcrEngine::new(config)?;
    let load = load_start.elapsed();
    if preprocess_off {
        engine = engine.with_preprocess(PreprocessConfig::off());
    }

    let path = Path::new(&page);
    let is_pdf = page.to_ascii_lowercase().ends_with(".pdf");
    let progress = |_| {};
    let cancel = AtomicBool::new(false);

    // Rendering is a separate cost from recognition, and on a 300 DPI A4 page it
    // is not small. Time one render on its own so a slow PDF can be attributed
    // to pdfium or to the models instead of guessed at.
    if is_pdf {
        if let Ok(Some(pdfium)) = zeidex_ocr::pdf::shared_pdfium(pdfium.as_deref()) {
            let document = zeidex_ocr::pdf::load_document(&pdfium, path)?;
            let start = Instant::now();
            let rendered = zeidex_ocr::pdf::render_document_page(&document, 0, 300.0)?;
            let (width, height) = rendered.dimensions();
            println!(
                "render page 1:   {} ({width}x{height})",
                format_duration(start.elapsed())
            );
        }
    }

    // First pass is warm-up: session allocation and code pages are not part of
    // the per-page cost a user feels on a long document.
    let warm_start = Instant::now();
    let mut pages = if is_pdf {
        engine.process_pdf_cancellable(path, &cancel, &progress)?
    } else {
        vec![engine.process_image(path)?]
    };
    let warm_up = warm_start.elapsed();

    let mut total = Duration::ZERO;
    for _ in 0..repeats {
        let start = Instant::now();
        pages = if is_pdf {
            engine.process_pdf_cancellable(path, &cancel, &progress)?
        } else {
            vec![engine.process_image(path)?]
        };
        total += start.elapsed();
    }

    let per_page = total / (repeats * pages.len().max(1)) as u32;
    let characters: usize = pages.iter().map(|page| page.text.chars().count()).sum();
    let failed = pages.iter().filter(|page| page.error.is_some()).count();

    println!("file:            {page}");
    println!("cpu mask:        {}", cpu_mask());
    println!("load average:    {}", load_average());
    println!(
        "ort threads:     {}",
        std::env::var("ZEIDEX_ORT_THREADS").unwrap_or_else(|_| "default".to_string())
    );
    println!(
        "pages in flight: {}",
        std::env::var("ZEIDEX_PDF_PAGES").unwrap_or_else(|_| "default".to_string())
    );
    println!("pages:           {}", pages.len());
    println!("characters:      {characters}");
    println!("failed pages:    {failed}");
    println!("model load:      {}", format_duration(load));
    println!("first pass:      {}", format_duration(warm_up));
    println!(
        "steady state:    {} over {repeats} run(s)",
        format_duration(total)
    );
    println!("per page:        {}", format_duration(per_page));
    if let Some(rss) = peak_rss_kib() {
        println!("peak RSS:        {:.1} MiB", rss as f64 / 1024.0);
    }
    for page in pages.iter().take(3) {
        println!(
            "  page {}: source={:?} rotation={} preprocess={:?} chars={}",
            page.page_index + 1,
            page.source,
            page.rotation_degrees,
            page.preprocess,
            page.text.chars().count()
        );
    }
    Ok(())
}
