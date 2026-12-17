//! Pinned upstream weights and runtime packages. Never execute an installer.
mod verification;

use crate::Control;
use crate::locale::tr;
use crate::message;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    StatusCode,
    blocking::Client,
    header::{CONTENT_RANGE, RANGE},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use verification::Check;
use zip::ZipArchive;

pub const LAYOUT: &str = "PP-DocLayoutV4.onnx";
pub const MODEL: &str = "PaddleOCR-VL-1.8-GGUF.gguf";
pub const PROJECTOR: &str = "PaddleOCR-VL-1.8-GGUF-mmproj.gguf";
pub const TRANSLATOR: &str = "Hy-MT3-1.8B-Q8_0.gguf";

#[derive(Deserialize)]
struct Entry {
    name: String,
    size: u64,
    sha256: String,
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct Package {
    #[serde(flatten)]
    file: Entry,
    url: String,
    #[serde(default)]
    extract: Vec<Entry>,
    /// Optional packages are installed with the others but are not needed
    /// for OCR, so a missing translation model never blocks recognition.
    #[serde(default)]
    optional: bool,
}

impl Package {
    fn ready(&self, root: &Path, runtime: &Path) -> bool {
        if self.extract.is_empty() {
            self.file.present(root)
        } else {
            self.extract.iter().all(|e| e.present(runtime))
        }
    }
}

static PACKAGES: LazyLock<Vec<Package>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("assets.json")).expect("embedded asset list")
});

fn packages(ocr_only: bool) -> impl Iterator<Item = &'static Package> + Clone {
    PACKAGES.iter().filter(move |p| !ocr_only || !p.optional)
}

#[derive(Serialize, Debug)]
pub struct FileStatus {
    pub name: String,
    pub bytes: u64,
    pub ready: bool,
}

#[derive(Clone, Debug)]
pub struct Assets {
    pub root: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Storage {
    model_dir: PathBuf,
}

impl Assets {
    pub fn config_dir() -> Result<PathBuf> {
        directories::BaseDirs::new()
            .map(|b| b.data_local_dir().join("ocr-rs"))
            .context(tr(
                "설정 경로를 찾을 수 없습니다",
                "No local configuration directory",
            ))
    }

    pub fn new(dir: Option<PathBuf>) -> Result<Self> {
        let root = match dir.or_else(|| {
            std::env::var_os("OCR_RS_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        }) {
            Some(dir) => dir,
            None => Self::configured_dir(&Self::config_dir()?),
        };
        Ok(Self {
            root: std::path::absolute(root)?,
        })
    }

    fn configured_dir(dir: &Path) -> PathBuf {
        fs::read(dir.join("storage.json"))
            .ok()
            .and_then(|data| serde_json::from_slice::<Storage>(&data).ok())
            .map(|cfg| cfg.model_dir)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| dir.to_owned())
    }

    pub fn save_location(&self, config: &Path) -> Result<()> {
        fs::create_dir_all(config)?;
        let mut temp = NamedTempFile::new_in(config)?;
        serde_json::to_writer_pretty(
            &mut temp,
            &Storage {
                model_dir: self.root.clone(),
            },
        )?;
        temp.persist(config.join("storage.json"))?;
        Ok(())
    }

    pub fn runtime(&self) -> PathBuf {
        self.root.join("native-b13171-1.32.0")
    }

    pub fn download_bytes() -> u64 {
        packages(false).map(|p| p.file.size).sum()
    }

    pub fn ocr_download_bytes() -> u64 {
        packages(true).map(|p| p.file.size).sum()
    }

    pub fn status(&self) -> Vec<FileStatus> {
        let runtime = self.runtime();
        PACKAGES
            .iter()
            .map(|p| FileStatus {
                name: p.file.name.clone(),
                bytes: p.file.size,
                ready: p.ready(&self.root, &runtime),
            })
            .collect()
    }

    pub fn ready(&self) -> bool {
        let runtime = self.runtime();
        packages(true).all(|p| p.ready(&self.root, &runtime))
    }

    /// Cheap preflight; the model is validated separately before loading.
    pub fn translator_ready(&self) -> bool {
        PACKAGES
            .iter()
            .find(|p| p.file.name == TRANSLATOR)
            .is_some_and(|p| p.ready(&self.root, &self.runtime()))
    }

    pub fn verify_translator(&self, control: &Control) -> Result<()> {
        self.check_translator(control, Check::Full)
    }

    pub(crate) fn verify_translator_for_load(&self, control: &Control) -> Result<()> {
        self.check_translator(control, Check::Load)
    }

    fn check_translator(&self, control: &Control, check: Check) -> Result<()> {
        let p = PACKAGES
            .iter()
            .find(|p| p.file.name == TRANSLATOR)
            .context("translation model entry")?;
        self.check_package(p, control, check)
    }

    /// Explicit verification never relies on the cache. An OCR-only installation
    /// is valid, but a present, damaged translator must still be reported.
    pub fn verify(&self, control: &Control) -> Result<()> {
        for p in PACKAGES.iter() {
            if p.optional
                && self
                    .root
                    .join(&p.file.name)
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                continue;
            }
            self.check_package(p, control, Check::Full)?;
        }
        Ok(())
    }

