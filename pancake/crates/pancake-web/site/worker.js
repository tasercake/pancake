import init, { BrowserImage, BrowserRetouch, BrowserStacker, app_version, preview_alignment_file, preview_file, source_order } from "./engine.js";
import { fetchStartupWasm } from "./startup-wasm.js";

// Leave room for the shared stack working set, preview conversion and exports.
const maxRetainedBytes = 512 * 1024 * 1024;
const maxSingleResultBytes = 768 * 1024 * 1024;
const retained = new Map();
const resultBackings = new Map();
const retainedFiles = new Map();
const captureIds = new Map();
const cancelledRestacks = new Set();
const retouch = new Map();
const projectNames = new Map();
const journals = new Map();
const pendingCheckpoints = new Map();
let writingCheckpoint = false;
let retouchTail = Promise.resolve();
let retainedBytes = 0;
let active = null;
let afterProof = null;
let previewing = null;
let sourceInspector = null;
let viewport = [1, 1];
const previews = new Map();
let wiggle = null;
const thumbnails = new Map();
const nearby = new Map();

// Source inspection can decode on a separate worker while this one owns a stack.
const sourceOnly = new URL(import.meta.url).searchParams.has("sources");
const bindings = sourceOnly ? init() : init({
    // Let the workspace preload lead while both modules are downloading.
    module_or_path: fetchStartupWasm(new URL("./engine_bg.wasm", import.meta.url),
        received => postMessage({ type: "startup-download", received }), "low"),
});
const wasm = bindings.then(() => {
    if (!sourceOnly) postMessage({ type: "version", version: app_version() });
});
let engine = sourceOnly ? null : openDevice();

function openDevice() {
    const opening = wasm.then(() => BrowserStacker.open());
    opening.then(
        (stacker) => postMessage({ type: "ready", maxBufferBytes: stacker.max_buffer_bytes }),
        (error) => postMessage({ type: "unavailable", message: diagnostic(error) }),
    );
    return opening;
}

