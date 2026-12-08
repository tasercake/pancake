import { VirtualRail } from "./rail.js";
import { ScoreExplanation } from "./score-explanation.js";
import { ScoreOverlay } from "./score-overlay.js";
import { RatingAutosave } from "./rating-autosave.js";
import { WorkspaceSocket } from "./workspace-socket.js";
import { ViewHistory, readEvaluation, restoreEvaluation } from "./view-state.js";

const $ = (id) => document.getElementById(id);
const number = new Intl.NumberFormat();
const date = new Intl.DateTimeFormat(undefined, {
  month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit",
});
const savedTime = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
const viewUrl = new ViewHistory(window);
const tools = new Map();
const runStates = {
  running: "Stacking in progress", completed: "Stacking complete", completed_with_errors: "Stacking finished with failures",
  cancelled: "Stacking stopped", interrupted: "Stacking interrupted", error: "Stacking failed",
};
const unavailable = {
  outside_scope: ["No output for this scene", "Use Run stackers to add this scene to the evaluation."],
  pending: ["Output pending", "It will appear here when the stacker finishes."],
  failed: ["Stacker failed", ""],
  unfinished: ["Output unfinished", "This run ended before this output was available."],
  different_source: ["Dataset snapshot changed", "Run this scene again with the current source images."],
  missing_file: ["Output file missing", "Restore the saved TIFF or run this scene again."],
};
const catalogStages = {
  connecting: ["Connecting to Stackroom", "Waiting for live workspace status."],
  discovering: ["Finding local datasets", "Reading the configured dataset sources."],
  checking: ["Checking local files", "Looking for downloaded originals."],
  verifying: ["Verifying file checksums", ""],
  archive: ["Inspecting archive contents", ""],
  indexing: ["Building the scene catalog", ""],
  finishing: ["Finalizing the scene catalog", "Preparing the scene list."],
};

let scenes = [], visible = [], runs = [], scene = null, details = null;
let sourceIndex = 0, referenceIndex = 0, runId = "", stackerId = "", formKey = "";
let restoringView = null, runsLoaded = false, benchmarkTarget = null;
let comparisonReference, comparisonHoldKey = "";
let sceneRequest, scoreRevision, stopping = "";
let startingRun = false;
let warmupTimer, warming = [];
let catalogRevision = -1, catalogLoading = true, lastDownload, rateTimeout, startingDownload = false;
let catalogProgress = { phase: "connecting" }, catalogNotice = null;
let catalogDatasets = new Map();
let outputLoading = false;
let runOptions = "", outputState = "", candidateState = "";
let candidateScore = null, candidatePreview = null;
let activeImage = null, imageVersion = "";
const readyThumbs = new Map();
const panelImages = new WeakMap();
const HOVER_EXIT_DELAY = 100;
const ACCENT_KEY = "bokehforge.review.accent";
const DEFAULT_ACCENT = "#ffffff";
let localAccent = DEFAULT_ACCENT;
const CHANNEL_WEIGHTS = [0.2126, 0.7152, 0.0722];

function datasetName(id) {
  return catalogDatasets.get(id) ?? id;
}

function luminance(channels) {
  return channels.reduce((result, value, index) => {
    const srgb = value / 255;
    const linear = srgb <= 0.04045 ? srgb / 12.92 : ((srgb + 0.055) / 1.055) ** 2.4;
    return result + linear * CHANNEL_WEIGHTS[index];
  }, 0);
}

function applyAccent(value) {
  const channels = value.match(/[a-f0-9]{2}/gi).map((pair) => parseInt(pair, 16));
  const field = luminance([0x34, 0x34, 0x34]);
  let applied = channels;
  for (let step = 1; (luminance(applied) + 0.05) / (field + 0.05) < 4.5; step++) {
    applied = channels.map((value) => Math.round(value + (255 - value) * step / 255));
  }
  const light = luminance(applied) + 0.05;
  const ink = light / 0.05 >= 1.05 / light ? "#000000" : "#ffffff";
  const accent = "#" + applied.map((part) => part.toString(16).padStart(2, "0")).join("");
  document.documentElement.style.setProperty("--accent", accent);
  document.documentElement.style.setProperty("--accent-ink", ink);
}

function configureAppearance() {
  const input = $("accent-color");
  try {
    const stored = localStorage.getItem(ACCENT_KEY);
    if (/^#[a-f0-9]{6}$/i.test(stored ?? "")) localAccent = stored;
  } catch {
    // The picker still works for this page if the browser blocks storage.
  }
  const save = () => {
    applyAccent(input.value);
    localAccent = input.value;
    try {
      localStorage.setItem(ACCENT_KEY, input.value);
    } catch {
      // Some browsers disable storage for local origins.
    }
    remember();
  };
  input.oninput = () => {
    applyAccent(input.value);
    remember("continuous");
  };
  input.onchange = save;
  $("reset-accent").onclick = () => {
    input.value = DEFAULT_ACCENT;
    save();
  };
  $("open-appearance").onclick = () => navigate(() => $("appearance").showModal());
}

function stackerLabel(id) {
  const name = id?.split("@", 1)[0];
  return tools.get(name)?.label ?? ({ zerene: "Zerene Stacker", helicon: "Helicon Focus", pancake: "Pancake Stacker",
    openfocus: "OpenFocus", shinestacker: "ShineStacker" })[name] ?? name;
}

function outputDescription(output) {
  const settings = tools.get(output.stacker_name)?.options ?? {};
  const changed = Object.entries(output.options ?? {}).flatMap(([name, value]) => {
    const setting = settings[name];
    if (name === "method" || !setting || value === setting.default ||
        (setting.when && ![].concat(setting.when[1]).includes(output.options[setting.when[0]]))) return [];
    const label = setting.choices?.[value] ?? (typeof value === "boolean" ? (value ? "On" : "Off") : value);
    return [`${setting.label} ${label}`];
  });
  const build = output.stacker_version ? `Build ${output.stacker_version.slice(0, 12)}` :
    output.status === "ready" ? "Legacy output" : "";
  return [output.method, ...changed, build].filter(Boolean).join(" · ");
}

function outputLabel(output) {
  return [stackerLabel(output.stacker), outputDescription(output)].filter(Boolean).join(" · ");
}

function url(path, params = {}) {
  return path + "?" + new URLSearchParams(params);
}

async function api(path, body, { signal } = {}) {
  const response = await fetch(path, body === undefined ? { signal } : {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body),
  });
  const result = await response.json();
  if (!response.ok) throw new Error(result.error);
  return result;
}

