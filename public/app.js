const byId = (id) => document.getElementById(id);
const worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
const viewButtons = {
    source: byId("source-view"),
    result: byId("result-view"),
    compare: byId("compare-view"),
};
const settings = byId("settings");
const exportSettings = byId("export-settings");
const exportDialog = byId("export-dialog");
const frameList = byId("frame-list");
const viewer = byId("viewer");
const frameExtension = /\.(?:jpe?g|png|tiff?|bmp|exr|dng|cr3|npy)$/i;

let frames = [];
let selected = 0;
let resultUrl = null;
let sourceUrl = null;
let downloadUrl = null;
let view = "source";
let job = null;
let preparing = false;
let exporting = false;
let cancelPending = false;
let ready = false;
let requestId = 0;
let previewId = 0;

function busy() {
    return job !== null || preparing || exporting;
}

function status(message) {
    byId("status").textContent = message;
}

function updateControls() {
    const locked = busy();
    byId("open-files").disabled = locked;
    byId("open-folder").disabled = locked;
    byId("example").disabled = locked;
    byId("stack-options").disabled = locked;
    byId("start").disabled = locked || !ready || frames.length < 2;
    byId("cancel").hidden = job === null;
    byId("cancel").disabled = cancelPending;
    byId("export").disabled = locked || !resultUrl;
    byId("move-left").disabled = locked || selected === 0;
    byId("move-right").disabled = locked || selected >= frames.length - 1;
    byId("remove-frame").disabled = locked || frames.length === 0;
    viewButtons.source.disabled = frames.length === 0;
    viewButtons.result.disabled = !resultUrl;
    viewButtons.compare.disabled = !resultUrl || frames.length === 0;
}

function setView(nextView) {
    view = nextView;
    byId("previews").dataset.view = view;
    for (const [name, button] of Object.entries(viewButtons)) {
        button.setAttribute("aria-pressed", String(name === view));
    }
}

function release(url) {
    if (url) URL.revokeObjectURL(url);
}

function clearResult() {
    release(resultUrl);
    resultUrl = null;
    byId("result-image").removeAttribute("src");
    worker.postMessage({ type: "clear" });
    setView("source");
}

function updateFilmstrip() {
    const items = document.createDocumentFragment();
    for (const [index, entry] of frames.entries()) {
        const item = document.createElement("li");
        const button = document.createElement("button");
        button.type = "button";
        button.title = entry.file.name;
        button.dataset.index = index;
        button.setAttribute("aria-current", String(index === selected));
        button.setAttribute("aria-label", `Frame ${index + 1}, ${entry.file.name}`);
        if (entry.thumbnail) {
            const image = new Image();
            image.src = entry.thumbnail;
            image.alt = "";
            image.loading = "lazy";
            button.append(image);
        }
        const number = document.createElement("span");
        number.className = "frame-index";
        number.textContent = String(index + 1).padStart(2, "0");
        const name = document.createElement("span");
        name.className = "frame-name";
        name.textContent = entry.file.name;
        button.append(number, name);
        item.append(button);
        items.append(item);
    }
    frameList.replaceChildren(items);
    byId("frame-count").textContent = frames.length;
}

function updateSource() {
    const entry = frames[selected];
    const image = byId("source-image");
    const placeholder = byId("source-placeholder");
    release(sourceUrl);
    sourceUrl = null;
    image.removeAttribute("src");
    image.hidden = true;
    placeholder.hidden = false;
    placeholder.textContent = "Loading source preview";
    byId("welcome").hidden = Boolean(entry);
    byId("previews").hidden = !entry;
    previewId = ++requestId;
    if (entry) {
        byId("source-caption").textContent = `Source · ${entry.file.name}`;
        image.alt = entry.file.name;
        worker.postMessage({ type: "preview", id: previewId, file: entry.file });
    }
}

function applyFrames(files) {
    if (files.length > 4096) {
        status("Choose up to 4,096 source frames.");
        return;
    }
    for (const entry of frames) release(entry.thumbnail);
    frames = [...files]
        .sort((a, b) => a.name.localeCompare(b.name, "en", { numeric: true }))
        .map((file) => ({
            file,
            thumbnail: file.size < 2_000_000 && ["image/jpeg", "image/png"].includes(file.type)
                ? URL.createObjectURL(file)
                : null,
        }));
    selected = 0;
    clearResult();
    updateFilmstrip();
    updateSource();
    updateControls();
    status(frames.length < 2 ? "Add at least two source frames." : `${frames.length} frames ready.`);
}

