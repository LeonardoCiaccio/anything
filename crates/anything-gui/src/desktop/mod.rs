//! Life outside the window: the tray icon (on a Mac, the icon in the menu
//! bar), the global shortcut, handing over to an instance that is already
//! running, and starting at login.
//!
//! All of these end the same way: somebody asks for the window. [`Desktop`]
//! collects those requests ([`Command`]) from whatever thread they arrive on
//! and hands them to the window, or, while there is no window, to the main
//! thread that will create one.

pub mod autostart;
pub mod hotkey;
pub mod ipc;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(all(unix, not(target_os = "macos")))]
mod tray;
#[cfg(windows)]
mod win;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui;
use serde::{Deserialize, Serialize};

use hotkey::Hotkey;

/// Something asked of the program from outside its window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Show the window and give it the keyboard, optionally with a search.
    Show { query: Option<String> },
    /// Show the window, or hide it if it is the one being typed into.
    Toggle,
    /// Show the window with the settings open.
    Settings,
    /// Stop the program.
    Quit,
}

/// Preferences about running in the background.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Closing the window keeps the program running.
    pub keep_running: bool,
    /// The user has been asked what closing the window should do.
    pub asked_about_closing: bool,
    /// The global shortcut that shows the window; empty for none.
    pub hotkey: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            keep_running: true,
            asked_about_closing: false,
            hotkey: hotkey::DEFAULT.to_string(),
        }
    }
}

impl Prefs {
    fn load(file: &Path) -> Prefs {
        match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                log::warn!("ignoring {}: {e}", file.display());
                Prefs::default()
            }),
            Err(_) => Prefs::default(),
        }
    }

    fn save(&self, file: &Path) {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
            std::fs::write(file, text)
        };
        if let Err(e) = write() {
            log::warn!("cannot save {}: {e}", file.display());
        }
    }
}

/// How the global shortcut is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyState {
    /// None is wanted.
    Off,
    /// Pressing it shows the window.
    Active(Hotkey),
    /// Another program has it.
    Taken(Hotkey),
    /// The text in the preferences is not a shortcut.
    Invalid(String),
    /// This desktop does not let programs listen for keys (Wayland).
    Unavailable,
}

/// Proof that the user asked for the window, which some desktops want to
/// see before a window may take the keyboard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activation {
    /// X11: the time of the key press or click.
    pub x11_time: Option<u32>,
    /// Wayland: an XDG activation token.
    pub token: Option<String>,
}

struct Inner {
    program: Option<autostart::Program>,
    prefs_file: PathBuf,
    prefs: Mutex<Prefs>,
    queue: Mutex<VecDeque<Command>>,
    arrived: Condvar,
    /// The window's context, while there is a window.
    ctx: Mutex<Option<egui::Context>>,
    quitting: AtomicBool,
    hotkey: Mutex<HotkeyState>,
    tray: AtomicBool,
    activation: Mutex<Activation>,
    services: Mutex<Option<Services>>,
    /// What is left to do when the program ends (see [`Desktop::at_the_end`]).
    ending: Mutex<Option<Ending>>,
}

type Ending = Box<dyn FnOnce() + Send>;

/// The program's presence on the desktop. Cheap to clone.
#[derive(Clone)]
pub struct Desktop {
    inner: Arc<Inner>,
}

impl Desktop {
    /// `prefs_file` is where the background preferences are kept;
    /// `program_args` are the arguments with which this program finds its
    /// index again when the system starts it.
    pub fn new(prefs_file: PathBuf, program_args: Vec<String>) -> Desktop {
        let prefs = Prefs::load(&prefs_file);
        Desktop {
            inner: Arc::new(Inner {
                program: autostart::Program::current(program_args),
                prefs_file,
                prefs: Mutex::new(prefs),
                queue: Mutex::new(VecDeque::new()),
                arrived: Condvar::new(),
                ctx: Mutex::new(None),
                quitting: AtomicBool::new(false),
                hotkey: Mutex::new(HotkeyState::Off),
                tray: AtomicBool::new(false),
                activation: Mutex::new(Activation::default()),
                services: Mutex::new(None),
                ending: Mutex::new(None),
            }),
        }
    }

    /// This program as the system would start it, if that can be told.
    pub fn program(&self) -> Option<&autostart::Program> {
        self.inner.program.as_ref()
    }

