//! The global shortcut under X11, and asking the window manager to bring
//! our window to the front.
//!
//! A passive grab on the root window delivers the key wherever the keyboard
//! focus is. The listener has its own connection to the X server; a second
//! connection is used to wake it and to talk to the window manager.

use std::sync::{Arc, Mutex};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    self, ClientMessageEvent, ConnectionExt as _, EventMask, GrabMode, ModMask, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use super::hotkey::Hotkey;
use super::{Activation, Command, Desktop, HotkeyState};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        ANYTHING_WAKE,
    }
}

const XK_NUM_LOCK: u32 = 0xff7f;

/// The shortcut listener's handle.
pub struct Keys {
    wanted: Arc<Mutex<Option<Hotkey>>>,
    /// For waking the listener and for messages to the window manager.
    control: RustConnection,
    root: Window,
    wake_window: Window,
    atoms: Atoms,
}

/// A shortcut as the X server sees it.
struct Grab {
    keycodes: Vec<u8>,
    modifiers: ModMask,
}

struct Listener {
    conn: RustConnection,
    root: Window,
    wake_window: Window,
    wanted: Arc<Mutex<Option<Hotkey>>>,
    desktop: Desktop,
    /// What is grabbed at the moment.
    grab: Option<Grab>,
    /// Modifier bits of the lock keys, which must not matter.
    locks: Vec<ModMask>,
}

