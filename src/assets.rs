//! Pinned upstream weights and runtime packages. Never execute an installer.
use crate::message;
use crate::locale::tr;
use crate::Control;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{StatusCode, blocking::Client, header::{CONTENT_RANGE, RANGE}};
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
use zip::ZipArchive;

pub const LAYOUT: &str = "PP-DocLayoutV4.onnx";
pub const MODEL: &str = "PaddleOCR-VL-1.8-GGUF.gguf";
pub const PROJECTOR: &str = "PaddleOCR-VL-1.8-GGUF-mmproj.gguf";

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
}

static PACKAGES: LazyLock<Vec<Package>> =
    LazyLock::new(|| serde_json::from_str(include_str!("assets.json")).expect("embedded asset list"));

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

impl Assets {
    pub fn new(dir: Option<PathBuf>) -> Result<Self> {
        let root = dir.or_else(|| std::env::var_os("OCR_RS_HOME").filter(|v| !v.is_empty()).map(PathBuf::from))
            .or_else(|| directories::BaseDirs::new().map(|b| b.data_local_dir().join("ocr-rs")))
            .context(tr("모델 저장 경로가 없습니다. --model-dir 옵션을 사용하세요", "No model directory. Set --model-dir."))?;
        Ok(Self {root: std::path::absolute(root)?})
    }

    pub fn runtime(&self) -> PathBuf { self.root.join("native-b13171-1.32.0") }

    pub fn download_bytes() -> u64 { PACKAGES.iter().map(|p| p.file.size).sum() }

    pub fn status(&self) -> Vec<FileStatus> {
        PACKAGES.iter().map(|p| FileStatus {
            name: p.file.name.clone(), bytes: p.file.size,
            ready: if p.extract.is_empty() { p.file.present(&self.root) }
                else { p.extract.iter().all(|e| e.present(&self.runtime())) }
        }).collect()
    }

    pub fn ready(&self) -> bool { self.status().iter().all(|s| s.ready) }

    pub fn verify(&self, control: &Control) -> Result<()> {
        for p in PACKAGES.iter() {
            let (base, files) = if p.extract.is_empty() {
                (self.root.clone(), std::slice::from_ref(&p.file))
            } else {
                (self.runtime(), p.extract.as_slice())
            };
            control.status(message!("검증 중 · {}", "Verifying · {}",p.file.name));
            for entry in files {
                ensure!(entry.valid(&base, control)?, message!("{} 누락 또는 손상. 모델 다운로드를 실행하세요 (ocr-rs-cli models download)", "{} is missing or damaged. Download models with ocr-rs-cli models download.", entry.name));
            }
        }
        Ok(())
    }

    pub fn install(&self, control: &Control) -> Result<()> {
        fs::create_dir_all(self.runtime())?;
        let lock = OpenOptions::new().create(true).write(true).truncate(false).open(self.root.join("install.lock"))?;
        lock.try_lock().context(tr("다른 프로세스에서 모델을 설치하고 있습니다", "Another process is installing the models"))?;
        let client = Client::builder().https_only(true).connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(3600)).user_agent(concat!("ocr-rs/",env!("CARGO_PKG_VERSION"))).build()?;
        for (index, p) in PACKAGES.iter().enumerate() {
            control.check()?;
            control.status(message!("설치 {}/{} · {}", "Installing {}/{} · {}", index+1, PACKAGES.len(), p.file.name));
            if !p.extract.is_empty() && p.extract.iter().all(|e| e.valid(&self.runtime(), control).unwrap_or(false)) {
                continue;
            }
            let path = self.root.join(&p.file.name);
            if !p.file.valid(&self.root, control)? {
                let partial = self.root.join(format!("{}.part",p.file.name));
                for attempt in 1..=3 {
                    control.check()?;
                    match p.download(&client, &partial, control) {
                        Ok(()) => break,
                        Err(e) if attempt < 3 && !control.cancelled() => {
                            control.status(message!("다시 시도 중 ({attempt}/3) · {e}", "Retrying ({attempt}/3) · {e}"));
                            std::thread::sleep(Duration::from_millis(500 * attempt));
                        }
                        Err(e) => return Err(e).with_context(|| message!("다운로드 실패 · {}", "Download failed · {}",p.file.name)),
                    }
                }
                fs::rename(&partial,&path).with_context(|| message!("설치 실패 · {}", "Installation failed · {}",path.display()))?;
            }
            if !p.extract.is_empty() {
                let mut zip = ZipArchive::new(File::open(&path)?)?;
                for e in &p.extract {
                    control.check()?;
                    if e.valid(&self.runtime(),control)? {continue;}
                    let mut member = zip.by_name(&e.path)?;
                    ensure!(member.size()==e.size, message!("압축 파일 크기 불일치 · {}", "Archive member size mismatch · {}",e.name));
                    let mut out = NamedTempFile::new_in(self.runtime())?;
                    io::copy(&mut member,&mut out)?;
                    out.flush()?;
                    ensure!(hash(out.path(), control)? == e.sha256, message!("압축 파일 해시 불일치 · {}", "Archive member checksum mismatch · {}",e.name));
                    out.persist(self.runtime().join(&e.name))?;
                }
            }
        }
        control.status(tr("모델과 실행 라이브러리 준비 완료", "Models and native runtimes are ready"));
        Ok(())
    }
}

