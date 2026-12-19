//! In-memory GPUI scenes. No desktop window, input injection or screen capture.
use super::preferences::{Preferences, Theme};
use super::{
    Workspace,
    state::{Action, Boxes, Menu, Tab},
};
use anyhow::Result;
use gpui::{
    AppContext, HeadlessAppContext, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Point, WindowHandle, point, px, size,
};
use gpui_renderer_wgpu::{CosmicTextSystem, WgpuHeadlessRenderer};
use ocr_rs::locale::Language;
use ocr_rs::{Assets, inference::Mode};
static RENDER: std::sync::Mutex<()> = std::sync::Mutex::new(());
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

fn context() -> HeadlessAppContext {
    HeadlessAppContext::with_platform(
        Arc::new(CosmicTextSystem::new("Malgun Gothic")),
        Arc::new(()),
        || Ok(Some(Box::new(WgpuHeadlessRenderer::new()?))),
    )
}

fn drag(
    cx: &mut HeadlessAppContext,
    handle: WindowHandle<Workspace>,
    from: Point<Pixels>,
    to: Point<Pixels>,
) -> Result<()> {
    // These events are dispatched to the in-memory GPUI test platform.
    let button = MouseButton::Left;
    for event in [
        PlatformInput::MouseMove(MouseMoveEvent {
            position: from,
            ..Default::default()
        }),
        PlatformInput::MouseDown(MouseDownEvent {
            position: from,
            button,
            click_count: 1,
            ..Default::default()
        }),
        PlatformInput::MouseMove(MouseMoveEvent {
            position: to,
            pressed_button: Some(button),
            ..Default::default()
        }),
        PlatformInput::MouseUp(MouseUpEvent {
            position: to,
            button,
            click_count: 1,
            ..Default::default()
        }),
    ] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.dispatch_event(event, cx);
        })?;
    }
    Ok(())
}

fn render(cx: &mut HeadlessAppContext, handle: WindowHandle<Workspace>, name: &str) -> Result<()> {
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear(cx))?;
    let image = cx.capture_screenshot(handle.into())?;
    std::fs::create_dir_all("target/render-tests")?;
    image.save(format!("target/render-tests/{name}.png"))?;
    assert!(image.pixels().any(|p| p[2] > 165 && p[0] < 100));
    Ok(())
}

#[test]
fn preview_wraps_with_one_font_size_and_keeps_manual_breaks() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let root = tempfile::tempdir()?;
    let assets = Assets::new(Some(root.path().to_owned()))?;
    let handle = cx.open_window(size(px(980.), px(660.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![], w, cx))
    })?;
    handle.update(&mut cx, |s, w, _| {
        let text = "제목\n\n길이가 다른 번역문을 입력하고 박스 너비에 따라 자동으로 줄을 바꿉니다.\nABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut previous = usize::MAX;
        for width in [110., 560.] {
            let (spacing, lines) = super::positioned::fit_paragraph(
                text.into(), s.output_font(), width, 180., 0x152339, f32::INFINITY, 1.3, w,
            );
            assert_eq!(lines.len(), 4);
            assert!(lines[1].text.is_empty());
            assert!(lines.iter().all(|line| line.font_size() == lines[0].font_size()));
            let rows = lines.iter().map(|l| l.wrap_boundaries().len() + 1).sum::<usize>();
            assert!(rows < previous);
            assert!(spacing * rows <= px(180.));
            if width == 110. {
                assert!(!lines[2].wrap_boundaries().is_empty());
                assert!(!lines[3].wrap_boundaries().is_empty());
            }
            previous = rows;
        }
    })?;
    Ok(())
}

