import init, { BrowserScene } from "./engine.js";

const wasm = init().then(() => null, error => error);
let queued = Promise.resolve();
let scene = null;

self.addEventListener("message", ({ data }) => {
    // Scene replacement and rendering stay in order, even during Wasm startup.
    queued = queued.then(() => render(data));
});

function releaseScene() {
    scene?.free();
    scene = null;
}

async function render({ type, id, geometry, colors, samples, turn, magnitude, pivot }) {
    if (type === "clear") {
        releaseScene();
        return;
    }
    try {
        const unavailable = await wasm;
        if (unavailable) throw unavailable;
        if (geometry) {
            releaseScene();
            scene = BrowserScene.from_transfer(geometry, colors, samples);
        }
        if (!scene) throw new Error("The Wiggle scene is unavailable.");
        const [width, height] = scene.dimensions();
        const bytes = scene.wiggle(turn, magnitude, pivot);
        postMessage({ type: "result-effect", id, width, height, bytes }, [bytes.buffer]);
    } catch (error) {
        releaseScene();
        const message = error instanceof Error ? error.message : String(error);
        postMessage({ type: "result-effect-error", id, message });
    }
}