self.addEventListener("message", ({ data }) => {
    switch (data.type) {
        case "order-sources":
            void wasm.then(() => {
                const indices = source_order(data.paths);
                postMessage({ type: "source-order", id: data.id, indices }, [indices.buffer]);
            }).catch(error => {
                postMessage({ type: "source-order", id: data.id, message: diagnostic(error) });
            });
            break;
        case "preview-viewport":
            viewport = data.viewport;
            break;
        case "preview":
            nearby.delete(data.id);
            if (active) {
                inspectSource(data);
                break;
            }
            if (previewing?.request.type === "preview" && previewing.request.id === data.id) {
                previews.delete(data.target);
            } else {
                previews.set(data.target, data);
            }
            decodeNextPreview();
            break;
        case "alignment-preview":
            previews.set("alignment", data);
            decodeNextPreview();
            break;
        case "warm-previews":
            nearby.clear();
            for (const request of data.requests) {
                if (previewing?.request.type !== "preview" || previewing.request.id !== request.id) {
                    nearby.set(request.id, request);
                }
            }
            decodeNextPreview();
            break;
        case "drop-preview":
            previews.delete(data.target);
            sourceInspector?.postMessage(data);
            break;
        case "thumbnail":
            if (!sourceOnly) {
                inspectSource(data);
                break;
            }
            thumbnails.set(data.id, data);
            decodeNextPreview();
            break;
        case "drop-thumbnails":
            for (const id of data.ids) thumbnails.delete(id);
            sourceInspector?.postMessage(data);
            break;
        case "retry-device":
            if (!sourceOnly && !active) engine = openDevice();
            break;
        case "stack":
            if (active?.proof) {
                if (!afterProof) afterProof = data;
                else postMessage({ type: "stack-error", id: data.id, message: "A stack is already waiting for the regional proof." });
            } else if (engine && !active) void stack(data);
            break;
        case "proof-render":
            if (engine && !active) void renderProof(data);
            else postMessage({ type: "proof-error", id: data.id, message: "Wait for the current render before starting a proof." });
            break;
        case "proof-compare":
            enqueueResult(() => compareProof(data));
            break;
        case "proof-cancel":
            if (active?.proof && active.id === data.id) {
                active.cancelled = true;
                active.task?.cancel();
            }
            break;
        case "live-preview-received":
            if (active?.id === data.id) {
                active.previewInFlight = false;
                sendLatestPreview(active);
            }
            break;
        case "pause":
        case "resume":
        case "cancel":
            if (active?.proof) {
                if (data.type === "cancel" && afterProof?.id === data.id) {
                    afterProof = null;
                    postMessage({ type: "cancelled", id: data.id });
                }
            } else if (active?.id === data.id) control(data.type, active);
            break;
        case "export":
        case "export-preview":
        case "result-preview":
            enqueueResult(() => deliver(data));
            break;
        case "inspect-pixel":
            enqueueResult(async () => {
                const { result, point } = data;
                const sample = JSON.parse((await cachedResult(result))?.source_at(...point) ?? "null");
                postMessage({ type: "inspected-pixel", result, point, sample });
            });
            break;
        case "restore-result":
            resultBackings.set(data.result, { key: data.backing, size: data.size, names: data.names });
            retainedFiles.set(data.result, data.files);
            captureIds.set(data.result, data.sourceIds);
            break;
        case "drop-results":
            enqueueResult(() => {
                for (const id of data.ids) forgetResult(id);
                for (const id of data.documents || []) forgetEditor(id);
            });
            break;
        case "result-effect":
            enqueueResult(() => renderEffect(data));
            break;
        case "clear-result-effect":
            releaseEffect();
            break;
        case "retouch-start":
        case "retouch-input":
        case "retouch-samples":
        case "retouch-view":
        case "retouch-project":
        case "retouch-recover":
        case "retouch-export":
        case "retouch-saved":
        case "retouch-restack":
        case "retouch-alternate":
        case "retouch-background":
            retouchTail = retouchTail.then(() => edit(data)).catch(error => {
                if (data.type === "retouch-export") {
                    postMessage({ type: "operation-error", id: data.id, message: diagnostic(error) });
                } else if (error?.name === "MissingProjectOriginals") {
                    postMessage({ type: "retouch-needs-originals", document: data.document, message: diagnostic(error) });
                } else {
                    postMessage({ type: "retouch-error", document: data.document, message: diagnostic(error) });
                }
            });
            break;
        case "retouch-cancel":
            cancelledRestacks.add(data.document);
            break;
        case "clear":
            retouchTail = retouchTail.then(() => {
                for (const editor of retouch.values()) editor.free();
                retouch.clear();
                projectNames.clear();
                for (const snapshot of pendingCheckpoints.values()) snapshot.free();
                pendingCheckpoints.clear();
                journals.clear();
                retainedFiles.clear();
                captureIds.clear();
                resultBackings.clear();
                cancelledRestacks.clear();
                for (const { image } of retained.values()) image.free();
                retained.clear();
                retainedBytes = 0;
            });
            thumbnails.clear();
            previews.clear();
            sourceInspector?.terminate();
            sourceInspector = null;
            nearby.clear();
            releaseEffect();
            break;
    }
});

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

function sendBytes(message, bytes) {
    postMessage({ ...message, bytes }, [bytes.buffer]);
}

function sendRaster(message, raster) {
    try {
        const [previewWidth, previewHeight] = raster.raster_dimensions();
        sendBytes({ ...message, previewWidth, previewHeight }, raster.take_bytes());
    } finally {
        raster.free();
    }
}

async function renderProof({ id, files, settings, region }) {
    const request = { id, proof: true, cancelled: false, task: null };
    active = request;
    try {
        const stacker = await engine;
        if (request.cancelled) return;
        request.task = stacker.start_proof(files, JSON.stringify(settings), JSON.stringify(region), serialized => {
            if (request.cancelled) return;
            const { completed, total } = JSON.parse(serialized);
            postMessage({ type: "proof-progress", id, completed, total });
        });
        const preview = await request.task.done;
        if (request.cancelled) preview.free();
        else sendRaster({ type: "proof-ready", id, pair: false }, preview);
    } catch (error) {
        if (!request.cancelled) postMessage({ type: "proof-error", id, message: diagnostic(error) });
    } finally {
        request.task?.free();
        active = null;
        const next = afterProof;
        afterProof = null;
        if (next) void stack(next);
        else decodeNextPreview();
    }
}