function part(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function showMessage(node, message) {
  node.textContent = message;
  node.hidden = !message;
}

function roundUnit(value) {
  return Math.round(Math.min(1, Math.max(0, value)) * 100000) / 100000;
}

function lightboxViewState() {
  if (!activeImage?.gallery.scene || !$("image-dialog").open) return null;
  const { params, gallery, actual, scale } = activeImage;
  const { u, v } = lightboxAnchor();
  return {
    scene: gallery.scene,
    run: gallery.run || null,
    reference: gallery.referenceFrame?.id ?? null,
    image: params.frame ? { kind: "frame", id: params.frame } : { kind: "output", id: params.stacker },
    zoom: Math.round(scale * 100000) / 100000,
    pixels: actual,
    u: roundUnit(u),
    v: roundUnit(v),
    swipe: gallery.swipe,
    split: roundUnit(gallery.split),
    explain: lightboxExplanation.open,
    details: lightboxExplanation.expandedDetails(),
    benchmark: $("benchmark-details").open ? benchmarkTarget : null,
  };
}

function remember(mode = "replace") {
  if (restoringView) return;
  viewUrl.write({
    dataset: $("dataset").value || null,
    scene: scene?.id ?? null,
    run: runId || null,
    stacker: stackerId || null,
    source: filmRail.items[sourceIndex]?.frame.id ?? null,
    reference: comparisonReference?.id ?? null,
    sourceCollapsed: $("source-viewport").hidden,
    outputCollapsed: $("output-viewport").hidden,
    overlay: overlaySettings.mode,
    family: overlaySettings.family,
    tiles: overlaySettings.side,
    opacity: overlaySettings.opacity,
    accent: $("accent-color").value,
    scenes: $("scene-browser").matches(":popover-open"),
    details: candidateExplanation.expandedDetails(),
    appearance: $("appearance").open,
    evaluation: $("new-run").open ? readEvaluation($("run-form")) : null,
    lightbox: lightboxViewState(),
  }, mode);
}

function navigate(action, mode = "push") {
  if (restoringView) {
    restoringView.controller.abort();
    restoringView = null;
  }
  if (mode === "push") viewUrl.flush();
  action();
  remember(mode);
}

function setViewerCollapsed(viewer, collapsed) {
  const button = $(viewer + "-viewer-toggle");
  const viewport = $(viewer + "-viewport");
  if (collapsed && viewport.contains(document.activeElement)) button.focus({ preventScroll: true });
  viewport.hidden = collapsed;
  button.setAttribute("aria-expanded", String(!collapsed));
  button.title = `${collapsed ? "Expand" : "Collapse"} ${viewer} viewer`;
  button.setAttribute("aria-label", button.title);
}

function restoreView(state) {
  clearMainHovers();
  setViewerCollapsed("source", state.sourceCollapsed);
  setViewerCollapsed("output", state.outputCollapsed);
  restoringView?.controller.abort();
  restoringView = { state, controller: new AbortController(), started: false, finishing: false };
  for (const id of ["benchmark-details", "image-dialog", "appearance", "new-run"]) {
    if ($(id).open) $(id).close();
  }
  discardLightbox();
  $("scene-browser").hidePopover();
  candidateOverlay.hideTooltip();
  lightboxOverlay.hideTooltip();
  $("accent-color").value = state.accent ?? localAccent;
  applyAccent($("accent-color").value);
  if (state.appearance) $("appearance").showModal();
  candidateExplanation.setExpandedDetails(state.details);
  Object.assign(overlaySettings, { mode: state.overlay, family: state.family, side: state.tiles, opacity: state.opacity });
  candidateOverlay.paint();
  lightboxOverlay.paint();
  beginRestore();
}

function beginRestore() {
  const restore = restoringView;
  if (!restore || restore.started || !runsLoaded || !scenes.length) return;
  const { state } = restore;
  const waitingForScene = state.scene && !scenes.some(item => item.id === state.scene);
  const waitingForDataset = state.dataset && !scenes.some(item => item.dataset === state.dataset);
  if (catalogLoading && (waitingForScene || waitingForDataset)) return;
  restore.started = true;
  const dataset = $("dataset");
  dataset.value = state.dataset ?? "";
  if (dataset.selectedIndex < 0 || (dataset.value && !scenes.some(item => item.dataset === dataset.value))) {
    dataset.value = "";
  }
  const run = runs.find(item => item.id === state.run)?.id ?? runs[0]?.id ?? "";
  if (run !== runId) {
    details = null;
    outputLoading = true;
  }
  runId = run;
  stackerId = state.stacker ?? "";
  renderRuns();
  const previousScene = scene?.id;
  filterScenes(state.scene);
  if (scene?.id !== previousScene) return;
  if (!details) {
    renderOutput();
    loadScene();
    return;
  }
  sceneRequest?.abort();
  sceneRequest = null;
  restoreScenePicks(state);
  renderOutput();
  finishRestore(restore);
}

function restoreScenePicks(state) {
  referenceIndex = Math.max(0, details.references.findIndex(frame => frame.id === state.reference));
  renderReference();
  const index = filmRail.items.findIndex(item => item.frame.id === state.source);
  selectSource(index < 0 ? Number(Boolean(comparisonReference)) : index);
}

async function finishRestore(restore) {
  if (restoringView !== restore || restore.finishing) return;
  restore.finishing = true;
  const { state, controller: { signal } } = restore;
  if (state.lightbox) await restoreLightbox(state.lightbox, signal);
  if (signal.aborted) return;
  if (!$("image-dialog").open && !$("appearance").open) {
    if (state.evaluation && (!state.evaluation.run || runs.some(run => run.id === state.evaluation.run))) {
      openRunDialog(state.evaluation.run, state.evaluation);
    }
    else if (state.scenes) $("scene-browser").showPopover({ source: $("show-scenes") });
  }
  restoringView = null;
  remember();
}

function placeholder(well, title, description, log) {
  clearImageRequest(well);
  const content = part("div", undefined, "empty-image");
  content.append(part("strong", title));
  if (description) content.append(part("div", description));
  if (log) {
    const link = part("a", "View stacker log");
    link.href = log;
    link.target = "_blank";
    link.rel = "noopener";
    content.append(link);
  }
  well.replaceChildren(content);
}

function imageURL(params, size) {
  return url("/api/image", { ...params, size, v: imageVersion });
}

function outputParams(sceneId, run, stacker, revision) {
  const params = { scene: sceneId, run, stacker };
  if (revision) params.rev = revision;
  return params;
}

function previewElement(params, size, { title = "", priority = "auto", lazy = false } = {}) {
  const image = part("img");
  image.alt = title;
  image.decoding = "async";
  image.fetchPriority = priority;
  if (lazy) image.loading = "lazy";
  image.src = imageURL(params, size);
  return image;
}

function createThumbnail(params, alt = "") {
  const key = imageURL(params, "thumb");
  const image = previewElement(params, "thumb", { title: alt, priority: "low", lazy: true });
  image.classList.add("preview-thumb");
  const failed = () => image.classList.add("preview-failed");
  image.addEventListener("load", () => {
    image.decode().then(() => {
      image.classList.add("preview-loaded");
      readyThumbs.delete(key);
      readyThumbs.set(key, image.currentSrc || image.src);
      if (readyThumbs.size > 120) readyThumbs.delete(readyThumbs.keys().next().value);
    }, failed);
  }, { once: true });
  image.addEventListener("error", failed, { once: true });
  return image;
}

function copyPreview(src) {
  const image = part("img");
  image.alt = "";
  image.src = src;
  return image;
}

function decodeHoverThumbnail(thumbnail, signal, reveal) {
  const useThumbnail = () => {
    if (!thumbnail.naturalWidth) return;
    const image = copyPreview(thumbnail.currentSrc || thumbnail.src);
    image.decode().then(() => {
      if (!signal.aborted) reveal(image);
    }, () => {});
  };
  if (thumbnail.complete) useThumbnail();
  else thumbnail.addEventListener("load", useThumbnail, { once: true, signal });
}

class PanelHover {
  constructor(layer, paint, score = null) {
    this.layer = layer;
    this.paint = paint;
    this.score = score;
    this.pending = null;
    this.shown = null;
  }

  preview(entry, thumbnail) {
    if (!entry) {
      this.restore();
      return;
    }
    const key = imageURL(entry.params, "panel");
    clearTimeout(this.timer);
    if (this.pending?.entry.key === key) return;
    this.cancel();
    this.paint();
    if (this.shown?.key === key && this.shown.full) return;

    const controller = new AbortController();
    const { signal } = controller;
    const image = previewElement(entry.params, "panel");
    this.pending = { entry: { ...entry, key }, controller, image };
    let decoded = false;
    const show = (ready, full) => {
      const reveal = () => this.present({ ...entry, key, image: ready, full });
      if (this.score) this.score.overlay.stage("hover", () => this.score.lookup(entry.params), reveal);
      else reveal();
    };
    const cached = readyThumbs.get(imageURL(entry.params, "thumb"));
    const fallback = thumbnail ?? (cached ? copyPreview(cached) : null);
    if (fallback) decodeHoverThumbnail(fallback, signal, ready => {
      if (!decoded && this.shown?.key !== key) show(ready, false);
    });
    image.decode().then(() => {
      if (signal.aborted) return;
      decoded = true;
      show(image, true);
    }, () => {});
  }

  present(preview) {
    if (this.shown !== preview) {
      this.shown = preview;
      this.layer.hidden = !preview;
      this.layer.replaceChildren(...(preview ? [preview.image] : []));
    }
    this.paint();
  }

  cancel() {
    clearTimeout(this.timer);
    this.score?.overlay.cancelPresentation("hover");
    const pending = this.pending;
    this.pending = null;
    pending?.controller.abort();
    if (pending && !pending.image.complete) pending.image.removeAttribute("src");
  }

  clear() {
    this.cancel();
    this.present(null);
  }

  take(key) {
    const preview = this.shown?.key === key ? this.shown : null;
    this.clear();
    return preview;
  }

  restore() {
    this.cancel();
    if (this.shown && this.score) {
      this.score.overlay.stage("hover", this.score.selected, () => this.present(null));
    } else {
      this.present(null);
    }
  }

  scheduleRestore() {
    clearTimeout(this.timer);
    if (this.pending || this.shown) this.timer = setTimeout(() => this.restore(), HOVER_EXIT_DELAY);
  }
}

function trackPanelHover(element, panel, entry, thumbnail) {
  element.addEventListener("pointerenter", event => {
    if (event.pointerType !== "touch" && !event.buttons) panel.preview(entry(), thumbnail);
  });
  element.addEventListener("pointerleave", event => {
    if (event.pointerType !== "touch") panel.scheduleRestore();
  });
}

function prefetchImage(params) {
  const pending = new AbortController();
  fetch(imageURL(params, "panel"), {
    signal: pending.signal, priority: "low", headers: { "X-BokehForge-Prefetch": "1" },
  }).then((response) => response.ok && response.arrayBuffer()).catch(() => {});
  return () => pending.abort();
}

function clearImageRequest(well) {
  if (well === $("candidate-image")) candidateOverlay.cancelPresentation("image");
  const request = panelImages.get(well);
  panelImages.delete(well);
  if (request && !request.image.isConnected) request.image.removeAttribute("src");
}

function holdPanelImage(well) {
  clearImageRequest(well);
  const button = well.querySelector(".pane-image-button");
  if (button) {
    button.setAttribute("aria-disabled", "true");
    button.onclick = null;
  } else {
    well.replaceChildren();
  }
  return button;
}

function showImage(well, title, params, priority = "high") {
  const src = imageURL(params, "panel");
  const candidate = well === $("candidate-image");
  const hover = candidate ? candidateHover : well === $("source-image") ? sourceHover : null;
  const current = panelImages.get(well);
  if (current?.src === src && current.button.isConnected) {
    current.title = title;
    if (current.shown) {
      current.button.setAttribute("aria-label", "Inspect " + title);
      current.shown.alt = title;
    }
    return;
  }
  const promoted = hover?.take(src);
  let button = holdPanelImage(well);
  if (!button) {
    button = part("button", undefined, "pane-image-button");
    button.type = "button";
    button.setAttribute("aria-label", "Inspect " + title);
    button.setAttribute("aria-disabled", "true");
    button.append(part("span", "Inspect", "expand"));
    well.append(button);
  }
  const image = promoted?.full ? promoted.image : previewElement(params, "panel", { title, priority });
  const request = { src, button, image, title, shown: null, decoded: false };
  panelImages.set(well, request);
  const reveal = (ready) => {
    if (panelImages.get(well) !== request) return;
    request.decoded = true;
    const show = () => {
      ready.classList.add("pane-preview");
      ready.alt = request.title;
      const old = button.querySelector("img");
      if (old) old.replaceWith(ready);
      else button.prepend(ready);
      request.shown = ready;
      button.classList.add("image-ready");
      button.removeAttribute("aria-disabled");
      button.setAttribute("aria-label", "Inspect " + request.title);
      button.onclick = () => navigate(() => openLightbox(request.title, params, request.shown));
      if (candidate) {
        candidatePreview = { src, params, image: ready, host: button, contain: true };
        paintCandidateOverlay();
      }
    };
    if (candidate) candidateOverlay.stage("image", () => candidateScore, show);
    else show();
  };
  const thumbnail = readyThumbs.get(imageURL(params, "thumb"));
  if (promoted) {
    reveal(promoted.image);
  } else if (thumbnail) {
    const fallback = copyPreview(thumbnail);
    fallback.decode().then(() => {
      if (!request.decoded) reveal(fallback);
    }, () => {});
  }
  if (!promoted?.full) image.decode().then(() => reveal(image), () => {
    if (panelImages.get(well) === request && !request.decoded) {
      placeholder(well, "Image unavailable", "Stackroom could not render this image.");
    }
  });
}

function cancelLightboxRequests(state) {
  lightboxOverlay.cancelPresentation("image");
  for (const image of state.requests) image.removeAttribute("src");
  state.requests.clear();
}

function cancelReferenceRequests(gallery) {
  for (const { image } of Object.values(gallery.referenceImages)) {
    if (!image.complete) image.removeAttribute("src");
  }
}

function lightboxImageKey({ params }) {
  return params.frame ?? params.stacker;
}

function lightboxEntries(gallery, data) {
  const images = data.frames.map((frame, index) => ({
    title: sourceFrameTitle(frame, index), label: String(index + 1), params: { frame: frame.id },
  }));
  for (const output of data.outputs) {
    if (output.status === "ready") images.push({
      title: outputLabel(output),
      params: outputParams(gallery.scene, gallery.run, output.stacker, output.artifact_revision),
    });
  }
  const reference = data.references[gallery.reference];
  for (const [index, frame] of data.references.entries()) {
    if (frame !== reference) images.push({
      title: referenceTitle(frame), label: `Ref. ${index + 1}`, params: { frame: frame.id },
    });
  }
  if (reference) images.push({ title: referenceTitle(reference), label: "Reference", params: { frame: reference.id } });
  return images;
}

function setLightboxGallery(gallery, data) {
  const images = lightboxEntries(gallery, data);
  const reference = data.references[gallery.reference];
  const changed = images.length !== gallery.images.length || images.some((entry, index) =>
    lightboxImageKey(entry) !== lightboxImageKey(gallery.images[index]) || entry.title !== gallery.images[index].title ||
    entry.params.rev !== gallery.images[index].params.rev);
  if (changed) gallery.images = images;
  gallery.benchmarks = new Map(data.outputs.map(({ stacker, benchmark }) => [stacker, benchmark]));
  if (gallery.referenceFrame?.id !== reference?.id) {
    cancelReferenceRequests(gallery);
    gallery.referenceImages = {};
    gallery.referenceLayer.replaceChildren();
    gallery.referenceFrame = reference;
  }
  if (activeImage?.gallery !== gallery) return;
  if (changed) {
    clearTimeout(gallery.hoverTimer);
    clearLightboxHover(gallery);
    fillLightboxStrip(gallery);
    const current = gallery.images[lightboxIndex()];
    if (current && current.params.rev !== activeImage.params.rev) selectLightboxEntry(current);
  }
  paintLightboxOverlays();
}

function openLightbox(title, params, previewImage, sceneId = scene?.id, options = {}) {
  clearMainHovers();
  releaseComparisonReference();
  const previous = activeImage;
  if (previous) closeLightboxRequests(previous);
  const stage = part("div", undefined, "lightbox-stage");
  const surface = part("div", undefined, "lightbox-surface");
  const hoverLayer = part("div", undefined, "lightbox-hover");
  const referenceLayer = part("div", undefined, "lightbox-reference");
  for (const layer of [hoverLayer, referenceLayer]) {
    layer.hidden = true;
    layer.setAttribute("aria-hidden", "true");
  }
  surface.append(hoverLayer, referenceLayer);
  stage.append(surface);
  $("image-view").replaceChildren(stage);
  const entry = { title, label: title, params };
  const run = options.run ?? runId;
  const currentScene = sceneId === scene?.id && run === runId;
  const gallery = {
    scene: sceneId, run, reference: options.reference ?? (currentScene ? referenceIndex : 0), images: [entry],
    surface, hoverLayer, hover: null, referenceLayer, referenceImages: {},
    baseEntry: entry, benchmarks: new Map(), swipe: options.swipe ?? false, split: options.split ?? 0.5, holdKey: "",
  };
  const data = options.data ?? (currentScene ? details : null);
  if (data) setLightboxGallery(gallery, data);
  else if (sceneId) loadLightboxGallery(gallery);
  const dialog = $("image-dialog");
  if (!dialog.open) dialog.showModal();
  showLightboxImage(entry, gallery, stage, previewImage, options.viewport);
  fillLightboxStrip(gallery);
  $("image-view").focus();
}

async function restoreLightbox(saved, signal) {
  if (!scenes.some(item => item.id === saved.scene)) return;
  const run = saved.run && runs.some(item => item.id === saved.run) ? saved.run : "";
  try {
    const data = scene?.id === saved.scene && runId === run && details ? details :
      await api(url("/api/scene", { scene: saved.scene, run }), undefined, { signal });
    if (signal.aborted) return;
    const reference = Math.max(0, data.references.findIndex(frame => frame.id === saved.reference));
    const entry = lightboxEntries({ scene: saved.scene, run, reference }, data).find(({ params }) =>
      (saved.image.kind === "frame" ? params.frame : params.stacker) === saved.image.id);
    if (!entry) return;
    openLightbox(entry.title, entry.params, undefined, saved.scene, {
      run, reference, data, swipe: saved.swipe && Boolean(data.references.length), split: saved.split,
      viewport: { actual: saved.pixels, scale: saved.zoom, position: { u: saved.u, v: saved.v } },
    });
    lightboxExplanation.setExpandedDetails(saved.details);
    lightboxExplanation.setOpen(saved.explain);
    const benchmark = data.outputs.find(output => output.stacker === saved.benchmark)?.benchmark;
    if (benchmark?.status === "invalid_output" && benchmark.score === 0) {
      openBenchmarkReason(saved.benchmark, benchmark.error || invalidDeliveryReason);
    }
  } catch {
    // An unavailable gallery cannot be reconstructed. Keep its workspace view.
  }
}

function lightboxScoresPending(gallery) {
  return [...gallery.benchmarks.values()].some((benchmark) => benchmark?.status === "pending");
}

async function loadLightboxGallery(gallery) {
  const revision = scoreRevision;
  const request = new AbortController();
  gallery.request = request;
  const { signal } = request;
  try {
    const data = await api(url("/api/scene", { scene: gallery.scene, run: gallery.run }), undefined, { signal });
    if (signal.aborted) return;
    setLightboxGallery(gallery, data);
    remember();
    if (revision !== scoreRevision && lightboxScoresPending(gallery)) loadLightboxGallery(gallery);
  } catch {
    // Keep the current preview available if its scene cannot be loaded.
  } finally {
    if (gallery.request === request) gallery.request = null;
  }
}

function lightboxIndex() {
  return activeImage.gallery.images.findIndex((entry) => lightboxImageKey(entry) === lightboxImageKey(activeImage));
}

function fillLightboxStrip(gallery) {
  lightboxRail.setItems(gallery.images);
  lightboxRail.select(lightboxIndex());
}

function moveLightbox(step) {
  const { images } = activeImage.gallery;
  if (images.length < 2) return;
  const index = lightboxIndex();
  const next = index < 0 ? (step > 0 ? 0 : images.length - 1) : (index + step + images.length) % images.length;
  selectLightboxEntry(images[next]);
}

function selectLightboxEntry(entry) {
  const state = activeImage;
  const { gallery, stage } = state;
  clearTimeout(gallery.hoverTimer);
  if (gallery.hover?.entry !== entry) clearLightboxHover(gallery);
  if (lightboxImageKey(state) === lightboxImageKey(entry) && state.params.rev === entry.params.rev) {
    paintLightboxOverlays();
    return;
  }
  const { u, v } = lightboxAnchor();
  cancelLightboxRequests(state);
  // Keep the last rendered image and its label together until the next image loads.
  showLightboxImage(entry, gallery, stage, undefined, {
    image: state.image, scale: state.scale, actual: state.actual, position: { u, v },
  });
  lightboxRail.select(lightboxIndex());
}

function scheduleLightboxHoverReset(gallery) {
  clearTimeout(gallery.hoverTimer);
  if (!gallery.hover) return;
  gallery.hoverTimer = setTimeout(() => {
    if (activeImage?.gallery !== gallery || !$("image-dialog").open) return;
    restoreLightboxBase(gallery);
  }, HOVER_EXIT_DELAY);
}

function previewLightboxEntry(entry, thumbnail) {
  const { gallery } = activeImage;
  if (lightboxImageKey(entry) === lightboxImageKey(activeImage)) {
    if (gallery.hover) restoreLightboxBase(gallery);
    return;
  }
  const shown = gallery.hover?.shown;
  clearLightboxHover(gallery);
  const hover = { entry, shown, request: null, events: new AbortController(), unavailable: false };
  gallery.hover = hover;
  decodeHoverThumbnail(thumbnail, hover.events.signal, image => {
    if (!hover.decoded && hover.shown?.entry !== entry) stageLightboxHover(gallery, hover, image);
  });
  requestLightboxHover();
  paintLightboxOverlays();
}

function requestLightboxHover() {
  const state = activeImage;
  const hover = state.gallery.hover;
  if (!hover || hover.events.signal.aborted) return;
  const variant = state.actual || state.scale > 1 ? "native" : "fit";
  if (hover.variant === variant || hover.variant === "native") return;
  hover.variant = variant;
  hover.unavailable = false;
  if (hover.request && !hover.request.complete) hover.request.removeAttribute("src");
  const image = previewElement(hover.entry.params, variant);
  hover.request = image;
  const { signal } = hover.events;
  image.decode().then(() => {
    if (signal.aborted || hover.request !== image) return;
    hover.decoded = true;
    stageLightboxHover(state.gallery, hover, image);
  }, () => {
    if (signal.aborted || hover.request !== image) return;
    hover.unavailable = true;
    paintLightboxOverlays();
  });
}

function stageLightboxHover(gallery, hover, image) {
  lightboxOverlay.stage("hover", () => lightboxScore(gallery, hover.entry), () => {
    hover.shown = { entry: hover.entry, image };
    paintLightboxOverlays();
  });
}

function stopLightboxHover(hover) {
  lightboxOverlay.cancelPresentation("hover");
  hover.events.abort();
  if (hover.request && !hover.request.complete) hover.request.removeAttribute("src");
}

function clearLightboxHover(gallery) {
  if (!gallery.hover) return;
  stopLightboxHover(gallery.hover);
  gallery.hover = null;
}

function restoreLightboxBase(gallery) {
  if (!gallery.hover) return;
  stopLightboxHover(gallery.hover);
  lightboxOverlay.stage("hover", () => lightboxScore(gallery, gallery.baseEntry), () => {
    gallery.hover = null;
    paintLightboxOverlays();
  });
}

function setLightboxTitle(title) {
  const heading = $("image-title");
  if (heading.textContent !== title) {
    heading.textContent = title;
    heading.title = title;
  }
}

function lightboxScore(gallery, { params }) {
  const recorded = gallery.benchmarks.get(params.stacker);
  return { params, benchmark: recorded?.artifact_revision === params.rev ? recorded : null };
}

function setLightboxImage(state, image) {
  const { gallery, entry } = state;
  lightboxOverlay.stage("image", () => lightboxScore(gallery, entry), () => {
    const anchor = lightboxAnchor();
    if (state.image) state.image.replaceWith(image);
    else gallery.surface.prepend(image);
    state.image = image;
    gallery.baseEntry = entry;
    const hover = gallery.hover;
    if (hover && lightboxImageKey(hover.entry) === lightboxImageKey(state)) clearLightboxHover(gallery);
    paintLightbox(anchor);
  });
}

function showLightboxImage(entry, gallery, stage, previewImage, viewport = {}) {
  const { title, params } = entry;
  const state = {
    entry, title, params, gallery, stage, image: null, requests: new Set(), scale: 1,
    actual: false, position: null, nativeRequested: false, nativeLoaded: false, error: "",
    ...viewport,
  };
  activeImage = state;
  if (!state.image) gallery.baseEntry = entry;
  const fallback = !state.image && ((previewImage?.complete && previewImage.naturalWidth &&
                    (previewImage.currentSrc || previewImage.src)) ||
    readyThumbs.get(imageURL(params, "thumb")));
  if (fallback) {
    const image = copyPreview(fallback);
    image.alt = title;
    state.requests.add(image);
    image.decode().then(() => {
      state.requests.delete(image);
      if (activeImage !== state || state.image) return;
      setLightboxImage(state, image);
    }, () => state.requests.delete(image));
  }
  requestLightbox(state.actual || state.scale > 1 ? "native" : "fit");
}

function lightboxAnchor(x, y) {
  const state = activeImage;
  const view = $("image-view");
  const rect = view.getBoundingClientRect();
  const position = x === undefined && y === undefined ? state.position : null;
  x ??= rect.left + view.clientWidth / 2;
  y ??= rect.top + view.clientHeight / 2;
  const image = state.image?.getBoundingClientRect();
  return {
    x: x - rect.left, y: y - rect.top,
    u: position?.u ?? (image?.width ? (x - image.left) / image.width : 0.5),
    v: position?.v ?? (image?.height ? (y - image.top) / image.height : 0.5),
  };
}

function paintLightbox(anchor = lightboxAnchor()) {
  const state = activeImage;
  const view = $("image-view");
  const image = state.image;
  $("image-fit").disabled = state.scale === 1 && !state.actual;
  $("zoom-out").disabled = $("image-fit").disabled;
  $("zoom-in").disabled = state.scale >= 12;
  $("pixel-mode").setAttribute("aria-pressed", state.actual);
  requestLightboxHover();
  if (!image?.naturalWidth) {
    paintLightboxOverlays();
    return;
  }
  const wide = view.clientWidth, tall = view.clientHeight;
  const fit = Math.min(1, wide / image.naturalWidth, tall / image.naturalHeight);
  const scale = state.actual ? 1 : fit * state.scale;
  const width = Math.round(image.naturalWidth * scale);
  const height = Math.round(image.naturalHeight * scale);
  image.style.width = width + "px";
  image.style.height = height + "px";
  state.stage.style.width = Math.max(wide, width) + "px";
  state.stage.style.height = Math.max(tall, height) + "px";
  view.classList.toggle("pannable", width > wide || height > tall);
  view.scrollLeft = Math.max(0, wide - width) / 2 + width * anchor.u - anchor.x;
  view.scrollTop = Math.max(0, tall - height) / 2 + height * anchor.v - anchor.y;
  paintLightboxOverlays();
}

function requestLightbox(variant) {
  const state = activeImage;
  const native = variant === "native";
  if (native && (state.nativeRequested || state.nativeLoaded)) return;
  if (native) state.nativeRequested = true;
  state.error = "";
  paintLightbox();
  const image = previewElement(state.params, variant, { title: state.title, priority: "high" });
  state.requests.add(image);
  image.decode().then(() => {
    state.requests.delete(image);
    if (activeImage !== state || (!native && state.nativeLoaded)) return;
    if (native) state.nativeLoaded = true;
    state.error = "";
    setLightboxImage(state, image);
  }, () => {
    state.requests.delete(image);
    if (activeImage !== state || (!native && state.nativeLoaded)) return;
    if (native) state.nativeRequested = false;
    state.error = native ? "Full resolution unavailable" : "Image unavailable";
    paintLightbox();
  });
}

function requestReference(gallery, variant, priority) {
  if (gallery.referenceImages[variant]) return;
  const image = previewElement({ frame: gallery.referenceFrame.id }, variant, { priority });
  const request = { image, ready: false, failed: false };
  gallery.referenceImages[variant] = request;
  const changed = () => {
    if (activeImage?.gallery === gallery && gallery.referenceImages[variant] === request) paintLightboxOverlays();
  };
  image.decode().then(() => {
    request.ready = true;
    changed();
  }, () => {
    request.failed = true;
    changed();
  });
}

function visibleLightboxImage(gallery) {
  const view = $("image-view").getBoundingClientRect();
  const image = gallery.surface.getBoundingClientRect();
  const left = Math.max(view.left, image.left);
  const right = Math.min(view.right, image.right);
  const top = Math.max(view.top, image.top);
  const bottom = Math.min(view.bottom, image.bottom);
  return { view, image, left, right, top, bottom };
}

function paintLightboxOverlays() {
  const state = activeImage;
  if (!state) return;
  const { gallery } = state;
  const held = Boolean(gallery.holdKey);
  const comparing = held || gallery.swipe;
  const hover = gallery.hover;
  const shown = hover?.shown;
  const previewing = Boolean(shown && state.image);
  gallery.hoverLayer.hidden = !previewing;
  if (previewing && gallery.hoverLayer.firstChild !== shown.image) gallery.hoverLayer.replaceChildren(shown.image);
  else if (!previewing && gallery.hoverLayer.firstChild) gallery.hoverLayer.replaceChildren();
  const reference = gallery.referenceFrame;
  const toggle = $("reference-swipe");
  toggle.disabled = !reference;
  toggle.setAttribute("aria-pressed", gallery.swipe);
  toggle.title = reference ? "Drag the divider or hold . to see the reference" : "This scene has no reference";
  if (reference) {
    requestReference(gallery, "fit", comparing ? "high" : "low");
    if (comparing && (state.actual || state.scale > 1)) requestReference(gallery, "native", "high");
  }
  const { fit, native } = gallery.referenceImages;
  const overlay = native?.ready ? native.image : fit?.ready ? fit.image : null;
  const showing = comparing && overlay && state.image;
  const layer = gallery.referenceLayer;
  const divider = $("reference-divider");
  layer.hidden = !showing;
  divider.hidden = !showing || held;
  const entry = previewing ? shown.entry : gallery.baseEntry;
  const viewingReference = held && showing;
  const score = lightboxScore(gallery, entry);
  setLightboxTitle(viewingReference ? referenceTitle(reference) : entry.title);
  renderLightboxBenchmark(viewingReference ? null : score.benchmark, entry.params.stacker);
  let status = state.error;
  if (hover) status = hover.unavailable && shown?.entry !== hover.entry ? "Preview unavailable" : "";
  if (comparing && !overlay && fit?.failed && (!native || native.failed)) status = "Reference unavailable";
  if ($("lightbox-status").textContent !== status) $("lightbox-status").textContent = status;
  let clipLeft;
  if (showing) {
    if (layer.firstChild !== overlay) layer.replaceChildren(overlay);
    if (held) {
      layer.style.clipPath = "none";
    } else {
      const { view, image, left, right, top, bottom } = visibleLightboxImage(gallery);
      const edge = left + (right - left) * gallery.split;
      const cut = Math.min(1, Math.max(0, (edge - image.left) / image.width));
      layer.style.clipPath = `inset(0 ${100 * (1 - cut)}% 0 0)`;
      divider.style.left = `${edge - view.left}px`;
      divider.style.top = `${top - view.top}px`;
      divider.style.height = `${Math.max(0, bottom - top)}px`;
      $("reference-slider").setAttribute("aria-valuenow", Math.round(gallery.split * 100));
      clipLeft = edge;
    }
  }
  const output = state.params.stacker ? lightboxScore(gallery, state.entry) : null;
  const context = viewingReference ? null : {
    ...score, host: gallery.surface,
    image: previewing ? shown.image : state.image, contain: previewing, clipLeft,
  };
  lightboxExplanation.update(context);
  lightboxOverlay.update(output, context);
}

function closeLightboxRequests(state) {
  clearTimeout(state.gallery.hoverTimer);
  cancelLightboxRequests(state);
  clearLightboxHover(state.gallery);
  cancelReferenceRequests(state.gallery);
  state.gallery.request?.abort();
}

function releaseReference(event) {
  const gallery = activeImage?.gallery;
  if (!gallery?.holdKey || (event && gallery.holdKey !== (event.code || event.key))) return;
  gallery.holdKey = "";
  paintLightboxOverlays();
}

function zoomLightbox(scale, x, y) {
  const state = activeImage;
  const anchor = lightboxAnchor(x, y);
  state.position = null;
  state.actual = false;
  state.scale = Math.max(1, Math.min(12, scale));
  if (state.scale > 1) requestLightbox("native");
  paintLightbox(anchor);
  remember("continuous");
}

function lightboxScale() {
  const state = activeImage;
  if (!state.actual || !state.image) return state.scale;
  const view = $("image-view");
  return Math.max(1, state.image.naturalWidth / view.clientWidth, state.image.naturalHeight / view.clientHeight);
}

function setPixelMode(actual) {
  if (!actual) {
    zoomLightbox(1);
    return;
  }
  activeImage.position = null;
  activeImage.actual = true;
  requestLightbox("native");
  paintLightbox();
  remember("continuous");
}

function railItem(className) {
  const item = part("div", undefined, "rail-item " + className);
  item.setAttribute("role", "listitem");
  return item;
}

function extendThumbnailTarget(tile, button) {
  tile.addEventListener("click", (event) => {
    if (event.target.closest("button")) return;
    button.focus({ preventScroll: true });
    button.click();
  });
}

function inspectButton(title, params, image, sceneId) {
  const button = part("button", undefined, "inspect-thumb");
  button.type = "button";
  button.title = "Inspect " + title;
  button.setAttribute("aria-label", button.title);
  button.onclick = () => navigate(() => openLightbox(title, params, image, sceneId));
  return button;
}

function sceneEntry(item, index) {
  const row = railItem("scene-row");
  const button = part("button", undefined, "scene-entry");
  button.type = "button";
  button.title = item.name;
  button.onclick = () => navigate(() => goTo(index));
  const params = { frame: item.preview_frame };
  const image = createThumbnail(params);
  const preview = part("span", undefined, "scene-preview preview-thumbnail");
  preview.append(image);
  const text = part("span", undefined, "scene-entry-text");
  text.append(part("strong", item.name), part("small", `${datasetName(item.dataset)} · ${number.format(item.frames)} frames`));
  button.append(preview, text);
  const inspect = inspectButton(`scene preview · ${item.name}`, params, image, item.id);
  preview.ondblclick = inspect.onclick;
  row.append(button, inspect);
  return row;
}

function sourceEntry(item, index) {
  const { frame, frameIndex } = item;
  const reference = frameIndex === undefined;
  const tile = railItem(reference ? "frame-tile reference-tile" : "frame-tile");
  const title = reference ? referenceTitle(frame) : sourceFrameTitle(frame, frameIndex);
  tile.title = title;
  const button = part("button", undefined, "thumb preview-thumbnail");
  button.type = "button";
  button.setAttribute("aria-label", title);
  button.onclick = () => navigate(() => selectSource(index));
  const params = { frame: frame.id };
  const image = createThumbnail(params);
  button.append(image, part("span", reference ? "Reference" : String(frameIndex + 1).padStart(3, "0")));
  const inspect = inspectButton(title, params, image);
  trackPanelHover(tile, sourceHover, () => index === sourceIndex ? null : { params, item }, image);
  button.ondblclick = inspect.onclick;
  const filename = part("span", frame.name, "frame-filename");
  filename.setAttribute("aria-hidden", "true");
  filename.title = frame.name;
  tile.append(button, inspect, filename);
  extendThumbnailTarget(tile, button);
  return tile;
}

function lightboxStripEntry(entry) {
  const gallery = activeImage.gallery;
  const tile = railItem("lightbox-tile");
  tile.title = entry.title;
  const button = part("button", undefined, "thumb preview-thumbnail");
  button.type = "button";
  button.setAttribute("aria-label", entry.title);
  const thumbnail = createThumbnail(entry.params);
  button.append(thumbnail, part("span", entry.label ?? entry.title));
  tile.addEventListener("pointerenter", (event) => {
    if (event.pointerType !== "touch" && !event.buttons && activeImage?.gallery === gallery) {
      clearTimeout(gallery.hoverTimer);
      if (gallery.hover?.entry !== entry) previewLightboxEntry(entry, thumbnail);
    }
  });
  tile.addEventListener("pointerleave", (event) => {
    if (event.pointerType !== "touch" && activeImage?.gallery === gallery) {
      scheduleLightboxHoverReset(gallery);
    }
  });
  button.onclick = () => {
    if (activeImage?.gallery === gallery) navigate(() => selectLightboxEntry(entry));
  };
  tile.append(button);
  extendThumbnailTarget(tile, button);
  return tile;
}

function filterScenes(requested) {
  const dataset = $("dataset").value;
  visible = dataset ? scenes.filter((item) => item.dataset === dataset) : scenes;
  sceneRail.setItems(visible);
  $("sidebar-count").textContent = number.format(visible.length);
  const current = visible.findIndex((item) => item.id === requested);
  goTo(Math.max(current, 0));
}

function goTo(position) {
  if (!visible.length || !Number.isFinite(position)) return;
  const index = Math.min(Math.max(Math.trunc(position), 0), visible.length - 1);
  const next = visible[index];
  sceneRail.select(index);
  $("scene-position").textContent = `Scene ${number.format(index + 1)} of ${number.format(visible.length)}`;
  $("scene-name").textContent = next.name;
  $("active-scene-name").textContent = next.name;
  $("active-scene").title = next.name;
  $("scene-meta").textContent = `${datasetName(next.dataset)} · ${number.format(next.frames)} source frames`;
  $("jump").value = index + 1;
  $("jump").max = visible.length;
  $("previous").disabled = visible.length <= 1;
  $("next").disabled = visible.length <= 1;
  if (scene?.id === next.id) {
    scene = next;
    return;
  }
  clearMainHovers();
  scene = next;
  cancelWarmup();
  details = null;
  sourceIndex = Number(Boolean(next.first_reference));
  referenceIndex = 0;
  filmRail.setItems([]);
  $("film-range").textContent = `${number.format(next.frames)} frames`;
  $("reference-control").hidden = true;
  setReferenceAvailability(Boolean(next.first_reference));
  $("source-title").textContent = "Source frame";
  $("source-meta").textContent = "";
  $("source-meta").title = "";
  showImage($("source-image"), "source frame 1", { frame: next.first_frame });
  setComparisonReference(next.first_reference ? { id: next.first_reference } : null);
  renderOutput();
  loadScene();
}

function moveScene(step) {
  const current = visible.indexOf(scene);
  goTo((current + step + visible.length) % visible.length);
}

async function loadScene() {
  if (!scene) return;
  sceneRequest?.abort();
  sceneRequest = new AbortController();
  const { signal } = sceneRequest;
  const revision = scoreRevision;
  let loaded = false;
  try {
    const data = await api(url("/api/scene", { scene: scene.id, run: runId }), undefined, { signal });
    if (signal.aborted) return;
    const firstLoad = !details;
    details = data;
    loaded = true;
    const gallery = activeImage?.gallery;
    if (gallery?.scene === scene.id && gallery.run === runId) setLightboxGallery(gallery, data);
    outputLoading = false;
    showMessage($("scene-error"), "");
    const restore = restoringView?.started ? restoringView : null;
    if (restore) {
      restoreScenePicks(restore.state);
    } else if (firstLoad) {
      renderReference();
      selectSource(sourceIndex);
    }
    renderOutput();
    if (restore) finishRestore(restore);
    else remember();
  } catch (error) {
    if (signal.aborted) return;
    outputLoading = false;
    renderOutput();
    showMessage($("scene-error"), error.message);
    if (!details) placeholder($("source-image"), "Scene unavailable");
    if (restoringView?.started) finishRestore(restoringView);
  } finally {
    if (!signal.aborted) {
      sceneRequest = null;
      // A score may finish while the scene response is still in flight.
      if (loaded && revision !== scoreRevision && pendingScores()) loadScene();
    }
  }
}

function pendingScores() {
  return details?.outputs.some((output) => output.benchmark?.status === "pending");
}

function applyScores(revision) {
  if (revision === scoreRevision) return;
  scoreRevision = revision;
  candidateOverlay.scoresChanged(revision);
  lightboxOverlay.scoresChanged(revision);
  if (!sceneRequest && pendingScores()) loadScene();
  const gallery = activeImage?.gallery;
  if (gallery && (gallery.scene !== scene?.id || gallery.run !== runId) &&
      !gallery.request && lightboxScoresPending(gallery)) loadLightboxGallery(gallery);
}

function sourceFrameTitle(frame, index) {
  return `source frame ${index + 1} · ${frame.name}`;
}

function paintSourceCaption() {
  const item = sourceHover.shown?.item ?? filmRail.items[sourceIndex];
  if (!details || !item) return;
  const { frame, frameIndex } = item;
  const reference = frameIndex === undefined;
  $("source-title").textContent = reference ? "Reference" : "Source frame";
  const metadata = $("source-meta");
  const focal = frame.focus_distance_m === undefined ? `Frame ${frameIndex + 1} / ${details.frames.length}`
    : `${number.format(frame.focus_distance_m)} m`;
  const aperture = frame.aperture_f_number === undefined ? "" : `ƒ/${number.format(frame.aperture_f_number)}`;
  const rail = frame.rail_offset_m === undefined ? "" : `${number.format(frame.rail_offset_m * 1000)} mm rail`;
  metadata.textContent = reference ? frame.name : [focal, aperture, rail].filter(Boolean).join(" · ");
  metadata.title = metadata.textContent;
}

function selectSource(index) {
  const item = filmRail.items[index];
  if (!item) return;
  const { frame, frameIndex } = item;
  const reference = frameIndex === undefined;
  const direction = index < sourceIndex ? -1 : 1;
  if (index === sourceIndex) sourceHover.clear();
  sourceIndex = index;
  filmRail.select(index);
  const total = number.format(details.frames.length);
  $("film-range").textContent = reference ? `${total} frames` : `${number.format(frameIndex + 1)} of ${total}`;
  showImage($("source-image"), reference ? referenceTitle(frame) : sourceFrameTitle(frame, frameIndex), { frame: frame.id });
  paintSourceCaption();
  cancelWarmup();
  warmupTimer = setTimeout(() => {
    if (document.hidden) return;
    const adjacentFrame = filmRail.items[sourceIndex + direction] ?? filmRail.items[sourceIndex - direction];
    const adjacentScene = visible[(visible.indexOf(scene) + 1) % visible.length];
    const frameIds = new Set([adjacentFrame?.frame.id, adjacentScene !== scene && adjacentScene?.first_frame]);
    warming = [...frameIds].filter(Boolean).map((frame) => prefetchImage({ frame }));
  }, 240);
}

function cancelWarmup() {
  clearTimeout(warmupTimer);
  for (const cancel of warming) cancel();
  warming = [];
}

function referenceTitle(frame) {
  return `reference · ${frame.name}`;
}

function setReferenceAvailability(available, explanation = "") {
  $("reference-shortcut").hidden = !available;
  const status = $("reference-availability");
  status.hidden = available;
  status.title = explanation;
}

function setComparisonReference(frame) {
  const well = $("comparison-reference");
  if (frame?.id !== comparisonReference?.id) {
    clearImageRequest(well);
    well.replaceChildren();
  }
  comparisonReference = frame;
  if (frame) showImage(well, frame.name ? referenceTitle(frame) : "reference", { frame: frame.id }, "low");
}

function selectReference() {
  sourceHover.clear();
  const frame = details.references[referenceIndex];
  setReferenceAvailability(Boolean(frame), details.reference_semantics);
  setComparisonReference(frame);
  const sources = details.frames.map((frame, frameIndex) => ({ frame, frameIndex }));
  if (frame) sources.unshift({ frame });
  filmRail.setItems(sources);
}

function renderReference() {
  const refs = details.references;
  $("reference-control").hidden = refs.length < 2;
  $("reference-control").title = details.reference_semantics;
  $("reference-select").replaceChildren(...refs.map((ref, index) =>
    new Option(`${index + 1} · ${ref.name}`, index)));
  $("reference-select").value = String(referenceIndex);
  selectReference();
}

function releaseComparisonReference(event) {
  if (!comparisonHoldKey || (event && comparisonHoldKey !== (event.code || event.key))) return;
  comparisonHoldKey = "";
  if (scene) renderOutput();
}

const benchmarkNumber = new Intl.NumberFormat(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 });