function selectFrame(index, focus = false) {
    if (!frames[index] || index === selected) return;
    selected = index;
    if (view === "result") setView("source");
    updateFilmstrip();
    if (focus) frameList.querySelector(`[data-index="${index}"]`)?.focus();
    updateSource();
    updateControls();
}

function moveFrame(offset) {
    const index = selected + offset;
    if (busy() || !frames[index]) return;
    [frames[index], frames[selected]] = [frames[selected], frames[index]];
    selected = index;
    clearResult();
    updateFilmstrip();
    updateSource();
    updateControls();
}

function removeFrame() {
    if (busy() || !frames[selected]) return;
    release(frames[selected].thumbnail);
    frames.splice(selected, 1);
    selected = Math.max(0, Math.min(selected, frames.length - 1));
    clearResult();
    updateFilmstrip();
    updateSource();
    updateControls();
    status(`${frames.length} source frames.`);
}

for (const [button, input] of [["open-files", "files"], ["open-folder", "folder"]]) {
    byId(button).addEventListener("click", () => byId(input).click());
    byId(input).addEventListener("change", (event) => {
        if (!busy() && event.target.files.length) {
            const files = [...event.target.files];
            const selectedFiles = input === "folder" ? files.filter((file) => frameExtension.test(file.name)) : files;
            if (selectedFiles.length) applyFrames(selectedFiles);
            else status("The selected folder has no supported images.");
        }
        event.target.value = "";
    });
}

viewer.addEventListener("dragover", (event) => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = busy() ? "none" : "copy";
    if (!busy()) viewer.classList.add("dragging");
});
viewer.addEventListener("dragleave", (event) => {
    if (!viewer.contains(event.relatedTarget)) viewer.classList.remove("dragging");
});
viewer.addEventListener("drop", (event) => {
    event.preventDefault();
    viewer.classList.remove("dragging");
    if (!busy() && event.dataTransfer.files.length) applyFrames(event.dataTransfer.files);
});

byId("example").addEventListener("click", async () => {
    if (busy()) return;
    preparing = true;
    updateControls();
    status("Opening sample frames…");
    try {
        const files = await Promise.all(["focus-far.png", "focus-near.png"].map(async (name) => {
            const response = await fetch(new URL(`./examples/${name}`, import.meta.url));
            if (!response.ok) throw new Error("Could not open the sample frames.");
            return new File([await response.blob()], name, { type: "image/png" });
        }));
        applyFrames(files);
    } catch (error) {
        status(error.message);
    } finally {
        preparing = false;
        updateControls();
    }
});

frameList.addEventListener("click", (event) => {
    const frame = event.target.closest("[data-index]");
    if (frame) selectFrame(Number(frame.dataset.index), true);
});
frameList.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    selectFrame(selected + (event.key === "ArrowLeft" ? -1 : 1), true);
});
byId("move-left").addEventListener("click", () => moveFrame(-1));
byId("move-right").addEventListener("click", () => moveFrame(1));
byId("remove-frame").addEventListener("click", removeFrame);

for (const [name, button] of Object.entries(viewButtons)) {
    button.addEventListener("click", () => setView(name));
}

settings.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!ready || busy() || frames.length < 2) return;
    const options = {};
    for (const field of settings.elements) {
        if (!field.name) continue;
        if (field.type === "checkbox") options[field.name] = field.checked;
        else if (field.type === "number") options[field.name] = field.valueAsNumber;
        else options[field.name] = field.value;
    }
    job = ++requestId;
    cancelPending = false;
    const progress = byId("progress");
    progress.max = frames.length;
    progress.value = 0;
    progress.hidden = false;
    status("Preparing stack…");
    updateControls();
    worker.postMessage({ type: "stack", id: job, settings: options, files: frames.map(({ file }) => file) });
});
byId("cancel").addEventListener("click", () => {
    if (job === null || cancelPending) return;
    cancelPending = true;
    status("Cancelling after the current step…");
    updateControls();
    worker.postMessage({ type: "cancel", id: job });
});

const exportFormat = exportSettings.elements.namedItem("format");
function updateExportOptions() {
    byId("depth-control").hidden = !["tiff", "png"].includes(exportFormat.value);
    byId("quality-control").hidden = exportFormat.value !== "jpg";
}
exportFormat.addEventListener("change", updateExportOptions);
byId("export").addEventListener("click", () => {
    updateExportOptions();
    exportDialog.showModal();
});
byId("close-export").addEventListener("click", () => exportDialog.close());
exportSettings.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!resultUrl || busy()) return;
    const extension = exportFormat.value;
    const depth = ["tiff", "png"].includes(extension) ? exportSettings.elements.namedItem("depth").value : "8";
    const quality = exportSettings.elements.namedItem("quality").valueAsNumber;
    exportDialog.close();
    exporting = true;
    status("Encoding result…");
    updateControls();
    worker.postMessage({ type: "export", extension, depth, quality });
});

