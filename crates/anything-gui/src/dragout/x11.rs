//! The dragging side of XDND, the protocol by which X11 programs drag
//! things into each other's windows.
//!
//! Nobody runs a drag there but the program that started it. It owns a
//! selection (`XdndSelection`: what is dragged), watches the pointer, and
//! tells the window under it by messages: entered, now here, left, dropped.
//! That window answers whether it would take the drop, and after one asks
//! for the selection in the form it likes, as for a paste.
//!
//! The window toolkit holds the pointer for as long as the button is down
//! (as every X11 program does that was clicked on), so this thread does not
//! get to hear of it moving. It asks, many times a second, on a connection
//! of its own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, KeyButMask, PropMode, Window,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{Ended, Progress};
use crate::fileclip::{self, Form, Offer, X11Result};

/// The version of the protocol spoken here, and the oldest that is spoken
/// to.
const VERSION: u32 = 5;
const OLDEST: u32 = 3;
/// How often the pointer is looked at.
const TICK: Duration = Duration::from_millis(8);
/// How long a window has to say whether it takes the drop, once the button
/// is let go over it.
const ANSWER: Duration = Duration::from_millis(500);
/// How long it has to fetch the files after that.
const FETCH: Duration = Duration::from_secs(30);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        XdndAware,
        XdndProxy,
        XdndSelection,
        XdndTypeList,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndActionCopy,
    }
}