const invalidDeliveryReason = "The delivery failed the benchmark's image requirements.";

function renderLightboxBenchmark(benchmark, stacker) {
  const label = $("lightbox-benchmark");
  const line = label.parentElement;
  const info = label.nextElementSibling;
  const invalid = benchmark?.status === "invalid_output" && benchmark.score === 0;
  line.hidden = !benchmark;
  info.hidden = !invalid;
  const scored = benchmark?.score != null;
  let text = "";
  if (scored) {
    const value = benchmarkNumber.format(benchmark.score);
    text = `Score ${value} / 100`;
    if (invalid) text += " · Invalid delivery";
  } else if (benchmark) {
    text = benchmark.status === "pending" ? "Scoring…" : "Benchmark score unavailable";
  }
  if (label.textContent !== text) label.textContent = text;
  line.dataset.scored = scored;
  label.title = [benchmark?.profile, invalid ? null : benchmark?.error].filter(Boolean).join(" · ");
  info.dataset.reason = invalid ? benchmark.error || invalidDeliveryReason : "";
  info.dataset.stacker = invalid ? stacker : "";
}

function renderCandidateScoreStatus(benchmark) {
  let text = "";
  if (benchmark?.status === "invalid_output") {
    text = "Invalid delivery. " + (benchmark.error || invalidDeliveryReason);
  } else if (benchmark?.status === "pending") {
    text = "Calculating benchmark score…";
  } else if (benchmark && benchmark.score == null) {
    text = "Benchmark score unavailable.";
  }
  const status = $("candidate-score-status");
  if (status.textContent !== text) status.textContent = text;
}

