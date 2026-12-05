// Exercise the static distribution in Chromium with its actual WebGPU adapter.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { crc32 } from "node:zlib";

const workspace = fileURLToPath(new URL("../", import.meta.url));
const distribution = join(workspace, "target", "web");
const contentTypes = {
    ".html": "text/html", ".js": "text/javascript", ".css": "text/css",
    ".wasm": "application/wasm", ".png": "image/png", ".ttf": "font/ttf",
};

class DevTools {
    constructor(browser) {
        this.browser = browser;
        this.serial = 0;
        this.pending = new Map();
        this.listeners = new Set();
        let buffer = "";
        browser.stdio[4].setEncoding("utf8");
        browser.stdio[4].on("data", (chunk) => {
            buffer += chunk;
            const records = buffer.split("\0");
            buffer = records.pop();
            for (const record of records) {
                const message = JSON.parse(record);
                const command = this.pending.get(message.id);
                if (command) {
                    this.pending.delete(message.id);
                    if (message.error) command.reject(new Error(message.error.message));
                    else command.resolve(message.result);
                }
                for (const listener of this.listeners) listener(message);
            }
        });
        browser.on("exit", (code) => this.close(new Error(`Chromium exited (${code})`)));
        browser.on("error", (error) => this.close(error));
    }

    call(method, params = {}, sessionId) {
        const id = ++this.serial;
        return new Promise((resolve, reject) => {
            this.pending.set(id, { resolve, reject });
            this.browser.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0", (error) => {
                if (error) reject(error);
            });
        });
    }

    event(method, predicate = () => true) {
        return new Promise((resolve, reject) => {
            const listener = (message, error) => {
                if (error || (message.method === method && predicate(message.params))) {
                    this.listeners.delete(listener);
                    if (error) reject(error);
                    else resolve(message.params);
                }
            };
            this.listeners.add(listener);
        });
    }

    close(error) {
        for (const command of this.pending.values()) command.reject(error);
        this.pending.clear();
        for (const listener of this.listeners) listener(null, error);
    }
}