async function compareProof({ id, results, region }) {
    let left;
    let right;
    try {
        const coordinates = JSON.stringify(region);
        left = (await cachedResult(results[0]))?.proof_region(coordinates);
        right = (await cachedResult(results[1]))?.proof_region(coordinates);
        if (!left || !right) throw new Error("Open both saved renders before comparing them.");
        const [previewWidth, previewHeight] = left.raster_dimensions();
        const a = left.take_bytes();
        const b = right.take_bytes();
        const bytes = new Uint8Array(a.length + b.length);
        bytes.set(a);
        bytes.set(b, a.length);
        sendBytes({ type: "proof-ready", id, pair: true, previewWidth, previewHeight }, bytes);
    } catch (error) {
        postMessage({ type: "proof-error", id, message: diagnostic(error) });
    } finally {
        left?.free();
        right?.free();
    }
}

function inspectSource(request) {
    try {
        if (!sourceInspector) {
            sourceInspector = new Worker(new URL("./worker.js?sources", import.meta.url), { type: "module" });
            sourceInspector.addEventListener("message", ({ data }) => {
                if (data.type === "preview" || data.type === "thumbnail") sendBytes(data, data.bytes);
                else if (data.type === "preview-error" || data.type === "thumbnail-error") postMessage(data);
            });
        }
        sourceInspector.postMessage(request);
    } catch (error) {
        postMessage({ type: `${request.type}-error`, id: request.id, message: diagnostic(error) });
    }
}

function sendLatestPreview(request) {
    if (request.previewInFlight || !request.latestPreview) return;
    const { bytes, ...info } = request.latestPreview;
    request.latestPreview = null;
    request.previewInFlight = true;
    sendBytes({ ...info, type: "live-preview", id: request.id }, bytes);
}

function decodeNextPreview() {
    if (active || previewing) return;
    const request = previews.get("alignment") || previews.get("source") || previews.get("inspect") || previews.get("hover")
        || thumbnails.values().next().value || nearby.values().next().value;
    if (!request) return;
    if (request.type === "alignment-preview") {
        previews.delete("alignment");
    } else if (request.type === "preview") {
        nearby.delete(request.id);
        for (const [target, queued] of previews) {
            if (queued.id === request.id) previews.delete(target);
        }
    } else {
        thumbnails.delete(request.id);
    }

    const { id, file, type } = request;
    const done = wasm.then(async () => {
        if (type === "alignment-preview") {
            const pair = await preview_alignment_file(file, JSON.stringify(request.sample));
            sendRaster({ type, id }, pair);
            return;
        }
        const preview = await preview_file(file, type === "thumbnail", ...(request.viewport ?? [1, 1]), true);
        const [width, height] = preview.dimensions();
        const geometry = { width, height, baseWidth: width, baseHeight: height, x: 0, y: 0 };
        sendRaster({ type, id, geometry }, preview);
    }).catch((error) => {
        postMessage({ type: `${type}-error`, id, message: diagnostic(error) });
    }).finally(() => {
        previewing = null;
        decodeNextPreview();
    });
    previewing = { request, done };
}

async function control(action, request) {
    try {
        if (!request.task) {
            if (action === "cancel") request.cancelled = true;
            return;
        }
        if (action === "pause") await request.task.pause();
        else if (action === "resume") request.task.resume();
        else if (action === "cancel") request.task.cancel();
    } catch (error) {
        postMessage({ type: "control-error", id: request.id, message: diagnostic(error) });
    }
}