function openBenchmarkReason(stacker, reason) {
  benchmarkTarget = stacker;
  $("benchmark-reason").textContent = reason;
  $("benchmark-details").showModal();
}

function showBenchmarkReason(button) {
  navigate(() => openBenchmarkReason(button.dataset.stacker, button.dataset.reason));
}

function readyOutputScore(stacker) {
  const output = details?.outputs.find(output => output.stacker === stacker);
  return output?.status === "ready" ? {
    params: outputParams(scene.id, runId, stacker, output.artifact_revision),
    benchmark: output.benchmark,
  } : null;
}

function hoverOutputScore(params) {
  const score = readyOutputScore(params.stacker);
  return score && imageURL(score.params, "panel") === imageURL(params, "panel") ? score : null;
}

function paintCandidateOverlay() {
  if (!candidatePreview?.image.isConnected) candidatePreview = null;
  if (candidatePreview && candidateScore && candidatePreview.src === imageURL(candidateScore.params, "panel")) {
    candidatePreview.benchmark = candidateScore.benchmark;
  }
  const reference = comparisonHoldKey && comparisonReference;
  const hover = candidateHover.shown;
  const score = hover && hoverOutputScore(hover.params);
  const stacker = hover?.params.stacker ?? stackerId;
  const row = details?.outputs.find(output => output.stacker === stacker);
  $("comparison-reference").hidden = !reference;
  $("candidate-title").textContent = reference ? "Reference" : "Stacker output";
  $("candidate-meta").textContent = reference ? reference.name ?? "" : row ? stackerLabel(stacker) : "";
  $("candidate-meta").title = reference ? [reference.name, details?.reference_semantics].filter(Boolean).join(" · ") :
    row ? outputDescription(row) : "";
  const context = score ? { ...score, image: hover.image, host: candidateHover.layer, contain: true } : candidatePreview;
  candidateOverlay.update(candidateScore, reference ? null : context);
}

