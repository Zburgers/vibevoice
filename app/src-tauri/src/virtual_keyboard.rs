//! Presses the paste keys through a kernel virtual keyboard (`/dev/uinput`).
//!
//! Preferred over the RemoteDesktop portal where the user may open the device
//! (Steam's udev rule allows it on many desktops): it needs no permission
//! dialog, and GNOME does not show its orange screen-sharing icon for it.
use super::*;
use std::os::fd::AsRawFd;

const UINPUT: &str = "/dev/uinput";
const NAME: &[u8] = b"VibeVoice paste key";

const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const BUS_VIRTUAL: u16 = 6;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_INSERT: u16 = 110;

/// The desktop needs a moment to start listening to a new keyboard.
const SETTLE: Duration = Duration::from_millis(400);
const KEY_GAP: Duration = Duration::from_millis(4);

#[repr(C)]
struct UinputSetup {
    bus: u16,
    vendor: u16,
    product: u16,
    version: u16,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct InputEvent {
    time: libc::timeval,
    kind: u16,
    code: u16,
    value: i32,
}

struct Keyboard {
    device: fs::File,
    ready_at: Instant,
}

static KEYBOARD: OnceLock<Option<Mutex<Keyboard>>> = OnceLock::new();

fn keyboard() -> Option<&'static Mutex<Keyboard>> {
    KEYBOARD
        .get_or_init(|| create().ok().map(Mutex::new))
        .as_ref()
}

/// Creates the keyboard ahead of the first paste. It lives as long as the app,
/// so a paste never waits for the desktop to notice it.
pub(super) fn is_available() -> bool {
    keyboard().is_some()
}

fn create() -> io::Result<Keyboard> {
    let device = fs::File::options().write(true).open(UINPUT)?;
    let check = |result: libc::c_int| {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    let mut setup = UinputSetup {
        bus: BUS_VIRTUAL,
        vendor: 0,
        product: 0,
        version: 1,
        name: [0; 80],
        ff_effects_max: 0,
    };
    setup.name[..NAME.len()].copy_from_slice(NAME);
    let fd = device.as_raw_fd();
    // SAFETY: `fd` is an open uinput device, and each request is given the
    // argument type the kernel ABI defines for it.
    unsafe {
        check(libc::ioctl(fd, UI_SET_EVBIT, EV_KEY as libc::c_int))?;
        for key in [KEY_LEFTSHIFT, KEY_INSERT] {
            check(libc::ioctl(fd, UI_SET_KEYBIT, key as libc::c_int))?;
        }
        check(libc::ioctl(fd, UI_DEV_SETUP, &setup))?;
        check(libc::ioctl(fd, UI_DEV_CREATE))?;
    }
    Ok(Keyboard {
        device,
        ready_at: Instant::now() + SETTLE,
    })
}

fn write_event(device: &mut impl Write, kind: u16, code: u16, value: i32) -> io::Result<()> {
    let event = InputEvent {
        time: libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        },
        kind,
        code,
        value,
    };
    // SAFETY: `InputEvent` is plain old data without padding.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            std::ptr::from_ref(&event).cast::<u8>(),
            std::mem::size_of::<InputEvent>(),
        )
    };
    device.write_all(bytes)
}

fn send_paste_keys(device: &mut impl Write) -> io::Result<()> {
    let mut key = |code, value| {
        write_event(device, EV_KEY, code, value)?;
        write_event(device, EV_SYN, 0, 0)?;
        thread::sleep(KEY_GAP);
        Ok(())
    };
    key(KEY_LEFTSHIFT, 1)?;
    let pressed = key(KEY_INSERT, 1);
    // Always let go, so a failure cannot leave Shift held down.
    let released = key(KEY_INSERT, 0);
    key(KEY_LEFTSHIFT, 0)?;
    pressed.and(released)
}

pub(super) fn paste() -> Result<String, PasteError> {
    let keyboard =
        keyboard().ok_or_else(|| PasteError::Failed("No virtual keyboard is available.".into()))?;
    let mut keyboard = keyboard
        .lock()
        .map_err(|error| PasteError::Failed(error.to_string()))?;
    thread::sleep(keyboard.ready_at.saturating_duration_since(Instant::now()));
    send_paste_keys(&mut keyboard.device)
        .map(|()| "virtual-keyboard".to_string())
        .map_err(|error| PasteError::Failed(format!("Paste failed: {error}.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structures_match_the_kernel_layout() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(UI_DEV_SETUP >> 16 & 0x3fff, 92);
        assert_eq!(std::mem::size_of::<InputEvent>(), 24);
    }

    #[test]
    fn paste_presses_shift_insert_and_releases_both() {
        let mut written = Vec::new();
        send_paste_keys(&mut written).unwrap();
        let keys: Vec<_> = written
            .as_chunks::<24>()
            .0
            .iter()
            .map(|event| {
                (
                    u16::from_ne_bytes([event[16], event[17]]),
                    u16::from_ne_bytes([event[18], event[19]]),
                    i32::from_ne_bytes([event[20], event[21], event[22], event[23]]),
                )
            })
            .filter(|(kind, ..)| *kind == EV_KEY)
            .map(|(_, code, value)| (code, value))
            .collect();
        assert_eq!(
            keys,
            [
                (KEY_LEFTSHIFT, 1),
                (KEY_INSERT, 1),
                (KEY_INSERT, 0),
                (KEY_LEFTSHIFT, 0)
            ]
        );
    }
}