async function stack({ id, files, settings, sourceIds, background = false, replay }) {
    const request = { id, task: null, cancelled: false, previewInFlight: false, latestPreview: null };
    active = request;
    try {
        await previewing?.done;
        await retouchTail;
        const stacker = await engine;
        const serializedSettings = JSON.stringify(settings);
        for (const [index, file] of files.entries()) {
            const message = await stacker.capacity_error(file, serializedSettings, files.length, index === 0);
            if (request.cancelled) {
                postMessage({ type: "cancelled", id });
                return;
            }
            if (message) {
                postMessage({ type: "stack-error", id, needsDesktop: true, message });
                return;
            }
        }
        evictResults(0, [], true);
        request.task = stacker.start(files, serializedSettings, (serialized) => {
            const snapshot = JSON.parse(serialized);
            request.cancelled = snapshot.state === "Idle" && snapshot.cancel_acknowledged;
            postMessage({ type: "job-state", id, snapshot });
        }, background ? undefined : (info, bytes) => {
            request.latestPreview = { ...JSON.parse(info), bytes };
            sendLatestPreview(request);
        }, background, replay ? JSON.stringify(replay) : undefined);
        const image = await request.task.done;
        // Commit ownership only after the stack fits and its preview is ready.
        try {
            const review = JSON.parse(image.frame_review());
            const provenance = JSON.parse(image.provenance());
            if (settings.check_frames) {
                const preview = image.alignment_preview_size();
                sendBytes({ type: "frame-review", id, review, preview: preview ? Array.from(preview) : null },
                    image.alignment_preview_pixels());
                image.free();
                return;
            }
            const geometry = JSON.parse(image.geometry());
            const size = geometry.width * geometry.height * 12 + geometry.depthBytes + geometry.inspectionBytes;
            const names = files.map(file => file.name);
            const key = await writeResult(image);
            if (background) {
                if (!key) throw new Error("Could not save the full-resolution result. Free browser storage and retry.");
                postMessage({
                    type: "result", id, geometry, review, provenance, backing: key,
                    embeddedProfile: image.has_embedded_profile(),
                });
                image.free();
                return;
            }
            await retouchTail;
            evictResults(size);
            if (!key && retainedBytes + size > Math.max(maxSingleResultBytes, size)) {
                throw new Error("Browser storage is full. Close a project whose results you have saved, then retry this stack.");
            }
            sendRaster({
                type: "result", id, geometry, viewport, total: files.length, review, provenance,
                embeddedProfile: image.has_embedded_profile(), backing: key,
            }, image.preview_raster(...viewport));
            if (key) resultBackings.set(id, { key, size, names });
            retained.set(id, { image, size });
            retainedFiles.set(id, files);
            captureIds.set(id, sourceIds);
            retainedBytes += size;
        } catch (error) {
            image.free();
            throw error;
        }
    } catch (error) {
        const message = diagnostic(error);
        if (request.cancelled) {
            postMessage({ type: "cancelled", id });
        } else {
            postMessage({ type: "stack-error", id, message, frame: error?.frame });
        }
    } finally {
        request.task?.free();
        active = null;
        decodeNextPreview();
    }
}

function enqueueResult(action) {
    retouchTail = retouchTail.then(action).catch(error => {
        postMessage({ type: "error", message: diagnostic(error) });
    });
}

function forgetResident(id) {
    const entry = retained.get(id);
    if (entry) {
        entry.image.free();
        retained.delete(id);
        retainedBytes -= entry.size;
    }
}

function forgetEditor(id) {
    retouch.get(id)?.free();
    retouch.delete(id);
    projectNames.delete(id);
    releaseCheckpoint(id);
    journals.delete(id);
}

function forgetResult(id) {
    forgetResident(id);
    forgetEditor(id);
    resultBackings.delete(id);
    retainedFiles.delete(id);
    captureIds.delete(id);
}

function evictResults(incoming, keep = [], flush = false) {
    for (const id of retained.keys()) {
        if (!flush && retainedBytes + incoming <= Math.max(maxRetainedBytes, incoming)) break;
        if (!keep.includes(id) && resultBackings.has(id)) forgetResident(id);
    }
}

async function resultFile(key, create) {
    if (!/^[A-Za-z0-9_-]{1,120}$/.test(key)) throw new Error("Invalid result backing.");
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("pancake-stack-results", { create });
    return directory.getFileHandle(key, { create });
}

async function writeResult(image) {
    const key = crypto.randomUUID();
    let handle;
    try {
        const file = await resultFile(key, true);
        handle = await file.createSyncAccessHandle();
        let offset = 0;
        image.write_cache(bytes => {
            const count = handle.write(bytes, { at: offset });
            if (count !== bytes.length) throw new Error("Browser storage could not write the entire result.");
            offset += count;
        });
        handle.truncate(offset);
        handle.flush();
        return key;
    } catch {
        return null;
    } finally {
        handle?.close();
    }
}

async function cachedResult(id, keep = []) {
    await wasm;
    const entry = retained.get(id);
    if (entry) {
        retained.delete(id);
        retained.set(id, entry);
        return entry.image;
    }
    const backing = resultBackings.get(id);
    if (!backing) return null;
    evictResults(backing.size, keep);
    let file;
    try {
        file = await resultFile(backing.key, false);
    } catch {
        throw new Error("This result is missing from local storage. Open the project and choose Rebuild result.");
    }
    const image = await readResultCache(file, backing.names);
    retained.set(id, { image, size: backing.size });
    retainedBytes += backing.size;
    return image;
}

async function readResultCache(file, names) {
    const handle = await file.createSyncAccessHandle();
    let offset = 0;
    try {
        return BrowserImage.read_cache(limit => {
            const bytes = new Uint8Array(limit);
            const read = handle.read(bytes, { at: offset });
            offset += read;
            return bytes.subarray(0, read);
        }, names);
    } finally {
        handle.close();
    }
}

