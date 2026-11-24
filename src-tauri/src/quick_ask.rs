//! Quick ask: a shortcut that opens a small box over any app, to message someone on the team. The box is the app's
//! own page in a second window (`?window=quick-ask`), and sends as a conversation does. Settings > General turns it on.

use crate::log::log;
use std::sync::atomic::{AtomicI32, Ordering};
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// ⌘⇧I on a Mac. Elsewhere Alt+Shift+I, because Ctrl+Shift+I opens the developer tools in every browser and in apps
/// built on one, and Ctrl+Alt is AltGr on many keyboards, which types letters. Settings shows it (`QUICK_ASK_KEYS`).
#[cfg(target_os = "macos")]
const SHORTCUT: &str = "Cmd+Shift+I";
#[cfg(not(target_os = "macos"))]
const SHORTCUT: &str = "Alt+Shift+I";

/// The box's window.
pub const WINDOW: &str = "quick-ask";

fn shortcut() -> Shortcut {
    SHORTCUT.parse().expect("SHORTCUT is a valid shortcut")
}

/// Listens for the shortcut once `apply` registers it.
pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _, event| {
            if event.state() == ShortcutState::Pressed {
                toggle(app);
            }
        })
        .build()
}

/// Holds the shortcut while quick ask is on, and gives it back to other apps while it is off. Another app holding
/// it already is logged, not an error: the setting stays as you set it.
pub fn apply(app: &AppHandle, on: bool) {
    let keys = app.global_shortcut();
    let held = keys.is_registered(shortcut());
    let done = match (on, held) {
        (true, false) => keys.register(shortcut()),
        (false, true) => keys.unregister(shortcut()),
        _ => Ok(()),
    };
    if let Err(e) = done {
        log!("could not {} the quick ask shortcut {SHORTCUT}: {e}", if on { "take" } else { "free" });
    }
    if !on {
        put_away(app, Left::ClickedAway);
    }
}

/// Opens the box in front of whatever you are using, or hides it when it is already in front. It is made the first
/// time and kept after, hidden, so a draft you left survives.
fn toggle(app: &AppHandle) {
    let w = match app.get_webview_window(WINDOW) {
        Some(w) => w,
        None => {
            let made = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App("index.html?window=quick-ask".into()))
                .title("Quick ask")
                .inner_size(560.0, 120.0)
                .resizable(false)
                .decorations(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .visible_on_all_workspaces(true)
                .center()
                .visible(false)
                .build();
            match made {
                Ok(w) => w,
                Err(e) => return log!("could not open the quick ask box: {e}"),
            }
        }
    };
    if w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false) {
        put_away(app, Left::Done);
    } else {
        OPENED_OVER.store(front::other_app().unwrap_or(0), Ordering::Relaxed);
        let _ = w.center();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// The app the box was last opened over, as its process id; 0 when that was OmegaStar itself.
static OPENED_OVER: AtomicI32 = AtomicI32::new(0);

/// How the box came to be put away.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Left {
    /// You finished with it: Esc, the shortcut again, or the message went.
    Done,
    /// You clicked something else or turned quick ask off, so the keyboard is already where you want it.
    ClickedAway,
}

/// The app that gets the keyboard back as the box goes, if any: the one it was opened over, once you are done with
/// it. Hiding the box alone leaves OmegaStar in front on a Mac. Not after a click away, which chose for itself.
fn goes_back_to(left: Left, opened_over: i32) -> Option<i32> {
    (left == Left::Done && opened_over != 0).then_some(opened_over)
}

/// Every way the box goes: hides it and, when it was opened over another app, puts that app back in front.
pub fn put_away(app: &AppHandle, left: Left) {
    let Some(w) = app.get_webview_window(WINDOW).filter(|w| w.is_visible().unwrap_or(false)) else { return };
    let _ = w.hide();
    if let Some(pid) = goes_back_to(left, OPENED_OVER.load(Ordering::Relaxed)) {
        front::activate(pid);
    }
}

/// Which app is in front, and putting one there. Only a Mac needs it: Windows and Linux give the keyboard back to
/// the window underneath by themselves when the box hides.
#[cfg(target_os = "macos")]
mod front {
    use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};

    /// The app in front, as its process id, unless it is OmegaStar.
    pub fn other_app() -> Option<i32> {
        let pid = NSWorkspace::sharedWorkspace().frontmostApplication()?.processIdentifier();
        (pid.cast_unsigned() != std::process::id()).then_some(pid)
    }

    pub fn activate(pid: i32) {
        if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
            app.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }
}
#[cfg(not(target_os = "macos"))]
mod front {
    pub fn other_app() -> Option<i32> {
        None
    }
    pub fn activate(_pid: i32) {}
}

/// The box asks to go: Esc, or its message was sent.
#[tauri::command]
pub fn hide_quick_ask(app: AppHandle) {
    put_away(&app, Left::Done);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortcut_parses() {
        let s = shortcut();
        assert_eq!(s.key, tauri_plugin_global_shortcut::Code::KeyI);
        assert!(s.mods.contains(tauri_plugin_global_shortcut::Modifiers::SHIFT));
    }

    #[test]
    fn only_a_box_you_finished_with_puts_the_app_it_was_opened_over_back_in_front() {
        assert_eq!(goes_back_to(Left::Done, 412), Some(412));
        assert_eq!(goes_back_to(Left::Done, 0), None, "opened over OmegaStar: it stays in front");
        assert_eq!(goes_back_to(Left::ClickedAway, 412), None, "a click chose where the keyboard goes");
    }
}
