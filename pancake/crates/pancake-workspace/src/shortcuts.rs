//! Match and describe shortcuts for both frontends from one catalog.

use std::error::Error;

use i_slint_core::window::{PopupWindow, WindowInner, WindowKind};
use keyboard_types::{Key, KeyState, NamedKey, ShortcutMatcher};
use slint::{ComponentHandle as _, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

pub use keyboard_types::Modifiers;

/// Popups that participate in keyboard and assistive navigation.
pub(crate) fn interactive_popups(
    popups: &[PopupWindow],
) -> impl DoubleEndedIterator<Item = &PopupWindow> {
    popups
        .iter()
        .filter(|popup| !matches!(popup.window_kind, WindowKind::ToolTip))
}

/// Where a binding can run. Focused controls own keys outside these scopes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    /// Open Preferences from any workspace page.
    OpenPreferences,
    /// Open the shortcut reference outside text editing.
    ShortcutHelp,
    /// Close Preferences when it is the topmost surface.
    ClosePreferences,
    /// Invoke a command on the active workspace page.
    Workspace,
    /// Undo a confirmed recipe restore in the active Stack tab.
    StackHistory,
    /// Save or navigate history in the active Retouch document.
    Retouch,
    /// Save the active project, including when a workspace field has focus.
    SaveProject,
    /// Close the active project tab, including when a workspace field has focus.
    CloseProject,
    /// Request closure of the desktop window through its unsaved-work checks.
    #[cfg(not(target_family = "wasm"))]
    CloseWindow,
    /// Respond while the image viewer has keyboard focus.
    Viewer,
}

/// Modifiers expressed independently of the platform's primary key.
#[derive(Clone, Copy, Debug)]
enum Chord {
    /// A key with no required modifiers.
    Plain,
    /// Command on Apple platforms, Control elsewhere.
    Primary,
    /// The primary modifier together with Shift.
    PrimaryShift,
}

/// Logical input, with characters matched independently of ASCII case.
#[derive(Clone, Copy, Debug)]
enum Trigger {
    /// A typed character on the current keyboard layout.
    Character(char),
    /// A named key from the UI Events vocabulary.
    Named(NamedKey),
}

/// One action and the logical keys that invoke it.
#[derive(Debug)]
struct Shortcut {
    /// Slint action or viewer operation name.
    action: &'static str,
    /// Human-readable command in the Preferences reference.
    label: &'static str,
    /// Where the action is available.
    scope: Scope,
    /// Required modifiers for every alternative key.
    chord: Chord,
    /// Equivalent keys, in display order.
    keys: &'static [Trigger],
}

impl Shortcut {
    /// Declare a binding and its reference row together.
    const fn new(
        action: &'static str,
        label: &'static str,
        scope: Scope,
        chord: Chord,
        keys: &'static [Trigger],
    ) -> Self {
        Self {
            action,
            label,
            scope,
            chord,
            keys,
        }
    }

    /// Register every alternative with the standard shortcut matcher.
    fn register(
        &'static self,
        matcher: ShortcutMatcher<Option<&'static Self>>,
        primary: Modifiers,
    ) -> ShortcutMatcher<Option<&'static Self>> {
        let modifiers = match self.chord {
            Chord::Plain => Modifiers::empty(),
            Chord::Primary => primary,
            Chord::PrimaryShift => primary | Modifiers::SHIFT,
        };
        self.keys.iter().fold(matcher, |matcher, trigger| {
            let action = || Some(self);
            match trigger {
                Trigger::Character(character) => matcher.shortcut(modifiers, *character, action),
                Trigger::Named(key) => matcher.shortcut(modifiers, Key::Named(*key), action),
            }
        })
    }

    /// Format the same keys that are registered for matching.
    fn keys_label(&self) -> String {
        let primary = if i_slint_core::is_apple_platform() {
            "Cmd+"
        } else {
            "Ctrl+"
        };
        let prefix = match self.chord {
            Chord::Plain => "",
            Chord::Primary | Chord::PrimaryShift => primary,
        };
        let shift = if matches!(self.chord, Chord::PrimaryShift) {
            "Shift+"
        } else {
            ""
        };
        let keys = self
            .keys
            .iter()
            .copied()
            .map(Trigger::label)
            .collect::<Vec<_>>()
            .join(" / ");
        format!("{prefix}{shift}{keys}")
    }

    /// Project a reference row into the shared Slint view.
    fn help_row(&self) -> Value {
        Struct::from_iter([
            ("action".to_owned(), SharedString::from(self.action).into()),
            ("label".to_owned(), SharedString::from(self.label).into()),
            (
                "keys".to_owned(),
                SharedString::from(self.keys_label()).into(),
            ),
        ])
        .into()
    }
}

