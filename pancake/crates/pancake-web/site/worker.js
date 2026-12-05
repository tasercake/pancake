import init, { BrowserStacker, app_version, preview_file, source_order } from "./engine.js";
import { zipImages } from "./zip.js";
import contract from "./workspace.json" with { type: "json" };

// Leave room for the shared stack working set, preview conversion and exports.
const maxRetainedBytes = 512 * 1024 * 1024;
const retained = new Map();
let retainedBytes = 0;
let active = null;
let previewing = null;
let sourceInspector = null;
let viewport = [1, 1];
const previews = new Map();
let wiggle = null;
const thumbnails = new Map();
const nearby = new Map();

// Source inspection can decode on a separate worker while this one owns a stack.
const sourceOnly = new URL(import.meta.url).searchParams.has("sources");
const wasm = init().then(() => {
    if (!sourceOnly) postMessage({ type: "version", version: app_version() });
});
const engine = sourceOnly ? null : wasm.then(() => BrowserStacker.open());
engine?.then(
    (stacker) => postMessage({ type: "ready", maxBufferBytes: stacker.max_buffer_bytes }),
    (error) => postMessage({ type: "unavailable", message: diagnostic(error) }),
);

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
            thumbnails.set(data.id, data);
            decodeNextPreview();
            break;
        case "drop-thumbnails":
            for (const id of data.ids) thumbnails.delete(id);
            break;
        case "stack":
            if (engine && !active) void stack(data);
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
            if (active?.id === data.id) control(data.type, active);
            break;
        case "crop":
        case "export":
        case "batch":
            if (!active) deliver(data);
            break;
        case "result-preview":
            deliver(data);
            break;
        case "result-effect":
            renderEffect(data);
            break;
        case "clear-result-effect":
            releaseEffect();
            break;
        case "clear":
            for (const image of retained.values()) image.free();
            retained.clear();
            retainedBytes = 0;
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

function inspectSource(request) {
    try {
        if (!sourceInspector) {
            sourceInspector = new Worker(new URL("./worker.js?sources", import.meta.url), { type: "module" });
            sourceInspector.addEventListener("message", ({ data }) => {
                if (data.type === "preview") sendBytes(data, data.bytes);
                else if (data.type === "preview-error") postMessage(data);
            });
        }
        sourceInspector.postMessage(request);
    } catch (error) {
        postMessage({ type: "preview-error", id: request.id, message: diagnostic(error) });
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
    const request = previews.get("source") || previews.get("hover")
        || thumbnails.values().next().value || nearby.values().next().value;
    if (!request) return;
    if (request.type === "preview") {
        nearby.delete(request.id);
        for (const [target, queued] of previews) {
            if (queued.id === request.id) previews.delete(target);
        }
    } else {
        thumbnails.delete(request.id);
    }

    const { id, file, type } = request;
    const done = wasm.then(async () => {
        const preview = await preview_file(file, type === "thumbnail", ...(request.viewport ?? [1, 1]));
        try {
            const [width, height] = preview.dimensions();
            const geometry = { width, height, baseWidth: width, baseHeight: height, x: 0, y: 0 };
            sendBytes({ type, id, geometry }, preview.take_bytes());
        } finally {
            preview.free();
        }
    }).catch((error) => {
        if (type === "preview") postMessage({ type: "preview-error", id, message: diagnostic(error) });
    }).finally(() => {
        previewing = null;
        decodeNextPreview();
    });
    previewing = { request, done };
}

async function control(action, request) {
    try {
        if (!request.task) return;
        if (action === "pause") await request.task.pause();
        else if (action === "resume") request.task.resume();
        else if (action === "cancel") request.task.cancel();
    } catch (error) {
        postMessage({ type: "control-error", id: request.id, message: diagnostic(error) });
    }
}

async function stack({ id, files, settings }) {
    const request = { id, task: null, cancelled: false, previewInFlight: false, latestPreview: null };
    active = request;
    try {
        await previewing?.done;
        const stacker = await engine;
        request.task = stacker.start(files, JSON.stringify(settings), (serialized) => {
            const snapshot = JSON.parse(serialized);
            request.cancelled = snapshot.state === "Idle" && snapshot.cancel_acknowledged;
            postMessage({ type: "job-state", id, snapshot });
        }, (info, bytes) => {
            request.latestPreview = { ...JSON.parse(info), bytes };
            sendLatestPreview(request);
        });
        const image = await request.task.done;
        // Commit ownership only after the stack fits and its preview is ready.
        try {
            const geometry = JSON.parse(image.geometry());
            const size = geometry.width * geometry.height * 12 + geometry.depthBytes;
            checkRetention(size);
            sendBytes({ type: "result", id, geometry, viewport, total: files.length }, image.preview(...viewport));
            retained.set(id, image);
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
            postMessage({ type: "stack-error", id, message });
        }
    } finally {
        request.task?.free();
        active = null;
        decodeNextPreview();
    }
}

function checkRetention(additional) {
    if (retainedBytes + additional > maxRetainedBytes) {
        throw new Error("The workspace can retain up to 512 MiB of results. Export any results you need, then start a new workspace.");
    }
}

function releaseEffect() {
    if (wiggle) {
        wiggle.result = null;
        wiggle.worker.postMessage({ type: "clear" });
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

function renderEffect(request) {
    const { id, result, mode, viewport: size = viewport } = request;
    try {
        const image = retained.get(result);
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

function deliver({ type, id, result, extension, depth, viewport: size = viewport }) {
    try {
        const image = retained.get(result);
        if (!image) throw new Error("Select a retained result first.");
        if (type === "result-preview") {
            sendBytes({ type, id, result, viewport: size, geometry: JSON.parse(image.geometry()) }, image.preview(...size));
        } else if (type === "crop") {
            const { cropBytes } = JSON.parse(image.geometry());
            if (!cropBytes) throw new Error("This result has no aligned margins to crop.");
            checkRetention(cropBytes);
            const bytes = image.crop(...size);
            if (wiggle?.result === result) releaseEffect();
            retainedBytes += cropBytes;
            sendBytes({ type: "cropped", id, viewport: size, geometry: JSON.parse(image.geometry()) }, bytes);
        } else if (type === "batch") {
            const archive = zipImages(contract.batch.map(({ id, depth }) => {
                const format = contract.formats.find(format => format.id === id);
                return { name: `Pancake Stacker.${format.extension}`, bytes: image.export(id, String(depth)) };
            }));
            postMessage({ type: "batch", id, blob: archive });
        } else {
            sendBytes({ type: "export", id, extension }, image.export(extension, depth));
        }
    } catch (error) {
        postMessage({
            type: type === "result-preview" ? "result-preview-error" : "operation-error",
            id, message: diagnostic(error),
        });
    }
}
