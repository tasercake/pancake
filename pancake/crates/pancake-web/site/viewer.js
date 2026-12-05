import contract from "./workspace.json" with { type: "json" };

// A small original can supply only its native pixels. Larger originals must
// cover both physical axes even when the displayed image is letterboxed.
export function coversViewport(picture, [width, height], [viewWidth, viewHeight]) {
    return width >= Math.min(picture.width, viewWidth) && height >= Math.min(picture.height, viewHeight);
}

// One first-frame coordinate space for the result, source and comparison divider.
export function createViewer(viewer, changeSource, changeView, changeViewport) {
    let source = viewer.querySelector("#source-image");
    let hover = viewer.querySelector("#hover-image");
    const result = viewer.querySelector("#result-image");
    const live = viewer.querySelector("#live-image");
    const effect = viewer.querySelector("#effect-image");
    const tools = viewer.querySelector("#result-views");
    const layer = viewer.querySelector("#source-layer");
    const divider = viewer.querySelector("#split");
    const dividerArt = divider.querySelector("canvas");
    const pictures = new Map();
    const pending = new Map();
    let mode = "source";
    let detail = 0;
    let center = null;
    const rules = contract.viewer;
    divider.setAttribute("aria-valuemin", rules.split_min * 100);
    divider.setAttribute("aria-valuemax", rules.split_max * 100);
    dividerArt.style.left = `calc(50% - ${rules.handle_inset}px)`;
    dividerArt.style.width = `${rules.handle_width}px`;
    let split = rules.split_start;
    let gesture = null;
    let geometry;
    let viewport = readViewport() || [1, 1];

    function readViewport() {
        const { width, height } = viewer.getBoundingClientRect();
        if (width && height) return [Math.ceil(width * devicePixelRatio), Math.ceil(height * devicePixelRatio)];
        return null;
    }

    function activeImage(display = mode) {
        if (display === "source") return source;
        if (display === "hover") return hover;
        return display === "live" ? live : result;
    }

    function layout(display) {
        const width = viewer.clientWidth;
        const height = viewer.clientHeight;
        const base = pictures.get(activeImage(display));
        const fit = base ? Math.min(rules.max_scale, width / base.baseWidth, height / base.baseHeight) : 1;
        const zoom = Math.max(fit, detail);
        const x = width / 2 - (detail > fit && center ? center.x : (base?.baseWidth || 0) / 2) * zoom;
        const y = height / 2 - (detail > fit && center ? center.y : (base?.baseHeight || 0) / 2) * zoom;
        const comparing = display === "compare" && hasPixels(source) && hasPixels(result);
        return { width, height, base, fit, zoom, x, y, comparing, display };
    }

    function draw() {
        const hovering = mode !== "live" && hasPixels(hover);
        geometry = layout(hovering ? "hover" : mode);
        const { base, fit, height, comparing, display } = geometry;
        viewer.dataset.mode = comparing ? "compare" : detail > fit && base ? "pan" : "fit";
        viewer.dataset.hovering = String(hovering);
        source.hidden = !(display === "source" || comparing) || !hasPixels(source);
        hover.hidden = !hovering;
        effect.hidden = display !== "result" || !hasRaster(effect);
        result.hidden = hovering || display === "source" || display === "live" || !hasPixels(result) || !effect.hidden;
        live.hidden = display !== "live" || !hasRaster(live);
        layer.style.clipPath = comparing ? `inset(0 ${(1 - split) * 100}% 0 0)` : "none";
        divider.hidden = !comparing;
        divider.style.left = `${split * 100}%`;
        divider.setAttribute("aria-valuenow", Math.round(split * 100));
        if (comparing) drawDivider(height);
        for (const [image, picture] of pictures) {
            const box = imageBox(image, picture);
            Object.assign(image.style, {
                left: `${box.x}px`, top: `${box.y}px`,
                width: `${box.width}px`, height: `${box.height}px`,
            });
        }
    }

    function drawDivider(height) {
        const scale = devicePixelRatio;
        const pixelWidth = Math.round(rules.handle_width * scale);
        const pixelHeight = Math.round(height * scale);
        if (dividerArt.width === pixelWidth && dividerArt.height === pixelHeight) return;
        dividerArt.width = pixelWidth;
        dividerArt.height = pixelHeight;
        dividerArt.style.height = `${height}px`;
        const context = dividerArt.getContext("2d");
        context.setTransform(scale, 0, 0, scale, 0, 0);
        const x = rules.handle_inset;
        const w = rules.handle_width;
        const h = rules.handle_height;
        context.fillStyle = contract.palette.keyline[0];
        context.fillRect(x, 0, rules.divider_width, height);
        context.fillRect(0, 0, w, h);
        context.fillRect(0, height - h, w, h);
        context.fillStyle = "#ffffff";
        context.fillRect(x + 1, 0, rules.divider_width - 2, height);
        context.fillRect(1, 1, w - 2, h - 2);
        context.fillRect(1, height - h + 1, w - 2, h - 2);
    }

    function imageBox(image, picture, view = geometry) {
        // The desktop stretches the first original over the full result canvas.
        const compareSource = image === source && view.display === "compare" && view.base;
        return {
            x: view.x + (compareSource ? 0 : picture.x * view.zoom),
            y: view.y + (compareSource ? 0 : picture.y * view.zoom),
            width: (compareSource ? view.base.baseWidth : picture.width) * view.zoom,
            height: (compareSource ? view.base.baseHeight : picture.height) * view.zoom,
        };
    }

    function hasPixels(image) {
        const picture = pictures.get(image);
        return Boolean(picture && image.complete && coversViewport(picture, [image.naturalWidth, image.naturalHeight], viewport));
    }

    function hasRaster(canvas) {
        const picture = pictures.get(canvas);
        return Boolean(picture && coversViewport(picture, [canvas.width, canvas.height], viewport));
    }

    function setImage(name, picture) {
        if (name !== "result") {
            setSourceImage(name, picture);
            return;
        }
        const image = result;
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

    function setSourceImage(name, picture) {
        const previous = name === "source" ? source : hover;
        const current = pictures.get(previous) || null;
        const staged = pending.get(name);
        if (staged?.picture === picture) return;
        pending.delete(name);
        staged?.image.removeAttribute("src");
        if (current === picture) return;
        if (!picture || current?.file !== picture.file) {
            pictures.delete(previous);
            previous.removeAttribute("src");
            draw();
        }
        if (!picture) return;

        // Decoding is asynchronous. Publish only a raster that still covers the viewer.
        const image = new Image();
        image.id = previous.id;
        image.alt = picture.label;
        image.draggable = false;
        const candidate = { image, picture };
        pending.set(name, candidate);
        image.src = picture.url;
        const show = () => {
            if (pending.get(name) !== candidate) return;
            pending.delete(name);
            if (!coversViewport(picture, [image.naturalWidth, image.naturalHeight], viewport)) return;
            pictures.delete(previous);
            pictures.set(image, picture);
            previous.replaceWith(image);
            if (name === "source") source = image;
            else hover = image;
            draw();
            changeView();
        };
        if (image.complete && image.naturalWidth) show();
        else image.decode().then(show, () => {
            if (pending.get(name) === candidate) pending.delete(name);
        });
    }

    function setRaster(canvas, frame, width, height, picture, label) {
        if (!frame) {
            pictures.delete(canvas);
            canvas.width = 0;
            canvas.height = 0;
            draw();
            return;
        }
        const resized = canvas.width !== width || canvas.height !== height;
        if (canvas.width !== width) canvas.width = width;
        if (canvas.height !== height) canvas.height = height;
        const context = canvas.getContext("2d");
        if (!context) throw new Error("The browser could not create the result view at its full size.");
        const pixels = new Uint8ClampedArray(frame.bytes.buffer, frame.bytes.byteOffset, frame.bytes.length);
        context.putImageData(new ImageData(pixels, width, height), 0, 0);
        if (resized || pictures.get(canvas) !== picture) {
            pictures.set(canvas, picture);
            canvas.setAttribute("aria-label", label);
            draw();
        }
    }

    function setZoom(scale) {
        if (!geometry.base) return;
        const { width, height, x, y, zoom, fit } = geometry;
        center = { x: (width / 2 - x) / zoom, y: (height / 2 - y) / zoom };
        detail = scale <= fit ? 0 : Math.min(rules.max_scale, scale);
        draw();
    }

    function moveDivider(value) {
        split = Math.max(rules.split_min, Math.min(rules.split_max, value));
        draw();
    }

    function resize() {
        const next = readViewport();
        if (next && (next[0] !== viewport[0] || next[1] !== viewport[1])) {
            viewport = next;
            draw();
            changeViewport(viewport);
            changeView();
        } else {
            draw();
        }
    }

    function watchDensity() {
        const density = matchMedia(`(resolution: ${devicePixelRatio}dppx)`);
        density.addEventListener("change", () => {
            watchDensity();
            resize();
        }, { once: true });
    }

    const observer = new ResizeObserver(resize);
    const box = "devicePixelContentBoxSize" in ResizeObserverEntry.prototype ? "device-pixel-content-box" : "content-box";
    observer.observe(viewer, { box });
    window.addEventListener("resize", resize);
    watchDensity();
    result.addEventListener("load", () => { draw(); changeView(); });
    result.addEventListener("error", () => { draw(); changeView(); });
    viewer.addEventListener("keydown", (event) => {
        if (tools.contains(event.target) || event.target.closest("#live-controls")) return;
        if (event.target === divider) {
            if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
            event.preventDefault();
            if (event.key === "Home" || event.key === "End") moveDivider(event.key === "Home" ? 0 : 1);
            else moveDivider(split + (event.key === "ArrowLeft" ? -rules.split_step : rules.split_step));
        } else if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault();
            changeSource(event.key === "ArrowLeft" ? -1 : 1);
        } else if (["+", "=", "-"].includes(event.key) && geometry.base) {
            event.preventDefault();
            setZoom(geometry.zoom * (event.key === "-" ? 1 / rules.zoom_step : rules.zoom_step));
        }
    });
    viewer.addEventListener("wheel", (event) => {
        if (tools.contains(event.target) || event.target.closest("#live-controls")) return;
        if (!geometry.base || event.ctrlKey || event.deltaY === 0) return;
        event.preventDefault();
        setZoom(geometry.zoom * (event.deltaY > 0 ? 1 / rules.wheel_step : rules.wheel_step));
    }, { passive: false });

    viewer.addEventListener("pointerdown", (event) => {
        if (tools.contains(event.target) || event.target.closest("#live-controls")) return;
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
        const view = layout(mode);
        const { width, height, comparing } = view;
        if ((!hasPixels(source) && !hasPixels(result) && !hasRaster(live)) || !width || !height) {
            throw new Error("Open a source or result before saving the view.");
        }
        const scale = devicePixelRatio;
        const canvas = document.createElement("canvas");
        canvas.width = Math.round(width * scale);
        canvas.height = Math.round(height * scale);
        const context = canvas.getContext("2d", { alpha: false, willReadFrequently: true });
        if (!context) throw new Error("The browser could not capture the viewer.");
        context.scale(scale, scale);
        context.fillStyle = getComputedStyle(viewer).backgroundColor;
        context.fillRect(0, 0, width, height);
        function paint(image) {
            const box = imageBox(image, pictures.get(image), view);
            context.drawImage(image, box.x, box.y, box.width, box.height);
        }
        if (mode === "live" && hasRaster(live)) {
            paint(live);
        } else if (mode !== "source" && hasPixels(result)) {
            paint(mode === "result" && hasRaster(effect) ? effect : result);
        }
        if (comparing) {
            context.save();
            context.beginPath();
            context.rect(0, 0, width * split, height);
            context.clip();
        }
        if ((mode === "source" || comparing) && hasPixels(source)) paint(source);
        if (comparing) {
            context.restore();
            drawDivider(height);
            context.drawImage(dividerArt, width * split - rules.handle_inset, 0, rules.handle_width, height);
        }
        return new Promise((resolve, reject) => canvas.toBlob((blob) => {
            if (blob) resolve(blob);
            else reject(new Error("The browser could not encode the viewer."));
        }, "image/png"));
    }

    draw();
    return {
        setImage,
        setEffect(frame, label) { setRaster(effect, frame, frame?.width, frame?.height, pictures.get(result), label); },
        setLive(frame) { setRaster(live, frame, frame?.previewWidth, frame?.previewHeight, frame?.geometry, "Live stack preview"); },
        setMode(next) { mode = next; draw(); },
        fit() { detail = 0; center = null; draw(); },
        zoomActual() { setZoom(1 / devicePixelRatio); },
        zoomBy(factor) { setZoom(geometry.zoom * factor); },
        hasImage() { return mode === "live" ? hasRaster(live) : hasPixels(activeImage()); },
        hasLive() { return hasRaster(live); },
        viewport() { return viewport; },
        saveView,
    };
}