async function serve() {
    const server = createServer(async (request, response) => {
        const pathname = new URL(request.url, "http://localhost").pathname;
        const path = resolve(distribution, `.${pathname === "/" ? "/index.html" : pathname}`);
        if (request.method !== "GET" || !path.startsWith(distribution + sep)) {
            response.writeHead(404).end();
            return;
        }
        try {
            const data = await readFile(path);
            response.writeHead(200, { "Content-Type": contentTypes[extname(path)] || "application/octet-stream" });
            response.end(data);
        } catch {
            response.writeHead(404).end();
        }
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    return server;
}

function tiff16Contents(bytes) {
    const little = bytes.toString("ascii", 0, 2) === "II";
    const u16 = (offset) => little ? bytes.readUInt16LE(offset) : bytes.readUInt16BE(offset);
    const u32 = (offset) => little ? bytes.readUInt32LE(offset) : bytes.readUInt32BE(offset);
    assert.equal(u16(2), 42, "expected a classic TIFF");
    const ifd = u32(4);
    const tags = new Map();
    for (let i = 0; i < u16(ifd); i++) {
        const entry = ifd + 2 + i * 12;
        const tag = u16(entry);
        if (![256, 257, 258, 259, 273, 279].includes(tag)) continue;
        const short = u16(entry + 2) === 3;
        const count = u32(entry + 4);
        const size = short ? 2 : 4;
        const offset = count * size <= 4 ? entry + 8 : u32(entry + 8);
        tags.set(tag, Array.from({ length: count }, (_, j) => (
            short ? u16(offset + j * size) : u32(offset + j * size)
        )));
    }
    assert.deepEqual(tags.get(258), [16, 16, 16]);
    assert.deepEqual(tags.get(259), [1]);
    const width = tags.get(256)[0];
    const height = tags.get(257)[0];
    const lengths = tags.get(279);
    const samples = tags.get(273).flatMap((offset, i) => (
        Array.from({ length: lengths[i] / 2 }, (_, j) => u16(offset + j * 2))
    ));
    assert.equal(samples.length, width * height * 3);
    return { width, height, samples };
}

function zipContents(archive) {
    const end = archive.length - 22;
    assert.equal(archive.readUInt32LE(end), 0x06054b50);
    const count = archive.readUInt16LE(end + 10);
    let directory = archive.readUInt32LE(end + 16);
    const entries = new Map();
    for (let index = 0; index < count; index++) {
        assert.equal(archive.readUInt32LE(directory), 0x02014b50);
        const crc = archive.readUInt32LE(directory + 16);
        const size = archive.readUInt32LE(directory + 20);
        const nameLength = archive.readUInt16LE(directory + 28);
        const local = archive.readUInt32LE(directory + 42);
        const name = archive.toString("utf8", directory + 46, directory + 46 + nameLength);
        assert.equal(archive.readUInt32LE(local), 0x04034b50);
        assert.equal(archive.toString("utf8", local + 30, local + 30 + nameLength), name);
        const start = local + 30 + nameLength;
        const bytes = archive.subarray(start, start + size);
        assert.equal(crc32(bytes), crc);
        entries.set(name, bytes);
        directory += 46 + nameLength;
    }
    assert.equal(directory, end);
    return entries;
}

async function openBrowser(t, setupScript) {
    const profile = await mkdtemp(join(tmpdir(), "pancake-chrome-"));
    const server = await serve();
    const browser = spawn(process.env.PANCAKE_CHROME || "google-chrome", [
        ...(process.env.PANCAKE_CHROME_VISIBLE ? [] : ["--headless=new"]),
        "--no-first-run", "--disable-background-networking",
        "--remote-debugging-pipe", "--window-size=1340,850", `--user-data-dir=${profile}`,
        ...JSON.parse(process.env.PANCAKE_CHROME_FLAGS || "[]"),
    ], { stdio: ["ignore", "ignore", "pipe", "pipe", "pipe"] });
    let stderr = "";
    browser.stderr.on("data", (data) => { stderr = (stderr + data).slice(-6000); });
    const closed = new Promise((resolve) => browser.once("close", resolve));
    t.after(async () => {
        browser.kill();
        await closed;
        await rm(profile, { recursive: true, force: true });
        server.close();
    });
    const tools = new DevTools(browser);
    const { targetId } = await tools.call("Target.createTarget", { url: "about:blank" });
    const { sessionId } = await tools.call("Target.attachToTarget", { targetId, flatten: true });
    const page = (method, params) => tools.call(method, params, sessionId);
    const failures = [];
    const network = [];
    tools.listeners.add((message) => {
        const { method, params } = message || {};
        if (method === "Runtime.exceptionThrown") failures.push(params.exceptionDetails.text);
        if (method === "Network.requestWillBeSent") network.push(params.request);
    });
    await page("Network.enable");
    await page("Runtime.enable");
    await page("Page.enable");
    await tools.call("Browser.setDownloadBehavior", { behavior: "allowAndName", downloadPath: profile, eventsEnabled: true });
    const origin = `http://127.0.0.1:${server.address().port}`;
    if (setupScript) await page("Page.addScriptToEvaluateOnNewDocument", { source: setupScript });
    const loaded = tools.event("Page.loadEventFired");
    await page("Page.navigate", { url: origin });
    await loaded;

    const evaluate = async (expression) => {
        const result = await page("Runtime.evaluate", {
            expression, awaitPromise: true, returnByValue: true, userGesture: true,
        });
        if (result.exceptionDetails) {
            throw new Error(result.exceptionDetails.exception?.description || result.exceptionDetails.text);
        }
        return result.result.value;
    };
    const helpers = `
        window.until = (predicate) => new Promise((resolve, reject) => {
            const observer = new MutationObserver(check);
            observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
            const deadline = setTimeout(() => {
                observer.disconnect();
                reject(new Error(document.getElementById("status").textContent));
            }, 27000);
            function check() {
                if (!predicate()) return;
                observer.disconnect();
                clearTimeout(deadline);
                resolve(true);
            }
            check();
        });
        window.id = (name) => document.getElementById(name);
    `;
    await page("Page.addScriptToEvaluateOnNewDocument", { source: helpers });
    await evaluate(helpers);
    return { profile, tools, page, origin, evaluate, failures, network, diagnostics: () => stderr };
}

test("Pancake stacks and exports locally on a hardware WebGPU adapter", { timeout: 150_000 }, async (t) => {
    const { profile, tools, page, origin, evaluate, failures, network, diagnostics } = await openBrowser(t);
    await evaluate('until(() => id("device").dataset.state !== "loading")');
    assert.equal(await evaluate('id("device").dataset.state'), "ready", await evaluate('id("status").textContent') + diagnostics());
    const adapter = await evaluate(`
        (async () => {
            const adapter = await navigator.gpu.requestAdapter({powerPreference: "high-performance"});
            return adapter && {
                vendor: adapter.info.vendor,
                architecture: adapter.info.architecture,
                fallback: adapter.info.isFallbackAdapter,
            };
        })()
    `);
    assert.ok(adapter && !adapter.fallback, "Chromium must expose hardware WebGPU");
    t.diagnostic(`WebGPU adapter: ${adapter.vendor} ${adapter.architecture}`);

    await evaluate('id("file-menu").click(); id("example").click(); until(() => !id("start").disabled)');
    assert.equal(await evaluate('id("frame-count").textContent'), "2 frames");
    await evaluate('until(() => !id("source-image").hidden).then(() => id("source-image").decode())');

    async function stack(method, alignment = "off") {
        const value = await evaluate(`
            (async () => {
                const settings = id("settings");
                settings.elements.method.value = ${JSON.stringify(method)};
                settings.elements.alignment.value = ${JSON.stringify(alignment)};
                let sawLiveComposite = false;
                const observer = new MutationObserver(() => {
                    if (!id("live-image").hidden && id("live-image").width > 0) sawLiveComposite = true;
                });
                observer.observe(id("live-image"), { attributes: true });
                try {
                    id("start").click();
                    await until(() => id("cancel").hidden);
                } finally {
                    observer.disconnect();
                }
                const status = id("status").textContent;
                if (status !== "Stack complete") throw new Error(id("error").textContent || status);
                await id("result-image").decode();
                return [id("result-image").naturalWidth, id("result-image").naturalHeight, sawLiveComposite];
            })()
        `);
        assert.ok(value[0] > 0 && value[1] > 0, "visible completed preview");
        assert.ok(value[2], "the real worker pushed an intermediate composite");
        return value;
    }

    async function exportTiff() {
        const progress = tools.event("Browser.downloadProgress", (event) => event.state === "completed");
        await evaluate(`
            id("export").click();
            document.querySelector("#export-settings button[type=submit]").click()
        `);
        const { guid } = await progress;
        return tiff16Contents(await readFile(join(profile, guid)));
    }

    const [width, height] = await stack("parfait");
    const depthSpan = await evaluate(`
        (async () => {
            id("result-view-depth").click();
            await until(() => !id("effect-image").hidden);
            const image = id("effect-image");
            const { data } = image.getContext("2d").getImageData(0, 0, image.width, image.height);
            let low = 255, high = 0;
            for (let i = 0; i < data.length; i += 4) {
                if (data[i] !== data[i + 1] || data[i] !== data[i + 2] || data[i + 3] !== 255) {
                    throw new Error("The predicted depth preview must be opaque grayscale.");
                }
                low = Math.min(low, data[i]);
                high = Math.max(high, data[i]);
            }
            return high - low;
        })()
    `);
    assert.ok(depthSpan > 80, "near and far focus evidence should produce distinct depths");
    await evaluate(`
        (async () => {
            id("result-view-wiggle").click();
            await until(() => !id("effect-image").hidden);
            const canvas = id("effect-image");
            const photo = id("result-image");
            if (canvas.width !== photo.naturalWidth || canvas.height !== photo.naturalHeight) {
                throw new Error("Wiggle must render at the full size of the retained result.");
            }
            const initial = canvas.toDataURL();
            const context = canvas.getContext("2d");
            await new Promise(resolve => {
                const paint = context.putImageData;
                context.putImageData = (...args) => {
                    paint.apply(context, args);
                    if (canvas.toDataURL() !== initial) {
                        context.putImageData = paint;
                        resolve();
                    }
                };
            });
            id("result-view-stack").click();
        })()
    `);
    const raster = await exportTiff();
    assert.equal(raster.width, width);
    assert.equal(raster.height, height);

    if (process.env.PANCAKE_NATIVE_CLI) {
        const reference = join(profile, "reference.tiff");
        const examples = ["focus-far.png", "focus-near.png"].map((name) => join(distribution, "examples", name));
        await promisify(execFile)(process.env.PANCAKE_NATIVE_CLI, [
            "--device", "cpu", "--method", "parfait", "--alignment-mode", "off", "--bit-depth", "16",
            "--output", reference, "--input", ...examples,
        ]);
        const expected = tiff16Contents(await readFile(reference));
        assert.deepEqual([raster.width, raster.height], [expected.width, expected.height]);
        let changed = 0;
        let largestDifference = 0;
        for (const [index, code] of raster.samples.entries()) {
            const difference = Math.abs(code - expected.samples[index]);
            if (difference) changed++;
            largestDifference = Math.max(largestDifference, difference);
        }
        assert.ok(largestDifference <= 1, `browser and native RGB16 differ by ${largestDifference} codes`);
        t.diagnostic(`Native parity: ${changed} of ${raster.samples.length} channels differ, maximum ${largestDifference} RGB16 code`);
    }

    for (const method of ["laplacian", "hybrid", "weighted_average", "depth_map", "exposure_fusion"]) {
        await stack(method, method === "hybrid" ? "translation" : "off");
        if (method === "depth_map") {
            await evaluate(`
                until(() => id("sponsor-dialog").open).then(() => {
                    id("sponsor-opt-out").click();
                    id("sponsor-later").click();
                })
            `);
        }
    }

    await evaluate('id("start").click(); id("pause").click(); until(() => !id("resume").disabled)');
    assert.equal(await evaluate('id("status").textContent'), "Paused");
    await evaluate('id("resume").click(); until(() => id("job-controls").hidden)');
    assert.equal(await evaluate('id("status").textContent'), "Stack complete");
    await evaluate('id("start").click(); id("pause").click(); until(() => !id("resume").disabled)');
    await evaluate('id("cancel").click(); until(() => id("job-controls").hidden)');
    assert.equal(await evaluate('id("status").textContent'), "Stack cancelled");
    await stack("parfait");

    await evaluate('id("result-list").querySelector("button").click()');
    assert.deepEqual(await exportTiff(), raster, "later stacks and cancellation preserve the first result");
    await evaluate('id("compare-view").click(); until(() => !id("split").hidden)');
    assert.equal(await evaluate('id("viewer").dataset.mode'), "compare");
    if (process.env.PANCAKE_WEB_SCREENSHOT) {
        await page("Emulation.setDeviceMetricsOverride", { width: 1170, height: 730, deviceScaleFactor: 1, mobile: false });
        await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
        const screenshot = await page("Page.captureScreenshot", { format: "png" });
        await writeFile(process.env.PANCAKE_WEB_SCREENSHOT, Buffer.from(screenshot.data, "base64"));
    }

    const viewportDownload = tools.event("Browser.downloadProgress", (entry) => entry.state === "completed");
    const [viewerWidth, viewerHeight] = await evaluate(`
        id("save-view").click();
        [id("viewer").clientWidth * devicePixelRatio, id("viewer").clientHeight * devicePixelRatio]
    `);
    const viewBytes = await readFile(join(profile, (await viewportDownload).guid));
    assert.equal(viewBytes.toString("ascii", 12, 16), "IHDR");
    assert.deepEqual([viewBytes.readUInt32BE(16), viewBytes.readUInt32BE(20)], [viewerWidth, viewerHeight]);

    const batchDownload = tools.event("Browser.downloadProgress", (entry) => entry.state === "completed");
    await evaluate('id("batch-export").click()');
    const archive = await readFile(join(profile, (await batchDownload).guid));
    const entries = zipContents(archive);
    assert.deepEqual([...entries.keys()], ["Pancake Stacker.jpg", "Pancake Stacker.png", "Pancake Stacker.tif"]);
    assert.deepEqual(tiff16Contents(entries.get("Pancake Stacker.tif")), raster);
    assert.equal(entries.get("Pancake Stacker.jpg").readUInt16BE(), 0xffd8);
    assert.equal(entries.get("Pancake Stacker.png").toString("ascii", 12, 16), "IHDR");

    await evaluate(`
        (async () => {
            id("new").click();
            if (id("discard-dialog").open) id("discard").click();
            const original = await fetch("./examples/focus-far.png").then(response => response.blob());
            const photo = await createImageBitmap(original);
            const canvas = document.createElement("canvas");
            canvas.width = photo.width;
            canvas.height = photo.height;
            canvas.getContext("2d", { willReadFrequently: true }).drawImage(photo, 18, 0);
            const shifted = await new Promise(resolve => canvas.toBlob(resolve));
            const input = new DataTransfer();
            input.items.add(new File([original], "a.png", { type: "image/png" }));
            input.items.add(new File([shifted], "b.png", { type: "image/png" }));
            id("files").files = input.files;
            id("files").dispatchEvent(new Event("change"));
        })()
    `);
    const [uncroppedWidth, uncroppedHeight] = await stack("parfait", "translation");
    assert.ok(await evaluate('!id("crop").disabled'), "registered images offer their exact common crop");
    await evaluate('id("crop").click(); until(() => !id("cropped").hidden)');
    const cropped = await exportTiff();
    assert.ok(cropped.width < uncroppedWidth && cropped.height <= uncroppedHeight, "the TIFF uses the cropped dimensions");

    const { root } = await page("DOM.getDocument");
    const { nodeId } = await page("DOM.querySelector", { nodeId: root.nodeId, selector: "#files" });
    async function openFiles(files) {
        await evaluate('id("new").click(); if (id("discard-dialog").open) id("discard").click()');
        await page("DOM.setFileInputFiles", { nodeId, files });
        await evaluate('until(() => !id("source-image").hidden).then(() => id("source-image").decode())');
    }
    const fixture = (name) => join(workspace, "tests", "data", name);
    await openFiles(["tiled-rgb16-zip.tif", "tiled-rgb16-old-deflate.tif"].map(fixture));
    await stack("parfait");
    const tiled = await exportTiff();
    assert.deepEqual([tiled.width, tiled.height], [257, 259]);
    assert.ok(tiled.samples.some((sample) => sample > 0 && sample % 257 !== 0),
        "16-bit TIFF input retains sub-8-bit sample codes on export");

    const raw = fixture("bayer-pattern.dng");
    const rawCopy = join(profile, "second.dng");
    await writeFile(rawCopy, await readFile(raw));
    await openFiles([raw, rawCopy]);
    const [rawWidth, rawHeight] = await stack("parfait");
    assert.ok(rawWidth >= 16 && rawHeight >= 16, "DNG frames develop and stack in Wasm");

    assert.deepEqual(failures, []);
    assert.ok(network.filter(({ url }) => url.startsWith("http")).every(({ method, url }) => (
        method === "GET" && url.startsWith(origin + "/")
    )), "browser processing made only local static-file requests");
});

test("the viewer imports dropped folders recursively without a picker", { timeout: 40_000 }, async (t) => {
    const setup = `
        window.Worker = class extends EventTarget { postMessage() {} };
        window.directoryPickerRequests = 0;
        if (typeof window.showDirectoryPicker === "function") {
            window.showDirectoryPicker = () => {
                directoryPickerRequests++;
                throw new Error("A drop opened the directory picker");
            };
        }
    `;
    const { evaluate, failures, page, profile, tools } = await openBrowser(t, setup);
    let pickerRequests = 0;
    tools.listeners.add((message) => {
        if (message?.method === "Page.fileChooserOpened") pickerRequests++;
    });
    await page("Page.setInterceptFileChooserDialog", { enabled: true });

    const folder = join(profile, "take");
    const nested = join(folder, "nested");
    const hidden = join(folder, ".ignored");
    const empty = join(profile, "no-images");
    const separate = join(profile, "separate.png");
    const extra = join(profile, "extra.png");
    await Promise.all([nested, hidden, empty].map((path) => mkdir(path, { recursive: true })));
    const image = await readFile(join(distribution, "examples", "focus-far.png"));
    const batch = Array.from({ length: 101 }, (_, index) => `frame-${String(index + 1).padStart(3, "0")}.png`);
    await Promise.all([
        ...batch.map((name) => writeFile(join(folder, name), image)),
        writeFile(join(nested, batch[0]), image),
        writeFile(join(hidden, "ignored.png"), image),
        writeFile(join(folder, ".hidden.png"), image),
        writeFile(join(folder, "notes.txt"), "notes"),
        writeFile(join(empty, "notes.txt"), "notes"),
        writeFile(separate, image),
        writeFile(extra, image),
    ]);

    async function drop(files) {
        const position = await evaluate(`(() => {
            const { x, y, width, height } = id("viewer").getBoundingClientRect();
            return { x: x + width / 2, y: y + height / 2 };
        })()`);
        const data = { items: [], files, dragOperationsMask: 1 };
        for (const type of ["dragEnter", "dragOver", "drop"]) {
            await page("Input.dispatchDragEvent", { ...position, type, data });
        }
        await evaluate('until(() => !id("open-files").disabled)');
    }
    const sourceNames = () => evaluate(`[...id("source-list").querySelectorAll("button")].map(button => button.textContent)`);

    await drop([separate]);
    assert.deepEqual(await sourceNames(), ["separate.png"]);
    await drop([folder, extra]);
    assert.equal(await evaluate('id("error").textContent'), "");
    const expected = ["extra.png", "separate.png", ...batch, batch[0]];
    assert.deepEqual(await sourceNames(), expected);
    await drop([folder, separate]);
    assert.deepEqual(await sourceNames(), expected, "repeated drops keep one copy of each source path");
    await drop([empty]);
    assert.match(await evaluate('id("error").textContent'), /no supported images/i);
    assert.deepEqual(await sourceNames(), expected, "a folder with no supported images preserves existing sources");
    assert.equal(pickerRequests, 0);
    assert.equal(await evaluate("directoryPickerRequests"), 0);
    assert.deepEqual(failures, []);
});

test("the sponsor prompt counts successful stacks and remembers an opt-out across reloads", { timeout: 40_000 }, async (t) => {
    const setup = `
        window.Worker = class extends EventTarget {
            constructor() {
                super();
                const reply = data => this.dispatchEvent(new MessageEvent("message", { data }));
                window.stackOutcome = async type => {
                    const { id } = this.stack;
                    if (type === "result") {
                        const bytes = new Uint8Array(await fetch("./examples/focus-far.png").then(response => response.arrayBuffer()));
                        const geometry = { width: 960, height: 640, baseWidth: 960, baseHeight: 640, x: 0, y: 0, cropBytes: 0 };
                        reply({ type, id, bytes, geometry });
                    } else {
                        reply({ type, id, message: "Fixture stack failed" });
                    }
                };
                queueMicrotask(() => reply({ type: "ready", maxBufferBytes: 268435456 }));
            }
            postMessage(data) { if (data.type === "stack") this.stack = data; }
        };
    `;
    const { evaluate, page, tools, failures } = await openBrowser(t, setup);
    const key = "pancake-prompt:sponsor-after-five-stacks";
    const showing = 'document.querySelector("#sponsor-dialog")?.open ?? false';
    async function loadExamples() {
        await evaluate('id("file-menu").click(); id("example").click(); until(() => !id("start").disabled)');
    }
    async function finish(type = "result") {
        await evaluate(`(async () => {
            id("start").click();
            await stackOutcome(${JSON.stringify(type)});
            await navigator.locks.request(${JSON.stringify(key)}, () => {});
        })()`);
    }
    async function reload() {
        await evaluate('id("new").click(); id("discard").click()');
        const loaded = tools.event("Page.loadEventFired");
        await page("Page.reload");
        await loaded;
        await loadExamples();
    }

    await loadExamples();
    for (let i = 0; i < 4; i++) {
        await finish();
        assert.equal(await evaluate(showing), false);
    }
    await finish("cancelled");
    await finish("stack-error");
    assert.equal(await evaluate(showing), false);
    await reload();
    await finish();
    assert.equal(await evaluate(showing), true);
    assert.equal(await evaluate('id("sponsor-opt-out").checked'), false);
    assert.equal(await evaluate('id("sponsor-link").href'), "https://github.com/sponsors/tasercake");
    await evaluate('id("sponsor-later").click()');
    for (let i = 0; i < 4; i++) {
        await finish();
        assert.equal(await evaluate(showing), false);
    }
    await finish();
    assert.equal(await evaluate(showing), true);
    await evaluate('id("sponsor-opt-out").click()');
    await page("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await page("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    assert.equal(await evaluate(showing), false);
    await reload();
    for (let i = 0; i < 5; i++) await finish();
    assert.equal(await evaluate(showing), false);
    assert.deepEqual(failures, []);
});

test("the live stacking view holds an image and pins an original while progress advances", { timeout: 40_000 }, async (t) => {
    const setup = `
        window.requests = [];
        window.Worker = class extends EventTarget {
            constructor() {
                super();
                window.reply = (data) => this.dispatchEvent(new MessageEvent("message", { data }));
                queueMicrotask(() => reply({ type: "ready", maxBufferBytes: 268435456 }));
            }
            postMessage(data) { requests.push(data); }
        };
    `;
    const { evaluate, failures } = await openBrowser(t, setup);
    await evaluate(`
        id("file-menu").click(); id("example").click();
        until(() => !id("start").disabled)
    `);
    const watched = await evaluate(`
        (async () => {
            id("start").click();
            const request = requests.findLast(entry => entry.type === "stack");
            const geometry = { width: 192, height: 128, baseWidth: 192, baseHeight: 128, x: 0, y: 0 };
            const send = (completed, red) => {
                const bytes = new Uint8Array(192 * 128 * 4);
                bytes.set([red, 0, 0, 255]);
                reply({
                    type: "live-preview", id: request.id, completed, previewWidth: 192, previewHeight: 128,
                    geometry, bytes,
                });
            };
            const current = () => id("live-image").getContext("2d").getImageData(0, 0, 1, 1).data[0];
            reply({ type: "progress", id: request.id, frame: 1, completed: 1, total: 2, stage: "Fuse" });
            const active = id("frame-list").querySelector('[data-active="true"]')?.dataset.frame;
            send(1, 31);
            id("hold-preview").click();
            send(2, 79);
            const held = current();
            id("back-to-live").click();
            const live = current();
            id("frame-list").querySelector("button").click();
            const pinned = id("live-caption").textContent;
            send(1, 12);
            const hidden = id("live-image").hidden;
            id("back-to-live").click();
            reply({ type: "cancelled", id: request.id });
            send(2, 199);
            return [active, held, live, pinned, hidden, id("live-controls").hidden, id("live-image").hidden];
        })()
    `);
    assert.ok(watched[0], "the filmstrip marks the processing frame");
    assert.deepEqual(watched.slice(1, 3), [31, 79], "hold and back to live use distinct checkpoints");
    assert.match(watched[3], /Pinned/);
    assert.deepEqual(watched.slice(4), [true, true, true], "pinning and cancellation gate live imagery");
    assert.deepEqual(failures, []);
});

test("the browser workspace preserves desktop inspection and session controls", { timeout: 40_000 }, async (t) => {
    const setup = `
        window.requests = [];
        window.Worker = class extends EventTarget {
            constructor() {
                super();
                window.reply = (data) => this.dispatchEvent(new MessageEvent("message", { data }));
                queueMicrotask(() => reply({ type: "ready", maxBufferBytes: 268435456 }));
            }
            postMessage(data) { requests.push(data); }
        };
    `;
    const { evaluate, page, failures } = await openBrowser(t, setup);
    assert.ok(await evaluate(`
        [...document.querySelectorAll(".glyph")].every(icon => {
            const pixels = icon.getContext("2d").getImageData(0, 0, icon.width, icon.height).data;
            return pixels.some((value, index) => index % 4 === 3 && value > 0);
        })
    `), "the toolbar and filmstrip show the desktop glyphs");
    assert.deepEqual(await evaluate(`
        [...document.querySelectorAll(".command-bar button")].map(button => button.textContent.trim())
    `), ["File", "New", "Open files…", "Stack", "Compare", "Export", "Fit", "1:1", "−", "+", "Settings", "About"]);
    await evaluate(`
        id("preferences").click();
        id("theme").value = "light";
        id("theme").dispatchEvent(new Event("change"));
        id("accent").value = "#fff9f0";
        id("accent-apply").click();
        id("preferences-done").click();
    `);
    assert.equal(await evaluate("document.documentElement.dataset.theme"), "light");
    assert.equal(await evaluate('localStorage.getItem("pancake-accent")'), "#fff9f0");

    await evaluate(`
        id("file-menu").click(); id("example").click();
        until(() => !id("start").disabled)
    `);
    assert.equal(await evaluate('id("frame-count").textContent'), "2 frames");
    await evaluate(`
        const fixture = new OffscreenCanvas(960, 640);
        fixture.getContext("2d").fillRect(0, 0, 960, 640);
        window.sample = fixture.convertToBlob().then(blob => blob.arrayBuffer());
        window.picture = async (type, request, geometry) => reply({
            type, id: request.id, bytes: new Uint8Array(await sample), geometry,
        });
        window.geometry = { width: 960, height: 640, baseWidth: 960, baseHeight: 640, x: 0, y: 0, cropBytes: 0 };
        picture("preview", requests.findLast(request => request.type === "preview"), geometry);
    `);
    await evaluate('until(() => !id("zoom-actual").disabled)');
    await evaluate('id("zoom-actual").click()');
    assert.equal(await evaluate('Number(id("source-image").style.width.replace("px", ""))'), 960);
    assert.equal(await evaluate('id("result-views").hidden'), true);

    for (const method of ["parfait", "hybrid"]) {
        await evaluate(`
            (async () => {
                id("settings").elements.method.value = ${JSON.stringify(method)};
                id("start").click();
                const start = requests.findLast(request => request.type === "stack");
                id("pause").click();
                reply({ type: "paused", id: start.id, stage: "Fuse", completed: 1, total: 2 });
                if (id("resume").disabled) throw new Error("Pause must be acknowledged before resume.");
                id("resume").click();
                await picture("result", start, { ...geometry, cropBytes: 2400 });
            })()
        `);
        await evaluate('until(() => !id("export").disabled)');
    }
    assert.deepEqual(await evaluate('requests.filter(request => ["pause", "resume"].includes(request.type)).map(request => request.type)'),
        ["pause", "resume", "pause", "resume"]);
    assert.deepEqual(await evaluate('[...id("result-list").querySelectorAll("button")].map(button => button.textContent)'),
        ["Parfait", "Hybrid"]);
    await evaluate(`
        window.effectReply = (request, channel) => {
            const bytes = new Uint8Array(geometry.width * geometry.height * 4);
            bytes.set([channel, channel, channel, 255]);
            reply({ type: "result-effect", id: request.id, width: geometry.width, height: geometry.height, bytes });
        };
        id("result-view-depth").click();
        effectReply(requests.findLast(request => request.type === "result-effect"), 91);
    `);
    assert.equal(await evaluate('id("result-views").hidden'), false);
    assert.equal(await evaluate('id("result-view-depth").getAttribute("aria-pressed")'), "true");
    assert.equal(await evaluate('id("effect-image").getContext("2d").getImageData(0, 0, 1, 1).data[0]'), 91);
    await evaluate(`
        id("wiggle-magnitude").value = "6";
        id("wiggle-speed").value = "1.5";
        id("wiggle-pivot").value = "20";
        id("result-view-wiggle").click();
        new Promise(resolve => requestAnimationFrame(resolve));
    `);
    const motion = await evaluate(`
        window.lastMotion = requests.findLast(request => request.type === "result-effect");
        [lastMotion.magnitude, lastMotion.pivot, id("wiggle-settings").hidden]
    `);
    assert.deepEqual(motion, [0.06, 0.2, false]);
    const displayed = await evaluate(`
        (async () => {
            id("result-view-stack").click();
            id("result-view-wiggle").click();
            await new Promise(requestAnimationFrame);
            if (requests.findLast(request => request.type === "result-effect") !== lastMotion) {
                throw new Error("A new full-size frame was requested before the prior frame completed.");
            }
            effectReply(lastMotion, 200);
            if (!id("effect-image").hidden) throw new Error("A stale wiggle frame became visible.");
            await new Promise(requestAnimationFrame);
            const current = requests.findLast(request => request.type === "result-effect");
            if (current.id === lastMotion.id) throw new Error("The new selection did not start rendering.");
            const { width, height } = geometry;
            reply({
                type: "result-effect", id: current.id, width, height,
                bytes: new Uint8Array(width * height * 4).fill(255),
            });
            const image = id("effect-image");
            const dimensions = [image.width, image.height, image.hidden];
            id("result-view-stack").click();
            return [...dimensions, image.width, image.height];
        })()
    `);
    assert.deepEqual(displayed, [960, 640, false, 0, 0]);
    await evaluate(`
        id("result-list").querySelector("button").click();
        id("compare-view").click();
        picture("preview", requests.findLast(request => request.type === "preview"), geometry);
    `);
    await evaluate('until(() => !id("split").hidden)');
    await evaluate(`
        id("split").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    `);
    assert.ok(await evaluate('Number(id("split").getAttribute("aria-valuenow")) > 50'));
    await evaluate(`
        id("crop").click();
        const request = requests.findLast(entry => entry.type === "crop");
        picture("cropped", request, { ...geometry, width: 900, height: 580, x: 30, y: 30 });
    `);
    await evaluate('until(() => !id("cropped").hidden)');

    await evaluate(`
        id("new").click();
        if (!id("discard-dialog").open) throw new Error("New must protect an unsaved result.");
        id("keep-working").click();
        if (id("discard-dialog").open) throw new Error("Keep working must dismiss the confirmation.");
        id("new").click();
        id("discard").click();
    `);
    assert.equal(await evaluate('id("result-list").childElementCount'), 0);
    assert.equal(await evaluate('id("frame-count").textContent'), "0 frames");
    assert.ok(await evaluate('requests.some(request => request.type === "clear")'));

    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 720, deviceScaleFactor: 1, mobile: true });
    assert.ok(await evaluate("document.documentElement.scrollWidth <= innerWidth"), "phone layout fits the viewport");
    assert.deepEqual(failures, []);
});

// Hold detailed preview responses while Chromium paints the real filmstrip and viewer.
const filmstripWorker = `
    window.requests = [];
    window.Worker = class extends EventTarget {
        constructor() {
            super();
            window.reply = (data) => this.dispatchEvent(new MessageEvent("message", { data }));
            queueMicrotask(() => reply({ type: "ready", maxBufferBytes: 268435456 }));
        }
        postMessage(data) { requests.push(data); }
    };
`;

const filmstripFixtures = `
    window.tiles = () => [...id("frame-list").querySelectorAll("button")];
    window.membership = (list = id("frame-list")) => [...list.querySelectorAll("button")]
        .flatMap((button, index) => button.getAttribute("aria-pressed") === "true" ? [index] : []);
    window.choose = (index, modifiers = {}, list = id("frame-list")) => {
        list.querySelectorAll("button")[index].dispatchEvent(new MouseEvent("click", { bubbles: true, ...modifiers }));
    };
    window.movePointer = (index, type, pointerType = "mouse") => {
        tiles()[index].dispatchEvent(new PointerEvent(type, { pointerType }));
    };
    window.png = (width, height) => {
        const canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        return new Promise(resolve => canvas.toBlob(resolve));
    };
    window.importFilmstrip = async (count, width = 96, height = 64) => {
        const data = new DataTransfer();
        const image = await png(width, height);
        for (let index = 0; index < count; index++) data.items.add(new File([image], \`frame-\${index}.png\`));
        id("files").files = data.files;
        id("files").dispatchEvent(new Event("change"));
    };
    window.publishPicture = async (type, frame, width, height) => {
        const bytes = new Uint8Array(await (await png(width, height)).arrayBuffer());
        const request = type === "thumbnail"
            ? { id: Number(tiles()[frame].dataset.frame) }
            : requests.findLast(request => request.type === "preview" && request.file.name === \`frame-\${frame}.png\`);
        if (!request) throw new Error("No matching preview request for frame " + frame);
        reply({
            type, id: request.id, bytes,
            geometry: { width: 960, height: 640, baseWidth: 960, baseHeight: 640, x: 0, y: 0 },
        });
    };
`;

test("the browser filmstrip selects and deselects frames with Shift, Ctrl, and Command", { timeout: 20_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t, filmstripWorker);
    await evaluate(filmstripFixtures);
    await evaluate("importFilmstrip(4)");
    await evaluate("choose(1); choose(3, { shiftKey: true })");
    assert.deepEqual(await evaluate("membership()"), [1, 2, 3], "Shift selects an inclusive block");
    await evaluate("choose(2, { shiftKey: true })");
    assert.deepEqual(await evaluate("membership()"), [1, 2], "Shift contracts from the original anchor");
    await evaluate("choose(0); choose(3, { metaKey: true }); choose(2, { shiftKey: true, metaKey: true })");
    assert.deepEqual(await evaluate("membership()"), [0, 2, 3], "Command and Shift preserve a disjoint group");
    await evaluate("choose(1, { ctrlKey: true }); choose(2, { ctrlKey: true }); choose(1, { shiftKey: true })");
    assert.deepEqual(await evaluate("membership()"), [0, 3], "Shift from a toggled-off anchor deselects a block");
    assert.deepEqual(await evaluate('membership(id("source-list"))'), [0, 3], "the source list shares the selection");
    await evaluate('id("source-panel").click(); id("remove-frame").click()');
    assert.deepEqual(await evaluate('tiles().map(tile => tile.title)'), ["frame-1.png", "frame-2.png"]);
    await evaluate("choose(0, { metaKey: true })");
    assert.deepEqual(await evaluate("membership()"), [], "the last selected frame can be toggled off");
    assert.equal(await evaluate('id("remove-frame").disabled'), true);
    assert.equal(await evaluate('tiles()[0].getAttribute("aria-current")'), "true", "the viewer still has a current frame");
    assert.deepEqual(failures, []);
});