    /// Put the icon in the tray and start listening for the shortcut.
    pub fn start(&self) {
        let services = Services::start(self);
        *self.inner.services.lock().unwrap() = Some(services);
        self.apply_hotkey();
    }

    /// Take the icon out of the tray again. Called when the program ends.
    pub fn stop(&self) {
        let services = self.inner.services.lock().unwrap().take();
        if let Some(services) = services {
            services.stop(self);
        }
    }

    /// What to do when the program ends, however it ends: on a Mac the
    /// system can end it without going back to `main` (when the user signs
    /// out, for one).
    pub fn at_the_end(&self, ending: impl FnOnce() + Send + 'static) {
        *self.inner.ending.lock().unwrap() = Some(Box::new(ending));
    }

    /// The program ends: do what was left for this moment, once.
    pub fn terminated(&self) {
        let ending = self.inner.ending.lock().unwrap().take();
        if let Some(ending) = ending {
            ending();
        }
    }

    /// Ask for something on behalf of the user.
    pub fn send(&self, command: Command) {
        log::debug!("desktop: {command:?}");
        if command == Command::Quit {
            self.inner.quitting.store(true, Ordering::Relaxed);
        }
        self.inner.queue.lock().unwrap().push_back(command);
        self.inner.arrived.notify_all();
        if let Some(ctx) = &*self.inner.ctx.lock().unwrap() {
            ctx.request_repaint();
        }
    }

    /// Have the window look again at what it shows, if there is a window.
    pub fn wake(&self) {
        if let Some(ctx) = &*self.inner.ctx.lock().unwrap() {
            ctx.request_repaint();
        }
    }

    /// Like [`Self::send`], with proof that the user asked.
    pub fn send_with(&self, command: Command, activation: Activation) {
        if activation != Activation::default() {
            *self.inner.activation.lock().unwrap() = activation;
        }
        self.send(command);
    }

    /// The next request, if there is one.
    pub fn next(&self) -> Option<Command> {
        self.inner.queue.lock().unwrap().pop_front()
    }

    /// Wait for the next request. For the time without a window.
    pub fn wait(&self) -> Command {
        let mut queue = self.inner.queue.lock().unwrap();
        loop {
            if let Some(command) = queue.pop_front() {
                return command;
            }
            queue = self.inner.arrived.wait(queue).unwrap();
        }
    }

    /// The proof that came with the latest request, to be used once.
    pub fn take_activation(&self) -> Activation {
        std::mem::take(&mut *self.inner.activation.lock().unwrap())
    }

    /// The Wayland token that came with the latest request, for a window
    /// that is about to be made. It stays available to [`Self::take_activation`].
    pub fn activation_token(&self) -> Option<String> {
        self.inner.activation.lock().unwrap().token.clone()
    }

    /// A window exists: requests wake it up.
    pub fn attach(&self, ctx: &egui::Context) {
        *self.inner.ctx.lock().unwrap() = Some(ctx.clone());
        // On a Mac a window is also what it takes to have menus, an icon
        // in the menu bar and a shortcut.
        #[cfg(target_os = "macos")]
        if self.inner.services.lock().unwrap().is_some() {
            mac::install(self);
        }
    }

    /// Tell which window is the program's, where that helps (macOS).
    #[cfg(target_os = "macos")]
    pub fn adopt_window(&self, window: &impl raw_window_handle::HasWindowHandle) {
        if let Ok(handle) = window.window_handle() {
            if let raw_window_handle::RawWindowHandle::AppKit(handle) = handle.as_raw() {
                // SAFETY: the handle of a window that exists holds its view.
                unsafe { mac::adopt_window(handle.ns_view.as_ptr()) };
            }
        }
    }

    /// Keep the program's window from being seen until it is asked for
    /// (macOS, where a program in the background still has its window).
    #[cfg(target_os = "macos")]
    pub fn conceal_window(&self) {
        mac::conceal_window();
    }

    /// The program's window is about to be shown: come to the front as a
    /// program, where windows do not do that by themselves (macOS).
    pub fn come_forward(&self) {
        #[cfg(target_os = "macos")]
        mac::come_forward();
    }

    /// The program's window has been taken off the screen: give the
    /// keyboard back to the program that had it before (macOS; elsewhere
    /// the window system does that).
    pub fn step_back(&self) {
        #[cfg(target_os = "macos")]
        mac::step_back();
    }

