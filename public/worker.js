import init, { BrowserStacker, preview_file } from "./engine.js";

let active = null;
let retained = null;
let previewing = null;
let queuedPreview = null;

const wasm = init();
const engine = wasm.then(() => BrowserStacker.open());
engine.then(
    (stacker) => postMessage({ type: "ready", maxBufferBytes: stacker.max_buffer_bytes }),
    (error) => postMessage({ type: "unavailable", message: diagnostic(error) }),
);

self.addEventListener("message", ({ data }) => {
    switch (data.type) {
        case "preview":
            queuedPreview = data;
            decodeNextPreview();
            break;
        case "stack":
            if (!active) void stack(data);
            break;
        case "cancel":
            if (active?.id === data.id) {
                active.cancelled = active.task ? active.task.cancel() : true;
            }
            break;
        case "export":
            if (!active) encode(data);
            break;
        case "clear":
            retained?.free();
            retained = null;
            break;
    }
});

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

function sendBytes(message, bytes) {
    postMessage({ ...message, bytes }, [bytes.buffer]);
}

function decodeNextPreview() {
    if (active || previewing || !queuedPreview) return;
    const { id, file } = queuedPreview;
    queuedPreview = null;
    previewing = wasm.then(() => preview_file(file)).then(
        (bytes) => sendBytes({ type: "preview", id }, bytes),
        (error) => postMessage({ type: "preview-error", id, message: diagnostic(error) }),
    ).finally(() => {
        previewing = null;
        decodeNextPreview();
    });
}

async function stack({ id, files, settings }) {
    const request = { id, task: null, cancelled: false };
    active = request;
    try {
        await previewing;
        const stacker = await engine;
        if (request.cancelled) {
            postMessage({ type: "cancelled", id });
            return;
        }
        request.task = stacker.start(files, JSON.stringify(settings), (completed, total) => {
            postMessage({ type: "progress", id, completed, total });
        });
        const image = await request.task.done;
        // Commit ownership only after a usable preview exists.
        let bytes;
        try {
            bytes = image.preview();
        } catch (error) {
            image.free();
            throw error;
        }
        retained?.free();
        retained = image;
        sendBytes({ type: "result", id, width: image.width, height: image.height }, bytes);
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

function encode({ extension, depth, quality }) {
    try {
        if (!retained) throw new Error("Start a stack before exporting.");
        const bytes = retained.export(extension, depth, quality);
        sendBytes({ type: "export", extension }, bytes);
    } catch (error) {
        postMessage({ type: "export-error", message: diagnostic(error) });
    }
}