function renderOutput() {
  ratingAutosave.setScene(runId, scene.id);
  const outputs = (details?.outputs ?? []).map((output) => output.status === "ready"
    ? { ...output, rating: ratingAutosave.rating(output.stacker, output.rating) } : output);
  if (outputs.length && !outputs.some((output) => output.stacker === stackerId)) {
    stackerId = (outputs.find((output) => output.status === "ready") ?? outputs[0]).stacker;
  }
  const row = outputs.find((output) => output.stacker === stackerId);
  const tabsKey = JSON.stringify([stackerId, outputs.map((output) =>
    [output.stacker, output.status, outputDescription(output), output.rating?.grade, output.benchmark?.score])]);
  if (tabsKey !== outputState) {
    const tabStrip = $("output-tabs");
    const focused = tabStrip.contains(document.activeElement) ? document.activeElement.dataset.stacker : null;
    const tabs = outputs.map((output) => {
      const button = part("button");
      button.type = "button";
      const caption = part("span", stackerLabel(output.stacker));
      const settingText = outputDescription(output);
      if (settingText) caption.append(part("span", settingText, "output-tab-details muted"));
      button.append(caption);
      button.dataset.stacker = output.stacker;
      button.title = [unavailable[output.status]?.[0], settingText].filter(Boolean).join(" · ");
      button.setAttribute("aria-pressed", output === row);
      if (output.benchmark?.score != null) {
        const badge = part("small", benchmarkNumber.format(output.benchmark.score) + "/100", "benchmark-badge");
        badge.title = "Benchmark score";
        badge.setAttribute("aria-label", "Benchmark score " + badge.textContent);
        button.append(badge);
      }
      if (output.rating?.grade != null) button.append(part("small", output.rating.grade + "/5"));
      trackPanelHover(button, candidateHover, () => output.stacker === stackerId ? null : readyOutputScore(output.stacker));
      button.onclick = () => navigate(() => {
        if (output.stacker === stackerId || output.status !== "ready") candidateHover.clear();
        stackerId = output.stacker;
        renderOutput();
      });
      return button;
    });
    tabStrip.replaceChildren(...tabs);
    tabs.find((tab) => tab.dataset.stacker === focused)?.focus();
    outputState = tabsKey;
  }

  const readyCount = outputs.filter((output) => output.status === "ready").length;
  const ratedCount = outputs.filter((output) => output.rating?.grade != null).length;
  $("rating-count").textContent = readyCount ? `${ratedCount} of ${readyCount} available outputs rated` : "";
  const params = outputParams(scene.id, runId, stackerId, row?.artifact_revision);
  candidateScore = row?.status === "ready" ? { params, benchmark: row.benchmark } : null;
  for (const hover of [candidateHover.pending?.entry, candidateHover.shown]) {
    if (hover && !hoverOutputScore(hover.params)) {
      candidateHover.clear();
      break;
    }
  }
  const currentImage = JSON.stringify([params, row?.status, row?.image, row?.error, !details || outputLoading]);
  if (candidateState !== currentImage) {
    const well = $("candidate-image");
    if (row?.status === "ready") {
      showImage(well, outputLabel(row), params);
    } else if (row) {
      const [title, description] = unavailable[row.status];
      placeholder(well, title, row.error || description, row.log ? url("/api/log", params) : "");
    } else if (!details || outputLoading) {
      holdPanelImage(well);
    } else {
      placeholder(well, "No evaluation output", runId ? "Run stackers to add outputs for this scene." :
        "Start an evaluation to compare a stacked image.");
    }
    candidateState = currentImage;
  }
  renderCandidateScoreStatus(candidateScore?.benchmark);
  candidateExplanation.update(candidateScore);
  paintCandidateOverlay();
  renderRating(row);
}

