import { filesFromDrop, filesInFolders, loadFolders, openFolderHistory, plainFiles, saveFolders } from "./local-files.js";
import { createSourcePreviews, makePicture, release } from "./source-previews.js";
import { coversViewport, createViewer } from "./viewer.js";

const byId = (id) => document.getElementById(id);
const worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
const settings = byId("settings");
const exportSettings = byId("export-settings");
const frameList = byId("frame-list");
const sourceList = byId("source-list");
const resultList = byId("result-list");
const resultViews = byId("result-views");
const wiggleSettings = byId("wiggle-settings");
const statusLine = byId("status");
const discardDialog = byId("discard-dialog");
const sponsorDialog = byId("sponsor-dialog");
const sponsorOptOut = byId("sponsor-opt-out");
// Keep this ID stable across releases. New prompts get their own IDs.
const sponsorPromptKey = "pancake-prompt:sponsor-after-five-stacks";
const sponsorOptOutKey = `${sponsorPromptKey}:opt-out`;
const stacksPerSponsorPrompt = 5;
const frameExtension = /\.(?:jpe?g|png|tiff?|bmp|exr|dng|cr3|npy)$/i;
const fileTypes = { tiff: "image/tiff", png: "image/png", jpg: "image/jpeg", exr: "image/x-exr" };
const zoomControls = ["zoom-fit", "zoom-actual", "zoom-out", "zoom-in"];
const viewer = createViewer(byId("viewer"), moveSelection, updateControls, viewportChanged);
const sourcePreviews = createSourcePreviews(viewer, worker, byId("source-placeholder"), showError);

let sequence = 0;
let frames = [];
let results = [];
let selectedSource = null;
let selectedResult = null;
let resultPreview = null;
let selectedFrames = new Set();
let selectionAnchor = null;
let rangeBase = null;
let compare = false;
let resultView = "stack";
let effectId = 0;
let effectPending = null;
let effectAnimation = 0;
let lastEffectTime = null;
let effectTurn = 0;
let job = null;
let liveView = null;
let activeFrame = null;
let operation = null;
let ready = false;
let deviceStatus = "Preparing WebGPU";
let downloadUrl = null;
let transition = null;
let contextFrame = null;
let popup = null;
let returnFocus = null;

function working() {
    return job !== null || operation !== null;
}

function status(message) {
    if (statusLine.textContent !== message) statusLine.textContent = message;
    statusLine.title = message;
}

function showError(message) {
    byId("error").textContent = message;
    byId("error-panel").hidden = !message;
}

function updateControls() {
    const locked = working();
    const hasSources = frames.length > 0;
    const hasResult = Boolean(selectedResult) && !liveView;
    const hasImage = viewer.hasImage();
    for (const id of ["file-menu", "new", "open-files", "open-folder", "example", "stack-options", "output-format"]) {
        byId(id).disabled = locked;
    }
    for (const id of ["export", "batch-export"]) byId(id).disabled = locked || !hasResult;
    for (const id of zoomControls) byId(id).disabled = !hasImage;
    byId("output-depth").disabled = locked || !hasBitDepth(byId("output-format").value);
    byId("compare-view").disabled = !hasResult || !hasSources;
    byId("crop").disabled = locked || !hasResult || !selectedResult?.picture.cropBytes;
    byId("save-view").disabled = locked || !hasImage;
    byId("view").disabled = !hasImage || Boolean(liveView);
    resultViews.hidden = !hasResult || compare;
    byId("view").setAttribute("aria-pressed", String(hasImage && !compare));
    byId("compare-view").setAttribute("aria-pressed", String(compare));
    byId("start").disabled = locked || !ready || frames.length < 2;
    byId("job-controls").hidden = !job;
    byId("workspace").toggleAttribute("data-stacking", Boolean(job));
    byId("stack-progress").hidden = !job;
    byId("pause").disabled = job?.state !== "Running";
    byId("resume").disabled = job?.state !== "Paused";
    byId("resume").hidden = job?.state !== "Paused" && job?.state !== "Resuming";
    byId("pause").hidden = !byId("resume").hidden;
    byId("cancel").disabled = !job || job.state === "Cancelling";
    byId("cancel").hidden = !job;
    byId("select-all").disabled = locked || !hasSources;
    byId("remove-frame").disabled = locked || selectedFrames.size === 0;
    byId("previous").disabled = !hasSources;
    byId("next").disabled = !hasSources;
    byId("cropped").hidden = !hasResult || (
        selectedResult.picture.width === selectedResult.picture.baseWidth &&
        selectedResult.picture.height === selectedResult.picture.baseHeight
    );
    updateLiveControls();
}

function updateLiveControls() {
    byId("live-controls").hidden = !liveView;
    byId("hold-preview").hidden = liveView?.mode !== "follow" || !viewer.hasLive();
    byId("back-to-live").hidden = !liveView || liveView.mode === "follow";
    if (!liveView) return;
    const { mode, pinnedLabel, shown } = liveView;
    const message = mode === "inspect" ? pinnedLabel : shown && viewer.hasLive()
        ? mode === "hold" ? `Held · ${shown}` : shown
        : liveView.latest ? "Waiting for a viewer-sized image" : "Waiting for first preview";
    byId("live-caption").textContent = message;
}

function updateActiveFrame() {
    const next = frames[job?.frame] ?? null;
    if (next === activeFrame) return;
    for (const frame of [activeFrame, next]) {
        if (!frame) continue;
        const tile = frameList.querySelector(`[data-frame="${frame.id}"]`);
        if (!tile) continue;
        const working = frame === next;
        tile.dataset.active = String(working);
        tile.querySelector(".frame-activity").hidden = !working;
        tile.setAttribute("aria-label", working ? `${tile.dataset.label}, working` : tile.dataset.label);
        if (working && liveView?.mode === "follow") {
            const strip = frameList.getBoundingClientRect();
            const bounds = tile.getBoundingClientRect();
            if (bounds.left < strip.left) frameList.scrollLeft += bounds.left - strip.left;
            else if (bounds.right > strip.right) frameList.scrollLeft += bounds.right - strip.right;
        }
    }
    activeFrame = next;
}

