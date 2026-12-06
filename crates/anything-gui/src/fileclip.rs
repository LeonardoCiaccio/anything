//! Files on the clipboard of a Linux desktop.
//!
//! There a clipboard holds nothing: whoever copied last *owns* it and is
//! asked for the contents when somebody pastes, in whichever of the offered
//! forms the asker likes best. File managers do not agree on one form for
//! files, so they are offered in each:
//!
//! * `text/uri-list` — GNOME Files, Dolphin, and programs in general;
//! * `x-special/gnome-copied-files` — Nemo, Caja, Thunar, PCManFM and the
//!   older GNOME Files, which read nothing else;
//! * as text, the paths, one to a line — so that pasting into a letter or
//!   a terminal gives something too.
//!
//! The owner is a thread of this program, so what was copied can be pasted
//! for as long as the program runs (in the background counts) and nobody
//! else has copied.

use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::platform::file_uri;

/// One form of the contents: its name, and the bytes.
type Form = (&'static str, Vec<u8>);

const URI_LIST: &str = "text/uri-list";
const COPIED_FILES: &str = "x-special/gnome-copied-files";
/// The names that text goes by, the last being X11's own. (Its older ones,
/// `STRING` and `TEXT`, promise an encoding that the name of a file need
/// not fit into; every asker of the last thirty years knows this one.)
const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING"];

/// What is offered for these files (absolute paths).
fn forms(paths: &[&str]) -> Vec<Form> {
    let uris: Vec<String> = paths.iter().map(|path| file_uri(path)).collect();
    // Lines of a URI list end as lines do on the network, the last too.
    let mut uri_list = String::new();
    for uri in &uris {
        uri_list.push_str(uri);
        uri_list.push_str("\r\n");
    }
    // What is to be done with the files on pasting, then the files; no end
    // of line after the last, which older file managers take for a file
    // without a name.
    let copied = format!("copy\n{}", uris.join("\n"));
    let text = paths.join("\n");
    let mut forms = vec![
        (URI_LIST, uri_list.into_bytes()),
        (COPIED_FILES, copied.into_bytes()),
    ];
    forms.extend(TEXT.map(|name| (name, text.clone().into_bytes())));
    forms
}

/// Put these files on the clipboard. They are the program's to hand out
/// from then on; see the top of this file.
pub fn offer(paths: &[&str]) -> Result<(), String> {
    let forms = forms(paths);
    // A desktop of the newer kind (Wayland), if it lets a program without
    // the keyboard set the clipboard. Not all do; where not, such desktops
    // carry what a program of the older kind (X11) copies over to the
    // others, so that way is next.
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
        match wayland(&forms) {
            Ok(()) => return Ok(()),
            Err(e) => log::debug!("no clipboard over Wayland ({e}): trying X11"),
        }
    }
    x11(forms)
}

fn wayland(forms: &[Form]) -> Result<(), String> {
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
    let sources = forms
        .iter()
        // X11's names mean nothing here.
        .filter(|(name, _)| name.contains('/'))
        .map(|(name, bytes)| MimeSource {
            source: Source::Bytes(bytes.clone().into_boxed_slice()),
            mime_type: MimeType::Specific(name.to_string()),
        })
        .collect();
    // Served by a thread of the library until somebody else copies.
    Options::new()
        .copy_multi(sources)
        .map_err(|e| e.to_string())
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
    }
}

/// The clipboard of an X server, owned through a window that is never
/// shown.
struct Owner {
    connection: RustConnection,
    window: Window,
    atoms: Atoms,
    /// The forms by their names as the server numbers them.
    forms: Vec<(Atom, Vec<u8>)>,
    /// When the clipboard became ours, by the server's clock.
    since: u32,
}

fn x11(forms: Vec<Form>) -> Result<(), String> {
    let owner = Owner::take(forms).map_err(|e| {
        log::warn!("cannot put files on the clipboard: {e}");
        "Cannot put the files on the clipboard".to_string()
    })?;
    let spawned = std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            if let Err(e) = owner.serve() {
                log::warn!("the files on the clipboard are no longer handed out: {e}");
            }
        });
    spawned.map(drop).map_err(|e| {
        log::warn!("cannot start a thread: {e}");
        "Cannot put the files on the clipboard".to_string()
    })
}

type X11Result<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

