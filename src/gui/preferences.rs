use anyhow::Result;
use gpui::{Window, WindowAppearance};
use ocr_rs::locale::Language;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
use windows_sys::Win32::{
    Foundation::HWND,
    Globalization::GetUserDefaultUILanguage,
    Graphics::Dwm::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preferences {
    pub language: Language,
    pub theme: Theme,
}

fn windows_language(id: u16) -> Language {
    // PRIMARYLANGID, not the regional number/date format.
    if id & 0x3ff == 0x12 {
        Language::Ko
    } else {
        Language::En
    }
}

impl Preferences {
    pub fn load(dir: &Path, appearance: WindowAppearance) -> Self {
        fs::read(dir.join("interface.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_else(|| Self {
                // SAFETY: the Win32 language query takes no pointers.
                language: windows_language(unsafe { GetUserDefaultUILanguage() }),
                theme: if matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ) {
                    Theme::Dark
                } else {
                    Theme::Light
                },
            })
    }

    pub fn save(self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut file, &self)?;
        file.persist(dir.join("interface.json"))?;
        Ok(())
    }

    pub fn apply(self, window: &Window) {
        self.language.activate();
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::Win32(w) = handle.as_raw() else {
            return;
        };
        let hwnd = w.hwnd.get() as HWND;
        // SAFETY: this is GPUI's own current window, on its UI thread.
        unsafe {
            frame_colors(hwnd, self.theme);
            let module = GetModuleHandleW(std::ptr::null());
            let dpi = GetDpiForWindow(hwnd);
            for (slot, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
                let side = GetSystemMetricsForDpi(metric, dpi);
                // RT_GROUP_ICON #1, built from app.png. LR_SHARED transfers
                // the icon lifetime to Windows for this process.
                let icon = LoadImageW(
                    module,
                    std::ptr::without_provenance(1),
                    IMAGE_ICON,
                    side,
                    side,
                    LR_SHARED,
                );
                if !icon.is_null() {
                    SendMessageW(hwnd, WM_SETICON, slot as usize, icon as isize);
                }
            }
        }
    }
}

fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff00) | ((rgb & 0xff) << 16) | (rgb >> 16)
}

unsafe fn frame_colors(hwnd: HWND, theme: Theme) -> [i32; 4] {
    let pal = theme.palette();
    let dark = u32::from(theme == Theme::Dark);
    // SAFETY: BOOL and COLORREF are both four bytes. The synchronous DWM
    // calls consume the local values before returning. Earlier Windows
    // builds support only immersive mode and ignore custom caption colors.
    let apply = |attribute: i32, value: u32| unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            (&value as *const u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    let mut mode = apply(DWMWA_USE_IMMERSIVE_DARK_MODE, dark);
    if mode < 0 {
        mode = apply(19, dark);
    }
    [
        mode,
        apply(DWMWA_CAPTION_COLOR, colorref(pal.surface)),
        apply(DWMWA_TEXT_COLOR, colorref(pal.ink)),
        apply(DWMWA_BORDER_COLOR, colorref(pal.divider)),
    ]
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub surface: u32,
    pub ink: u32,
    pub secondary: u32,
    pub muted: u32,
    pub divider: u32,
    pub backdrop: u32,
    pub pale: u32,
    pub accent: u32,
    pub selected: u32,
    pub hover: u32,
    pub green: u32,
    pub red: u32,
    pub danger_bg: u32,
    pub warning: u32,
    pub warning_bg: u32,
    pub formula: u32,
    pub formula_bg: u32,
    pub art: u32,
    pub art_stroke: u32,
    pub title: u32,
    pub table: u32,
    pub chart: u32,
}

impl Theme {
    pub fn palette(self) -> Palette {
        match self {
            Self::Light => Palette {
                surface: 0xffffff,
                ink: 0x162438,
                secondary: 0x45566d,
                muted: 0x65758b,
                divider: 0xdfe5ee,
                backdrop: 0xedf1f6,
                pale: 0xf5f8fc,
                accent: 0x1464dc,
                selected: 0xeaf2ff,
                hover: 0xf0f5fc,
                green: 0x138563,
                red: 0xc83e4d,
                danger_bg: 0xfff2f3,
                warning: 0x996411,
                warning_bg: 0xfff8e8,
                formula: 0x7542aa,
                formula_bg: 0xf6f3fc,
                art: 0xb5cff7,
                art_stroke: 0xc6dafa,
                title: 0x3655c2,
                table: 0x008679,
                chart: 0xb9570d,
            },
            Self::Dark => Palette {
                surface: 0x1c222e,
                ink: 0xe8eef8,
                secondary: 0xc3cfdf,
                muted: 0x9aaac1,
                divider: 0x364154,
                backdrop: 0x111722,
                pale: 0x242d3c,
                accent: 0x82b6ff,
                selected: 0x223f63,
                hover: 0x2b384d,
                green: 0x58d7ac,
                red: 0xff9199,
                danger_bg: 0x4b2632,
                warning: 0xffce74,
                warning_bg: 0x432f16,
                formula: 0xd5afff,
                formula_bg: 0x352a48,
                art: 0x547cb6,
                art_stroke: 0x385475,
                title: 0x9cb9ff,
                table: 0x67d6c8,
                chart: 0xffb270,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_ui_language_and_saves_both_choices() {
        assert_eq!(windows_language(0x0412), Language::Ko);
        for id in [0x0409, 0x0411, 0x0407] {
            assert_eq!(windows_language(id), Language::En);
        }
        let dir = tempfile::tempdir().unwrap();
        for theme in [Theme::Light, Theme::Dark] {
            for language in [Language::Ko, Language::En] {
                let expected = Preferences { theme, language };
                expected.save(dir.path()).unwrap();
                assert_eq!(
                    Preferences::load(dir.path(), WindowAppearance::Light),
                    expected
                );
            }
        }
        assert_eq!(colorref(0x123456), 0x563412);
    }

    #[test]
    #[ignore = "requires Windows 11 DWM"]
    fn dwm_accepts_light_and_dark_on_hidden_test_frame() {
        use std::ptr::null_mut;
        // SAFETY: test owns an unshown, top-level static window, created
        // and destroyed on this thread. DWM reads only our own frame.
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                std::ptr::null(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                200,
                140,
                null_mut(),
                null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            for theme in [Theme::Dark, Theme::Light] {
                // Caption attributes are set-only. Reading them back via
                // DwmGetWindowAttribute produces E_INVALIDARG on Windows 11.
                assert_eq!(frame_colors(hwnd, theme), [0; 4]);
            }
            DestroyWindow(hwnd);
        }
    }
}