function showLiveComposite() {
    if (liveView?.mode !== "follow" || !liveView.latest) return;
    const frame = liveView.latest;
    if (!coversViewport(frame.geometry, [frame.previewWidth, frame.previewHeight], viewer.viewport())) {
        updateLiveControls();
        return;
    }
    viewer.setLive(frame);
    viewer.setMode("live");
    liveView.shown = frame.caption ?? `Preview through frame ${frame.completed}`;
    byId("source-placeholder").hidden = true;
    updateControls();
}

function endLiveView(restore = false) {
    const previous = liveView;
    liveView = null;
    updateActiveFrame();
    viewer.setLive(null);
    if (restore && previous) {
        if (previous.previousResult) selectResult(previous.previousResult);
        else selectSource(previous.previousSource);
    }
}

function workspaceHasUnsavedResults(event) {
    event.preventDefault();
    event.returnValue = true;
}

function updateUnsavedPrompt() {
    if (results.some((entry) => !entry.saved)) window.addEventListener("beforeunload", workspaceHasUnsavedResults);
    else window.removeEventListener("beforeunload", workspaceHasUnsavedResults);
}

function makeButton(label) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = label;
    return button;
}

const thumbnails = new IntersectionObserver((entries) => {
    for (const entry of entries) {
        const frame = frames.find(({ id }) => id === Number(entry.target.dataset.frame));
        if (entry.isIntersecting && frame && !frame.thumbnailRequested) {
            frame.thumbnailRequested = true;
            worker.postMessage({ type: "thumbnail", id: frame.id, file: frame.file });
        }
    }
}, { root: frameList, rootMargin: "110px" });

function renderThumbnail(frame) {
    const tile = frameList.querySelector(`[data-frame="${frame.id}"] .frame-photo`);
    if (!tile || !frame.thumbnail) return;
    const image = new Image();
    image.alt = "";
    image.src = frame.thumbnail.url;
    image.draggable = false;
    tile.replaceChildren(image);
}

function renderSources() {
    thumbnails.disconnect();
    const strip = document.createDocumentFragment();
    const list = document.createDocumentFragment();
    for (const [index, frame] of frames.entries()) {
        const name = frame.file.name;
        const tile = document.createElement("li");
        const button = makeButton("");
        button.className = "frame-tile";
        button.dataset.frame = frame.id;
        button.title = name;
        button.dataset.label = `Frame ${index + 1}, ${name}`;
        button.setAttribute("aria-label", button.dataset.label);
        const photo = document.createElement("span");
        photo.className = "frame-photo";
        photo.textContent = "No preview";
        const number = document.createElement("span");
        number.className = "frame-number";
        number.textContent = String(index + 1).padStart(3, "0");
        button.addEventListener("pointerenter", (event) => {
            if (!liveView && event.pointerType !== "touch" && !event.buttons) {
                sourcePreviews.hover(frame === selectedSource ? null : frame);
            }
        });
        button.addEventListener("pointerleave", (event) => {
            if (event.pointerType !== "touch") sourcePreviews.leave(frame);
        });
        const activity = document.createElement("span");
        activity.className = "frame-activity";
        activity.textContent = "Working";
        activity.setAttribute("aria-hidden", "true");
        activity.hidden = true;
        number.append(activity);
        button.append(photo, number);
        tile.append(button);
        strip.append(tile);

        const item = document.createElement("li");
        const row = makeButton(name);
        row.dataset.frame = frame.id;
        row.title = name;
        item.append(row);
        list.append(item);
    }
    frameList.replaceChildren(strip);
    sourceList.replaceChildren(list);
    byId("no-frames").hidden = frames.length > 0;
    byId("frame-count").textContent = `${frames.length} ${frames.length === 1 ? "frame" : "frames"}`;
    for (const [index, button] of Array.from(frameList.querySelectorAll("button")).entries()) {
        renderThumbnail(frames[index]);
        thumbnails.observe(button);
    }
}

function renderSelections() {
    for (const list of [frameList, sourceList]) {
        for (const button of list.querySelectorAll("button")) {
            const id = Number(button.dataset.frame);
            const current = id === selectedSource?.id;
            button.setAttribute("aria-current", String(current));
            button.setAttribute("aria-pressed", String(selectedFrames.has(id)));
            if (list === frameList) button.tabIndex = current || (!selectedSource && button === list.firstElementChild?.firstElementChild) ? 0 : -1;
        }
    }
    for (const button of resultList.querySelectorAll("button")) {
        button.setAttribute("aria-pressed", String(Number(button.dataset.result) === selectedResult?.id));
    }
    byId("select-all").setAttribute("aria-pressed", String(frames.length > 0 && selectedFrames.size === frames.length));
    byId("selected-source").textContent = selectedSource?.file.name || "No source selected";
    byId("selected-source").title = selectedSource?.file.name || "";
}

function renderResults() {
    resultList.replaceChildren(...results.map((entry) => {
        const item = document.createElement("li");
        const button = makeButton(entry.method);
        button.dataset.result = entry.id;
        item.append(button);
        return item;
    }));
    byId("result-count").textContent = results.length;
    byId("results").hidden = results.length === 0;
    updateUnsavedPrompt();
}

function setSourcePreview(file) {
    sourcePreviews.select(file ?? undefined, compare);
}

function refreshResultPreview() {
    if (!selectedResult) return;
    const { picture, id: result } = selectedResult;
    const viewport = viewer.viewport();
    const renderedFor = picture.viewport ?? [picture.width, picture.height];
    if (coversViewport(picture, renderedFor, viewport)
        || (resultPreview?.result === result && coversViewport(picture, resultPreview.viewport, viewport))) return;
    resultPreview = { type: "result-preview", id: ++sequence, result, viewport };
    worker.postMessage(resultPreview);
}