test("the browser keeps thumbnails out of the viewer and restores after hover", { timeout: 20_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t, filmstripWorker);
    await evaluate(filmstripFixtures);
    await evaluate(`
        (async () => {
            await importFilmstrip(3);
            await Promise.all(tiles().map((_, index) => publishPicture("thumbnail", index, 16, 12)));
            await Promise.all(tiles().map(tile => tile.querySelector("img").decode()));
        })()
    `);
    await evaluate("choose(1)");
    const sourceShows = (frame, width) => `!id("source-image").hidden && id("source-image").naturalWidth === ${width}
        && id("source-image").alt === "frame-${frame}.png"`;
    const hoverShows = (frame, width) => `id("hover-image") && !id("hover-image").hidden
        && id("hover-image").naturalWidth === ${width} && id("hover-image").alt === "frame-${frame}.png"`;
    assert.ok(await evaluate('id("source-image").hidden'), "a ready thumbnail cannot stand in for viewer pixels");
    await evaluate('publishPicture("preview", 0, 960, 640)');
    assert.ok(await evaluate('id("source-image").hidden'), "a stale reply cannot replace the clicked frame");
    await evaluate('publishPicture("preview", 1, 960, 640)');
    await evaluate(`until(() => ${sourceShows(1, 960)})`);

    await evaluate('movePointer(2, "pointerenter", "touch")');
    assert.ok(await evaluate(sourceShows(1, 960)), "touch does not start a hover preview");
    await evaluate('movePointer(2, "pointerenter")');
    assert.ok(await evaluate(sourceShows(1, 960)), "hover keeps the committed view until an adequate raster arrives");
    await evaluate('publishPicture("preview", 2, 960, 640)');
    await evaluate(`until(() => ${hoverShows(2, 960)})`);
    assert.deepEqual(await evaluate("membership()"), [1], "hover leaves the committed frame selected");
    assert.equal(await evaluate(`
        (() => {
            const timeout = window.setTimeout;
            let delay;
            window.setTimeout = (restore, wait) => { delay = wait; return timeout(restore, wait); };
            try { movePointer(2, "pointerleave"); } finally { window.setTimeout = timeout; }
            return delay;
        })()
    `), 100, "pointer exit schedules Stackroom's exact grace period");
    assert.ok(await evaluate(hoverShows(2, 960)), "the grace period retains the hover preview");
    await evaluate(`until(() => ${sourceShows(1, 960)})`);
    await evaluate('publishPicture("preview", 2, 960, 640)');
    assert.ok(await evaluate(sourceShows(1, 960)), "a late hover response cannot replace the restored frame");

    await evaluate('movePointer(2, "pointerenter")');
    await evaluate(`until(() => ${hoverShows(2, 960)})`);
    assert.equal(await evaluate(`
        (() => {
            const before = requests.filter(request => request.type === "preview").length;
            choose(2);
            return requests.filter(request => request.type === "preview").length - before;
        })()
    `), 0, "clicking a hovered frame reuses the detailed preview");
    await evaluate(`until(() => ${sourceShows(2, 960)})`);
    assert.deepEqual(failures, []);
});

