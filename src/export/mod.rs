use crate::locale::tr;
use crate::message;
mod html;
mod pdf;

use crate::{Control, Document, Source};
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[value(alias = "markdown")]
    Md,
    Html,
    Pdf,
    Json,
    Txt,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Html => "html",
            Self::Pdf => "pdf",
            Self::Json => "json",
            Self::Txt => "txt",
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let s = path.extension()?.to_str()?;
        Self::from_str(s, true)
            .ok()
            .or_else(|| s.eq_ignore_ascii_case("htm").then_some(Self::Html))
    }

    pub fn needs_source(self) -> bool {
        matches!(self, Self::Pdf)
    }
}

pub fn save(
    doc: &Document,
    format: Format,
    destination: &Path,
    overwrite: bool,
    control: &Control,
) -> Result<PathBuf> {
    save_with_json(doc, format, destination, overwrite, control, doc)
}

/// Batch recovery wraps Document with skipped-page and cancellation metadata.
/// Keep the same atomic write, source protection and cancellation checks.
pub(crate) fn save_with_json(
    doc: &Document,
    format: Format,
    destination: &Path,
    overwrite: bool,
    control: &Control,
    json: &impl Serialize,
) -> Result<PathBuf> {
    control.check()?;
    let target = std::path::absolute(destination)?;
    ensure!(
        target != doc.source && !same_file::is_same_file(&doc.source, &target).unwrap_or(false),
        tr(
            "원본 파일을 덮어쓸 수 없습니다",
            "Cannot overwrite the original document"
        )
    );
    ensure!(
        overwrite || !target.try_exists()?,
        message!(
            "이미 존재하는 출력 파일 · {}",
            "Output already exists · {}",
            target.display()
        )
    );
    let dir = target
        .parent()
        .context(tr("잘못된 출력 경로", "Invalid output path"))?;
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    {
        let mut out = BufWriter::new(&mut temp);
        match format {
            Format::Md => writeln!(out, "{}", doc.markdown())?,
            Format::Txt => writeln!(out, "{}", doc.text())?,
            Format::Json => serde_json::to_writer_pretty(&mut out, json)?,
            Format::Html => html::write(doc, &mut out, control)?,
            Format::Pdf => pdf::write(doc, &Source::for_document(doc)?, &mut out, control)?,
        }
        out.flush()?;
    }
    control.check()?;
    if overwrite {
        temp.persist(&target)?;
    } else {
        temp.persist_noclobber(&target)?;
    }
    Ok(target)
}

/// Use a lossless palette for text pages. A one-byte lookup by red
/// component is enough for antialiased ink on paper. Fall back to RGB
/// immediately if another colour shares the same slot.
pub fn indexed_preview(image: &image::RgbImage) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut palette = Vec::with_capacity(768);
    let mut lookup = [None; 256];
    let mut indices = vec![0; image.as_raw().len() / 3];
    palette.extend_from_slice(&[255; 3]);
    lookup[255] = Some((255, 255, 0));
    // Skip whole runs of blank paper, including the margins.
    for (src, dst) in image.as_raw().chunks(48).zip(indices.chunks_mut(16)) {
        if src == [255; 48] {
            continue;
        }
        for (&[r, g, b], index) in src.as_chunks::<3>().0.iter().zip(dst) {
            *index = match lookup[r as usize] {
                Some((green, blue, index)) if green == g && blue == b => index,
                Some(_) => return None,
                None => {
                    let index = (palette.len() / 3) as u8;
                    palette.extend_from_slice(&[r, g, b]);
                    lookup[r as usize] = Some((g, b, index));
                    index
                }
            };
        }
    }
    Some((palette, indices))
}

/// Save pages rendered like the positioned HTML preview as one PDF. Each page
/// image is the rendered preview, so the original page under white boxes stays
/// visible, while a text layer keeps the recognized text. The caller renders
/// one page at a time, so every page raster is not held in memory at once.
pub fn save_preview(
    doc: &Document,
    numbers: &[usize],
    render: impl FnMut(usize) -> Result<image::RgbImage>,
    destination: &Path,
    overwrite: bool,
    control: &Control,
) -> Result<PathBuf> {
    control.check()?;
    ensure!(
        !numbers.is_empty(),
        tr("페이지 결과가 없습니다", "No page results")
    );
    let target = std::path::absolute(destination)?;
    ensure!(
        target != doc.source && !same_file::is_same_file(&doc.source, &target).unwrap_or(false),
        tr(
            "원본 파일을 덮어쓸 수 없습니다",
            "Cannot overwrite the original document"
        )
    );
    ensure!(
        overwrite || !target.try_exists()?,
        message!(
            "이미 존재하는 출력 파일 · {}",
            "Output already exists · {}",
            target.display()
        )
    );
    let dir = target
        .parent()
        .context(tr("잘못된 출력 경로", "Invalid output path"))?;
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    {
        let mut out = BufWriter::new(&mut temp);
        pdf::preview(doc, numbers, render, &mut out, control)?;
        out.flush()?;
    }
    control.check()?;
    if overwrite {
        temp.persist(&target)?;
    } else {
        temp.persist_noclobber(&target)?;
    }
    Ok(target)
}

pub fn copy_text(contents: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()
        .context(tr("클립보드를 열 수 없습니다", "Cannot open the clipboard"))?;
    clipboard.set_text(contents.to_string()).context(tr(
        "클립보드에 복사할 수 없습니다",
        "Cannot copy to clipboard",
    ))
}