function viewportChanged(viewport) {
    worker.postMessage({ type: "preview-viewport", viewport });
    sourcePreviews.resize();
    refreshResultPreview();
    if (liveView?.mode === "hold" && viewer.hasLive()) {
        viewer.setMode("live");
    } else if (liveView && liveView.mode !== "inspect" && !viewer.hasLive()) {
        viewer.setMode(selectedResult ? "result" : "source");
    }
    showLiveComposite();
    if (resultView === "depth") {
        effectId = ++sequence;
        requestResultEffect();
    }
}

function updateSourceSelection(frame, modifiers) {
    const toggle = modifiers?.ctrlKey || modifiers?.metaKey;
    if (frame && modifiers?.shiftKey) {
        // Rebuild from the original anchor so extending and contracting are reversible.
        selectionAnchor ??= { frame, include: true };
        rangeBase ??= new Set(selectedFrames);
        const first = frames.indexOf(selectionAnchor.frame);
        const last = frames.indexOf(frame);
        const range = frames.slice(Math.min(first, last), Math.max(first, last) + 1);
        selectedFrames = new Set(toggle || !selectionAnchor.include ? rangeBase : []);
        for (const { id } of range) {
            if (selectionAnchor.include) selectedFrames.add(id);
            else selectedFrames.delete(id);
        }
    } else {
        if (frame && toggle) {
            if (!selectedFrames.delete(frame.id)) selectedFrames.add(frame.id);
        } else {
            selectedFrames = new Set(frame ? [frame.id] : []);
        }
        selectionAnchor = frame ? { frame, include: selectedFrames.has(frame.id) } : null;
        rangeBase = null;
    }
}

function selectSource(frame, modifiers, inspect = true) {
    updateSourceSelection(frame, modifiers);
    if (frame && liveView && inspect) {
        liveView.mode = "inspect";
        liveView.pinnedLabel = `Pinned · ${frame.file.name}`;
    }
    selectedSource = frame;
    selectedResult = null;
    compare = false;
    setResultView("stack");
    viewer.setMode("source");
    viewer.setImage("result", null);
    byId("welcome").hidden = Boolean(frame);
    setSourcePreview(frame?.file);
    sourcePreviews.hover(null);
    const index = frames.indexOf(frame);
    sourcePreviews.prefetch(index < 0 ? [] : [frames[index + 1], frames[index - 1], frames[index + 2]]
        .filter(Boolean).slice(0, 2).map(neighbor => neighbor.file));
    renderSelections();
    updateControls();
    frameList.querySelector(`[data-frame="${frame?.id}"]`)?.scrollIntoView({ block: "nearest", inline: "nearest" });
}

function selectResult(result, inspect = true) {
    if (liveView && job && inspect) {
        liveView.mode = "inspect";
        liveView.pinnedLabel = `Viewing ${result.method} result`;
    } else if (liveView && !job) {
        endLiveView();
    }
    selectedResult = result;
    selectedSource = null;
    sourcePreviews.hover(null);
    compare = false;
    setResultView("stack");
    viewer.setMode("result");
    viewer.setImage("result", result.picture);
    refreshResultPreview();
    setSourcePreview(null);
    byId("welcome").hidden = true;
    renderSelections();
    updateControls();
}

function setCompare(enabled) {
    if (enabled && !selectedResult) return;
    sourcePreviews.hover(null);
    compare = enabled;
    setResultView("stack");
    if (selectedResult) viewer.setMode(compare ? "compare" : "result");
    setSourcePreview(compare ? selectedResult.firstFile : selectedSource?.file);
    updateControls();
}

function setResultView(mode) {
    if (resultView === "wiggle" && mode !== "wiggle") worker.postMessage({ type: "clear-result-effect" });
    resultView = mode;
    effectId = ++sequence;
    cancelAnimationFrame(effectAnimation);
    effectAnimation = 0;
    lastEffectTime = null;
    effectTurn = 0;
    viewer.setEffect(null);
    resultViews.hidden = !selectedResult || compare;
    wiggleSettings.hidden = mode !== "wiggle";
    for (const button of resultViews.querySelectorAll("[data-view]")) {
        button.setAttribute("aria-pressed", String(button.dataset.view === mode));
    }
    requestResultEffect();
}

function requestResultEffect() {
    if (effectPending !== null || effectAnimation || !selectedResult) return;
    if (resultView === "depth") {
        effectPending = effectId;
        worker.postMessage({
            type: "result-effect", id: effectId, result: selectedResult.id, mode: resultView, viewport: viewer.viewport(),
        });
    } else if (resultView === "wiggle") {
        effectAnimation = requestAnimationFrame(renderWiggle);
    }
}

function renderWiggle(now) {
    effectAnimation = 0;
    if (lastEffectTime !== null && now - lastEffectTime < 1000 / 30) {
        effectAnimation = requestAnimationFrame(renderWiggle);
        return;
    }
    const speed = byId("wiggle-speed").valueAsNumber;
    if (lastEffectTime !== null) {
        effectTurn = (effectTurn + Math.min(0.2, (now - lastEffectTime) / 1000) * speed) % 1;
    }
    lastEffectTime = now;
    effectPending = effectId;
    worker.postMessage({
        type: "result-effect", id: effectId, result: selectedResult.id, mode: resultView,
        turn: effectTurn, magnitude: byId("wiggle-magnitude").valueAsNumber / 100,
        pivot: byId("wiggle-pivot").valueAsNumber / 100,
    });
}

