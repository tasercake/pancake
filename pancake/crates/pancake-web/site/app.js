import { filesFromDrop, filesInFolders, loadFolders, openFolderHistory, plainFiles, saveFolders } from "./local-files.js";
import { createSourcePreviews, makePicture, release } from "./source-previews.js";
import { coversViewport, createViewer, validLivePreview } from "./viewer.js";
import contract from "./workspace.json" with { type: "json" };
import initUi, {
    SourceSelection, accent as normalizeAccent, accent_colors,
    actions, confirmation, elapsed_label, follow_start, integer, live_action, neighboring_sources, source_step,
    sponsor_next, thumbnail_band,
} from "./ui.js";

const byId = (id) => document.getElementById(id);
await initUi().catch(error => {
    byId("status").textContent = "Could not load the workspace.";
    throw error;
});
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
const sponsorPromptKey = `pancake-prompt:${contract.sponsor.id}`;
const sponsorOptOutKey = `${sponsorPromptKey}:opt-out`;
const formats = new Map(contract.formats.map(format => [format.id, format]));
const zoomControls = ["zoom-fit", "zoom-actual", "zoom-out", "zoom-in"];
const viewer = createViewer(byId("viewer"), moveSelection, updateControls, viewportChanged);
const sourcePreviews = createSourcePreviews(viewer, worker, byId("source-placeholder"), showError);
const selection = new SourceSelection();

let sequence = 0;
let frames = [];
let results = [];
let selectedSource = null;
let selectedResult = null;
let resultPreview = null;
let thumbnailFrames = new Set();
const stripPresses = new Set();
let compare = false;
let comparePending = false;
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
let sourceOrder = null;
let ready = false;
let deviceStatus = "Preparing WebGPU";
let sponsorAvailable = false;
let downloadUrl = null;
let transition = null;
let contextFrame = null;
let popup = null;
let returnFocus = null;

function initializeWorkspace() {
    function choices(select, values, initial) {
        select.replaceChildren(...values.map(({ id, label }) => new Option(label, id)));
        select.value = initial;
    }
    for (const element of document.querySelectorAll("[data-label]")) {
        element.textContent = contract.labels[element.dataset.label];
    }
    for (const [name, extent] of Object.entries(contract.layout)) {
        document.documentElement.style.setProperty(`--${name.replaceAll("_", "-")}`, `${extent}px`);
    }
    const defaults = contract.defaults;
    choices(settings.elements.method, contract.methods, defaults.method);
    choices(settings.elements.alignment, contract.alignments, defaults.alignment);
    settings.elements.auto_crop.checked = defaults.auto_crop;
    for (const { id, label, default: value } of contract.parameters) {
        const input = settings.elements[id];
        input.parentElement.querySelector("span").textContent = label;
        input.value = value;
    }
    choices(byId("output-format"), contract.formats, defaults.format);
    choices(exportSettings.elements.format, contract.formats, defaults.format);
    byId("output-depth").value = exportSettings.elements.depth.value = String(defaults.depth);
    byId("files").accept = contract.source_extensions.map(extension => `.${extension}`).join(",");
    for (const [element, text] of [
        ["sponsor-title", contract.sponsor.title],
        ["sponsor-opt-out-label", contract.sponsor.opt_out], ["sponsor-later", contract.sponsor.later],
        ["sponsor-link-label", contract.sponsor.action],
    ]) {
        byId(element).textContent = text;
    }
    byId("sponsor-copy").replaceChildren(...contract.sponsor.message.split("\n\n").map(text => {
        const paragraph = document.createElement("p");
        paragraph.textContent = text;
        return paragraph;
    }));
    byId("sponsor-link").href = contract.sponsor.url;
    byId("sponsor-heart").setAttribute("d", contract.icons.heart);
    const rules = contract.viewer;
    Object.assign(byId("wiggle-magnitude"), { max: rules.wiggle_magnitude_max, value: rules.wiggle_magnitude });
    Object.assign(byId("wiggle-speed"), {
        min: rules.wiggle_speed_min, max: rules.wiggle_speed_max, step: rules.wiggle_speed_step, value: rules.wiggle_speed,
    });
    Object.assign(byId("wiggle-pivot"), { max: rules.wiggle_pivot_max, value: rules.wiggle_pivot });
}
initializeWorkspace();

function working() {
    return job !== null || operation !== null;
}

function status(message) {
    if (statusLine.textContent !== message) statusLine.textContent = message;
    statusLine.title = message;
}

function showError(message, details = "", canRetry = false) {
    byId("error").textContent = message;
    byId("error-details").textContent = details;
    byId("error-diagnostics").open = false;
    byId("error-diagnostics").hidden = !details;
    byId("retry-device").hidden = !canRetry;
    byId("error-panel").hidden = !message;
}