function releaseEffect() {
    if (wiggle) {
        wiggle.worker.terminate();
        wiggle = null;
    }
}

function wiggleWorker() {
    if (wiggle) return wiggle;
    const worker = new Worker(new URL("./wiggle-worker.js", import.meta.url), { type: "module" });
    const renderer = { worker, result: null, pending: null };
    wiggle = renderer;
    worker.addEventListener("message", ({ data }) => {
        if (wiggle !== renderer || renderer.pending !== data.id) return;
        renderer.pending = null;
        if (data.type === "result-effect") postMessage(data, [data.bytes.buffer]);
        else {
            renderer.result = null;
            postMessage(data);
        }
    });
    worker.addEventListener("error", (event) => {
        if (wiggle !== renderer) return;
        worker.terminate();
        wiggle = null;
        if (renderer.pending !== null) {
            postMessage({ type: "result-effect-error", id: renderer.pending, message: event.message || "The Wiggle worker is unavailable." });
        }
    });
    return renderer;
}

function requestWiggle(image, request) {
    const renderer = wiggleWorker();
    if (renderer.pending !== null) throw new Error("A Wiggle frame is still being rendered.");
    const next = { ...request, type: "render" };
    const transfer = [];
    if (renderer.result !== request.result) {
        const source = image.wiggle_source();
        try {
            next.geometry = source.geometry();
            next.colors = source.take_colors();
            next.samples = source.take_samples();
            transfer.push(next.colors.buffer, next.samples.buffer);
        } finally {
            source.free();
        }
    }
    renderer.worker.postMessage(next, transfer);
    renderer.pending = request.id;
    renderer.result = request.result;
}

async function renderEffect(request) {
    const { id, result, mode, viewport: size = viewport } = request;
    try {
        const image = await cachedResult(result);
        if (!image) throw new Error("Select a retained result first.");
        if (mode === "depth") {
            const preview = image.depth_preview(...size);
            try {
                const [width, height] = preview.dimensions();
                sendBytes({ type: "result-effect", id, width, height }, preview.take_bytes());
            } finally {
                preview.free();
            }
            return;
        }
        requestWiggle(image, request);
    } catch (error) {
        postMessage({ type: "result-effect-error", id, message: diagnostic(error) });
    }
}

async function deliver({ type, id, result, artifact, name, viewport: size = viewport }) {
    try {
        const image = await cachedResult(result);
        if (!image) throw new Error("Select a retained result first.");
        if (type === "result-preview") {
            sendRaster({ type, id, result, viewport: size, geometry: JSON.parse(image.geometry()) }, image.preview_raster(...size));
        } else if (type === "export-preview") {
            const preview = image.export_preview(JSON.stringify(artifact));
            const [width, height] = preview.raster_dimensions();
            sendRaster({ type, id, width, height }, preview);
        } else {
            let lastPercent = -1;
            const progress = (completed, total) => {
                if (artifact.kind === "source-attribution") {
                    const percent = Math.floor(100 * completed / total);
                    if (percent === lastPercent) return;
                    lastPercent = percent;
                }
                postMessage({ type: "export-progress", id, completed, total });
            };
            sendBytes({ type: "export", id }, image.export(JSON.stringify(artifact), name, progress));
        }
    } catch (error) {
        postMessage({
            type: type === "export" ? "operation-error" : `${type}-error`,
            id, message: diagnostic(error),
        });
    }
}