resultViews.addEventListener("click", (event) => {
    const mode = event.target.closest("[data-view]")?.dataset.view;
    if (mode && mode !== resultView && selectedResult && !compare) setResultView(mode);
});
for (const [control, suffix] of [["magnitude", "%"], ["speed", "×"], ["pivot", "%"]]) {
    const input = byId(`wiggle-${control}`);
    input.addEventListener("input", () => {
        const readout = `${input.value}${suffix}`;
        byId(`wiggle-${control}-value`).value = readout;
        input.setAttribute("aria-valuetext", readout);
    });
}

function moveSelection(step, modifiers) {
    if (!frames.length) return;
    const index = selectedSource ? frames.indexOf(selectedSource) + step : 0;
    selectSource(frames[Math.min(frames.length - 1, Math.max(0, index))], modifiers);
}

function prepareSources(records, current) {
    if (records.length > 16384) throw new Error("The selection has too many files.");
    const unique = new Map(current.map((frame) => [frame.key, frame]));
    for (const { file, path } of records) {
        if (!frameExtension.test(file.name)) throw new Error(`Unsupported image file: ${file.name}`);
        const key = JSON.stringify([path, file.size, file.lastModified]);
        if (!unique.has(key)) unique.set(key, { id: ++sequence, file, path, key });
    }
    if (unique.size > 4096) throw new Error("A workspace supports at most 4,096 sources.");
    return [...unique.values()].sort((left, right) => (
        left.path < right.path ? -1 : left.path > right.path ? 1 : 0
    ));
}

function applySources(next) {
    frames = next;
    renderSources();
    selectSource(frames[0] || null);
    showError("");
}

function removeSources(removed) {
    for (const frame of removed) release(frame.thumbnail);
    worker.postMessage({ type: "drop-thumbnails", ids: removed.map(({ id }) => id) });
    const dropped = new Set(removed);
    applySources(frames.filter((frame) => !dropped.has(frame)));
    for (const frame of removed) sourcePreviews.forget(frame.file);
}

function resetWorkspace(next = []) {
    sourcePreviews.reset();
    if (liveView) endLiveView();
    resultPreview = null;
    for (const frame of frames) release(frame.thumbnail);
    for (const entry of results) release(entry.picture);
    results = [];
    worker.postMessage({ type: "clear" });
    viewer.fit();
    renderResults();
    applySources(next);
    status(ready ? "Idle" : deviceStatus);
}

function requestTransition(next, replacing) {
    sourcePreviews.hover(null);
    const unsaved = results.some((entry) => !entry.saved);
    if (!unsaved && (!replacing || !frames.length)) {
        resetWorkspace(next);
        return;
    }
    transition = next;
    byId("discard-title").textContent = replacing ? "Replace the current source frames?" : "Discard unsaved results?";
    byId("discard").textContent = replacing ? "Replace" : "Discard";
    byId("save-before-new").hidden = !unsaved;
    discardDialog.showModal();
}

byId("new").addEventListener("click", () => requestTransition([], false));
byId("keep-working").addEventListener("click", () => discardDialog.close());
byId("discard").addEventListener("click", () => {
    resetWorkspace(transition);
    discardDialog.close();
});
discardDialog.addEventListener("close", () => { transition = null; });
byId("save-before-new").addEventListener("click", () => {
    const entry = results.find((result) => !result.saved);
    discardDialog.close();
    if (entry) {
        selectResult(entry);
        showPage("export", byId("new"));
    }
});

function selectFromList(event) {
    const frame = frames.find(({ id }) => id === Number(event.target.closest("[data-frame]")?.dataset.frame));
    if (frame) selectSource(frame, event);
}
for (const list of [frameList, sourceList]) {
    list.addEventListener("click", selectFromList);
    list.addEventListener("keydown", (event) => {
        if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
        event.preventDefault();
        moveSelection(["ArrowLeft", "ArrowUp"].includes(event.key) ? -1 : 1, event.shiftKey ? event : undefined);
        list.querySelector(`[data-frame="${selectedSource?.id}"]`)?.focus();
    });
    list.addEventListener("contextmenu", (event) => {
        const button = event.target.closest("[data-frame]");
        if (!button || working()) return;
        event.preventDefault();
        contextFrame = frames.find(({ id }) => id === Number(button.dataset.frame));
        openPopup(byId("source-menu"), button);
        const menu = byId("source-menu");
        const anchor = button.getBoundingClientRect();
        const x = event.clientX || anchor.left;
        const y = event.clientY || anchor.top;
        menu.style.left = `${Math.min(x, innerWidth - menu.offsetWidth - 4)}px`;
        menu.style.top = `${Math.min(y, innerHeight - menu.offsetHeight - 4)}px`;
    });
}
byId("remove-source").addEventListener("click", () => {
    closePopup(false);
    if (contextFrame && !working()) removeSources([contextFrame]);
    byId("source-panel").focus();
});
byId("select-all").addEventListener("click", () => {
    selectedFrames = new Set(selectedFrames.size === frames.length ? [] : frames.map(({ id }) => id));
    selectionAnchor = null;
    rangeBase = null;
    renderSelections();
    updateControls();
});
byId("remove-frame").addEventListener("click", () => {
    if (!working() && selectedFrames.size) removeSources(frames.filter(({ id }) => selectedFrames.has(id)));
});
byId("previous").addEventListener("click", () => moveSelection(-1));
byId("next").addEventListener("click", () => moveSelection(1));
for (const [button, panel] of [["source-panel", "sources"], ["stack-view", "inspector"]]) {
    byId(button).addEventListener("click", () => {
        byId(panel).hidden = !byId(panel).hidden;
        byId(button).setAttribute("aria-pressed", String(!byId(panel).hidden));
    });
}
resultList.addEventListener("click", (event) => {
    const result = results.find(({ id }) => id === Number(event.target.closest("[data-result]")?.dataset.result));
    if (result) selectResult(result);
});
byId("compare-view").addEventListener("click", () => setCompare(!compare));
byId("view").addEventListener("click", () => setCompare(false));
for (const [id, zoom] of [
    ["zoom-fit", viewer.fit], ["zoom-actual", viewer.zoomActual],
    ["zoom-out", () => viewer.zoomBy(1 / 1.35)], ["zoom-in", () => viewer.zoomBy(1.35)],
]) {
    byId(id).addEventListener("click", () => {
        zoom();
        byId("viewer").focus({ preventScroll: true });
    });
}

