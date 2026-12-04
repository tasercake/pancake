// Exercise the static distribution in Chromium with its actual WebGPU adapter.
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve, sep } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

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

test("Pancake stacks and exports locally on a hardware WebGPU adapter", { timeout: 150_000 }, async (t) => {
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
    await evaluate(`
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
        until(() => id("device").dataset.state !== "loading");
    `);
    assert.equal(await evaluate('id("device").dataset.state'), "ready", await evaluate('id("status").textContent') + stderr);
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

    await evaluate('id("example").click(); until(() => !id("start").disabled)');
    assert.equal(await evaluate('Number(id("frame-count").textContent)'), 2);
    await evaluate('until(() => !id("source-image").hidden).then(() => id("source-image").decode())');

    async function stack(method, alignment = "off") {
        const value = await evaluate(`
            (async () => {
                const settings = id("settings");
                settings.elements.method.value = ${JSON.stringify(method)};
                settings.elements.alignment.value = ${JSON.stringify(alignment)};
                id("start").click();
                await until(() => id("cancel").hidden);
                const status = id("status").textContent;
                if (!status.startsWith("Stack ready")) throw new Error(status);
                await id("result-image").decode();
                return [id("result-image").naturalWidth, id("result-image").naturalHeight];
            })()
        `);
        assert.ok(value[0] > 0 && value[1] > 0, "visible completed preview");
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
    }

    await evaluate('id("start").click(); id("cancel").click(); until(() => id("cancel").hidden)');
    assert.equal(await evaluate('id("status").textContent'), "Stack cancelled.");
    await stack("parfait");

    await evaluate('id("compare-view").click(); id("source-image").decode()');
    assert.equal(await evaluate('id("previews").dataset.view'), "compare");
    if (process.env.PANCAKE_WEB_SCREENSHOT) {
        const screenshot = await page("Page.captureScreenshot", { format: "png" });
        await writeFile(process.env.PANCAKE_WEB_SCREENSHOT, Buffer.from(screenshot.data, "base64"));
    }

    const { root } = await page("DOM.getDocument");
    const { nodeId } = await page("DOM.querySelector", { nodeId: root.nodeId, selector: "#files" });
    async function openFiles(files) {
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