function ratingKey() {
  return JSON.stringify([runId, scene.id, stackerId]);
}

function renderRating(row) {
  const ready = row?.status === "ready";
  $("rating-title").textContent = ready ? "Rate " + stackerLabel(row.stacker) : "Rate outputs";
  $("rating-form").hidden = !ready;
  $("rating-shortcut").hidden = !ready;
  $("rating-empty").hidden = ready;
  $("rating-empty").textContent = row || outputLoading || !details
    ? "Ratings open when this output is available."
    : "Ratings are available for saved outputs.";
  formKey = ready ? ratingKey() : "";
  const draft = ratingAutosave.pending.get(formKey);
  if (ready) {
    const data = draft ?? row.rating;
    for (const input of $("rating-form").elements.grade) input.checked = Number(input.value) === data?.grade;
    if ($("comment").value !== (data?.comment ?? "")) $("comment").value = data?.comment ?? "";
  }
  const failed = draft?.error ? formKey : [...ratingAutosave.pending].find(([, entry]) => entry.error)?.[0];
  const saved = ready && row.rating?.updated_at;
  const pendingElsewhere = ratingAutosave.pending.size - Number(Boolean(draft));
  let status = saved ? `Last saved at ${savedTime.format(new Date(saved))}` : "";
  if (draft?.error) status = `Not saved. ${draft.error}`;
  else if (draft) status = ratingAutosave.ready ? "Saving…" : "Save pending. Reconnecting…";
  if (pendingElsewhere) {
    const other = failed && failed !== formKey ? "Other rating edits need attention." :
      ratingAutosave.ready ? "Saving other rating edits…" : "Other rating edits are pending.";
    status = [status, other].filter(Boolean).join(" ");
  }
  if ($("rating-status").textContent !== status) $("rating-status").textContent = status;
  $("rating-retry").hidden = !failed;
  $("rating-retry").onclick = () => ratingAutosave.retry(failed);
}

function captureDraft() {
  if (!formKey) return;
  const grade = Number($("rating-form").elements.grade.value) || null;
  const old = details.outputs.find((output) => output.stacker === stackerId)?.rating;
  ratingAutosave.edit(formKey, { grade, comment: $("comment").value }, ratingAutosave.rating(stackerId, old));
}

function changeRun(id) {
  if (id === runId) return;
  candidateHover.clear();
  runId = id;
  outputLoading = true;
  if (details) details.outputs = [];
  if (scene) {
    renderOutput();
    loadScene();
  }
  renderRuns();
}

function renderRuns() {
  const active = runs.find((run) => run.status === "running");
  const current = runs.find((run) => run.id === runId);
  const banner = active ?? current;
  $("run-banner").hidden = !banner;
  $("open-run").disabled = !scenes.length || Boolean(active) || startingRun;
  $("open-stack").disabled = !scene || !current || Boolean(active) || startingRun;
  $("start-run").disabled = Boolean(active) || startingRun;
  if (!active || stopping !== (active.batch_id ?? active.id)) stopping = "";
  if (banner) {
    const setup = banner.setup;
    const stacker = stackerLabel(banner.current_stacker);
    const phaseTitle = {
      preparing: setup ? `Setting up ${stackerLabel(setup.stacker)}` : "Preparing stackers",
      checking: "Checking for saved outputs",
      staging: "Preparing source frames",
      stacking: `Stacking with ${stacker}`,
      saving: `Saving ${stacker} output`,
      scoring: `Scoring ${stacker}`,
    }[banner.phase];
    const title = stopping ? "Stopping stacking…" : active && phaseTitle ? phaseTitle : runStates[banner.status];
    if ($("run-status").textContent !== title) $("run-status").textContent = title;
    const skipped = banner.skipped ?? 0;
    const processed = banner.ready + skipped + banner.failed;
    const counts = [
      `${number.format(processed)} of ${number.format(banner.total)} outputs processed`,
      `${number.format(banner.ready)} saved`,
      skipped ? `${number.format(skipped)} skipped` : "",
      banner.failed ? `${number.format(banner.failed)} failed` : "",
      banner.diagnostics_failed ? `${number.format(banner.diagnostics_failed)} score explanations failed` : "",
    ];
    $("run-detail").textContent = [
      banner === current ? "" : evaluationLabel(banner), banner.scope.label, ...counts,
    ].filter(Boolean).join(" · ");
    const currentScene = banner.current_scene && scenes.find(item => item.id === banner.current_scene);
    const steps = banner.steps;
    const phaseMeter = $("run-phase-progress");
    if (steps?.total > 0) {
      phaseMeter.max = steps.total;
      phaseMeter.value = steps.completed;
    } else {
      phaseMeter.removeAttribute("value");
    }
    const sceneText = currentScene ? `${currentScene.name} · ${datasetName(currentScene.dataset)}` : banner.current_scene;
    const stepText = steps?.total > 0 ?
      `${number.format(steps.completed)} of ${number.format(steps.total)} ${banner.phase === "staging" ? "frames" : "steps"}` : "";
    showMessage($("run-scene"), [
      banner.error, active && sceneText, active && setup?.message, active && stepText,
    ].filter(Boolean).join(" · "));
    $("run-meters").hidden = !active;
    $("run-progress").max = banner.total;
    $("run-progress").value = processed;
    $("stop-run").disabled = Boolean(stopping);
    $("stop-run").hidden = banner !== active;
  }
  const labels = runs.map((run) => [run.id, evaluationLabel(run) + (run === active ? " · Running" : "")]);
  const optionsKey = JSON.stringify(labels);
  if (optionsKey !== runOptions) {
    $("run-select").replaceChildren(...(labels.length ? labels.map(([id, label]) => new Option(label, id))
      : [new Option("No evaluations yet", "")]));
    runOptions = optionsKey;
  }
  $("run-select").disabled = !runs.length;
  $("run-select").value = runId;
}

function evaluationLabel(run) {
  return `Evaluation · ${date.format(new Date(run.created_at))}`;
}

function applyRuns(history) {
  const previous = runs;
  runs = history;
  runsLoaded = true;
  if (restoringView) {
    renderRuns();
    beginRestore();
    return;
  }
  if (!runs.some((run) => run.id === runId)) {
    changeRun(runs[0]?.id ?? "");
  } else if (changed(runId)) {
    loadScene();
  }
  const gallery = activeImage?.gallery;
  if (gallery && (gallery.scene !== scene?.id || gallery.run !== runId) && changed(gallery.run)) {
    gallery.request?.abort();
    loadLightboxGallery(gallery);
  }
  renderRuns();

  function changed(id) {
    const current = history.find(run => run.id === id);
    const old = previous.find(run => run.id === id);
    return current && (current.batch_id !== old?.batch_id || current.status !== old?.status ||
      current.ready !== old?.ready || current.failed !== old?.failed || current.prepared?.length !== old?.prepared?.length);
  }
}

function toolSetting(key, setting, saved) {
  const label = part("label", undefined, "tool-setting");
  const control = part(setting.choices ? "select" : "input");
  control.dataset.setting = key;
  if (setting.choices) {
    control.append(...Object.entries(setting.choices).map(([value, text]) => new Option(text, value)));
    control.value = Object.hasOwn(setting.choices, saved) ? saved : setting.default;
  } else if (typeof setting.default === "boolean") {
    control.type = "checkbox";
    control.checked = saved ?? setting.default;
    label.classList.add("tool-flag");
  } else {
    control.type = "number";
    control.min = setting.minimum;
    control.max = setting.maximum;
    control.step = setting.step;
    control.value = saved ?? setting.default;
    control.required = true;
  }
  const text = part("span", setting.label);
  label.append(...(control.type === "checkbox" ? [control, text] : [text, control]));
  return { label, control, when: setting.when };
}

function toolOption(tool, prepared, previous) {
  const card = part("div", undefined, "tool-option");
  const label = part("label", undefined, "tool-option-label");
  const checkbox = part("input");
  checkbox.type = "checkbox";
  checkbox.name = "stacker";
  checkbox.value = tool.id;
  const ready = tool.available || (!tool.setup_hint && prepared.has(tool.id));
  checkbox.checked = previous ? previous.stackers.includes(tool.id) : ready;
  const subtitle = part("span");
  label.append(checkbox, part("strong", tool.label), subtitle);

  const details = part("details", undefined, "tool-settings");
  const summary = part("summary", "Settings");
  summary.setAttribute("aria-label", tool.label + " settings");
  const grid = part("div", undefined, "tool-settings-grid");
  const saved = previous?.options?.[tool.id];
  const settings = new Map(Object.entries(tool.options).map(([key, setting]) =>
    [key, toolSetting(key, setting, saved?.[key])]));
  grid.append(...Array.from(settings.values(), ({ label }) => label));
  const update = () => {
    for (const { label, control, when } of settings.values()) {
      const hidden = Boolean(when && ![].concat(when[1]).includes(settings.get(when[0]).control.value));
      label.hidden = hidden;
      control.disabled = hidden;
    }
    const fusion = settings.get("method")?.control;
    const method = fusion?.selectedOptions[0]?.text ?? tool.method;
    const hint = ready ? "" :
      tool.setup_hint ? " · Local installation required" : " · Sets up on first run";
    subtitle.textContent = method + hint;
    subtitle.title = tool.setup_hint && !tool.available ? tool.setup_hint : subtitle.textContent;
  };
  details.addEventListener("change", update);
  details.append(summary, grid);
  if (tool.setup_hint && !tool.available) details.append(part("p", tool.setup_hint, "tool-setup-hint muted"));
  card.append(label, details);
  update();
  return card;
}

function configureScope() {
  const scope = $("scope");
  const summary = $("scope-summary");
  const search = $("scope-search");
  const targets = $("scope-list");
  const datasets = [...$("dataset").options].filter(option => option.value);
  const datasetNames = new Map(datasets.map(option => [option.value, option.text]));
  const datasetCounts = new Map();
  for (const item of scenes) datasetCounts.set(item.dataset, (datasetCounts.get(item.dataset) ?? 0) + 1);
  const lists = new Map();

  function choices(kind) {
    if (!lists.has(kind)) {
      const forScenes = kind === "scenes";
      const entries = forScenes ? scenes.map(item => [item.id, `${item.name} · ${datasetName(item.dataset)}`]) :
        [...datasetNames];
      lists.set(kind, entries.map(([id, text]) => {
        const row = part("label");
        const checkbox = part("input");
        checkbox.type = "checkbox";
        checkbox.name = "target";
        checkbox.value = id;
        checkbox.checked = id === (forScenes ? scene.id : scene.dataset);
        row.append(checkbox, part("span", text));
        return row;
      }));
    }
    return lists.get(kind);
  }

  function filterTargets() {
    const query = search.value.trim().toLocaleLowerCase();
    let matched = false;
    for (const row of targets.children) {
      row.hidden = !row.textContent.toLocaleLowerCase().includes(query);
      matched ||= !row.hidden;
    }
    $("scope-empty").hidden = matched;
  }

  function countText(count, noun) {
    return `${number.format(count)} ${noun}${count === 1 ? "" : "s"}`;
  }

  function summarize() {
    const selected = [...targets.querySelectorAll(":checked")].map(checkbox => checkbox.value);
    const count = selected.reduce((total, id) => total + (datasetCounts.get(id) ?? 0), 0);
    summary.textContent = {
      scene: scene.name,
      scenes: `${countText(selected.length, "scene")} selected`,
      dataset: `${datasetNames.get(scene.dataset) ?? scene.dataset} · ${countText(datasetCounts.get(scene.dataset), "scene")}`,
      datasets: `${countText(selected.length, "dataset")} selected · ${countText(count, "scene")}`,
      all: countText(scenes.length, "scene"),
    }[scope.value];
    summary.title = summary.textContent;
  }

  scope.onchange = () => {
    const multiple = scope.value === "scenes" || scope.value === "datasets";
    $("scope-targets").hidden = !multiple;
    $("scope-target-label").textContent = scope.value === "scenes" ? "Scenes" : "Datasets";
    search.value = "";
    targets.replaceChildren(...(multiple ? choices(scope.value) : []));
    if (multiple) filterTargets();
    summarize();
  };
  search.oninput = filterTargets;
  targets.onchange = summarize;
  scope.value = "scene";
  scope.onchange();
}

