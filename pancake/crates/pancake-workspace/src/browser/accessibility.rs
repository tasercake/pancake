//! Project the rendered Slint tree into browser semantics and route its actions back.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::pin::Pin;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Duration;

use i_slint_core::accessibility::{
    AccessibilityAction, AccessibleStringProperty as Property, SupportedAccessibilityAction,
    accessible_descendents,
};
use i_slint_core::input::FocusReason;
use i_slint_core::item_tree::{ItemTreeRc, ItemTreeRef, ItemWeak};
use i_slint_core::items::{AccessibleRole, ItemRc};
use i_slint_core::properties::PropertyTracker;
use i_slint_core::window::WindowInner;
use js_sys::Function;
use serde::Serialize;
use slint::{
    ComponentHandle, GraphicsAPI, RenderingState, SetRenderingNotifierError, Timer, Window,
};
use slint_interpreter::ComponentInstance;
use wasm_bindgen::JsValue;

use crate::shortcuts::interactive_popups;

/// Identity of a live item inside its owning Slint component.
type ItemKey = (NonNull<u8>, u32, Option<String>);

/// Stable accessibility IDs and weak actions for the current visible tree.
#[derive(Default)]
struct Items {
    /// The next ID is monotone across catalog and popup replacements.
    next: u32,
    /// Map renderer items to their browser accessibility IDs.
    current: HashMap<ItemKey, (u32, ItemWeak)>,
}

/// The accessible node exported to the document. Geometry comes from the actual Slint layout.
#[derive(Serialize)]
struct Node {
    /// Stable identity while the Slint item lives.
    key: u32,
    /// The ID declared on the workspace item, when supplied.
    id: Option<String>,
    /// Browser accessibility role.
    role: &'static str,
    /// Accessible name.
    label: Option<String>,
    /// Additional information exposed by the item.
    description: Option<String>,
    /// Current control value or the displayed text.
    value: Option<String>,
    /// An optional interactive state.
    checked: Option<bool>,
    /// Selected item state for tabs.
    selected: Option<bool>,
    /// Whether the corresponding Slint action is enabled.
    enabled: bool,
    /// Expanded state for a popup control.
    expanded: Option<bool>,
    /// Bounds for numeric controls.
    minimum: Option<String>,
    /// Maximum value for numeric controls.
    maximum: Option<String>,
    /// Step size for keyboard changes to numeric controls.
    step: Option<String>,
    /// Live region priority.
    live: Option<String>,
    /// Window-space origin and dimensions in logical pixels.
    bounds: [f32; 4],
    /// An item which supports direct activation.
    activate: bool,
    /// An item that accepts an edited value.
    set_value: bool,
    /// Semantic children, with layout-only nodes flattened by Slint.
    children: Vec<Self>,
}

/// The active accessibility scope. A rendered popup temporarily owns keyboard navigation.
#[derive(Serialize)]
struct Snapshot {
    /// Whether an interactive popup owns navigation.
    popup: bool,
    /// The popup's controls or the controls in the visible workspace page.
    nodes: Vec<Node>,
    /// Explicit focus return after an in-place workspace view closes.
    focus_return: (i32, String),
}

/// Update accessibility after changes to real Slint bindings, coalesced per render.
pub(super) struct Bridge {
    /// Watches the properties and layout read during the last tree traversal.
    tracker: Pin<Box<PropertyTracker<true>>>,
    /// Current items available for native action dispatch.
    items: RefCell<Items>,
    /// Browser DOM adapter callback.
    publish: Function,
    /// The render callback has scheduled a delivery to the browser.
    pending: Cell<bool>,
    /// The startup callback for the first frame the host is ready to reveal.
    frame_ready: Cell<Option<Function>>,
}