impl Trigger {
    /// Name common non-printing keys in the keyboard reference.
    fn label(self) -> String {
        match self {
            Self::Character(character) => character.to_ascii_uppercase().to_string(),
            Self::Named(NamedKey::Escape) => "Esc".to_owned(),
            Self::Named(NamedKey::ArrowLeft) => "←".to_owned(),
            Self::Named(NamedKey::ArrowRight) => "→".to_owned(),
            Self::Named(key) => key.to_string(),
        }
    }
}

/// Command bindings, ordered as they appear in Preferences.
const SHORTCUTS: &[Shortcut] = {
    use Chord::{Plain, Primary, PrimaryShift};
    use Scope::{
        ClosePreferences, CloseProject, OpenPreferences, ShortcutHelp, StackHistory, Viewer,
        Workspace,
    };
    use Trigger::{Character, Named};

    &[
        Shortcut::new(
            "open-images",
            "Open files",
            Workspace,
            Primary,
            &[Character('o')],
        ),
        Shortcut::new(
            "start-stack",
            "Start stack",
            Workspace,
            Primary,
            &[Named(NamedKey::Enter)],
        ),
        Shortcut::new(
            "undo-stack-settings",
            "Undo a Retouch edit or restored stack settings",
            StackHistory,
            Primary,
            &[Character('z')],
        ),
        Shortcut::new(
            "redo-retouch",
            "Redo Retouch edit",
            Scope::Retouch,
            PrimaryShift,
            &[Character('z')],
        ),
        Shortcut::new(
            "save-project",
            "Save project",
            Scope::SaveProject,
            Primary,
            &[Character('s')],
        ),
        Shortcut::new(
            "open-export-options",
            "Export result",
            Workspace,
            PrimaryShift,
            &[Character('e')],
        ),
        Shortcut::new(
            "close-project-tab",
            "Close project tab",
            CloseProject,
            Primary,
            &[Character('w')],
        ),
        #[cfg(not(target_family = "wasm"))]
        Shortcut::new(
            "close-request",
            "Close window",
            Scope::CloseWindow,
            PrimaryShift,
            &[Character('w')],
        ),
        Shortcut::new(
            "open-preferences",
            "Open Preferences",
            OpenPreferences,
            Primary,
            &[Character(',')],
        ),
        Shortcut::new(
            "open-shortcut-help",
            "Show keyboard shortcuts",
            ShortcutHelp,
            Plain,
            &[Character('?')],
        ),
        Shortcut::new(
            "close-preferences",
            "Close Preferences",
            ClosePreferences,
            Plain,
            &[Named(NamedKey::Escape)],
        ),
        Shortcut::new(
            "previous-source",
            "Previous source",
            Viewer,
            Plain,
            &[Named(NamedKey::ArrowLeft)],
        ),
        Shortcut::new(
            "next-source",
            "Next source",
            Viewer,
            Plain,
            &[Named(NamedKey::ArrowRight)],
        ),
        Shortcut::new("fit", "Fit image", Viewer, Plain, &[Character('0')]),
        Shortcut::new(
            "actual",
            "Actual pixels (1:1)",
            Viewer,
            Plain,
            &[Character('1')],
        ),
        Shortcut::new(
            "zoom-in",
            "Zoom in",
            Viewer,
            Plain,
            &[Character('+'), Character('=')],
        ),
        Shortcut::new("zoom-out", "Zoom out", Viewer, Plain, &[Character('-')]),
    ]
};

/// Install the reference and the matcher used by the focused Slint viewer.
/// # Errors
/// Returns an error if the shared view is missing a shortcut binding.
pub(super) fn connect(window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
    for (property, viewer) in [
        ("workspace-shortcut-help", false),
        ("viewer-shortcut-help", true),
    ] {
        let rows: Vec<_> = SHORTCUTS
            .iter()
            // Browsers can reserve the tab close chord before it reaches the workspace.
            .filter(|shortcut| !cfg!(target_family = "wasm") || shortcut.scope != Scope::CloseProject)
            .filter(|shortcut| (shortcut.scope == Scope::Viewer) == viewer)
            .map(Shortcut::help_row)
            .collect();
        window.set_property(property, ModelRc::new(VecModel::from(rows)).into())?;
    }
    window.set_global_callback("ShortcutBindings", "description", description)?;
    window.set_global_callback("ShortcutBindings", "viewer-action", viewer_action)?;
    Ok(())
}