function openRunDialog(target, draft = null) {
  const previous = runs.find(run => run.id === target);
  const form = $("run-form");
  form.dataset.run = previous?.id ?? "";
  $("new-run-title").textContent = previous ? "Run stackers" : "New evaluation";
  $("start-run").textContent = previous ? "Start stacking" : "Start evaluation";
  showMessage($("run-target"), previous ? evaluationLabel(previous) : "");
  configureScope();
  const prepared = new Set(runs.flatMap((run) => run.prepared ?? []));
  $("available-tools").replaceChildren(...Array.from(tools.values(), (tool) => toolOption(tool, prepared, previous)));
  showMessage($("run-error"), "");
  if (draft) restoreEvaluation(form, draft);
  renderRuns();
  $("new-run").showModal();
}

async function startRun(event) {
  event.preventDefault();
  if (startingRun) return;
  const form = event.target;
  const data = new FormData(form);
  const stackers = data.getAll("stacker");
  const scope = $("scope").value;
  const selected = data.getAll("target");
  if (["scenes", "datasets"].includes(scope) && !selected.length) {
    showMessage($("run-error"), `Select one or more ${scope}.`);
    return;
  }
  if (!stackers.length) {
    showMessage($("run-error"), "Choose at least one stacking program.");
    return;
  }
  const options = {};
  for (const checkbox of form.querySelectorAll('input[name="stacker"]:checked')) {
    const details = checkbox.closest(".tool-option").querySelector(".tool-settings");
    const settings = {};
    for (const input of details.querySelectorAll("[data-setting]:enabled")) {
      if (!input.validity.valid) {
        details.open = true;
        input.reportValidity();
        return;
      }
      settings[input.dataset.setting] = input.type === "checkbox" ? input.checked :
        input.type === "number" ? input.valueAsNumber : input.value;
    }
    options[checkbox.value] = settings;
  }
  startingRun = true;
  renderRuns();
  try {
    const request = { scope, scene: scene.id, dataset: scene.dataset, stackers, options };
    if (form.dataset.run) request.run = form.dataset.run;
    if (["scenes", "datasets"].includes(scope)) request[scope] = selected;
    const result = await api("/api/runs", request);
    navigate(() => {
      $("new-run").close();
      changeRun(result.id);
    });
  } catch (error) {
    showMessage($("run-error"), error.message);
  } finally {
    startingRun = false;
    renderRuns();
  }
}

async function stopRun() {
  const run = runs.find((item) => item.status === "running");
  if (!run) return;
  stopping = run.batch_id ?? run.id;
  renderRuns();
  try { await api("/api/cancel", { run: run.id, batch: run.batch_id }); }
  catch (error) {
    stopping = "";
    showMessage($("scene-error"), error.message);
    renderRuns();
  }
}

function applyCatalog(catalog) {
  catalogLoading = catalog.status === "indexing";
  const indexedScenes = catalog.scenes ?? [];
  ratingAutosave.setReady(catalog.status === "ready" || indexedScenes.length > 0,
    catalogLoading ? new Set(indexedScenes.map(item => item.id)) : null);
  if (catalog.revision === catalogRevision && catalog.image_version === imageVersion) return;
  const selectedScene = scene?.id;
  if (imageVersion && catalog.image_version !== imageVersion) {
    scene = null;
    details = null;
  }
  catalogRevision = catalog.revision;
  imageVersion = catalog.image_version;
  catalogDatasets = new Map(Object.entries(catalog.datasets ?? {}));
  for (const tool of catalog.stackers) tools.set(tool.id, tool);
  scenes = indexedScenes;
  $("show-scenes").disabled = !scenes.length;
  $("scene-bar").hidden = !scenes.length;
  $("active-scene").hidden = $("scene-navigation").hidden = !scenes.length;
  if (!scenes.length) $("scene-browser").hidePopover?.();
  const workspace = $("workspace");
  const dataset = $("dataset");
  const selected = dataset.value;
  workspace.hidden = !scenes.length;
  catalogNotice = null;
  if (scenes.length) {
    dataset.replaceChildren(new Option("All datasets", ""), ...Array.from(catalogDatasets,
      ([id, name]) => new Option(name === id ? id : `${name} (${id})`, id)));
    dataset.value = selected ?? "";
    if (dataset.selectedIndex < 0) dataset.value = "";
    if (restoringView) {
      beginRestore();
      if (restoringView && !restoringView.started && runsLoaded) filterScenes(selectedScene);
    } else {
      filterScenes(selectedScene);
      remember();
    }
  } else if (catalog.status === "missing") {
    catalogNotice = ["Download a dataset to get started", "Scenes appear after their dataset has been downloaded and verified."];
  } else if (catalog.error) {
    catalogNotice = ["Could not open the scene catalog", catalog.error];
  } else if (!catalogLoading) {
    catalogNotice = ["No scenes available", "The local datasets contain no usable scenes."];
  }
  if (!scenes.length && restoringView && !catalogLoading) {
    restoringView = null;
    remember();
  }
  renderCatalogNotice();
  renderRuns();
}

function applyCatalogProgress(progress) {
  catalogProgress = progress;
  renderCatalogNotice();
}

function renderCatalogNotice() {
  const message = catalogProgress ? catalogStages[catalogProgress.phase] : catalogNotice;
  $("catalog-state").hidden = !message;
  if (!message) return;
  const [title, note] = message;
  if ($("catalog-title").textContent !== title) $("catalog-title").textContent = title;
  const location = [datasetName(catalogProgress?.dataset), catalogProgress?.file].filter(Boolean).join(" · ");
  $("catalog-note").textContent = location || note;
  $("catalog-meter").hidden = !catalogProgress;
  if (!catalogProgress) return;
  const { phase, completed, total } = catalogProgress;
  const meter = $("catalog-progress");
  let count = "";
  if (total > 0) {
    meter.max = total;
    meter.value = completed;
    if (phase === "verifying") {
      count = `${byteSize(completed)} of ${byteSize(total)} read`;
    } else {
      const unit = phase === "archive" ? "entries inspected" : "scene candidates processed";
      count = `${number.format(completed)} of ${number.format(total)} ${unit}`;
    }
    meter.setAttribute("aria-valuetext", count);
  } else {
    meter.removeAttribute("value");
    meter.removeAttribute("aria-valuetext");
    if (completed > 0) count = `${number.format(completed)} entries inspected`;
  }
  $("catalog-count").textContent = count;
}

function byteSize(bytes) {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit++;
  }
  return `${bytes.toLocaleString(undefined, { maximumFractionDigits: unit ? 1 : 0 })} ${units[unit]}`;
}

function remainingTime(seconds) {
  if (seconds < 60) return `~${Math.max(1, Math.ceil(seconds))} sec left`;
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 60) return `~${minutes} min left`;
  const hours = Math.floor(minutes / 60);
  return `~${hours} hr ${minutes % 60} min left`;
}

function renderDownload(status) {
  const names = Object.entries(status.missing).map(([id, name]) => name === id ? id : `${name} (${id})`);
  const active = status.status === "running";
  const indexing = status.status === "complete" && status.indexing;
  const banner = $("download-banner");
  banner.hidden = !names.length && !active && !indexing && !status.error && !status.catalog_error;
  const button = $("download-start");
  button.hidden = !names.length || active || indexing;
  button.disabled = startingDownload || status.indexing;
  button.textContent = status.status === "failed" ? "Retry download" : names.length === 1 ? "Download dataset" : "Download datasets";

  const phases = {
    preparing: "Resolving dataset files…",
    checking: "Checking existing files…",
    downloading: "Downloading dataset files…",
    retrying: "Retrying the transfer…",
    verifying: "Verifying downloaded files…",
  };
  const message = active ? phases[status.phase] : indexing ? "Download complete"
    : names.length ? `Available to download · ${names.join(", ")}` : "Dataset download";
  if ($("download-state").textContent !== message) $("download-state").textContent = message;
  showMessage($("download-error"), status.error || status.catalog_error || "");

  const meter = $("download-meter");
  meter.hidden = !active;
  const progress = $("download-progress");
  if (status.total > 0) {
    progress.max = status.total;
    progress.value = Math.min(status.received, status.total);
  } else {
    progress.removeAttribute("value");
  }
  const details = status.total > 0
    ? [`${byteSize(status.received)} of ${byteSize(status.total)}`,
       `${Math.floor(100 * progress.value / status.total)}%`]
    : status.received > 0 ? [byteSize(status.received) + " received"] : [];
  if (status.rate) details.push(byteSize(status.rate) + "/s");
  if (status.seconds_remaining > 0) details.push(remainingTime(status.seconds_remaining));
  $("download-detail").textContent = details.join(" · ");
}

function applyDownload(status) {
  lastDownload = status;
  renderDownload(status);
  clearTimeout(rateTimeout);
  if (status.rate) {
    // The estimate expires once if transfer events go quiet.
    rateTimeout = setTimeout(() => renderDownload({ ...status, rate: null, seconds_remaining: null }), 4000);
  }
}

async function startDownload() {
  startingDownload = true;
  $("download-start").disabled = true;
  showMessage($("download-error"), "");
  try {
    await api("/api/download", {});
  } catch (error) {
    showMessage($("download-error"), error.message);
  } finally {
    startingDownload = false;
    $("download-start").disabled = Boolean(lastDownload?.indexing);
  }
}

const loadedRevision = document.querySelector('meta[name="stackroom-reload"]')?.content;
let reloadingWorkspace = false;
const workspaceEvents = new Map([
  ["reload", revision => {
    if (loadedRevision && loadedRevision !== revision) {
      reloadingWorkspace = true;
      viewUrl.flush();
      location.reload();
    }
  }],
  ["runs", applyRuns], ["scores", applyScores], ["catalog", applyCatalog],
  ["catalog-progress", applyCatalogProgress], ["download", applyDownload],
  ["ratings", (state) => ratingAutosave.receive(state)],
]);
const workspaceSocket = new WorkspaceSocket(
  (name, data) => { if (!reloadingWorkspace) workspaceEvents.get(name)?.(data); },
  (connected) => {
    showMessage($("connection-status"), connected ? "" : "Live updates disconnected. Reconnecting…");
    if (!connected) {
      ratingAutosave.setReady(false);
      if (catalogProgress) applyCatalogProgress({ phase: "connecting" });
    }
  },
);
const ratingAutosave = new RatingAutosave(workspaceSocket, () => { if (scene) renderOutput(); });

const sceneRail = new VirtualRail($("scene-list"), "y", 74, sceneEntry);
const filmRail = new VirtualRail($("filmstrip"), "x", 112, sourceEntry, { itemPadding: 5 });
const requestScoreOverlay = (mode, params, signal) =>
  api(url(mode === "attention" ? "/api/score-attention" : "/api/score-tiles", params), undefined, { signal });
