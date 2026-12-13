//! Self-contained HTML. No network requests, JavaScript or untrusted markup.
use crate::message;
use crate::locale::tr;
use crate::{Control,Document,Source};
use anyhow::{ensure,Result};
use base64::{engine::general_purpose::STANDARD,write::EncoderWriter};
use image::{ImageEncoder,codecs::png::{CompressionType,FilterType,PngEncoder}};
use std::io::Write;

fn escape(s:&str)->String {
    s.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&#39;")
}

pub(super) fn write(doc:&Document,source:&Source,out:&mut impl Write,control:&Control)->Result<()> {
    let title=escape(&doc.source.file_name().unwrap_or_default().to_string_lossy());
    write!(out,"<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title} · ocr-rs</title>")?;
    out.write_all(r#"<style>
*{box-sizing:border-box}body{margin:0;background:#edf1f7;color:#202d46;font:15px/1.55 'Segoe UI','Malgun Gothic',sans-serif}
nav{display:flex;gap:18px;align-items:center;flex-wrap:wrap;padding:13px 4vw;background:white;border-bottom:1px solid #dce3ed;position:sticky;top:0;z-index:1}
strong{color:#155ddc;font-size:18px}nav span{flex:1;min-width:15ch;overflow-wrap:anywhere}input{accent-color:#155ddc}label{cursor:pointer}
main{margin:auto;padding:1rem 3vw;max-width:1450px}section{margin:1rem auto 2rem}svg{display:block;width:100%;background:white;box-shadow:0 2px 10px #111b301a}
text{fill:transparent;white-space:pre;user-select:text;cursor:text}text::selection{background:#2779f762;fill:transparent}
polygon{stroke:transparent;stroke-width:1;fill:none;vector-effect:non-scaling-stroke;pointer-events:none}
body:has(#boxes:checked) polygon{stroke:#006affaa}body:has(#only:checked) image{visibility:hidden}
body:has(#only:checked) text,body:has(#only:checked) text::selection{fill:#111827}
summary{cursor:pointer;color:#305785;padding:10px 0}pre{font:inherit;white-space:pre-wrap;overflow-wrap:anywhere}
@media print{nav,details{display:none}main,section{margin:0;padding:0}section+section{break-before:page}svg{box-shadow:none;max-height:100vh}}
</style><body><nav><strong>ocr-rs</strong>"#.as_bytes())?;
    write!(out,r#"<span>{title}</span><label><input type="checkbox" id="boxes"> 위치 박스</label><label><input type="checkbox" id="only"> OCR만 보기</label></nav><main>"#)?;
    for page in &doc.pages {
        control.check()?;
        control.status(message!("HTML 저장 중 · {}쪽", "Saving HTML · Page {}",page.number));
        let rgb=source.render(page.number,doc.dpi)?;
        let (w,h)=rgb.dimensions();
        ensure!((w,h)==(page.width,page.height),tr("원본 페이지 크기가 변경되었습니다", "The page dimensions have changed"));
        write!(out,r#"<section><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" aria-label="{}쪽"><image width="{w}" height="{h}" href="data:image/png;base64,"#,page.number)?;
        let mut encoder=EncoderWriter::new(&mut *out,&STANDARD);
        PngEncoder::new_with_quality(&mut encoder,CompressionType::Fast,FilterType::Adaptive)
            .write_image(&rgb,w,h,image::ExtendedColorType::Rgb8)?;
        encoder.finish()?;
        drop(encoder);
        out.write_all(b"\"/>\n")?;
        for block in &page.blocks {
            write!(out,"<g data-kind=\"{}\">",escape(&block.kind))?;
            for line in &block.lines {
                let quad=line.quad;
                if !quad.valid() {continue;}
                out.write_all(b"<polygon points=\"")?;
                for [x,y] in quad.0 {write!(out,"{x:.2},{y:.2} ")?;}
                let (width,height)=quad.dimensions();
                let [x,y]=quad.point(0.,0.83);
                let [x1,y1]=quad.point(1.,0.83);
                let [top_x,top_y]=quad.point(0.5,0.);
                let [bottom_x,bottom_y]=quad.point(0.5,1.);
                writeln!(out,r#""/><text transform="matrix({:.6} {:.6} {:.6} {:.6} {x:.3} {y:.3})" font-size="{height:.2}" textLength="{width:.2}" lengthAdjust="spacingAndGlyphs">{}</text>"#,
                    (x1-x)/width,(y1-y)/width,(bottom_x-top_x)/height,(bottom_y-top_y)/height,escape(&line.text))?;
            }
            out.write_all(b"</g>\n")?;
        }
        writeln!(out,"</svg><details><summary>{}쪽 · Markdown</summary><pre>{}</pre></details></section>",page.number,escape(&page.markdown()))?;
    }
    out.write_all(b"</main></body></html>")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_untrusted_ocr() {
        assert_eq!(super::escape("<script>\"&'</script>"),"&lt;script&gt;&quot;&amp;&#39;&lt;/script&gt;");
    }
}
