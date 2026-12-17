# ocr-rs

A local Windows OCR app built with Rust and GPUI. It combines [PP-DocLayoutV4](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx) and [PP-OCRv6 medium detection](https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx) with [PaddleOCR-VL 1.8](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8-GGUF) to recognize multilingual documents, including Korean text, vertical Japanese, mathematical expressions, tables and charts.

[Download for Windows](https://github.com/kirinonakar/ocr-rs/releases/latest)

![screenshot](screenshot.png)

The desktop app, CLI and MCP server share the same inference and export code. Inference runs on this computer without Python or a separate model server. Optional translation uses the [Hy-MT3](https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF) model and loads only when a translation is requested. The first model download requires an internet connection.

## Build on Windows x64

Install Rust with rustup, MSVC C++ build tools and a Windows SDK. This checkout pins the Rust toolchain in [rust-toolchain.toml](rust-toolchain.toml).

```powershell
cargo build --release --locked
.\target\release\ocr-rs.exe
```

For a smaller CLI without the desktop dependencies, run the following build. Its executable is in `target\cli`.

```powershell
cargo build --locked --profile cli --no-default-features --bin ocr-rs-cli
```

Keep `ocr-rs.exe` and `ocr-rs-cli.exe` together when distributing them. Install the x64 Visual C++ runtime if Windows reports a missing MSVC library. Vulkan acceleration requires a compatible GPU and driver.

## Desktop workflow

1. Open **Models**. Choose a model folder if needed and download approximately 4.06 GB, which includes the optional 1.91 GB Hy-MT3 translation model. The OCR models and runtime downloads alone total about 2.15 GB (decimal). Downloads resume from partial files and are checked against the SHA-256 hashes in [src/assets.json](src/assets.json). Changing the folder leaves the old files in place.
2. Open PDFs, images or ZIP archives, drop files on the window, or add a folder and its subfolders. Supported documents inside an archive are extracted and recognized together. The app loads installed models in the background at startup. **Ready** appears when loading finishes. The model stays resident until the app closes or you change the device or model folder.
3. Select **Auto layout** for mixed content. Other modes apply one recognition task to the entire page. Auto device selection tries Vulkan and falls back to CPU. PP-DocLayoutV4 and PP-OCRv6 use ONNX Runtime on CPU. Text-line detection runs concurrently with layout analysis and recognition. On Vulkan, auto mode decodes up to four regions concurrently and refills available slots. Set `OCR_RS_SERIAL=1` before starting the app to use a single decoder slot.
4. Run OCR. Compare the original on the left with **HTML** on the right. Switch to **MD** for rendered Markdown and LaTeX, or **Blocks** to inspect and copy individual regions. Box options include lines, regions and estimated character positions.
5. Drag a rectangle over a missed or incorrect region. Choose a recognition mode or press Enter to retry the enlarged region. Use Ctrl+Z to undo the most recent correction.
6. Copy the result as Markdown or save a file. Besides Markdown, HTML, PDF, JSON and plain text, the save menu exports the current page as PNG that matches the positioned HTML preview. **Batch** exports multiple formats to a chosen folder. Completed documents are reused and duplicate output names get numeric suffixes.

The arrow beside **Open files** lists the 12 most recent paths. **Clear recent files** removes that history. The original and HTML views scroll together at the same zoom level. In **Blocks**, use **Edit** beside Copy to correct the text. Keep tabs between columns in tables. Applying an empty edit removes the block. Ctrl+Z restores the previous page.

In settings, **Font** selects an installed font for results and exported HTML. Automatic mode prefers Noto Sans CJK JP, then uses a system fallback. HTML refers to local fonts without embedding them. **Skip existing PDF text** masks visible PDF outline glyphs in the OCR input while keeping the preview and original PDF intact. Text converted to vector paths or pixels can still be recognized. Without masking, positioned PDF glyphs can help correct circled letters and numbers. Scans use matching against available Windows fonts.

Cancel a PDF job with Esc or **Cancel**. Completed pages remain accessible in the open document. **Resume** processes the remaining pages. The app checks the source hash and restarts if the file changed. Closing the document or app discards unsaved in-memory progress.

Choose a target language under **Settings → Translation**. The options are Korean (default), English, Japanese, Simplified Chinese, Traditional Chinese, Spanish, French, German and Russian. Use the **Translate** switch next to the device selector in the toolbar to enable or disable translation for subsequent OCR runs. Turning it on also translates existing OCR results in open documents without running OCR again. Turning it off shows the original text. Switching back reuses the translation while the source and target language are unchanged. Copy and save use the displayed version. The app remembers the language even when translation is off. Translation runs after recognition and keeps the region and line boxes, so the layout stays the same; translated vertical text is written horizontally. Hy-MT3 loads on the first translation request and is not loaded at startup.

Open settings with Ctrl+, to change English/Korean UI and light/dark appearance. The first launch uses Korean on Korean-language Windows and English elsewhere. Ctrl+O opens files, Ctrl+Shift+O adds a folder, Ctrl+Enter starts OCR, Ctrl+S opens the save menu, and Page Up/Down changes pages. Ctrl+plus, Ctrl+minus and Ctrl+0 control zoom.

## Command line

```powershell
$ocr = '.\target\release\ocr-rs-cli.exe'
& $ocr models status
& $ocr models download --ocr-only # omit --ocr-only to include translation
& $ocr models verify
& $ocr ocr '.\scan.pdf' --pages '1,3-5' --dpi 180
& $ocr ocr '.\mixed.pdf' --skip-pdf-text -o '.\searchable.pdf'
& $ocr ocr '.\formula.png' --mode formula -o '.\equation.md'
& $ocr ocr '.\page.jpg' --device cpu --mode spotting -f json -q
& $ocr batch '.\report.pdf' '.\scans' -r -d '.\results' -f md,html,pdf,json
& $ocr ocr --help
```

The model location is resolved from `--model-dir`, then `OCR_RS_HOME`, then the folder selected in the app, defaulting to `%LOCALAPPDATA%\ocr-rs`. Use `--download` to install missing OCR assets before a job; it also installs the translation model if `--translate` is set. `--translate [LANGUAGE]` translates recognized text into a language name such as Korean or japanese, and defaults to Korean when no value is given. If translation is requested, the CLI checks that the model is present before recognition. The translation model is verified on first use. Single-file Markdown, plain text and JSON go to stdout unless a destination is provided. Batch stdout lists output paths. Errors and progress go to stderr. If a page fails, CLI OCR continues with the remaining pages. If cancelled, it keeps pages already completed. Partial file results have a separate name such as scan.partial.ocr.pdf and do not overwrite earlier results. A partial CLI run exits nonzero even when it saves usable output. Inspect stderr and JSON diagnostics. The repository includes a [CLI skill](skills/ocr-rs-cli/SKILL.md).

| Format | Contents |
| --- | --- |
| md | Reading order, headings, tables and LaTeX |
| html | Positioned, selectable OCR content with semantic markup and MathML. No embedded original page image. |
| pdf | Original PDF with an incremental invisible Unicode layer, or an image-backed searchable PDF. Unselected original PDF pages remain in the output. |
| json | Page sizes, blocks, reading order, quadrilaterals in source pixels from the top left, estimated positions and warnings |
| txt | Plain text |

The desktop app additionally saves the current page as PNG. CLI formats do not include PNG.

Inputs include PDF, PNG, JPEG, WebP, AVIF, BMP, TIFF, GIF and ZIP archives, whose supported members are extracted and processed together. For multi-frame images the first frame is used. Encrypted PDFs open in the desktop app, which asks for the password when it is needed. Treat OCR as a transcription to review, especially small punctuation, rotated text and complex formulas. Chart values can be exported as tables. Only supported solid bars are reconstructed as shapes. Native previews and browser fonts may differ. Set OCR_RS_TRACE=1 to diagnose automatic corrections. This can log recognized text, so avoid sharing traces from private documents.

## MCP

Copy JSON or Codex TOML from settings, or configure a stdio server manually. Use the actual installation path. Repeat `--allow-root` to restrict file access to specific directories. Omitting it allows paths accessible to the current process.

```json
{
  "mcpServers": {
    "ocr-rs": {
      "command": "D:/Apps/ocr-rs/ocr-rs-cli.exe",
      "args": ["mcp", "--allow-root", "D:/Scans"]
    }
  }
}
```

The server exposes `models_status`, `models_download`, `ocr` and `ocr_batch`. Use `path` for a single input or `paths` for a batch. Set `skip_pdf_text` to true to exclude existing visible PDF text. Set `include_boxes` for geometry. Set `translate` to a language name such as Korean to translate recognized text; Hy-MT3 loads on first use. Specify `output_dir` and `formats` for file exports. Omit `translate` for OCR only. Pass `{"ocr_only":true}` to `models_download` to skip the translation model. OCR tools share a `max_chars` inline result budget across the request (32,000 Unicode characters by default). For long documents, set `output_dir` and request the formats you need; oversized text and geometry are omitted from the reply, and the saved paths are returned. Without an output directory, an oversized result is reported as an error. Request JSON output for full boxes and warnings. Loaded models are released after five minutes without a tool request. If you cancel an OCR request with output_dir set, check that directory for partial files; a cancelled client may not receive the paths.

## Tests

```powershell
cargo test --release --locked
cargo clippy --all-targets --all-features -- -D warnings
.\tests\fixtures.ps1 tmp/fixtures
cargo test --release --test mcp -- --include-ignored
cargo test --features render-tests --bin ocr-rs render_recognized_page -- --ignored
```

The last two commands require installed models. The rendering test uses an offscreen GPU surface. Additional ignored tests use local sample files specified by `OCR_RS_TEST_PDF`, `OCR_RS_TEST_IMAGE` and `OCR_RS_SAMPLE_JSON`.

## License

The original ocr-rs code is distributed under the [MIT license](LICENSE). Third-party models, runtimes, fonts and dependencies retain their own licenses. The searchable PDF layer uses [Tesseract's glyphless font](https://github.com/tesseract-ocr/tesseract/blob/main/tessdata/pdf.ttf) under the [Apache 2.0 license](assets/tessdata-LICENSE.txt). The native runtime packages come from [llama.cpp](https://github.com/ggml-org/llama.cpp/releases/tag/b13171) and [ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0).