const candidateExplanation = new ScoreExplanation($("candidate-explanation"), null, remember);
const lightboxExplanation = new ScoreExplanation($("lightbox-explanation"), $("lightbox-explain"), remember);
const overlaySettings = { mode: "off", family: "all", side: 8, opacity: 100 };
function changeOverlaySettings(changes) {
  navigate(() => {
    Object.assign(overlaySettings, changes);
    candidateOverlay.paint();
    lightboxOverlay.paint();
  }, Object.hasOwn(changes, "opacity") ? "continuous" : "push");
}
const candidateOverlay = new ScoreOverlay(
  $("candidate-overlay"), $("candidate-image").parentElement, overlaySettings, changeOverlaySettings, requestScoreOverlay,
);
const lightboxOverlay = new ScoreOverlay(
  $("lightbox-overlay"), $("image-view").parentElement, overlaySettings, changeOverlaySettings, requestScoreOverlay,
);
const sourceHover = new PanelHover($("source-hover"), paintSourceCaption);
const candidateHover = new PanelHover($("candidate-hover"), paintCandidateOverlay, {
  overlay: candidateOverlay, lookup: hoverOutputScore, selected: () => candidateScore,
});

function clearMainHovers() {
  sourceHover.clear();
  candidateHover.clear();
}

for (const [id, panel] of [["filmstrip", sourceHover], ["output-tabs", candidateHover]]) {
  $(id).addEventListener("pointerleave", event => {
    if (event.pointerType !== "touch") panel.scheduleRestore();
  });
}
for (const [viewer, hover] of [["source", sourceHover], ["output", candidateHover]]) {
  $(viewer + "-viewer-toggle").onclick = () => navigate(() => {
    setViewerCollapsed(viewer, !$(viewer + "-viewport").hidden);
    hover.clear();
  });
}
new ResizeObserver(paintCandidateOverlay).observe($("candidate-image"));
const lightboxStrip = $("lightbox-strip");
const lightboxRail = new VirtualRail(lightboxStrip, "x", 100, lightboxStripEntry, { itemPadding: 4 });
lightboxStrip.addEventListener("pointerleave", (event) => {
  const gallery = activeImage?.gallery;
  if (event.pointerType !== "touch" && gallery) scheduleLightboxHoverReset(gallery);
});

$("scene-browser").addEventListener("toggle", ({ newState }) => {
  if (newState === "open") sceneRail.select(visible.indexOf(scene));
  remember();
});
for (const overlay of [candidateOverlay, lightboxOverlay]) {
  overlay.opacity.addEventListener("change", () => viewUrl.flush());
}
$("dataset").onchange = () => navigate(() => filterScenes(scene?.id));
$("previous").onclick = () => navigate(() => moveScene(-1));
$("next").onclick = () => navigate(() => moveScene(1));
$("jump").onchange = () => navigate(() => goTo($("jump").valueAsNumber - 1));
$("reference-select").onchange = (event) => navigate(() => {
  referenceIndex = Number(event.target.value);
  selectReference();
  selectSource(0);
  renderOutput();
});
$("run-select").onchange = () => navigate(() => changeRun($("run-select").value));
$("rating-form").oninput = captureDraft;
$("rating-form").onsubmit = (event) => event.preventDefault();
$("open-run").onclick = () => navigate(() => openRunDialog());
$("open-stack").onclick = () => navigate(() => openRunDialog(runId));
$("download-start").onclick = startDownload;
$("stop-run").onclick = stopRun;
$("run-form").onsubmit = startRun;
$("run-form").addEventListener("input", () => remember("continuous"));
$("run-form").addEventListener("change", () => remember());
$("run-form").addEventListener("toggle", () => remember(), true);
$("pixel-mode").onclick = () => setPixelMode(!activeImage.actual);
$("image-fit").onclick = () => zoomLightbox(1);
$("zoom-in").onclick = () => zoomLightbox(lightboxScale() * 1.5);
$("zoom-out").onclick = () => zoomLightbox(lightboxScale() / 1.5);
const lightboxView = $("image-view");
$("reference-swipe").onclick = () => navigate(() => {
  const gallery = activeImage.gallery;
  gallery.swipe = !gallery.swipe;
  paintLightboxOverlays();
});
const referenceSlider = $("reference-slider");
function setReferenceSplit(split) {
  activeImage.gallery.split = Math.max(0, Math.min(1, split));
  paintLightboxOverlays();
  remember("continuous");
}
function dragReference(event) {
  const { left, right } = visibleLightboxImage(activeImage.gallery);
  if (right > left) setReferenceSplit((event.clientX - left) / (right - left));
}
referenceSlider.addEventListener("pointerdown", (event) => {
  if (event.button !== 0) return;
  referenceSlider.setPointerCapture(event.pointerId);
  dragReference(event);
});
referenceSlider.addEventListener("pointermove", (event) => {
  if (referenceSlider.hasPointerCapture(event.pointerId) && activeImage?.gallery.swipe && !activeImage.gallery.holdKey) {
    dragReference(event);
  }
});
referenceSlider.addEventListener("pointerup", () => {
  viewUrl.flush();
  lightboxView.focus({ preventScroll: true });
});
referenceSlider.addEventListener("keydown", (event) => {
  const { split } = activeImage.gallery;
  const next = { ArrowLeft: split - 0.05, ArrowRight: split + 0.05, Home: 0, End: 1 }[event.key];
  if (next === undefined || event.ctrlKey || event.metaKey || event.altKey) return;
  event.preventDefault();
  event.stopPropagation();
  setReferenceSplit(next);
});
lightboxView.addEventListener("scroll", () => {
  if (!activeImage) return;
  paintLightboxOverlays();
  remember("continuous");
}, { passive: true });
lightboxView.addEventListener("wheel", (event) => {
  if (event.shiftKey) {
    activeImage.position = null;
    return;
  }
  event.preventDefault();
  const units = event.deltaMode ? 20 : 1;
  const scale = Math.exp(Math.max(-1, Math.min(1, -event.deltaY * units / 300)));
  zoomLightbox(lightboxScale() * scale, event.clientX, event.clientY);
}, { passive: false });
lightboxView.addEventListener("dblclick", (event) => {
  zoomLightbox(lightboxScale() > 1 ? 1 : 2, event.clientX, event.clientY);
});
document.addEventListener("keydown", (event) => {
  if (!activeImage || !$("image-dialog").open || $("benchmark-details").open ||
      event.target.closest?.("input, select, .overlay-action-bar") || event.ctrlKey || event.metaKey || event.altKey) return;
  if (event.key.toLowerCase() === "i") {
    const button = $("lightbox-benchmark").nextElementSibling;
    if (!button.hidden && !event.repeat) showBenchmarkReason(button);
    return;
  }
  if (event.key === ".") {
    if (activeImage.gallery.referenceFrame) {
      event.preventDefault();
      if (!event.repeat && !activeImage.gallery.holdKey) {
        activeImage.gallery.holdKey = event.code || event.key;
        paintLightboxOverlays();
      }
    }
    return;
  }
  if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    event.preventDefault();
    navigate(() => moveLightbox(event.key === "ArrowLeft" ? -1 : 1), event.repeat ? "continuous" : "push");
    return;
  }
  if (event.target === lightboxView &&
      ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(event.key)) {
    activeImage.position = null;
  }
  const zoom = { "+": 1.5, "=": 1.5, "-": 1 / 1.5 }[event.key];
  if (!zoom && event.key !== "0") return;
  event.preventDefault();
  zoomLightbox(zoom ? lightboxScale() * zoom : 1);
});
document.addEventListener("keyup", (event) => {
  releaseReference(event);
  releaseComparisonReference(event);
});
function releaseHeldReference() {
  releaseReference();
  releaseComparisonReference();
}
window.addEventListener("blur", releaseHeldReference);
document.addEventListener("visibilitychange", () => {
  if (document.hidden) releaseHeldReference();
});
let panStart = null;
lightboxView.addEventListener("pointerdown", (event) => {
  if (!lightboxView.classList.contains("pannable")) return;
  if (event.pointerType === "touch") {
    activeImage.position = null;
    return;
  }
  if (event.button !== 0) return;
  lightboxView.setPointerCapture(event.pointerId);
  panStart = { x: event.clientX, y: event.clientY, left: lightboxView.scrollLeft, top: lightboxView.scrollTop };
  lightboxView.classList.add("dragging");
});
lightboxView.addEventListener("pointermove", (event) => {
  if (!panStart || !(event.buttons & 1)) return;
  activeImage.position = null;
  lightboxView.scrollTo(panStart.left + panStart.x - event.clientX, panStart.top + panStart.y - event.clientY);
});
function endLightboxPan() {
  panStart = null;
  lightboxView.classList.remove("dragging");
}
lightboxView.addEventListener("pointerup", () => {
  endLightboxPan();
  remember("continuous");
  viewUrl.flush();
});
lightboxView.addEventListener("lostpointercapture", endLightboxPan);
function discardLightbox() {
  if (!activeImage) return;
  closeLightboxRequests(activeImage);
  activeImage = null;
  lightboxExplanation.close();
  lightboxOverlay.update(null, null);
  endLightboxPan();
  lightboxRail.setItems([]);
  lightboxView.replaceChildren();
}

$("image-dialog").addEventListener("close", () => {
  if ($("image-dialog").open || !activeImage) return;
  discardLightbox();
  remember("push");
});
for (const id of ["appearance", "new-run", "benchmark-details"]) {
  $(id).addEventListener("close", () => {
    if ($(id).open) return;
    if (id === "benchmark-details") benchmarkTarget = null;
    remember("push");
  });
}
new ResizeObserver(() => {
  if (activeImage) paintLightbox();
}).observe(lightboxView);
for (const button of document.querySelectorAll(".benchmark-info")) button.onclick = () => showBenchmarkReason(button);
for (const button of document.querySelectorAll("[data-close]")) button.onclick = () => $(button.dataset.close).close();
document.addEventListener("keydown", (event) => {
  if (!scene || document.querySelector("dialog[open]") || event.defaultPrevented || event.isComposing ||
      event.altKey || event.ctrlKey || event.metaKey) return;
  const field = event.target.closest?.("input, textarea, select, [contenteditable], .overlay-action-bar");
  if (/^[1-5]$/.test(event.key)) {
    if (!formKey || event.repeat || (field && !field.matches("#rating-form input[name=grade]"))) return;
    event.preventDefault();
    $("rating-form").querySelector(`input[name=grade][value="${event.key}"]`).click();
    return;
  }
  if (field || event.shiftKey) return;
  if (event.key === "." && comparisonReference && !event.repeat) {
    event.preventDefault();
    comparisonHoldKey = event.code || event.key;
    renderOutput();
  } else if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
    event.preventDefault();
    navigate(() => selectSource(sourceIndex + (event.key === "ArrowLeft" ? -1 : 1)),
      event.repeat ? "continuous" : "push");
  } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
    event.preventDefault();
    navigate(() => moveScene(event.key === "ArrowUp" ? -1 : 1), event.repeat ? "continuous" : "push");
  }
});
window.addEventListener("beforeunload", (event) => {
  if (ratingAutosave.pending.size) {
    event.preventDefault();
    event.returnValue = true;
  }
});
const commandBar = document.querySelector(".command-bar");
new ResizeObserver(([entry]) => {
  const height = entry.borderBoxSize[0].blockSize;
  document.documentElement.style.setProperty("--command-height", `${height + 4}px`);
}).observe(commandBar);
configureAppearance();
window.addEventListener("popstate", () => restoreView(viewUrl.read()));
restoreView(viewUrl.read());
workspaceSocket.connect();