impl Bridge {
    /// Install an event-driven projection. Defer delivery until the renderer releases its borrows.
    /// # Errors
    /// Returns a renderer that cannot observe presentation.
    pub(super) fn attach(
        window: &ComponentInstance,
        publish: Function,
    ) -> Result<Rc<Self>, SetRenderingNotifierError> {
        let bridge = Rc::new(Self {
            tracker: Box::pin(PropertyTracker::default()),
            items: RefCell::default(),
            publish,
            pending: Cell::new(false),
            frame_ready: Cell::new(None),
        });
        let weak_view = window.as_weak();
        let weak_bridge = Rc::downgrade(&bridge);
        window
            .window()
            .set_rendering_notifier(move |state, _: &GraphicsAPI<'_>| {
                if !matches!(state, RenderingState::AfterRendering) {
                    return;
                }
                if let Some(access) = weak_bridge.upgrade() {
                    let publish = access.tracker.is_dirty() && !access.pending.replace(true);
                    let frame_ready = access.frame_ready.take();
                    if publish || frame_ready.is_some() {
                        let weak_view = weak_view.clone();
                        Timer::single_shot(Duration::ZERO, move || {
                            if publish {
                                access.pending.set(false);
                                if let Some(view) = weak_view.upgrade() {
                                    access.refresh(&view);
                                }
                            }
                            if let Some(notify) = frame_ready {
                                let _notification = notify.call0(&JsValue::UNDEFINED);
                            }
                        });
                    }
                }
            })?;
        Ok(bridge)
    }

    /// Deliver a one-shot callback after the next rendered frame.
    pub(super) fn notify_after_frame(&self, notify: Function) {
        self.frame_ready.set(Some(notify));
    }

    /// Read a fresh accessibility tree only when Slint signals a relevant change.
    fn refresh(&self, view: &ComponentInstance) {
        if let Some(tree) = self.tracker.as_ref().evaluate_if_dirty(|| {
            let inner = WindowInner::from_pub(view.window());
            let _generation = inner.popups_generation();
            let mut items = self.items.borrow_mut();
            let popup_component = interactive_popups(&inner.active_popups())
                .next_back()
                .map(|popup| popup.component.clone());
            let popup = popup_component.is_some();
            let roots = popup_component.map_or_else(
                || {
                    inner
                        .try_component()
                        .map(ItemRc::new_root)
                        .into_iter()
                        .collect()
                },
                |component| vec![ItemRc::new_root(component)],
            );
            let mut current = HashMap::new();
            let nodes = roots
                .iter()
                .flat_map(accessible_descendents)
                .filter_map(|item| items.node(&item, &mut current))
                .collect::<Vec<_>>();
            items.current = current;
            let serial: i32 =
                crate::presentation::value(view, "focus-return-serial").unwrap_or_default();
            let id: slint::SharedString =
                crate::presentation::value(view, "focus-return-id").unwrap_or_default();
            Snapshot {
                popup,
                nodes,
                focus_return: (serial, id.to_string()),
            }
        }) && let Ok(json) = serde_json::to_string(&tree)
        {
            let _delivered = self
                .publish
                .call1(&JsValue::NULL, &JsValue::from_str(&json));
        }
    }

    /// Resolve an action against the same item that supplied the accessible label and state.
    pub(super) fn action(&self, view: &Window, key: u32, action: &str, value: &str) -> bool {
        let item = self
            .items
            .borrow()
            .current
            .iter()
            .find(|(_, (id, _))| *id == key)
            .and_then(|((_, _, identity), (_, item))| {
                let item = item.upgrade()?;
                (property(&item, Property::Id) == *identity).then_some(item)
            });
        let Some(item) = item else {
            return false;
        };
        if !item.is_visible() || flag(&item, Property::Enabled) == Some(false) {
            return false;
        }
        let supported = item.supported_accessibility_actions();
        match action {
            "activate" if supported.contains(SupportedAccessibilityAction::Default) => {
                item.accessible_action(&AccessibilityAction::Default);
            }
            "expand" if supported.contains(SupportedAccessibilityAction::Expand) => {
                item.accessible_action(&AccessibilityAction::Expand);
            }
            "value" if supported.contains(SupportedAccessibilityAction::SetValue) => {
                item.accessible_action(&AccessibilityAction::SetValue(value.into()));
            }
            "focus" => {
                WindowInner::from_pub(view).set_focus_item(&item, true, FocusReason::TabNavigation);
            }
            _ => return false,
        }
        true
    }
}

impl Items {
    /// Preserve accessible identity across updates without retaining removed Slint controls.
    fn node(
        &mut self,
        item: &ItemRc,
        current: &mut HashMap<ItemKey, (u32, ItemWeak)>,
    ) -> Option<Node> {
        if !item.is_visible() {
            return None;
        }
        let tree = item.item_tree();
        let id = property(item, Property::Id);
        let identity = (
            ItemTreeRef::as_ptr(ItemTreeRc::borrow(tree)),
            item.index(),
            id.clone(),
        );
        let key = if let Some((key, known)) = self.current.get(&identity)
            && known.upgrade().is_some()
        {
            *key
        } else {
            self.next = self.next.checked_add(1)?;
            self.next
        };
        let _previous = current.insert(identity, (key, item.downgrade()));
        let geometry = item.geometry();
        let origin = item.map_to_native_window(geometry.origin);
        let size = geometry.size;
        let supported = item.supported_accessibility_actions();
        Some(Node {
            key,
            id,
            role: role(item.accessible_role()),
            label: property(item, Property::Label),
            description: property(item, Property::Description),
            value: property(item, Property::Value),
            checked: flag(item, Property::Checkable)
                .filter(|checked| *checked)
                .and_then(|_| flag(item, Property::Checked)),
            selected: flag(item, Property::ItemSelected),
            enabled: flag(item, Property::Enabled) != Some(false),
            expanded: flag(item, Property::Expandable)
                .filter(|expanded| *expanded)
                .and_then(|_| flag(item, Property::Expanded)),
            minimum: property(item, Property::ValueMinimum),
            maximum: property(item, Property::ValueMaximum),
            step: property(item, Property::ValueStep),
            live: property(item, Property::LiveRegion),
            bounds: [origin.x, origin.y, size.width, size.height],
            activate: supported.contains(SupportedAccessibilityAction::Default),
            set_value: supported.contains(SupportedAccessibilityAction::SetValue),
            children: accessible_descendents(item)
                .filter_map(|child| self.node(&child, current))
                .collect(),
        })
    }
}

/// Read an authored property, including the role's inherited defaults.
fn property(item: &ItemRc, field: Property) -> Option<String> {
    item.accessible_string_property(field)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
}

/// The Slint accessibility API represents booleans as strings as well as labels.
fn flag(item: &ItemRc, field: Property) -> Option<bool> {
    item.accessible_string_property(field)?.parse().ok()
}

/// Names of browser roles for the Slint controls used in the shared workspace.
const fn role(role: AccessibleRole) -> &'static str {
    match role {
        AccessibleRole::Button => "button",
        AccessibleRole::Checkbox => "checkbox",
        AccessibleRole::Combobox => "combobox",
        AccessibleRole::Image => "img",
        AccessibleRole::List => "list",
        AccessibleRole::ListItem => "listitem",
        AccessibleRole::Slider => "slider",
        AccessibleRole::Spinbox => "spinbutton",
        AccessibleRole::Text => "text",
        AccessibleRole::ProgressIndicator => "progressbar",
        AccessibleRole::TextInput => "textbox",
        AccessibleRole::RadioButton => "radio",
        AccessibleRole::RadioGroup => "radiogroup",
        AccessibleRole::Tab => "tab",
        AccessibleRole::TabList => "tablist",
        _ => "group",
    }
}