    pub(crate) fn verify_for_load(&self, control: &Control) -> Result<()> {
        for p in packages(true) {
            self.check_package(p, control, Check::Load)?;
        }
        Ok(())
    }

    fn check_package(&self, p: &Package, control: &Control, check: Check) -> Result<()> {
        let (base, files) = if p.extract.is_empty() {
            (self.root.clone(), std::slice::from_ref(&p.file))
        } else {
            (self.runtime(), p.extract.as_slice())
        };
        control.status(message!("검증 중 · {}", "Verifying · {}", p.file.name));
        for entry in files {
            ensure!(
                entry.valid(&base, control, check)?,
                message!(
                    "{} 누락 또는 손상. 모델 다운로드를 실행하세요 (ocr-rs-cli models download)",
                    "{} is missing or damaged. Download models with ocr-rs-cli models download.",
                    entry.name
                )
            );
        }
        Ok(())
    }

    pub fn install(&self, control: &Control) -> Result<()> {
        self.install_selected(control, false)
    }

    pub fn install_ocr(&self, control: &Control) -> Result<()> {
        self.install_selected(control, true)
    }

    fn install_selected(&self, control: &Control, ocr_only: bool) -> Result<()> {
        fs::create_dir_all(self.runtime())?;
        let lock = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(self.root.join("install.lock"))?;
        lock.try_lock().context(tr(
            "다른 프로세스에서 모델을 설치하고 있습니다",
            "Another process is installing the models",
        ))?;
        let client = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(3600))
            .user_agent(concat!("ocr-rs/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let selected = packages(ocr_only);
        let count = selected.clone().count();
        for (index, p) in selected.enumerate() {
            control.check()?;
            control.status(message!(
                "설치 {}/{} · {}",
                "Installing {}/{} · {}",
                index + 1,
                count,
                p.file.name
            ));
            if !p.extract.is_empty()
                && p.extract.iter().all(|e| {
                    e.valid(&self.runtime(), control, Check::Full)
                        .unwrap_or(false)
                })
            {
                continue;
            }
            let path = self.root.join(&p.file.name);
            if !p.file.valid(&self.root, control, Check::Full)? {
                let partial = self.root.join(format!("{}.part", p.file.name));
                for attempt in 1..=3 {
                    control.check()?;
                    match p.download(&client, &partial, control) {
                        Ok(()) => break,
                        Err(e) if attempt < 3 && !control.cancelled() => {
                            control.status(message!(
                                "다시 시도 중 ({attempt}/3) · {e}",
                                "Retrying ({attempt}/3) · {e}"
                            ));
                            std::thread::sleep(Duration::from_millis(500 * attempt));
                        }
                        Err(e) => {
                            return Err(e).with_context(|| {
                                message!("다운로드 실패 · {}", "Download failed · {}", p.file.name)
                            });
                        }
                    }
                }
                fs::rename(&partial, &path).with_context(|| {
                    message!("설치 실패 · {}", "Installation failed · {}", path.display())
                })?;
            }
            if !p.extract.is_empty() {
                let mut zip = ZipArchive::new(File::open(&path)?)?;
                for e in &p.extract {
                    control.check()?;
                    if e.valid(&self.runtime(), control, Check::Full)? {
                        continue;
                    }
                    let mut member = zip.by_name(&e.path)?;
                    ensure!(
                        member.size() == e.size,
                        message!(
                            "압축 파일 크기 불일치 · {}",
                            "Archive member size mismatch · {}",
                            e.name
                        )
                    );
                    let mut out = NamedTempFile::new_in(self.runtime())?;
                    io::copy(&mut member, &mut out)?;
                    out.flush()?;
                    ensure!(
                        hash(out.path(), control)? == e.sha256,
                        message!(
                            "압축 파일 해시 불일치 · {}",
                            "Archive member checksum mismatch · {}",
                            e.name
                        )
                    );
                    out.persist(self.runtime().join(&e.name))?;
                }
            }
        }
        control.status(tr(
            "모델과 실행 라이브러리 준비 완료",
            "Models and native runtimes are ready",
        ));
        Ok(())
    }
}

impl Entry {
    fn present(&self, base: &Path) -> bool {
        fs::symlink_metadata(base.join(&self.name))
            .is_ok_and(|m| m.is_file() && m.len() == self.size)
    }