/// Expose the visible binding on the corresponding accessible command.
fn description(args: &[Value]) -> Value {
    let [Value::String(action)] = args else {
        return SharedString::default().into();
    };
    SHORTCUTS
        .iter()
        .find(|shortcut| shortcut.action == action.as_str())
        .map_or_else(SharedString::default, |shortcut| {
            shortcut.keys_label().into()
        })
        .into()
}

/// Dispatch a window key press, keeping edits and popups in their own scope.
/// When the host supplies no editing state, use the Slint text input focus.
#[must_use]
pub fn pressed(
    window: &ComponentInstance,
    key: &str,
    modifiers: Modifiers,
    repeat: bool,
    editing: Option<bool>,
) -> bool {
    let Some(shortcut) = match_press(key, modifiers) else {
        return false;
    };
    let inner = WindowInner::from_pub(window.window());
    let popup_count = interactive_popups(&inner.active_popups()).count();
    if shortcut.scope == Scope::ClosePreferences
        && popup_count == 0
        && !repeat
        && window
            .invoke("dismiss-view-preview", &[])
            .ok()
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false)
    {
        return true;
    }
    let preferences_active = popup_count == 1
        && matches!(
            window.get_property("preferences-open"),
            Ok(Value::Bool(true))
        );
    let can_open_preferences = popup_count == 0 || preferences_active;
    let is_editing = || editing.unwrap_or_else(|| inner.text_input_focused());
    let workspace_active = || {
        popup_count == 0
            && matches!(
                window.get_property("workspace-shortcuts-active"),
                Ok(Value::Bool(true))
            )
    };
    let retouch = || {
        workspace_active()
            && matches!(window.get_property("retouch-active"), Ok(Value::Bool(true)))
            && matches!(window.get_property("retouch-ready"), Ok(Value::Bool(true)))
    };
    let available = match shortcut.scope {
        Scope::OpenPreferences => can_open_preferences,
        Scope::ShortcutHelp => can_open_preferences && !is_editing(),
        Scope::ClosePreferences => preferences_active,
        Scope::Workspace => workspace_active() && !is_editing(),
        Scope::StackHistory => {
            (retouch()
                && !is_editing()
                && matches!(window.get_property("retouch-undo"), Ok(Value::Bool(true))))
                || (workspace_active()
                    && !is_editing()
                    && matches!(window.get_property("can-undo-stack"), Ok(Value::Bool(true))))
        }
        Scope::Retouch => retouch() && !is_editing(),
        Scope::SaveProject | Scope::CloseProject => workspace_active(),
        #[cfg(not(target_family = "wasm"))]
        Scope::CloseWindow => true,
        Scope::Viewer => false,
    };
    if !available || repeat {
        return available;
    }
    let invoked = window.invoke(shortcut.action, &[]).is_ok();
    if invoked && shortcut.scope == Scope::ShortcutHelp {
        // The scroll runs in Slint's change handler, which needs a frame even in idle Settings.
        window.window().request_redraw();
    }
    invoked
}

/// Resolve a key delivered to the image viewer's own focus scope.
fn viewer_action(args: &[Value]) -> Value {
    let [Value::String(key), Value::Bool(shift)] = args else {
        return SharedString::default().into();
    };
    let modifiers = if *shift {
        Modifiers::SHIFT
    } else {
        Modifiers::empty()
    };
    let action = match_press(key.as_str(), modifiers)
        .filter(|shortcut| shortcut.scope == Scope::Viewer)
        .map_or("", |shortcut| shortcut.action);
    SharedString::from(action).into()
}

/// Test the catalog's exact modifiers and logical keys.
fn match_press(key: &str, mut modifiers: Modifiers) -> Option<&'static Shortcut> {
    // Match these logical characters whether Shift was needed to type them.
    if matches!(key, "+" | "?") {
        modifiers.remove(Modifiers::SHIFT);
    }
    let key = key.parse().ok()?;
    let primary = if i_slint_core::is_apple_platform() {
        Modifiers::META
    } else {
        Modifiers::CONTROL
    };
    SHORTCUTS
        .iter()
        .fold(
            ShortcutMatcher::new(KeyState::Down, key, modifiers),
            |matcher, shortcut| shortcut.register(matcher, primary),
        )
        .otherwise(|| None)
        .flatten()
}