function openPopup(element, anchor) {
    closePopup(false);
    popup = { element, anchor };
    element.hidden = false;
    if (element === byId("file-panel")) anchor.setAttribute("aria-expanded", "true");
    element.querySelector("button")?.focus();
}

function closePopup(restore) {
    if (!popup) return;
    const { element, anchor } = popup;
    popup = null;
    element.hidden = true;
    if (element === byId("file-panel")) anchor.setAttribute("aria-expanded", "false");
    if (restore) anchor.focus();
}

byId("file-menu").addEventListener("click", () => {
    if (popup?.element === byId("file-panel")) closePopup(true);
    else openPopup(byId("file-panel"), byId("file-menu"));
});
document.addEventListener("pointerdown", (event) => {
    if (popup && !popup.element.contains(event.target) && !popup.anchor.contains(event.target)) closePopup(false);
});
document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || discardDialog.open || sponsorDialog.open) return;
    if (popup) closePopup(true);
    else if (returnFocus) showWorkspace();
});

function importSources(records) {
    try {
        applySources(prepareSources(records, frames));
    } catch (error) {
        showError(error.message);
    }
}

function openFiles() {
    closePopup(true);
    byId("files").click();
}
byId("open-files").addEventListener("click", openFiles);
byId("menu-open-files").addEventListener("click", openFiles);
for (const id of ["files", "folder"]) {
    byId(id).addEventListener("change", (event) => {
        const records = plainFiles(event.target.files);
        event.target.value = "";
        if (working() || !records.length) return;
        if (id === "files") importSources(records);
        else {
            const supported = records.filter(({ file, path }) => (
                frameExtension.test(file.name) && !path.split("/").some((part) => part.startsWith("."))
            ));
            if (supported.length) importSources(supported);
            else showError("The selected folder has no supported images.");
        }
    });
}

const dropTarget = byId("viewer");
dropTarget.addEventListener("dragover", (event) => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = working() ? "none" : "copy";
    if (!working()) dropTarget.classList.add("dragging");
});
dropTarget.addEventListener("dragleave", (event) => {
    if (!dropTarget.contains(event.relatedTarget)) dropTarget.classList.remove("dragging");
});
dropTarget.addEventListener("drop", async (event) => {
    event.preventDefault();
    dropTarget.classList.remove("dragging");
    if (working() || !event.dataTransfer.types.includes("Files")) return;
    const importing = { type: "import" };
    operation = importing;
    updateControls();
    try {
        const records = await filesFromDrop(event.dataTransfer, (name) => frameExtension.test(name));
        if (operation === importing && records.length) importSources(records);
    } catch (error) {
        if (operation === importing) showError(error.message);
    } finally {
        if (operation === importing) {
            operation = null;
            updateControls();
        }
    }
});

let recentFolders = [];
const folderHistory = typeof window.showDirectoryPicker === "function"
    ? openFolderHistory().then(async (database) => {
        recentFolders = await loadFolders(database);
        renderHistory();
        return database;
    }).catch(() => null)
    : Promise.resolve(null);

function renderHistory() {
    byId("recent-folders").replaceChildren(...recentFolders.map((handle) => {
        const button = makeButton(handle.name);
        button.addEventListener("click", () => openFolder(handle));
        return button;
    }));
    byId("clear-recent").hidden = recentFolders.length === 0;
    byId("no-recent").hidden = recentFolders.length > 0;
}

async function rememberFolder(handle) {
    const database = await folderHistory;
    if (!database) return;
    const same = await Promise.all(recentFolders.map((entry) => entry.isSameEntry(handle)));
    recentFolders = [handle, ...recentFolders.filter((_, index) => !same[index])].slice(0, 5);
    await saveFolders(database, recentFolders);
    renderHistory();
}

async function openFolder(recent) {
    if (working()) return;
    closePopup(true);
    if (typeof window.showDirectoryPicker !== "function") {
        byId("folder").click();
        return;
    }
    operation = { type: "import" };
    updateControls();
    try {
        // A recent handle may require permission again after a browser restart.
        const handle = recent || await window.showDirectoryPicker({ id: "pancake-sources", mode: "read" });
        if (recent && await handle.requestPermission({ mode: "read" }) !== "granted") {
            throw new Error("Permission to read this folder was declined.");
        }
        const records = await filesInFolders([handle], (name) => frameExtension.test(name));
        if (!records.length) throw new Error("The selected folder has no supported images.");
        if (recent) requestTransition(prepareSources(records, []), true);
        else applySources(prepareSources(records, frames));
        await rememberFolder(handle);
    } catch (error) {
        if (error.name !== "AbortError") showError(error.message);
    } finally {
        operation = null;
        updateControls();
    }
}
byId("open-folder").addEventListener("click", () => openFolder());
byId("clear-recent").addEventListener("click", async () => {
    try {
        const database = await folderHistory;
        if (database) await saveFolders(database, []);
        recentFolders = [];
        renderHistory();
        byId("open-folder").focus();
    } catch (error) {
        showError(error.message);
    }
});
byId("example").addEventListener("click", async () => {
    if (working()) return;
    closePopup(true);
    operation = { type: "import" };
    updateControls();
    try {
        const files = await Promise.all(["focus-far.png", "focus-near.png"].map(async (name) => {
            const response = await fetch(new URL(`./examples/${name}`, import.meta.url));
            if (!response.ok) throw new Error("Could not open the sample frames.");
            return { file: new File([await response.blob()], name, { type: "image/png", lastModified: 0 }), path: name };
        }));
        importSources(files);
    } catch (error) {
        showError(error.message);
    } finally {
        operation = null;
        updateControls();
    }
});

