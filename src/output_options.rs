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
    pub use_layout_deform: bool,
    pub skip_pdf_text: bool,
    pub exclude_ruby: bool,
    pub auto_background: bool,
    pub translation_language: Target,
    pub translation_enabled: bool,
    #[serde(rename = "translate", skip_serializing)]
    legacy_translate: Option<Target>,
    pub recent: Vec<PathBuf>,
}
impl OutputOptions {
    pub fn read(dir: &Path) -> Self {
        let mut options: Self = fs::read(dir.join("output.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(language) = options.legacy_translate.take() {
            options.translation_language = language;
            options.translation_enabled = true;
        }
        options
    }
    pub fn translation_target(&self) -> Option<Target> {
        self.translation_enabled
            .then(|| self.translation_language.clone())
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
    assert!(!prefs.use_layout_deform);
    prefs.use_layout_deform = true;
    prefs.font = Some("Example".into());
    for i in 0..15 {
        prefs.remember(&[PathBuf::from(i.to_string())]);
    }
    prefs.remember(&[PathBuf::from("9")]);
    prefs.save(dir.path()).unwrap();
    let loaded = OutputOptions::read(dir.path());
    assert!(loaded.use_layout_deform);
    assert_eq!(loaded.recent.len(), 12);
    assert_eq!(loaded.recent[0], PathBuf::from("9"));
    assert_eq!(loaded.family(), "Example");
}

#[test]
fn legacy_translation_selection_survives_disabling_and_reloading() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("output.json");
    fs::write(&file, r#"{"translate":null}"#).unwrap();
    let off = OutputOptions::read(dir.path());
    assert!(off.translation_target().is_none());
    assert_eq!(off.translation_language, Target::default());
    fs::write(&file, r#"{"translate":"French"}"#).unwrap();
    let mut options = OutputOptions::read(dir.path());
    assert_eq!(options.translation_target(), Some(Target::new("French")));
    options.translation_enabled = false;
    options.save(dir.path()).unwrap();
    let saved = OutputOptions::read(dir.path());
    assert!(saved.translation_target().is_none());
    assert_eq!(saved.translation_language, Target::new("French"));
}
