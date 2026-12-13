use ocr_rs::message;
use ocr_rs::locale::tr;
use super::{components::*, state::*};
use gpui::{prelude::*,img,div,rgb,px,Context,Div,ExternalPaths,Window,FontWeight,KeyDownEvent};
use ocr_rs::inference::{Device,Mode};

pub const TOOLBAR:f32=64.;
pub const HEAD:f32=52.;
pub const FOOT:f32=33.;
pub const TABS:f32=43.;
pub const SPLIT:f32=0.535;

pub fn mode_name(mode:Mode)->&'static str {
    match mode {
        Mode::Auto=>tr("자동 분석", "Auto layout"),Mode::Text=>tr("텍스트", "Text"),Mode::Spotting=>tr("글줄 인식", "Text spotting"),
        Mode::Formula=>tr("수식", "Formula"),Mode::Chart=>tr("그래프", "Chart"),Mode::Table=>tr("표", "Table"),Mode::Seal=>tr("도장", "Seal"),
    }
}
pub fn device_name(device:Device)->&'static str {
    match device {Device::Auto=>tr("자동", "Auto"),Device::Cpu=>"CPU",Device::Gpu=>"GPU"}
}

impl Workspace {
    fn toolbar(&self,cx:&mut Context<Self>)->impl IntoElement {
        let pal=self.ui.theme.palette();
        let idle=self.busy.is_none();
        let run_label=if self.entries.len()>1 {message!("전체 인식 ({})", "Run all ({})",self.entries.len())} else {tr("OCR 실행", "Run OCR").into()};
        row().id("toolbar").flex_none().h(px(TOOLBAR)).px(px(20.)).gap(px(10.)).border_b_1().border_color(rgb(pal.divider))
            .child(row().gap(px(9.)).pr(px(12.)).child(img(self.logo.clone()).size(px(33.)))
                .child(label("ocr-rs",21.,pal.ink).font_family("Segoe UI").font_weight(FontWeight::BOLD)))
            .child(separator(pal)).child(div().w(px(2.)))
            .child(button(pal,Action::Open,Some(Icon::File),tr("파일 열기", "Open files"),Style::Outline,idle,cx))
            .child(button(pal,Action::Folder,Some(Icon::Folder),tr("폴더 추가", "Add folder"),Style::Quiet,idle,cx))
            .child(separator(pal))
            .child(button(pal,Action::Toggle(Menu::Mode),Some(Icon::Layers),mode_name(self.settings.mode),Style::Quiet,idle,cx)
                .child(icon(Icon::Down,14.,pal.muted)))
            .child(button(pal,Action::Toggle(Menu::Device),Some(Icon::Cpu),device_name(self.settings.device),Style::Quiet,idle,cx)
                .child(icon(Icon::Down,14.,pal.muted)))
            .child(spacer())
            .child(square(pal,"preferences",Action::Toggle(Menu::Interface),Icon::Gear,true,cx).size(px(33.)))
            .child(press("models",Action::Toggle(Menu::Models),idle,cx).h(px(35.)).px(px(10.)).gap(px(8.)).rounded(px(7.))
                .hover(move |d|d.bg(rgb(pal.pale))).child(dot(if self.ready{pal.green}else{pal.warning}))
                .child(label(if self.ready {tr("모델 관리", "Models")}else{tr("모델 설치", "Get models")},13.,pal.secondary)))
            .child(if idle {
                button(pal,Action::Run,Some(Icon::Scan),&run_label,Style::Solid,!self.entries.is_empty(),cx).px(px(17.)).h(px(37.))
            } else {
                button(pal,Action::Cancel,Some(Icon::Stop),tr("작업 취소", "Cancel"),Style::Danger,true,cx)
            })
    }