async function edit(command) {
    await wasm;
    const { type, document, file, result, viewport: size = viewport } = command;
    let editor = retouch.get(document);
    if (type === "retouch-start" && !editor) {
        const stack = await cachedResult(result);
        if (!stack) throw new Error("Select a completed stack.");
        editor = stack.retouch();
        if (command.project) editor.set_stack_project(JSON.stringify(command.project));
        editor.set_capture_labels(JSON.stringify(retainedFiles.get(result).map(file => file.name)));
        retouch.set(document, editor);
    }
    if (type === "retouch-project" && command.operation === "open") {
        if (editor?.dirty()) throw new Error("Save the open Retouch project before opening another workspace.");
        const opened = await openRetouchFile(file, command.originals || []);
        releaseCheckpoint(document);
        editor?.free();
        retouch.set(document, opened);
        projectNames.set(document, file.name);
        editor = opened;
    }
    if (type === "retouch-recover") {
        if (editor?.dirty()) throw new Error("Save the open project before recovering another workspace.");
        const recovered = await recoverEdits();
        releaseCheckpoint(document);
        editor?.free();
        retouch.set(document, recovered);
        projectNames.delete(document);
        editor = recovered;
    }
    if (!editor) throw new Error("Finish a stack or open a Retouch project.");
    if (type === "retouch-start" && command.area) {
        editor.input(JSON.stringify({ action: "select-rectangle", text: command.area.join(" "),
            numbers: [0, 0, 0] }));
    }
    const before = editor.save_point();
    const previousComparison = editor.comparison_state();
    let image = true;
    switch (type) {
        case "retouch-input": {
            if (command.input.action === "capture") {
                const frame = command.input.numbers[0];
                const source = await cachedResult(result);
                const original = retainedFiles.get(result)?.[frame];
                if (source && original) {
                    editor.pin_original(await editor.admit_frame(source, await engine, frame, original, scratchBacking), frame);
                    break;
                }
            }
            const input = JSON.stringify(command.input);
            const point = editor.stack_brush_start(input);
            if (point) {
                const [x, y] = point;
                const source = await cachedResult(result);
                const files = retainedFiles.get(result);
                const candidates = [];
                if (source && files) {
                    for (const frame of source.brush_frames(x, y, files.length)) {
                        try {
                            candidates.push(await editor.admit_frame(source, await engine, frame, files[frame], scratchBacking));
                        } catch {
                            // Another registered capture can still cover this point.
                        }
                    }
                }
                editor.prepare_brush(x, y, Uint32Array.from(candidates));
            }
            image = editor.input(input);
            if (!image && ["down", "move"].includes(command.input.action)) return;
            break;
        }
        case "retouch-alternate": {
            const base = captureIds.get(result);
            const other = captureIds.get(command.alternate);
            if (result === command.alternate || !base?.length || base.length !== other?.length ||
                !base.every((id, index) => id === other[index])) {
                throw new Error("Choose a different render made from the same captures and order.");
            }
            const current = await cachedResult(result);
            const alternate = await cachedResult(command.alternate, [result]);
            if (!current || !alternate) throw new Error("The alternate render is unavailable.");
            editor.pin_alternate(current, alternate);
            break;
        }
        case "retouch-samples":
            image = false;
            for (const input of command.samples) {
                image = editor.input(JSON.stringify(input)) || image;
            }
            break;
        case "retouch-background": {
            const files = retainedFiles.get(result);
            const source = await cachedResult(result);
            const index = (files?.length ?? editor.capture_count()) - 1;
            if (!editor.has_pinned_source()) {
                if (index < 0) throw new Error("Open a project with original frames to repair the background.");
                if (files && source) await editor.admit_frame(source, await engine, index, files[index], scratchBacking);
            }
            editor.preview_background(Math.max(0, index));
            break;
        }
        case "retouch-restack": {
            cancelledRestacks.delete(document);
            const inputs = retainedFiles.get(result);
            const source = await cachedResult(result);
            const frames = BrowserRetouch.repair_frames(command.frames, inputs?.length ?? editor.capture_count());
            if (inputs && source) {
                for (const frame of frames) {
                    if (cancelledRestacks.has(document)) throw new Error("Restack cancelled.");
                    await editor.admit_frame(source, await engine, frame, inputs[frame], scratchBacking);
                }
            }
            await editor.restack(await engine, Uint32Array.from(frames), command.method, command.apply,
                () => cancelledRestacks.has(document));
            break;
        }
        case "retouch-project":
            if (command.operation === "import-mask") await editor.import_mask(file);
            if (command.operation === "relink") {
                await editor.relink(await engine, command.frame, file, scratchBacking);
            }
            if (command.operation === "relink-all") {
                const stack = await cachedResult(result);
                const originals = retainedFiles.get(result);
                if (stack && originals) await linkCaptures(editor, stack, originals);
                let linked = 0;
                for (const candidate of command.files) {
                    try {
                        if (await editor.relink_matching(await engine, candidate, scratchBacking)) linked++;
                    } catch {
                        // Each matching original is independent. Report any links still missing.
                    }
                }
                editor.report_relinked(linked);
            }
            break;
        case "retouch-export": {
            const { id, artifact, name, savePoint } = command;
            const actual = Array.from(editor.save_point());
            if (!Array.isArray(savePoint) || actual.length !== savePoint.length ||
                actual.some((point, index) => point !== savePoint[index])) {
                throw new Error("This Retouch revision changed. Reopen Export and try again.");
            }
            let prepared = actual;
            if (artifact.kind === "project") {
                try {
                    const stack = await cachedResult(result);
                    const files = retainedFiles.get(result);
                    if (stack && files) await linkCaptures(editor, stack, files);
                } finally {
                    prepared = Array.from(editor.save_point());
                    if (prepared.some((point, index) => point !== actual[index])) {
                        postMessage({ type: "retouch-prepared", id, document, before: actual, after: prepared });
                        postMessage(retouchState(editor, command));
                    }
                }
            }
            const bytes = editor.export(JSON.stringify(artifact), name,
                (completed, total) => postMessage({ type: "export-progress", id, completed, total }));
            sendBytes({ type: "retouch-file", document, id, revision: editor.revision(), savePoint: prepared }, bytes);
            return;
        }
        case "retouch-saved":
            editor.saved(command.savePoint);
            image = false;
            break;
    }
    const event = retouchState(editor, command);
    if (image) {
        const detail = Uint32Array.from(command.detail || []);
        sendRaster(event, editor.preview(...size, detail, false));
        const sourceChanged = event.opening || type === "retouch-start" ||
            previousComparison !== editor.comparison_state();
        if (event.detailed && sourceChanged) {
            sendRaster({ type: "retouch-comparison", document, detailed: false,
                label: event.state.comparison_label },
                editor.preview(...size, new Uint32Array(), true));
        }
        if (sourceChanged || type === "retouch-view") {
            sendRaster({ type: "retouch-comparison", document, detailed: event.detailed,
                label: event.state.comparison_label },
                editor.preview(...size, detail, true));
        }
    } else {
        postMessage(event);
    }
    if (editor.dirty() && editor.save_point().some((value, index) => before[index] !== value)) {
        queueCheckpoint(document, editor.checkpoint());
    }
}

