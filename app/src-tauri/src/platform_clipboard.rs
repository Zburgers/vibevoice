//! Full clipboard snapshots on Linux and macOS, and a native probe on Windows.

#[cfg(target_os = "windows")]
pub fn is_empty() -> Result<bool, String> {
    super::windows_clipboard::inspect()
}

#[cfg(target_os = "linux")]
const SNAPSHOT_TIME: std::time::Duration = std::time::Duration::from_millis(700);
#[cfg(target_os = "macos")]
const SNAPSHOT_TIME: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(any(target_os = "linux", target_os = "macos"))]
const SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub type Format = (String, Vec<u8>);

/// Saves every format, so rich contents survive a paste.
#[cfg(target_os = "linux")]
pub fn snapshot(app: &tauri::AppHandle) -> Result<super::ClipboardSnapshot, String> {
    let deadline = std::time::Instant::now() + SNAPSHOT_TIME;
    let formats = match wayland_formats(deadline) {
        Some(formats) => formats?,
        None => gtk_formats(app, deadline)?,
    };
    Ok(if formats.is_empty() {
        super::ClipboardSnapshot::Empty
    } else {
        super::ClipboardSnapshot::Formats(formats)
    })
}

#[cfg(target_os = "linux")]
pub fn restore(app: &tauri::AppHandle, formats: &[Format]) -> Result<(), String> {
    use wl_clipboard_rs::copy::Error;
    match wayland_restore(formats) {
        Err(Error::MissingProtocol { .. } | Error::WaylandConnection(_)) => {
            gtk_restore(app, formats.to_vec())
        }
        result => result.map_err(|error| error.to_string()),
    }
}