    fn valid(&self, base: &Path, control: &Control, check: Check) -> Result<bool> {
        control.check()?;
        if !self.present(base) {
            return Ok(false);
        }
        let path = base.join(&self.name);
        // Do not accept cache hits for executable libraries or archives.
        if (self.name.ends_with(".gguf") || self.name.ends_with(".onnx"))
            && let Ok(config) = Assets::config_dir()
        {
            let stamp = config
                .join("verified-v1")
                .join(&self.name)
                .with_added_extension("sha256");
            return verification::valid(self, &path, &stamp, control, check);
        }
        Ok(hash(&path, control)? == self.sha256)
    }
}

fn hash(path: &Path, control: &Control) -> Result<String> {
    hash_file(&mut File::open(path)?, control)
}

fn hash_file(file: &mut File, control: &Control) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1024 * 1024];
    loop {
        control.check()?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let mut result = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(&mut result, "{byte:02x}")?;
    }
    Ok(result)
}

impl Package {
    fn download(&self, client: &Client, partial: &Path, control: &Control) -> Result<()> {
        let mut received = match partial.symlink_metadata() {
            Ok(m) => {
                ensure!(m.is_file(), tr("잘못된 임시 파일", "Invalid partial file"));
                m.len()
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        if received > self.file.size {
            received = 0;
        }
        if received < self.file.size {
            let mut request = client.get(&self.url);
            if received > 0 {
                request = request.header(RANGE, format!("bytes={received}-"));
            }
            let mut response = request.send()?.error_for_status()?;
            if response.status() == StatusCode::PARTIAL_CONTENT {
                let range = response
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default();
                ensure!(
                    range.starts_with(&format!("bytes {received}-")),
                    tr(
                        "서버가 잘못된 범위를 반환했습니다",
                        "Invalid download range"
                    )
                );
            } else {
                ensure!(
                    response.status() == StatusCode::OK,
                    "HTTP {}",
                    response.status()
                );
                received = 0;
            }
            let mut out = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(received == 0)
                .append(received > 0)
                .open(partial)?;
            let mut buf = vec![0; 256 * 1024];
            let mut last = Instant::now();
            loop {
                control.check()?;
                let n = response.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                received += n as u64;
                ensure!(
                    received <= self.file.size,
                    tr("파일 크기 초과", "Unexpected download size")
                );
                out.write_all(&buf[..n])?;
                if last.elapsed() >= Duration::from_millis(250) || received == self.file.size {
                    control.status(format!(
                        "{} · {:.1}% ({:.1} / {:.1} MB)",
                        self.file.name,
                        received as f64 * 100. / self.file.size as f64,
                        received as f64 / 1e6,
                        self.file.size as f64 / 1e6
                    ));
                    last = Instant::now();
                }
            }
            out.flush()?;
            ensure!(
                received == self.file.size,
                tr("다운로드가 중단되었습니다", "Download interrupted")
            );
        }
        if hash(partial, control)? != self.file.sha256 {
            fs::remove_file(partial)?;
            bail!(message!(
                "SHA-256 검증 실패 · {}",
                "SHA-256 mismatch · {}",
                self.file.name
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_only_install_excludes_only_the_translator() {
        let all: Vec<_> = packages(false).map(|p| p.file.name.as_str()).collect();
        assert!(all.contains(&TRANSLATOR));
        assert_eq!(
            packages(true)
                .map(|p| p.file.name.as_str())
                .collect::<Vec<_>>(),
            all.into_iter()
                .filter(|&name| name != TRANSLATOR)
                .collect::<Vec<_>>()
        );
        assert_eq!(Assets::ocr_download_bytes(), 2_152_391_765);
        assert_eq!(Assets::download_bytes(), 4_060_920_213);
    }

    #[test]
    #[ignore = "requires installed OCR models and native libraries"]
    fn installed_ocr_verification_time() -> Result<()> {
        let assets = Assets::new(None)?;
        let control = Control::default();
        let start = Instant::now();
        for p in packages(true) {
            assets.check_package(p, &control, Check::Full)?;
        }
        let full = start.elapsed();
        let start = Instant::now();
        assets.verify_for_load(&control)?;
        eprintln!(
            "OCR verification: full {full:?}, subsequent load {:?}",
            start.elapsed()
        );
        Ok(())
    }

    #[test]
    fn model_directory_is_separate_from_interface_settings() {
        let config = tempfile::tempdir().unwrap();
        let dest = config.path().join("모델 日本語");
        assert_eq!(Assets::configured_dir(config.path()), config.path());
        let storage = Assets::new(Some(dest.clone())).unwrap();
        storage.save_location(config.path()).unwrap();
        assert_eq!(Assets::configured_dir(config.path()), dest);
        assert!(!dest.exists());
    }
}