    /// The window is gone.
    pub fn detach(&self) {
        *self.inner.ctx.lock().unwrap() = None;
    }

    /// The program is to end (rather than wait in the background).
    pub fn quitting(&self) -> bool {
        self.inner.quitting.load(Ordering::Relaxed)
    }

    pub fn set_quitting(&self) {
        self.inner.quitting.store(true, Ordering::Relaxed);
    }

    pub fn prefs(&self) -> Prefs {
        self.inner.prefs.lock().unwrap().clone()
    }

    /// Change the preferences, remember them, and act on them.
    pub fn set_prefs(&self, prefs: Prefs) {
        let hotkey_changed = {
            let mut current = self.inner.prefs.lock().unwrap();
            if *current == prefs {
                return;
            }
            let changed = current.hotkey != prefs.hotkey;
            *current = prefs.clone();
            changed
        };
        prefs.save(&self.inner.prefs_file);
        if hotkey_changed {
            self.apply_hotkey();
        }
    }

    pub fn hotkey_state(&self) -> HotkeyState {
        self.inner.hotkey.lock().unwrap().clone()
    }

    fn set_hotkey_state(&self, state: HotkeyState) {
        log::info!("global shortcut: {state:?}");
        *self.inner.hotkey.lock().unwrap() = state;
        if let Some(ctx) = &*self.inner.ctx.lock().unwrap() {
            ctx.request_repaint();
        }
    }

    /// Is the icon in the tray?
    pub fn tray_visible(&self) -> bool {
        self.inner.tray.load(Ordering::Relaxed)
    }

    fn set_tray_visible(&self, visible: bool) {
        if self.inner.tray.swap(visible, Ordering::Relaxed) != visible {
            log::info!("tray icon: {}", if visible { "shown" } else { "not shown" });
        }
    }

    /// Register the shortcut from the preferences with the system.
    fn apply_hotkey(&self) {
        let text = self.prefs().hotkey;
        let wanted = if text.trim().is_empty() {
            None
        } else {
            match Hotkey::parse(&text) {
                Ok(hotkey) => Some(hotkey),
                Err(e) => {
                    self.set_hotkey_state(HotkeyState::Invalid(e));
                    None
                }
            }
        };
        if wanted.is_none() && !matches!(self.hotkey_state(), HotkeyState::Invalid(_)) {
            self.set_hotkey_state(HotkeyState::Off);
        }
        // The listener reports back whether it got the shortcut.
        let listening = match &*self.inner.services.lock().unwrap() {
            Some(services) => services.set_hotkey(self, wanted),
            None => return,
        };
        if !listening && wanted.is_some() {
            self.set_hotkey_state(HotkeyState::Unavailable);
        }
    }

