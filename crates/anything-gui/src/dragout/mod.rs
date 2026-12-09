//! Dragging results out of the window, into a folder, a letter, a chat:
//! wherever the files themselves can be dropped.
//!
//! The window toolkit knows drops, not drags, so each system is spoken to
//! directly, and each has its own way:
//!
//! * **Windows.** The shell makes the object that stands for the files (the
//!   one a file manager drags), and runs the drag until the button is let
//!   go. That call returns when it is over.
//! * **macOS.** The view of the window begins a dragging session; the
//!   system tells a delegate how it ended.
//! * **X11.** There is no system to ask: the program that drags tells each
//!   window the pointer comes over, by messages (the XDND protocol), and
//!   hands the files out when one takes them. A thread does that on a
//!   connection of its own.
//! * **Wayland.** The compositor runs the drag, if asked with the number of
//!   the button press that began it. The toolkit keeps that number to
//!   itself, so a second pointer of our own on its connection listens for
//!   it from the start.
//!
//! Files are offered for copying (and linking, where a system has that):
//! nothing leaves its folder by a slip of the hand in a search program.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(unix, not(target_os = "macos")))]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

/// How a drag ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Something took the files.
    Dropped,
    /// Nothing did: let go over nothing that wanted them, or Escape.
    Cancelled,
}

/// What the drag and the window tell each other while it runs.
pub(crate) struct Progress {
    ended: Mutex<Option<Ended>>,
    /// What the pointer is over would take the files. (Only where the
    /// program has to show that itself.)
    accepted: AtomicBool,
    /// The window wants the drag to end (Escape).
    cancel: AtomicBool,
    ctx: egui::Context,
}

impl Progress {
    fn new(ctx: egui::Context) -> Progress {
        Progress {
            ended: Mutex::new(None),
            accepted: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            ctx,
        }
    }

    /// The drag is over. Said once: what is said after that changes
    /// nothing (some compositors call a drag off after it was dropped and
    /// taken). Whether this was the first time.
    pub(crate) fn end(&self, ended: Ended) -> bool {
        let mut how = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        if how.is_some() {
            return false;
        }
        *how = Some(ended);
        drop(how);
        self.ctx.request_repaint();
        true
    }

    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    pub(crate) fn accept(&self, accepted: bool) {
        if self.accepted.swap(accepted, Ordering::Relaxed) != accepted {
            self.ctx.request_repaint();
        }
    }

    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// How the pointer is to look while files are dragged, where the program
/// sees to that itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    /// The system shows it.
    Systems,
    /// Over something that takes the files, or not.
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
    Ours { accepted: bool },
}

/// To be called when the program ends, after its last window has gone and
/// before the window toolkit lets go of its connection: what listens for
/// drags beyond the life of a window (under Wayland) stops.
pub fn shutdown() {
    #[cfg(all(unix, not(target_os = "macos")))]
    wayland::shutdown();
}

/// The drags of this window: one at a time.
#[derive(Default)]
pub struct DragOut {
    current: Option<(Arc<Progress>, Feedback)>,
    /// The system has taken the pointer away with the button still down,
    /// and will not tell the window of its release.
    release: bool,
    #[cfg(all(unix, not(target_os = "macos")))]
    wayland: wayland::Listener,
    /// The window's thread has been made ready for dragging.
    #[cfg(windows)]
    prepared: bool,
}

impl DragOut {
    /// To be called once the window is there, and may be called every
    /// frame: where a drag needs something from before it began, this is
    /// when that is set up.
    pub fn attach(&mut self, frame: &eframe::Frame) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.wayland.attach(frame);
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = frame;
        #[cfg(windows)]
        if !std::mem::replace(&mut self.prepared, true) {
            windows::prepare();
        }
    }

    /// To be called before the window goes.
    pub fn detach(&mut self) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.wayland.detach();
    }

    /// Begin to drag these files (absolute paths) out of the window. The
    /// primary button is down and the pointer has moved: the caller saw to
    /// that.
    pub fn start(
        &mut self,
        frame: &eframe::Frame,
        ctx: &egui::Context,
        paths: &[String],
    ) -> Result<(), String> {
        if self.current.is_some() || paths.is_empty() {
            return Ok(());
        }
        let progress = Arc::new(Progress::new(ctx.clone()));
        let feedback;
        #[cfg(windows)]
        {
            windows::drag(paths, progress.clone())?;
            feedback = Feedback::Systems;
            let _ = frame;
        }
        #[cfg(target_os = "macos")]
        {
            macos::drag(frame, paths, progress.clone())?;
            feedback = Feedback::Systems;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            feedback = match x11::window_of(frame) {
                Some(window) => {
                    x11::drag(window, &paths, progress.clone())?;
                    Feedback::Ours { accepted: false }
                }
                None => {
                    self.wayland.drag(frame, &paths, progress.clone())?;
                    Feedback::Systems
                }
            };
        }
        // Everywhere but on X11 the system holds the pointer from here on.
        self.release = feedback == Feedback::Systems;
        self.current = Some((progress, feedback));
        Ok(())
    }

    pub fn is_dragging(&self) -> bool {
        self.current.is_some()
    }

    /// How the pointer is to look right now; `None` when nothing is
    /// dragged.
    pub fn feedback(&self) -> Option<Feedback> {
        let (progress, feedback) = self.current.as_ref()?;
        Some(match feedback {
            Feedback::Systems => Feedback::Systems,
            Feedback::Ours { .. } => Feedback::Ours {
                accepted: progress.accepted.load(Ordering::Relaxed),
            },
        })
    }

    /// End the drag without a drop, where that is the program's to do.
    pub fn cancel(&mut self) {
        if let Some((progress, _)) = &self.current {
            progress.cancel.store(true, Ordering::Relaxed);
            #[cfg(all(unix, not(target_os = "macos")))]
            self.wayland.cancel();
        }
    }

    /// Whether the window is to be told, once, that the button was let go:
    /// the system took the pointer away and will not say so itself.
    pub fn take_release(&mut self) -> bool {
        std::mem::take(&mut self.release)
    }

    /// How the drag ended, once, when it has.
    pub fn poll(&mut self) -> Option<Ended> {
        let (progress, _) = self.current.as_ref()?;
        // Read, not taken: whoever runs the drag may still hold on to it,
        // and must go on seeing that it is over.
        let ended = (*progress.ended.lock().unwrap_or_else(|e| e.into_inner()))?;
        self.current = None;
        Some(ended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_ends_once() {
        let progress = Progress::new(egui::Context::default());
        let ended = || *progress.ended.lock().unwrap();
        assert_eq!(ended(), None);
        assert!(progress.end(Ended::Dropped));
        // As sway does it: dropped and taken, and then called off.
        assert!(!progress.end(Ended::Cancelled));
        assert_eq!(ended(), Some(Ended::Dropped));
    }
}