#[test]
fn start_and_settings() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let root = tempfile::tempdir()?;
    Preferences {
        language: Language::Ko,
        theme: Theme::Light,
    }
    .save(root.path())?;
    let assets = Assets::new(Some(root.path().to_owned()))?;
    let handle = cx.open_window(size(px(980.), px(660.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![], w, cx))
    })?;
    cx.simulate_window_scale_factor_change(handle.into(), 1.);
    render(&mut cx, handle, "install")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::Toggle(Menu::Models), w, cx)
    })?;
    render(&mut cx, handle, "models")?;
    handle.update(&mut cx, |s, w, cx| {
        s.ready = true;
        s.backend = Some("CPU".to_owned());
        s.act(Action::Dismiss, w, cx);
    })?;
    render(&mut cx, handle, "empty")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::SetTheme(Theme::Dark), w, cx);
        s.act(Action::SetLanguage(Language::En), w, cx);
    })?;
    render(&mut cx, handle, "interface")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::Toggle(Menu::Fonts), w, cx)
    })?;
    render(&mut cx, handle, "fonts")?;
    handle.update(&mut cx, |s, w, cx| {
        assert!(!s.fonts.is_empty());
        s.act(Action::Font(Some(0)), w, cx);
        assert_eq!(s.output_font().family.as_ref(), s.fonts[0].as_str());
        assert!(!s.settings.use_layout_deform);
        s.act(Action::ToggleLayoutDeform, w, cx);
        assert!(s.settings.use_layout_deform);
        s.act(Action::SkipPdfText, w, cx);
        s.act(Action::ExcludeRuby, w, cx);
        assert!(!s.options.auto_background);
        s.act(Action::AutoBackground, w, cx);
        let saved = ocr_rs::output_options::OutputOptions::read(root.path());
        assert!(saved.auto_background);
        s.act(Action::AutoBackground, w, cx);
        assert!(!s.options.auto_background);
        assert_eq!(saved.font, s.options.font);
        assert!(saved.use_layout_deform);
        assert!(saved.skip_pdf_text);
        assert!(saved.exclude_ruby);
        s.act(Action::ExcludeRuby, w, cx);
        assert!(!s.options.exclude_ruby);
    })?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Dismiss, w, cx))?;
    render(&mut cx, handle, "empty-dark-en")?;
    handle.update(&mut cx, |s, w, cx| {
        assert!(s.settings.translate.is_none());
        assert_eq!(s.options.translation_language.as_str(), "Korean");
        s.act(Action::Toggle(Menu::Translate), w, cx);
    })?;
    render(&mut cx, handle, "translation-language")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::TranslationLanguage(1), w, cx);
        assert!(s.settings.translate.is_none());
        s.act(Action::Dismiss, w, cx);
        s.act(Action::ToggleTranslation, w, cx);
        assert_eq!(s.settings.translate.as_ref().unwrap().as_str(), "English");
        s.act(Action::TranslationLanguage(2), w, cx);
        assert_eq!(s.settings.translate.as_ref().unwrap().as_str(), "Japanese");
        s.act(Action::Dismiss, w, cx);
    })?;
    render(&mut cx, handle, "translation-on")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::ToggleTranslation, w, cx);
        assert!(s.settings.translate.is_none());
        let saved = ocr_rs::output_options::OutputOptions::read(root.path());
        assert!(!saved.translation_enabled);
        assert_eq!(saved.translation_language.as_str(), "Japanese");
    })?;
    assert_eq!(
        Preferences::load(root.path(), gpui::WindowAppearance::Light),
        Preferences {
            language: Language::En,
            theme: Theme::Dark
        }
    );
    let dir = root.path().join("alternate");
    handle.update(&mut cx, |s, _, _| s.use_folder(dir.clone()))??;
    assert!(root.path().join("storage.json").is_file());
    assert!(!dir.join("interface.json").exists());
    Ok(())
}

