import { WorkspaceSocket } from "./workspace-socket.js";
import { ACCENT_KEY, applyAccent, rememberedURL, rememberURL, storedAccent } from "./appearance.js";

applyAccent(storedAccent());
window.addEventListener("storage", (event) => {
  if (event.key === ACCENT_KEY) applyAccent(storedAccent());
});

const $ = (id) => document.getElementById(id);
const formatter = new Intl.NumberFormat();
const entries = new Map();
const batchItems = new Map();
let generation;
let connected = false;
let libraryVersion;
let libraryRequest = 0;
const initialURL = new URL(location.href);
let selectedId = initialURL.searchParams.get("asset");
if (initialURL.searchParams.has("detail")) {
  initialURL.searchParams.delete("detail");
  history.replaceState(null, "", initialURL);
  rememberURL("stackroom-splat-url", initialURL.pathname + initialURL.search);
}
let loadedId;
let viewer;
let currentAsset;
let viewing = 0;
let submitting = false;

const focusLink = $("focus-stacks-link");
const focusURL = rememberedURL("stackroom-focus-url");
if (focusURL?.startsWith("/?")) focusLink.href = focusURL;

function node(tag, text, className) {
  const element = document.createElement(tag);
  if (text != null) element.textContent = text;
  if (className) element.className = className;
  return element;
}

function query(path, values) {
  return path + "?" + new URLSearchParams(values);
}