function finishJob(message) {
    job = null;
    cancelPending = false;
    byId("progress").hidden = true;
    status(message);
    updateControls();
}

function showPreview(bytes) {
    release(sourceUrl);
    sourceUrl = URL.createObjectURL(new Blob([bytes], { type: "image/png" }));
    const image = byId("source-image");
    image.src = sourceUrl;
    image.hidden = false;
    byId("source-placeholder").hidden = true;
}

function showResult({ bytes, width, height }) {
    release(resultUrl);
    resultUrl = URL.createObjectURL(new Blob([bytes], { type: "image/png" }));
    byId("result-image").src = resultUrl;
    byId("result-caption").textContent = `Result · ${width} × ${height}`;
    setView("result");
    finishJob(`Stack ready · ${width} × ${height} · WebGPU`);
}

function downloadResult({ bytes, extension }) {
    const types = { tiff: "image/tiff", png: "image/png", jpg: "image/jpeg", exr: "image/x-exr" };
    const link = document.createElement("a");
    release(downloadUrl);
    downloadUrl = URL.createObjectURL(new Blob([bytes], { type: types[extension] }));
    link.href = downloadUrl;
    link.download = `pancake-stack.${extension}`;
    document.body.append(link);
    link.click();
    link.remove();
    exporting = false;
    status(`Exported ${link.download}.`);
    updateControls();
}

worker.addEventListener("message", ({ data }) => {
    const { type, id, message } = data;
    switch (type) {
        case "ready":
            ready = true;
            byId("device").dataset.state = "ready";
            byId("device").textContent = "WebGPU ready";
            byId("device").title = `Maximum device buffer ${Math.floor(data.maxBufferBytes / 1048576)} MiB`;
            updateControls();
            break;
        case "unavailable":
            byId("device").dataset.state = "unavailable";
            byId("device").textContent = "WebGPU unavailable";
            byId("device").title = message;
            status(message);
            updateControls();
            break;
        case "preview":
            if (id === previewId) showPreview(data.bytes);
            break;
        case "preview-error":
            if (id === previewId) byId("source-placeholder").textContent = message;
            break;
        case "progress":
            if (id === job) {
                byId("progress").value = data.completed;
                if (!cancelPending) status(`Stacked ${data.completed} of ${data.total} frames.`);
            }
            break;
        case "result":
            if (id === job) showResult(data);
            break;
        case "cancelled":
            if (id === job) finishJob("Stack cancelled.");
            break;
        case "stack-error":
            if (id === job) finishJob(message);
            break;
        case "export":
            downloadResult(data);
            break;
        case "export-error":
            exporting = false;
            status(message);
            updateControls();
            break;
    }
});
worker.addEventListener("error", (event) => {
    ready = false;
    exporting = false;
    byId("device").dataset.state = "unavailable";
    byId("device").textContent = "Worker unavailable";
    finishJob(event.message || "The browser worker could not start.");
});

const accent = byId("accent");
const accentKey = "pancake-accent";
function luminance(colors) {
    const linear = (value) => value <= .04045 ? value / 12.92 : ((value + .055) / 1.055) ** 2.4;
    const [red, green, blue] = colors.map((value) => linear(value / 255));
    return .2126 * red + .7152 * green + .0722 * blue;
}
function setAccent(value) {
    const channels = value.slice(1).match(/../g).map((hex) => Number.parseInt(hex, 16));
    const background = luminance([52, 52, 52]);
    for (let step = 0; step <= 20; step++) {
        const adjusted = channels.map((channel) => Math.round(channel + (255 - channel) * step / 20));
        const lightness = luminance(adjusted);
        if ((lightness + .05) / (background + .05) >= 4.5) {
            document.documentElement.style.setProperty("--accent", `rgb(${adjusted.join(", ")})`);
            document.documentElement.style.setProperty("--on-accent", lightness > .179 ? "black" : "white");
            return;
        }
    }
}
try {
    const saved = localStorage.getItem(accentKey);
    if (/^#[\da-f]{6}$/i.test(saved || "")) accent.value = saved;
} catch { /* The default is usable when browser storage is disabled. */ }
setAccent(accent.value);
accent.addEventListener("input", () => {
    setAccent(accent.value);
    try {
        localStorage.setItem(accentKey, accent.value);
    } catch { /* The active accent can still be used for this session. */ }
});