#[test]
#[ignore = "requires the local models and tests/fixtures.ps1 tmp/fixtures"]
fn render_recognized_page() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let assets = Assets::new(None)?;
    let inputs = vec![
        PathBuf::from("tmp/fixtures/report.png"),
        PathBuf::from("tmp/fixtures/한글 日本語.png"),
    ];
    let config = tempfile::tempdir()?;
    let handle = cx.open_window(size(px(1370.), px(913.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, config.path().to_owned(), inputs, w, cx))
    })?;
    cx.simulate_window_scale_factor_change(handle.into(), 1.);
    handle.update(&mut cx, |s, w, _| {
        s.ui = Preferences {
            language: Language::Ko,
            theme: Theme::Light,
        };
        s.ui.apply(w);
    })?;
    await_work(&mut cx, handle)?;
    render(&mut cx, handle, "opened")?;
    let start = Instant::now();
    while handle.update(&mut cx, |s, _, _| s.loading.is_some())? {
        cx.run_until_parked();
        assert!(start.elapsed() < Duration::from_secs(180));
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.update(&mut cx, |s, _, _| {
        assert!(s.backend.is_some(), "{:?}", s.model_error)
    })?;
    render(&mut cx, handle, "ready")?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Run, w, cx))?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, _, _| {
        assert!(!s.error, "{}", s.message);
        assert!(s.page().unwrap().text().contains("日本語"));
    })?;
    render(&mut cx, handle, "results")?;
    let (position, original) = handle.update(&mut cx, |s, _, _| {
        let paper = s.interaction.result_paper.get();
        let page = s.page().unwrap();
        let [x, y] = page.blocks[0].quad.point(0.5, 0.5);
        (
            paper.origin
                + point(
                    paper.size.width * (x / page.width as f32),
                    paper.size.height * (y / page.height as f32),
                ),
            page.text(),
        )
    })?;
    for click_count in 1..=2 {
        for event in [
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            }),
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count,
                ..Default::default()
            }),
        ] {
            cx.update_window(handle.into(), |_, w, cx| w.dispatch_event(event, cx))?;
        }
        render(
            &mut cx,
            handle,
            if click_count == 1 {
                "html-selected"
            } else {
                "html-edit"
            },
        )?;
        handle.update(&mut cx, |s, _, _| {
            assert_eq!(s.selected_block, Some(0));
            assert_eq!(s.editing.is_some(), click_count == 2);
        })?;
    }
    handle.update(&mut cx, |s, w, cx| {
        use gpui::EntityInputHandler;
        s.editing.as_ref().unwrap().editor.update(cx, |editor, cx| {
            assert!(editor.focus.is_focused(w));
            let len = editor.text().encode_utf16().count();
            editor.replace_text_in_range(Some(0..len), "수정 日本語", w, cx);
        });
    })?;
    cx.update_window(handle.into(), |_, w, cx| {
        w.dispatch_event(
            PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("ctrl-enter").unwrap(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
    })?;
    cx.run_until_parked();
    handle.update(&mut cx, |s, w, cx| {
        assert!(s.editing.is_none());
        assert_eq!(s.page().unwrap().blocks[0].lines[0].text, "수정 日本語");
        s.act(Action::Undo, w, cx);
        assert_eq!(s.page().unwrap().text(), original);
    })?;
    handle.update(&mut cx, |s, w, cx| {
        assert_eq!(s.tab, Tab::Html);
        assert_eq!(s.preview_scroll.max_offset().x, px(0.));
        assert_eq!(s.result_scroll.max_offset().x, px(0.));
        assert!(s.backend.is_some());
        s.act(Action::View(Tab::Blocks), w, cx);
        s.act(Action::SelectBlock(3, true), w, cx)
    })?;
    render(&mut cx, handle, "selected")?;
    handle.update(&mut cx, |s, w, cx| {
        let old = s.page().unwrap().text();
        s.edit_block(0, "ⓐ 수정 日本語".into());
        assert!(s.page().unwrap().markdown().contains("ⓐ 수정 日本語"));
        assert_eq!(s.page().unwrap().blocks[0].lines[0].text, "ⓐ 수정 日本語");
        s.act(Action::Undo, w, cx);
        assert_eq!(s.page().unwrap().text(), old);
        assert_eq!(s.options.recent.len(), 2);
        s.act(Action::Toggle(Menu::Recent), w, cx);
    })?;
    render(&mut cx, handle, "recent")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::Toggle(Menu::Batch), w, cx)
    })?;
    render(&mut cx, handle, "batch")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::Boxes(Boxes::Characters), w, cx);
        s.act(Action::View(Tab::Markdown), w, cx);
        s.act(Action::Zoom(1), w, cx);
    })?;
    render(&mut cx, handle, "markdown")?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Toggle(Menu::Save), w, cx))?;
    render(&mut cx, handle, "save")?;
    handle.update(&mut cx, |s, w, cx| {
        s.ui = Preferences {
            language: Language::En,
            theme: Theme::Dark,
        };
        s.ui.apply(w);
        s.act(Action::View(Tab::Html), w, cx);
        s.act(Action::Fit, w, cx);
        s.act(Action::Boxes(Boxes::Lines), w, cx);
        s.message.clear();
    })?;
    render(&mut cx, handle, "dark-results")?;
    let (from, to, old) = handle.update(&mut cx, |s, _, _| {
        let r = s.interaction.paper.get();
        let at = |x: f32, y: f32| {
            r.origin + point(r.size.width * (x / 1340.), r.size.height * (y / 1690.))
        };
        (
            at(480., 900.),
            at(825., 1014.),
            s.page().unwrap().markdown(),
        )
    })?;
    drag(&mut cx, handle, from, to)?;
    render(&mut cx, handle, "selection")?;
    handle.update(&mut cx, |s, w, cx| {
        let [x, y, _, _] = s.interaction.selection.expect("selection hit").bounds();
        assert!((x - 480.).abs() < 2. && (y - 900.).abs() < 2.);
        s.act(Action::Retry(Mode::Formula), w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| {
        assert!(!s.error, "{}", s.message);
        assert!(s.entries[0].undo.is_some());
        let page = s.page().unwrap();
        assert_eq!(page.blocks.iter().filter(|b| b.is_formula()).count(), 1);
        assert!(page.markdown().contains("Busan") && page.markdown().contains("東京"));
        assert_eq!(s.generation, 1);
        s.act(Action::Undo, w, cx);
        assert_eq!(s.page().unwrap().markdown(), old);
        for _ in 0..4 {
            s.act(Action::Zoom(1), w, cx);
        }
    })?;
    render(&mut cx, handle, "zoom")?;
    let (horizontal, vertical, doc) = handle.update(&mut cx, |s, _, _| {
        let scroll = &s.preview_scroll;
        let max = scroll.max_offset();
        assert!(max.x > px(0.) && max.y > px(0.), "{max:?}");
        let view = scroll.bounds();
        (
            point(view.left() + px(16.), view.bottom() - px(6.)),
            point(view.right() - px(6.), view.top() + px(16.)),
            s.entries[0].doc.clone().unwrap(),
        )
    })?;
    drag(
        &mut cx,
        handle,
        horizontal,
        horizontal + point(px(120.), px(0.)),
    )?;
    drag(&mut cx, handle, vertical, vertical + point(px(0.), px(92.)))?;
    render(&mut cx, handle, "scrolled")?;
    let (right, before) = handle.update(&mut cx, |s, _, _| {
        let offset = s.preview_scroll.offset();
        assert_eq!(offset, s.result_scroll.offset());
        (s.result_scroll.bounds(), offset)
    })?;
    let at = point(right.right() - px(6.), right.top() + px(108.));
    drag(&mut cx, handle, at, at + point(px(0.), px(38.)))?;
    render(&mut cx, handle, "scroll-right")?;
    let after = handle.update(&mut cx, |s, _, _| {
        assert_eq!(s.preview_scroll.offset(), s.result_scroll.offset());
        assert!(s.preview_scroll.offset().y < before.y);
        s.preview_scroll.offset()
    })?;
    cx.update_window(handle.into(), |_, w, cx| {
        w.dispatch_event(
            PlatformInput::Scroll(gpui::ScrollEvent {
                position: right.center(),
                delta: gpui::ScrollDelta::Pixels(point(px(32.), px(0.))),
                ..Default::default()
            }),
            cx,
        );
    })?;
    render(&mut cx, handle, "wheel-right")?;
    handle.update(&mut cx, |s, _, _| {
        let offset = s.preview_scroll.offset();
        assert_eq!(offset, s.result_scroll.offset());
        assert!(offset.x < px(0.) && offset.y < px(0.), "{offset:?}");
        assert!(offset.x > after.x, "{offset:?} vs {after:?}");
        // At 50% the page is 670px wide and fits, even though extra
        // gutters would overflow the 684px panel. Only Y can scroll.
        s.zoom = 50;
    })?;
    render(&mut cx, handle, "vertical-only")?;
    handle.update(&mut cx, |s, w, cx| {
        for pane in [&s.preview_scroll, &s.result_scroll] {
            assert_eq!(pane.max_offset().x, px(0.));
            assert!(pane.max_offset().y > px(0.));
        }
        s.act(Action::Fit, w, cx);
    })?;
    render(&mut cx, handle, "fit-again")?;
    handle.update(&mut cx, |s, w, cx| {
        for pane in [&s.preview_scroll, &s.result_scroll] {
            assert_eq!(pane.offset(), point(px(0.), px(0.)));
        }
        s.act(Action::Run, w, cx);
        assert!(s.busy.is_none());
        s.discover(vec![PathBuf::from("tmp/fixtures/table.png")], cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| {
        assert_eq!(s.pending(), 1);
        s.act(Action::Run, w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, _, _| {
        assert_eq!(s.pending(), 0);
        assert_eq!(s.generation, 1);
        assert!(Arc::ptr_eq(&doc, s.entries[0].doc.as_ref().unwrap()));
        assert!(s.page().unwrap().text().contains("Busan"));
    })?;
    Ok(())
}

fn await_work(cx: &mut HeadlessAppContext, handle: WindowHandle<Workspace>) -> Result<()> {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        let ready = handle.update(cx, |s, _, _| {
            s.busy.is_none() && (s.preview.is_some() || s.preview_error.is_some() || s.error)
        })?;
        if ready {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(210));
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
#[ignore = "set OCR_RS_TEST_IMAGE to a Japanese page with adjacent vertical paragraphs and ruby"]
fn vertical_ruby_and_horizontal_translation() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let config = tempfile::tempdir()?;
    let assets = Assets::new(None)?;
    let image = PathBuf::from(std::env::var_os("OCR_RS_TEST_IMAGE").unwrap());
    let handle = cx.open_window(size(px(1600.), px(1100.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, config.path().to_owned(), vec![image], w, cx))
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Run, w, cx))?;
    await_work(&mut cx, handle)?;
    let source = handle.update(&mut cx, |s, w, cx| {
        assert!(!s.error, "{}", s.message);
        s.act(Action::View(Tab::Html), w, cx);
        s.current().unwrap().doc.clone().unwrap()
    })?;
    assert!(
        source.pages[0]
            .blocks
            .iter()
            .any(|b| ocr_rs::inline::has_ruby(&b.text))
    );
    render(&mut cx, handle, "vertical-ruby")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::ExcludeRuby, w, cx);
        s.act(Action::Dismiss, w, cx);
    })?;
    render(&mut cx, handle, "vertical-base")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::ExcludeRuby, w, cx);
        assert!(Arc::ptr_eq(
            &source,
            s.current().unwrap().doc.as_ref().unwrap()
        ));
        s.act(Action::View(Tab::Markdown), w, cx);
    })?;
    render(&mut cx, handle, "inline-ruby")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::View(Tab::Html), w, cx);
        s.act(Action::ToggleTranslation, w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, _, _| {
        assert!(!s.error, "{}", s.message);
        let blocks = &s.page().unwrap().blocks;
        assert!(blocks.len() < source.pages[0].blocks.len());
        assert!(blocks.iter().all(|b| !ocr_rs::inline::has_ruby(&b.text)));
    })?;
    render(&mut cx, handle, "horizontal-translation")
}