impl Entry {
    fn present(&self, base: &Path) -> bool {
        fs::symlink_metadata(base.join(&self.name)).is_ok_and(|m| m.is_file() && m.len()==self.size)
    }

    fn valid(&self, base: &Path, control: &Control) -> Result<bool> {
        Ok(self.present(base) && hash(&base.join(&self.name),control)? == self.sha256)
    }
}

fn hash(path: &Path, control: &Control) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0;1024*1024];
    loop {
        control.check()?;
        let n = file.read(&mut buf)?;
        if n==0 {break;}
        hasher.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let mut result = String::with_capacity(64);
    for byte in hasher.finalize() { write!(&mut result, "{byte:02x}")?; }
    Ok(result)
}

impl Package {
    fn download(&self, client: &Client, partial: &Path, control: &Control) -> Result<()> {
        let mut received = match partial.symlink_metadata() {
            Ok(m) => {ensure!(m.is_file(), tr("잘못된 임시 파일", "Invalid partial file")); m.len()},
            Err(e) if e.kind()==io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into())
        };
        if received>self.file.size { received=0; }
        if received < self.file.size {
            let mut request = client.get(&self.url);
            if received>0 { request=request.header(RANGE,format!("bytes={received}-")); }
            let mut response = request.send()?.error_for_status()?;
            if response.status()==StatusCode::PARTIAL_CONTENT {
                let range=response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).unwrap_or_default();
                ensure!(range.starts_with(&format!("bytes {received}-")), tr("서버가 잘못된 범위를 반환했습니다", "Invalid download range"));
            } else {
                ensure!(response.status()==StatusCode::OK,"HTTP {}",response.status());
                received=0;
            }
            let mut out = OpenOptions::new().create(true).write(true).truncate(received==0).append(received>0).open(partial)?;
            let mut buf=vec![0;256*1024];
            let mut last=Instant::now();
            loop {
                control.check()?;
                let n=response.read(&mut buf)?;
                if n==0 {break;}
                received+=n as u64;
                ensure!(received<=self.file.size,tr("파일 크기 초과", "Unexpected download size"));
                out.write_all(&buf[..n])?;
                if last.elapsed()>=Duration::from_millis(250) || received==self.file.size {
                    control.status(format!("{} · {:.1}% ({:.1} / {:.1} MB)", self.file.name, received as f64 *100./self.file.size as f64, received as f64 /1e6, self.file.size as f64/1e6));
                    last=Instant::now();
                }
            }
            out.flush()?;
            ensure!(received==self.file.size, tr("다운로드가 중단되었습니다", "Download interrupted"));
        }
        if hash(partial,control)?!=self.file.sha256 {
            fs::remove_file(partial)?;
            bail!(message!("SHA-256 검증 실패 · {}", "SHA-256 mismatch · {}",self.file.name));
        }
        Ok(())
    }
}