function updateControls() {
    const hasSources = frames.length > 0;
    const hasImage = viewer.hasImage();
    const controls = actions(
        frames.length, selection.count(), Boolean(selectedResult), working(), Boolean(liveView),
    );
    for (const id of ["file-menu", "new", "open-files", "menu-open-files", "open-folder", "example"]) {
        byId(id).disabled = !controls.edit;
    }
    for (const field of ["method", "alignment", "auto_crop"]) {
        settings.elements[field].disabled = !controls.edit;
    }
    byId("export").disabled = !controls.export;
    for (const id of zoomControls) byId(id).disabled = !hasImage || (id !== "zoom-fit" && viewer.fitOnly());
    byId("output-depth").disabled = !hasBitDepth(byId("output-format").value);
    byId("compare-view").disabled = !controls.compare || comparePending;
    resultViews.hidden = !controls.result_views || compare;
    byId("compare-view").setAttribute("aria-pressed", String(compare));
    byId("start").disabled = !controls.start || !ready;
    byId("start").classList.toggle("primary", !liveView?.result);
    byId("sponsor-notice").hidden = !sponsorAvailable || working() || Boolean(liveView?.result);
    byId("job-controls").hidden = !job;
    byId("workspace").toggleAttribute("data-stacking", Boolean(job));
    byId("stack-progress").hidden = !job;
    byId("elapsed-time").hidden = !job;
    byId("pause").disabled = !job?.snapshot?.can_pause;
    byId("resume").disabled = !job?.snapshot?.can_resume;
    byId("resume").hidden = !job?.snapshot?.can_resume;
    byId("pause").hidden = !byId("resume").hidden;
    byId("cancel").disabled = !job?.snapshot?.can_cancel;
    byId("cancel").hidden = !job;
    byId("select-all").disabled = !controls.select_all;
    byId("remove-frame").disabled = !controls.remove;
    byId("previous").disabled = !hasSources;
    byId("next").disabled = !hasSources;
    byId("cropped").hidden = !controls.result_views || (
        selectedResult.picture.width === selectedResult.picture.baseWidth &&
        selectedResult.picture.height === selectedResult.picture.baseHeight
    );
    controls.free();
    updateLiveControls();
}

function updateLiveControls() {
    byId("live-controls").hidden = !liveView && frames.length === 0 && !selectedResult;
    const action = liveView ? live_action(liveView.mode, viewer.hasLive(), Boolean(liveView.result)) : "wait";
    byId("hold-preview").hidden = action !== "hold";
    const back = byId("back-to-live");
    back.hidden = action !== "follow" && action !== "finish";
    back.textContent = action === "finish" ? contract.labels.show_finished_stack : contract.labels.back_to_live;
    back.classList.toggle("primary", action === "finish");
    const caption = byId("live-caption");
    let message;
    if (liveView) {
        const { mode, pinnedLabel, shown } = liveView;
        message = mode === "inspect" ? pinnedLabel : mode === "hold"
            ? `Held · ${shown}` : viewer.hasLive() ? shown : contract.labels.waiting_preview;
        if (viewer.fitOnly()) message += ` · ${contract.labels.fit_only}`;
    } else {
        message = selectedSource ? `Source · ${selectedSource.file.name}`
            : selectedResult ? `${selectedResult.method} stack` : "";
    }
    caption.textContent = message;
    caption.title = message;
}

function tileFor(frame) {
    return frame && frameList.querySelector(`[data-frame="${frame.id}"]`);
}

function revealTile(tile) {
    if (!tile) return;
    const strip = frameList.getBoundingClientRect();
    const bounds = tile.getBoundingClientRect();
    if (bounds.left < strip.left) frameList.scrollLeft += bounds.left - strip.left;
    else if (bounds.right > strip.right) frameList.scrollLeft += bounds.right - strip.right;
}

function filmstripExtent() {
    const stride = contract.layout.filmstrip_tile_width + 2 * contract.layout.filmstrip_half_gap;
    return { stride, visible: Math.ceil(frameList.clientWidth / stride) + 1 };
}

function workingStart(visible) {
    return follow_start(frames.indexOf(activeFrame), visible);
}

function followWorkingFrame() {
    if (!activeFrame || liveView?.mode !== "follow" || stripPresses.size || frameList.matches(":hover")) return;
    const { visible } = filmstripExtent();
    const first = workingStart(visible);
    const target = frames.indexOf(activeFrame);
    const ready = frames.slice(first, target + 1).every(frame => frame.thumbnail || frame.thumbnailFailed);
    if (ready) revealTile(tileFor(activeFrame));
}