#[test]
#[ignore = "requires local OCR, translation models and tests/fixtures.ps1 tmp/fixtures"]
fn translated_selection_reflows_after_retry_and_edit() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let config = tempfile::tempdir()?;
    let assets = Assets::new(None)?;
    let handle = cx.open_window(size(px(1170.), px(720.)), |w, cx| {
        let inputs = vec![PathBuf::from("tmp/fixtures/한글 日本語.png")];
        cx.new(|cx| Workspace::with_config(assets, config.path().to_owned(), inputs, w, cx))
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::ToggleTranslation, w, cx);
        s.act(Action::Run, w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| {
        assert!(!s.error, "{}", s.message);
        assert!(s.entries[0].doc.as_ref().unwrap().translated.is_some());
        let p = s.page().unwrap();
        s.interaction.selection = Some(ocr_rs::Quad::rect(0., 0., p.width as f32, p.height as f32));
        s.act(Action::Retry(Mode::Text), w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, _, _| {
        assert!(!s.error, "{}", s.message);
        assert!(s.entries[0].undo.is_some());
        let p = s.page().unwrap();
        assert_eq!(p.blocks.len(), 1);
        let block = &p.blocks[0];
        assert_eq!(block.paragraph_bounds(true, block.quad), Some(block.quad));
    })?;
    render(&mut cx, handle, "translated-retry")?;
    handle.update(&mut cx, |s, _, _| {
        s.edit_block(0, "제목\n영역의 너비에 맞게 긴 문장을 줄바꿈하고 같은 영역의 글자 크기를 일정하게 유지합니다.\n마지막 줄".into());
    })?;
    render(&mut cx, handle, "translated-edited")?;
    Ok(())
}

#[test]
#[ignore = "set OCR_RS_TEST_PDF (three or more pages) and OCR_RS_TEST_IMAGE"]
fn cancel_resume_and_vertical_layout() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let assets = Assets::new(None)?;
    let root = tempfile::tempdir()?;
    let pdf = PathBuf::from(std::env::var_os("OCR_RS_TEST_PDF").unwrap());
    let image = PathBuf::from(std::env::var_os("OCR_RS_TEST_IMAGE").unwrap());
    let handle = cx.open_window(size(px(1590.), px(1150.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![pdf], w, cx))
    })?;
    cx.simulate_window_scale_factor_change(handle.into(), 1.);
    await_work(&mut cx, handle)?;
    for target in 1..=2 {
        handle.update(&mut cx, |s, w, cx| s.act(Action::Run, w, cx))?;
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            let done = handle.update(&mut cx, |s, w, cx| {
                let count = s
                    .current()
                    .unwrap()
                    .doc
                    .as_ref()
                    .map_or(0, |d| d.pages.len());
                if count >= target {
                    s.act(Action::Cancel, w, cx);
                    true
                } else {
                    assert!(s.busy.is_some(), "{}", s.message);
                    false
                }
            })?;
            if done {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(180));
            std::thread::sleep(Duration::from_millis(15));
        }
        await_work(&mut cx, handle)?;
        handle.update(&mut cx, |s, _, _| {
            let doc = Arc::make_mut(s.entries[0].doc.as_mut().unwrap());
            assert_eq!(doc.pages.len(), target);
            if target == 1 {
                doc.pages[0].warnings.push("retained".into());
            } else {
                assert_eq!(doc.pages[0].warnings.last().unwrap(), "retained");
                assert_eq!(doc.pages[1].number, 2);
            }
        })?;
    }
    render(&mut cx, handle, "exam-html")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::Boxes(Boxes::Lines), w, cx);
        s.zoom = 52;
        s.preview_scroll.set_offset(point(px(-315.), px(-570.)));
    })?;
    render(&mut cx, handle, "exam-detail")?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Fit, w, cx))?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::View(Tab::Markdown), w, cx)
    })?;
    render(&mut cx, handle, "exam-md")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::View(Tab::Html), w, cx);
        s.act(Action::Page(1), w, cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, _, _| {
        assert_eq!(s.page().unwrap().number, 2);
        s.zoom = 75;
        s.preview_scroll.set_offset(point(px(-90.), px(-325.)));
    })?;
    render(&mut cx, handle, "exam-second-page")?;
    handle.update(&mut cx, |s, w, cx| {
        s.act(Action::CloseAll, w, cx);
        s.act(Action::View(Tab::Html), w, cx);
        s.discover(vec![image], cx);
    })?;
    await_work(&mut cx, handle)?;
    handle.update(&mut cx, |s, w, cx| s.act(Action::Run, w, cx))?;
    await_work(&mut cx, handle)?;
    render(&mut cx, handle, "vertical-html")?;
    assert!(handle.update(&mut cx, |s, _, _| {
        s.page()
            .unwrap()
            .blocks
            .iter()
            .any(|b| b.kind == "vertical_text" && b.lines.len() > 1)
    })?);
    Ok(())
}

