//! App-wide shortcuts shared by the native and browser event adapters.

use i_slint_core::window::WindowInner;
use keyboard_types::{Key, KeyState, NamedKey, ShortcutMatcher};
use slint::ComponentHandle as _;
use slint_interpreter::{ComponentInstance, Value};

pub use keyboard_types::Modifiers;

/// Describe the Preferences shortcut for assistive technology.
pub(super) fn preferences_description() -> &'static str {
    if i_slint_core::is_apple_platform() {
        "Command+Comma"
    } else {
        "Control+Comma"
    }
}

/// Dispatch a logical key press and report whether the workspace consumed it.
/// The active popup gets first use of Escape unless it is Preferences itself.
#[must_use]
pub fn pressed(window: &ComponentInstance, key: &str, modifiers: Modifiers, repeat: bool) -> bool {
    let Ok(key) = key.parse() else {
        return false;
    };
    let primary = if i_slint_core::is_apple_platform() {
        Modifiers::META
    } else {
        Modifiers::CONTROL
    };
    let popup_count = WindowInner::from_pub(window.window()).active_popups().len();
    let preferences_active = popup_count == 1
        && matches!(
            window.get_property("preferences-open"),
            Ok(Value::Bool(true))
        );
    let action = ShortcutMatcher::new(KeyState::Down, key, modifiers)
        .optional_shortcut(popup_count == 0 || preferences_active, primary, ',', || {
            Some("open-preferences")
        })
        .optional_shortcut(
            preferences_active,
            Modifiers::empty(),
            Key::Named(NamedKey::Escape),
            || Some("close-preferences"),
        )
        .otherwise(|| None)
        .flatten();
    action.is_some_and(|action| repeat || window.invoke(action, &[]).is_ok())
}
