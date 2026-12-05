// One first-frame coordinate space for the result, source and comparison divider.
export function createViewer(viewer, changeSource, changeView) {
    const source = viewer.querySelector("#source-image");
    const result = viewer.querySelector("#result-image");
    const effect = viewer.querySelector("#effect-image");
    const tools = viewer.querySelector("#result-views");
    const layer = viewer.querySelector("#source-layer");
    const divider = viewer.querySelector("#split");
    const pictures = new Map();
    let mode = "source";
    let detail = 0;
    let center = null;
    let split = 0.5;
    let gesture = null;
    let geometry;

    function draw() {
        const width = viewer.clientWidth;
        const height = viewer.clientHeight;
        const base = pictures.get(mode === "source" ? source : result);
        const fit = base ? Math.min(4, width / base.baseWidth, height / base.baseHeight) : 1;
        const zoom = Math.max(fit, detail);
        const x = width / 2 - (detail > fit && center ? center.x : (base?.baseWidth || 0) / 2) * zoom;
        const y = height / 2 - (detail > fit && center ? center.y : (base?.baseHeight || 0) / 2) * zoom;
        const comparing = mode === "compare" && hasPixels(source) && hasPixels(result);
        geometry = { width, height, base, fit, zoom, x, y, comparing };
        viewer.dataset.mode = comparing ? "compare" : detail > fit && base ? "pan" : "fit";
        viewer.style.setProperty("--viewer-height", `${height}px`);
        source.hidden = !(mode === "source" || comparing) || !hasPixels(source);
        effect.hidden = mode !== "result" || !pictures.has(effect);
        result.hidden = mode === "source" || !hasPixels(result) || !effect.hidden;
        layer.style.clipPath = comparing ? `inset(0 ${(1 - split) * 100}% 0 0)` : "none";
        divider.hidden = !comparing;
        divider.style.left = `${split * 100}%`;
        divider.setAttribute("aria-valuenow", Math.round(split * 100));
        for (const [image, picture] of pictures) {
            const box = imageBox(image, picture);
            Object.assign(image.style, {
                left: `${box.x}px`, top: `${box.y}px`,
                width: `${box.width}px`, height: `${box.height}px`,
            });
        }
    }

    function imageBox(image, picture) {
        // The desktop stretches the first original over the full result canvas.
        const compareSource = image === source && mode === "compare" && geometry.base;
        return {
            x: geometry.x + (compareSource ? 0 : picture.x * geometry.zoom),
            y: geometry.y + (compareSource ? 0 : picture.y * geometry.zoom),
            width: (compareSource ? geometry.base.baseWidth : picture.width) * geometry.zoom,
            height: (compareSource ? geometry.base.baseHeight : picture.height) * geometry.zoom,
        };
    }

    function hasPixels(image) {
        return pictures.has(image) && image.complete && image.naturalWidth > 0;
    }

    function setImage(name, picture) {
        const image = name === "source" ? source : result;
        if (picture) {
            pictures.set(image, picture);
            if (image.src !== picture.url) image.src = picture.url;
            image.alt = picture.label;
        } else {
            pictures.delete(image);
            image.removeAttribute("src");
        }
        draw();
    }

    function setEffect(frame, label) {
        if (!frame) {
            pictures.delete(effect);
            effect.width = 0;
            effect.height = 0;
            draw();
            return;
        }
        const picture = pictures.get(result);
        if (effect.width !== frame.width) effect.width = frame.width;
        if (effect.height !== frame.height) effect.height = frame.height;
        const context = effect.getContext("2d");
        if (!context) throw new Error("The browser could not create the result view at its full size.");
        const pixels = new Uint8ClampedArray(frame.bytes.buffer, frame.bytes.byteOffset, frame.bytes.length);
        context.putImageData(new ImageData(pixels, frame.width, frame.height), 0, 0);
        if (pictures.get(effect) !== picture) {
            pictures.set(effect, picture);
            effect.setAttribute("aria-label", label);
            draw();
        }
    }

    function setZoom(scale) {
        if (!geometry.base) return;
        const { width, height, x, y, zoom, fit } = geometry;
        center = { x: (width / 2 - x) / zoom, y: (height / 2 - y) / zoom };
        detail = scale <= fit ? 0 : Math.min(4, scale);
        draw();
    }

    function moveDivider(value) {
        split = Math.max(0.02, Math.min(0.98, value));
        draw();
    }

    new ResizeObserver(draw).observe(viewer);
    for (const image of [source, result]) {
        image.addEventListener("load", () => { draw(); changeView(); });
        image.addEventListener("error", () => { draw(); changeView(); });
    }
    viewer.addEventListener("keydown", (event) => {
        if (tools.contains(event.target)) return;
        if (event.target === divider) {
            if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
            event.preventDefault();
            if (event.key === "Home" || event.key === "End") moveDivider(event.key === "Home" ? 0 : 1);
            else moveDivider(split + (event.key === "ArrowLeft" ? -0.02 : 0.02));
        } else if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault();
            changeSource(event.key === "ArrowLeft" ? -1 : 1);
        } else if (["+", "=", "-"].includes(event.key) && geometry.base) {
            event.preventDefault();
            setZoom(geometry.zoom * (event.key === "-" ? 1 / 1.35 : 1.35));
        }
    });
    viewer.addEventListener("wheel", (event) => {
        if (tools.contains(event.target)) return;
        if (!geometry.base || event.ctrlKey || event.deltaY === 0) return;
        event.preventDefault();
        setZoom(geometry.zoom * (event.deltaY > 0 ? 1 / 1.18 : 1.18));
    }, { passive: false });

    viewer.addEventListener("pointerdown", (event) => {
        if (tools.contains(event.target)) return;
        if (event.button !== 0 || !geometry.base || gesture) return;
        if (event.target !== divider) viewer.focus({ preventScroll: true });
        const { comparing, zoom, fit } = geometry;
        if (!comparing && zoom <= fit) return;
        gesture = {
            id: event.pointerId, comparing,
            origin: { ...center }, x: event.clientX, y: event.clientY,
        };
        viewer.setPointerCapture(event.pointerId);
    });
    viewer.addEventListener("pointermove", (event) => {
        if (gesture?.id !== event.pointerId) return;
        if (gesture.comparing) {
            const left = viewer.getBoundingClientRect().left;
            moveDivider((event.clientX - left) / geometry.width);
        } else if (geometry.base) {
            const { zoom, base } = geometry;
            center = {
                x: Math.max(0, Math.min(base.baseWidth, gesture.origin.x + (gesture.x - event.clientX) / zoom)),
                y: Math.max(0, Math.min(base.baseHeight, gesture.origin.y + (gesture.y - event.clientY) / zoom)),
            };
            draw();
        }
    });
    viewer.addEventListener("lostpointercapture", () => { gesture = null; });

    function saveView() {
        draw();
        const { width, height, comparing } = geometry;
        if ((!hasPixels(source) && !hasPixels(result)) || !width || !height) {
            throw new Error("Open a source or result before saving the view.");
        }
        const scale = Math.min(devicePixelRatio, 4096 / Math.max(width, height));
        const canvas = document.createElement("canvas");
        canvas.width = Math.round(width * scale);
        canvas.height = Math.round(height * scale);
        const context = canvas.getContext("2d", { alpha: false, willReadFrequently: true });
        if (!context) throw new Error("The browser could not capture the viewer.");
        context.scale(scale, scale);
        context.fillStyle = getComputedStyle(viewer).backgroundColor;
        context.fillRect(0, 0, width, height);
        function paint(image) {
            if (image.hidden) return;
            const box = imageBox(image, pictures.get(image));
            context.drawImage(image, box.x, box.y, box.width, box.height);
        }
        paint(result);
        paint(effect);
        if (comparing) {
            context.save();
            context.beginPath();
            context.rect(0, 0, width * split, height);
            context.clip();
        }
        paint(source);
        if (comparing) {
            context.restore();
            context.fillStyle = "#101010";
            context.fillRect(width * split - 2, 0, 4, height);
            context.fillStyle = "#ffffff";
            context.fillRect(width * split - 1, 0, 2, height);
            context.fillRect(width * split - 5, 0, 10, 4);
            context.fillRect(width * split - 5, height - 4, 10, 4);
        }
        return new Promise((resolve, reject) => canvas.toBlob((blob) => {
            if (blob) resolve(blob);
            else reject(new Error("The browser could not encode the viewer."));
        }, "image/png"));
    }

    draw();
    return {
        setImage,
        setEffect,
        setMode(next) { mode = next; draw(); },
        fit() { detail = 0; center = null; draw(); },
        zoomActual() { setZoom(1); },
        zoomBy(factor) { setZoom(geometry.zoom * factor); },
        hasImage() { return hasPixels(mode === "source" ? source : result); },
        saveView,
    };
}