function updateAdvanced() {
    const method = settings.elements.method.value;
    byId("advanced-options").hidden = !byId("advanced").checked;
    byId("kernel-field").hidden = method === "exposure_fusion";
    byId("pyramid-field").hidden = !["laplacian", "hybrid", "exposure_fusion"].includes(method);
    byId("scale-field").hidden = !["laplacian", "hybrid"].includes(method);
    for (const input of byId("advanced-options").querySelectorAll("input")) {
        input.disabled = byId("advanced-options").hidden || input.parentElement.hidden;
    }
}
settings.addEventListener("change", updateAdvanced);
updateAdvanced();

function jobStatus(state, progress = {}) {
    job.state = state;
    for (const field of ["stage", "completed", "total", "frame", "slab"]) {
        if (Object.hasOwn(progress, field)) job[field] = progress[field];
    }
    const label = {
        Pausing: "Pausing…", Paused: "Paused", Resuming: "Resuming…",
        Cancelling: "Stopping…", Finalizing: "Finalizing stack…",
    }[state] ?? progress.label ?? "Preparing stack…";
    status(label);
    const bar = byId("frames-blended");
    bar.max = job.total;
    bar.value = job.completed;
    const group = job.slab ? ` · Group ${job.slab[0]} of ${job.slab[1]}` : "";
    byId("blend-count").textContent = `${job.completed} of ${job.total} blended${group}`;
    updateActiveFrame();
    updateControls();
}

settings.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!ready || working() || frames.length < 2) return;
    const options = Object.fromEntries(new FormData(settings));
    // Keep chosen values when the inspector hides a method-specific field.
    for (const name of ["kernel_size", "pyramid_levels", "scale_factor"]) {
        const value = settings.elements[name].valueAsNumber;
        if (Number.isFinite(value)) options[name] = value;
    }
    options.auto_crop = settings.elements.auto_crop.checked;
    showError("");
    if (liveView?.result) selectResult(liveView.result);
    else if (liveView) endLiveView();
    sourcePreviews.hover(null);
    if (compare) setCompare(false);
    else setResultView("stack");
    liveView = {
        mode: "follow", latest: null, shown: "", result: null,
        previousSource: selectedSource, previousResult: selectedResult,
    };
    job = {
        id: ++sequence, firstFile: frames[0].file,
        method: settings.elements.method.selectedOptions[0].textContent,
        completed: 0, total: frames.length, stage: "Prepare",
    };
    jobStatus("Running");
    worker.postMessage({ type: "stack", id: job.id, settings: options, files: frames.map(({ file }) => file) });
});

byId("hold-preview").addEventListener("click", () => {
    if (liveView?.mode !== "follow" || !liveView.shown) return;
    liveView.mode = "hold";
    updateLiveControls();
    byId("back-to-live").focus();
});
byId("back-to-live").addEventListener("click", () => {
    if (!liveView) return;
    if (liveView.result) {
        selectResult(liveView.result);
    } else {
        liveView.mode = "follow";
        if (liveView.latest) showLiveComposite();
        else if (liveView.previousResult) selectResult(liveView.previousResult, false);
        else if (liveView.previousSource) selectSource(liveView.previousSource, undefined, false);
        updateLiveControls();
    }
    byId(byId("hold-preview").hidden ? "viewer" : "hold-preview").focus();
});
for (const [id, type, state] of [
    ["pause", "pause", "Pausing"], ["resume", "resume", "Resuming"], ["cancel", "cancel", "Cancelling"],
]) {
    byId(id).addEventListener("click", () => {
        if (!job) return;
        jobStatus(state);
        worker.postMessage({ type, id: job.id });
    });
}

function hasBitDepth(format) {
    return format === "tiff" || format === "png";
}

function updateExportFormat(source) {
    const format = source === "page" ? exportSettings.elements.format.value : byId("output-format").value;
    const depth = source === "page" ? exportSettings.elements.depth.value : byId("output-depth").value;
    byId("output-format").value = exportSettings.elements.format.value = format;
    byId("output-depth").value = exportSettings.elements.depth.value = depth;
    exportSettings.elements.depth.disabled = !hasBitDepth(format);
    updateControls();
}

for (const id of ["output-format", "output-depth"]) {
    byId(id).addEventListener("change", () => updateExportFormat("inspector"));
}
exportSettings.addEventListener("change", () => updateExportFormat("page"));

const pages = ["export", "preferences", "about"];
function showPage(page, anchor) {
    closePopup(false);
    sourcePreviews.hover(null);
    returnFocus = anchor;
    byId("workspace").hidden = true;
    for (const name of pages) byId(`${name}-page`).hidden = name !== page;
    byId(`${page}-page`).querySelector("input, select, button")?.focus();
}
function showWorkspace() {
    for (const name of pages) byId(`${name}-page`).hidden = true;
    byId("workspace").hidden = false;
    returnFocus?.focus({ preventScroll: true });
    returnFocus = null;
}
for (const page of pages) {
    byId(page).addEventListener("click", () => showPage(page, byId(page)));
}
for (const id of ["close-export", "preferences-done", "about-done"]) {
    byId(id).addEventListener("click", showWorkspace);
}

function startOperation(type, details, message) {
    if (working() || !selectedResult) return;
    showError("");
    operation = { id: ++sequence, type, result: selectedResult };
    status(message);
    updateControls();
    worker.postMessage({ type, id: operation.id, result: selectedResult.id, ...details });
}
exportSettings.addEventListener("submit", (event) => {
    event.preventDefault();
    const extension = exportSettings.elements.format.value;
    const depth = hasBitDepth(extension) ? exportSettings.elements.depth.value : "8";
    showWorkspace();
    startOperation("export", { extension, depth }, "Encoding result…");
});
byId("batch-export").addEventListener("click", () => startOperation("batch", {}, "Encoding batch…"));
byId("crop").addEventListener("click", () => startOperation("crop", {}, "Cropping result…"));