/// Returns None where the compositor has no clipboard protocol for background
/// apps. GNOME is one of them.
#[cfg(target_os = "linux")]
fn wayland_formats(deadline: std::time::Instant) -> Option<Result<Vec<Format>, String>> {
    use wl_clipboard_rs::paste::{
        get_contents, get_mime_types_ordered, ClipboardType, Error, MimeType, Seat,
    };
    let clipboard = ClipboardType::Regular;
    let types = match get_mime_types_ordered(clipboard, Seat::Unspecified) {
        Ok(types) => types,
        Err(Error::ClipboardEmpty) => Vec::new(),
        Err(Error::MissingProtocol { .. } | Error::WaylandConnection(_)) => return None,
        Err(error) => return Some(Err(format!("Could not read the clipboard: {error}"))),
    };
    let mut remaining = SNAPSHOT_BYTES;
    Some(read_formats(
        formats_to_save(types),
        &mut remaining,
        |name, limit| {
            get_contents(clipboard, Seat::Unspecified, MimeType::Specific(name))
                .map_err(|error| format!("Could not read the clipboard: {error}"))
                .and_then(|(pipe, _)| read_until(pipe, deadline, limit))
                .map(Some)
        },
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_formats(
    names: Vec<String>,
    remaining: &mut usize,
    mut read: impl FnMut(&str, usize) -> Result<Option<Vec<u8>>, String>,
) -> Result<Vec<Format>, String> {
    let mut formats = Vec::new();
    for name in names {
        let Some(data) = read(&name, *remaining)? else {
            continue;
        };
        *remaining = remaining
            .checked_sub(data.len())
            .ok_or("The clipboard is too large to save.")?;
        formats.push((name, data));
    }
    Ok(formats)
}

/// GTK talks to the clipboard only on the main thread, and its requests are
/// asynchronous, so the UI never waits for the app that owns the contents.
#[cfg(target_os = "linux")]
fn gtk_request<T: Send + 'static>(
    app: &tauri::AppHandle,
    target: &str,
    deadline: std::time::Instant,
    read: impl FnOnce(&gtk::SelectionData) -> T + Send + 'static,
) -> Result<T, String> {
    use gtk::prelude::DisplayExtManual;
    let (sender, receiver) = std::sync::mpsc::channel();
    let target = target.to_string();
    app.run_on_main_thread(move || {
        // A native Wayland window can read the clipboard only while focused.
        let on_x11 = gtk::gdk::Display::default().is_some_and(|d| d.backend().is_x11());
        if on_x11 {
            gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_contents(
                &gtk::gdk::Atom::intern(&target),
                move |_, data| {
                    let _ = sender.send(read(data));
                },
            );
        }
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        .map_err(|_| "The clipboard could not be read.".to_string())
}

#[cfg(target_os = "linux")]
fn gtk_formats(
    app: &tauri::AppHandle,
    deadline: std::time::Instant,
) -> Result<Vec<Format>, String> {
    let targets = gtk_request(app, "TARGETS", deadline, |data| {
        let targets = data.targets().unwrap_or_default();
        targets
            .iter()
            .map(|target| target.name().to_string())
            .collect()
    })?;
    let mut remaining = SNAPSHOT_BYTES;
    read_formats(formats_to_save(targets), &mut remaining, |name, _| {
        // Only byte data can be handed back; the rest is X11 bookkeeping.
        gtk_request(app, name, deadline, |data| {
            (data.format() == 8 && data.length() >= 0).then(|| data.data())
        })
    })
}

#[cfg(target_os = "linux")]
fn gtk_restore(app: &tauri::AppHandle, formats: Vec<Format>) -> Result<(), String> {
    use gtk::{TargetEntry, TargetFlags};
    app.run_on_main_thread(move || {
        let targets: Vec<_> = formats
            .iter()
            .enumerate()
            .map(|(index, (name, _))| TargetEntry::new(name, TargetFlags::empty(), index as u32))
            .collect();
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_with_data(
            &targets,
            move |_, selection, index| {
                if let Some((name, data)) = formats.get(index as usize) {
                    selection.set(&gtk::gdk::Atom::intern(name), 8, data);
                }
            },
        );
    })
    .map_err(|error| error.to_string())
}

/// Apps offer one picture in many encodings and convert on request, which is
/// slow; PNG alone is enough to bring it back.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn formats_to_save(types: Vec<String>) -> Vec<String> {
    const PNG: [&str; 2] = ["image/png", "public.png"];
    let is_png = |name: &str| PNG.contains(&name);
    let is_image = |name: &str| name.starts_with("image/") || name == "public.tiff";
    let has_png = types.iter().any(|name| is_png(name));
    types
        .into_iter()
        .filter(|name| {
            !matches!(
                name.as_str(),
                "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "SAVE_TARGETS" | "DELETE" | "COMPOUND_TEXT"
            )
        })
        .filter(|name| !has_png || !is_image(name) || is_png(name))
        .collect()
}

/// The other end of the pipe is another app, which may never answer.
#[cfg(target_os = "linux")]
fn read_until(
    mut pipe: impl std::io::Read + std::os::fd::AsRawFd,
    deadline: std::time::Instant,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        let mut poll = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `poll` is one valid entry and `pipe` keeps its fd open.
        if unsafe { libc::poll(&mut poll, 1, wait.as_millis() as libc::c_int) } <= 0 {
            return Err("The clipboard owner did not answer in time.".into());
        }
        let count = pipe.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            return Ok(data);
        }
        if data.len() + count > limit {
            return Err("The clipboard is too large to save.".into());
        }
        data.extend_from_slice(&chunk[..count]);
    }
}

#[cfg(target_os = "linux")]
fn wayland_restore(formats: &[Format]) -> Result<(), wl_clipboard_rs::copy::Error> {
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
    let sources = formats
        .iter()
        .map(|(name, data)| MimeSource {
            source: Source::Bytes(data.clone().into()),
            mime_type: MimeType::Specific(name.clone()),
        })
        .collect();
    let mut options = Options::new();
    options.omit_additional_text_mime_types(true);
    options.copy_multi(sources)
}

/// Terminals paste the primary selection on Shift+Insert. Best effort: other
/// apps read the regular clipboard.
#[cfg(target_os = "linux")]
pub fn set_primary_selection(text: &str) {
    use arboard::{LinuxClipboardKind, SetExtLinux};
    let result = arboard::Clipboard::new().and_then(|mut clipboard| {
        clipboard
            .set()
            .clipboard(LinuxClipboardKind::Primary)
            .text(text)
    });
    if let Err(error) = result {
        eprintln!("Could not set the primary selection: {error}");
    }
}

/// How password managers mark a copied secret. They clear it themselves after
/// a while, which a restored copy would escape.
#[cfg(target_os = "macos")]
const CONCEALED: &str = "org.nspasteboard.ConcealedType";

/// Saves every item in every format, so rich text, pictures and files survive a
/// paste. The app that owns the clipboard may render it only now, or hang, so
/// the reading happens elsewhere and is not waited for forever.
#[cfg(target_os = "macos")]
pub fn snapshot(_app: &tauri::AppHandle) -> Result<super::ClipboardSnapshot, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(read_items(&objc2_app_kit::NSPasteboard::generalPasteboard()));
    });
    receiver
        .recv_timeout(SNAPSHOT_TIME)
        .unwrap_or_else(|_| Err("The clipboard owner did not answer in time.".into()))
        .map(|items| {
            if items.is_empty() {
                super::ClipboardSnapshot::Empty
            } else {
                super::ClipboardSnapshot::Items(items)
            }
        })
        .map_err(|reason| format!("Not pasted. {reason} Your words are in VibeVoice."))
}

#[cfg(target_os = "macos")]
pub fn restore(items: &[Vec<Format>]) -> Result<(), String> {
    write_items(&objc2_app_kit::NSPasteboard::generalPasteboard(), items)
}

