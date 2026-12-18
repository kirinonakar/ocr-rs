# ocr-rs

A local Windows OCR app built with Rust and GPUI. It combines [PP-DocLayoutV4](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx), [PP-OCRv6 medium detection](https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx) and [PaddleOCR-VL 1.8](https://huggingface.co/PaddlePaddle/PaddleOCR-VL-1.8-GGUF) to recognize multilingual documents, including Korean text, vertical Japanese, mathematical expressions, tables and charts.

[Download for Windows](https://github.com/kirinonakar/ocr-rs/releases/latest)

![screenshot](screenshot.png)

The desktop app, CLI and MCP server share the same inference and export code. Inference runs on this computer without Python or a separate model server. Optional translation uses the [Hy-MT3](https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF) model and loads only when a translation is requested. The first model download requires an internet connection.

## Build on Windows x64

Install Rust with rustup, MSVC C++ build tools and a Windows SDK. The toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml).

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

1. Open **Models** and download the models: about 2.15 GB for OCR alone, or 4.06 GB including the optional Hy-MT3 translation model. Changing the folder leaves the old files in place.
2. Open PDFs, images or ZIP archives, drop files on the window, or add a folder and its subfolders. **Ready** appears when the installed models finish loading in the background.
3. Choose **Auto layout** for mixed content, or one recognition task for the whole page. Auto device selection tries Vulkan and falls back to CPU.
4. Run OCR and compare the original with **HTML**, rendered **MD** with LaTeX, or individual **Blocks**. Box options include lines, regions and estimated character positions.
5. Double-click a region in the **HTML** preview to edit its text. Press Ctrl+Enter to apply or Esc to cancel. Keep the rows and tab-separated columns when editing a table. To retry OCR, drag a rectangle over the original and press Enter. Ctrl+Z undoes the most recent correction.
6. Copy the result as Markdown or save it. **Batch** exports multiple formats to a chosen folder.

In **Blocks**, **Edit** corrects a block's text (an empty edit removes the block), and Ctrl+Z restores the previous page. Cancel a PDF job with Esc or **Cancel**; **Resume** processes the remaining pages.

Choose a target language under **Settings → Translation** and use the **Translate** switch in the toolbar. Turning it on translates existing results without running OCR again; turned off, the original text is shown. Copy and save use the displayed version.

Click the clipboard button beside **Original** or press Ctrl+V outside the text editor to open a copied image in a new tab. Closing the tab removes the temporary image.

Open settings with Ctrl+, to change English/Korean UI and light/dark appearance. Ctrl+O opens files, Ctrl+Shift+O adds a folder, Ctrl+Enter starts OCR, Ctrl+S opens the save menu, and Page Up/Down changes pages. Ctrl+plus, Ctrl+minus and Ctrl+0 control zoom.

## Command line

```powershell
$ocr = '.\target\release\ocr-rs-cli.exe'
& $ocr models download        # --ocr-only skips translation
& $ocr ocr '.\scan.pdf' --pages '1,3-5'
& $ocr ocr '.\formula.png' --mode formula -o '.\equation.md'
& $ocr batch '.\report.pdf' '.\scans' -r -d '.\results' -f md,html,pdf,json
& $ocr ocr --help
```

Models are resolved from `--model-dir`, then `OCR_RS_HOME`, then the folder selected in the app, defaulting to `%LOCALAPPDATA%\ocr-rs`. `--translate [LANGUAGE]` translates recognized text (Korean by default). Single-file Markdown, text and JSON go to stdout unless a destination is given; errors and progress go to stderr. Partial results get a separate name and do not overwrite earlier output.

| Format | Contents |
| --- | --- |
| md | Reading order, headings, tables and LaTeX |
| html | Positioned, selectable HTML with semantic markup and MathML |
| pdf | Original PDF with an invisible text layer, or an image-backed searchable PDF |
| json | Page sizes, blocks, reading order, boxes and warnings |
| txt | Plain text |

The desktop app also saves the current page as PNG. Inputs include PDF, PNG, JPEG, WebP, AVIF, BMP, TIFF, GIF and ZIP archives. Treat OCR as a transcription to review, especially small punctuation, rotated text and complex formulas. Chart values can be exported as tables.

## MCP

Copy JSON or Codex TOML from settings, or configure a stdio server manually. Use the actual installation path. Repeat `--allow-root` to restrict file access to specific directories.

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

The server exposes `models_status`, `models_download`, `ocr` and `ocr_batch`. Use `path` for a single input or `paths` for a batch, `output_dir` and `formats` for file exports, and `translate` for translation. Long results follow a `max_chars` budget; set `output_dir` to save oversized output and receive the saved paths.

## Tests

```powershell
cargo test --release --locked
cargo clippy --all-targets --all-features -- -D warnings
.\tests\fixtures.ps1 tmp/fixtures
cargo test --release --test mcp -- --include-ignored
```

Tests marked ignored require installed models and, for some, local sample files.

## License

The original ocr-rs code is distributed under the [MIT license](LICENSE). Third-party models, runtimes, fonts and dependencies retain their own licenses. The searchable PDF layer uses [Tesseract's glyphless font](https://github.com/tesseract-ocr/tesseract/blob/main/tessdata/pdf.ttf) under the [Apache 2.0 license](assets/tessdata-LICENSE.txt). The native runtime packages come from [llama.cpp](https://github.com/ggml-org/llama.cpp/releases/tag/b13171) and [ONNX Runtime](https://github.com/microsoft/onnxruntime/releases/tag/v1.32.0).