test("the browser filmstrip decodes thumbnails and detailed previews in the Wasm worker", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t);
    await evaluate(filmstripFixtures);
    assert.deepEqual(await evaluate(`
        (async () => {
            await importFilmstrip(3, 480, 320);
            await until(() => tiles().every(tile => tile.querySelector("img")));
            return Promise.all(tiles().map(async tile => {
                const image = tile.querySelector("img");
                await image.decode();
                return image.naturalWidth;
            }));
        })()
    `), [160, 160, 160]);
    await evaluate(`
        choose(1);
        movePointer(2, "pointerenter");
        until(() => !id("hover-image").hidden && id("hover-image").naturalWidth === 480)
    `);
    assert.equal(await evaluate('id("hover-image").alt'), "frame-2.png");
    await evaluate(`
        movePointer(2, "pointerleave");
        until(() => !id("source-image").hidden && id("source-image").naturalWidth === 480)
    `);
    assert.equal(await evaluate('id("source-image").alt'), "frame-1.png");
    assert.deepEqual(failures, []);
});

test("the browser filmstrip assigns each half of its thumbnail padding to a tile", { timeout: 20_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, filmstripWorker);
    await evaluate(filmstripFixtures);
    await evaluate("importFilmstrip(3)");
    const hits = await evaluate(`
        (() => {
            const [left, right] = tiles().map(tile => tile.querySelector(".frame-photo").getBoundingClientRect());
            const y = Math.floor(left.top + left.height / 2);
            return [0.25, 0.75].map(fraction => {
                const x = Math.round(left.right + (right.left - left.right) * fraction);
                return { x, y, name: document.elementFromPoint(x, y)?.closest("button")?.title };
            });
        })()
    `);
    assert.deepEqual(hits.map(hit => hit.name), ["frame-0.png", "frame-1.png"]);
    const { x, y } = hits[1];
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    assert.equal(await evaluate('requests.findLast(request => request.target === "hover")?.file.name'), "frame-1.png");
    await page("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1, modifiers: 8 });
    await page("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1, modifiers: 8 });
    assert.deepEqual(await evaluate("membership()"), [0, 1], "padding clicks retain Shift selection");
    assert.deepEqual(failures, []);
});

test("the Wasm worker fills both physical viewport axes without enlarging originals", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t);
    await evaluate(filmstripFixtures);
    await page("Emulation.setDeviceMetricsOverride", { width: 940, height: 740, deviceScaleFactor: 2, mobile: false });
    await evaluate("importFilmstrip(3, 3600, 2400)");
    const display = name => evaluate(`
        (async () => {
            const image = () => id(${JSON.stringify(name)});
            await until(() => !image().hidden && image().naturalWidth > 0);
            const panel = id("viewer").getBoundingClientRect();
            return {
                image: [image().naturalWidth, image().naturalHeight],
                viewport: [Math.ceil(panel.width * devicePixelRatio), Math.ceil(panel.height * devicePixelRatio)],
            };
        })()
    `);
    const check = ({ image, viewport }) => {
        assert.ok(image[0] >= viewport[0] && image[1] >= viewport[1], `${image.join("×")} undersizes ${viewport.join("×")}`);
        assert.ok(image[0] <= 3600 && image[1] <= 2400, "preview pixels never exceed the native source");
        assert.ok(Math.abs(image[0] / image[1] - 1.5) < 0.01, "preview preserves the source aspect ratio");
    };
    check(await display("source-image"));
    await evaluate('movePointer(1, "pointerenter")');
    check(await display("hover-image"));
    await page("Emulation.setDeviceMetricsOverride", { width: 1280, height: 840, deviceScaleFactor: 2, mobile: false });
    await evaluate(`
        until(() => {
            const image = id("hover-image");
            const panel = id("viewer").getBoundingClientRect();
            return !image.hidden && image.naturalWidth >= Math.ceil(panel.width * devicePixelRatio)
                && image.naturalHeight >= Math.ceil(panel.height * devicePixelRatio);
        })
    `);
    check(await display("hover-image"));
    await evaluate('id("new").click(); importFilmstrip(1, 96, 64)');
    assert.deepEqual((await display("source-image")).image, [96, 64], "a small original is decoded at its native size");
    assert.deepEqual(failures, []);
});

