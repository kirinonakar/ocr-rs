//! In-memory GPUI scenes. No desktop window, input injection or screen capture.
use super::{Workspace,state::{Action,Menu,Boxes}};
use anyhow::Result;
use gpui::{HeadlessAppContext,WindowHandle,AppContext,px,size};
use gpui_renderer_wgpu::{CosmicTextSystem,WgpuHeadlessRenderer};
use ocr_rs::Assets;
use ocr_rs::locale::Language;
use super::preferences::{Theme,Preferences};
static RENDER:std::sync::Mutex<()>=std::sync::Mutex::new(());
use std::{path::PathBuf,sync::Arc,time::{Duration,Instant}};

fn context()->HeadlessAppContext {
    HeadlessAppContext::with_platform(Arc::new(CosmicTextSystem::new("Malgun Gothic")),Arc::new(()),
        ||Ok(Some(Box::new(WgpuHeadlessRenderer::new()?))))
}

fn render(cx:&mut HeadlessAppContext,handle:WindowHandle<Workspace>,name:&str)->Result<()> {
    cx.run_until_parked();
    cx.update_window(handle.into(),|_,window,cx|window.draw(cx).clear(cx))?;
    let image=cx.capture_screenshot(handle.into())?;
    std::fs::create_dir_all("target/render-tests")?;
    image.save(format!("target/render-tests/{name}.png"))?;
    assert!(image.pixels().any(|p|p[2]>165 && p[0]<100));
    Ok(())
}

#[test]
fn start_and_settings()->Result<()> {
    let _serial=RENDER.lock().unwrap();
    let mut cx=context();
    let root=tempfile::tempdir()?;
    Preferences{language:Language::Ko,theme:Theme::Light}.save(root.path())?;
    let assets=Assets::new(Some(root.path().to_owned()))?;
    let handle=cx.open_window(size(px(1050.),px(660.)),|w,cx|cx.new(|cx|Workspace::new(assets,vec![],w,cx)))?;
    cx.simulate_window_scale_factor_change(handle.into(),1.);
    render(&mut cx,handle,"install")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::Toggle(Menu::Models),w,cx))?;
    render(&mut cx,handle,"models")?;
    handle.update(&mut cx,|s,w,cx|{s.ready=true;s.act(Action::Dismiss,w,cx);})?;
    render(&mut cx,handle,"empty")?;
    handle.update(&mut cx,|s,w,cx|{
        s.act(Action::SetTheme(Theme::Dark),w,cx);
        s.act(Action::SetLanguage(Language::En),w,cx);
    })?;
    render(&mut cx,handle,"interface")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::Dismiss,w,cx))?;
    render(&mut cx,handle,"empty-dark-en")?;
    assert_eq!(Preferences::load(root.path(),gpui::WindowAppearance::Light),Preferences{language:Language::En,theme:Theme::Dark});
    Ok(())
}

#[test]
#[ignore="requires the local models and tests/fixtures.ps1 tmp/fixtures"]
fn render_recognized_page()->Result<()> {
    let _serial=RENDER.lock().unwrap();
    let mut cx=context();
    let assets=Assets::new(None)?;
    let inputs=vec![PathBuf::from("tmp/fixtures/report.png"),PathBuf::from("tmp/fixtures/한글 日本語.png")];
    let handle=cx.open_window(size(px(1370.),px(913.)),|w,cx|cx.new(|cx|Workspace::new(assets,inputs,w,cx)))?;
    cx.simulate_window_scale_factor_change(handle.into(),1.);
    handle.update(&mut cx,|s,w,_|{s.ui=Preferences{language:Language::Ko,theme:Theme::Light};s.ui.apply(w);})?;
    await_work(&mut cx,handle)?;
    render(&mut cx,handle,"opened")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::Run,w,cx))?;
    await_work(&mut cx,handle)?;
    handle.update(&mut cx,|s,_,_|{
        assert!(!s.error,"{}",s.message);
        assert!(s.page().unwrap().text().contains("日本語"));
    })?;
    render(&mut cx,handle,"results")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::SelectBlock(3,true),w,cx))?;
    render(&mut cx,handle,"selected")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::Toggle(Menu::Batch),w,cx))?;
    render(&mut cx,handle,"batch")?;
    handle.update(&mut cx,|s,w,cx|{
        s.act(Action::Boxes(Boxes::Characters),w,cx);
        s.act(Action::Raw(true),w,cx);
        s.act(Action::Zoom(1),w,cx);
    })?;
    render(&mut cx,handle,"markdown")?;
    handle.update(&mut cx,|s,w,cx|s.act(Action::Toggle(Menu::Save),w,cx))?;
    render(&mut cx,handle,"save")?;
    handle.update(&mut cx,|s,w,cx|{
        s.ui=Preferences{language:Language::En,theme:Theme::Dark};
        s.ui.apply(w);
        s.act(Action::Raw(false),w,cx);
        s.act(Action::Fit,w,cx);
        s.act(Action::Boxes(Boxes::Lines),w,cx);
        s.message="Ready".to_owned();
    })?;
    render(&mut cx,handle,"dark-results")?;
    Ok(())
}

fn await_work(cx:&mut HeadlessAppContext,handle:WindowHandle<Workspace>)->Result<()> {
    let start=Instant::now();
    loop {
        cx.run_until_parked();
        let ready=handle.update(cx,|s,_,_|s.busy.is_none() && (s.preview.is_some()||s.preview_error.is_some()||s.error))?;
        if ready {break;}
        assert!(start.elapsed()<Duration::from_secs(210));
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}