impl Owner {
    /// Become the owner of the clipboard.
    fn take(forms: Vec<Form>) -> X11Result<Owner> {
        let (connection, screen) = RustConnection::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()?;
        let atoms = Atoms::new(&connection)?.reply()?;
        // Everything is sent in one piece; a list too long for that is
        // refused here and not when somebody pastes.
        let room = connection.maximum_request_bytes().saturating_sub(256);
        if forms.iter().any(|(_, bytes)| bytes.len() > room) {
            return Err("too many files for one piece".into());
        }
        let cookies: Vec<_> = forms
            .iter()
            .map(|(name, _)| connection.intern_atom(false, name.as_bytes()))
            .collect::<Result<_, _>>()?;
        let mut numbered = Vec::with_capacity(forms.len());
        for (cookie, (_, bytes)) in cookies.into_iter().zip(forms) {
            numbered.push((cookie.reply()?.atom, bytes));
        }
        // The server's clock is read off a change it reports: owning "since
        // now" would lose against anyone who names a time.
        connection.change_property8(
            PropMode::APPEND,
            window,
            atoms.TIMESTAMP,
            AtomEnum::STRING,
            &[],
        )?;
        connection.flush()?;
        let since = loop {
            if let Event::PropertyNotify(event) = connection.wait_for_event()? {
                break event.time;
            }
        };
        connection.set_selection_owner(window, atoms.CLIPBOARD, since)?;
        if connection
            .get_selection_owner(atoms.CLIPBOARD)?
            .reply()?
            .owner
            != window
        {
            return Err("the clipboard went to somebody else".into());
        }
        Ok(Owner {
            connection,
            window,
            atoms,
            forms: numbered,
            since,
        })
    }

    /// Answer those who paste, until somebody else copies.
    fn serve(self) -> X11Result<()> {
        loop {
            match self.connection.wait_for_event()? {
                Event::SelectionClear(event)
                    if event.selection == self.atoms.CLIPBOARD && event.owner == self.window =>
                {
                    return Ok(());
                }
                Event::SelectionRequest(event) => {
                    self.answer(event)?;
                    self.connection.flush()?;
                }
                _ => {}
            }
        }
    }

    fn answer(&self, request: SelectionRequestEvent) -> X11Result<()> {
        // Askers from before 1989 name no property; the target stands in.
        let property = match request.property {
            x11rb::NONE => request.target,
            property => property,
        };
        let written = if request.selection != self.atoms.CLIPBOARD {
            false
        } else if request.target == self.atoms.TARGETS {
            let mut targets = vec![self.atoms.TARGETS, self.atoms.TIMESTAMP];
            targets.extend(self.forms.iter().map(|(atom, _)| *atom));
            self.connection
                .change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    AtomEnum::ATOM,
                    &targets,
                )?
                .check()
                .is_ok()
        } else if request.target == self.atoms.TIMESTAMP {
            self.connection
                .change_property32(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    AtomEnum::INTEGER,
                    &[self.since],
                )?
                .check()
                .is_ok()
        } else if let Some((atom, bytes)) =
            self.forms.iter().find(|(atom, _)| *atom == request.target)
        {
            // (The asker's window may be gone by now: then nothing is
            // written and nothing answered that anyone hears.)
            self.connection
                .change_property8(PropMode::REPLACE, request.requestor, property, *atom, bytes)?
                .check()
                .is_ok()
        } else {
            false
        };
        let answer = SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if written { property } else { x11rb::NONE },
        };
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, answer)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_offered_in_the_forms_that_file_managers_read() {
        let forms = forms(&["/home/me/a b.txt", "/home/me/Fotos/Zürich.jpg"]);
        let of = |name: &str| {
            let (_, bytes) = forms.iter().find(|(form, _)| *form == name).unwrap();
            String::from_utf8(bytes.clone()).unwrap()
        };
        assert_eq!(
            of("text/uri-list"),
            "file:///home/me/a%20b.txt\r\nfile:///home/me/Fotos/Z%C3%BCrich.jpg\r\n"
        );
        assert_eq!(
            of("x-special/gnome-copied-files"),
            "copy\nfile:///home/me/a%20b.txt\nfile:///home/me/Fotos/Z%C3%BCrich.jpg"
        );
        for text in TEXT {
            assert_eq!(of(text), "/home/me/a b.txt\n/home/me/Fotos/Zürich.jpg");
        }
        assert_eq!(forms.len(), 2 + TEXT.len());
    }
}