async function request(path, body) {
  const response = await fetch(path, body === undefined ? undefined : {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  const data = await response.json();
  if (!response.ok) throw new Error(data.error ?? `Request failed (${response.status})`);
  return data;
}

function formMessage(message, error = false) {
  const status = $("splat-form-message");
  status.textContent = message;
  status.hidden = !message;
  status.classList.toggle("inline-error", error);
}

function assetVersion(data) {
  return `${data.revision}/${data.serial}`;
}

function summary(asset) {
  return [asset.method, asset.seed == null ? null : `seed ${asset.seed}`,
    `${formatter.format(asset.gaussians)} Gaussians`].filter(Boolean).join(" · ");
}

function renderLibrary() {
  const terms = $("splat-filter").value.toLowerCase().split(/\s+/).filter(Boolean);
  const matches = [...entries.values()].filter((asset) => {
    const value = `${asset.label} ${summary(asset)}`.toLowerCase();
    return terms.every((term) => value.includes(term));
  });
  const list = $("splat-assets");
  const focused = document.activeElement?.dataset.asset;
  list.replaceChildren(...matches.map((asset) => {
    const item = node("li");
    const button = node("button");
    button.type = "button";
    button.dataset.asset = asset.id;
    button.setAttribute("aria-pressed", String(asset.id === selectedId));
    button.append(node("strong", asset.label), node("span", summary(asset), "muted"));
    button.addEventListener("click", () => openAsset(asset.id));
    item.append(button);
    return item;
  }));
  if (focused) list.querySelector(`[data-asset="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
  $("splat-library-status").textContent = terms.length
    ? `${formatter.format(matches.length)} of ${formatter.format(entries.size)} saved`
    : `${formatter.format(entries.size)} saved`;
}

function applyLibrary(data) {
  libraryVersion = assetVersion(data);
  entries.clear();
  for (const asset of data.assets) entries.set(asset.id, asset);
  const missing = $("splat-missing");
  missing.hidden = !data.unavailable.length;
  $("splat-missing-list").replaceChildren(...data.unavailable.map((message) => node("li", message)));
  if (selectedId && !entries.has(selectedId)) {
    ++viewing;
    viewer?.clear();
    currentAsset = undefined;
    loadedId = undefined;
    selectedId = undefined;
  }
  renderLibrary();
  if (selectedId && loadedId !== selectedId) openAsset(selectedId);
  else if (!selectedId) {
    $("splat-active-title").textContent = "3D viewer";
    $("splat-active-meta").textContent = "";
    $("download-splat").hidden = true;
    $("splat-camera").disabled = true;
    setViewport(entries.size ? "Select a saved splat to inspect it in 3D."
      : "Add saved PLYs to the library or queue a generation batch.");
  }
}

async function readLibrary(expected) {
  if (libraryVersion === assetVersion(expected)) return;
  const run = ++libraryRequest;
  try {
    const data = await request("/api/splats");
    if (run === libraryRequest) applyLibrary(data);
  } catch (error) {
    if (run === libraryRequest) $("splat-library-status").textContent = error.message;
  }
}

function setViewport(message, percent) {
  $("splat-placeholder").hidden = !message;
  $("splat-message").textContent = message;
  const progress = $("splat-progress");
  progress.hidden = percent === undefined;
  if (percent === null) progress.removeAttribute("value");
  else if (percent !== undefined) {
    progress.max = 100;
    progress.value = percent;
  }
}

const cameraControls = { fov: $("camera-fov") };

async function renderAsset(asset, run) {
  $("splat-active-meta").textContent = summary(asset);
  setViewport("Opening Gaussian splats…", null);
  const ready = await viewer.load(asset, (percent, message) => {
    if (run !== viewing) return;
    setViewport(message ?? (percent === 100 ? "Decoding Gaussian splats…" : "Loading Gaussian splats…"), percent);
  }, (mode) => {
    if (run === viewing) $("splat-active-meta").textContent = `${summary(asset)} · ${mode}`;
  });
  if (!ready || run !== viewing) return;
  setViewport("");
  $("camera-mesh").checked = viewer.meshVisible;
  $("splat-camera").disabled = false;
}

async function openAsset(id) {
  if (loadedId === id) return;
  selectedId = id;
  const run = ++viewing;
  currentAsset = undefined;
  const preview = entries.get(id);
  loadedId = preview ? id : undefined;
  if (!preview) {
    viewer?.clear();
    setViewport("Opening the completed asset…", null);
    return;
  }
  const url = new URL(location.href);
  url.searchParams.set("asset", id);
  history.replaceState(null, "", url);
  rememberURL("stackroom-splat-url", url.pathname + url.search);
  renderLibrary();
  viewer?.clear();
  $("splat-active-title").textContent = preview.label;
  $("splat-active-meta").textContent = summary(preview);
  $("splat-camera").disabled = true;
  const download = $("download-splat");
  download.hidden = false;
  download.href = query("/api/splats/file", { id, download: "1" });
  download.download = preview.filename;
  setViewport("Opening Gaussian splats…", null);
  try {
    const [asset, module] = await Promise.all([
      request(query("/api/splats/asset", { id })), import("./splat-viewer.js"),
    ]);
    if (run !== viewing) return;
    viewer ??= new module.SplatViewer($("splat-viewport"), $("splat-video"), $("splat-still"), cameraControls, (message) => {
      loadedId = undefined;
      $("splat-camera").disabled = true;
      setViewport(message);
    });
    currentAsset = asset;
    const views = $("camera-views");
    const assetViews = node("optgroup");
    assetViews.label = "Asset cameras";
    assetViews.append(...asset.views.map((view, index) => new Option(view.label, String(index))));
    const poles = node("optgroup");
    poles.label = "Spherical review";
    poles.append(new Option("Overhead (+90°)", "overhead"), new Option("Underside (−90°)", "underside"));
    views.replaceChildren(new Option("Current view", ""), ...(asset.views.length ? [assetViews] : []), poles);
    views.value = asset.views.length ? "0" : "";
    $("camera-mesh-control").hidden = !asset.mesh;
    await renderAsset(asset, run);
  } catch (error) {
    if (run === viewing) {
      loadedId = undefined;
      setViewport(error.message || "The browser could not open this Gaussian PLY.");
    }
  }
}

$("splat-filter").addEventListener("input", renderLibrary);
$("refresh-splats").addEventListener("click", async (event) => {
  const button = event.currentTarget;
  button.disabled = true;
  try {
    const data = await request("/api/splats/refresh", {});
    ++libraryRequest;
    applyLibrary(data);
  } catch (error) {
    $("splat-library-status").textContent = error.message;
  } finally {
    button.disabled = false;
  }
});
$("camera-fit").addEventListener("click", () => {
  $("camera-views").value = "";
  viewer?.fit();
});
$("camera-reset").addEventListener("click", () => {
  $("camera-views").value = currentAsset?.views.length ? "0" : "";
  viewer?.reset();
});
$("camera-views").addEventListener("change", (event) => {
  const value = event.target.value;
  if (value === "overhead" || value === "underside") viewer?.showPole(value === "overhead" ? 1 : -1);
  else if (value) viewer?.applyView(Number(value));
});
$("camera-fov").addEventListener("input", (event) => viewer?.setFov(Number(event.target.value)));
$("camera-mesh").addEventListener("change", (event) => viewer?.setMeshVisible(event.target.checked));
$("camera-mode").addEventListener("change", (event) => {
  const mode = event.target.value;
  viewer?.setMode(mode);
  $("camera-help").textContent = mode === "fly"
    ? "Drag or use arrow keys to look. W/S moves forward and back, A/D moves sideways, R/F moves vertically, and Q/E rolls."
    : "Drag to orbit, right-drag to pan, and scroll to dolly. With the viewer focused, use arrow keys to orbit and A/D, R/F, W/S to pan and dolly.";
});

const example = $("splat-example");
const prompt = $("splat-prompt");

function generationState() {
  $("splat-start").disabled = !connected || !generation || submitting
    || !!generation.missing.length || !prompt.value.trim();
}

example.addEventListener("change", () => {
  if (example.value) prompt.value = generation.examples[example.value];
  formMessage("");
  generationState();
});
prompt.addEventListener("input", () => {
  if (example.value && generation.examples[example.value] !== prompt.value) example.value = "";
  generationState();
});

$("splat-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  if ($("splat-start").disabled) return;
  submitting = true;
  generationState();
  try {
    await request("/api/splats/batches", { prompt: prompt.value.trim() });
    formMessage("Generation queued.");
  } catch (error) {
    formMessage(error.message, true);
  } finally {
    submitting = false;
    generationState();
  }
});

async function readGeneration() {
  try {
    generation = await request("/api/splats/generation");
    example.append(...Object.keys(generation.examples).map((title) => new Option(title, title)));
    example.disabled = false;
    $("splat-model-setup").hidden = !generation.missing.length;
    $("splat-setup-paths").replaceChildren(...generation.missing.map((path) => node("li", path)));
    generationState();
  } catch (error) {
    formMessage(error.message, true);
  }
}

const statusLabels = {
  queued: "Queued", running: "Running", stopping: "Stopping", completed: "Completed",
  cancelled: "Cancelled", failed: "Failed", interrupted: "Interrupted",
};

function renderBatches(jobs) {
  $("splat-batches-empty").hidden = !!jobs.length;
  const list = $("splat-batch-list");
  for (const job of [...jobs].reverse()) {
    let parts = batchItems.get(job.id);
    if (!parts) {
      const item = node("li", null, "splat-batch");
      const title = node("strong", job.label);
      const detail = node("p", null, "muted");
      const progress = node("progress");
      progress.setAttribute("aria-label", `Assets saved for ${job.label}`);
      const error = node("p", null, "inline-error");
      const actions = node("div", null, "splat-batch-actions");
      const open = node("button", "Open latest", "quiet");
      open.type = "button";
      open.addEventListener("click", () => openAsset(open.dataset.asset));
      const cancel = node("button", "Cancel", "quiet");
      cancel.type = "button";
      cancel.addEventListener("click", async () => {
        cancel.disabled = true;
        try {
          await request("/api/splats/cancel", { id: job.id });
        } catch (err) {
          formMessage(err.message, true);
          cancel.disabled = false;
        }
      });
      const log = node("a", "Log", "button quiet");
      log.href = query("/api/splats/log", { id: job.id });
      log.target = "_blank";
      log.rel = "noopener";
      actions.append(open, cancel, log);
      item.append(title, detail, progress, error, actions);
      parts = { detail, progress, error, open, cancel };
      batchItems.set(job.id, parts);
      list.prepend(item);
    }
    const { detail, progress, error, open, cancel } = parts;
    detail.textContent = `${statusLabels[job.status]} · ${formatter.format(job.completed)} / ${formatter.format(job.count)} · ${job.stage}`;
    progress.max = job.count;
    progress.value = job.completed;
    error.hidden = !job.error;
    error.textContent = job.error ?? "";
    open.hidden = !job.last_asset;
    open.dataset.asset = job.last_asset ?? "";
    cancel.hidden = !["queued", "running", "stopping"].includes(job.status);
    cancel.disabled = !connected || job.status === "stopping";
  }
}

let latestJobs = [];
const socket = new WorkspaceSocket((event, data) => {
  if (event === "splats") {
    latestJobs = data.jobs;
    renderBatches(latestJobs);
    readLibrary(data);
  } else if (event === "reload" && data !== document.querySelector('meta[name="stackroom-reload"]')?.content) {
    location.reload();
  }
}, (online) => {
  connected = online;
  const message = $("splat-connection");
  message.hidden = online;
  message.textContent = online ? "" : "Reconnecting to Stackroom…";
  renderBatches(latestJobs);
  generationState();
});

readGeneration();
socket.connect();