    /// Bring a window of this program to the front by means the window
    /// toolkit does not have. `x11_window` is the window's X11 id, if it is
    /// an X11 window.
    pub fn raise(&self, x11_window: Option<u32>, activation: &Activation) {
        #[cfg(all(unix, not(target_os = "macos")))]
        if let (Some(window), Some(services)) = (x11_window, &*self.inner.services.lock().unwrap())
        {
            services.activate_x11(window, activation.x11_time);
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = (x11_window, activation);
        self.come_forward();
    }
}

/// The platform's tray icon and shortcut listener.
struct Services {
    #[cfg(windows)]
    win: Option<win::Shell>,
    #[cfg(all(unix, not(target_os = "macos")))]
    tray: Option<tray::Handle>,
    #[cfg(all(unix, not(target_os = "macos")))]
    x11: Option<x11::Keys>,
}

impl Services {
    #[cfg(windows)]
    fn start(desktop: &Desktop) -> Services {
        Services {
            win: win::Shell::start(desktop.clone()),
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn start(desktop: &Desktop) -> Services {
        // Under Wayland no program may listen for keys, and X11 key grabs
        // only see what is typed into X11 windows.
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("WAYLAND_SOCKET").is_some();
        let x11 = if wayland {
            None
        } else {
            x11::Keys::start(desktop.clone())
        };
        Services {
            tray: tray::start(desktop.clone()),
            x11,
        }
    }

    /// On a Mac everything waits for the window (see `mac::install`).
    #[cfg(target_os = "macos")]
    fn start(_desktop: &Desktop) -> Services {
        Services {}
    }

    /// Pass the wanted shortcut to the listener. `false` when nothing can
    /// listen for keys on this desktop.
    fn set_hotkey(&self, desktop: &Desktop, hotkey: Option<Hotkey>) -> bool {
        #[cfg(target_os = "macos")]
        return mac::set_hotkey(desktop, hotkey);
        #[cfg(windows)]
        if let Some(win) = &self.win {
            win.set_hotkey(hotkey);
            return true;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(x11) = &self.x11 {
            x11.set_hotkey(hotkey);
            return true;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (desktop, hotkey);
            false
        }
    }

    fn stop(self, desktop: &Desktop) {
        #[cfg(target_os = "macos")]
        mac::uninstall(desktop);
        #[cfg(not(target_os = "macos"))]
        let _ = desktop;
        #[cfg(windows)]
        if let Some(win) = self.win {
            win.stop();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(tray) = self.tray {
            tray::stop(tray);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn activate_x11(&self, window: u32, time: Option<u32>) {
        if let Some(x11) = &self.x11 {
            x11.activate(window, time);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_are_remembered() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("nested").join("background.json");
        let desktop = Desktop::new(file.clone(), Vec::new());
        assert_eq!(desktop.prefs(), Prefs::default());
        let changed = Prefs {
            keep_running: false,
            asked_about_closing: true,
            hotkey: "Ctrl+F9".into(),
        };
        desktop.set_prefs(changed.clone());
        assert_eq!(Desktop::new(file.clone(), Vec::new()).prefs(), changed);
        // Unknown or damaged files fall back to the defaults.
        std::fs::write(&file, "{ not json").unwrap();
        assert_eq!(
            Desktop::new(file.clone(), Vec::new()).prefs(),
            Prefs::default()
        );
        std::fs::write(&file, r#"{"hotkey":""}"#).unwrap();
        let prefs = Desktop::new(file, Vec::new()).prefs();
        assert_eq!(prefs.hotkey, "");
        assert!(prefs.keep_running);
    }

    #[test]
    fn requests_are_queued_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let desktop = Desktop::new(tmp.path().join("background.json"), Vec::new());
        assert_eq!(desktop.next(), None);
        desktop.send(Command::Toggle);
        desktop.send_with(
            Command::Show {
                query: Some("tax".into()),
            },
            Activation {
                x11_time: Some(7),
                token: None,
            },
        );
        assert!(!desktop.quitting());
        assert_eq!(desktop.wait(), Command::Toggle);
        assert_eq!(
            desktop.next(),
            Some(Command::Show {
                query: Some("tax".into())
            })
        );
        assert_eq!(desktop.take_activation().x11_time, Some(7));
        assert_eq!(desktop.take_activation(), Activation::default());

        // A request arriving while the main thread waits wakes it.
        let other = desktop.clone();
        let sender = std::thread::spawn(move || other.send(Command::Quit));
        assert_eq!(desktop.wait(), Command::Quit);
        sender.join().unwrap();
        assert!(desktop.quitting());
    }

    /// The tray icon and the shortcut listener come and go without fuss,
    /// whatever this machine's desktop offers them.
    #[test]
    fn services_start_and_stop() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("background.json");
        // A shortcut that nothing else is likely to hold.
        std::fs::write(&file, r#"{"hotkey":"Ctrl+Alt+Shift+F11"}"#).unwrap();
        let desktop = Desktop::new(file, Vec::new());
        assert_eq!(desktop.hotkey_state(), HotkeyState::Off);
        desktop.start();
        let started = std::time::Instant::now();
        while desktop.hotkey_state() == HotkeyState::Off
            && started.elapsed() < std::time::Duration::from_secs(10)
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Granted, held by someone else, or not on offer here; but decided.
        let state = desktop.hotkey_state();
        assert!(
            matches!(
                state,
                HotkeyState::Active(_) | HotkeyState::Taken(_) | HotkeyState::Unavailable
            ),
            "{state:?}"
        );
        // Giving the shortcut up is decided at once.
        let mut prefs = desktop.prefs();
        prefs.hotkey.clear();
        desktop.set_prefs(prefs);
        assert_eq!(desktop.hotkey_state(), HotkeyState::Off);
        desktop.stop();
        assert!(!desktop.tray_visible() || cfg!(not(windows)));
    }
}
