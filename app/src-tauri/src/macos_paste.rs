//! Command-V through Quartz, and the macOS permission it needs.
//!
//! Up to macOS 27.2 one switch allows it for every app. macOS 27.3 moved it to
//! System & App Protection Override, shows no prompt for it, and lets the user
//! allow chosen apps only. Then macOS delivers keys posted to the session to
//! those apps. It drops keys posted at the hardware level, and all keys for any
//! other app, without an error.
use objc2::rc::Retained;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSString;
use std::ffi::{c_void, CStr};

type CfRef = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CfRef;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CfRef) -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> CfRef;
    fn AXUIElementSetMessagingTimeout(element: CfRef, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: CfRef, name: CfRef, value: *mut CfRef) -> i32;
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGEventCreateKeyboardEvent(source: CfRef, key: u16, down: bool) -> CfRef;
    fn CGEventSetFlags(event: CfRef, flags: u64);
    fn CGEventPost(tap: u32, event: CfRef);
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CfRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CfRef;
    fn CFRelease(value: CfRef);
}

const HARDWARE: u32 = 0; // kCGHIDEventTap
const SESSION: u32 = 1; // kCGSessionEventTap
const AX_ERROR_API_DISABLED: i32 = -25211;

/// Where the user allows pasting. macOS opens the page that has it, whatever
/// that page is called in the installed version.
pub const SETTINGS_PAGE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// Which apps VibeVoice may press keys in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    AllApps,
    ChosenApps,
    None,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The user has not allowed pasting.
    NotAllowed,
    /// The user allowed other apps, or has not answered macOS for this one yet.
    NotInThisApp,
    Failed(String),
}

fn classify(trusted: bool, all_apps: Option<bool>, may_post: impl FnOnce() -> bool) -> Access {
    match (trusted, all_apps) {
        (true, Some(false)) => Access::ChosenApps,
        (true, _) => Access::AllApps,
        // Keys have a permission of their own, which macOS can grant alone.
        (false, _) if may_post() => Access::AllApps,
        (false, _) => Access::None,
    }
}

fn access() -> Access {
    // SAFETY: both take no arguments and only read this process's permission.
    let trusted = unsafe { AXIsProcessTrusted() };
    let all_apps = trusted.then(trusted_for_all_apps).flatten();
    classify(trusted, all_apps, || unsafe {
        CGPreflightPostEventAccess()
    })
}

/// Asks about this process's trust with one option.
fn trusted_with(option: CfRef, value: CfRef) -> bool {
    // SAFETY: callers pass constants of the system frameworks. The one-entry
    // dictionary is checked for null and released once.
    unsafe {
        let options = CFDictionaryCreate(
            std::ptr::null(),
            &option,
            &value,
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if options.is_null() {
            return false;
        }
        let trusted = AXIsProcessTrustedWithOptions(options);
        CFRelease(options);
        trusted
    }
}

/// None before macOS 27.3, which has no per-app choice. The system is asked for
/// the option itself, because it may report an older version number to an app
/// that was built with an older SDK.
fn trusted_for_all_apps() -> Option<bool> {
    let option = system_constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")?;
    let all_apps = system_constant(c"kAXTrustedCheckTargetAllApplications")?;
    Some(trusted_with(option, all_apps))
}

fn has_per_app_choice() -> bool {
    system_constant(c"kAXTrustedCheckOptionTargetBundleIdentifier").is_some()
}

/// A CFString constant that older systems do not have, so it cannot be linked.
fn system_constant(name: &CStr) -> Option<CfRef> {
    // SAFETY: the name is a C string. A symbol that exists is a global CFString
    // reference that stays valid for the life of the process.
    unsafe {
        let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) as *const CfRef;
        (!symbol.is_null())
            .then(|| *symbol)
            .filter(|constant| !constant.is_null())
    }
}

/// Whether the user allows VibeVoice to press keys, in all apps or in some.
pub fn is_allowed() -> bool {
    access() != Access::None
}

/// Asks macOS for the permission. Returns false when macOS shows no prompt for
/// it, so the user has to be taken to `SETTINGS_PAGE`.
pub fn ask_permission() -> bool {
    // SAFETY: the option and its value are constants of the system frameworks.
    unsafe { trusted_with(kAXTrustedCheckOptionPrompt, kCFBooleanTrue) };
    let shows_prompt = !has_per_app_choice();
    if !shows_prompt {
        // Together the two requests list VibeVoice on the page, ready to add.
        // SAFETY: takes no arguments.
        unsafe { CGRequestPostEventAccess() };
    }
    shows_prompt
}

