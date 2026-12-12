//! Adapt native window key events to the shared workspace shortcuts.

use pancake_workspace::shortcuts::{self, Modifiers};
use slint::winit_030::{
    EventResult, WinitWindowAccessor as _,
    winit::{
        event::{ElementState, WindowEvent},
        keyboard::{Key, ModifiersState, NamedKey},
    },
};
use slint::{ComponentHandle as _, Window};
use slint_interpreter::ComponentInstance;

/// Use Slint's single Winit event hook for shortcuts and other platform input.
pub fn install(
    owner: &ComponentInstance,
    mut forward: impl FnMut(&Window, &WindowEvent) -> EventResult + 'static,
) {
    let weak = owner.as_weak();
    let mut modifiers = ModifiersState::empty();
    owner.window().on_winit_window_event(move |window, event| {
        match event {
            WindowEvent::ModifiersChanged(state) => modifiers = state.state(),
            WindowEvent::Focused(true) => {
                if let Some(owner) = weak.upgrade() {
                    let _refreshed = owner.invoke("refresh-recents", &[]);
                }
            }
            WindowEvent::Focused(false) => modifiers = ModifiersState::empty(),
            WindowEvent::KeyboardInput {
                event: key,
                is_synthetic: false,
                ..
            } if key.state == ElementState::Pressed => {
                let name = match &key.logical_key {
                    Key::Character(text) => text.as_str(),
                    Key::Named(NamedKey::Enter) => "Enter",
                    Key::Named(NamedKey::Escape) => "Escape",
                    _ => return forward(window, event),
                };
                if let Some(owner) = weak.upgrade()
                    && shortcuts::pressed(
                        &owner,
                        name,
                        shared_modifiers(modifiers),
                        key.repeat,
                        None,
                    )
                {
                    return EventResult::PreventDefault;
                }
            }
            _ => {}
        }
        forward(window, event)
    });
}

/// Translate actual modifier positions before Slint applies its Apple key mapping.
fn shared_modifiers(state: ModifiersState) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::CONTROL, state.control_key());
    modifiers.set(Modifiers::META, state.super_key());
    modifiers.set(Modifiers::ALT, state.alt_key());
    modifiers.set(Modifiers::SHIFT, state.shift_key());
    modifiers
}
