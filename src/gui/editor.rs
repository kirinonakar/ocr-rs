//! Multiline Win32 edit control provides native IME, selection and undo.
use anyhow::{Result, bail};
use ocr_rs::locale::tr;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*,
};
struct Editor {
    text: Vec<u16>,
    title: Vec<u16>,
    ok: Vec<u16>,
    cancel: Vec<u16>,
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    // SAFETY: DialogBoxParamW keeps the callback on the worker thread,
    // and the stack-owned editor lives until the modal loop exits.
    unsafe {
        match msg {
            WM_INITDIALOG => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, l);
                let e = &*(l as *const Editor);
                SetWindowTextW(hwnd, e.title.as_ptr());
                SetDlgItemTextW(hwnd, 1, e.ok.as_ptr());
                SetDlgItemTextW(hwnd, 2, e.cancel.as_ptr());
                SetDlgItemTextW(hwnd, 101, e.text.as_ptr());
                1
            }
            WM_COMMAND if matches!(w & 0xffff, 1 | 2) => {
                if w & 0xffff == 1 {
                    let e = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Editor);
                    let edit = GetDlgItem(hwnd, 101);
                    let mut buffer = vec![0; GetWindowTextLengthW(edit) as usize + 1];
                    let len = GetWindowTextW(edit, buffer.as_mut_ptr(), buffer.len() as i32);
                    buffer.truncate(len as usize);
                    e.text = buffer;
                }
                EndDialog(hwnd, (w & 0xffff) as isize);
                1
            }
            WM_CLOSE => {
                EndDialog(hwnd, 2);
                1
            }
            _ => 0,
        }
    }
}

pub fn open(
    window: &gpui::Window,
    text: &str,
) -> Result<tokio::sync::oneshot::Receiver<Result<Option<String>>>> {
    let RawWindowHandle::Win32(win) = HasWindowHandle::window_handle(window)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .as_raw()
    else {
        bail!("Expected a Windows window")
    };
    let owner = win.hwnd.get();
    let mut state = Editor {
        text: wide(&text.replace('\n', "\r\n")),
        title: wide(tr("영역 편집 · ocr-rs", "Edit block · ocr-rs")),
        ok: wide(tr("적용", "Apply")),
        cancel: wide(tr("취소", "Cancel")),
    };
    let (send, recv) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("block-editor".into())
        .spawn(move || {
            // Resource 103 is compiled into the GUI by build.rs.
            let status = unsafe {
                DialogBoxParamW(
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::without_provenance(103),
                    owner as HWND,
                    Some(dialog),
                    (&mut state as *mut Editor) as isize,
                )
            };
            let _ = send.send(match status {
                -1 => Err(std::io::Error::last_os_error().into()),
                1 => Ok(Some(
                    String::from_utf16_lossy(&state.text).replace("\r\n", "\n"),
                )),
                _ => Ok(None),
            });
        })?;
    Ok(recv)
}
