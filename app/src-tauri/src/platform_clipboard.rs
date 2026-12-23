//! Native clipboard probes, and full snapshots on Linux.

#[cfg(target_os = "windows")]
pub fn is_empty() -> Result<bool, String> {
    super::windows_clipboard::inspect()
}

#[cfg(target_os = "linux")]
const SNAPSHOT_TIME: std::time::Duration = std::time::Duration::from_millis(700);
#[cfg(target_os = "linux")]
const SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
#[cfg(target_os = "linux")]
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
    Some(read_formats(formats_to_save(types), |name, limit| {
        get_contents(clipboard, Seat::Unspecified, MimeType::Specific(name))
            .map_err(|error| format!("Could not read the clipboard: {error}"))
            .and_then(|(pipe, _)| read_until(pipe, deadline, limit))
            .map(Some)
    }))
}

#[cfg(target_os = "linux")]
fn read_formats(
    names: Vec<String>,
    mut read: impl FnMut(&str, usize) -> Result<Option<Vec<u8>>, String>,
) -> Result<Vec<Format>, String> {
    let mut remaining = SNAPSHOT_BYTES;
    let mut formats = Vec::new();
    for name in names {
        let Some(data) = read(&name, remaining)? else {
            continue;
        };
        remaining = remaining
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
    read_formats(formats_to_save(targets), |name, _| {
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
#[cfg(target_os = "linux")]
fn formats_to_save(types: Vec<String>) -> Vec<String> {
    let has_png = types.iter().any(|name| name == "image/png");
    types
        .into_iter()
        .filter(|name| {
            !matches!(
                name.as_str(),
                "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "SAVE_TARGETS" | "DELETE" | "COMPOUND_TEXT"
            )
        })
        .filter(|name| !has_png || !name.starts_with("image/") || name == "image/png")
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

#[cfg(target_os = "macos")]
pub fn is_empty() -> Result<bool, String> {
    use objc2_app_kit::NSPasteboard;
    let types = NSPasteboard::generalPasteboard().types();
    let Some(types) = types.filter(|types| !types.is_empty()) else {
        return Ok(true);
    };
    can_preserve_types(
        &types
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
    )?;
    Ok(false)
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn can_preserve_types(types: &[String]) -> Result<(), String> {
    let payloads: Vec<&str> = types
        .iter()
        .map(String::as_str)
        .filter(|name| !matches!(*name, "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "SAVE_TARGETS"))
        .collect();
    let text_only = !payloads.is_empty()
        && payloads.iter().all(|name| {
            matches!(
                *name,
                "UTF8_STRING"
                    | "STRING"
                    | "TEXT"
                    | "COMPOUND_TEXT"
                    | "public.utf8-plain-text"
                    | "public.utf16-plain-text"
                    | "public.text"
                    | "NSStringPboardType"
            ) || name.split(';').next() == Some("text/plain")
        });
    let image_only = !payloads.is_empty()
        && payloads.iter().all(|name| {
            matches!(
                *name,
                "image/png" | "public.png" | "public.tiff" | "NSTIFFPboardType"
            )
        });
    if text_only || image_only {
        Ok(())
    } else {
        Err("Auto paste cannot safely restore rich, mixed, or private clipboard formats. The clipboard was left untouched. Your transcript is ready; use Copy transcript when you want to replace it.".into())
    }
}

#[cfg(all(test, unix))]
mod format_tests {
    use super::*;
    #[test]
    fn format_probe_accepts_plain_payloads_but_never_rich_mixed_or_unknown() {
        for (names, allowed) in [
            (
                vec!["TARGETS", "UTF8_STRING", "text/plain;charset=utf-8"],
                true,
            ),
            (vec!["image/png"], true),
            (vec!["public.tiff", "public.png"], true),
            (vec!["UTF8_STRING", "text/html"], false),
            (vec!["UTF8_STRING", "image/png"], false),
            (vec!["public.utf8-plain-text", "public.rtf"], false),
            (vec!["TARGETS"], false),
        ] {
            assert_eq!(
                can_preserve_types(&names.into_iter().map(String::from).collect::<Vec<_>>())
                    .is_ok(),
                allowed
            );
        }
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