function updateActiveFrame() {
    const snapshot = job?.snapshot;
    const next = snapshot?.state === "Running" ? frames[snapshot.frame] ?? null : null;
    const readout = byId("working-source");
    readout.hidden = !next;
    if (next === activeFrame) return;
    if (next) {
        const label = `Frame ${snapshot.frame + 1} · ${next.file.name}`;
        readout.textContent = label;
        readout.title = label;
    }
    for (const frame of [activeFrame, next]) {
        const tile = tileFor(frame);
        if (!tile) continue;
        const working = frame === next;
        tile.dataset.active = String(working);
        tile.querySelector(".frame-activity").hidden = !working;
        tile.setAttribute("aria-label", working ? `${tile.dataset.label}, working` : tile.dataset.label);
    }
    activeFrame = next;
    syncThumbnailBand();
    followWorkingFrame();
}

function showLiveComposite() {
    if (liveView?.mode !== "follow" || !liveView.latest) return;
    const frame = liveView.latest;
    if (!validLivePreview(frame.geometry, frame.previewWidth, frame.previewHeight)) {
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

function syncThumbnailBand() {
    if (!frameList.clientWidth) return;
    const { stride, visible } = filmstripExtent();
    const first = Math.floor(frameList.scrollLeft / stride);
    const [start, end] = thumbnail_band(first, frames.length, visible);
    const next = new Set(frames.slice(start, end));
    if (activeFrame) {
        const [workingFirst, workingEnd] = thumbnail_band(workingStart(visible), frames.length, visible);
        for (const frame of frames.slice(workingFirst, workingEnd)) next.add(frame);
    }
    const dropped = [];
    for (const frame of thumbnailFrames) {
        if (next.has(frame)) continue;
        dropped.push(frame.id);
        release(frame.thumbnail);
        frame.thumbnail = null;
        frame.thumbnailFailed = false;
        renderThumbnail(frame);
    }
    if (dropped.length) worker.postMessage({ type: "drop-thumbnails", ids: dropped });
    for (const frame of next) {
        if (!thumbnailFrames.has(frame)) worker.postMessage({ type: "thumbnail", id: frame.id, file: frame.file });
    }
    thumbnailFrames = next;
}

frameList.addEventListener("scroll", syncThumbnailBand, { passive: true });
new ResizeObserver(syncThumbnailBand).observe(frameList);
frameList.addEventListener("pointerleave", followWorkingFrame);
frameList.addEventListener("pointerdown", event => stripPresses.add(event.pointerId));
for (const type of ["pointerup", "pointercancel"]) {
    window.addEventListener(type, event => stripPresses.delete(event.pointerId));
}

function renderThumbnail(frame) {
    const tile = frameList.querySelector(`[data-frame="${frame.id}"] .frame-photo`);
    if (!tile) return;
    if (!frame.thumbnail) {
        tile.textContent = frame.thumbnailFailed ? contract.labels.no_preview : contract.labels.loading_thumbnail;
        return;
    }
    const image = new Image();
    image.alt = "";
    image.src = frame.thumbnail.url;
    image.draggable = false;
    tile.replaceChildren(image);
}

function renderSources() {
    const strip = document.createDocumentFragment();
    const list = document.createDocumentFragment();
    for (const [index, frame] of frames.entries()) {
        const name = frame.file.name;
        const tile = document.createElement("li");
        const button = makeButton("");
        button.className = "frame-tile";
        button.dataset.frame = frame.id;
        button.dataset.ordinal = index;
        button.title = name;
        button.dataset.label = `Frame ${index + 1}, ${name}`;
        button.setAttribute("aria-label", button.dataset.label);
        const photo = document.createElement("span");
        photo.className = "frame-photo";
        photo.textContent = contract.labels.loading_thumbnail;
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
        row.dataset.ordinal = index;
        row.title = name;
        item.append(row);
        list.append(item);
    }
    frameList.replaceChildren(strip);
    sourceList.replaceChildren(list);
    byId("no-frames").hidden = frames.length > 0;
    byId("frame-count").textContent = `${frames.length} ${frames.length === 1 ? "frame" : "frames"}`;
}

function renderSelections() {
    for (const list of [frameList, sourceList]) {
        for (const button of list.querySelectorAll("button")) {
            const id = Number(button.dataset.frame);
            const current = id === selectedSource?.id;
            button.setAttribute("aria-current", String(current));
            button.setAttribute("aria-pressed", String(selection.contains(Number(button.dataset.ordinal))));
            if (list === frameList) button.tabIndex = current || (!selectedSource && button === list.firstElementChild?.firstElementChild) ? 0 : -1;
        }
    }
    for (const button of resultList.querySelectorAll("button")) {
        button.setAttribute("aria-pressed", String(Number(button.dataset.result) === selectedResult?.id));
    }
    byId("select-all").setAttribute("aria-pressed", String(frames.length > 0 && selection.count() === frames.length));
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

function selectSource(frame, modifiers, inspect = true) {
    const index = frames.indexOf(frame);
    if (index >= 0) selection.activate(index, Boolean(modifiers?.shiftKey), Boolean(modifiers?.ctrlKey || modifiers?.metaKey));
    if (frame && liveView && inspect) {
        liveView.mode = "inspect";
        liveView.pinnedLabel = `Pinned · ${frame.file.name}`;
    }
    selectedSource = frame;
    selectedResult = null;
    compare = false;
    comparePending = false;
    setResultView("stack");
    viewer.setMode("source");
    viewer.setImage("result", null);
    byId("welcome").hidden = Boolean(frame);
    setSourcePreview(frame?.file);
    sourcePreviews.hover(null);
    sourcePreviews.prefetch(index < 0 ? [] : Array.from(neighboring_sources(index, frames.length), neighbor => frames[neighbor].file));
    renderSelections();
    updateControls();
    revealTile(tileFor(frame));
}

function selectResult(result, inspect = true) {
    if (liveView && job && inspect) {
        liveView.mode = "inspect";
        liveView.pinnedLabel = contract.labels.viewing_retained;
    } else if (liveView && !job) {
        endLiveView();
    }
    selectedResult = result;
    selectedSource = null;
    sourcePreviews.hover(null);
    compare = false;
    comparePending = false;
    setResultView("stack");
    viewer.setMode("result");
    viewer.setImage("result", result.picture);
    refreshResultPreview();
    setSourcePreview(null);
    sourcePreviews.prefetch([]);
    byId("welcome").hidden = true;
    renderSelections();
    updateControls();
}

function setCompare(enabled) {
    if (enabled && selectedResult && !comparePending) {
        const result = selectedResult;
        comparePending = true;
        sourcePreviews.hover(null);
        sourcePreviews.select(result.firstFile, true, (error) => {
            if (!comparePending || selectedResult !== result) return;
            comparePending = false;
            if (error) {
                setSourcePreview(null);
                showError(error);
            } else {
                compare = true;
                setResultView("stack");
                viewer.setMode("compare");
            }
            updateControls();
        });
    } else if (!enabled && (compare || comparePending)) {
        compare = false;
        comparePending = false;
        setSourcePreview(null);
        viewer.setMode("result");
        resultViews.hidden = false;
    }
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
        button.disabled = button.dataset.view !== "stack" && !selectedResult?.picture.depthBytes;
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
    } else if (resultView === "wiggle" && !liveView) {
        effectAnimation = requestAnimationFrame(renderWiggle);
    }
}

function renderWiggle(now) {
    effectAnimation = 0;
    if (lastEffectTime !== null && now - lastEffectTime < contract.viewer.wiggle_interval_ms) {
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
    const publishValue = () => {
        const readout = `${input.value}${suffix}`;
        byId(`wiggle-${control}-value`).value = readout;
        input.setAttribute("aria-valuetext", readout);
    };
    publishValue();
    input.addEventListener("input", publishValue);
}

function moveSelection(step, modifiers) {
    const index = source_step(frames.indexOf(selectedSource), step, frames.length);
    if (index !== undefined) selectSource(frames[index], modifiers);
}

function prepareSources(records, current) {
    if (records.length > contract.import_limit) throw new Error("The selection has too many files.");
    const accepted = [...current];
    const files = new Set(current.map(({ file }) => file));
    const known = new Set(current.map(({ identity }) => identity));
    for (const { file, path, handle, identity } of records) {
        if (!supportedFile(file.name)) throw new Error(`Unsupported image file: ${file.name}`);
        if (files.has(file) || (identity && known.has(identity))) continue;
        files.add(file);
        if (identity) known.add(identity);
        accepted.push({ id: ++sequence, file, handle, identity, path });
    }
    if (accepted.length > contract.source_limit) {
        throw new Error(`A workspace supports at most ${contract.source_limit} sources.`);
    }
    return orderedSources(accepted);
}

function orderedSources(sources) {
    if (sources.length < 2) return Promise.resolve(sources);
    const id = ++sequence;
    return new Promise((resolve, reject) => {
        worker.postMessage({ type: "order-sources", id, paths: sources.map(({ path }) => path) });
        sourceOrder = { id, sources, resolve, reject };
    });
}

async function editSources(edit) {
    if (working()) return;
    const importing = { type: "import" };
    operation = importing;
    updateControls();
    try {
        await edit();
    } catch (error) {
        if (operation === importing && error.name !== "AbortError") showError(error.message);
    } finally {
        if (operation === importing) {
            operation = null;
            updateControls();
        }
    }
}

async function identifyFiles(records) {
    const byName = new Map();
    function handles(name) {
        if (!byName.has(name)) byName.set(name, []);
        return byName.get(name);
    }
    for (const frame of frames) {
        if (frame.handle) handles(frame.file.name).push(frame);
    }
    for (const record of records) {
        if (!record.handle) continue;
        const candidates = handles(record.file.name);
        for (const candidate of candidates) {
            if (await record.handle.isSameEntry(candidate.handle)) {
                record.identity = candidate.identity;
                break;
            }
        }
        if (!record.identity) {
            record.identity = ++sequence;
            candidates.push(record);
        }
    }
    return records;
}

function supportedFile(name) {
    const dot = name.lastIndexOf(".");
    return dot > 0 && contract.source_extensions.includes(name.slice(dot + 1).toLowerCase());
}

function applySources(next) {
    frames = next;
    selection.reset(frames.length);
    renderSources();
    selectSource(frames[0] || null);
    syncThumbnailBand();
    for (const frame of thumbnailFrames) renderThumbnail(frame);
    showError("");
}

async function removeSources(removed) {
    const dropped = new Set(removed);
    const trimmed = await orderedSources(frames.filter((frame) => !dropped.has(frame)));
    applySources(trimmed);
    for (const frame of removed) sourcePreviews.forget(frame.file);
}

function resetWorkspace(next = []) {
    sourcePreviews.reset();
    if (liveView) endLiveView();
    resultPreview = null;
    for (const frame of thumbnailFrames) release(frame.thumbnail);
    thumbnailFrames.clear();
    for (const entry of results) release(entry.picture);
    results = [];
    worker.postMessage({ type: "clear" });
    viewer.fit();
    renderResults();
    applySources(next);
    status(ready ? "Idle" : deviceStatus);
}

async function requestTransition(next, replacing, beforeCommit) {
    sourcePreviews.hover(null);
    const unsaved = results.some((entry) => !entry.saved);
    if (confirmation(frames.length > 0, unsaved, replacing)) {
        byId("discard-title").textContent = contract.labels[replacing ? "replace_workspace" : "save_workspace"];
        byId("discard").textContent = contract.labels[replacing ? "replace" : "discard"];
        byId("discard").classList.toggle("primary", !unsaved);
        byId("save-before-new").hidden = !unsaved;
        const accepted = await new Promise(resolve => {
            transition = resolve;
            discardDialog.showModal();
        });
        if (!accepted) return;
    }
    if (beforeCommit) await beforeCommit();
    resetWorkspace(next);
}

function finishTransition(accepted) {
    const resolve = transition;
    transition = null;
    discardDialog.close();
    resolve?.(accepted);
}

byId("new").addEventListener("click", () => { void requestTransition([], false); });
byId("keep-working").addEventListener("click", () => finishTransition(false));
byId("discard").addEventListener("click", () => finishTransition(true));
discardDialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    finishTransition(false);
});
byId("save-before-new").addEventListener("click", () => {
    const entry = results.find((result) => !result.saved);
    finishTransition(false);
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
        if (list === frameList && [" ", "Enter"].includes(event.key) && selectedSource
            && (event.shiftKey || event.ctrlKey || event.metaKey)) {
            event.preventDefault();
            selectSource(selectedSource, event);
            return;
        }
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
    if (contextFrame && !working()) void editSources(() => removeSources([contextFrame]));
    byId("source-panel").focus();
});
byId("select-all").addEventListener("click", () => {
    selection.toggle_all();
    renderSelections();
    updateControls();
});
byId("remove-frame").addEventListener("click", () => {
    if (!working() && selection.count()) {
        void editSources(() => removeSources(frames.filter((_, index) => selection.contains(index))));
    }
});
byId("previous").addEventListener("click", () => moveSelection(-1));
byId("next").addEventListener("click", () => moveSelection(1));
byId("source-panel").addEventListener("click", ({ currentTarget }) => {
    const sources = byId("sources");
    sources.hidden = !sources.hidden;
    currentTarget.setAttribute("aria-pressed", String(!sources.hidden));
});
resultList.addEventListener("click", (event) => {
    const result = results.find(({ id }) => id === Number(event.target.closest("[data-result]")?.dataset.result));
    if (result) selectResult(result);
});
byId("compare-view").addEventListener("click", () => setCompare(!compare));
for (const [id, zoom] of [
    ["zoom-fit", viewer.fit], ["zoom-actual", viewer.zoomActual],
    ["zoom-out", () => viewer.zoomBy(1 / contract.viewer.zoom_step)], ["zoom-in", () => viewer.zoomBy(contract.viewer.zoom_step)],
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

async function importSources(records) {
    applySources(await prepareSources(records, frames));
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
        if (id === "files") void editSources(() => importSources(records));
        else {
            if (records.length > contract.import_limit) {
                showError("Too many entries in the selected folder.");
                return;
            }
            const supported = records.filter(({ file, path }) => (
                supportedFile(file.name) && !path.split("/").some((part) => part.startsWith("."))
            ));
            if (supported.length) void editSources(() => importSources(supported));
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
dropTarget.addEventListener("drop", (event) => {
    event.preventDefault();
    dropTarget.classList.remove("dragging");
    if (working() || !event.dataTransfer.types.includes("Files")) return;
    void editSources(async () => {
        const records = await filesFromDrop(event.dataTransfer, supportedFile);
        if (records.length) await importSources(records);
    });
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
    const stored = await loadFolders(database);
    const same = await Promise.all(stored.map((entry) => entry.isSameEntry(handle)));
    const next = [handle, ...stored.filter((_, index) => !same[index])].slice(0, contract.history_limit);
    await saveFolders(database, next);
    recentFolders = next;
    renderHistory();
}

function openFolder(recent) {
    if (working()) return;
    closePopup(true);
    if (typeof window.showDirectoryPicker !== "function") {
        byId("folder").click();
        return;
    }
    void editSources(async () => {
        // A recent handle may require permission again after a browser restart.
        const handle = recent || await window.showDirectoryPicker({ id: "pancake-sources", mode: "read" });
        if (recent && await handle.requestPermission({ mode: "read" }) !== "granted") {
            throw new Error("Permission to read this folder was declined.");
        }
        const records = await identifyFiles(await filesInFolders([handle], supportedFile));
        if (!records.length) throw new Error("The selected folder has no supported images.");
        if (recent) {
            await requestTransition(await prepareSources(records, []), true, () => rememberFolder(handle));
        } else {
            await importSources(records);
            await rememberFolder(handle);
        }
    });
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
byId("example").addEventListener("click", () => {
    if (working()) return;
    closePopup(true);
    void editSources(async () => {
        const files = await Promise.all(["focus-far.png", "focus-near.png"].map(async (name) => {
            const response = await fetch(new URL(`./examples/${name}`, import.meta.url));
            if (!response.ok) throw new Error("Could not open the sample frames.");
            return {
                file: new File([await response.blob()], name, { type: "image/png", lastModified: 0 }),
                path: name,
                identity: `example/${name}`,
            };
        }));
        await importSources(files);
    });
});

function updateAdvanced() {
    const method = contract.methods.find(choice => choice.id === settings.elements.method.value);
    byId("advanced-options").hidden = !byId("advanced").checked;
    for (const { id } of contract.parameters) {
        const input = settings.elements[id];
        input.parentElement.hidden = !method?.parameters.includes(id);
        input.disabled = byId("advanced-options").hidden || input.parentElement.hidden;
    }
}
settings.addEventListener("change", updateAdvanced);
updateAdvanced();

function renderJobStatus(snapshot) {
    job.snapshot = snapshot;
    status(snapshot.status);
    const bar = byId("frames-blended");
    bar.max = snapshot.total ?? frames.length;
    bar.value = snapshot.completed ?? 0;
    byId("blend-count").textContent = snapshot.blend_count ?? "";
    const elapsed = elapsed_label(Math.floor((performance.now() - job.started) / 1000));
    byId("elapsed-time").textContent = elapsed;
    byId("elapsed-time").setAttribute("aria-label", `Elapsed ${elapsed}`);
    updateActiveFrame();
    updateControls();
}

settings.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!ready || working() || frames.length < 2) return;
    const options = Object.fromEntries(new FormData(settings));
    // Hidden fields still belong to the job, including invalid values.
    try {
        for (const { id, label, min, max } of contract.parameters) {
            options[id] = integer(settings.elements[id].value, label, min, max);
        }
    } catch (error) {
        showError(String(error));
        return;
    }
    options.auto_crop = settings.elements.auto_crop.checked;
    showError("");
    if (liveView?.result) selectResult(liveView.result);
    else if (liveView) endLiveView();
    sourcePreviews.hover(null);
    if (compare) setCompare(false);
    cancelAnimationFrame(effectAnimation);
    effectAnimation = 0;
    liveView = {
        mode: "follow", latest: null, shown: "", result: null,
        previousSource: selectedSource, previousResult: selectedResult,
    };
    job = {
        id: ++sequence, firstFile: frames[0].file, started: performance.now(),
        method: settings.elements.method.selectedOptions[0].textContent,
        sourceHandles: frames.map(frame => frame.handle).filter(Boolean),
    };
    renderJobStatus({ status: "Preparing stack…" });
    worker.postMessage({ type: "stack", id: job.id, settings: options, files: frames.map(({ file }) => file) });
});

byId("hold-preview").addEventListener("click", () => {
    if (!liveView || live_action(liveView.mode, viewer.hasLive(), Boolean(liveView.result)) !== "hold") return;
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
        followWorkingFrame();
        updateLiveControls();
    }
    byId(byId("hold-preview").hidden ? "viewer" : "hold-preview").focus();
});
for (const type of ["pause", "resume", "cancel"]) {
    byId(type).addEventListener("click", () => {
        if (!job?.snapshot?.[`can_${type}`]) return;
        worker.postMessage({ type, id: job.id });
    });
}

function hasBitDepth(format) {
    return formats.get(format)?.bit_depth;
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

async function startExport(extension, depth) {
    if (working() || !selectedResult) return;
    showError("");
    const name = `pancake.${formats.get(extension).extension}`;
    const current = { id: ++sequence, result: selectedResult, name };
    operation = current;
    status("Preparing export…");
    updateControls();
    try {
        if (window.showSaveFilePicker) {
            current.destination = await chooseDestination(name, current.result.sourceHandles);
        }
        if (operation === current) {
            worker.postMessage({ type: "export", id: current.id, result: current.result.id, extension, depth });
        }
    } catch (error) {
        finishPublication(current, error);
    }
}
exportSettings.addEventListener("submit", (event) => {
    event.preventDefault();
    const extension = exportSettings.elements.format.value;
    const depth = hasBitDepth(extension) ? exportSettings.elements.depth.value : "8";
    showWorkspace();
    startExport(extension, depth);
});

async function chooseDestination(name, originals) {
    const handle = await window.showSaveFilePicker({ suggestedName: name, id: "pancake-exports" });
    for (const original of originals) {
        if (await original.isSameEntry(handle)) {
            throw new Error("The export destination is an original source.");
        }
    }
    return handle;
}

function download(blob, name) {
    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
    downloadUrl = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = downloadUrl;
    link.download = name;
    document.body.append(link);
    link.click();
    link.remove();
    status(`Download requested for ${name}.`);
}

async function publishFile(current, blob) {
    if (!current.destination) {
        download(blob, current.name);
        return;
    }
    const writer = await current.destination.createWritable();
    try {
        await writer.write(blob);
        await writer.close();
    } catch (error) {
        await writer.abort().catch(() => {});
        throw error;
    }
    current.result.saved = true;
    updateUnsavedPrompt();
    status(`Exported ${current.destination.name || current.name}.`);
}

function finishPublication(current, error) {
    if (operation !== current) return;
    operation = null;
    if (error?.name === "AbortError") status("Export cancelled.");
    else if (error) {
        status("Action failed");
        showError(error.message);
    }
    updateControls();
}

byId("dismiss").addEventListener("click", () => showError(""));
byId("retry-device").addEventListener("click", () => {
    showError("");
    setDevice("pending", "Preparing WebGPU");
    status(deviceStatus);
    worker.postMessage({ type: "retry-device" });
});
byId("sponsor-notice").addEventListener("click", () => {
    closePopup(false);
    sponsorOptOut.checked = false;
    byId("sponsor-error").hidden = true;
    sponsorDialog.showModal();
});
sponsorDialog.addEventListener("close", () => {
    sponsorAvailable = false;
    updateControls();
});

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
        const next = sponsor_next(localStorage.getItem(sponsorPromptKey) ?? "0", contract.sponsor.threshold);
        localStorage.setItem(sponsorPromptKey, String(next));
        if (next === 0 && localStorage.getItem(sponsorOptOutKey) === null) {
            sponsorAvailable = true;
            updateControls();
        }
    } catch { /* Skip the request when browser storage is unavailable. */ }
}

function completeJob(data) {
    const entry = {
        id: job.id, method: job.method, firstFile: job.firstFile, sourceHandles: job.sourceHandles, saved: false,
        picture: makePicture(data, "Stacked result"),
    };
    results.push(entry);
    job = null;
    updateActiveFrame();
    renderResults();
    if (liveView && liveView.mode !== "follow") {
        // A deliberate hold or source inspection survives completion.
        liveView.result = entry;
        liveView.latest = null;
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

async function completeOperation(data) {
    const current = operation;
    if (data.type === "operation-error") {
        finishPublication(current, new Error(data.message));
        return;
    }
    try {
        await publishFile(current, new Blob([data.bytes], { type: formats.get(data.extension).mime }));
    } catch (error) {
        finishPublication(current, error);
        return;
    }
    finishPublication(current);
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
            showError("Pancake couldn’t start WebGPU. Retry here or open Pancake in a WebGPU-capable browser.", message, true);
            updateControls();
            break;
        case "thumbnail":
        case "thumbnail-error": {
            const frame = frames.find((entry) => entry.id === id);
            if (thumbnailFrames.has(frame)) {
                release(frame.thumbnail);
                frame.thumbnailFailed = type === "thumbnail-error";
                frame.thumbnail = frame.thumbnailFailed ? null : { ...makePicture(data, frame.file.name), file: frame.file };
                renderThumbnail(frame);
                followWorkingFrame();
            }
            break;
        }
        case "preview":
        case "preview-error":
            void sourcePreviews.receive(data);
            break;
        case "source-order": {
            if (sourceOrder?.id !== id) break;
            const { sources, resolve, reject } = sourceOrder;
            sourceOrder = null;
            if (message) reject(new Error(message));
            else resolve(Array.from(data.indices, index => sources[index]));
            break;
        }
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
        case "job-state":
            if (job?.id === id) renderJobStatus(data.snapshot);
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
            if (job?.id === id) showError(message);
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
                        updateControls();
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
        case "export":
        case "operation-error":
            if (operation?.id === id) completeOperation(data);
            break;
    }
});
worker.addEventListener("error", (event) => {
    setDevice("unavailable", "Worker unavailable");
    sourceOrder?.reject(new Error("The browser worker is unavailable."));
    sourceOrder = null;
    operation = null;
    job = null;
    endLiveView(true);
    effectPending = null;
    setResultView("stack");
    status(deviceStatus);
    showError(event.message || "The browser worker could not start.");
    updateControls();
});

for (const button of document.querySelectorAll("[data-icon]")) {
    const icon = document.createElement("canvas");
    icon.width = icon.height = 48;
    icon.className = "glyph";
    icon.setAttribute("aria-hidden", "true");
    button.prepend(icon);
}

const theme = byId("theme");
const accent = byId("accent");
function applyTheme(preference, hex) {
    const root = document.documentElement;
    root.dataset.theme = preference;
    theme.value = preference;
    const light = preference === "light";
    const variant = light ? 1 : 0;
    for (const [role, colors] of Object.entries(contract.palette)) {
        root.style.setProperty(`--${role}`, colors[variant]);
    }
    const colors = accent_colors(hex, contract.palette.field[variant], !light);
    root.style.setProperty("--accent", `rgb(${colors.slice(0, 3).join(", ")})`);
    root.style.setProperty("--on-accent", `rgb(${colors.slice(3).join(", ")})`);
    for (const icon of document.querySelectorAll(".glyph")) {
        const context = icon.getContext("2d", { willReadFrequently: true });
        if (!context) continue;
        context.setTransform(2, 0, 0, 2, 0, 0);
        context.clearRect(0, 0, 24, 24);
        context.strokeStyle = contract.palette.icon[variant];
        context.lineWidth = 1.8;
        context.lineCap = context.lineJoin = "round";
        context.stroke(new Path2D(contract.icons[icon.parentElement.dataset.icon]));
    }
}

function getPreference(key, expression, fallback) {
    try {
        const saved = localStorage.getItem(key);
        if (expression.test(saved || "")) return saved;
    } catch { /* Browser storage may be disabled. */ }
    return fallback;
}

function storedAccent() {
    try {
        return normalizeAccent(localStorage.getItem("pancake-accent") ?? "#ffffff");
    } catch {
        return "#ffffff";
    }
}

let chosenAccent = storedAccent();
let chosenTheme = getPreference("pancake-theme", /^(light|dark)$/, "dark");
accent.value = chosenAccent;
applyTheme(chosenTheme, chosenAccent);
function saveTheme(key, nextTheme, nextAccent) {
    const error = byId("accent-error");
    try {
        localStorage.setItem(key, key === "pancake-theme" ? nextTheme : nextAccent);
    } catch {
        theme.value = chosenTheme;
        accent.value = chosenAccent;
        error.textContent = "Could not save preferences.";
        error.hidden = false;
        return;
    }
    chosenTheme = nextTheme;
    accent.value = chosenAccent = nextAccent;
    error.hidden = true;
    applyTheme(chosenTheme, chosenAccent);
}
theme.addEventListener("change", () => saveTheme("pancake-theme", theme.value, chosenAccent));
byId("accent-form").addEventListener("submit", (event) => {
    event.preventDefault();
    try {
        saveTheme("pancake-accent", chosenTheme, normalizeAccent(accent.value));
    } catch (error) {
        byId("accent-error").textContent = String(error);
        byId("accent-error").hidden = false;
    }
});

worker.postMessage({ type: "preview-viewport", viewport: viewer.viewport() });
updateControls();
byId("workspace").inert = false;