#[test]
#[ignore = "requires installed Hy-MT3 and runtime"]
fn toggle_translates_existing_results_without_source_files() -> Result<()> {
    use super::state::Entry;
    use ocr_rs::{Block, Document, Page, Quad};
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let root = tempfile::tempdir()?;
    let assets = Assets::new(None)?;
    let handle = cx.open_window(size(px(1050.), px(660.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![], w, cx))
    })?;
    let text = "Today is a beautiful day.";
    let source = Arc::new(Document {
        source: root.path().join("missing.pdf"),
        source_sha256: String::new(),
        total_pages: 2,
        dpi: 144,
        model: "test",
        backend: String::new(),
        translated: None,
        pages: (1..=2)
            .map(|number| Page {
                number,
                width: 400,
                height: 200,
                preserve_pdf_text: false,
                warnings: vec![],
                blocks: vec![Block {
                    kind: "text".into(),
                    quad: Quad::rect(10., 10., 300., 40.),
                    layout_score: None,
                    text: text.into(),
                    markdown: text.into(),
                    lines: vec![],
                    table: None,
                    bars: vec![],
                }],
            })
            .collect(),
    });
    handle.update(&mut cx, |s, w, cx| {
        for _ in 0..2 {
            let mut entry = Entry::new(source.source.clone());
            entry.count = 2;
            entry.number = 2;
            entry.doc = Some(source.clone());
            s.entries.push(entry);
        }
        s.entries.push(Entry::new("unrecognized.png".into()));
        s.act(Action::ToggleTranslation, w, cx);
        assert!(s.busy.is_some());
    })?;
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if handle.update(&mut cx, |s, _, _| s.busy.is_none())? {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(180));
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.update(&mut cx, |s, w, cx| {
        assert!(!s.error, "{}", s.message);
        let translated = s.entries[0].doc.clone().unwrap();
        for entry in &s.entries[..2] {
            assert!(
                entry
                    .page()
                    .unwrap()
                    .text()
                    .chars()
                    .any(|c| ('가'..='힣').contains(&c))
            );
        }
        assert!(s.entries[2].doc.is_none());
        s.act(Action::ToggleTranslation, w, cx);
        for entry in &s.entries[..2] {
            assert_eq!(entry.number, 2);
            assert_eq!(entry.page().unwrap().text(), text);
            assert!(Arc::ptr_eq(entry.doc.as_ref().unwrap(), &source));
        }
        s.act(Action::ToggleTranslation, w, cx);
        assert!(s.busy.is_none());
        assert!(Arc::ptr_eq(s.entries[0].doc.as_ref().unwrap(), &translated));
    })?;
    Ok(())
}

