use crate::locale::tr;
use crate::message;
use crate::{
    Assets, Control, Document, Format, Page, Source, export,
    inference::{Device, Engine, Mode},
    source::{self, DEFAULT_DPI},
    translate::{Session, Target},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub device: Device,
    pub mode: Mode,
    pub skip_pdf_text: bool,
    pub dpi: u32,
    pub max_tokens: usize,
    pub pages: Option<String>,
    /// Translate the recognized text into this language. The translation
    /// model is loaded only when this option is used.
    pub translate: Option<Target>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: Device::Auto,
            mode: Mode::Auto,
            skip_pdf_text: false,
            dpi: DEFAULT_DPI,
            max_tokens: 4096,
            pages: None,
            translate: None,
        }
    }
}

impl Settings {
    pub fn load(&self, assets: &Assets, control: &Control) -> Result<Engine> {
        ensure!(
            (72..=600).contains(&self.dpi),
            tr("DPI 범위는 72–600입니다", "DPI must be between 72 and 600")
        );
        Engine::new(assets, self.device, self.mode, self.max_tokens, control)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub path: PathBuf,
    pub targets: Vec<(Format, PathBuf)>,
    pub overwrite: bool,
}

impl Job {
    pub fn run(
        &self,
        engine: &mut Engine,
        options: &Settings,
        translation: Option<&mut Session>,
        control: &Control,
        on_page: impl Fn(&Page),
    ) -> Result<Document> {
        let source = Source::open(&self.path)?;
        let mut doc = engine.run_filtered(
            &source,
            options.dpi,
            options.skip_pdf_text,
            options.pages.as_deref(),
            control,
            on_page,
        )?;
        drop(source);
        if let Some(target) = &options.translate {
            let session = translation.context(tr(
                "번역 모델을 사용할 수 없습니다",
                "Translation is not available",
            ))?;
            session.translate_document(&mut doc, target, control)?;
        }
        for (format, target) in &self.targets {
            control.status(message!("저장 중 · {}", "Saving · {}", target.display()));
            export::save(&doc, *format, target, self.overwrite, control).with_context(|| {
                message!("저장 실패 · {}", "Save failed · {}", target.display())
            })?;
        }
        Ok(doc)
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

pub fn collect(inputs: &[PathBuf], recursive: bool) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for input in inputs {
        let input = std::path::absolute(input)?;
        if input.is_dir() {
            let depth = if recursive { usize::MAX } else { 1 };
            for entry in WalkDir::new(&input)
                .max_depth(depth)
                .follow_links(false)
                .sort_by_file_name()
            {
                let entry = entry?;
                let p = entry.path();
                if entry.file_type().is_file()
                    && source::supported(p)
                    && !key(p).ends_with(".ocr.pdf")
                    && seen.insert(key(p))
                {
                    files.push(p.to_owned());
                }
            }
        } else if seen.insert(key(&input)) {
            files.push(input);
        }
    }
    ensure!(
        !files.is_empty(),
        tr(
            "처리할 PDF 또는 이미지가 없습니다",
            "No PDFs or images found"
        )
    );
    Ok(files)
}

/// Reserve a unique base name for the entire group of formats. Also reserve
/// every input, so an overwrite request can never replace another input.
pub fn plan(
    files: &[PathBuf],
    formats: &[Format],
    out_dir: Option<&Path>,
    overwrite: bool,
) -> Result<Vec<Job>> {
    let mut reserved: HashSet<_> = files.iter().map(|p| key(p)).collect();
    let mut jobs = Vec::new();
    for file in files {
        let dir = std::path::absolute(
            out_dir
                .or_else(|| file.parent())
                .context(tr("출력 폴더가 없습니다", "Missing output folder"))?,
        )?;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let mut suffix = 1;
        loop {
            let stem = if suffix == 1 {
                stem.to_string()
            } else {
                format!("{stem} ({suffix})")
            };
            let mut targets = Vec::new();
            for &format in formats {
                if !targets.iter().any(|(f, _)| *f == format) {
                    targets.push((format, dir.join(format!("{stem}.ocr.{}", format.ext()))));
                }
            }
            let mut collision = false;
            for (_, target) in &targets {
                if reserved.contains(&key(target)) || (!overwrite && target.try_exists()?) {
                    collision = true;
                    break;
                }
            }
            if collision {
                suffix += 1;
                continue;
            }
            reserved.extend(targets.iter().map(|(_, p)| key(p)));
            jobs.push(Job {
                path: file.clone(),
                targets,
                overwrite,
            });
            break;
        }
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protects_inputs_and_reserves_same_stem_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = ["sample.pdf", "sample.png", "sample.ocr.pdf"].map(|s| tmp.path().join(s));
        let jobs = plan(&paths, &[Format::Pdf, Format::Md], None, true).unwrap();
        assert_eq!(jobs[0].targets[0].1, tmp.path().join("sample (2).ocr.pdf"));
        assert_eq!(jobs[1].targets[1].1, tmp.path().join("sample (3).ocr.md"));
    }

    #[test]
    fn directory_order_is_stable_and_ignores_generated_pdfs() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("a")).unwrap();
        for name in ["b.PDF", "c.png", "a/x.jpg", "b.ocr.PDF", "other.txt"] {
            std::fs::write(tmp.path().join(name), b"").unwrap();
        }
        let paths = vec![tmp.path().to_path_buf(), tmp.path().join("c.png")];
        assert_eq!(collect(&paths, false).unwrap().len(), 2);
        assert_eq!(collect(&paths, true).unwrap().len(), 3);
    }
}
