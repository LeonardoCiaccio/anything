//! A hand for a Wayland compositor that nobody sits at: it moves a pointer
//! of its own, presses its left button and lets go, as told on the command
//! line. For compositors that let programs do that (those built on wlroots,
//! such as sway).
//!
//!   virtual-pointer <screen width> <screen height> <step>...
//!
//! where a step is one of
//!
//!   move X Y            put the pointer there
//!   glide X Y STEPS MS  go there in so many steps, so many milliseconds apart
//!   down | up           the left button
//!   wait MS             do nothing for a while
//!
//! The pointer goes away with the program, and a button that is down with
//! it: one drag is one run.

use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_pointer::ButtonState;
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

/// The left button, as the kernel numbers it.
const BTN_LEFT: u32 = 0x110;

struct Nothing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Nothing {
    fn event(
        _: &mut Nothing,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Nothing>,
    ) {
    }
}

macro_rules! silent {
    ($($kind:ty),*) => {$(
        impl Dispatch<$kind, ()> for Nothing {
            fn event(
                _: &mut Nothing,
                _: &$kind,
                _: <$kind as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Nothing>,
            ) {
            }
        }
    )*};
}

silent!(ZwlrVirtualPointerManagerV1, ZwlrVirtualPointerV1);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |index: usize| -> Result<i64, Box<dyn std::error::Error>> {
        let text = arguments.get(index).ok_or("a number is missing")?;
        Ok(text.parse()?)
    };
    let (width, height) = (number(0)? as u32, number(1)? as u32);

    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Nothing>(&connection)?;
    let handle = queue.handle();
    let manager: ZwlrVirtualPointerManagerV1 = globals.bind(&handle, 1..=2, ())?;
    let pointer = manager.create_virtual_pointer(None, &handle, ());
    let began = Instant::now();
    let now = || began.elapsed().as_millis() as u32;
    // Said and heard: the compositor has acted on everything so far.
    let settle = |queue: &mut EventQueue<Nothing>| queue.roundtrip(&mut Nothing).map(drop);
    let place = |(x, y): (i64, i64)| {
        pointer.motion_absolute(now(), x.max(0) as u32, y.max(0) as u32, width, height);
        pointer.frame();
    };

    let mut at = (0, 0);
    let mut index = 2;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "move" => {
                at = (number(index + 1)?, number(index + 2)?);
                place(at);
                index += 3;
            }
            "glide" => {
                let to = (number(index + 1)?, number(index + 2)?);
                let (steps, apart) = (number(index + 3)?.max(1), number(index + 4)?);
                for step in 1..=steps {
                    place((
                        at.0 + (to.0 - at.0) * step / steps,
                        at.1 + (to.1 - at.1) * step / steps,
                    ));
                    settle(&mut queue)?;
                    std::thread::sleep(Duration::from_millis(apart.max(0) as u64));
                }
                at = to;
                index += 5;
            }
            "down" | "up" => {
                let state = if arguments[index] == "down" {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                pointer.button(now(), BTN_LEFT, state);
                pointer.frame();
                index += 1;
            }
            "wait" => {
                settle(&mut queue)?;
                std::thread::sleep(Duration::from_millis(number(index + 1)?.max(0) as u64));
                index += 2;
            }
            other => return Err(format!("what is \"{other}\"?").into()),
        }
        settle(&mut queue)?;
    }
    Ok(())
}