function retouchState(editor, { type, document, operation, detail }) {
    const opening = type === "retouch-recover" || (type === "retouch-project" && operation === "open");
    const state = JSON.parse(editor.state());
    return {
        type: "retouch-state", document, state, dirty: editor.dirty(),
        opening,
        bounds: detail || [...editor.bounds()], detailed: Boolean(detail), revision: editor.revision(),
        savePoint: Array.from(editor.save_point()), hasSelection: state.selection,
        outputBounds: Array.from(editor.bounds()),
        projectName: projectNames.get(document),
        stackProject: opening ? editor.stack_project() : undefined,
    };
}

async function linkCaptures(editor, stack, files) {
    const links = [];
    for (const [index, file] of files.entries()) {
        let digest = editor.known_fingerprint(index);
        if (!digest.length) {
            try {
                digest = new Uint8Array(await crypto.subtle.digest("SHA-256", await file.arrayBuffer()));
            } catch {
                // Already admitted layers remain saveable when an untouched source is unavailable.
            }
        }
        links.push([file.name, digest.length ? [...digest] : null]);
    }
    editor.catalog(stack, JSON.stringify(links));
}

async function openRetouchFile(file, originals) {
    if (file.size > 1024 * 1024 * 1024) throw new Error("The workfile exceeds this browser's supported size.");
    const reader = new FileReaderSync();
    let offset = 0;
    const read = limit => {
        const bytes = new Uint8Array(reader.readAsArrayBuffer(file.slice(offset, offset + limit)));
        offset += bytes.length;
        return bytes;
    };
    const header = new Uint8Array(reader.readAsArrayBuffer(file.slice(0, 8)));
    if (header[6] === 3) {
        const hint = BrowserRetouch.linked_cache_hint(read);
        offset = 0;
        let cached;
        if (hint) {
            const [key, names] = JSON.parse(hint);
            try { cached = await readResultCache(await resultFile(key, false), names); }
            catch { /* A missing or stale cache is rebuilt from the linked originals. */ }
        }
        return BrowserRetouch.open_linked(await engine, read, originals, cached);
    }
    return BrowserRetouch.open_backed(read, (start, size) => ({
        read(at, count) {
            if (at < 0 || at + count > size) throw new Error("Retouch storage page is outside the original donor.");
            return new Uint8Array(reader.readAsArrayBuffer(file.slice(start + at, start + at + count)));
        },
        dispose() {},
    }));
}