/// The window's X11 id, if it is an X11 window.
pub fn window_of(frame: &eframe::Frame) -> Option<Window> {
    use raw_window_handle::{HasWindowHandle as _, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

/// Drag these files out of the window `own`, whose button is down. Returns
/// at once; `progress` hears how it ends.
pub fn drag(own: Window, paths: &[&str], progress: Arc<Progress>) -> Result<(), String> {
    let failed = |e: Box<dyn std::error::Error + Send + Sync>| {
        log::warn!("cannot drag: {e}");
        "Cannot drag the files".to_string()
    };
    let drag = Drag::begin(own, fileclip::drag_forms(paths)).map_err(failed)?;
    std::thread::Builder::new()
        .name("drag".into())
        .spawn(move || {
            let ended = drag.run(&progress).unwrap_or_else(|e| {
                log::warn!("the drag broke off: {e}");
                Ended::Cancelled
            });
            progress.end(ended);
        })
        .map(drop)
        .map_err(|e| failed(e.into()))
}

/// A window that takes drops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target {
    window: Window,
    /// Where its messages go: itself, or a window that stands in for it
    /// (as the file manager's does for the desktop).
    to: Window,
    version: u32,
}

struct Drag {
    connection: RustConnection,
    root: Window,
    /// The window that drags, as far as others can tell: never shown.
    window: Window,
    /// The window of the program, which takes no drops from itself.
    own: Window,
    atoms: Atoms,
    offer: Offer,
    began: Instant,
    target: Option<Target>,
    /// The target would take the drop where it was last told of.
    accepted: bool,
    /// The target was told a place and has not answered yet.
    awaiting: bool,
    /// The place the target was last told.
    told: Option<(i16, i16)>,
    /// Where the target was last looked for, and when.
    looked: Option<((i16, i16), Instant)>,
}

impl Drag {
    fn begin(own: Window, forms: Vec<Form>) -> X11Result<Drag> {
        let (connection, screen) = RustConnection::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let window = fileclip::hidden_window(&connection, screen)?;
        let atoms = Atoms::new(&connection)?.reply()?;
        let offer = Offer::take(&connection, window, atoms.XdndSelection, forms)?;
        // The forms, for those that want to see all of them (the message
        // on entering has room for three).
        let forms: Vec<Atom> = offer.forms.iter().map(|(atom, _)| *atom).collect();
        connection.change_property32(
            PropMode::REPLACE,
            window,
            atoms.XdndTypeList,
            AtomEnum::ATOM,
            &forms,
        )?;
        connection.flush()?;
        Ok(Drag {
            connection,
            root,
            window,
            own,
            atoms,
            offer,
            began: Instant::now(),
            target: None,
            accepted: false,
            awaiting: false,
            told: None,
            looked: None,
        })
    }

    fn run(mut self, progress: &Progress) -> X11Result<Ended> {
        // Where and when the button was let go.
        let mut released: Option<((i16, i16), Instant)> = None;
        let mut dropped: Option<Instant> = None;
        // The button was seen to be down.
        let mut held = false;
        loop {
            while let Some(event) = self.connection.poll_for_event()? {
                match event {
                    Event::ClientMessage(message) if message.type_ == self.atoms.XdndStatus => {
                        let data = message.data.as_data32();
                        if self.target.is_some_and(|target| target.window == data[0]) {
                            self.awaiting = false;
                            self.accepted = data[1] & 1 != 0;
                            progress.accept(self.accepted);
                        }
                    }
                    Event::ClientMessage(message)
                        if message.type_ == self.atoms.XdndFinished && dropped.is_some() =>
                    {
                        let data = message.data.as_data32();
                        // Older targets do not say whether they took it.
                        let version = self.target.map_or(VERSION, |target| target.version);
                        let taken = version < 5 || data[1] & 1 != 0;
                        return Ok(if taken {
                            Ended::Dropped
                        } else {
                            Ended::Cancelled
                        });
                    }
                    Event::SelectionRequest(request) => {
                        self.offer.answer(&self.connection, request)?;
                        self.connection.flush()?;
                    }
                    Event::SelectionClear(event) if event.selection == self.offer.selection => {
                        // Somebody else began to drag: ours is over, and
                        // nobody can ask for these files any more.
                        if dropped.is_some() {
                            return Ok(Ended::Dropped);
                        }
                        self.leave()?;
                        return Ok(Ended::Cancelled);
                    }
                    _ => {}
                }
            }
            if let Some(since) = dropped {
                // The files are being fetched. A target that never says it
                // is done has had them all the same, or will not get them.
                if since.elapsed() > FETCH {
                    return Ok(Ended::Dropped);
                }
                std::thread::sleep(TICK);
                continue;
            }
            if progress.cancelled() {
                self.leave()?;
                return Ok(Ended::Cancelled);
            }
            let pointer = self.connection.query_pointer(self.root)?.reply()?;
            let down = pointer.mask.contains(KeyButMask::BUTTON1);
            if !down && !held {
                // Let go of before the drag was under way: where the
                // pointer is by now is not where anything was dropped.
                return Ok(Ended::Cancelled);
            }
            held = true;
            if released.is_none() && !down {
                released = Some(((pointer.root_x, pointer.root_y), Instant::now()));
            }
            // After the button is let go, the place where it was counts.
            let place = released.map_or((pointer.root_x, pointer.root_y), |(place, _)| place);
            self.follow(place, progress)?;
            if let Some((_, since)) = released {
                let Some(target) = self.target else {
                    return Ok(Ended::Cancelled);
                };
                let answered = !self.awaiting && self.told == Some(place);
                if answered && self.accepted {
                    self.send(target, self.atoms.XdndDrop, [0, self.now(), 0, 0])?;
                    self.connection.flush()?;
                    dropped = Some(Instant::now());
                    // For the window the drag is over, and the keys are
                    // its own again; the files go on being handed out
                    // here for as long as the target takes to fetch them.
                    progress.end(Ended::Dropped);
                } else if answered || since.elapsed() > ANSWER {
                    self.leave()?;
                    return Ok(Ended::Cancelled);
                }
            }
            self.connection.flush()?;
            std::thread::sleep(TICK);
        }
    }

    /// The pointer is at `place`: tell whom it concerns.
    fn follow(&mut self, place: (i16, i16), progress: &Progress) -> X11Result<()> {
        // Windows come and go under a pointer that stands still, too; but
        // not so often that they need looking for at every tick.
        let stale = self
            .looked
            .is_none_or(|(at, when)| at != place || when.elapsed() > Duration::from_millis(150));
        if stale {
            self.looked = Some((place, Instant::now()));
            let found = self.target_at(place)?;
            if found.map(|target| target.window) != self.target.map(|target| target.window) {
                self.leave()?;
                progress.accept(false);
                if let Some(target) = found {
                    let forms: Vec<Atom> = self.offer.forms.iter().map(|(atom, _)| *atom).collect();
                    let form = |index: usize| forms.get(index).copied().unwrap_or(x11rb::NONE);
                    let more = u32::from(forms.len() > 3);
                    self.send(
                        target,
                        self.atoms.XdndEnter,
                        [(target.version << 24) | more, form(0), form(1), form(2)],
                    )?;
                    self.target = Some(target);
                }
            }
        }
        if let Some(target) = self.target {
            // One place at a time: the next when the last was answered.
            if self.told != Some(place) && !self.awaiting {
                let (x, y) = place;
                let packed = (u32::from(x as u16) << 16) | u32::from(y as u16);
                self.send(
                    target,
                    self.atoms.XdndPosition,
                    [0, packed, self.now(), self.atoms.XdndActionCopy],
                )?;
                self.awaiting = true;
                self.told = Some(place);
            }
        }
        Ok(())
    }

    /// Take leave of the target, if there is one.
    fn leave(&mut self) -> X11Result<()> {
        if let Some(target) = self.target.take() {
            self.send(target, self.atoms.XdndLeave, [0; 4])?;
            self.connection.flush()?;
        }
        self.accepted = false;
        self.awaiting = false;
        self.told = None;
        Ok(())
    }

    /// The time by the server's clock, near enough.
    fn now(&self) -> u32 {
        self.offer
            .since
            .wrapping_add(self.began.elapsed().as_millis() as u32)
    }

    fn send(&self, target: Target, kind: Atom, data: [u32; 4]) -> X11Result<()> {
        let message = ClientMessageEvent::new(
            32,
            target.window,
            kind,
            [self.window, data[0], data[1], data[2], data[3]],
        );
        self.connection
            .send_event(false, target.to, EventMask::NO_EVENT, message)?;
        Ok(())
    }

    /// The window under `place` (of the screen) that takes drops: the
    /// outermost that says it does, going in from the screen.
    fn target_at(&self, (x, y): (i16, i16)) -> X11Result<Option<Target>> {
        let mut within = self.root;
        for depth in 0..32 {
            let Ok(reply) = self
                .connection
                .translate_coordinates(self.root, within, x, y)?
                .reply()
            else {
                // The window went away under our hands.
                return Ok(None);
            };
            let child = reply.child;
            if child == x11rb::NONE {
                if depth > 0 {
                    // A window that takes no drops: what is dropped on it
                    // is not meant for the desktop behind it.
                    return Ok(None);
                }
                break;
            }
            if child == self.own {
                return Ok(None);
            }
            if let Some(target) = self.aware(child)? {
                return Ok(Some(target));
            }
            within = child;
        }
        // Nothing but the desktop, which a file manager may stand in for.
        Ok(self
            .aware(self.root)?
            .filter(|target| target.to != self.root))
    }

    /// `window` as a target, if it is one.
    fn aware(&self, window: Window) -> X11Result<Option<Target>> {
        // A stand-in says of itself that it stands in for itself; anything
        // else is a leftover of a program that is gone.
        let to = match self.first(window, self.atoms.XdndProxy, AtomEnum::WINDOW)? {
            Some(proxy)
                if self.first(proxy, self.atoms.XdndProxy, AtomEnum::WINDOW)? == Some(proxy) =>
            {
                proxy
            }
            _ => window,
        };
        Ok(self
            .first(to, self.atoms.XdndAware, AtomEnum::ATOM)?
            .filter(|version| *version >= OLDEST)
            .map(|version| Target {
                window,
                to,
                version: version.min(VERSION),
            }))
    }

    /// The first number of a property of a window; `None` if it has no
    /// such property, or is gone.
    fn first(&self, window: Window, property: Atom, kind: AtomEnum) -> X11Result<Option<u32>> {
        let reply = self
            .connection
            .get_property(false, window, property, kind, 0, 1)?
            .reply();
        Ok(reply
            .ok()
            .and_then(|reply| reply.value32().and_then(|mut values| values.next())))
    }
}
