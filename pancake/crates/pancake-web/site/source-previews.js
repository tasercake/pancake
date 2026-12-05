import { coversViewport } from "./viewer.js";
import contract from "./workspace.json" with { type: "json" };
const cacheLimit = 4;
const cachePixelLimit = 16 * 1024 * 1024;

export function makePicture({ bytes, geometry, viewport }, label) {
    return { ...geometry, viewport, label, url: URL.createObjectURL(new Blob([bytes], { type: "image/png" })) };
}

export function release(picture) {
    if (picture) URL.revokeObjectURL(picture.url);
}

// Files are immutable within an import. A click can take over an in-flight hover
// for the same file and viewport, and nearby files can be prepared while idle.
export function createSourcePreviews(viewer, worker, placeholder, showError) {
    const views = { source: null, hover: null };
    const cache = new Map();
    const decoding = new Map();
    let neighbors = [];
    let identities = new WeakMap();
    let sequence = 0;
    let exitTimer;

    function active(file) {
        return views.source?.file === file || views.hover?.file === file;
    }

    function usable(file) {
        const picture = cache.get(file);
        return picture && coversViewport(picture, picture.raster, viewer.viewport()) ? picture : null;
    }

    function finishComparison(view, error) {
        const complete = view?.comparisonComplete;
        if (complete) {
            view.comparisonComplete = null;
            complete(error);
        }
        return Boolean(complete);
    }

    function paint(name) {
        const view = views[name];
        const picture = view && usable(view.file);
        viewer.setImage(name, picture || null);
        if (name === "source") {
            placeholder.hidden = !view || view.comparing || Boolean(picture) || view.failed;
            if (!placeholder.hidden) placeholder.textContent = "Loading source preview";
            if (picture) finishComparison(view);
        }
    }

    function cancelDecode(file, load) {
        decoding.delete(file);
        load.image.removeAttribute("src");
        release(load.picture);
    }

    function request(file, target) {
        if (!identities.has(file)) identities.set(file, ++sequence);
        return { type: "preview", target, id: identities.get(file), file, viewport: viewer.viewport() };
    }

    function sync(name) {
        const file = views[name]?.file;
        const cached = usable(file);
        if (cached) {
            cache.delete(file);
            cache.set(file, cached);
        }
        paint(name);
        worker.postMessage(file && !cached && !decoding.has(file)
            ? request(file, name)
            : { type: "drop-preview", target: name });
    }

    function prefetch(files) {
        neighbors = files;
        for (const [file, load] of decoding) {
            if (!active(file) && !neighbors.includes(file)) cancelDecode(file, load);
        }
        const pending = neighbors.filter(file => !active(file) && !usable(file) && !decoding.has(file));
        worker.postMessage({ type: "warm-previews", requests: pending.map(file => request(file)) });
    }

    function point(name, file, comparing = false, comparisonComplete = null) {
        const previous = views[name];
        if (previous?.file === file) {
            if (previous) {
                previous.comparing = comparing;
                previous.comparisonComplete = comparisonComplete;
                sync(name);
            }
            return;
        }
        views[name] = file ? { file, comparing, failed: false, comparisonComplete } : null;
        const oldLoad = decoding.get(previous?.file);
        if (oldLoad && !active(previous.file) && !neighbors.includes(previous.file)) {
            cancelDecode(previous.file, oldLoad);
        }
        sync(name);
        trim();
    }

    function hover(frame) {
        clearTimeout(exitTimer);
        point("hover", frame?.file);
    }

    function fail(file, message) {
        if (views.source?.file !== file) return;
        views.source.failed = true;
        paint("source");
        if (!finishComparison(views.source, message)) showError(message);
    }

    function trim() {
        let total = 0;
        for (const { raster: [width, height] } of cache.values()) total += width * height;
        for (const [file, picture] of cache) {
            if (cache.size <= cacheLimit && total <= cachePixelLimit) break;
            if (!active(file)) {
                cache.delete(file);
                const [width, height] = picture.raster;
                total -= width * height;
                release(picture);
            }
        }
    }

    async function receive({ type, id, message, ...data }) {
        const files = [views.source?.file, views.hover?.file, ...neighbors];
        const file = files.find(candidate => identities.get(candidate) === id);
        if (!file) return;
        if (type === "preview-error") {
            fail(file, message);
            return;
        }
        if (decoding.has(file) || usable(file)) return;
        const picture = { ...makePicture(data, file.name), file };
        const image = new Image();
        const load = { picture, image };
        decoding.set(file, load);
        image.src = picture.url;
        try {
            await image.decode();
        } catch {
            if (decoding.get(file) === load) {
                cancelDecode(file, load);
                fail(file, `The browser could not display ${file.name}.`);
            }
            return;
        }
        if (decoding.get(file) !== load) return;
        decoding.delete(file);
        picture.raster = [image.naturalWidth, image.naturalHeight];
        if (!coversViewport(picture, picture.raster, viewer.viewport())) {
            release(picture);
            fail(file, `The preview for ${file.name} does not cover the viewer.`);
            return;
        }
        const previous = cache.get(file);
        cache.delete(file);
        cache.set(file, picture);
        for (const [name, view] of Object.entries(views)) {
            if (view?.file === file) paint(name);
        }
        release(previous);
        trim();
    }

    return {
        select(file, comparing, comparisonComplete) {
            point("source", file, comparing, comparisonComplete);
        },
        hover,
        leave(frame) {
            if (views.hover?.file !== frame.file) return;
            clearTimeout(exitTimer);
            exitTimer = setTimeout(() => hover(null), contract.viewer.hover_exit_ms);
        },
        prefetch,
        resize() {
            identities = new WeakMap();
            for (const [file, load] of decoding) cancelDecode(file, load);
            for (const [name, view] of Object.entries(views)) {
                if (view) view.failed = false;
                sync(name);
            }
            prefetch(neighbors);
        },
        forget(file) {
            release(cache.get(file));
            cache.delete(file);
        },
        reset() {
            prefetch([]);
            hover(null);
            point("source");
            for (const picture of cache.values()) release(picture);
            cache.clear();
            identities = new WeakMap();
        },
        receive,
    };
}
