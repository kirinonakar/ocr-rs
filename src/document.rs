use serde::Serialize;
use std::path::PathBuf;

/// Pixel coordinates, clockwise from the reading direction's top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Quad(pub [[f32; 2]; 4]);

impl Quad {
    pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self([[x,y],[x+w,y],[x+w,y+h],[x,y+h]])
    }

    pub fn bounds(self) -> [f32;4] {
        let mut r=[f32::INFINITY,f32::INFINITY,f32::NEG_INFINITY,f32::NEG_INFINITY];
        for [x,y] in self.0 {
            r=[r[0].min(x),r[1].min(y),r[2].max(x),r[3].max(y)];
        }
        r
    }

    pub fn dimensions(self) -> (f32,f32) {
        let d=|i:usize,j:usize| (self.0[i][0]-self.0[j][0]).hypot(self.0[i][1]-self.0[j][1]);
        ((d(0,1)+d(2,3))*0.5,(d(0,3)+d(1,2))*0.5)
    }

    pub fn point(self,u:f32,v:f32)->[f32;2] {
        std::array::from_fn(|i| {
            (self.0[0][i]*(1.-u)+self.0[1][i]*u)*(1.-v)
                +(self.0[3][i]*(1.-u)+self.0[2][i]*u)*v
        })
    }

    pub fn map(self,inner:Quad)->Quad {
        Self(inner.0.map(|[u,v]|self.point(u,v)))
    }

    pub fn clamp(self,w:f32,h:f32)->Self {
        Self(self.0.map(|[x,y]|[x.clamp(0.,w),y.clamp(0.,h)]))
    }

    pub fn valid(self)->bool {
        let (w,h)=self.dimensions();
        w>=1. && h>=1. && w.is_finite() && h.is_finite()
    }
}

#[derive(Debug,Clone,Serialize)]
pub struct Line {
    pub text: String,
    pub quad: Quad,
    /// True for positions interpolated within an element, e.g. a table cell.
    pub estimated: bool,
}

#[derive(Debug,Clone,Serialize)]
pub struct Block {
    pub kind: String,
    pub quad: Quad,
    pub layout_score: Option<f32>,
    pub text: String,
    pub markdown: String,
    pub lines: Vec<Line>,
}

#[derive(Debug,Clone,Serialize)]
pub struct Page {
    pub number: usize,
    pub width: u32,
    pub height: u32,
    pub blocks: Vec<Block>,
    pub warnings: Vec<String>,
}

impl Page {
    pub fn markdown(&self) -> String {
        self.blocks.iter().map(|b|b.markdown.as_str()).collect::<Vec<_>>().join("\n\n")
    }

    pub fn text(&self) -> String {
        self.blocks.iter().map(|b|b.text.as_str()).collect::<Vec<_>>().join("\n\n")
    }
}

#[derive(Debug,Clone,Serialize)]
pub struct Document {
    pub source: PathBuf,
    pub source_sha256: String,
    pub total_pages: usize,
    pub dpi: u32,
    pub model: &'static str,
    pub backend: String,
    pub pages: Vec<Page>,
}

impl Document {
    pub fn markdown(&self) -> String {
        self.pages.iter().map(Page::markdown).collect::<Vec<_>>().join("\n\n---\n\n")
    }

    pub fn text(&self) -> String {
        self.pages.iter().map(Page::text).collect::<Vec<_>>().join("\n\n")
    }
}
