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
const fields = new Map();
let methods;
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
  }, (count) => {
    if (run !== viewing) return;
    let detail = count === null ? `Full detail · ${viewer.backend}`
      : `Refining · ${formatter.format(count)} / ${formatter.format(asset.gaussians)}`;
    if (count === null && viewer.backend === "WebGL" && asset.sh_degree > 3) {
      detail = `Full geometry · WebGL · Color through SH degree 3 of ${asset.sh_degree}`;
    }
    $("splat-active-meta").textContent = `${summary(asset)} · ${detail}`;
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
    viewer ??= new module.SplatViewer($("splat-viewport"), $("splat-canvas"), $("splat-full-canvas"), $("splat-video"),
      cameraControls, setViewport, reloadAsset);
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
async function reloadAsset() {
  if (!currentAsset) return;
  const run = ++viewing;
  try {
    await renderAsset(currentAsset, run);
  } catch (error) {
    if (run === viewing) {
      loadedId = undefined;
      setViewport(error.message || "The browser could not render this Gaussian PLY.");
    }
  }
}
$("camera-fov").addEventListener("input", (event) => viewer?.setFov(Number(event.target.value)));
$("camera-mesh").addEventListener("change", (event) => viewer?.setMeshVisible(event.target.checked));
$("camera-mode").addEventListener("change", (event) => {
  const mode = event.target.value;
  viewer?.setMode(mode);
  $("camera-help").textContent = mode === "fly"
    ? "Drag or use arrow keys to look. W/S moves forward and back, A/D moves sideways, R/F moves vertically, and Q/E rolls."
    : "Drag to orbit, right-drag to pan, and scroll to dolly. With the viewer focused, use arrow keys to orbit and A/D, R/F, W/S to pan and dolly.";
});

function renderField(key, spec) {
  const setting = node("div", null, spec.kind === "boolean" ? "splat-setting-check" : "control");
  const label = node("label", spec.label);
  let input;
  if (spec.kind === "choice") {
    input = node("select");
    input.replaceChildren(...spec.choices.map((value) => new Option(formatter.format(value), String(value))));
  } else if (spec.kind === "textarea") {
    input = node("textarea");
    input.rows = 4;
  } else {
    input = node("input");
    input.type = ({ boolean: "checkbox", integer: "number", number: "number" })[spec.kind] ?? "text";
    if (spec.min != null && input.type === "number") input.min = String(spec.min);
    if (spec.max != null && input.type === "number") input.max = String(spec.max);
    if (input.type === "number") input.step = spec.kind === "integer" ? "1" : "any";
    if (spec.kind === "path") input.autocomplete = "off";
  }
  input.id = `splat-setting-${key}`;
  input.name = key;
  label.htmlFor = input.id;
  input.required = !!spec.required || ["integer", "number"].includes(spec.kind)
    || (spec.kind === "list" && !spec.allow_empty);
  if (spec.kind === "boolean") {
    input.checked = spec.default;
    setting.append(input, label);
  } else {
    input.value = Array.isArray(spec.default) ? spec.default.join(", ") : String(spec.default);
    setting.append(label, input);
  }
  if (spec.hint) {
    const hint = node("small", spec.hint, "muted");
    hint.id = `splat-hint-${key}`;
    input.setAttribute("aria-describedby", hint.id);
    setting.append(hint);
  }
  const choices = methods.choices[key];
  if (spec.kind === "path" && choices?.length) {
    const options = node("datalist");
    options.id = `splat-options-${key}`;
    options.replaceChildren(...choices.map((value) => new Option(value)));
    input.setAttribute("list", options.id);
    setting.append(options);
  }
  fields.set(key, { spec, input });
  return setting;
}

function currentMethod() {
  return methods?.methods[$("splat-method").value];
}

function applyPreset() {
  const method = currentMethod();
  const label = $("splat-preset").value;
  const preset = method.presets[label];
  $("splat-name").value = preset ? label : method.label.split(" · ")[0];
  $("splat-prompt").value = preset?.prompt ?? "";
  $("splat-seed").value = preset?.seed ?? 42;
}

function renderSettings() {
  const method = currentMethod();
  const settings = $("splat-settings");
  const inputs = $("splat-input-fields");
  settings.replaceChildren();
  inputs.replaceChildren();
  fields.clear();
  for (const [key, spec] of Object.entries(method.fields)) {
    const mainInput = key === "image" || spec.required && spec.kind === "path";
    (mainInput ? inputs : settings).append(renderField(key, spec));
  }
  fields.get("image")?.input.addEventListener("input", generationState);
  $("splat-input-directory").hidden = ![...fields.values()].some(({ spec }) => spec.kind === "path");
  generationState();
}

function selectMethod() {
  const method = currentMethod();
  if (!method) return;
  const names = Object.keys(method.presets);
  $("splat-preset").replaceChildren(...names.map((name) => new Option(name, name)));
  $("splat-preset-control").hidden = !names.length;
  $("splat-prompt-control").hidden = !names.length;
  applyPreset();
  renderSettings();
  formMessage("");
}

function generationState() {
  const method = currentMethod();
  const needsIris = fields.has("image") && !fields.get("image").input.value.trim();
  const missing = method ? (needsIris ? method.iris_missing : method.missing) : [];
  $("splat-model-setup").hidden = !missing.length;
  $("splat-setup-paths").replaceChildren(...missing.map((path) => node("li", path)));
  $("splat-start").disabled = !connected || !method || submitting || !!missing.length;
}

function readSetting(spec, input) {
  if (spec.kind === "boolean") return input.checked;
  if (spec.kind === "number" || spec.kind === "integer") return input.valueAsNumber;
  if (spec.kind === "choice") return typeof spec.default === "number" ? Number(input.value) : input.value;
  const value = input.value.trim();
  if (spec.kind === "list") {
    if (!value && spec.allow_empty) return [];
    const numbers = value.split(/[\s,]+/).filter(Boolean).map(Number);
    if (!numbers.length || numbers.some((number) => !Number.isFinite(number))) {
      throw new Error(`Enter a comma-separated list of numbers for ${spec.label.toLowerCase()}.`);
    }
    return numbers;
  }
  return value;
}

$("splat-method").addEventListener("change", selectMethod);
$("splat-preset").addEventListener("change", applyPreset);
$("splat-defaults").addEventListener("click", renderSettings);
$("splat-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  submitting = true;
  generationState();
  try {
    const job = await request("/api/splats/batches", {
      method: $("splat-method").value, label: $("splat-name").value, prompt: $("splat-prompt").value,
      count: $("splat-count").valueAsNumber, seed: $("splat-seed").valueAsNumber, seed_step: $("splat-step").valueAsNumber,
      settings: Object.fromEntries([...fields].map(([name, { spec, input }]) => [name, readSetting(spec, input)])),
    });
    formMessage(`Queued ${formatter.format(job.count)} ${job.count === 1 ? "asset" : "assets"}.`);
  } catch (error) {
    formMessage(error.message, true);
  } finally {
    submitting = false;
    generationState();
  }
});

async function readMethods() {
  try {
    methods = await request("/api/splats/methods");
    $("splat-method").replaceChildren(...Object.entries(methods.methods).map(([id, method]) => new Option(method.label, id)));
    $("splat-method").value = methods.default;
    $("splat-input-directory").textContent = `Input folder ${methods.inputs}`;
    selectMethod();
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

readMethods();
socket.connect();
