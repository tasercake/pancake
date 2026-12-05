import init, { BrowserStacker, app_version, preview_file } from "./engine.js";
import { zipImages } from "./zip.js";

// Leave room for the shared stack working set, preview conversion and exports.
const maxRetainedBytes = 512 * 1024 * 1024;
const retained = new Map();
let retainedBytes = 0;
let active = null;
let previewing = null;
let sourceInspector = null;
let effectScene = null;
let viewport = [1, 1];
const previews = new Map();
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
            if (active?.id === data.id) void control(data.type, active);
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
        switch (action) {
            case "pause":
                if (!request.task) {
                    request.pauseRequested = true;
                } else if (await request.task.pause() && active === request && !request.cancelled) {
                    request.paused = true;
                    postMessage({ type: "paused", id: request.id });
                }
                break;
            case "resume":
                if (request.task?.resume()) {
                    request.paused = false;
                    postMessage({ type: "resumed", id: request.id });
                }
                break;
            case "cancel":
                request.cancelled = request.task ? request.task.cancel() : true;
                break;
        }
    } catch (error) {
        postMessage({
            type: "control-error", id: request.id,
            state: request.paused ? "Paused" : "Running", message: diagnostic(error),
        });
    }
}

async function stack({ id, files, settings }) {
    const request = { id, task: null, cancelled: false, pauseRequested: false, previewInFlight: false, latestPreview: null };
    active = request;
    try {
        await previewing?.done;
        const stacker = await engine;
        if (request.cancelled) {
            postMessage({ type: "cancelled", id });
            return;
        }
        request.task = stacker.start(files, JSON.stringify(settings), (status) => {
            postMessage({ ...JSON.parse(status), type: "progress", id });
        }, (info, bytes) => {
            request.latestPreview = { ...JSON.parse(info), bytes };
            sendLatestPreview(request);
        });
        if (request.pauseRequested) void control("pause", request);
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
        if (request.cancelled && message === "stack cancelled") {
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
    effectScene?.scene.free();
    effectScene = null;
}

function renderEffect({ id, result, mode, viewport: size, turn, magnitude, pivot }) {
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
        if (effectScene?.result !== result) {
            releaseEffect();
            effectScene = { result, scene: image.scene() };
        }
        const { scene } = effectScene;
        const [width, height] = scene.dimensions();
        sendBytes({ type: "result-effect", id, width, height }, scene.wiggle(turn, magnitude, pivot));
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
            if (effectScene?.result === result) releaseEffect();
            retainedBytes += cropBytes;
            sendBytes({ type: "cropped", id, viewport: size, geometry: JSON.parse(image.geometry()) }, bytes);
        } else if (type === "batch") {
            const archive = zipImages([
                { name: "Pancake Stacker.jpg", bytes: image.export("jpg", "8") },
                { name: "Pancake Stacker.png", bytes: image.export("png", "16") },
                { name: "Pancake Stacker.tif", bytes: image.export("tiff", "16") },
            ]);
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