fn html_fixture() -> Result<(HeadlessAppContext, WindowHandle<Workspace>, tempfile::TempDir)> {
    use super::{state::Entry, worker};
    use ocr_rs::{Block, Document, Line, Page, Quad};
    let mut cx = context();
    let root = tempfile::tempdir()?;
    let assets = Assets::new(Some(root.path().to_owned()))?;
    let handle = cx.open_window(size(px(1100.), px(700.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![], w, cx))
    })?;
    cx.simulate_window_scale_factor_change(handle.into(), 1.);
    handle.update(&mut cx, |s, _, cx| {
        let quad = Quad::rect(20., 20., 300., 80.);
        let mut entry = Entry::new(root.path().join("colors.png"));
        entry.doc = Some(Arc::new(Document {
            source: entry.path.clone(),
            source_sha256: String::new(),
            total_pages: 1,
            dpi: 144,
            model: "test",
            backend: String::new(),
            translated: None,
            pages: vec![Page {
                number: 1,
                width: 360,
                height: 160,
                preserve_pdf_text: false,
                warnings: vec![],
                blocks: vec![Block {
                    kind: "text".into(),
                    quad,
                    layout_score: None,
                    text: "TEST".into(),
                    markdown: "TEST".into(),
                    lines: vec![Line { text: "TEST".into(), quad, estimated: false }],
                    table: None,
                    bars: vec![],
                }],
            }],
        }));
        s.entries.push(entry);
        s.preview = Some(worker::Preview {
            width: 360,
            height: 160,
            count: 1,
            colors: Default::default(),
            image: worker::texture(image::RgbImage::from_fn(360, 160, |x, _| {
                image::Rgb(if x < 65 { [255, 224, 32] } else { [96, 16, 64] })
            })),
        });
        s.ready = true;
        s.tab = Tab::Html;
        s.html_background = false;
        s.options.auto_background = true;
        cx.notify();
    })?;
    Ok((cx, handle, root))
}