function download(blob, name) {
    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
    downloadUrl = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = downloadUrl;
    link.download = name;
    document.body.append(link);
    link.click();
    link.remove();
    status(`Exported ${name}.`);
}

byId("save-view").addEventListener("click", async () => {
    if (working()) return;
    operation = { type: "viewport" };
    updateControls();
    try {
        download(await viewer.saveView(), "Viewport.png");
    } catch (error) {
        showError(error.message);
    } finally {
        operation = null;
        updateControls();
    }
});
byId("dismiss").addEventListener("click", () => showError(""));

function saveSponsorOptOut(event) {
    if (!sponsorOptOut.checked) return;
    try {
        localStorage.setItem(sponsorOptOutKey, "true");
    } catch {
        event.preventDefault();
        byId("sponsor-error").hidden = false;
    }
}

sponsorDialog.addEventListener("submit", saveSponsorOptOut);
sponsorDialog.addEventListener("cancel", saveSponsorOptOut);
byId("sponsor-link").addEventListener("click", (event) => {
    saveSponsorOptOut(event);
    if (!event.defaultPrevented) sponsorDialog.close();
});
window.addEventListener("pagehide", (event) => {
    if (sponsorDialog.open) {
        saveSponsorOptOut(event);
        sponsorDialog.close();
    }
});

function recordSponsorCompletion() {
    try {
        if (localStorage.getItem(sponsorOptOutKey) !== null) return;
        const previous = Number(localStorage.getItem(sponsorPromptKey));
        const completed = Number.isInteger(previous) && previous >= 0 ? previous + 1 : 1;
        const due = completed >= stacksPerSponsorPrompt;
        localStorage.setItem(sponsorPromptKey, String(due ? 0 : completed));
        if (due && localStorage.getItem(sponsorOptOutKey) === null) {
            closePopup(false);
            sponsorOptOut.checked = false;
            byId("sponsor-error").hidden = true;
            sponsorDialog.showModal();
        }
    } catch { /* Skip the request when browser storage is unavailable. */ }
}

function completeJob(data) {
    const entry = {
        id: job.id, method: job.method, firstFile: job.firstFile, saved: false,
        picture: makePicture(data, "Stacked result"),
    };
    results.push(entry);
    job = null;
    updateActiveFrame();
    renderResults();
    if (liveView && liveView.mode !== "follow") {
        // A deliberate hold or source inspection survives completion.
        liveView.result = entry;
        updateControls();
    } else {
        selectResult(entry);
    }
    status("Stack complete");
    if (navigator.locks) {
        // Serialize completion counts among tabs sharing this browser profile.
        navigator.locks.request(sponsorPromptKey, recordSponsorCompletion).catch(() => {});
    } else {
        recordSponsorCompletion();
    }
}

function completeOperation(data) {
    const entry = operation.result;
    operation = null;
    if (data.type === "cropped") {
        resultPreview = null;
        const previous = entry.picture;
        entry.picture = makePicture(data, "Stacked result");
        entry.saved = false;
        updateUnsavedPrompt();
        if (selectedResult === entry) selectResult(entry);
        release(previous);
        status("Cropped");
    } else if (data.type === "operation-error") {
        status("Action failed");
        showError(data.message);
    } else {
        const batch = data.type === "batch";
        const extension = data.extension;
        download(batch ? data.blob : new Blob([data.bytes], { type: fileTypes[extension] }),
            batch ? "Pancake Stacker.zip" : `Pancake Stacker.${extension === "tiff" ? "tif" : extension}`);
        entry.saved = true;
        updateUnsavedPrompt();
    }
    updateControls();
}

function setDevice(state, message) {
    const device = byId("device");
    device.dataset.state = state;
    device.textContent = deviceStatus = message;
    ready = state === "ready";
}

