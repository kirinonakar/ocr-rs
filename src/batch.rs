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
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt::Write as _,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use walkdir::WalkDir;
use zip::ZipArchive;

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

/// Archive extensions accepted as inputs. Contained documents are extracted
/// and recognized together with any other input.
pub const ARCHIVES: &[&str] = &["zip"];

fn archive(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|s| ARCHIVES.iter().any(|ext| s.eq_ignore_ascii_case(ext)))
}

/// A folder owned by this process where archives are extracted. Its lock file
/// stays locked while the process runs, so a later run can tell which leftovers
/// belong to an attempt that ended without cleanup and remove them.
struct TempSession {
    root: PathBuf,
    lock: PathBuf,
    _handle: File,
}

static SESSION: OnceLock<Option<TempSession>> = OnceLock::new();

fn sessions_dir() -> PathBuf {
    std::env::temp_dir().join("ocr-rs").join("sessions")
}

/// Whether a path points at a document extracted from an archive.
pub fn extracted(path: &Path) -> bool {
    path.starts_with(sessions_dir())
}

/// Remove extraction folders left behind by earlier runs that ended without
/// calling [`cleanup`]. A folder whose lock can still be taken has no owner.
pub fn cleanup_stale() {
    let base = sessions_dir();
    let Ok(entries) = fs::read_dir(&base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lock"))
        {
            continue;
        }
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
        else {
            continue;
        };
        if !matches!(file.try_lock(), Ok(())) {
            continue;
        }
        let _ = fs::remove_file(&path);
        if let Some(name) = path.file_stem() {
            let _ = fs::remove_dir_all(base.join(name));
        }
    }
}

fn open_session() -> Result<TempSession> {
    cleanup_stale();
    let base = sessions_dir();
    fs::create_dir_all(&base)?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let name = format!("{}-{unique}", std::process::id());
    // The lock is taken before the folder exists, so another process scanning
    // for stale sessions can never mistake a folder being created for one.
    let lock = base.join(format!("{name}.lock"));
    let handle = File::create(&lock)?;
    handle.lock()?;
    let root = base.join(name);
    fs::create_dir_all(&root)?;
    Ok(TempSession {
        root,
        lock,
        _handle: handle,
    })
}

fn session() -> Result<&'static TempSession> {
    SESSION
        .get_or_init(|| open_session().ok())
        .as_ref()
        .context(tr(
            "임시 폴더를 만들 수 없습니다",
            "Cannot create a temporary folder",
        ))
}

/// Remove documents extracted by this process. Call when the application
/// exits; anything left behind by a crash is removed by [`cleanup_stale`].
pub fn cleanup() {
    let Some(Some(session)) = SESSION.get() else {
        return;
    };
    let _ = fs::remove_dir_all(&session.root);
    let _ = fs::remove_file(&session.lock);
    let _ = fs::remove_dir(sessions_dir());
    let _ = fs::remove_dir(std::env::temp_dir().join("ocr-rs"));
}

/// Extract every supported member of an archive into a cache folder keyed by
/// the archive's path, size and modification time. Reopening the same archive
/// reuses the same files instead of adding duplicates to the queue.
fn unpack(path: &Path) -> Result<Vec<PathBuf>> {
    let meta = fs::metadata(path)?;
    let mut digest = Sha256::new();
    digest.update(path.to_string_lossy().as_bytes());
    digest.update(meta.len().to_le_bytes());
    if let Ok(time) = meta.modified()
        && let Ok(since) = time.duration_since(std::time::UNIX_EPOCH)
    {
        digest.update(since.as_nanos().to_le_bytes());
    }
    let mut hash = String::new();
    for byte in digest.finalize() {
        write!(&mut hash, "{byte:02x}")?;
    }
    let dir = session()?.root.join(&hash[..16]);
    if !dir.join(".complete").is_file() {
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        let mut zip = ZipArchive::new(File::open(path)?).with_context(|| {
            message!(
                "압축 파일 열기 실패 · {}",
                "Cannot open archive · {}",
                path.display()
            )
        })?;
        for i in 0..zip.len() {
            let mut member = zip.by_index(i)?;
            // Directories, symlinks and paths that escape the folder are skipped.
            let Some(relative) = member.enclosed_name().filter(|_| member.is_file()) else {
                continue;
            };
            // macOS resource forks share extensions but hold no documents.
            let name = relative.to_string_lossy();
            if !source::supported(&relative)
                || name.split(['/', '\\']).any(|part| part == "__MACOSX")
            {
                continue;
            }
            let file_name = relative.file_name().unwrap_or_default().to_string_lossy();
            if file_name.starts_with("._") {
                continue;
            }
            let mut out = File::create(unique(&dir, &file_name))?;
            io::copy(&mut member, &mut out).with_context(|| {
                message!(
                    "압축 해제 실패 · {}",
                    "Cannot extract · {}",
                    relative.display()
                )
            })?;
        }
        File::create(dir.join(".complete"))?;
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.is_file() && source::supported(&path)).then_some(path)
        })
        .collect();
    files.sort_by(|a, b| key(a).cmp(&key(b)));
    ensure!(
        !files.is_empty(),
        message!(
            "압축 파일에 PDF 또는 이미지가 없습니다 · {}",
            "The archive contains no PDFs or images · {}",
            path.display()
        )
    );
    Ok(files)
}

/// Keep member names readable while preventing collisions between folders.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().map(|e| e.to_string_lossy().into_owned());
    for suffix in 2.. {
        let name = match &extension {
            Some(ext) => format!("{stem} ({suffix}).{ext}"),
            None => format!("{stem} ({suffix})"),
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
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
                if !entry.file_type().is_file() {
                    continue;
                }
                if archive(p) {
                    for member in unpack(p)? {
                        if seen.insert(key(&member)) {
                            files.push(member);
                        }
                    }
                } else if source::supported(p)
                    && !key(p).ends_with(".ocr.pdf")
                    && seen.insert(key(p))
                {
                    files.push(p.to_owned());
                }
            }
        } else if archive(&input) {
            for member in unpack(&input)? {
                if seen.insert(key(&member)) {
                    files.push(member);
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

    #[test]
    fn archives_expand_supported_members_once() {
        use std::io::Write as _;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("bundle.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        for (name, data) in [
            ("docs/a.pdf", b"%PDF-".as_slice()),
            ("docs/b.PNG", b"png".as_slice()),
            ("notes.txt", b"text".as_slice()),
            ("../escape.png", b"x".as_slice()),
        ] {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            writer.start_file(name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
        let files = collect(&[archive.clone()], false).unwrap();
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.pdf", "b.PNG"]);
        assert_eq!(collect(&[archive], false).unwrap(), files);
    }
}