impl Keys {
    /// Start listening. `None` when there is no X server to talk to.
    pub fn start(desktop: Desktop) -> Option<Keys> {
        let connect = || -> Result<_, Box<dyn std::error::Error>> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots[screen].root;
            let atoms = Atoms::new(&conn)?.reply()?;
            // A window of our own, never shown, to be woken through.
            let wake_window = conn.generate_id()?;
            conn.create_window(
                0,
                wake_window,
                root,
                -1,
                -1,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                x11rb::COPY_FROM_PARENT,
                &xproto::CreateWindowAux::new(),
            )?
            .check()?;
            let (control, _) = x11rb::connect(None)?;
            Ok((conn, control, root, atoms, wake_window))
        };
        let (conn, control, root, atoms, wake_window) = match connect() {
            Ok(connected) => connected,
            Err(e) => {
                log::info!("no global shortcut: cannot talk to the X server ({e})");
                return None;
            }
        };
        let wanted = Arc::new(Mutex::new(None));
        let mut listener = Listener {
            conn,
            root,
            wake_window,
            wanted: wanted.clone(),
            desktop,
            grab: None,
            locks: Vec::new(),
        };
        std::thread::Builder::new()
            .name("shortcut".into())
            .spawn(move || {
                if let Err(e) = listener.run() {
                    log::warn!("the global shortcut stopped working: {e}");
                }
            })
            .ok()?;
        Some(Keys {
            wanted,
            control,
            root,
            wake_window,
            atoms,
        })
    }

    /// Change the shortcut; the listener reports how it went.
    pub fn set_hotkey(&self, hotkey: Option<Hotkey>) {
        *self.wanted.lock().unwrap() = hotkey;
        let event = ClientMessageEvent::new(
            32,
            self.wake_window,
            self.atoms.ANYTHING_WAKE,
            [0u32, 0, 0, 0, 0],
        );
        // With an empty event mask the event goes to the window's creator.
        let sent = self
            .control
            .send_event(false, self.wake_window, EventMask::NO_EVENT, event)
            .map(|_| ())
            .map_err(|e| e.to_string())
            .and_then(|()| self.control.flush().map_err(|e| e.to_string()));
        if let Err(e) = sent {
            log::warn!("cannot reach the shortcut listener: {e}");
        }
    }

    /// Ask the window manager to bring `window` to the front. `time` is
    /// the time of the key press or click that asked for it.
    pub fn activate(&self, window: u32, time: Option<u32>) {
        // Source 2 ("pager"): a direct request of the user, which window
        // managers honour where they would refuse an application's.
        let event = ClientMessageEvent::new(
            32,
            window,
            self.atoms._NET_ACTIVE_WINDOW,
            [2u32, time.unwrap_or(x11rb::CURRENT_TIME), 0, 0, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let sent = self
            .control
            .send_event(false, self.root, mask, event)
            .map(|_| ())
            .map_err(|e| e.to_string())
            .and_then(|()| self.control.flush().map_err(|e| e.to_string()));
        if let Err(e) = sent {
            log::debug!("cannot ask the window manager for the focus: {e}");
        }
    }
}

impl Listener {
    fn run(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.find_locks()?;
        self.apply()?;
        loop {
            match self.conn.wait_for_event()? {
                Event::KeyPress(press) => {
                    let Some(grab) = &self.grab else { continue };
                    // Caps Lock and Num Lock do not make it another shortcut.
                    let ignored = self
                        .locks
                        .iter()
                        .fold(0u16, |all, lock| all | u16::from(*lock));
                    let held = u16::from(press.state) & 0xff & !ignored;
                    if grab.keycodes.contains(&press.detail) && held == u16::from(grab.modifiers) {
                        self.desktop.send_with(
                            Command::Toggle,
                            Activation {
                                x11_time: Some(press.time),
                                token: None,
                            },
                        );
                    }
                }
                Event::ClientMessage(message) if message.window == self.wake_window => {
                    self.apply()?;
                }
                Event::MappingNotify(_) => {
                    // The keyboard layout changed: key codes may have moved.
                    self.find_locks()?;
                    self.apply()?;
                }
                _ => {}
            }
        }
    }

    /// Which modifier bits Caps Lock and Num Lock set.
    fn find_locks(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let mut locks = vec![ModMask::LOCK];
        let num_lock = self.keycodes(XK_NUM_LOCK)?;
        let mapping = self.conn.get_modifier_mapping()?.reply()?;
        let per_modifier = mapping.keycodes_per_modifier() as usize;
        if per_modifier > 0 {
            for (index, codes) in mapping.keycodes.chunks(per_modifier).enumerate() {
                if codes
                    .iter()
                    .any(|code| *code != 0 && num_lock.contains(code))
                {
                    locks.push(ModMask::from(1u16 << index));
                }
            }
        }
        if locks.len() == 1 {
            locks.push(ModMask::M2);
        }
        self.locks = locks;
        Ok(())
    }

    /// The key codes that produce `keysym` without modifiers.
    fn keycodes(&self, keysym: u32) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let mapping = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)?
            .reply()?;
        let per_code = mapping.keysyms_per_keycode as usize;
        let mut codes = Vec::new();
        if per_code == 0 {
            return Ok(codes);
        }
        for (index, syms) in mapping.keysyms.chunks(per_code).enumerate() {
            if syms.first() == Some(&keysym) {
                codes.push(min + index as u8);
            }
        }
        Ok(codes)
    }

    /// Every combination of the lock modifiers.
    fn lock_combinations(&self) -> Vec<ModMask> {
        let mut combinations = vec![ModMask::default()];
        for lock in &self.locks {
            let with: Vec<ModMask> = combinations.iter().map(|c| *c | *lock).collect();
            combinations.extend(with);
        }
        combinations
    }

    fn release(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(grab) = self.grab.take() {
            for keycode in &grab.keycodes {
                for locks in self.lock_combinations() {
                    self.conn
                        .ungrab_key(*keycode, self.root, grab.modifiers | locks)?;
                }
            }
            self.conn.flush()?;
        }
        Ok(())
    }

    /// Grab the wanted shortcut and say how it went.
    fn apply(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.release()?;
        let Some(hotkey) = *self.wanted.lock().unwrap() else {
            return Ok(());
        };
        let mut modifiers = ModMask::default();
        for (held, mask) in [
            (hotkey.ctrl, ModMask::CONTROL),
            (hotkey.alt, ModMask::M1),
            (hotkey.shift, ModMask::SHIFT),
            (hotkey.logo, ModMask::M4),
        ] {
            if held {
                modifiers |= mask;
            }
        }
        let keycodes = self.keycodes(hotkey.keysym())?;
        let mut cookies = Vec::new();
        for keycode in &keycodes {
            for locks in self.lock_combinations() {
                cookies.push(self.conn.grab_key(
                    false,
                    self.root,
                    modifiers | locks,
                    *keycode,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?);
            }
        }
        // A grab fails when another program has the same combination.
        let mut granted = !cookies.is_empty();
        for cookie in cookies {
            if cookie.check().is_err() {
                granted = false;
            }
        }
        self.grab = Some(Grab {
            keycodes,
            modifiers,
        });
        if granted {
            self.desktop.set_hotkey_state(HotkeyState::Active(hotkey));
        } else {
            self.release()?;
            self.desktop.set_hotkey_state(HotkeyState::Taken(hotkey));
        }
        Ok(())
    }
}
