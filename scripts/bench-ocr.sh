#!/usr/bin/env bash
# Runs the OCR benchmark in the two configurations the report compares:
# default (auto preprocessing) and --off, on a single page and a two-page PDF.
set -euo pipefail
cd /root/Downloads/Zeidexsearch

export ORT_DYLIB_PATH=/root/Downloads/Zeidexsearch/src-tauri/resources/lib/libonnxruntime.so
export ZEIDEX_MODELS_DIR=/root/Downloads/Zeidexsearch/third_party/models
export ZEIDEX_PDFIUM_LIB=/root/Downloads/Zeidexsearch/src-tauri/resources/lib/libpdfium.so

BIN=core/target/release/examples/ocr_bench
cargo build --release --manifest-path core/Cargo.toml -p zeidex-ocr --example ocr_bench

run() {
    echo "### $*"
    "$BIN" "$@"
    echo
}

run core/ocr_engine/tests/fixtures/table.png 5
run core/ocr_engine/tests/fixtures/table.png 5 --off
run core/ocr_engine/tests/fixtures/photo-table.jpg 3
run core/ocr_engine/tests/fixtures/table.pdf 3
# Five copies of the page, assembled with pdfunite, to price the multipage path
# (render, orient, preprocess, detect, recognize, merge) rather than one page.
run /tmp/opencode/table-5pages.pdf 2