worker.addEventListener("message", ({ data }) => {
    const { type, id, message } = data;
    switch (type) {
        case "version":
            byId("version").textContent = data.version;
            break;
        case "ready":
            setDevice("ready", "WebGPU");
            byId("device").title = `Maximum device buffer ${Math.floor(data.maxBufferBytes / 1048576)} MiB`;
            if (!working()) status("Idle");
            updateControls();
            break;
        case "unavailable":
            setDevice("unavailable", "WebGPU unavailable");
            status(deviceStatus);
            showError(message);
            updateControls();
            break;
        case "thumbnail": {
            const frame = frames.find((entry) => entry.id === id);
            if (frame) {
                release(frame.thumbnail);
                frame.thumbnail = { ...makePicture(data, frame.file.name), file: frame.file };
                renderThumbnail(frame);
            }
            break;
        }
        case "preview":
        case "preview-error":
            void sourcePreviews.receive(data);
            break;
        case "result-preview":
        case "result-preview-error": {
            if (resultPreview?.id !== id) break;
            const { result } = resultPreview;
            resultPreview = null;
            if (selectedResult?.id !== result) break;
            if (type === "result-preview-error") {
                showError(message);
                break;
            }
            const previous = selectedResult.picture;
            selectedResult.picture = makePicture(data, "Stacked result");
            viewer.setImage("result", selectedResult.picture);
            release(previous);
            break;
        }
        case "progress":
            if (job?.id === id) {
                let state = data.state ?? job.state;
                if (data.stopRequested || job.state === "Cancelling") state = "Cancelling";
                else if (data.stage === "Publish" || ["Completed", "Failed", "Idle"].includes(state)) state = "Finalizing";
                else if (job.state === "Pausing" && state === "Running") state = "Pausing";
                else if (job.state === "Resuming" && state === "Paused") state = "Resuming";
                jobStatus(state, data);
            }
            break;
        case "live-preview":
            if (job?.id === id && liveView) {
                worker.postMessage({ type: "live-preview-received", id });
                if (data.completed <= (liveView.latest?.completed ?? 0)) break;
                liveView.latest = data;
                showLiveComposite();
            }
            break;
        case "control-error":
            if (job?.id === id) {
                jobStatus(data.state);
                showError(message);
            }
            break;
        case "paused":
        case "resumed":
            if (job?.id === id && job.state !== "Cancelling") jobStatus(type === "paused" ? "Paused" : "Running", data);
            break;
        case "result":
            if (job?.id === id) completeJob(data);
            break;
        case "result-effect":
            if (id === effectPending) {
                effectPending = null;
                if (id !== effectId) {
                    requestResultEffect();
                } else {
                    try {
                        viewer.setEffect(data, resultView === "depth" ? "Predicted depth map" : "Depth-based wiggle");
                        if (resultView === "wiggle") requestResultEffect();
                    } catch (error) {
                        setResultView("stack");
                        showError(error.message);
                    }
                }
            }
            break;
        case "result-effect-error":
            if (id === effectPending) {
                effectPending = null;
                if (id === effectId) {
                    setResultView("stack");
                    showError(message);
                } else {
                    requestResultEffect();
                }
            }
            break;
        case "cancelled":
        case "stack-error":
            if (job?.id === id) {
                job = null;
                endLiveView(true);
                status(type === "cancelled" ? "Stack cancelled" : "Stack failed");
                if (type === "stack-error") showError(message);
                updateControls();
            }
            break;
        case "cropped":
        case "export":
        case "batch":
        case "operation-error":
            if (operation?.id === id) completeOperation(data);
            break;
    }
});
worker.addEventListener("error", (event) => {
    setDevice("unavailable", "Worker unavailable");
    operation = null;
    job = null;
    endLiveView(true);
    effectPending = null;
    setResultView("stack");
    status(deviceStatus);
    showError(event.message || "The browser worker could not start.");
    updateControls();
});

const glyphPaths = {
    folder: "M2 6 V20 H22 V8 H11 L8 5 H3 Z",
    list: "M2 4 H22 V20 H2 Z M9 4 V20 M12 8 H19 M12 12 H19 M12 16 H19",
    stack: "M2 7 L12 2 L22 7 L12 12 Z M2 12 L12 17 L22 12 M2 17 L12 22 L22 17",
    compare: "M2 4 H22 V20 H2 Z M12 4 V20",
    export: "M11 4 H3 V21 H20 V12 M12 13 L22 3 M15 3 H22 V10",
    crop: "M6 2 V18 H22 M2 6 H18 V22",
};
for (const button of document.querySelectorAll("[data-icon]")) {
    const icon = document.createElement("canvas");
    icon.width = icon.height = 48;
    icon.className = "glyph";
    icon.setAttribute("aria-hidden", "true");
    button.prepend(icon);
}

const theme = byId("theme");
const accent = byId("accent");
function luminance(channels) {
    const [red, green, blue] = channels.map((channel) => {
        const value = channel / 255;
        return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

function applyTheme(preference, hex) {
    const root = document.documentElement;
    root.dataset.theme = preference;
    theme.value = preference;
    const light = preference === "light";
    const channels = hex.slice(1).match(/../g).map((value) => Number.parseInt(value, 16));
    const background = luminance(light ? [233, 233, 233] : [52, 52, 52]);
    const destination = light ? 0 : 255;
    for (let step = 0; step <= 255; step++) {
        const blended = channels.map((channel) => Math.round((channel * (255 - step) + destination * step) / 255));
        const fill = luminance(blended);
        const contrast = (Math.max(background, fill) + 0.05) / (Math.min(background, fill) + 0.05);
        if (contrast < 4.5) continue;
        root.style.setProperty("--accent", `rgb(${blended.join(", ")})`);
        root.style.setProperty("--on-accent", fill >= 0.17913 ? "#000" : "#fff");
        break;
    }
    for (const icon of document.querySelectorAll(".glyph")) {
        const context = icon.getContext("2d", { willReadFrequently: true });
        if (!context) continue;
        context.setTransform(2, 0, 0, 2, 0, 0);
        context.clearRect(0, 0, 24, 24);
        context.strokeStyle = light ? "#343434" : "#dedede";
        context.lineWidth = 1.8;
        context.stroke(new Path2D(glyphPaths[icon.parentElement.dataset.icon]));
    }
}

function getPreference(key, expression, fallback) {
    try {
        const saved = localStorage.getItem(key);
        if (expression.test(saved || "")) return saved;
    } catch { /* Browser storage may be disabled. */ }
    return fallback;
}

let chosenAccent = getPreference("pancake-accent", /^#[\da-f]{6}$/i, "#ffffff");
accent.value = chosenAccent;
applyTheme(getPreference("pancake-theme", /^(light|dark)$/, "dark"), chosenAccent);
function saveTheme() {
    applyTheme(theme.value, chosenAccent);
    try {
        localStorage.setItem("pancake-accent", chosenAccent);
        localStorage.setItem("pancake-theme", theme.value);
    } catch { /* The current workspace still keeps the choices. */ }
}
theme.addEventListener("change", saveTheme);
byId("accent-form").addEventListener("submit", (event) => {
    event.preventDefault();
    const value = accent.value.trim().toLowerCase();
    const valid = /^#[\da-f]{6}$/.test(value);
    byId("accent-error").hidden = valid;
    if (!valid) {
        byId("accent-error").textContent = "Enter an accent as #RRGGBB.";
        return;
    }
    accent.value = chosenAccent = value;
    saveTheme();
});

worker.postMessage({ type: "preview-viewport", viewport: viewer.viewport() });
updateControls();
