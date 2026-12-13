use ocr_rs::message;
use ocr_rs::locale::tr;
use anyhow::{Context,Result};
use gpui::RenderImage;
use image::{Frame,RgbImage,Rgba,RgbaImage,imageops};
use ocr_rs::{Assets,Control,Document,Format,Page,Source,batch::{self,Settings},export};
use std::{path::PathBuf,sync::{Arc,mpsc},time::Instant};
use tokio::sync::mpsc::UnboundedSender;

pub struct Preview {
    pub image:Arc<RenderImage>,
    pub width:u32,
    pub height:u32,
    pub count:usize,
}

pub fn texture(image:RgbImage)->Arc<RenderImage> {
    let (w,h)=image.dimensions();
    let bgra=RgbaImage::from_fn(w,h,|x,y|{
        let [r,g,b]=image.get_pixel(x,y).0;
        Rgba([b,g,r,255])
    });
    Arc::new(RenderImage::new(vec![Frame::new(bgra)]))
}

pub enum Event {
    Status(String),
    Preview(usize,Result<Preview>),
    Files(Vec<PathBuf>),
    Start(usize),
    Page(usize,Page),
    Result(usize,Result<Arc<Document>>),
    Finish(Result<String>),
}

pub struct PreviewRequest {
    pub ticket:usize,
    pub path:PathBuf,
    pub page:usize,
    pub dpi:u32,
}

pub fn preview_worker(events:UnboundedSender<Event>)->mpsc::Sender<PreviewRequest> {
    let (tx,rx)=mpsc::channel::<PreviewRequest>();
    std::thread::Builder::new().name("preview".into()).stack_size(8*1024*1024).spawn(move || {
        let mut cached:Option<(Source,Option<std::time::SystemTime>)>=None;
        while let Ok(mut request)=rx.recv() {
            // Rapid paging keeps at most the currently rendering page and
            // the most recent request. Ignore all intermediate navigation.
            for next in rx.try_iter() {request=next;}
            let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<Preview> {
                let stamp=request.path.metadata()?.modified().ok();
                if cached.as_ref().is_none_or(|(s,t)|s.path!=request.path || *t!=stamp) {
                    cached=None;
                    cached=Some((Source::open(&request.path)?,stamp));
                }
                let source=&cached.as_ref().unwrap().0;
                let image=source.render(request.page,request.dpi)?;
                let (width,height)=image.dimensions();
                let image=if width.max(height)>3200 {
                    imageops::thumbnail(&image,3200,3200)
                } else {image};
                Ok(Preview{width,height,image:texture(image),count:source.count()})
            })).unwrap_or_else(|_|Err(anyhow::anyhow!(tr("미리 보기 렌더링 오류", "Preview rendering failed"))));
            if events.send(Event::Preview(request.ticket,result)).is_err(){break;}
        }
    }).expect("preview thread");
    tx
}

pub enum Work {
    Discover(Vec<PathBuf>),
    Install(Assets),
    Recognize{assets:Assets,settings:Settings,files:Vec<(usize,PathBuf)>,output:Option<(PathBuf,Vec<Format>)>},
    Save(Arc<Document>,Format,PathBuf),
    SaveAll(Vec<Arc<Document>>,PathBuf,Vec<Format>),
}

impl Work {
    pub fn launch(self,events:UnboundedSender<Event>)->Result<Control> {
        let reporter=events.clone();
        let control=Control::new(move |msg|{let _=reporter.send(Event::Status(msg));});
        let worker=control.clone();
        std::thread::Builder::new().name("document-worker".into()).stack_size(12*1024*1024).spawn(move ||{
            let outcome=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||self.run(&worker,&events)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!(tr("문서 처리 중 내부 오류가 발생했습니다", "An error occurred while processing the document"))));
            let _=events.send(Event::Finish(outcome));
        })?;
        Ok(control)
    }

    fn run(self,control:&Control,events:&UnboundedSender<Event>)->Result<String> {
        match self {
            Work::Discover(paths)=>{
                let files=batch::collect(&paths,true)?;
                control.check()?;
                let _=events.send(Event::Files(files));
                Ok(tr("문서를 불러왔습니다", "Documents loaded").to_owned())
            }
            Work::Install(assets)=>{
                assets.install(control)?;
                Ok(tr("모델 설치 및 검증 완료", "Models installed and verified").to_owned())
            }
            Work::Save(doc,format,path)=>{
                let path=export::save(&doc,format,&path,true,control)?;
                Ok(message!("저장 완료 · {}", "Saved · {}",path.display()))
            }
            Work::SaveAll(documents,dir,formats)=>{
                let paths=documents.iter().map(|doc|doc.source.clone()).collect::<Vec<_>>();
                let jobs=batch::plan(&paths,&formats,Some(&dir),false)?;
                let mut failures=Vec::new();
                for (doc,job) in documents.iter().zip(&jobs) {
                    for (fmt,destination) in &job.targets {
                        control.check()?;
                        if let Err(e)=export::save(doc,*fmt,destination,false,control) {
                            failures.push(format!("{} · {e:#}",destination.display()));
                        }
                    }
                }
                anyhow::ensure!(failures.is_empty(),message!("{}개 저장 실패 · {}", "Files not saved: {} · {}",failures.len(),failures[0]));
                Ok(message!("문서 {}개 저장 완료 · {}", "Saved {} documents · {}",documents.len(),dir.display()))
            }
            Work::Recognize{assets,settings,files,output}=>{
                let start=Instant::now();
                let paths=files.iter().map(|(_,p)|p.clone()).collect::<Vec<_>>();
                let jobs=if let Some((dir,formats))=&output {
                    batch::plan(&paths,formats,Some(dir),false)?
                } else {batch::plan(&paths,&[],None,false)?};
                let mut engine=settings.load(&assets,control)?;
                let mut failures=0;
                let mut pages=0;
                let mut warnings=0;
                for ((index,_),job) in files.into_iter().zip(&jobs) {
                    control.check()?;
                    events.send(Event::Start(index)).ok().context(tr("종료됨", "Closed"))?;
                    let result=job.run(&mut engine,&settings,control,|p|{
                        let _=events.send(Event::Page(index,p.clone()));
                    });
                    if let Ok(doc)=&result {
                        pages+=doc.pages.len();
                        warnings+=doc.pages.iter().map(|p|p.warnings.len()).sum::<usize>();
                    } else {failures+=1;}
                    let _=events.send(Event::Result(index,result.map(Arc::new)));
                }
                control.check()?;
                if failures>0 {anyhow::bail!(message!("{}개 중 {failures}개 실패 · 파일 목록에서 오류를 확인하세요", "{failures} of {} failed · Check the file list for details",jobs.len()));}
                let saved=output.map(|(d,_)|format!(" · {}",d.display())).unwrap_or_default();
                let note=if warnings>0 {message!(" · 경고 {warnings}건", " · Warnings {warnings}")}else{String::new()};
                Ok(message!("{pages}쪽 인식 완료 · {:.1}초 · {}{note}{saved}", "Processed {pages} pages · {:.1}s · {}{note}{saved}",start.elapsed().as_secs_f32(),engine.backend()))
            }
        }
    }
}
