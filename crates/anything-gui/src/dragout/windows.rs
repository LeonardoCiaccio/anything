//! Dragging on Windows.
//!
//! The shell makes the object that stands for the files: the very one a
//! folder window drags, with every form in it that anything on Windows
//! takes files in. The shell also runs the drag, and draws what goes along
//! under the pointer. The call returns when the button is let go or Escape
//! is pressed; until then the system hands out the window's messages
//! itself, as it does while a window is being moved.

use std::os::windows::ffi::OsStrExt as _;

use windows::core::PCWSTR;
use windows::Win32::System::Com::{IBindCtx, IDataObject};
use windows::Win32::System::Ole::{
    IDropSource, OleInitialize, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
};

use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

use super::{Ended, Progress};

/// Make this thread, the window's, ready for dragging. Early, as the
/// window toolkit would do it for a window that takes drops: before
/// anything else decides how this thread talks to the system's objects.
pub fn prepare() {
    // SAFETY: a plain call. It is never undone: the thread lives as long
    // as the program.
    if let Err(e) = unsafe { OleInitialize(None) } {
        log::warn!("files cannot be dragged out of the window: {e}");
    }
}

/// Whether the button that drags is down, as the system knows it now.
fn held() -> bool {
    // SAFETY: plain calls.
    unsafe {
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(i32::from(button.0)) < 0
    }
}

/// Drag these files until they are dropped or the drag is called off; then
/// `progress` knows which.
pub fn drag(paths: &[String], progress: &Progress) -> Result<(), String> {
    let failed = |e: windows::core::Error| {
        log::warn!("cannot drag: {e}");
        "Cannot drag the files".to_string()
    };
    if !held() {
        // Let go of already. The system would take that for the end of
        // the drag, and drop the files on whatever the pointer is over.
        progress.end(Ended::Cancelled);
        return Ok(());
    }
    // SAFETY: plain calls into the system, with what they ask for; the
    // thread was made ready in `prepare`.
    let effect = unsafe {
        let files = data_object(paths).map_err(failed)?;
        // No source of our own: the shell's ends the drag when the button
        // is let go, and calls it off on Escape.
        SHDoDragDrop(
            None,
            &files,
            None::<&IDropSource>,
            DROPEFFECT_COPY | DROPEFFECT_LINK,
        )
    };
    progress.end(match effect {
        Ok(effect) if effect != DROPEFFECT_NONE => Ended::Dropped,
        _ => Ended::Cancelled,
    });
    Ok(())
}

/// The names the shell knows files by, let go of when this is.
struct Names(Vec<*const ITEMIDLIST>);

impl Drop for Names {
    fn drop(&mut self) {
        for name in &self.0 {
            // SAFETY: each was made by `ILCreateFromPathW` and is let go
            // of once.
            unsafe { ILFree(Some(*name)) };
        }
    }
}

/// The object that stands for these files (absolute paths), as the shell
/// makes it. Files that are gone are left out.
///
/// # Safety
/// COM is set up on this thread.
unsafe fn data_object(paths: &[String]) -> windows::core::Result<IDataObject> {
    let mut names = Names(Vec::with_capacity(paths.len()));
    for path in paths {
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let name = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        if !name.is_null() {
            names.0.push(name);
        }
    }
    if names.0.is_empty() {
        return Err(windows::core::Error::from_hresult(
            windows::Win32::Foundation::E_INVALIDARG,
        ));
    }
    let files = unsafe { SHCreateShellItemArrayFromIDLists(&names.0) }?;
    unsafe { files.BindToHandler(None::<&IBindCtx>, &BHID_DataObject) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::{ReleaseStgMedium, CF_HDROP};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    /// What a program reads that files are dropped on: the list of them,
    /// in the form every such program on Windows understands.
    fn dropped(files: &IDataObject) -> Vec<String> {
        let wanted = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        unsafe {
            let mut medium = files.GetData(&wanted).expect("no list of files");
            let list = HDROP(medium.u.hGlobal.0);
            let count = DragQueryFileW(list, u32::MAX, None);
            let names = (0..count)
                .map(|index| {
                    let length = DragQueryFileW(list, index, None) as usize;
                    let mut name = vec![0u16; length + 1];
                    DragQueryFileW(list, index, Some(&mut name));
                    String::from_utf16_lossy(&name[..length])
                })
                .collect();
            ReleaseStgMedium(&mut medium);
            names
        }
    }

    #[test]
    fn what_is_dragged_is_the_files() {
        let folder = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for name in ["a b.txt", "Zürich.jpg", "sub"] {
            let path = folder.path().join(name);
            if name == "sub" {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::write(&path, name).unwrap();
            }
            paths.push(path.to_str().unwrap().to_string());
        }
        // One that is not there is not dragged, and not in the way.
        let gone = folder.path().join("gone.txt");
        let mut asked = paths.clone();
        asked.insert(1, gone.to_str().unwrap().to_string());

        let got = unsafe {
            let _ = OleInitialize(None);
            dropped(&data_object(&asked).unwrap())
        };
        // The shell writes a path in its own way (the long names of
        // folders, for one); the files are the same.
        let same = |path: &String| std::fs::canonicalize(path).unwrap();
        assert_eq!(
            got.iter().map(same).collect::<Vec<_>>(),
            paths.iter().map(same).collect::<Vec<_>>()
        );

        // Nothing that is there: nothing to drag.
        let nothing = [gone.to_str().unwrap().to_string()];
        assert!(unsafe { data_object(&nothing) }.is_err());
    }
}
