use crate::translate::Target;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputOptions {
    pub font: Option<String>,
    pub skip_pdf_text: bool,
    pub translate: Option<Target>,
    pub recent: Vec<PathBuf>,
}
impl OutputOptions {
    pub fn read(dir: &Path) -> Self {
        fs::read(dir.join("output.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut f, self)?;
        f.persist(dir.join("output.json"))?;
        Ok(())
    }
    pub fn remember(&mut self, paths: &[PathBuf]) {
        for path in paths.iter().take(12).rev() {
            self.recent.retain(|p| p != path);
            self.recent.insert(0, path.clone());
        }
        self.recent.truncate(12);
    }
    pub fn family(&self) -> &str {
        self.font.as_deref().unwrap_or("Noto Sans CJK JP")
    }
}
#[test]
fn history_is_bounded_deduplicated_and_saved_with_the_font() {
    let dir = tempfile::tempdir().unwrap();
    let mut prefs = OutputOptions::default();
    assert_eq!(prefs.family(), "Noto Sans CJK JP");
    prefs.font = Some("Example".into());
    for i in 0..15 {
        prefs.remember(&[PathBuf::from(i.to_string())]);
    }
    prefs.remember(&[PathBuf::from("9")]);
    prefs.save(dir.path()).unwrap();
    let loaded = OutputOptions::read(dir.path());
    assert_eq!(loaded.recent.len(), 12);
    assert_eq!(loaded.recent[0], PathBuf::from("9"));
    assert_eq!(loaded.family(), "Example");
}