/// Whether macOS lets VibeVoice control the app in front. For an app the user
/// set to "Ask First", this question also brings up the macOS prompt.
fn may_control_front_app() -> bool {
    let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
        return true;
    };
    let pid = front.processIdentifier();
    if u32::try_from(pid).map_or(true, |pid| pid == std::process::id()) {
        return true;
    }
    let attribute = NSString::from_str("AXFocusedUIElement");
    // SAFETY: NSString is toll-free bridged to CFString and outlives the call.
    // The element is checked for null, and both references are released once.
    unsafe {
        let element = AXUIElementCreateApplication(pid);
        if element.is_null() {
            return true;
        }
        AXUIElementSetMessagingTimeout(element, 0.5);
        let mut focused: CfRef = std::ptr::null();
        let error = AXUIElementCopyAttributeValue(
            element,
            Retained::as_ptr(&attribute).cast(),
            &mut focused,
        );
        if !focused.is_null() {
            CFRelease(focused);
        }
        CFRelease(element);
        error != AX_ERROR_API_DISABLED
    }
}

pub fn paste() -> Result<String, Refusal> {
    let tap = match access() {
        Access::AllApps => HARDWARE,
        Access::ChosenApps if may_control_front_app() => SESSION,
        Access::ChosenApps => return Err(Refusal::NotInThisApp),
        Access::None => return Err(Refusal::NotAllowed),
    };
    press_command_v(tap).map_err(Refusal::Failed)?;
    // Allow the focused application to consume the staged clipboard before
    // restoration, as with the other asynchronous key-event adapters.
    std::thread::sleep(std::time::Duration::from_millis(200));
    Ok("macos:Command-V".into())
}

fn press_command_v(tap: u32) -> Result<(), String> {
    // SAFETY: these functions use no borrowed Rust data. Create-rule events
    // are checked for null, posted while alive, and released exactly once.
    unsafe {
        let down = CGEventCreateKeyboardEvent(std::ptr::null(), 9, true);
        let up = CGEventCreateKeyboardEvent(std::ptr::null(), 9, false);
        if down.is_null() || up.is_null() {
            if !down.is_null() {
                CFRelease(down);
            }
            if !up.is_null() {
                CFRelease(up);
            }
            return Err("Could not create the macOS paste key events.".into());
        }
        // kCGEventFlagMaskCommand. Key 9 is ANSI V.
        CGEventSetFlags(down, 1 << 20);
        CGEventSetFlags(up, 1 << 20);
        CGEventPost(tap, down);
        CGEventPost(tap, up);
        CFRelease(down);
        CFRelease(up);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use std::{process::Command, thread::sleep, time::Duration};

    #[test]
    fn older_macos_allows_every_app_or_none() {
        assert_eq!(classify(true, None, || false), Access::AllApps);
        assert_eq!(classify(false, None, || false), Access::None);
    }

    #[test]
    fn macos_27_3_can_allow_chosen_apps_only() {
        // The key permission reads false here even when keys arrive.
        assert_eq!(classify(true, Some(false), || false), Access::ChosenApps);
        assert_eq!(classify(true, Some(true), || false), Access::AllApps);
        assert_eq!(classify(false, Some(false), || false), Access::None);
    }

    #[test]
    fn the_key_permission_is_enough_on_its_own() {
        assert_eq!(classify(false, None, || true), Access::AllApps);
        assert_eq!(classify(false, Some(false), || true), Access::AllApps);
    }

    fn osascript(script: &str) -> String {
        let output = Command::new("osascript").args(["-e", script]).output();
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "{script}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    #[ignore = "types into TextEdit and replaces the clipboard; requires a disposable CI desktop"]
    fn command_v_reaches_the_app_in_front() {
        assert!(std::env::var_os("CI").is_some(), "CI only");
        println!("access {:?}, per-app {}", access(), has_per_app_choice());
        assert!(is_allowed(), "this account may not press keys");

        let file = std::env::temp_dir().join("vibevoice-paste-check.txt");
        std::fs::write(&file, "").unwrap();
        for (tap, words) in [(HARDWARE, "hardware keys "), (SESSION, "session keys ")] {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            let text = NSString::from_str(words);
            // SAFETY: the type is a constant of AppKit.
            assert!(pasteboard.setString_forType(&text, unsafe { NSPasteboardTypeString }));
            let opened = Command::new("open")
                .args(["-a", "TextEdit"])
                .arg(&file)
                .status();
            assert!(opened.unwrap().success());
            sleep(Duration::from_secs(5));
            assert!(may_control_front_app());
            press_command_v(tap).unwrap();
            sleep(Duration::from_secs(2));
            let typed = osascript(
                "tell application \"System Events\" to tell process \"TextEdit\" \
                 to get value of text area 1 of scroll area 1 of window 1",
            );
            println!("tap {tap}: {typed:?}");
            assert!(typed.contains(words.trim()), "tap {tap} typed {typed:?}");
        }
    }
}
