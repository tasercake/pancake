// Match Stackroom's immediate entry and 100 ms exit delay.
const hoverExitDelay = 100;
const cacheLimit = 4;

export function makePicture({ bytes, geometry }, label) {
    return { ...geometry, label, url: URL.createObjectURL(new Blob([bytes], { type: "image/png" })) };
}

export function release(picture) {
    if (picture) URL.revokeObjectURL(picture.url);
}

// Keep the committed view and the transient hover independent. Files within an
// import are immutable; the worker can reuse one request when hover becomes a click.
export function createSourcePreviews(viewer, worker, placeholder, showError) {
    const views = { source: null, hover: null };
    const cache = new Map();
    const decoding = new Map();
    let identities = new WeakMap();
    let sequence = 0;
    let exitTimer;

    function active(file) {
        return views.source?.file === file || views.hover?.file === file;
    }

    function paint(name) {
        const view = views[name];
        const picture = view && (cache.get(view.file) || view.thumbnail);
        viewer.setImage(name, picture || null);
        if (name === "source") {
            placeholder.hidden = !view || view.comparing || Boolean(picture) || view.failed;
            if (!placeholder.hidden) placeholder.textContent = "Loading source preview";
        }
    }

    function cancelDecode(file, load) {
        decoding.delete(file);
        load.image.removeAttribute("src");
        release(load.picture);
    }

    function point(name, file, thumbnail, comparing = false) {
        const previous = views[name];
        if (previous?.file === file) {
            if (previous) {
                previous.comparing = comparing;
                previous.thumbnail = thumbnail;
                paint(name);
            }
            return;
        }
        if (file && !identities.has(file)) identities.set(file, ++sequence);
        const id = file && identities.get(file);
        views[name] = file ? { file, id, thumbnail, comparing, failed: false } : null;
        const oldLoad = decoding.get(previous?.file);
        if (oldLoad && !active(previous.file)) cancelDecode(previous.file, oldLoad);
        const cached = cache.get(file);
        if (cached) {
            cache.delete(file);
            cache.set(file, cached);
        }
        paint(name);
        worker.postMessage(file && !cached && !decoding.has(file)
            ? { type: "preview", target: name, id, file }
            : { type: "drop-preview", target: name });
    }

    function hover(frame) {
        clearTimeout(exitTimer);
        point("hover", frame?.file, frame?.thumbnail);
    }

    function paintFile(file) {
        for (const [name, view] of Object.entries(views)) {
            if (view?.file === file) paint(name);
        }
    }

    function fail(id, message) {
        if (views.source?.id !== id) return;
        views.source.failed = true;
        paint("source");
        showError(message);
    }

    async function receive({ type, id, message, ...data }) {
        const view = Object.values(views).find((entry) => entry?.id === id);
        if (!view) return;
        if (type === "preview-error") {
            fail(id, message);
            return;
        }
        const { file } = view;
        if (decoding.has(file) || cache.has(file)) return;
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
                fail(id, `The browser could not display ${file.name}.`);
            }
            return;
        }
        if (decoding.get(file) !== load) return;
        decoding.delete(file);
        cache.set(file, picture);
        paintFile(file);
        for (const [oldFile, oldPicture] of cache) {
            if (cache.size <= cacheLimit) break;
            if (!active(oldFile)) {
                cache.delete(oldFile);
                release(oldPicture);
            }
        }
    }

    return {
        select(file, thumbnail, comparing) {
            point("source", file, thumbnail, comparing);
        },
        hover,
        leave(frame) {
            if (views.hover?.file !== frame.file) return;
            clearTimeout(exitTimer);
            exitTimer = setTimeout(() => hover(null), hoverExitDelay);
        },
        thumbnail(frame) {
            for (const view of Object.values(views)) {
                if (view?.file === frame.file) view.thumbnail = frame.thumbnail;
            }
            paintFile(frame.file);
        },
        forget(file) {
            release(cache.get(file));
            cache.delete(file);
        },
        reset() {
            hover(null);
            point("source");
            for (const picture of cache.values()) release(picture);
            cache.clear();
            identities = new WeakMap();
        },
        receive,
    };
}