test("a retained result is refreshed when display density outgrows its preview", { timeout: 20_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, filmstripWorker);
    await evaluate(filmstripFixtures);
    await page("Emulation.setDeviceMetricsOverride", { width: 940, height: 740, deviceScaleFactor: 1, mobile: false });
    await evaluate(`
        (async () => {
            await importFilmstrip(2);
            id("start").click();
            window.resultGeometry = { width: 3600, height: 2400, baseWidth: 3600, baseHeight: 2400, x: 0, y: 0 };
            const result = requests.findLast(request => request.type === "stack").id;
            const bytes = new Uint8Array(await (await png(960, 640)).arrayBuffer());
            const { width, height } = document.querySelector("#viewer").getBoundingClientRect();
            reply({ type: "result", id: result, bytes, geometry: resultGeometry, viewport: [Math.ceil(width), Math.ceil(height)] });
        })()
    `);
    await evaluate('until(() => !id("result-image").hidden)');
    await page("Emulation.setDeviceMetricsOverride", { width: 940, height: 740, deviceScaleFactor: 2, mobile: false });
    // A device-scale-only CDP override does not dispatch a window resize.
    await evaluate('window.dispatchEvent(new Event("resize"))');
    await evaluate('until(() => requests.some(request => request.type === "result-preview"))');
    assert.ok(await evaluate('id("result-image").hidden'), "the old result raster is hidden while it is too small");
    await evaluate(`
        (async () => {
            const { type, id, result, viewport } = requests.findLast(request => request.type === "result-preview");
            const bytes = new Uint8Array(await (await png(1800, 1200)).arrayBuffer());
            reply({ type, id, result, viewport, bytes, geometry: resultGeometry });
            await until(() => !window.id("result-image").hidden);
        })()
    `);
    assert.equal(await evaluate('id("result-image").naturalWidth'), 1800);
    assert.deepEqual(failures, []);
});

test("the browser keeps a source visible when a live stack frame is too small", { timeout: 20_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t, filmstripWorker);
    await evaluate(filmstripFixtures);
    await evaluate(`
        (async () => {
            await importFilmstrip(2);
            await publishPicture("preview", 0, 960, 640);
            await until(() => !id("source-image").hidden);
            id("start").click();
            const { id: job } = requests.findLast(request => request.type === "stack");
            const geometry = { width: 3600, height: 2400, baseWidth: 3600, baseHeight: 2400, x: 0, y: 0 };
            reply({
                type: "live-preview", id: job, completed: 1, previewWidth: 1, previewHeight: 1,
                geometry, bytes: new Uint8Array([42, 0, 0, 255]),
            });
        })()
    `);
    assert.ok(await evaluate('id("live-image").hidden && !id("source-image").hidden'));
    assert.ok(await evaluate('requests.some(request => request.type === "live-preview-received")'));
    assert.deepEqual(failures, []);
});
