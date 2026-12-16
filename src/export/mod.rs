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
            Format::Json => serde_json::to_writer_pretty(&mut out, doc)?,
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

/// Save one page rendered like the positioned HTML preview as a single page
/// PDF. The page image is the rendered preview, so the original page under
/// white boxes stays visible, while a text layer keeps the recognized text.
pub fn save_preview(
    doc: &Document,
    number: usize,
    raster: &image::RgbImage,
    destination: &Path,
    overwrite: bool,
    control: &Control,
) -> Result<PathBuf> {
    control.check()?;
    let page = doc
        .pages
        .iter()
        .find(|p| p.number == number)
        .context(tr("페이지 결과가 없습니다", "No page result"))?;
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
        pdf::preview(doc, page, raster, &mut out, control)?;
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