async function scratchBacking() {
    if (!navigator.storage?.getDirectory) return null;
    const root = await navigator.storage.getDirectory();
    const directory = await root.getDirectoryHandle("pancake-retouch-scratch", { create: true });
    const name = crypto.randomUUID();
    const file = await directory.getFileHandle(name, { create: true });
    if (!file.createSyncAccessHandle) {
        await directory.removeEntry(name);
        return null;
    }
    const handle = await file.createSyncAccessHandle();
    let end = 0;
    return {
        append(bytes) {
            if (handle.write(bytes, { at: end }) !== bytes.length) throw new Error("Donor scratch storage is full.");
            end += bytes.length;
        },
        read(offset, count) {
            const bytes = new Uint8Array(count);
            if (handle.read(bytes, { at: offset }) !== count) throw new Error("Donor scratch storage is incomplete.");
            return bytes;
        },
        dispose() {
            handle.close();
            void directory.removeEntry(name).catch(() => {});
        },
    };
}


let recoveryDatabase;
function recoveryDb() {
    recoveryDatabase ??= new Promise((resolve, reject) => {
        const request = indexedDB.open("pancake-retouch-recovery", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("checkpoints");
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
    return recoveryDatabase;
}

function releaseCheckpoint(document) {
    pendingCheckpoints.get(document)?.free();
    pendingCheckpoints.delete(document);
    journals.delete(document);
}

function queueCheckpoint(document, snapshot) {
    pendingCheckpoints.get(document)?.free();
    pendingCheckpoints.set(document, snapshot);
    if (!writingCheckpoint) void writeCheckpoints();
}

async function writeCheckpoints() {
    writingCheckpoint = true;
    while (pendingCheckpoints.size) {
        const [document, snapshot] = pendingCheckpoints.entries().next().value;
        pendingCheckpoints.delete(document);
        try {
            if (navigator.storage?.getDirectory) await writeCheckpoint(document, snapshot);
        } catch (error) {
            postMessage({ type: "retouch-error", document, message: "Recovery could not be saved. " + diagnostic(error) });
        } finally {
            snapshot.free();
        }
    }
    writingCheckpoint = false;
}

async function writeCheckpoint(document, snapshot) {
    let journal = journals.get(document);
    if (!journal) {
        journal = { name: crypto.randomUUID(), assets: 0 };
        journals.set(document, journal);
    }
    const root = await navigator.storage.getDirectory();
    const parent = await root.getDirectoryHandle("pancake-retouch-recovery", { create: true });
    const directory = await parent.getDirectoryHandle(journal.name, { create: true });
    for (let index = journal.assets; index < snapshot.asset_count(); index++) {
        const file = await directory.getFileHandle("asset-" + index, { create: true });
        const handle = await file.createSyncAccessHandle();
        try {
            let offset = 0;
            handle.truncate(0);
            snapshot.write_asset(index, (bytes) => {
                if (handle.write(bytes, { at: offset }) !== bytes.length) throw new Error("Recovery storage is full.");
                offset += bytes.length;
            });
            handle.flush();
        } finally {
            handle.close();
        }
        journal.assets = index + 1;
    }
    const store = await recoveryDb();
    await new Promise((resolve, reject) => {
        const transaction = store.transaction("checkpoints", "readwrite");
        transaction.oncomplete = resolve;
        transaction.onabort = () => reject(transaction.error);
        transaction.objectStore("checkpoints").put({
            name: journal.name, count: snapshot.asset_count(), header: snapshot.header(),
        }, "latest");
    });
}

async function recoverEdits() {
    const store = await recoveryDb();
    const entry = await new Promise((resolve, reject) => {
        const request = store.transaction("checkpoints").objectStore("checkpoints").get("latest");
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
    if (!entry) throw new Error("No retouch recovery is available.");
    const root = await navigator.storage.getDirectory();
    const parent = await root.getDirectoryHandle("pancake-retouch-recovery");
    const directory = await parent.getDirectoryHandle(entry.name);
    const handles = [];
    try {
        for (let index = 0; index < entry.count; index++) {
            const file = await directory.getFileHandle("asset-" + index);
            handles.push(await file.createSyncAccessHandle());
        }
        return BrowserRetouch.recover(entry.header, handles.map(handle => (offset, count) => {
            const data = new Uint8Array(count);
            return data.subarray(0, handle.read(data, { at: offset }));
        }));
    } finally {
        for (const handle of handles) handle.close();
    }
}