#[cfg(target_os = "macos")]
fn read_items(pasteboard: &objc2_app_kit::NSPasteboard) -> Result<Vec<Vec<Format>>, String> {
    const UNREADABLE: &str = "The clipboard could not be read.";
    let change_count = pasteboard.changeCount();
    let mut remaining = SNAPSHOT_BYTES;
    let items = pasteboard
        .pasteboardItems()
        .ok_or(UNREADABLE)?
        .iter()
        .map(|item| {
            let types: Vec<String> = item.types().iter().map(|name| name.to_string()).collect();
            if types.iter().any(|name| name == CONCEALED) {
                return Err("The clipboard holds a password.".to_string());
            }
            let formats = read_formats(formats_to_save(types), &mut remaining, |name, _| {
                match item.dataForType(&objc2_foundation::NSString::from_str(name)) {
                    Some(data) => Ok(Some(data.to_vec())),
                    // An app's private formats may be promises that only it can keep.
                    None if !name.starts_with("public.") => Ok(None),
                    None => Err(UNREADABLE.to_string()),
                }
            })?;
            if formats.is_empty() {
                return Err(UNREADABLE.to_string());
            }
            Ok(formats)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if pasteboard.changeCount() != change_count {
        return Err("The clipboard changed while it was being saved.".to_string());
    }
    Ok(items)
}

#[cfg(target_os = "macos")]
fn write_items(
    pasteboard: &objc2_app_kit::NSPasteboard,
    items: &[Vec<Format>],
) -> Result<(), String> {
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::NSPasteboardItem;
    use objc2_foundation::{NSArray, NSData, NSString};
    let items: Vec<_> = items
        .iter()
        .map(|formats| {
            let item = NSPasteboardItem::new();
            for (name, data) in formats {
                item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(name));
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    pasteboard.clearContents();
    if pasteboard.writeObjects(&NSArray::from_retained_slice(&items)) {
        Ok(())
    } else {
        Err("The clipboard could not be put back.".to_string())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;
    use objc2_app_kit::NSPasteboard;

    fn format(name: &str, data: &[u8]) -> Format {
        (name.to_string(), data.to_vec())
    }

    #[test]
    fn rich_text_and_several_items_survive_a_paste() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let copied = [
            vec![
                format("public.rtf", br"{\rtf1 {\b mine}}"),
                format("public.html", b"<b>mine</b>"),
                format("public.utf8-plain-text", b"mine"),
            ],
            vec![format("public.file-url", b"file:///tmp/mine.txt")],
        ];
        write_items(&pasteboard, &copied).unwrap();

        let saved = read_items(&pasteboard).unwrap();
        write_items(
            &pasteboard,
            &[vec![format("public.utf8-plain-text", b"transcript")]],
        )
        .unwrap();
        write_items(&pasteboard, &saved).unwrap();

        let restored = pasteboard.pasteboardItems().unwrap();
        assert_eq!(restored.len(), copied.len());
        for (item, formats) in restored.iter().zip(&copied) {
            for (name, data) in formats {
                let name = objc2_foundation::NSString::from_str(name);
                assert_eq!(&item.dataForType(&name).unwrap().to_vec(), data);
            }
        }
    }

    #[test]
    fn a_copied_password_is_never_saved() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let secret = vec![
            format("public.utf8-plain-text", b"hunter2"),
            format(CONCEALED, b""),
        ];
        write_items(&pasteboard, &[secret]).unwrap();
        assert!(read_items(&pasteboard).unwrap_err().contains("password"));
    }

    #[test]
    fn an_empty_clipboard_and_a_picture_are_understood() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        assert_eq!(read_items(&pasteboard).unwrap(), Vec::<Vec<Format>>::new());

        let picture = vec![
            format("public.tiff", b"big"),
            format("public.png", b"small"),
        ];
        write_items(&pasteboard, &[picture]).unwrap();
        assert_eq!(
            read_items(&pasteboard).unwrap(),
            [vec![format("public.png", b"small")]]
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn snapshot_keeps_rich_text_and_one_image_encoding() {
        let kept = |names: &[&str]| formats_to_save(names.iter().map(|n| n.to_string()).collect());
        assert_eq!(
            kept(&[
                "TARGETS",
                "text/html",
                "UTF8_STRING",
                "image/png",
                "image/bmp"
            ]),
            ["text/html", "UTF8_STRING", "image/png"]
        );
        assert_eq!(kept(&["image/jpeg"]), ["image/jpeg"]);
    }

    #[test]
    fn snapshot_read_gives_up_on_silent_or_oversized_owners() {
        use std::{
            io::Write,
            time::{Duration, Instant},
        };
        let soon = || Instant::now() + Duration::from_millis(50);
        let (reader, writer) = std::io::pipe().unwrap();
        assert!(read_until(reader, soon(), 10).unwrap_err().contains("time"));
        drop(writer);

        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"hello").unwrap();
        drop(writer);
        assert_eq!(read_until(reader, soon(), 10).unwrap(), b"hello");

        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"hello").unwrap();
        drop(writer);
        assert!(read_until(reader, soon(), 4).unwrap_err().contains("large"));
    }
}
