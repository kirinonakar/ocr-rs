use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use ocr_rs::{
    Assets, Control, Format,
    batch::{self, Job, Settings},
    export,
    inference::{Device, Mode},
    source::DEFAULT_DPI,
};
use std::{io::Write, path::PathBuf};

#[derive(Args)]
pub struct Ocr {
    /// PDF, 이미지 또는 폴더 (여러 개 가능)
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// 인식 장치
    #[arg(long, value_enum, default_value = "auto")]
    device: Device,
    /// auto는 PP-DocLayoutV4로 요소를 구분합니다. 나머지는 한 페이지 전체에 적용합니다.
    #[arg(long, value_enum, default_value = "auto")]
    mode: Mode,
    /// PDF 렌더링 해상도
    #[arg(long, default_value_t=DEFAULT_DPI,value_parser=clap::value_parser!(u32).range(72..=600))]
    dpi: u32,
    /// Exclude existing visible PDF text from OCR
    #[arg(long)]
    skip_pdf_text: bool,
    /// 페이지 선택. 예: 1,3-5,8-
    #[arg(long)]
    pages: Option<String>,
    /// 영역별 최대 출력 토큰
    #[arg(long, default_value_t = 4096)]
    max_tokens: usize,
    /// 출력 형식. 여러 개는 쉼표로 구분 (예: md,html,pdf)
    #[arg(short = 'f', long = "format", value_enum, value_delimiter = ',')]
    formats: Vec<Format>,
    /// 단일 파일 저장 경로 (확장자로 형식 선택)
    #[arg(short, long, conflicts_with = "output_dir")]
    output: Option<PathBuf>,
    /// 파일별로 저장할 폴더
    #[arg(short = 'd', long, alias = "out-dir")]
    output_dir: Option<PathBuf>,
    /// 하위 폴더 포함
    #[arg(short, long)]
    recursive: bool,
    /// Markdown을 클립보드에도 복사
    #[arg(long)]
    clipboard: bool,
    /// 누락된 모델과 라이브러리 자동 설치
    #[arg(long)]
    download: bool,
    /// 원본이 아닌 기존 결과 파일 교체
    #[arg(long)]
    overwrite: bool,
    /// 처리 과정 메시지 생략
    #[arg(short, long)]
    pub quiet: bool,
}

impl Ocr {
    pub fn run(self, assets: &Assets, control: &Control, batch_mode: bool) -> Result<()> {
        let files = batch::collect(&self.inputs, self.recursive)?;
        let mut formats = self.formats;
        if formats.is_empty() {
            formats.push(match &self.output {
                Some(path) => Format::from_path(path)
                    .context("출력 확장자로 형식을 지정하거나 -f 옵션을 사용하세요")?,
                None => Format::Md,
            });
        }
        let stdout = !batch_mode
            && self.output.is_none()
            && self.output_dir.is_none()
            && files.len() == 1
            && formats.len() == 1
            && matches!(formats[0], Format::Md | Format::Json | Format::Txt);
        let jobs = if let Some(path) = self.output {
            ensure!(
                files.len() == 1 && formats.len() == 1,
                "-o 옵션은 파일 하나와 출력 형식 하나만 지원합니다. 배치는 -d 옵션을 사용하세요"
            );
            ensure!(
                self.overwrite || !path.try_exists()?,
                "이미 있는 파일입니다 · {}",
                path.display()
            );
            vec![Job {
                path: files[0].clone(),
                targets: vec![(formats[0], path)],
                overwrite: self.overwrite,
            }]
        } else {
            batch::plan(
                &files,
                if stdout { &[] } else { &formats },
                self.output_dir.as_deref(),
                self.overwrite,
            )?
        };
        if self.download {
            assets.install(control)?;
        }
        let settings = Settings {
            device: self.device,
            mode: self.mode,
            dpi: self.dpi,
            skip_pdf_text: self.skip_pdf_text,
            max_tokens: self.max_tokens,
            pages: self.pages,
        };
        let mut engine = settings.load(assets, control)?;
        let mut failures = 0;
        let mut clipboard = Vec::new();
        let mut out = std::io::stdout().lock();
        for (index, job) in jobs.iter().enumerate() {
            control.check()?;
            control.status(format!(
                "[{}/{}] {}",
                index + 1,
                jobs.len(),
                job.path.display()
            ));
            let doc = match job.run(&mut engine, &settings, control, |p| {
                for warning in &p.warnings {
                    eprintln!("경고 · {}쪽 · {warning}", p.number);
                }
            }) {
                Ok(doc) => doc,
                Err(e) => {
                    control.check()?;
                    failures += 1;
                    eprintln!("{} · {e:#}", job.path.display());
                    continue;
                }
            };
            if self.clipboard {
                clipboard.push(doc.markdown());
            }
            if stdout {
                match formats[0] {
                    Format::Txt => writeln!(out, "{}", doc.text())?,
                    Format::Md => writeln!(out, "{}", doc.markdown())?,
                    Format::Json => {
                        serde_json::to_writer_pretty(&mut out, &doc)?;
                        writeln!(out)?;
                    }
                    _ => unreachable!(),
                }
            } else {
                for (_, path) in &job.targets {
                    writeln!(out, "{}", path.display())?;
                }
            }
        }
        if !clipboard.is_empty() {
            export::copy_text(&clipboard.join("\n\n---\n\n"))?;
        }
        if failures > 0 {
            bail!("{}개 중 {}개 실패", jobs.len(), failures);
        }
        Ok(())
    }
}
