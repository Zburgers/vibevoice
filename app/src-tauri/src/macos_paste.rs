//! Command-V through Quartz, and the Accessibility permission it needs.
use std::ffi::c_void;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *const c_void;
    fn CGEventSetFlags(event: *const c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *const c_void);
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFRelease(value: *const c_void);
}

/// Whether the user allows VibeVoice to press keys (Accessibility).
pub fn is_allowed() -> bool {
    // SAFETY: takes no arguments and only reads this process's permission.
    unsafe { AXIsProcessTrusted() }
}

/// Shows the system's own prompt, which leads to the right settings page.
pub fn ask_permission() {
    // SAFETY: the key and value are constants of the system frameworks, and
    // the one-entry dictionary is checked for null and released once.
    unsafe {
        let options = CFDictionaryCreate(
            std::ptr::null(),
            &kAXTrustedCheckOptionPrompt,
            &kCFBooleanTrue,
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if !options.is_null() {
            AXIsProcessTrustedWithOptions(options);
            CFRelease(options);
        }
    }
}

pub fn paste() -> Result<String, String> {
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
        // kCGEventFlagMaskCommand and kCGHIDEventTap. Key 9 is ANSI V.
        CGEventSetFlags(down, 1 << 20);
        CGEventSetFlags(up, 1 << 20);
        CGEventPost(0, down);
        CGEventPost(0, up);
        CFRelease(down);
        CFRelease(up);
    }
    // Allow the focused application to consume the staged clipboard before
    // restoration, as with the other asynchronous key-event adapters.
    std::thread::sleep(std::time::Duration::from_millis(200));
    Ok("macos:Command-V".into())
}