#[test]
fn html_block_menu_move_and_deselect() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let (mut cx, handle, _root) = html_fixture()?;
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))?;
    let area = handle.update(&mut cx, |s, _, _| s.interaction.result_paper.get())?;
    let at = |x, y| area.origin + point(area.size.width * x, area.size.height * y);
    let inside = at(0.3, 0.3);
    let blank = at(0.1, 0.9);
    let click = |cx: &mut HeadlessAppContext, position, button| -> Result<()> {
        for event in [
            PlatformInput::MouseMove(MouseMoveEvent { position, ..Default::default() }),
            PlatformInput::MouseDown(MouseDownEvent { position, button, click_count: 1, ..Default::default() }),
            PlatformInput::MouseUp(MouseUpEvent { position, button, click_count: 1, ..Default::default() }),
        ] {
            cx.update_window(handle.into(), |_, w, cx| w.dispatch_event(event, cx))?;
        }
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))?;
        Ok(())
    };
    click(&mut cx, inside, MouseButton::Left)?;
    handle.update(&mut cx, |s, _, _| assert_eq!(s.selected_block, Some(0)))?;
    drag(&mut cx, handle, inside, at(0.4, 0.5))?;
    handle.update(&mut cx, |s, w, cx| {
        let block = &s.page().unwrap().blocks[0];
        assert_eq!(block.quad, block.lines[0].quad);
        for (actual, expected) in block.quad.bounds().into_iter().zip([56., 52., 356., 132.]) {
            assert!((actual - expected).abs() < 0.01, "{actual} vs {expected}");
        }
        s.act(Action::Undo, w, cx);
        assert_eq!(s.page().unwrap().blocks[0].quad.bounds(), [20., 20., 320., 100.]);
    })?;
    click(&mut cx, inside, MouseButton::Left)?;
    drag(&mut cx, handle, inside, at(0.9, 0.9))?;
    handle.update(&mut cx, |s, w, cx| {
        assert_eq!(s.page().unwrap().blocks[0].quad.bounds(), [60., 80., 360., 160.]);
        s.act(Action::Undo, w, cx);
    })?;
    cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))?;
    click(&mut cx, inside, MouseButton::Left)?;
    drag(&mut cx, handle, at(320. / 360., 100. / 160.), at(0.75, 0.5))?;
    handle.update(&mut cx, |s, w, cx| {
        let [x, y, r, b] = s.page().unwrap().blocks[0].quad.bounds();
        assert_eq!([x, y], [20., 20.]);
        assert!((r - 270.).abs() < 0.01 && (b - 80.).abs() < 0.01);
        s.act(Action::Undo, w, cx);
    })?;
    cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))?;
    click(&mut cx, inside, MouseButton::Left)?;
    click(&mut cx, blank, MouseButton::Left)?;
    handle.update(&mut cx, |s, _, _| assert!(s.selected_block.is_none()))?;
    click(&mut cx, inside, MouseButton::Right)?;
    handle.update(&mut cx, |s, _, _| {
        assert!(matches!(s.menu, Some(Menu::HtmlBlock { index: 0, .. })));
        assert_eq!(s.selected_block, Some(0));
    })?;
    click(&mut cx, inside + point(px(32.), px(64.)), MouseButton::Left)?;
    handle.update(&mut cx, |s, w, cx| {
        assert!(s.page().unwrap().blocks.is_empty());
        s.act(Action::Undo, w, cx);
    })?;
    cx.update_window(handle.into(), |_, w, cx| w.draw(cx).clear(cx))?;
    click(&mut cx, inside, MouseButton::Right)?;
    click(&mut cx, inside + point(px(32.), px(24.)), MouseButton::Left)?;
    handle.update(&mut cx, |s, _, _| assert!(s.editing.is_some()))?;
    Ok(())
}