    fn file_tabs(&self,cx:&mut Context<Self>)->impl IntoElement {
        let pal=self.ui.theme.palette();
        let idle=self.busy.is_none();
        let mut tabs=row().id("tab-scroll").h_full().min_w(px(0.)).flex_1().overflow_x_scroll().track_scroll(&self.tabs);
        for (i,entry) in self.entries.iter().enumerate() {
            let selected=i==self.selected;
            let pdf=entry.path.extension().is_some_and(|s|s.eq_ignore_ascii_case("pdf"));
            let color=if entry.error.is_some(){pal.red}else if selected{pal.accent}else{pal.secondary};
            let tab=press(("tab",i),Action::Select(i),true,cx)
                .h_full().px(px(13.)).max_w(px(243.)).gap(px(8.)).border_r_1().border_b_2()
                .border_color(rgb(if selected{pal.accent}else{pal.backdrop})).bg(rgb(if selected{pal.surface}else{pal.pale}))
                .hover(move |d|d.bg(rgb(pal.surface)))
                .child(icon(if pdf {Icon::Doc}else{Icon::Bitmap},15.,color))
                .child(label(entry.name(),13.,color).min_w(px(0.)).truncate().when(selected,|l|l.font_weight(FontWeight::SEMIBOLD)))
                .when(entry.doc.is_some(),|t|t.child(icon(Icon::Check,14.,pal.green)))
                .when(entry.error.is_some(),|t|t.child(icon(Icon::Alert,14.,pal.red)))
                .when(entry.running,|t|t.child(icon(Icon::Spinner,14.,pal.accent)))
                .when(idle,|t|t.child(square(pal,"close",Action::Remove(i),Icon::Close,true,cx).size(px(20.))));
            tabs=tabs.child(tab);
        }
        row().id("files").h(px(TABS)).flex_none().bg(rgb(pal.pale)).border_b_1().border_color(rgb(pal.divider))
            .child(press("file-list",Action::Toggle(Menu::Files),true,cx).gap(px(7.)).px(px(15.)).h_full()
                .hover(move |d|d.bg(rgb(pal.selected))).child(icon(Icon::List,16.,pal.secondary))
                .child(label(self.entries.len().to_string(),13.,pal.secondary)).child(icon(Icon::Down,13.,pal.secondary)))
            .child(separator(pal)).child(tabs).child(separator(pal))
            .child(button(pal,Action::Toggle(Menu::Batch),Some(Icon::Stack),tr("일괄 작업", "Batch"),Style::Blue,idle,cx)
                .mx(px(10.)).h(px(30.)).bg(rgb(pal.pale)).child(icon(Icon::Down,13.,pal.accent)))
    }

    fn footer(&self)->Div {
        let pal=self.ui.theme.palette();
        row().h(px(FOOT)).flex_none().px(px(17.)).gap(px(9.)).border_t_1().border_color(rgb(pal.divider))
            .child(dot(if self.error {pal.red}else if self.busy.is_some(){pal.accent}else{pal.green}))
            .when_some(self.progress,|d,(i,n)|d.child(label(format!("{i} / {n}"),12.,pal.accent).flex_none()))
            .child(label(&self.message,12.,if self.error{pal.red}else{pal.secondary}).flex_1().min_w(px(0.)).truncate())
            .when_some(self.preview.as_ref(),|d,p|d.child(label(format!("{} × {} px",p.width,p.height),12.,pal.muted).flex_none()).child(separator(pal)))
            .child(icon(Icon::Shield,14.,pal.muted))
            .child(label(tr("로컬 처리", "On device"),12.,pal.muted).flex_none()).child(separator(pal))
            .child(label("PaddleOCR-VL 1.8  ·  PP-DocLayoutV4",12.,pal.muted).font_family("Segoe UI").flex_none())
    }
}

impl Render for Workspace {
    fn render(&mut self,window:&mut Window,cx:&mut Context<Self>)->impl IntoElement {
        let pal=self.ui.theme.palette();
        let size=window.viewport_size();
        let w=f32::from(size.width);
        let h=f32::from(size.height);
        let tabs=if self.entries.is_empty() {0.} else {TABS};
        let left=(w*SPLIT).round();
        let height=h-TOOLBAR-FOOT-tabs-HEAD;
        let original=self.preview_panel(left,height,cx);
        let results=self.results_panel(cx);
        col().id("workspace").relative().size_full().overflow_hidden().bg(rgb(pal.surface)).text_color(rgb(pal.ink))
            .font_family("Malgun Gothic").text_size(px(14.)).track_focus(&self.focus)
            .on_key_down(cx.listener(|this,event:&KeyDownEvent,window,cx|this.key(event,window,cx)))
            .on_drop(cx.listener(|this,paths:&ExternalPaths,_,cx|this.discover(paths.paths().to_vec(),cx)))
            .child(self.toolbar(cx))
            .when(!self.entries.is_empty(),|d|d.child(self.file_tabs(cx)))
            .child(div().flex().flex_1().min_h(px(0.)).overflow_hidden().child(original).child(results))
            .child(self.footer())
            .when_some(self.menu,|d,m|d.child(self.menu_view(m,w,h,tabs,cx)))
    }
}
