// The DOM mirrors Slint's semantics. Slint owns the labels, layout, values and actions.
export function mountAccessibility(root, perform, key) {
    const entries = new Map();
    let restore = [];
    let pageFocus = null;
    let popup = false;
    let actionFocus = null;
    let focusSerial = 0;

    function create(node) {
        const tag = node.role === "textbox" || node.role === "slider" || node.role === "checkbox"
            ? "input" : node.activate ? "button" : node.role === "text" ? "span" : "div";
        const element = document.createElement(tag);
        if (tag === "button") element.type = "button";
        if (tag === "input") element.type = node.role === "slider" ? "range" : node.role === "checkbox" ? "checkbox" : "text";
        if (node.role !== "text") element.setAttribute("role", node.role);
        const forward = (action, value = "") => {
            if (document.activeElement === element) actionFocus = element;
            return perform(node.key, action, value);
        };
        if (node.activate) element.addEventListener("click", () => forward("activate"));
        if (node.id?.startsWith("recent.open.")) {
            const openMenu = event => {
                const id = node.id.replace("recent.open.", "recent.more.");
                const menu = document.querySelector(`[data-slint-id="${CSS.escape(id)}"]`);
                if (menu) {
                    event.preventDefault();
                    menu.click();
                }
            };
            element.addEventListener("contextmenu", openMenu);
            element.addEventListener("keydown", event => {
                if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openMenu(event);
            });
        }
        if (node.id?.startsWith("sample.open.") || node.id?.startsWith("recent.open.") || node.id?.startsWith("recent.more.")) {
            element.addEventListener("focus", () => forward("focus"));
        }
        if (node.set_value) bindValue(element, node.key);
        if (node.role === "combobox") {
            element.setAttribute("aria-haspopup", "dialog");
            element.addEventListener("keydown", (event) => {
                if (event.key === "ArrowDown" && element.getAttribute("aria-expanded") !== "true") {
                    if (forward("expand")) event.preventDefault();
                }
            });
        }
        if (node.role === "tab") {
            element.addEventListener("keydown", event => {
                const tabs = [...(element.closest('[role="tablist"]')?.querySelectorAll('[role="tab"]:enabled') ?? [])];
                const index = tabs.indexOf(element);
                if (index < 0 || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                const next = event.key === "Home" ? tabs[0] : event.key === "End" ? tabs.at(-1)
                    : tabs[(index + tabs.length + (event.key === "ArrowRight" ? 1 : -1)) % tabs.length];
                event.preventDefault();
                event.stopPropagation();
                next?.focus({ preventScroll: true });
                next?.click();
            });
        }
        if (tag === "input" && element.type === "text") {
            element.addEventListener("keydown", (event) => {
                if (event.key !== "Enter") return;
                forward("focus");
                if (key("Enter")) event.preventDefault();
                if (element.isConnected) element.focus({ preventScroll: true });
            });
        }
        entries.set(node.key, element);
        return element;
    }

    function bindValue(element, key) {
        let insertion;
        if (element.type === "text") {
            // Keep the replacement when a transparent input loses its native text range.
            element.addEventListener("beforeinput", (event) => {
                insertion = undefined;
                if (event.inputType !== "insertText" || event.isComposing || !event.data) return;
                const { value, selectionStart, selectionEnd } = element;
                const text = value.slice(0, selectionStart) + event.data + value.slice(selectionEnd);
                insertion = { text, caret: selectionStart + event.data.length };
            });
        }
        element.addEventListener("input", (event) => {
            if (element.value === "" && event.inputType === "insertText" && insertion) {
                element.value = insertion.text;
                element.setSelectionRange(insertion.caret, insertion.caret);
            }
            insertion = undefined;
            perform(key, "value", element.value);
        });
    }

    function attribute(element, name, value) {
        if (value === null) {
            element.removeAttribute(name);
        } else if (element.getAttribute(name) !== String(value)) {
            element.setAttribute(name, value);
        }
    }

    function update(element, node, [parentX, parentY]) {
        attribute(element, "data-slint-id", node.id);
        attribute(element, "aria-expanded", node.expanded);
        attribute(element, "aria-description", node.description);
        attribute(element, "aria-live", node.live);
        attribute(element, "aria-atomic", node.live === null ? null : true);
        if (node.role === "text") {
            const text = node.label || node.value || "";
            if (element.textContent !== text) element.textContent = text;
        } else {
            attribute(element, "aria-label", node.label);
        }
        if (node.role === "checkbox") element.checked = node.checked === true;
        if (node.role === "slider" || node.role === "progressbar") {
            attribute(element, "aria-valuemin", node.minimum);
            attribute(element, "aria-valuemax", node.maximum);
            attribute(element, "aria-valuenow", node.value);
        }
        if (node.role === "slider") {
            attribute(element, "min", node.minimum);
            attribute(element, "max", node.maximum);
            attribute(element, "step", node.step);
        }
        const value = node.value ?? "";
        if (element.tagName === "INPUT" && element.type !== "checkbox" && element.value !== value) {
            element.value = value;
        }
        if (node.role === "button") attribute(element, "aria-pressed", node.checked);
        if (node.role === "radio") attribute(element, "aria-checked", node.checked);
        if (node.role === "tab") attribute(element, "aria-selected", node.selected);
        if (node.role === "combobox") attribute(element, "aria-valuetext", node.value);
        if (element.matches("button, input")) {
            element.disabled = !node.enabled;
        }
        const [x, y, width, height] = node.bounds;
        Object.assign(element.style, {
            left: `${x - parentX}px`, top: `${y - parentY}px`, width: `${width}px`, height: `${height}px`,
        });
    }

    function sync(parent, nodes, used, parentBounds = [0, 0]) {
        let previous = null;
        for (const node of nodes) {
            const element = entries.get(node.key) || create(node);
            used.add(node.key);
            update(element, node, parentBounds);
            const next = previous ? previous.nextElementSibling : parent.firstElementChild;
            if (element !== next) parent.insertBefore(element, next);
            previous = element;
            if (node.children.length || element.firstElementChild) sync(element, node.children, used, node.bounds);
        }
    }

    function tabbable() {
        return [...root.querySelectorAll("button:enabled, input:enabled")];
    }

    root.addEventListener("keydown", (event) => {
        if (event.defaultPrevented || event.isComposing) return;
        if (popup && event.key === "Tab") {
            const controls = tabbable();
            const extreme = event.shiftKey ? controls[0] : controls.at(-1);
            if (document.activeElement === extreme) {
                event.preventDefault();
                (event.shiftKey ? controls.at(-1) : controls[0])?.focus({ preventScroll: true });
            }
        } else if ((event.key === "Escape" && !event.repeat)
            || (popup && (event.key === "PageUp" || event.key === "PageDown"))
            || (popup && event.target.getAttribute("role") === "radio" &&
                ["Home", "End", "Enter", " "].includes(event.key))
            || (event.key.startsWith("Arrow") && event.target.getAttribute("role") === "radio")) {
            actionFocus = event.target;
            if (key(event.key)) event.preventDefault();
        }
    });

    return (snapshot) => {
        const activeElement = document.activeElement;
        const priorFocus = root.contains(activeElement) ? activeElement : actionFocus;
        actionFocus = null;
        const tree = JSON.parse(snapshot);
        const popupOpened = !popup && tree.popup;
        const popupClosed = popup && !tree.popup;
        let returnId;
        // Controls that disappear while a popup scrolls have their own focus history.
        if (popupOpened) {
            pageFocus = { id: priorFocus?.dataset.slintId, restore };
            restore = [];
        } else if (popupClosed) {
            returnId = pageFocus.id;
            restore = pageFocus.restore;
            pageFocus = null;
        }
        // A backdrop click can move DOM focus to the canvas before the popup closes.
        const returnFromCanvas = popupClosed && activeElement?.tagName === "CANVAS" && restore.length > 0;
        popup = tree.popup;
        attribute(root, "role", popup ? "dialog" : null);
        attribute(root, "aria-modal", popup ? true : null);
        attribute(root, "aria-label", popup ? tree.nodes.find(node => node.label)?.label ?? null : null);
        const used = new Set();
        sync(root, tree.nodes, used);
        for (const [key, element] of entries) {
            if (used.has(key)) continue;
            element.remove();
            entries.delete(key);
        }
        const [nextFocusSerial, focusId] = tree.focus_return;
        const requested = nextFocusSerial !== focusSerial
            ? tabbable().find(element => element.dataset.slintId === focusId)
            : null;
        if (requested) {
            requested.focus({ preventScroll: true });
            // The returning control can arrive in a later accessibility snapshot.
            if (document.activeElement === requested) focusSerial = nextFocusSerial;
        } else if (returnId || returnFromCanvas || (priorFocus && !priorFocus.isConnected)) {
            const controls = tabbable();
            const returning = controls.find(element => element.dataset.slintId
                && element.dataset.slintId === (returnId ?? restore.at(-1)));
            if (returning && !returnId) restore.pop();
            else if (!returning && !popupOpened && !popupClosed
                && priorFocus?.dataset.slintId && restore.at(-1) !== priorFocus.dataset.slintId) {
                restore.push(priorFocus.dataset.slintId);
            }
            (returning || controls[0])?.focus({ preventScroll: true });
        } else if (priorFocus && priorFocus === activeElement && document.activeElement === document.body) {
            // A scroll can reposition a retained node and drop its DOM focus.
            priorFocus.focus({ preventScroll: true });
        }
    };
}