#[test]
fn automatic_colors_paint_the_result_without_the_original_underneath() -> Result<()> {
    let _serial = RENDER.lock().unwrap();
    let (mut cx, handle, _root) = html_fixture()?;
    render(&mut cx, handle, "automatic-colors")?;
    let area = handle.update(&mut cx, |s, _, _| s.interaction.result_paper.get())?;
    let frame = cx.capture_screenshot(handle.into())?;
    let mut paper = 0;
    let mut ink = 0;
    for (x, y, pixel) in frame.enumerate_pixels() {
        if area.contains(&point(px(x as f32), px(y as f32))) {
            let [r,g,b,_] = pixel.0;
            paper += usize::from(r.abs_diff(96)<4 && g.abs_diff(16)<4 && b.abs_diff(64)<4);
            ink += usize::from(r>240 && g>200 && b<50);
        }
    }
    assert!(paper > 1000 && ink > 50, "paper={paper}, ink={ink}, area={area:?}");
    Ok(())
}

#[test]
fn page_turn_keeps_last_raster_until_replacement() -> Result<()> {
    use super::{state::Entry, worker};
    let _serial = RENDER.lock().unwrap();
    let mut cx = context();
    let root = tempfile::tempdir()?;
    let assets = Assets::new(Some(root.path().to_owned()))?;
    let handle = cx.open_window(size(px(1100.), px(700.)), |w, cx| {
        cx.new(|cx| Workspace::with_config(assets, root.path().to_owned(), vec![], w, cx))
    })?;
    handle.update(&mut cx, |s, w, cx| {
        let mut entry = Entry::new(root.path().join("pages.pdf"));
        entry.count = 3;
        s.entries.push(entry);
        let image = worker::texture(image::RgbImage::new(100, 150));
        s.preview = Some(worker::Preview {
            width: 100,
            height: 150,
            count: 3,
            colors: Default::default(),
            image: image.clone(),
        });
        s.zoom = 125;
        for number in [2, 3] {
            s.act(Action::Page(1), w, cx);
            assert_eq!(s.entries[0].number, number);
            assert!(s.preview.is_none());
            let displayed = s.displayed_preview().unwrap();
            assert!(Arc::ptr_eq(&displayed.image, &image));
            assert_eq!((displayed.width, displayed.height), (100, 150));
            assert_eq!(s.zoom, 125);
        }
        s.act(Action::CloseAll, w, cx);
        assert!(s.displayed_preview().is_none());
        assert_eq!(s.zoom, 0);
    })?;
    Ok(())
}
