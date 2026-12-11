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

const workspace = fileURLToPath(new URL("../", import.meta.url));
const distribution = join(workspace, "target", "web");
const fixtureFrames = join(workspace, "..", "assets", "quickstart");
const contentTypes = {
    ".html": "text/html", ".js": "text/javascript", ".css": "text/css",
    ".wasm": "application/wasm", ".png": "image/png", ".ttf": "font/ttf", ".json": "application/json",
};

test("project tabs put close on each tab and keep the active project when closing another", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate('until(() => control("project.tab.1")?.getAttribute("aria-selected") === "true")');
    await evaluate('activate("project.new")');
    await evaluate('until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true")');
    const layout = await evaluate(`
        (() => {
            const bounds = name => control(name).getBoundingClientRect();
            const first = bounds("project.tab.1");
            const closeFirst = bounds("project.close.1");
            const second = bounds("project.tab.2");
            const closeSecond = bounds("project.close.2");
            const plus = bounds("project.new");
            return {
                bounds: [first, closeFirst, second, closeSecond, plus].map(({left, right}) => [left, right]),
                importInStrip: Boolean(control("project.import_brackets")),
                closeLabel: control("project.close.1").getAttribute("aria-label"),
            };
        })()
    `);
    const [first, closeFirst, second, closeSecond, plus] = layout.bounds;
    assert.ok(first[1] <= closeFirst[0] && closeFirst[1] <= second[0] &&
        second[1] <= closeSecond[0] && closeSecond[1] <= plus[0], JSON.stringify(layout.bounds));
    assert.equal(layout.importInStrip, false);
    assert.equal(layout.closeLabel, "Close Untitled stack");

    assert.equal(await evaluate(`(() => {
        control("project.close.1").focus();
        return document.activeElement?.dataset.slintId;
    })()`), "project.close.1");
    await pressKey(page, " ", "Space", 32);
    await evaluate(`until(() => !control("project.tab.1") &&
        control("project.tab.2")?.getAttribute("aria-selected") === "true")`);

    await evaluate('activate("file.menu")');
    await evaluate('until(() => control("project.import")?.getAttribute("aria-label") === "Import bracket folders…")');
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("project.import"))');

    await page("Emulation.setDeviceMetricsOverride", { width: 350, height: 780, deviceScaleFactor: 1, mobile: true });
    await evaluate('until(() => id("canvas").getBoundingClientRect().width === 350)');
    await evaluate(`
        (async () => {
            for (let tab = 3; tab <= 7; tab++) {
                await activate("project.new");
                await until(() => control("project.tab." + tab)?.getAttribute("aria-selected") === "true");
            }
        })()
    `);
    const last = await evaluate(`
        ["project.tab.7", "project.close.7", "project.new"].map(name => {
            const { left, right } = control(name).getBoundingClientRect();
            return [left, right];
        })
    `);
    assert.ok(last.every(([left, right]) => left >= 0 && right <= 350),
        `newly selected tab and its controls must fit: ${JSON.stringify(last)}`);
    assert.deepEqual(failures, []);
});

test("button hover labels preserve workspace and menu keyboard focus", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate('until(() => control("project.new")?.disabled === false)');
    const showLabel = async (id) => {
        const [x, y] = await evaluate(`(() => {
            const button = control(${JSON.stringify(id)});
            button.focus();
            const box = button.getBoundingClientRect();
            return [Math.round(box.x + box.width / 2), Math.round(box.y + box.height / 2)];
        })()`);
        const snapshot = async () => (await page("Page.captureScreenshot", {
            clip: { x, y: y + 18, width: 190, height: 15, scale: 1 },
        })).data;
        const before = await snapshot();
        await page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
        await new Promise(resolve => setTimeout(resolve, 750));
        assert.ok(await snapshot() !== before, `${id} draws a label below the pointer`);
        assert.equal(await evaluate('document.activeElement?.dataset.slintId'), id);
        return (await page("Accessibility.getFullAXTree")).nodes;
    };

    const workspace = await showLabel("project.new");
    assert.ok(workspace.some(node => node.role?.value === "button" && node.name?.value === "New project tab"));
    assert.equal(workspace.some(node => node.role?.value === "dialog"), false);
    await pressKey(page, " ", "Space", 32);
    await evaluate('until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true")');

    await evaluate('control("file.menu").focus()');
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => control("file.import.files")?.disabled === false)');
    const menu = await showLabel("file.import.files");
    assert.ok(menu.some(node => node.role?.value === "dialog" && node.name?.value === "File"));
    assert.ok(menu.some(node => node.role?.value === "button" && node.name?.value === "Open files…"));
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("file.import.files") && document.activeElement?.dataset.slintId === "file.menu")');

    await showLabel("project.new");
    assert.ok(await evaluate(`!control("project.new").dispatchEvent(new KeyboardEvent("keydown", {
        key: "?", bubbles: true, cancelable: true,
    }))`), "the workspace shortcut is accepted while the label is open");
    await evaluate('until(() => control("settings.shortcuts"))');
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("settings.shortcuts") && control("project.new"))');

    await evaluate(`activate("about.open").then(() => until(() => control("about.window") &&
        document.querySelector('[role="img"][aria-label="Original Pancake Stacker wordmark"]')))`);
    await showLabel("dialog.close");
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("about.window") && control("project.new"))');
    assert.deepEqual(failures, []);
});

test("Batch imports, selects, pauses, resumes and reopens exact renders", { timeout: 90_000 }, async (t) => {
    const setup = `
        window.showDirectoryPicker = async () => {
            const folder = (name, children) => ({ name, kind: "directory", async *values() { yield* children; } });
            const capture = (name, filename) => ({
                name: name + "-" + filename, kind: "file",
                getFile: async () => new File([await (await fetch("/fixtures/" + filename)).blob()], name + "-" + filename),
            });
            const bracket = name => folder(name, ["focus-near.png", "focus-far.png"].map(filename => capture(name, filename)));
            return folder("Specimens", [
                bracket("Fern"), bracket("Lichen"), bracket("Moss"),
                folder("Incomplete", [capture("Incomplete", "focus-near.png")]),
            ]);
        };
        window.batchLaunches = [];
        window.releaseJob = null;
        window.waitForBatchLaunch = () => releaseJob ? Promise.resolve() :
            new Promise(resolve => window.addEventListener("test-batch-launch", resolve, { once: true }));
        window.Worker = class extends Worker {
            postMessage(data, ...rest) {
                if (data.type === "stack" && data.background) {
                    batchLaunches.push(data.files.map(file => file.name));
                    window.releaseJob = () => {
                        window.releaseJob = null;
                        super.postMessage(data, ...rest);
                    };
                    window.dispatchEvent(new Event("test-batch-launch"));
                } else {
                    super.postMessage(data, ...rest);
                }
            }
        };
    `;
    const { evaluate, page, tools, failures } = await openBrowser(t, setup, softwareWebGpu);
    const batchControls = controls + `
        window.selectedProject = () => document.querySelector('[role="tab"][aria-selected="true"]')?.dataset.slintId;
        window.batchStatus = number => control("batch.status." + number)?.textContent.trim().split(", ").at(-1);
    `;
    await page("Page.addScriptToEvaluateOnNewDocument", { source: batchControls });
    await evaluate(batchControls);
    await evaluate(`
        (async () => {
            window.batchStep = "Importing bracket folders";
            await activateFile("project.import");
            await until(() => control("batch.choose.3")?.checked && control("batch.skipped.0"));
            if (!control("batch.skipped.0").textContent.includes("Incomplete")) throw new Error("Skipped folder was not identified.");
            if (selectedProject() !== "project.tab.1" || !control("batch.choose.1").checked ||
                !control("batch.choose.2").checked) throw new Error("Imported projects must start selected in Batch.");
            window.batchStep = "Choosing two imported brackets";
            await activate("batch.choose.2");
            await until(() => control("batch.start")?.getAttribute("aria-label") === "Stack 2 projects");
            window.batchStep = "Starting Batch";
            await activate("batch.start");
            await waitForBatchLaunch();
            await until(() => batchStatus(1) === "Stacking" && batchStatus(2) === "Waiting");
            window.batchStep = "Requesting a pause";
            await activate("batch.pause");
            await until(() => control("batch.pause")?.getAttribute("aria-label") === "Finishing current…");
            window.batchStep = "Finishing the first stack";
            releaseJob();
            await until(() => control("batch.review.1") && control("batch.resume"));
            if (batchStatus(2) !== "Waiting" || selectedProject() !== "project.tab.1") {
                throw new Error("Pause must keep the next bracket waiting and preserve the viewed project.");
            }
            window.batchStep = "Closing the waiting project’s tab";
            await activate("project.close.3");
            await until(() => !control("project.tab.3") && batchStatus(2) === "Waiting");
            window.batchStep = "Resuming the batch";
            await activate("batch.resume");
            await waitForBatchLaunch();
            await until(() => batchStatus(2) === "Stacking");
            window.batchStep = "Reviewing the first result";
            await activate("batch.review.1");
            await until(() => control("viewer.fit")?.matches(":enabled"));
            if (selectedProject() !== "project.tab.1") throw new Error("Review took over the wrong tab.");
            releaseJob();
            await until(() => control("batch.review.2"));
            window.batchStep = "Reopening the second result";
            await activate("batch.review.2");
            await until(() => selectedProject() === "project.tab.3" && control("viewer.fit")?.matches(":enabled"));
        })()
    `).catch(async error => {
        const report = await evaluate(`({ step: window.batchStep, launched: batchLaunches,
            elements: [...document.querySelectorAll('[data-slint-id^="batch."], [role="tab"], [data-slint-id="dialog.error"]')]
                .map(node => [node.dataset.slintId, node.textContent, node.getAttribute("aria-label"), node.disabled]),
        })`);
        throw new Error(JSON.stringify(report), { cause: error });
    });
    assert.deepEqual(await evaluate("batchLaunches.map(files => [...new Set(files.map(name => name.split('-')[0]))])"),
        [["Fern"], ["Moss"]]);
    await evaluate(`
        (async () => {
            await activate("batch.choose_open");
            await until(() => control("batch.choose.2"));
            await activate("batch.choose.2");
            await activate("batch.stage");
            await until(() => control("batch.save_status")?.textContent === "Saved for later");
            if (releaseJob || batchStatus(3) !== "Waiting") throw new Error("Staging unexpectedly started computation.");
        })()
    `);
    await reloadBatchPage(page, tools);
    await evaluate(`
        (async () => {
            await activate("batch.open");
            await until(() => batchStatus(3) === "Waiting");
            if (releaseJob) throw new Error("Staged work started on its own after reopening.");
            await activate("batch.review.1");
            await until(() => selectedProject() === "project.tab.1" && control("viewer.fit")?.matches(":enabled"));
            await activate("batch.resume");
            await waitForBatchLaunch();
            await until(() => batchStatus(3) === "Stacking");
        })()
    `);
    await reloadBatchPage(page, tools);
    await evaluate(`
        (async () => {
            await activate("batch.open");
            await until(() => batchStatus(3) === "Interrupted");
            if (!control("batch.detail.3")?.textContent.includes("Starts again")) {
                throw new Error("Interrupted work needs a recovery explanation.");
            }
        })()
    `);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 780, deviceScaleFactor: 1, mobile: true });
    const compact = await evaluate(`
        (async () => {
            const bounds = name => control(name)?.getBoundingClientRect();
            await until(() => id("canvas").getBoundingClientRect().width === 390 &&
                bounds("viewer")?.width <= 390 && bounds("batch.resume"));
            return [bounds("viewer").bottom, bounds("batch.open").top, bounds("batch.resume").bottom];
        })()
    `);
    assert.ok(compact[0] <= compact[1] && compact[2] <= 780, JSON.stringify(compact));
    assert.deepEqual(failures, []);
});

async function reloadBatchPage(page, tools) {
    const loaded = tools.event("Page.loadEventFired");
    const acceptReload = message => {
        if (message?.method === "Page.javascriptDialogOpening" && message.params.type === "beforeunload") {
            void page("Page.handleJavaScriptDialog", { accept: true });
        }
    };
    tools.listeners.add(acceptReload);
    try {
        await page("Page.reload");
        await loaded;
    } finally {
        tools.listeners.delete(acceptReload);
    }
}

test("Start stack and Batch report frame problems during ordinary renders", { timeout: 60_000 }, async (t) => {
    const picker = `
        window.stackRequests = [];
        window.Worker = class extends Worker {
            postMessage(data, ...args) {
                if (data.type === "stack") stackRequests.push([data.settings.check_frames, data.settings.alignment]);
                super.postMessage(data, ...args);
            }
        };
        window.showDirectoryPicker = async () => {
            const folder = (name, children) => ({ name, kind: "directory", async *values() { yield* children; } });
            const file = (name, blob) => ({ name, kind: "file", getFile: async () => new File([blob], name) });
            const picture = await fetch("/fixtures/focus-far.png").then(response => response.blob());
            const resized = await createImageBitmap(picture, { resizeWidth: 144, resizeHeight: 96 });
            const canvas = new OffscreenCanvas(resized.width, resized.height);
            canvas.getContext("2d").drawImage(resized, 0, 0);
            resized.close();
            const smaller = await canvas.convertToBlob();
            return folder("Specimens", [
                folder("01 Broken", [file("01.png", picture), file("02-broken.png", "invalid PNG"), file("03.png", picture)]),
                folder("02 Mixed sizes", [file("01.png", picture), file("02-smaller.png", smaller)]),
                folder("03 Clean", [file("01.png", picture), file("02.png", picture)]),
            ]);
        };
    `;
    const { evaluate, page, failures } = await openBrowser(t, picker, softwareWebGpu);
    await page("Emulation.setDeviceMetricsOverride", { width: 1170, height: 1000, deviceScaleFactor: 1, mobile: false });
    await evaluate(controls);
    await evaluate(`
        (async () => {
            await activateFile("project.import");
            await until(() => control("batch.choose.3")?.checked);
            await activate("batch.stack_mode");
            await activate("project.tab.2");
            await setAlignment(false);
            await activate("project.tab.1");
            await activate("stack.start");
            await statusIs("Stack failed");
            await until(() => control("dialog.error")?.textContent.includes("02-broken.png"));
        })()
    `);
    assert.match(await evaluate('control("dialog.error").textContent'), /relink|exclude/i);
    const queue = await evaluate(`
        (async () => {
            await activate("dialog.accept");
            await activate("batch.open");
            await activate("batch.start");
            await until(() => control("batch.review.3"));
            return [control("batch.detail.1").textContent, control("batch.detail.2").textContent, stackRequests];
        })()
    `);
    assert.match(queue[0], /02-broken\.png/);
    assert.match(queue[1], /1 frame with warnings/);
    assert.deepEqual(queue[2], [[false, "auto"], [false, "auto"], [false, "off"], [false, "auto"]]);
    await evaluate('activate("batch.review.2").then(() => until(() => control("alignment.warning")?.textContent === "1 frame with warnings"))');
    await evaluate('activate("batch.stack_mode").then(() => until(() => control("advanced")))');
    assert.equal(await evaluate('Boolean(control("alignment.review-applied"))'), false);
    assert.equal(await evaluate('control("advanced").getAttribute("aria-expanded")'), "false");
    await evaluate('activate("stack.method").then(() => activate("method.exposure_fusion")).then(() => activate("stack.start"))');
    await evaluate(`statusIs("Stack complete").then(() => until(() =>
        document.querySelector('[data-slint-id^="result."][aria-pressed="true"]')?.getAttribute("aria-description")?.includes("Exposure fusion")))`);
    await evaluate('activate("batch.open").then(() => activate("batch.review.2"))');
    await evaluate('activate("batch.stack_mode")');
    await evaluate(`until(() => viewerHasImage() &&
        document.querySelector('[data-slint-id^="result."][aria-pressed="true"]')?.getAttribute("aria-description")?.includes("Parfait"))`);
    await evaluate(`(async () => {
        await activate("project.tab.1");
        await activate("stack.start");
        await statusIs("Stack failed");
        await activate("stack.exclude-failed");
        await statusIs("Stack complete");
        await activate("batch.open");
        await activate("batch.retry.1");
        await activate("batch.resume");
        await until(() => control("batch.review.1"));
    })()`);
    assert.deepEqual(failures, []);
});

test("Batch exports completed jobs in one folder while keeping an existing file", { timeout: 90_000 }, async (t) => {
    const picker = `
        window.batchFolderPicks = 0;
        window.batchWrites = [];
        window.showSaveFilePicker = async () => { throw new Error("Batch opened an individual file picker."); };
        const occupied = new Blob(["existing thumbnail"], { type: "image/tiff" });
        const outputs = new Map();
        window.occupy = (name) => outputs.set(name, occupied);
        const output = {
            name: "Photos",
            async getFileHandle(name, options) {
                if (!outputs.has(name) && !options?.create) throw new DOMException("missing", "NotFoundError");
                if (!outputs.has(name)) outputs.set(name, new Blob());
                return {
                    name,
                    getFile: async () => new File([outputs.get(name)], name, { lastModified: 1000 }),
                    createWritable: async () => {
                        let staged = null;
                        return {
                            write: async (bytes) => { staged = bytes; },
                            close: async () => { outputs.set(name, staged); batchWrites.push([name, staged.size]); },
                            abort: async () => {},
                        };
                    },
                };
            },
        };
        window.showDirectoryPicker = async ({ mode } = {}) => {
            if (mode === "readwrite") { batchFolderPicks++; return output; }
            const folder = (name, children) => ({ name, kind: "directory", async *values() { yield* children; } });
            const capture = async (name, image) => {
                const blob = await fetch("/fixtures/" + image).then((response) => response.blob());
                return { name, kind: "file", getFile: async () => new File([blob], name) };
            };
            return folder("Specimens", await Promise.all(["Fern", "Moss"].map(async (name) =>
                folder(name, [await capture("01.png", "focus-far.png"), await capture("02.png", "focus-near.png")]))));
        };
        window.occupiedFile = (name) => outputs.get(name) === occupied;
    `;
    const { evaluate, failures } = await openBrowser(t, picker, softwareWebGpu);
    await evaluate(controls);
    const result = await evaluate(`
        (async () => {
            await activateFile("project.import");
            await until(() => control("batch.choose.2")?.checked);
            await activate("batch.start");
            // The first background render also compiles the cold software WebGPU pipelines.
            await until(() => control("batch.review.2"), 60_000);
            const selectedTab = () => document.querySelector('[data-slint-id^="project.tab."][aria-selected="true"]')?.dataset.slintId;
            await until(selectedTab);
            const tab = selectedTab();
            await activate("batch.export");
            await until(() => control("export.batch-name.0")?.textContent);
            const first = control("export.batch-name.0").textContent;
            occupy(first);
            await activate("export.confirm");
            await until(() => control("export.error") || (batchWrites.length === 2 && control("export.status")?.textContent?.startsWith("Saved 2")))
                .catch(() => { throw new Error(JSON.stringify([batchFolderPicks, batchWrites,
                    control("export.destination")?.textContent, control("export.status")?.textContent])); });
            if (control("export.error")) throw new Error(control("export.error").textContent);
            await activate("export.cancel");
            await until(selectedTab);
            return [batchFolderPicks, occupiedFile(first), batchWrites, tab === selectedTab()];
        })()
    `);
    assert.deepEqual([result[0], result[1], result[3]], [1, true, true]);
    assert.match(result[2][0][0], /^01-\d{4}.*-job-01 \(2\)\.tif$/);
    assert.match(result[2][1][0], /^01-\d{4}.*-job-02\.tif$/);
    assert.ok(result[2].every(([, bytes]) => bytes > 0));
    assert.deepEqual(failures, []);
});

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

    event(method, predicate = () => true, timeout = 30_000) {
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                this.listeners.delete(listener);
                reject(new Error(`Chromium did not send ${method}`));
            }, timeout);
            const listener = (message, error) => {
                if (error || (message.method === method && predicate(message.params))) {
                    clearTimeout(timer);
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

async function serve(respond) {
    let seedPreviousRuntime = false;
    const server = createServer(async (request, response) => {
        const pathname = new URL(request.url, "http://localhost").pathname;
        if (pathname === "/fixtures/previous-browser.html") {
            seedPreviousRuntime = true;
            response.writeHead(200, { "Content-Type": "text/html" })
                .end('<script type="module" src="/slint-host.js"></script>');
            return;
        }
        if (pathname === "/slint-host.js" && seedPreviousRuntime) {
            seedPreviousRuntime = false;
            response.writeHead(200, {
                "Content-Type": "text/javascript",
                "Cache-Control": "public, max-age=14400, must-revalidate",
            }).end("window.previousRuntime = true;");
            return;
        }
        const fixture = /^\/fixtures\/(focus-(?:far|near)\.png)$/.exec(pathname);
        const path = fixture ? join(fixtureFrames, fixture[1])
            : resolve(distribution, `.${pathname === "/" ? "/index.html" : pathname}`);
        if (request.method !== "GET" || (!fixture && !path.startsWith(distribution + sep))) {
            response.writeHead(404).end();
            return;
        }
        try {
            const data = await readFile(path);
            const contentType = contentTypes[extname(path)] || "application/octet-stream";
            if (!await respond?.(pathname, response, data, contentType)) {
                response.writeHead(200, { "Content-Type": contentType }).end(data);
            }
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

async function openBrowser(t, setupScript, extraFlags = [], startPath = "/", options = {}) {
    const profile = await mkdtemp(join(tmpdir(), "pancake-chrome-"));
    const server = await serve(options.respond);
    const browser = spawn(process.env.PANCAKE_CHROME || "google-chrome", [
        ...(process.env.PANCAKE_CHROME_VISIBLE ? [] : ["--headless=new"]),
        "--no-first-run", "--disable-background-networking",
        "--remote-debugging-pipe", "--window-size=1340,850", `--user-data-dir=${profile}`,
        ...JSON.parse(process.env.PANCAKE_CHROME_FLAGS || "[]"),
        ...extraFlags,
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
    const resourceErrors = [];
    tools.listeners.add((message) => {
        const { method, params } = message || {};
        if (method === "Runtime.exceptionThrown") {
            failures.push(params.exceptionDetails.exception?.description || params.exceptionDetails.text);
        }
        if (method === "Network.requestWillBeSent") network.push(params.request);
        if (method === "Log.entryAdded" && params.entry.level === "error") resourceErrors.push(params.entry.text);
    });
    await page("Network.enable");
    await page("Network.setBlockedURLs", { urls: ["https://pancake-demos.penukonda.me/*"] });
    await page("Runtime.enable");
    await page("Log.enable");
    await page("Page.enable");
    if (options.viewport) await page("Emulation.setDeviceMetricsOverride", options.viewport);
    if (options.inspectStartup) await page("Page.setLifecycleEventsEnabled", { enabled: true });
    await tools.call("Browser.setDownloadBehavior", { behavior: "allowAndName", downloadPath: profile, eventsEnabled: true });
    const origin = `http://127.0.0.1:${server.address().port}`;
    const offlineCatalog = `
        (() => {
            const fetchLocal = window.fetch.bind(window);
            window.fetch = (input, options) => new URL(input, location.href).href
                === "https://pancake-demos.penukonda.me/pancake/v1/catalog.json"
                ? Promise.resolve(Response.json({ schemaVersion: 1, stacks: [] }))
                : fetchLocal(input, options);
        })();
    `;
    await page("Page.addScriptToEvaluateOnNewDocument", { source: offlineCatalog + (setupScript ?? "") });
    const loaded = options.inspectStartup
        ? tools.event("Page.lifecycleEvent", ({ name }) => name === "firstContentfulPaint")
        : tools.event("Page.loadEventFired");
    await page("Page.navigate", { url: origin + startPath });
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
    const index = await readFile(join(distribution, "index.html"), "utf8");
    const entry = /href="([^"]*\/slint-host\.js)"/.exec(index)?.[1];
    assert.ok(entry, "The browser distribution needs a runtime entry point.");
    const helpers = `
        window.runtimeAsset = name => new URL(name, new URL(${JSON.stringify(entry)}, location.origin));
        window.until = (predicate, timeout = 27_000) => new Promise((resolve, reject) => {
            const observer = new MutationObserver(check);
            observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
            const deadline = setTimeout(() => {
                observer.disconnect();
                const details = [...document.querySelectorAll(
                    '[data-slint-id="stack.status"], [data-slint-id="dialog.error"], [data-slint-id="export.status"], [data-slint-id="export.error"]',
                )]
                    .map(node => node.textContent).filter(Boolean).join(". ");
                reject(new Error(details || document.getElementById("status").textContent));
            }, timeout);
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
    try {
        if (startPath === "/" && !options.inspectStartup) {
            await evaluate(`(async () => {
                await until(() => !id("workspace").inert || id("startup-continue")?.hidden === false);
                if (id("workspace").inert) id("startup-continue").click();
                await until(() => id("startup").hidden);
            })()`);
        }
    } catch (error) {
        throw new Error([error.message, ...failures, ...resourceErrors, stderr].join("\n"), { cause: error });
    }
    return { profile, tools, page, origin, evaluate, failures, network, diagnostics: () => stderr };
}

test("browser startup paints early and publishes progress until WebGPU is ready", { timeout: 40_000 }, async (t) => {
    const code = Promise.withResolvers();
    const workspace = Promise.withResolvers();
    const engine = Promise.withResolvers();
    t.after(() => {
        code.resolve();
        workspace.resolve();
        engine.resolve();
    });
    const respond = async (path, response, data, contentType) => {
        if (path.endsWith("/slint-host.js")) await code.promise;
        const rest = {
            "slint-workspace_bg.wasm": workspace.promise,
            "engine_bg.wasm": engine.promise,
        }[path.split("/").at(-1)];
        if (!rest) return false;
        response.writeHead(200, { "Content-Type": contentType });
        response.write(data.subarray(0, 1024 ** 2));
        await rest;
        response.end(data.subarray(1024 ** 2));
        return true;
    };
    const setup = `
        window.Worker = class extends Worker {
            addEventListener(type, listener, options) {
                if (type !== "message") return super.addEventListener(type, listener, options);
                super.addEventListener(type, event => {
                    if (event.data.type !== "ready") return listener(event);
                    window.releaseComputeReady = () => listener(event);
                    document.body.dataset.workerQualified = "true";
                }, options);
            }
        }
    `;
    const { evaluate, page, failures, network } = await openBrowser(t, setup, softwareWebGpu, "/", {
        inspectStartup: true, respond,
    });
    assert.equal(await evaluate(`(() => {
        const cover = id("startup");
        return cover && !cover.hidden && getComputedStyle(cover).position === "fixed"
            && id("startup-progress").value === 0 && id("workspace").inert;
    })()`), true, "the styled startup screen is available while the app module is held");
    await evaluate('document.querySelector(".startup-wordmark").decode()');
    const tree = await page("Accessibility.getFullAXTree");
    assert.ok(tree.nodes.some(node => node.role?.value === "progressbar" && node.name?.value === "Startup progress"));
    assert.ok(!tree.nodes.some(node => node.name?.value === "Open files…"));

    code.resolve();
    await evaluate('until(() => id("startup-progress").value > 0)');
    assert.ok(await evaluate('id("startup-progress").value < 10 && id("workspace").inert'),
        "partial Wasm responses move the bar before either module can instantiate");
    workspace.resolve();
    await evaluate('until(() => id("startup-progress").value > 40)');
    assert.ok(await evaluate('id("startup-progress").value < 90 && id("workspace").inert'),
        "the remaining engine download keeps the cover in place");
    engine.resolve();
    await evaluate('until(() => document.body.dataset.workerQualified)');
    assert.ok(await evaluate('id("startup-progress").value < 100 && id("workspace").inert'),
        "engine bytes alone cannot complete startup");
    await evaluate('releaseComputeReady()');
    await evaluate('until(() => !id("workspace").inert && id("startup").hidden)');
    assert.equal(await evaluate('id("startup-progress").value'), 100);
    assert.equal(network.filter(request => request.url.endsWith("/slint-workspace_bg.wasm")).length, 1);
    assert.deepEqual(failures, []);
});

test("browser startup offers a keyboard exit when the engine cannot load", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, undefined, softwareWebGpu, "/", {
        inspectStartup: true,
        respond(path, response) {
            if (!path.endsWith("/engine_bg.wasm")) return false;
            response.writeHead(503).end();
            return true;
        },
    });
    await evaluate('until(() => id("startup-continue")?.hidden === false)');
    assert.ok(await evaluate('id("workspace").inert && id("startup-progress").value < 100'));
    assert.match(await evaluate('id("startup-error").textContent'), /503/);
    const { nodes } = await page("Accessibility.getFullAXTree");
    for (const [name, description] of [["Open workspace", "Continue to the workspace"], ["Reload", "Retry loading Pancake Stacker"]]) {
        const button = nodes.find(node => node.role?.value === "button" && node.name?.value === name);
        assert.equal(button?.description?.value, description);
    }
    await evaluate('id("startup-continue").focus()');
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => !id("workspace").inert && id("startup").hidden)');
    assert.ok(await evaluate('id("startup-progress").value < 100'));
    assert.deepEqual(failures, []);
});

test("browser startup offers reload when the workspace cannot load", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t, undefined, softwareWebGpu, "/", {
        inspectStartup: true,
        respond(path, response) {
            if (!path.endsWith("/slint-workspace_bg.wasm")) return false;
            response.writeHead(503).end();
            return true;
        },
    });
    await evaluate('until(() => !id("startup-error").hidden)');
    assert.match(await evaluate('id("startup-error").textContent'), /503/);
    assert.ok(await evaluate(`id("workspace").inert && id("startup-progress").value < 100
        && id("startup-continue").hidden && id("startup-reload").getClientRects().length > 0`));
    assert.deepEqual(failures, []);
});

test("the shared Slint workspace renders in Chromium", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t);
    assert.ok(await evaluate('id("canvas").width > 0 && id("canvas").height > 0'));
    const { data } = await page("Page.captureScreenshot", { format: "png" });
    assert.ok(Buffer.from(data, "base64").length > 10_000, "the canvas paints the workspace");
    assert.deepEqual(failures, []);
});

test("startup discovers Wasm early and unlocks the rendered accessible workspace", { timeout: 40_000 }, async (t) => {
    const { evaluate, network } = await openBrowser(t, `
        window.startup = [];
        window.Worker = class extends Worker {
            constructor(url, options) {
                super(url, options);
                if (new URL(url).pathname.endsWith("/worker.js")) startup.push("worker");
            }
        };
        const instantiateStreaming = WebAssembly.instantiateStreaming;
        WebAssembly.instantiateStreaming = async (...args) => {
            const result = await instantiateStreaming(...args);
            startup.push("workspace Wasm");
            return result;
        };
        const observer = new MutationObserver(() => {
            const workspace = document.getElementById("workspace");
            if (workspace && !workspace.inert) {
                startup.push(document.querySelector('[data-slint-id="import.files"]') ? "accessible" : "unpublished");
                observer.disconnect();
            }
        });
        observer.observe(document, { subtree: true, attributes: true, attributeFilter: ["inert"] });
    `);
    const { stages, preload, preloadedModules } = await evaluate(`({ stages: startup,
        preload: document.querySelector('link[rel="preload"][as="fetch"][crossorigin]')?.href,
        preloadedModules: [...document.querySelectorAll('link[rel="modulepreload"]')]
            .map(link => new URL(link.href).pathname.split("/").at(-1)) })`);
    assert.deepEqual(stages, ["worker", "workspace Wasm", "accessible"]);
    assert.ok(preloadedModules.includes("slint-workspace.js"));
    assert.ok(preloadedModules.includes("slint-files.js"));
    assert.ok(preloadedModules.includes("startup-wasm.js"));
    assert.deepEqual(network.filter(({url}) => url.endsWith("/slint-workspace_bg.wasm")).map(({url}) => url), [preload]);
});

test("About loads its artwork on demand", { timeout: 40_000 }, async (t) => {
    const { evaluate, network } = await openFixture(t);
    const artwork = () => network.filter(({url}) => url.endsWith("/pancake-stacker-wordmark.png"));
    assert.equal(artwork().length, 0);
    await evaluate('activate("about.open")');
    await evaluate(`until(() => document.querySelector('[aria-label="Original Pancake Stacker wordmark"]'))`);
    assert.equal(artwork().length, 1);
});

test("Chromium exposes the Slint controls to assistive technology", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openBrowser(t);
    const getTree = () => page("Accessibility.getFullAXTree");
    await evaluate('until(() => document.querySelector(\'[data-slint-id="stack.start"]\'))');
    let { nodes } = await getTree();
    const command = (name) => nodes.find(node => node.role?.value === "button" && node.name?.value === name);
    assert.ok(command("Open files…"));
    assert.ok(nodes.some(node => node.name?.value === "Image viewer"
        && node.description?.value === "No image displayed."));
    assert.ok(command("Start stack")?.properties.some(property => property.name === "disabled" && property.value.value));
    await evaluate(`
        document.querySelector('[data-slint-id="settings.open"]').click();
        until(() => document.querySelector('[data-slint-id="settings.theme"]'))
    `);
    ({ nodes } = await getTree());
    assert.ok(nodes.some(node => node.role?.value === "combobox" && node.name?.value === "Theme"));
    assert.equal(command("Start stack"), undefined, "hidden workspace controls leave the accessibility tree");
});

test("Slint keeps the import, stack, and export commands inside a narrow browser", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t, undefined, [], "/", {
        viewport: { width: 350, height: 780, deviceScaleFactor: 2, mobile: true },
    });
    assert.equal(await evaluate('id("canvas").getBoundingClientRect().width'), 350);
    const commands = await evaluate(`
        ["import.files", "toolbar.import.folder", "stack.start", "export.start", "settings.open"].map(id => {
            const button = document.querySelector('[data-slint-id="' + id + '"]');
            const { x, y, right, bottom } = button.getBoundingClientRect();
            return { id, x, y, right, bottom };
        })
    `);
    for (const { id, x, y, right, bottom } of commands) {
        assert.ok(x >= 0 && y >= 0 && right <= 350 && bottom <= 780, `${id} is outside the compact workspace`);
    }
    await evaluate(controls);
    await evaluate('activateFile("recent.open")');
    await evaluate('until(() => control("recent.empty"))');
    assert.equal(await evaluate('Boolean(control("workspace.new"))'), false);
    assert.deepEqual(failures, []);
});

const softwareWebGpu = [
    "--enable-unsafe-webgpu", "--use-webgpu-adapter=swiftshader",
    "--enable-unsafe-swiftshader", "--use-angle=swiftshader",
];

test("the worker rejects an oversized capture from its header before blending", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu, "/fixtures/focus-far.png");
    const result = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            try {
                await new Promise((resolve, reject) => {
                    worker.onmessage = ({ data }) => {
                        if (data.type === "ready") resolve();
                        if (data.type === "unavailable") reject(new Error(data.message));
                    };
                });
                const sample = await fetch("/fixtures/focus-far.png").then(response => response.arrayBuffer());
                const png = new Uint8Array(sample);
                const header = new DataView(sample);
                header.setUint32(16, 9504);
                header.setUint32(20, 6336);
                let checksum = -1;
                for (const byte of png.subarray(12, 29)) {
                    checksum ^= byte;
                    for (let bit = 0; bit < 8; bit++) checksum = checksum >>> 1 ^
                        (checksum & 1 ? 0xedb88320 : 0);
                }
                header.setUint32(29, (checksum ^ -1) >>> 0);
                const ifd = 131072;
                const fields = [
                    [256, 4, 9504], [257, 4, 6336], [258, 3, 8],
                    [259, 3, 1], [262, 3, 1], [273, 4, 8],
                    [277, 3, 1], [278, 4, 6336], [279, 4, 9504 * 6336],
                ];
                const tiff = new ArrayBuffer(ifd + 2 + fields.length * 12 + 4);
                const directory = new DataView(tiff);
                directory.setUint16(0, 0x4949);
                directory.setUint16(2, 42, true);
                directory.setUint32(4, ifd, true);
                directory.setUint16(ifd, fields.length, true);
                fields.forEach(([tag, kind, value], index) => {
                    const offset = ifd + 2 + index * 12;
                    directory.setUint16(offset, tag, true);
                    directory.setUint16(offset + 2, kind, true);
                    directory.setUint32(offset + 4, 1, true);
                    directory.setUint32(offset + 8, value, true);
                });
                const fixture = [new File([png], "full-resolution.png"), new File([tiff], "late-directory.tif")];
                const results = [];
                for (const [index, file] of fixture.entries()) {
                    const result = await new Promise((resolve, reject) => {
                        let updates = 0;
                        worker.onmessage = ({ data }) => {
                            if (data.type === "job-state") updates++;
                            if (data.type === "result") reject(new Error("Prematurely returned a render."));
                            if (data.type === "stack-error") resolve({ data, updates });
                        };
                        worker.onerror = ({ message }) => reject(new Error(message));
                        worker.postMessage({ type: "stack", id: index + 1, settings: {}, files: [file, file] });
                    });
                    results.push(result);
                }
                return results;
            } finally {
                worker.terminate();
            }
        })()
    `);
    for (const [index, name] of ["full-resolution.png", "late-directory.tif"].entries()) {
        assert.equal(result[index].data.needsDesktop, true, result[index].data.message);
        assert.ok(result[index].data.message.includes(name));
        assert.match(result[index].data.message, /9504×6336/);
        assert.equal(result[index].updates, 0);
    }
});

test("the packaged worker qualifies software WebGPU, reports provenance, and exports retained artifacts", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    const result = await evaluate(`
        (async () => {
            const adapter = await navigator.gpu?.requestAdapter();
            if (!adapter?.info.isFallbackAdapter) throw new Error("Chromium must expose software WebGPU.");
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            try {
                const wait = (...types) => new Promise((resolve, reject) => {
                    worker.onmessage = ({ data }) => { if (types.includes(data.type)) resolve(data); };
                    worker.onerror = ({ message }) => reject(new Error(message));
                });
                const ready = await wait("ready", "unavailable");
                if (ready.type !== "ready") throw new Error(ready.message);
                const frame = async (name, stripes) => {
                    const canvas = new OffscreenCanvas(stripes ? 64 : 32, 16);
                    const context = canvas.getContext("2d");
                    context.fillStyle = "black";
                    context.fillRect(0, 0, canvas.width, canvas.height);
                    if (stripes) {
                        context.fillStyle = "white";
                        for (let x = 0; x < canvas.width; x += 4) context.fillRect(x, 0, 2, canvas.height);
                    }
                    return new File([await canvas.convertToBlob()], name, { type: "image/png" });
                };
                const first = await frame("first.png", false);
                const textured = await frame("textured.png", true);
                const last = await frame("last.png", false);
                const point = [16, 8];
                const samples = [];
                for (const [id, settings, files] of [
                    [1, { method: "parfait" }, [first, last]],
                    [2, { method: "parfait" }, [first, textured]],
                    [3, { method: "parfait", slab_size: 2, slab_overlap: 1 },
                        [first, await frame("middle.png", false), last]],
                    [4, { method: "exposure_fusion" }, [first, textured]],
                ]) {
                    const result = wait("result", "stack-error");
                    worker.postMessage({ type: "stack", id, settings, files });
                    const computed = await result;
                    if (computed.type !== "result") throw new Error(computed.message);
                    const inspected = wait("inspected-pixel");
                    worker.postMessage({ type: "inspect-pixel", result: id, point });
                    samples.push({ bytes: computed.geometry.inspectionBytes, sample: (await inspected).sample });
                }
                const artifacts = [];
                for (const [name, artifact, result = 2] of [
                    ["photo.tif", { kind: "image", suffix: "tif", depth: "16", quality: 95 }],
                    ["depth.png", { kind: "depth" }],
                    ["loop.png", { kind: "wiggle", magnitude: 0.05, speed: 1, pivot: 0.5 }],
                    ["sources.png", { kind: "source-attribution" }, 3],
                ]) {
                    const delivery = wait("export", "operation-error");
                    worker.postMessage({ type: "export", id: artifacts.length + 5, result, name, artifact });
                    const exported = await delivery;
                    if (exported.type !== "export") throw new Error(exported.message);
                    artifacts.push(Array.from(exported.bytes));
                }
                return { samples, artifacts };
            } finally {
                worker.terminate();
            }
        })()
    `);
    const { samples, artifacts } = result;
    assert.equal(samples[0].bytes, 2048);
    assert.equal(samples[0].sample.frame, 0);
    assert.deepEqual(samples[0].sample.position, [16, 8]);
    assert.deepEqual(samples[0].sample.transform, [[1, 0, 0], [0, 1, 0]]);
    assert.ok(Math.abs(samples[0].sample.weight - 0.5) < 0.00002);
    assert.equal(samples[1].bytes, 2048);
    assert.equal(samples[1].sample.frame, 1);
    assert.deepEqual(samples[1].sample.position, [32.5, 8.5]);
    assert.deepEqual(samples[1].sample.transform, [[2, 0, 0.5], [0, 2, -7.5]]);
    assert.ok(samples[1].sample.weight > 0.5);
    assert.equal(samples[2].bytes, 2048);
    assert.equal(samples[2].sample.frame, 1);
    assert.ok(Math.abs(samples[2].sample.weight - 0.5) < 0.00002);
    assert.deepEqual(samples[3], { bytes: 0, sample: null });
    const [photo, depth, wiggle, attribution] = artifacts.map(bytes => Buffer.from(bytes));
    const { width, height } = tiff16Contents(photo);
    const pngHeader = [137, 80, 78, 71, 13, 10, 26, 10];
    for (const file of [depth, wiggle, attribution]) {
        assert.deepEqual(Array.from(file.subarray(0, 8)), pngHeader);
        assert.equal(file.readUInt32BE(16), width);
        assert.equal(file.readUInt32BE(20), height);
    }
    assert.deepEqual(Array.from(depth.subarray(24, 26)), [16, 0]); // Gray samples.
    assert.deepEqual(Array.from(wiggle.subarray(24, 26)), [8, 6]); // RGBA frames.
    assert.deepEqual(Array.from(attribution.subarray(24, 26)), [16, 2]); // RGB source data.
    const pngChunks = file => {
        const chunks = new Map();
        for (let offset = 8; offset + 12 <= file.length;) {
            const length = file.readUInt32BE(offset);
            const type = file.toString("ascii", offset + 4, offset + 8);
            chunks.set(type, file.subarray(offset + 8, offset + 8 + length));
            offset += 12 + length;
        }
        return chunks;
    };
    const animation = pngChunks(wiggle).get("acTL");
    assert.equal(animation.readUInt32BE(0), 24);
    assert.equal(animation.readUInt32BE(4), 0);
    const metadata = pngChunks(attribution).get("iTXt").toString("utf8");
    const [keyword,,,,, json] = metadata.split("\0");
    assert.equal(keyword, "pancake-source-attribution");
    const sources = JSON.parse(json);
    assert.equal(sources.schema, "pancake-source-attribution-v1");
    assert.deepEqual(sources.frames, ["first.png", "middle.png", "last.png"]);
    assert.deepEqual(sources.crop, [0, 0, width, height]);
    assert.equal(sources.canvas_to_original.length, sources.frames.length);
    assert.equal(sources.weight, "parfait-normalized-u16");
});

test("aligned Parfait paints previews with a reserved WebGPU binding and rejects invalid dispatches", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu, "/fixtures/focus-far.png", {
        respond(path, response, data, contentType) {
            if (!path.endsWith("/worker.js")) return false;
            response.writeHead(200, { "Content-Type": contentType }).end(`
                const requestDevice = GPUAdapter.prototype.requestDevice;
                GPUAdapter.prototype.requestDevice = async function (descriptor) {
                    const device = await requestDevice.call(this, {
                        ...descriptor, requiredLimits: { ...descriptor.requiredLimits, maxStorageBuffersPerShaderStage: 8 },
                    });
                    // Model WebKit versions that dispatch uncapturederror without the handler attribute.
                    Object.defineProperty(device, "onuncapturederror", { set() {} });
                    return device;
                };
                const createLayout = GPUDevice.prototype.createBindGroupLayout;
                const forceError = new URL(location.href).searchParams.has("validation");
                GPUDevice.prototype.createBindGroupLayout = function (descriptor) {
                    const entries = descriptor.entries;
                    const storage = entries.filter(entry => ["storage", "read-only-storage"].includes(entry.buffer?.type));
                    if (forceError && storage.length >= 6) {
                        return createLayout.call(this, { ...descriptor, entries: [...entries, storage[0]] });
                    }
                    if (storage.length !== this.limits.maxStorageBuffersPerShaderStage) {
                        return createLayout.call(this, descriptor);
                    }
                    // Reserve one binding for the backend, as CubeCL's hardware budget does.
                    const reserved = { ...storage[0], binding: Math.max(...entries.map(entry => entry.binding)) + 1 };
                    return createLayout.call(this, { ...descriptor, entries: [...entries, reserved] });
                };
            ` + data.toString("utf8"));
            return true;
        },
    });
    const [previews, rejected] = await evaluate(`
        (async () => {
            const files = await Promise.all(["focus-far.png", "focus-near.png"].map(async name =>
                new File([await (await fetch("/fixtures/" + name)).blob()], name)));
            const colored = ({ bytes }) => bytes.some((value, index) => index % 4 !== 3 && value > 0);
            async function run(script) {
                const worker = new Worker(runtimeAsset(script), { type: "module" });
                try {
                    return await new Promise((resolve, reject) => {
                        let live = false;
                        worker.onmessage = ({ data }) => {
                            if (data.type === "ready") {
                                worker.postMessage({ type: "preview-viewport", viewport: [192, 128] });
                                worker.postMessage({ type: "stack", id: 1, settings: { method: "parfait", alignment: "auto" }, files });
                            } else if (data.type === "live-preview") {
                                live ||= colored(data);
                                worker.postMessage({ type: "live-preview-received", id: 1 });
                            } else if (data.type === "result") {
                                resolve({ live, finished: colored(data), inspection: data.geometry.inspectionBytes > 0 });
                            } else if (data.type === "stack-error") {
                                resolve({ error: data.message });
                            } else if (data.type === "unavailable") {
                                reject(new Error(data.message));
                            }
                        };
                        worker.onerror = ({ message }) => reject(new Error(message));
                    });
                } finally {
                    worker.terminate();
                }
            }
            return [await run("worker.js"), await run("worker.js?validation")];
        })()
    `);
    assert.match(rejected.error ?? JSON.stringify(rejected), /WebGPU rejected the stack/);
    assert.deepEqual(previews, { live: true, finished: true, inspection: true });
});

test("the Slint workspace imports, stacks, and exports on a hardware WebGPU adapter", { timeout: 120_000 }, async (t) => {
    const { profile, tools, page, evaluate, failures } = await openBrowser(t,
        "window.showOpenFilePicker = undefined; window.showSaveFilePicker = undefined;");
    const control = (id) => `document.querySelector(${JSON.stringify('[data-slint-id="' + id + '"]')})`;
    const click = async (id) => {
        const [x, y] = await evaluate(`
            until(() => ${control(id)}?.matches(":enabled")).then(() => {
                const rect = ${control(id)}.getBoundingClientRect();
                return [rect.x + rect.width / 2, rect.y + rect.height / 2];
            })
        `);
        await page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, button: "none" });
        await page("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
        await page("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
    };

    const adapter = await evaluate(`
        navigator.gpu.requestAdapter({ powerPreference: "high-performance" }).then(adapter =>
            adapter && { vendor: adapter.info.vendor, fallback: adapter.info.isFallbackAdapter })
    `);
    assert.ok(adapter && !adapter.fallback, "Chromium must expose hardware WebGPU");
    const chooser = tools.event("Page.fileChooserOpened");
    await page("Page.setInterceptFileChooserDialog", { enabled: true });
    await click("import.files");
    const { backendNodeId } = await chooser;
    await page("DOM.setFileInputFiles", {
        backendNodeId, files: ["focus-near.png", "focus-far.png"].map(name => resolve(workspace, "../assets/quickstart", name)),
    });
    await evaluate(`until(() => ${control("viewer")}?.getAttribute("aria-description") !== "No image displayed.")`);
    await click("stack.start");
    await evaluate(`until(() => ${control("stack.status")}?.textContent === "Stack complete")`);
    await click("export.start");
    const downloaded = tools.event("Browser.downloadProgress", event => event.state === "completed");
    await click("export.confirm");
    const { guid } = await downloaded;
    const image = tiff16Contents(await readFile(join(profile, guid)));
    assert.ok(image.width > 0 && image.height > 0);
    assert.ok(image.samples.some(sample => sample !== image.samples[0]));
    assert.deepEqual(failures, []);
});

test("the browser codec keeps native preview samples for an image wider than the preview limit", { timeout: 30_000 }, async (t) => {
    const { evaluate } = await openBrowser(t);
    const actual = await evaluate(`
        (async () => {
            const source = document.createElement("canvas");
            source.width = 2050;
            source.height = 2;
            const context = source.getContext("2d");
            context.fillStyle = "#0000ff";
            context.fillRect(0, 0, source.width, source.height);
            context.fillStyle = "#ff0000";
            for (let x = 0; x < source.width; x += 2) context.fillRect(x, 0, 1, source.height);
            const image = await new Promise(resolve => source.toBlob(resolve, "image/png"));
            const { default: init, preview_file } = await import(runtimeAsset("engine.js"));
            await init();
            const raster = await preview_file(new File([image], "striped.png"), false, 0, 0);
            const picture = await createImageBitmap(new Blob([raster.take_bytes()], { type: "image/png" }));
            raster.free();
            const preview = document.createElement("canvas").getContext("2d");
            preview.drawImage(picture, 0, 0);
            return [picture.width, picture.height, ...preview.getImageData(0, 0, 1, 1).data];
        })()
    `);
    assert.deepEqual(actual, [1025, 1, 255, 0, 0, 255]);
});

test("the Wiggle worker renders the native-sized crop independently of WebGPU", { timeout: 30_000 }, async (t) => {
    const { evaluate } = await openBrowser(t);
    const actual = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("wiggle-worker.js"), { type: "module" });
            try {
                const response = new Promise((resolve, reject) => {
                    worker.addEventListener("message", ({ data }) => resolve(data), { once: true });
                    worker.addEventListener("error", event => reject(new Error(event.message || "Wiggle worker did not load.")), { once: true });
                });
                const width = 2050;
                const height = 2;
                const geometry = JSON.stringify({ canvas: [2052, 4], crop: [1, 1, width, height], grid: [2, 1] });
                const colors = new Uint8Array(width * height * 4).fill(255);
                const samples = new Float32Array([0, 1]);
                worker.postMessage({ type: "render", id: 7, geometry, colors, samples, turn: 0, magnitude: 0, pivot: 0.5 },
                    [colors.buffer, samples.buffer]);
                const frame = await response;
                if (frame.type !== "result-effect") throw new Error(frame.message);
                return [frame.id, frame.width, frame.height, frame.bytes.length, frame.bytes.at(-1)];
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.deepEqual(actual, [7, 2050, 2, 16_400, 255]);
});


// Drive the same accessible actions exposed by the shared Slint tree.
const controls = `
    window.control = name => {
        const dynamic = /^(frame|source-list|result)[.]([0-9]+)([.].+)?$/.exec(name);
        if (!dynamic) return document.querySelector('[data-slint-id="' + name + '"]');
        const [, group, position, suffix] = dynamic;
        const row = [...document.querySelectorAll('[data-slint-id^="' + group + '."]')]
            .filter(item => item.dataset.slintId.split(".").length === 2)[Number(position)];
        return suffix && row ? document.querySelector('[data-slint-id="' + row.dataset.slintId + suffix + '"]') : row;
    };
    window.activate = async name => {
        try {
            await until(() => control(name)?.matches(":enabled"));
        } catch (error) {
            throw new Error("Could not activate " + name + ": " + error.message);
        }
        control(name).click();
    };
    window.setAlignment = async enabled => {
        await until(() => control("alignment")?.matches(":enabled"));
        if (control("alignment").checked !== enabled) await activate("alignment");
        await until(() => control("alignment")?.checked === enabled);
    };
    window.viewerDescription = () => control("viewer")?.getAttribute("aria-description") || "";
    window.viewerFit = () => viewerDescription().includes("Fit to window.");
    window.viewerZoom = () => Number(viewerDescription().match(/Zoom ([0-9]+) percent/)?.[1]);
    window.viewerCenter = () => viewerDescription().match(/Center column ([0-9]+), row ([0-9]+)/)?.slice(1);
    window.viewerHasImage = () => Boolean(control("viewer")) && viewerDescription() !== "No image displayed.";
    window.names = selector => [...document.querySelectorAll(selector)].map(node => node.getAttribute("aria-label"));
    window.frameNamed = name => [...document.querySelectorAll('[data-slint-id^="frame."]')]
        .find(node => [name, name + ", working"].includes(node.getAttribute("aria-label")));
    window.statusIs = value => until(() => control("stack.status")?.textContent === value);
    window.activateFile = async name => {
        await activate("file.menu");
        await activate(name);
    };
    window.loadFixtureFrames = async () => {
        const frames = await Promise.all(["focus-far.png", "focus-near.png"].map(async name => {
            const image = await fetch("/fixtures/" + name).then(response => response.blob());
            return new File([image], name, { type: image.type, lastModified: 0 });
        }));
        await until(() => !id("workspace").inert);
        dropFiles(frames);
        await until(() => control("frames.count")?.textContent === "2 frames");
    };
    window.dropFiles = files => {
        const dataTransfer = new DataTransfer();
        for (const file of files) dataTransfer.items.add(file);
        id("canvas").dispatchEvent(new DragEvent("drop", { bubbles: true, dataTransfer }));
    };
`;

test("the browser starts with a fresh runtime when an earlier release is cached", { timeout: 40_000 }, async t => {
    const { tools, page, origin, evaluate, failures } = await openBrowser(
        t, undefined, softwareWebGpu, "/fixtures/previous-browser.html",
    );
    assert.equal(await evaluate("window.previousRuntime"), true);
    const loaded = tools.event("Page.loadEventFired");
    await page("Page.navigate", { url: origin + "/" });
    await loaded;
    assert.equal(await evaluate("Boolean(window.previousRuntime)"), false, "Chromium reused the previous loader");
    await evaluate(controls);
    await evaluate(`until(() => !id("workspace").inert
        && control("sample.status")?.textContent === "No sample stacks are currently available.")`);
    assert.deepEqual(failures, []);
});

test("a stalled sample catalog leaves loading and can be retried", { timeout: 40_000 }, async t => {
    const { evaluate, failures } = await openFixture(t, `
        const fetchLocal = window.fetch.bind(window);
        window.catalogAttempts = 0;
        window.fetch = (input, options) => {
            if (new URL(input, location.href).hostname !== "pancake-demos.penukonda.me" || catalogAttempts++) {
                return fetchLocal(input, options);
            }
            return new Promise((_, reject) => {
                const signal = options?.signal;
                signal?.addEventListener("abort", () => reject(signal.reason), { once: true });
            });
        };
    `);
    await evaluate(`(async () => {
        await until(() => control("sample.status")?.textContent === "Could not load the sample stacks.");
        await activate("sample.retry");
        await until(() => control("sample.status")?.textContent === "No sample stacks are currently available.");
    })()`);
    assert.equal(await evaluate("catalogAttempts"), 2);
    assert.deepEqual(failures, []);
});

test("the browser's empty viewer offers every sample with a cover and opens ordered project tabs", { timeout: 50_000 }, async t => {
    const { evaluate, page, failures } = await openFixture(t, `
        const fetchLocal = window.fetch.bind(window);
        const canvas = new OffscreenCanvas(16, 16);
        canvas.getContext("2d").fillRect(0, 0, 16, 16);
        const sampleJpeg = canvas.convertToBlob({ type: "image/jpeg" });
        const titles = { fern: "Fern demo", moss: "Moss demo", broken: "Broken demo" };
        window.sampleRequests = [];
        window.fetch = async (input, options) => {
            const url = new URL(input, location.href);
            if (url.hostname !== "pancake-demos.penukonda.me") return fetchLocal(input, options);
            sampleRequests.push(url.pathname);
            const picture = await sampleJpeg;
            if (url.pathname.endsWith("/catalog.json")) {
                return Response.json({
                    schemaVersion: 1,
                    stacks: Object.entries(titles).map(([id, title]) => ({
                        id, title,
                        path: "stacks/" + id + "/r-0123456789abcdef/",
                        cover: "cover.jpg", width: 16, height: 16, downloadBytes: picture.size * 2,
                        frames: ["frames/002.jpg", "frames/001.jpg"],
                    })),
                });
            }
            if (url.pathname.includes("/broken/") && url.pathname.endsWith("/001.jpg")) {
                return new Response(null, { status: 404 });
            }
            return new Response(picture, { headers: { "Content-Type": "image/jpeg" } });
        };
    `);

    await evaluate(`(async () => {
        await until(() => ["fern", "moss", "broken"].every(id => control("sample.open." + id)));
        if (control("sample.picker") || control("sample.bundled")) {
            throw new Error("The empty viewer should show the online gallery directly.");
        }
        const viewer = control("viewer").getBoundingClientRect();
        const card = control("sample.open.fern");
        const bounds = card.getBoundingClientRect();
        if (bounds.width < 140 || bounds.height < 100 || bounds.left < viewer.left || bounds.right > viewer.right) {
            throw new Error("Sample cards should fit inside the viewer with room for their photos.");
        }
        if (!card.getAttribute("aria-description")?.includes("2 frames · 16 × 16")) {
            throw new Error("Sample cards should describe their frame count and resolution.");
        }
        if (sampleRequests.some(path => path.includes("/frames/"))) throw new Error("A bracket downloaded before selection.");
        if (sampleRequests.filter(path => path.endsWith("/cover.jpg")).length !== 3) {
            throw new Error("The gallery should load a cover for every stack.");
        }
    })()`);
    const { nodes } = await page("Accessibility.getFullAXTree");
    assert.ok(nodes.some(node => node.role?.value === "button" && node.name?.value === "Open Fern demo"
        && node.description?.value.includes("2 frames · 16 × 16")));

    await page("Emulation.setDeviceMetricsOverride", { width: 350, height: 700, deviceScaleFactor: 1, mobile: true });
    await evaluate(`(async () => {
        await until(() => control("viewer").getBoundingClientRect().width === 350
            && control("sample.next")?.matches(":enabled") && control("sample.open.moss"));
        control("sample.next").focus();
    })()`);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate(`until(() => control("sample.open.broken")?.getBoundingClientRect().bottom
        < control("viewer").getBoundingClientRect().bottom)`);
    await page("Emulation.clearDeviceMetricsOverride");
    await evaluate(`(async () => {
        await activate("sample.open.broken");
        await until(() => control("sample.status")?.textContent.includes("Could not download sample frame"));
        if (control("project.tab.2") || control("frames.count")?.textContent === "2 frames") {
            throw new Error("A failed download changed the project.");
        }
        control("sample.open.fern").focus();
    })()`);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate(`(async () => {
        await until(() => control("project.tab.1")?.getAttribute("aria-label") === "Fern demo");
        await until(() => control("frame.0") && control("frame.1"));
        if (!control("frame.0").getAttribute("aria-label").includes("002.jpg")
            || !control("frame.1").getAttribute("aria-label").includes("001.jpg")) {
            throw new Error("The demo did not preserve the catalog's frame order.");
        }
        await activateFile("import.samples");
        await until(() => control("sample.picker") && control("sample.open.moss"));
        await activate("sample.open.moss");
        await until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true"
            && control("project.tab.2")?.getAttribute("aria-label") === "Moss demo");
        if (control("project.tab.1").getAttribute("aria-label") !== "Fern demo") {
            throw new Error("Opening a second sample replaced the current project.");
        }
    })()`);
    assert.deepEqual(failures, []);
});

test("regional proof and saved A/B share an accessible stable viewport", { timeout: 75_000 }, async (t) => {
    const setup = `
        window.proofs = [];
        window.Worker = class extends Worker {
            constructor(...args) {
                super(...args);
                this.addEventListener("message", ({ data }) => {
                    if (data.type === "proof-ready") {
                        proofs.push([data.pair, data.previewWidth, data.previewHeight, data.bytes.length]);
                    }
                });
            }
        };
    `;
    const { evaluate, page, failures } = await openBrowser(t, setup, softwareWebGpu);
    await evaluate(controls);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await activate("proof.open");
            await until(() => control("proof.column"));
            for (const [field, value] of [["column","11"],["row","17"],["width","21"],["height","19"]]) {
                const input = control("proof." + field);
                input.value = value;
                input.dispatchEvent(new Event("input", { bubbles: true }));
            }
            await activate("proof.render");
            await until(() => control("proof.status")?.textContent === "21 × 19 px");
            await activate("proof.close");
            for (const index of [0, 1]) {
                await activate("stack.start");
                await until(() => control("result." + index));
            }
            await activate("proof.open");
            await activate("proof.compare");
            await until(() => control("proof.show_a")?.getAttribute("aria-pressed") === "true");
            control("proof.show_b").focus();
        })()
    `);
    const pose = await evaluate("viewerDescription()");
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => control("proof.show_b")?.getAttribute("aria-pressed") === "true")');
    assert.equal(await evaluate("viewerDescription()"), pose);
    assert.deepEqual(await evaluate("proofs"), [[false, 21, 19, 21 * 19 * 4], [true, 21, 19, 21 * 19 * 8]]);
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("proof.close"))');
    assert.deepEqual(failures, []);
});

// Hold worker replies to drive specific pause, preview, and publication transitions.
const workerFixture = `
    window.requests = [];
    window.Worker = class extends EventTarget {
        constructor() {
            super();
            window.reply = data => this.dispatchEvent(new MessageEvent("message", { data }));
            queueMicrotask(() => reply({ type: "ready", maxBufferBytes: 268435456 }));
        }
        postMessage(data) { requests.push(data); }
    };
`;

test("Results confirm and undo restoring settings and confirm deletion from the keyboard", { timeout: 55_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, workerFixture);
    await evaluate(controls);
    await evaluate(fixtures);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            window.firstResult = "result." + first;
            window.resultControl = name => document.querySelector('[data-slint-id="' + name + '"]');
            await complete(first);
            await activate("stack.method");
            await activate("method.exposure_fusion");
            const second = await stack();
            window.secondResult = "result." + second;
            await complete(second);
            if (control("project.variants")) throw new Error("The old Saved renders menu is still visible.");
            await until(() => resultControl(firstResult + ".restore")?.getAttribute("aria-label") === "Restore settings for " + resultControl(firstResult)?.getAttribute("aria-label"));
            for (const result of [firstResult, secondResult]) {
                for (const action of [".restore", ".export", ".delete"]) {
                    await until(() => resultControl(result + action));
                    const button = resultControl(result + action);
                    if (button.getBoundingClientRect().right > id("canvas").getBoundingClientRect().right) {
                        throw new Error(button.getAttribute("aria-label") + " is clipped out of the inspector.");
                    }
                }
            }
            resultControl(firstResult + ".restore").focus();
        })()
    `);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => control("dialog.restore_settings"))');
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => document.activeElement?.dataset.slintId === firstResult + ".restore")');
    assert.equal(await evaluate('control("stack.method").getAttribute("aria-valuetext")'), "Exposure fusion");
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('activate("dialog.restore_settings")');
    await evaluate(`until(() => control("stack.method")?.getAttribute("aria-valuetext") === "Parfait"
        && document.activeElement?.dataset.slintId === firstResult + ".restore")`);
    const primary = await evaluate('navigator.platform.startsWith("Mac") ? 4 : 2');
    await pressKey(page, "z", "KeyZ", 90, primary);
    await evaluate('until(() => control("stack.method")?.getAttribute("aria-valuetext") === "Exposure fusion")');
    assert.equal(await evaluate(`resultControl(firstResult + ".delete").closest('[data-slint-id$=".tab"]')?.dataset.slintId`),
        await evaluate('firstResult + ".tab"'));
    const firstName = await evaluate('resultControl(firstResult).getAttribute("aria-label")');
    await evaluate('resultControl(firstResult + ".delete").focus()');
    await pressKey(page, " ", "Space", 32);
    await evaluate(`until(() => control("confirmation.dialog")?.getAttribute("aria-label") === ${JSON.stringify(`Delete ${firstName}?`)})`);
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => resultControl(secondResult) && document.activeElement?.dataset.slintId === firstResult + ".delete")');
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('activate("dialog.delete_result")');
    await evaluate(`until(() => !resultControl(firstResult) &&
        resultControl(secondResult)?.getAttribute("aria-description")?.includes("Exposure fusion"))`);
    await evaluate('resultControl(secondResult + ".restore").click(); activate("dialog.restore_settings")');
    await evaluate('until(() => control("stack.method")?.getAttribute("aria-valuetext") === "Exposure fusion")');
    await evaluate('resultControl(secondResult + ".delete").click(); activate("dialog.delete_result")');
    await evaluate('until(() => !resultControl(secondResult) && document.activeElement?.dataset.slintId === "stack.start")');
    assert.deepEqual(failures, []);
});

test("A project opened without local pixels can restore and undo a past stack", { timeout: 45_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, workerFixture + `
        const frames = ["focus-near.png", "focus-far.png"].map(path => ({path, included: true}));
        const file = new File([JSON.stringify({
            format: "pancake-stack-project/1",
            name: "Travel bracket",
            recipe: {frames: [], settings: {method: "parfait"}},
            variants: [{
                name: "Exposure Fusion 1",
                recipe: {frames: frames.slice().reverse(), settings: {method: "exposure_fusion"}},
                geometry: null,
                backing: "render-unavailable-in-this-profile",
            }],
        })], "travel.pancake");
        const other = new File([JSON.stringify({
            format: "pancake-stack-project/1",
            name: "Other bracket",
            recipe: {frames, settings: {method: "parfait"}},
            variants: [],
        })], "other.pancake");
        const workfiles = [file, other];
        const clickInput = HTMLInputElement.prototype.click;
        HTMLInputElement.prototype.click = function () {
            if (!this.accept.split(",").includes(".pancake")) return clickInput.call(this);
            Object.defineProperty(this, "files", { value: [workfiles.shift()] });
            this.dispatchEvent(new Event("change"));
        };
    `);
    await evaluate(controls);
    await evaluate('activateFile("retouch.open")');
    await evaluate('until(() => control("results.count")?.textContent === "1" && control("result.0.restore")?.matches(":enabled"))');
    assert.equal(await evaluate('Boolean(control("project.variants") || control("result.0.export"))'), false);
    assert.equal(await evaluate('control("result.0.availability").textContent'), "Restore settings to render again");
    assert.equal(await evaluate('control("stack.method").getAttribute("aria-valuetext")'), "Parfait");
    await evaluate('activate("result.0.restore").then(() => activate("dialog.restore_settings"))');
    await evaluate('until(() => control("stack.method")?.getAttribute("aria-valuetext") === "Exposure fusion")');
    const primary = await evaluate('navigator.platform.startsWith("Mac") ? 4 : 2');
    await pressKey(page, "z", "KeyZ", 90, primary);
    await evaluate('until(() => control("stack.method")?.getAttribute("aria-valuetext") === "Parfait")');
    assert.equal(await evaluate('requests.some(request => request.type === "stack")'), false);
    await evaluate('activateFile("retouch.open")');
    await evaluate(`until(() => names('[data-slint-id^="project.tab."][aria-selected="true"]').includes("Other bracket"))`);
    const travel = await evaluate(`document.querySelector('[data-slint-id^="project.tab."][aria-label="Travel bracket"]')?.dataset.slintId`);
    assert.ok(travel, "another project should not replace a tab with uncached results");
    await evaluate(`activate(${JSON.stringify(travel)})`);
    await evaluate('activate("result.0.delete").then(() => activate("dialog.delete_result"))');
    await evaluate('until(() => !control("results.count") && document.activeElement?.dataset.slintId === "file.menu")');
    assert.deepEqual(failures, []);
});

const fixtures = `
    window.last = type => requests.findLast(request => request.type === type);
    window.geometry = { width: 192, height: 128, baseWidth: 192, baseHeight: 128, x: 0, y: 0 };
    window.pixels = async () => new Uint8Array(await fetch("./fixtures/focus-far.png").then(response => response.arrayBuffer()));
    window.samplePixels = async () => {
        const blob = new Blob([await pixels()], { type: "image/png" });
        const image = await createImageBitmap(blob);
        const canvas = Object.assign(document.createElement("canvas"), { width: image.width, height: image.height });
        const ctx = canvas.getContext("2d");
        ctx.drawImage(image, 0, 0);
        image.close();
        return { bytes: new Uint8Array(ctx.getImageData(0, 0, canvas.width, canvas.height).data.buffer),
            previewWidth: canvas.width, previewHeight: canvas.height };
    };
    window.stack = async () => {
        await activate("stack.start");
        return last("stack").id;
    };
    window.complete = async (id, extraGeometry = {}) => {
        reply({ type: "result", id, ...await samplePixels(), geometry: { ...geometry, depthBytes: 96, ...extraGeometry } });
        await until(() => ["Stack complete", "Result ready · preview held"].includes(control("stack.status")?.textContent));
    };
    window.renderOriginal = async request => {
        reply({ type: "preview", id: request.id, ...await samplePixels(), geometry });
    };
    window.retouchState = async (generation, revision, savePoint, dirty) => ({
        type: "retouch-state", document: generation, revision, savePoint, dirty, hasSelection: true,
        state: {
            captures: [], layers: [], versions: {},
            brush: { diameter: 30, hardness: 39321, opacity: 65535, flow: 65535, spacing: 8192, pressure_size: false },
            undo: true, redo: false, status: "Retouch revision",
            workspace_tool: "brush", workspace_view: "edited", mode: "pixels",
            sampling: false, selection: false, background_preview: false, layer_opacity: 65535,
            settings: { offset: [0, 0], radius: 4, tolerance: 65535, anchor_color: null, repeat: null,
                tone: { exposure: 0, contrast: 0, highlights: 0, shadows: 0, warmth: 0, tint: 0, saturation: 0 } },
        },
        bounds: [0, 0, 192, 128], ...await samplePixels(),
    });
    window.unsaved = () => {
        const event = new Event("beforeunload", { cancelable: true });
        dispatchEvent(event);
        return event.defaultPrevented;
    };
    window.startExport = async () => {
        await activate("export.start");
        await activate("export.confirm");
        await until(() => last("export"));
    };
`;

async function openFixture(t, setup = "") {
    const browser = await openBrowser(t, workerFixture + setup);
    await browser.evaluate(controls + fixtures);
    return browser;
}

// Long enough to move past the first thumbnail decode band at the test window size.
const longFilmstrip = `
    window.loadLongFilmstrip = async () => {
        const source = await pixels();
        dropFiles(Array.from({ length: 40 }, (_, i) => new File([source], "frame-" + i + ".png")));
        await until(() => control("frames.count")?.textContent === "40 frames");
    };
    window.tileLeft = index => frameNamed("frame-" + index + ".png")?.getBoundingClientRect().left;
`;

test("a scrolled source rail keeps its position through Retouch and About", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate(longFilmstrip);
    const [left, x, y] = await evaluate(`
        (async () => {
            await loadLongFilmstrip();
            await complete(await stack());
            const { left, top } = frameNamed("frame-0.png").getBoundingClientRect();
            return [tileLeft(10), left + 40, top + 30];
        })()
    `);
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await page("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 1090, deltaY: 0 });
    const scrolled = await evaluate(`until(() => Math.abs(tileLeft(10) - (${left} - 1090)) < 1).then(() => tileLeft(10))`);
    for (const [open, close, otherView] of [
        ["mode.retouch", "mode.retouch", "retouch.toolbar"], ["about.open", "dialog.close", "about.window"],
    ]) {
        await evaluate(`
            (async () => {
                await activate(${JSON.stringify(open)});
                await until(() => control(${JSON.stringify(otherView)}) && !control("frames"));
                await activate(${JSON.stringify(close)});
                await until(() => control("frames"));
            })()
        `);
        assert.ok(Math.abs(await evaluate("tileLeft(10)") - scrolled) < 1,
            `returning from ${otherView} keeps the scrolled tiles in place`);
    }
    assert.deepEqual(failures, []);
});

test("live follow requests thumbnails beyond the visible browser rail", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    await evaluate(longFilmstrip);
    assert.ok(await evaluate(`
        (async () => {
            await loadLongFilmstrip();
            const deliver = ({ id }) => {
                reply({ type: "thumbnail", id, geometry: { width: 1, height: 1, baseWidth: 1, baseHeight: 1, x: 0, y: 0 },
                    previewWidth: 1, previewHeight: 1, bytes: new Uint8Array([64, 220, 90, 255]) });
            };
            requests.filter(request => request.type === "thumbnail").forEach(deliver);
            const originalLeft = tileLeft(0);
            const visibleRight = control("frames").getBoundingClientRect().right;
            const generation = await stack();
            const before = requests.length;
            reply({ type: "job-state", id: generation, snapshot: {
                status: "Blending frame 33 of 40", completed: 32, total: 40, frame: 32, can_cancel: true,
            } });
            await statusIs("Blending frame 33 of 40");
            const needed = requests.slice(before).filter(request => request.type === "thumbnail");
            if (!needed.some(({ file }) => file.name === "frame-32.png")) return false;
            needed.forEach(deliver);
            await until(() => tileLeft(32) + 80 < visibleRight);
            await activate("stack.stop");
            reply({ type: "cancelled", id: generation });
            await statusIs("Stack cancelled");
            if (tileLeft(0) !== originalLeft) throw new Error("Stop must reveal the restored source.");
            return true;
        })()
    `), "the working frame loads and scrolls into view without user input");
    assert.deepEqual(failures, []);
});

test("browser files follow native capture order and retain different files with the same name", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate(`
        (async () => {
            const data = await pixels();
            dropFiles(["DSC_0001.png", "DSC_9998.png", "DSC_9999.png", "DSC_0002.png"]
                .map(name => new File([data], name)));
            await until(() => control("frames.count")?.textContent === "4 frames");
        })()
    `);
    const frames = () => evaluate('names(\'[data-slint-id^="frame."]\')');
    assert.deepEqual(await frames(), ["DSC_9998.png", "DSC_9999.png", "DSC_0001.png", "DSC_0002.png"]);
    await evaluate(`
        (async () => {
            dropFiles([new File([await pixels()], "DSC_9998.png")]);
            await until(() => control("frames.count")?.textContent === "5 frames");
        })()
    `);
    assert.deepEqual(await frames(), ["DSC_0001.png", "DSC_0002.png", "DSC_9998.png", "DSC_9998.png", "DSC_9999.png"]);
    await evaluate('activate("layout.sidebar").then(() => until(() => control("source-list.2")))');
    assert.equal(await evaluate(`(() => {
        const include = [...document.querySelectorAll('input[type="checkbox"]')]
            .find(box => box.getAttribute("aria-label") === "Include DSC_9998.png");
        return !!include && !include.closest('[role="button"]');
    })()`), true, "a source button and its Include checkbox are independent controls");
    const { nodes } = await page("Accessibility.getFullAXTree");
    assert.ok(nodes.some(node => node.role?.value === "checkbox" && node.name?.value === "Include DSC_9998.png"));
    await evaluate('control("source-list.2").focus()');
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate(`
        (async () => {
            await until(() => control("source-list.2")?.getAttribute("aria-pressed") === "true");
            await activate("frames.remove_selected");
            await until(() => control("frames.count")?.textContent === "4 frames");
        })()
    `);
    assert.deepEqual(await frames(), ["DSC_9998.png", "DSC_9999.png", "DSC_0001.png", "DSC_0002.png"]);
    assert.deepEqual(failures, []);
});

test("dropping one folder skips subfolders without opening a picker", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, profile, failures } = await openFixture(t, `
        window.showDirectoryPicker = () => { throw new Error("The directory picker ran during a drop."); };
    `);
    const folder = join(profile, "take");
    const nested = join(folder, "nested");
    await mkdir(nested, { recursive: true });
    const image = await readFile(join(fixtureFrames, "focus-far.png"));
    await Promise.all([
        writeFile(join(folder, "photo-0001.png"), image),
        writeFile(join(folder, "photo-0003.png"), image),
        writeFile(join(nested, "photo-0002.png"), image),
        writeFile(join(folder, ".excluded.png"), image),
        writeFile(join(folder, "notes.txt"), "notes"),
    ]);
    const position = await evaluate(`(() => {
        const box = id("canvas").getBoundingClientRect();
        return { x: box.width / 3, y: 140 };
    })()`);
    for (const type of ["dragEnter", "dragOver", "drop"]) {
        await page("Input.dispatchDragEvent", { ...position, type, data: { items: [], files: [folder], dragOperationsMask: 1 } });
    }
    await evaluate('until(() => control("frames.count")?.textContent === "2 frames")');
    assert.deepEqual(await evaluate('names(\'[data-slint-id^="frame."]\')'), ["photo-0001.png", "photo-0003.png"]);
    assert.match(await evaluate('control("import.status")?.textContent || ""'), /subfolder skipped/);
    assert.deepEqual(failures, []);
});

test("source membership and bulk edits stay clear and usable in a narrow window", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate('loadFixtureFrames()');
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 640, deviceScaleFactor: 1, mobile: true });
    await evaluate(`
        (async () => {
            await until(() => id("canvas").getBoundingClientRect().width === 390);
            await activate("layout.sidebar");
            await activate("frames.include.0");
            await until(() => control("frames.count")?.textContent === "1 of 2 included");
            const panel = control("frames.include.1").closest('[aria-label="Source files"]');
            if (!panel || panel.getBoundingClientRect().width < 360) throw new Error("Source files did not get a full-width pane.");
            control("frames.close").focus();
        })()
    `);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => document.activeElement?.dataset.slintId === "layout.sidebar" && control("stack.admission"))');
    assert.match(await evaluate('control("stack.admission").textContent'), /Include at least two/);
    assert.equal(await evaluate('control("stack.start").disabled'), true);
    assert.deepEqual(await evaluate('names(\'[data-slint-id^="frame."]\')'), ["focus-far.png, excluded", "focus-near.png"]);
    await evaluate(`
        (async () => {
            await activate("layout.sidebar");
            await activate("frames.select_all");
            await activate("frames.exclude_selected");
            await until(() => control("frames.count")?.textContent === "0 of 2 included");
            control("frames.include_selected").focus();
        })()
    `);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate(`
        (async () => {
            await until(() => control("frames.count")?.textContent === "2 frames");
            await activate("source-list.1");
            await until(() => control("frames.move_first")?.matches(":enabled"));
            control("frames.move_first").focus();
        })()
    `);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => names(\'[data-slint-id^="frame."]\').join(",") === "focus-near.png,focus-far.png")');
    assert.equal(await evaluate('control("source-list.0").getAttribute("aria-pressed")'), "true");
    assert.deepEqual(failures, []);
});

test("an empty folder explains why nothing was added", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, profile, failures } = await openFixture(t);
    await evaluate('loadFixtureFrames()');
    const folder = join(profile, "empty");
    await mkdir(folder);
    for (const type of ["dragEnter", "dragOver", "drop"]) {
        await page("Input.dispatchDragEvent", { x: 280, y: 140, type, data: { items: [], files: [folder], dragOperationsMask: 1 } });
    }
    await evaluate('until(() => control("dialog.error")?.textContent.includes("No supported source images"))');
    assert.equal(await evaluate('control("frames.count").textContent'), "2 frames");
    assert.deepEqual(failures, []);
});

test("folder import skips a confirmed renamed output after a browser restart", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, tools, profile, failures } = await openFixture(t, `
        window.showSaveFilePicker = async () => ({
            name: "my edit.tif",
            createWritable: async () => ({
                write: async bytes => { window.writtenImage = bytes; },
                close: async () => {},
            }),
        });
    `);
    const output = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await activate("export.start");
            await until(() => control("export.name"));
            const name = control("export.name");
            name.value = "my edit";
            name.dispatchEvent(new Event("input", { bubbles: true }));
            await activate("export.confirm");
            await until(() => last("export"));
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1, 2, 3, 4]) });
            await until(() => control("export.status")?.textContent.includes("my edit.tif"));
            return Array.from(new Uint8Array(await writtenImage.arrayBuffer()));
        })()
    `);
    const folder = join(profile, "reopen");
    const copy = join(folder, "renamed edit.tif");
    await mkdir(folder);
    await Promise.all([
        writeFile(copy, Buffer.from(output)),
        writeFile(join(folder, "original1.png"), await readFile(join(fixtureFrames, "focus-near.png"))),
        writeFile(join(folder, "original2.png"), await readFile(join(fixtureFrames, "focus-far.png"))),
    ]);
    const loaded = tools.event("Page.loadEventFired");
    await page("Page.reload");
    await loaded;
    await evaluate(controls + fixtures);
    await evaluate('activate("project.new")');
    const dropPath = async (selection) => {
        for (const type of ["dragEnter", "dragOver", "drop"]) {
            await page("Input.dispatchDragEvent", { x: 280, y: 140, type, data: { items: [], files: [selection], dragOperationsMask: 1 } });
        }
    };
    const frameNames = () => evaluate('names(\'[data-slint-id^="frame."]\')');
    await dropPath(folder);
    await evaluate('until(() => control("import.status")?.textContent.includes("Skipped one previous export"))');
    // Directory enumeration can return the two originals in either order.
    const originals = await frameNames();
    assert.deepEqual(originals.toSorted(), ["original1.png", "original2.png"]);
    await dropPath(copy);
    await evaluate('until(() => control("frames.count")?.textContent === "3 frames")');
    assert.deepEqual(await frameNames(), [...originals, "renamed edit.tif"]);
    assert.deepEqual(failures, []);
});

test("keyboard commands edit settings and focus returns from Slint pages and popups", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t, `
        const setItem = Storage.prototype.setItem;
        Storage.prototype.setItem = function (name, value) {
            if (window.denyPreference && name === "pancake-accent") throw new Error("Profile write denied.");
            setItem.call(this, name, value);
        };
    `);
    const key = async (name, code, keyCode) => {
        const event = { key: name, code, windowsVirtualKeyCode: keyCode };
        await page("Input.dispatchKeyEvent", { type: "keyDown", text: name === "Enter" ? "\r" : "", ...event });
        await page("Input.dispatchKeyEvent", { type: "keyUp", ...event });
    };
    await evaluate('until(() => control("settings.open")).then(() => control("settings.open").focus())');
    await key("Enter", "Enter", 13);
    await evaluate('until(() => control("settings.theme"))');
    await evaluate('control("settings.theme").focus()');
    await key("ArrowDown", "ArrowDown", 40);
    await evaluate('until(() => document.querySelector(\'[aria-modal="true"] [role="radio"]\'))');
    await key("Escape", "Escape", 27);
    await evaluate('until(() => control("settings.theme"))');
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "settings.theme");
    await evaluate(`
        window.denyPreference = true;
        const input = control("settings.accent");
        input.value = "#123456";
        input.dispatchEvent(new Event("input", { bubbles: true }));
        control("settings.accent.apply").click();
        until(() => control("settings.accent").value === "#ffffff");
    `);
    assert.equal(await evaluate('localStorage.getItem("pancake-accent")'), null);
    await key("Escape", "Escape", 27);
    await key("Escape", "Escape", 27);
    await evaluate('until(() => control("settings.open"))');
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "settings.open");
    assert.deepEqual(failures, []);
});

for (const [platform, primary] of [["Linux x86_64", 2], ["MacIntel", 4]]) {
    test(`the project close shortcut acts on the selected Pancake tab on ${platform}`, { timeout: 40_000 }, async (t) => {
        const { evaluate, page, failures } = await openFixture(t, `
            Object.defineProperty(navigator, "platform", { value: ${JSON.stringify(platform)} });
        `);
        const selected = id => evaluate(`until(() => control("project.tab.${id}")?.getAttribute("aria-selected") === "true")`);
        await selected(1);
        await evaluate('activate("project.new")');
        await selected(2);
        await pressKey(page, "W", "KeyW", 87, primary | 8);
        await selected(2);
        await pressKey(page, "w", "KeyW", 87, primary);
        await selected(1);
        assert.equal(await evaluate('Boolean(control("project.tab.2"))'), false);
        await evaluate('activate("file.menu")');
        await evaluate('until(() => control("project.close")?.getAttribute("aria-label") === "Close project tab")');
        assert.equal(await evaluate('Boolean(control("window.close"))'), false);
        await evaluate('activate("project.close")');
        await selected(3);
        assert.equal(await evaluate('Boolean(control("project.tab.1"))'), false);
        assert.deepEqual(failures, []);
    });

    test(`the Preferences shortcut returns to the previous screen on ${platform}`, { timeout: 40_000 }, async (t) => {
        const { evaluate, page, failures } = await openFixture(t, `
            Object.defineProperty(navigator, "platform", { value: ${JSON.stringify(platform)} });
        `);
        const press = async (key, code, windowsVirtualKeyCode, modifiers = 0, autoRepeat = false) => {
            const event = { key, code, windowsVirtualKeyCode, modifiers };
            await page("Input.dispatchKeyEvent", { type: "keyDown", autoRepeat, ...event });
            await page("Input.dispatchKeyEvent", { type: "keyUp", ...event });
        };
        const comma = (modifiers) => press(",", "Comma", 188, modifiers);
        const escape = (autoRepeat) => press("Escape", "Escape", 27, 0, autoRepeat);

        await evaluate(`
            (async () => {
                await activate("about.open");
                await until(() => control("about.window"));
                control("dialog.close").focus();
            })()
        `);
        await comma(0);
        await comma(primary | 1);
        assert.ok(await evaluate('control("about.window") && !control("settings.theme")'));
        await comma(primary);
        await evaluate('until(() => control("settings.theme"))');
        await comma(primary);
        await escape(true);
        assert.ok(await evaluate('control("settings.theme") && !control("about.window")'));

        await escape();
        await evaluate('until(() => control("about.window"))');
        assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "dialog.close");
        assert.equal(await evaluate('!!control("settings.theme")'), false);
        assert.deepEqual(failures, []);
    });
}

async function pressKey(page, key, code, windowsVirtualKeyCode, modifiers = 0) {
    const event = { key, code, windowsVirtualKeyCode, modifiers };
    await page("Input.dispatchKeyEvent", { type: "keyDown", text: key === "Enter" ? "\r" : "", ...event });
    await page("Input.dispatchKeyEvent", { type: "keyUp", ...event });
}

test("workspace transition confirmations cover the app and safely dismiss in Chromium", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 350, height: 780, deviceScaleFactor: 1, mobile: true });
    await evaluate(`(async () => {
        await loadFixtureFrames();
        await complete(await stack());
        await until(() => id("canvas").width === 350 && control("export.start")?.matches(":enabled"));
    })()`);
    const bounds = name => evaluate(`control(${JSON.stringify(name)}).getBoundingClientRect().toJSON()`);
    const click = async (x, y) => {
        for (const type of ["mousePressed", "mouseReleased"]) {
            await page("Input.dispatchMouseEvent", { type, button: "left", clickCount: 1, x, y });
        }
    };
    const activeTab = () => evaluate('document.querySelector(\'[role="tab"][aria-selected="true"]\').dataset.slintId');
    const tab = await activeTab();
    const close = tab.replace(".tab.", ".close.");
    const openClosePrompt = async () => {
        await evaluate(`control(${JSON.stringify(close)}).focus()`);
        await pressKey(page, "Enter", "Enter", 13);
        await evaluate('until(() => control("dialog.cancel"))');
    };
    const verifyPreserved = async () => {
        await evaluate('until(() => !control("dialog.cancel") && control("frames.count")?.textContent === "2 frames")');
        assert.equal(await activeTab(), tab);
        assert.equal(await evaluate('unsaved() && !control("settings.theme")'), true);
    };

    await openClosePrompt();
    const { nodes } = await page("Accessibility.getFullAXTree");
    assert.ok(nodes.some(node => node.role?.value === "dialog" && node.name?.value === "Close this project tab?"
        && node.properties?.some(property => property.name === "modal" && property.value.value)),
        "the close confirmation is exposed as a named modal dialog");
    assert.equal(await evaluate('Boolean(control("settings.open"))'), false);
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "dialog.cancel");
    const card = await bounds("confirmation.dialog");
    assert.ok(card.left > 0 && card.top > 0 && card.right < 350 && card.bottom < 780);
    assert.ok(Math.abs(card.left + card.right - 350) <= 1 && Math.abs(card.top + card.bottom - 780) <= 1);
    for (const id of ["dialog.cancel", "export.before-transition", "retouch.save-only", "dialog.discard_close"]) {
        const action = await bounds(id);
        assert.ok(card.left <= action.left && action.right <= card.right, `${id} fits inside the compact dialog`);
    }
    await click(card.left + 6, card.top + 6);
    assert.equal(await evaluate('Boolean(control("dialog.cancel"))'), true, "clicking inside keeps the dialog open");
    await evaluate('control("dialog.cancel").focus()');
    await pressKey(page, "Tab", "Tab", 9, 8);
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "retouch.save-only");
    await pressKey(page, "Escape", "Escape", 27);
    await verifyPreserved();
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), close);

    const settings = await bounds("settings.open");
    await openClosePrompt();
    assert.equal(await evaluate(`(() => {
        let read = false;
        const drop = new Event("drop", { bubbles: true, cancelable: true });
        Object.defineProperty(drop, "dataTransfer", { value: {
            types: ["Files"], files: [], get items() { read = true; return []; },
        } });
        id("canvas").dispatchEvent(drop);
        return read;
    })()`), false, "the app does not read a file drop through the modal");
    await click(settings.left + settings.width / 2, settings.top + settings.height / 2);
    await verifyPreserved();
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), close);

    await openClosePrompt();
    await page("Emulation.setDeviceMetricsOverride", { width: 550, height: 820, deviceScaleFactor: 1, mobile: true });
    await evaluate(`until(() => {
        const { left, right, top, bottom } = control("confirmation.dialog").getBoundingClientRect();
        return Math.abs(left + right - 550) <= 1 && Math.abs(top + bottom - 820) <= 1;
    })`);
    await evaluate('activate("dialog.cancel")');
    await verifyPreserved();
    assert.deepEqual(failures, []);
});

test("File opens an anchored menu that closes with File, an outside click, or Escape", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    const bounds = name => evaluate(`control(${JSON.stringify(name)})?.getBoundingClientRect().toJSON()`);
    const click = async (x, y) => {
        for (const type of ["mousePressed", "mouseReleased"]) {
            await page("Input.dispatchMouseEvent", { type, button: "left", clickCount: 1, x, y });
        }
    };
    const closed = () => evaluate('until(() => control("viewer") && !control("workspace.new"))');
    await evaluate('until(() => control("viewer")?.getBoundingClientRect().width > 800)');
    const [file, files, folder, viewer] = await evaluate(`
        ["file.menu", "import.files", "toolbar.import.folder", "viewer"].map(
            name => control(name).getBoundingClientRect().toJSON()
        )
    `);
    assert.equal(await evaluate('Boolean(control("workspace.new"))'), false);
    assert.equal(await evaluate('Boolean(control("retouch.open"))'), false);
    assert.ok(folder.left >= files.right && Math.abs(folder.top - files.top) < 1,
        `Open folder must sit next to Open files: ${JSON.stringify({ files, folder })}`);
    const clickFile = () => click(file.left + file.width / 2, file.top + file.height / 2);
    const open = async () => {
        await clickFile();
        await evaluate('until(() => control("workspace.new"))');
    };

    await open();
    const first = await bounds("workspace.new");
    assert.ok(first.left >= file.left && first.left < file.right);
    assert.ok(first.top >= file.bottom && first.top - file.bottom < 12);
    assert.ok(first.bottom <= (await bounds("file.import.files")).top);
    assert.ok(await evaluate('control("retouch.open") && control("project.save").disabled'));
    assert.equal(await evaluate('Boolean(control("recent.empty"))'), false);
    const recent = await bounds("recent.open");
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", x: recent.left + recent.width / 2, y: recent.top + recent.height / 2 });
    await evaluate('until(() => control("recent.empty")?.disabled)');
    assert.ok((await bounds("recent.empty")).left >= recent.right);
    await pressKey(page, "Escape", "Escape", 27);
    await closed();

    await open();
    await clickFile();
    await closed();
    await open();
    await click(viewer.left + viewer.width / 2, viewer.top + viewer.height / 2);
    await closed();
    assert.deepEqual(await bounds("viewer"), viewer);

    await open();
    for (let i = 0; i < 5; i++) await pressKey(page, "ArrowDown", "ArrowDown", 40);
    await pressKey(page, "ArrowRight", "ArrowRight", 39);
    await evaluate('until(() => control("recent.empty")?.disabled)');
    await pressKey(page, "Escape", "Escape", 27);
    await closed();
    assert.deepEqual(failures, []);
});

test("Question mark jumps to keyboard shortcuts and Escape restores the previous screen", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 640, deviceScaleFactor: 1, mobile: true });
    await evaluate('until(() => id("canvas").getBoundingClientRect().width === 390)');
    await evaluate(`
        (async () => {
            await activate("about.open");
            await until(() => control("about.window"));
            control("dialog.close").focus();
        })()
    `);
    const referenceVisible = () => evaluate(`until(() => {
        const last = control("settings.shortcut.zoom-out");
        return last && last.getBoundingClientRect().bottom < control("dialog.close").getBoundingClientRect().top;
    })`);
    await pressKey(page, "?", "Slash", 191, 8);
    await referenceVisible();
    assert.equal(await evaluate('control("settings.shortcut.open-shortcut-help.keys").textContent'), "?");

    await pressKey(page, "PageUp", "PageUp", 33);
    await evaluate(`until(() => control("settings.theme")?.getBoundingClientRect().top > 0
        && !control("settings.shortcut.zoom-out"))`);
    await evaluate('control("settings.theme").focus()');
    await pressKey(page, "?", "Slash", 191);
    await referenceVisible();
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => control("about.window"))');
    assert.equal(await evaluate('document.activeElement?.dataset.slintId'), "dialog.close");

    const primary = await evaluate('navigator.platform.startsWith("Mac") ? 4 : 2');
    await pressKey(page, ",", "Comma", 188, primary);
    await evaluate('until(() => control("settings.theme"))');
    assert.equal(await evaluate('!!control("settings.shortcut.zoom-out")'), false);
    await evaluate('control("settings.accent").focus()');
    assert.equal(await evaluate(`control("settings.accent").dispatchEvent(new KeyboardEvent("keydown", {
        key: "?", code: "Slash", shiftKey: true, bubbles: true, cancelable: true
    }))`), true, "the focused editor keeps the question mark");
    assert.deepEqual(failures, []);
});

test("workspace shortcuts open photos, start an eligible stack, and open export options", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t, `
        window.showOpenFilePicker = async () => {
            window.pickerCalls = (window.pickerCalls || 0) + 1;
            const data = await pixels();
            return ["near.png", "far.png"].map(name => ({ getFile: async () => new File([data], name) }));
        };
    `);
    const primary = await evaluate('navigator.platform.startsWith("Mac") ? 4 : 2');
    const start = () => pressKey(page, "Enter", "Enter", 13, primary);
    const exportOptions = () => pressKey(page, "E", "KeyE", 69, primary | 8);
    await evaluate('until(() => control("stack.start"))');
    await start();
    await exportOptions();
    assert.equal(await evaluate('!last("stack") && !control("export.confirm")'), true);

    await pressKey(page, "o", "KeyO", 79, primary);
    await evaluate('until(() => control("frames.count")?.textContent === "2 frames")');
    await evaluate(`
        (async () => {
            await activate("advanced");
            await until(() => control("kernel-size"));
            control("kernel-size").focus();
        })()
    `);
    await start();
    assert.equal(await evaluate('!!last("stack")'), false, "the focused editor handles its own keys");
    await evaluate('control("kernel-size").blur()');
    await start();
    await evaluate('statusIs("Preparing stack…")');
    await start();
    assert.equal(await evaluate('requests.filter(command => command.type === "stack").length'), 1);
    assert.equal(await evaluate("pickerCalls"), 1);

    await evaluate('complete(last("stack").id)');
    await exportOptions();
    await evaluate('until(() => control("export.confirm"))');
    assert.equal(await evaluate('!!last("export")'), false, "export still requires confirmation");
    assert.deepEqual(failures, []);
});

test("advanced slabbing settings reach the browser worker only when enabled", { timeout: 60_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, `
        window.stackSettings = [];
        window.slabSteps = new Set();
        window.Worker = class extends Worker {
            constructor(...args) {
                super(...args);
                this.addEventListener("message", ({ data }) => {
                    if (data.type === "job-state" && data.snapshot.slab) {
                        slabSteps.add(data.snapshot.slab.join("/"));
                    }
                });
            }
            postMessage(data, ...args) {
                if (data.type === "stack") stackSettings.push([data.settings.slab_size, data.settings.slab_overlap]);
                super.postMessage(data, ...args);
            }
        };
    `, softwareWebGpu);
    await page("Emulation.setDeviceMetricsOverride", { width: 1170, height: 1000, deviceScaleFactor: 1, mobile: false });
    await evaluate(controls);
    await evaluate(`
        (async () => {
            const image = await fetch("./fixtures/focus-far.png").then(response => response.blob());
            dropFiles(["near.png", "middle.png", "far.png"].map(name => new File([image], name, { type: "image/png" })));
            await until(() => control("frames.count")?.textContent === "3 frames");
        })()
    `);
    assert.equal(await evaluate('!!control("slab-enabled")'), false);
    await evaluate('activate("advanced")');
    await evaluate('until(() => control("slab-enabled"))');
    assert.equal(await evaluate('control("slab-enabled").checked'), false);
    assert.equal(await evaluate('!!control("slab-size") || !!control("slab-overlap")'), false);
    await evaluate('activate("stack.start").then(() => statusIs("Stack complete"))');
    assert.deepEqual(await evaluate("stackSettings"), [[0, 0]]);
    assert.equal(await evaluate("slabSteps.size"), 0);

    await evaluate(`
        (async () => {
            await activate("slab-enabled");
            await until(() => control("slab-size") && control("slab-overlap"));
            for (const [name, value] of [["slab-size", "2"], ["slab-overlap", "1"]]) {
                const input = control(name);
                input.value = value;
                input.dispatchEvent(new Event("input", { bubbles: true }));
            }
            await activate("advanced");
            await until(() => !control("slab-size"));
            await activate("stack.start");
            await until(() => control("results.count")?.textContent === "2");
        })()
    `);
    assert.deepEqual(await evaluate("stackSettings"), [[0, 0], [2, 1]]);
    assert.deepEqual(await evaluate("[...slabSteps]"), ["1/2", "2/2"]);
    assert.ok(await evaluate('control("mode.inspect-source")?.matches(":enabled")'),
        "the finished multi-slab result has original-frame attribution");
    assert.deepEqual(failures, []);
});

test("focused image viewer shortcuts restore fit and actual pixels", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate('(async () => { await loadFixtureFrames(); await complete(await stack()); })()');
    const { nodes } = await page("Accessibility.getFullAXTree");
    assert.ok(nodes.some(node => node.role?.value === "button" && node.name?.value === "Actual pixels (1:1)"));

    const [x, y] = await evaluate(`(() => {
        const { x, y, width, height } = control("viewer").getBoundingClientRect();
        return [x + width / 2, y + height / 2];
    })()`);
    await page("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, x, y });
    await page("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, x, y });

    const zoom = () => pressKey(page, "+", "Equal", 187, 8);
    await zoom();
    await evaluate('until(() => viewerZoom() > 100)');
    await pressKey(page, "1", "Digit1", 49);
    await evaluate('until(() => viewerZoom() === 100)');
    await zoom();
    await evaluate('until(() => !viewerFit())');
    await pressKey(page, "0", "Digit0", 48);
    await evaluate('until(() => viewerFit())');
    assert.deepEqual(failures, []);
});

test("rapid viewer arrow keys keep the last decoded source until the latest arrives", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    const [x, y] = await evaluate(`
        (async () => {
            const data = await pixels();
            dropFiles(["frame-a.png", "frame-b.png", "frame-c.png"].map(name => new File([data], name)));
            await until(() => control("frames.count")?.textContent === "3 frames");
            await renderOriginal(last("preview"));
            await until(() => viewerHasImage());
            const rect = control("viewer").getBoundingClientRect();
            return [rect.x + rect.width / 2, rect.y + rect.height / 2];
        })()
    `);
    await page("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", clickCount: 1, x, y });
    await page("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, x, y });
    await pressKey(page, "ArrowRight", "ArrowRight", 39);
    await evaluate(`until(() => last("preview").file.name === "frame-b.png").then(() => window.earlierSource = last("preview"))`);
    await evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`);
    assert.equal(await evaluate('viewerHasImage()'), true);
    assert.equal(await evaluate('control("viewer.live-caption").textContent'), "Source · frame-a.png");
    await pressKey(page, "ArrowRight", "ArrowRight", 39);
    await evaluate(`until(() => last("preview").file.name === "frame-c.png")`);
    await evaluate(`renderOriginal(earlierSource)`);
    assert.ok(await evaluate('viewerDescription().includes("Source frame 1.")'));
    await evaluate(`renderOriginal(last("preview")).then(() => until(() => viewerDescription().includes("Source frame 3.")))`);
    assert.equal(await evaluate('control("viewer.live-caption").textContent'), "Source · frame-c.png");
    assert.deepEqual(failures, []);
});

test("Preferences lists read-only shortcuts and scrolls them on a compact screen", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 640, deviceScaleFactor: 1, mobile: true });
    await evaluate('until(() => id("canvas").getBoundingClientRect().width === 390)');
    await evaluate('activate("settings.open")');
    await evaluate('until(() => control("settings.theme"))');
    assert.ok(await evaluate('control("settings.shortcuts")'), "Preferences exposes the shortcut section");
    assert.equal(await evaluate('control("settings.shortcut.open-images").textContent'), "Open files");
    assert.equal(await evaluate('control("settings.shortcut.open-images.keys").textContent'),
        await evaluate('navigator.platform.startsWith("Mac") ? "Cmd+O" : "Ctrl+O"'));
    const themeTop = await evaluate('control("settings.theme").getBoundingClientRect().top');
    await evaluate('control("settings.theme").focus()');
    await pressKey(page, "PageDown", "PageDown", 34);
    await evaluate(`until(() => {
        const last = control("settings.shortcut.zoom-out");
        return last && last.getBoundingClientRect().bottom < control("dialog.close").getBoundingClientRect().top;
    })`);
    assert.equal(await evaluate('control("settings.shortcut.zoom-out").matches("input, button, [tabindex]")'), false);
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", x: 170, y: 480 });
    await page("Input.dispatchMouseEvent", { type: "mouseWheel", deltaY: -850, deltaX: 0, x: 170, y: 480 });
    await evaluate(`until(() => control("settings.theme")?.getBoundingClientRect().top === ${themeTop})`);
    assert.deepEqual(failures, []);
});

test("Slint announces acknowledged pause and resume, holds live frames, and restores after Stop", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const generation = await stack();
            const send = caption => reply({ type: "live-preview", id: generation, previewWidth: 192, previewHeight: 128,
                geometry, bytes: new Uint8Array(192 * 128 * 4).fill(255), caption });
            const report = snapshot => reply({ type: "job-state", id: generation, snapshot });
            await statusIs("Preparing stack…");
            const inProgress = { status: "Stacking…", total: 2, frame: 0, can_pause: true, can_cancel: true };
            report({ ...inProgress, stage: "Register", completed: 0, progress_bps: 2125 });
            await until(() => control("stack.progress")?.getAttribute("aria-valuenow") === "2125");
            report({ ...inProgress, stage: "Fuse", completed: 0, progress_bps: 3725 });
            await until(() => control("stack.progress")?.getAttribute("aria-valuenow") === "3725");
            report({ ...inProgress, stage: "Register", completed: 0, progress_bps: 2125 });
            await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            if (control("stack.progress")?.getAttribute("aria-valuenow") !== "3725"
                || control("stack.status")?.textContent !== "Stacking…") {
                throw new Error("A late checkpoint moved or relabeled the progress meter.");
            }
            report({ ...inProgress, stage: "Decode", completed: 1, frame: 1, progress_bps: 5000 });
            send("Frame one");
            await activate("viewer.live-action");
            await until(() => control("viewer.live-caption")?.textContent === "Held · Frame one");
            send("Frame two");
            await activate("stack.pause");
            if (last("pause").id !== generation) throw new Error("Pause used the wrong generation.");
            report({ status: "Paused", completed: 1, total: 2, progress_bps: 5000, can_resume: true, can_cancel: true });
            await statusIs("Paused");
            window.resumeJob = async () => {
                await activate("stack.resume");
                report({ ...inProgress, stage: "Fuse", completed: 1, progress_bps: 8700 });
                await activate("viewer.live-action");
                await until(() => control("viewer.live-caption")?.textContent === "Frame two");
                await activate("frame.0");
                await until(() => control("viewer.live-caption")?.textContent.startsWith("Pinned ·"));
                await activate("stack.stop");
                reply({ type: "cancelled", id: generation });
                await statusIs("Stack cancelled");
                return !control("viewer.live-action");
            };
        })()
    `);
    const tree = await page("Accessibility.getFullAXTree");
    assert.ok(tree.nodes.some(node => node.role?.value === "progressbar" && node.name?.value === "Stack progress"));
    assert.ok(tree.nodes.some(node => node.properties?.some(property => property.name === "live" && property.value.value === "polite")));
    assert.ok(await evaluate("resumeJob()"));
    assert.deepEqual(failures, []);
});

test("Alignment warnings stay on their result and allow export", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t, "window.showSaveFilePicker = undefined;");
    const { result, warning } = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            reply({ type: "job-state", id, snapshot: { status: "Blending frame 2 of 2", completed: 2, total: 2,
                frame: 1, frame_warnings: 1, frame_finding: "Frame 2 · Too little common detail" } });
            await until(() => control("stack.progress"));
            if (control("stack.frame_warnings") || control("stack.frame_finding")) {
                throw new Error("A fallback alignment interrupted the progress display.");
            }
            reply({ type: "result", id, ...await samplePixels(), geometry,
                review: { canvas: [192, 128], crop: [0, 0, 192, 128], frames: [
                    { size: [192, 128], status: "reference", confidence: 0, transform: [[1, 0, 0], [0, 1, 0]], error: null },
                    { size: [192, 128], status: "uncertain", confidence: 0, transform: [[1, 0, 0], [0, 1, 0]], error: null,
                        reference: 0, issue: "low-detail", covered_pixels: 18432 },
                ] } });
            await statusIs("Stack complete");
            await until(() => control("alignment.warning"));
            const status = control("alignment.warning");
            return { result: id, warning: [status.tagName, status.textContent, status.tabIndex] };
        })()
    `);
    assert.deepEqual(warning, ["SPAN", "1 frame unaligned", -1]);
    const tree = await page("Accessibility.getFullAXTree");
    assert.ok(tree.nodes.some(node => node.role?.value === "StaticText" && node.name?.value === "1 frame unaligned"));
    assert.ok(!tree.nodes.some(node => node.role?.value === "button" && node.name?.value?.includes("Show alignment details")));
    assert.equal(await evaluate('Boolean(control("alignment.review-applied"))'), false);
    await evaluate("stack().then(id => complete(id))");
    await evaluate('until(() => !control("alignment.warning"))');
    await evaluate('activate("result.0").then(() => until(() => control("alignment.warning")?.textContent === "1 frame unaligned"))');
    await evaluate('activate("advanced").then(() => until(() => control("advanced")?.getAttribute("aria-expanded") === "true"))');
    assert.equal(await evaluate('Boolean(control("delivery.require_review"))'), false);
    await evaluate('activate("export.start").then(() => until(() => control("export.confirm")))');
    const exportTree = await page("Accessibility.getFullAXTree");
    assert.ok(!exportTree.nodes.some(node => node.name?.value === "I reviewed the alignment and crop"));
    await evaluate('control("export.confirm").focus()');
    await pressKey(page, "Enter", "Enter", 13);
    const exported = await evaluate('until(() => last("export")).then(() => last("export").result)');
    assert.equal(exported, result);
    assert.deepEqual(failures, []);
});

test("Quality findings stay on their result and open the exact Retouch region", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            const frame = { size: [192, 128], status: "off", confidence: 0,
                transform: [[1, 0, 0], [0, 1, 0]], error: null };
            reply({ type: "result", id, ...await samplePixels(), geometry,
                review: { canvas: [192, 128], crop: [0, 0, 192, 128], frames: [frame, frame],
                    quality: { frames: [{ sharpness: 0.25, dominant_share: 0.34 },
                        { sharpness: 0.32, dominant_share: 0.66, exposure_deviation: -0.31 }],
                        regions: [{ bounds: [32, 48, 24, 20], issue: "weak_focus", related_frames: [1], donor: 1 }] } } });
            await statusIs("Stack complete");
            await until(() => control("quality.open"));
            await activate("quality.open");
            await until(() => control("quality.repair.0"));
            await activate("quality.show-frames");
            await until(() => control("quality.frame.1"));
        })()
    `);
    assert.match(await evaluate('control("quality.frame.1").getAttribute("aria-label")'), /66% dominant.*Brightness change/);
    await evaluate('activate("quality.show-areas").then(() => until(() => control("quality.repair.0")))');
    await evaluate('control("quality.repair.0").focus()');
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("quality.details") && document.activeElement?.dataset.slintId === "quality.open")');
    await evaluate('activate("quality.open").then(() => activate("quality.region.0"))');
    await evaluate('until(() => control("viewer.live-caption")?.textContent.includes("Weak focus · Column 32, row 48"))');
    const owner = await evaluate('last("stack").id');
    await evaluate('stack().then(id => complete(id))');
    await evaluate('until(() => !control("quality.open") && !control("viewer.live-caption")?.textContent.includes("Weak focus"))');
    await evaluate('activate("result.0").then(() => until(() => control("quality.open")))');
    await evaluate('activate("quality.open").then(() => activate("quality.repair.0"))');
    const command = await evaluate('until(() => last("retouch-start")).then(() => last("retouch-start"))');
    assert.deepEqual(command.area, [32, 48, 24, 20]);
    assert.equal(command.result, owner);
    assert.deepEqual(failures, []);
});

test("completed stacks make exporting the selected result the next inspector action", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    await evaluate('loadFixtureFrames().then(stack).then(id => complete(id))');
    assert.equal(await evaluate('control("stack.export-result")?.getAttribute("aria-label")'), "Export result…");
    assert.equal(await evaluate('control("stack.start")?.getAttribute("aria-label")'), "Stack again");
    await evaluate('activate("stack.export-result").then(() => until(() => control("export.confirm")))');
    assert.deepEqual(failures, []);
});

test("invalid method settings stay beside the active field without blocking another method", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    await evaluate('loadFixtureFrames().then(() => activate("advanced"))');
    await evaluate('until(() => control("kernel-size"))');
    await evaluate(`(() => {
        const field = control("kernel-size");
        field.value = "invalid";
        field.dispatchEvent(new Event("input", { bubbles: true }));
    })()`);
    await evaluate('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    assert.equal(await evaluate('control("stack.start").disabled'), true);
    assert.match(await evaluate('control("kernel-size").getAttribute("aria-description")'), /1 to 63/);
    await evaluate('activate("stack.method").then(() => activate("method.exposure_fusion"))');
    await evaluate('until(() => control("pyramid-levels") && !control("kernel-size"))');
    await evaluate('stack()');
    assert.equal(await evaluate('last("stack").settings.method'), "exposure_fusion");
    assert.deepEqual(failures, []);
});

test("framing preview shows the active crop as soon as its raster is ready", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    const preview = await evaluate(`(async () => {
        await loadFixtureFrames();
        await activate("alignment.preview");
        const frame = { size: [192, 128], status: "aligned", confidence: 1,
            transform: [[1, 0, 0], [0, 1, 0]], error: null };
        reply({ type: "frame-review", id: last("stack").id,
            review: { canvas: [192, 128], crop: [8, 6, 176, 116], frames: [frame, frame] } });
        await until(() => last("alignment-preview"));
        const { bytes, previewWidth, previewHeight } = await samplePixels();
        const pair = new Uint8Array(bytes.length * 2);
        pair.set(bytes);
        pair.set(bytes, bytes.length);
        reply({ type: "alignment-preview", id: last("alignment-preview").id,
            bytes: pair, previewWidth, previewHeight });
        await until(() => control("review.crop")?.matches(":enabled"));
        return [control("review.crop").checked, control("review.crop-note")?.textContent];
    })()`);
    assert.deepEqual(preview, [true, "Output crop · 176 × 116 px"]);
    assert.deepEqual(failures, []);
});

test("framing preview is beside crop and returns focus on Escape", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openBrowser(t, undefined, softwareWebGpu);
    await evaluate(controls);
    await evaluate('loadFixtureFrames()');
    await evaluate('control("alignment").focus()');
    await pressKey(page, " ", "Space", 32);
    await evaluate('until(() => control("alignment")?.checked === false && control("autocrop")?.disabled)');
    await pressKey(page, "Tab", "Tab", 9);
    assert.equal(await evaluate('document.activeElement.dataset.slintId'), "alignment.preview");
    const section = await evaluate(`
        (() => {
            const group = control("alignment.settings");
            return [group.getAttribute("role"), group.getAttribute("aria-label"),
                group.contains(control("alignment.preview")), group.contains(control("autocrop")),
                control("advanced").getAttribute("aria-expanded")];
        })()
    `);
    assert.deepEqual(section, ["group", "Alignment and framing", true, true, "false"]);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => control("review.caption") && viewerHasImage())');
    assert.match(await evaluate('control("review.summary").textContent'), /Alignment preview · Stack alignment Off/);
    await evaluate('activate("frame.1").then(() => until(() => control("review.caption")?.textContent.startsWith("focus-near.png") && viewerHasImage()))');
    assert.deepEqual(await evaluate('["frame.0", "frame.1"].map(name => control(name).getAttribute("aria-pressed"))'),
        ["false", "true"]);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 720, deviceScaleFactor: 1, mobile: true });
    await evaluate('until(() => control("review.summary")?.getBoundingClientRect().right <= 390)');
    const reviewLayout = await evaluate(`
        (() => {
            const viewer = control("viewer").getBoundingClientRect();
            const summary = control("review.summary")?.getBoundingClientRect();
            return summary ? [viewer.bottom, summary.top, summary.bottom] : null;
        })()
    `);
    assert.ok(reviewLayout && reviewLayout[0] <= reviewLayout[1] && reviewLayout[2] < 515,
        `the compact report should be visible below the viewer: ${JSON.stringify(reviewLayout)}`);
    await page("Emulation.setDeviceMetricsOverride", { width: 1170, height: 730, deviceScaleFactor: 1, mobile: false });
    await evaluate('until(() => id("canvas").getBoundingClientRect().width === 1170)');
    await evaluate('control("review.aligned").focus()');
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate('until(() => !control("review.caption") && control("advanced")?.getAttribute("aria-expanded") === "false" && document.activeElement?.dataset.slintId === "alignment.preview")');
    assert.deepEqual(failures, []);
});

test("bounded alignment pictures render and late pictures cannot replace the selected frame", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    const shown = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await activate("advanced");
            await activate("alignment.preview");
            const id = last("stack").id;
            const canvas = [4800, 3200];
            const frame = { size: canvas, status: "stationary", confidence: 1, transform: [[1, 0, 0], [0, 1, 0]], error: null };
            const partial = { ...frame, status: "aligned", covered_pixels: 11520000 };
            reply({type: "frame-review", id, review: { canvas, crop: [0, 0, ...canvas], frames: [frame, partial] }});
            await until(() => last("alignment-preview"));
            const earlier = last("alignment-preview").id;
            await activate("frame.1");
            await until(() => last("alignment-preview").id !== earlier);
            const latest = last("alignment-preview").id;
            const { bytes, previewWidth, previewHeight } = await samplePixels();
            const pair = new Uint8Array(bytes.length * 2);
            pair.set(bytes);
            pair.set(bytes, bytes.length);
            const send = id => reply({type: "alignment-preview", id, bytes: pair, previewWidth, previewHeight});
            send(earlier);
            await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            const acceptedOld = viewerHasImage();
            send(latest);
            await until(() => viewerHasImage());
            return [acceptedOld, control("review.caption").textContent.includes("focus-near.png"),
                control("viewer.actual").disabled, control("review.finding")?.textContent];
        })()
    `);
    assert.deepEqual(shown, [false, true, true, "Covers 75.0% of the full canvas."]);
    assert.deepEqual(failures, []);
});

test("Alignment and crop checkboxes reach the shared stack request", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate('loadFixtureFrames()');
    const { nodes } = await page("Accessibility.getFullAXTree");
    const entry = name => nodes.find(node => node.name?.value === name);
    const property = (node, name) => node?.properties?.find(state => state.name === name)?.value.value;
    assert.equal(entry("Align images")?.role.value, "checkbox");
    assert.equal(property(entry("Align images"), "checked"), "true");
    assert.equal(entry("Crop to alignment margins")?.role.value, "checkbox");
    assert.equal(property(entry("Crop to alignment margins"), "checked"), "true");
    assert.equal(entry("Advanced settings")?.role.value, "button");
    assert.equal(property(entry("Advanced settings"), "expanded"), false);
    const order = await evaluate(`
        ["alignment", "autocrop", "advanced"].map(name => control(name).getBoundingClientRect().top)
    `);
    assert.ok(order[0] < order[1] && order[1] < order[2]);
    const settings = await evaluate(`
        (async () => {
            const submit = async () => {
                const id = await stack();
                const settings = last("stack").settings;
                await complete(id);
                return settings;
            };
            const initial = await submit();
            await setAlignment(false);
            await until(() => control("autocrop")?.disabled && !control("autocrop").checked);
            const unaligned = await submit();
            await setAlignment(true);
            await until(() => !control("autocrop").disabled && control("autocrop").checked);
            await activate("autocrop");
            await until(() => !control("autocrop").checked);
            await setAlignment(false);
            await setAlignment(true);
            return [initial, unaligned, await submit()];
        })()
    `);
    const [initial] = settings;
    assert.equal(initial.alignment_reference, "auto");
    assert.equal(initial.alignment_region, null);
    assert.equal(initial.alignment_resampling, "cubic");
    assert.equal("max_precision" in initial, false);
    assert.deepEqual(settings.map(job => [job.alignment, job.auto_crop]), [
        ["auto", true], ["off", false], ["auto", false],
    ]);
    assert.deepEqual(failures, []);
});

test("framing preview has no manual alignment controls", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    const actions = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await activate("alignment.preview");
            const canvas = [192, 128];
            const frame = { size: canvas, status: "stationary", confidence: 1, transform: [[1, 0, 0], [0, 1, 0]], error: null };
            reply({ type: "frame-review", id: last("stack").id,
                review: { canvas, crop: [0, 0, ...canvas], frames: [frame, frame] } });
            await until(() => control("review.close"));
            return ["review.shift-x", "review.shift-y", "review.preview-shift",
                "review.apply-shift", "alignment.correction"].filter(control);
        })()
    `);
    assert.deepEqual(actions, []);
    assert.deepEqual(failures, []);
});

test("the browser engine keeps a failed frame and aligns peripheral detail after it", { timeout: 45_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    const outcomes = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const wait = (type) => new Promise((resolve, reject) => {
                worker.onmessage = ({ data }) => {
                    if (data.type === type) resolve(data);
                    if (data.type.endsWith("-error") || data.type === "unavailable") reject(new Error(data.message));
                };
                worker.onerror = ({ message }) => reject(new Error(message));
            });
            const frame = async (name, dx, dy, textured) => {
                const canvas = new OffscreenCanvas(384, 288);
                const context = canvas.getContext("2d");
                context.fillStyle = "#666";
                context.fillRect(0, 0, canvas.width, canvas.height);
                if (textured) for (const [x, y, diameter, color] of [
                    [20, 49, 9, "#fff"], [18, 191, 14, "#1d1d1d"],
                    [213, 20, 11, "#bbb"], [356, 216, 8, "#e8e8e8"],
                    [105, 262, 12, "#000"],
                ]) {
                    context.fillStyle = color;
                    context.beginPath();
                    context.arc(x + dx, y + dy, diameter / 2, 0, Math.PI * 2);
                    context.fill();
                }
                return new File([await canvas.convertToBlob()], name, { type: "image/png" });
            };
            try {
                await wait("ready");
                const files = await Promise.all([
                    frame("reference.png", 0, 0, true),
                    frame("flat.png", 0, 0, false),
                    frame("shifted.png", 7.25, -4.5, true),
                ]);
                const result = wait("result");
                worker.postMessage({ type: "stack", id: 1, files, settings: {
                    method: "parfait", alignment: "auto", alignment_reference: "previous",
                    alignment_resampling: "cubic",
                } });
                const completed = await result;
                return completed.review.frames;
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.deepEqual(outcomes.map(frame => frame.status), ["reference", "uncertain", "aligned"]);
    assert.equal(outcomes[1].issue, "low-detail");
    assert.equal(outcomes[1].reference, 0);
    assert.equal(outcomes[2].reference, 0);
    const [[, , x], [, , y]] = outcomes[2].transform;
    assert.ok(Math.abs(x - 7.25) <= 0.3 && Math.abs(y + 4.5) <= 0.3, JSON.stringify(outcomes[2]));
});

test("software WebGPU suppresses stripe aliases during aligned reduction", { timeout: 45_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    const [legacy, cubic] = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const wait = type => new Promise((resolve, reject) => {
                worker.onmessage = ({ data }) => {
                    if (data.type === type) resolve(data);
                    if (data.type.endsWith("-error") || data.type === "unavailable") reject(new Error(data.message));
                };
                worker.onerror = ({ message }) => reject(new Error(message));
            });
            const image = async (width, height, name, stripes) => {
                const canvas = new OffscreenCanvas(width, height);
                const ctx = canvas.getContext("2d");
                ctx.fillStyle = stripes ? "#000" : "#bcbcbc";
                ctx.fillRect(0, 0, width, height);
                if (stripes) {
                    ctx.fillStyle = "#fff";
                    for (let x = 0; x < width; x += 2) ctx.fillRect(x, 0, 1, height);
                }
                return new File([await canvas.convertToBlob()], name, { type: "image/png" });
            };
            try {
                await wait("ready");
                worker.postMessage({ type: "preview-viewport", viewport: [32, 24] });
                const files = await Promise.all([
                    image(32, 24, "neutral.png", false), image(96, 72, "stripes.png", true),
                ]);
                const rows = [];
                for (const [id, resampling] of [[1, "bilinear"], [2, "cubic"]]) {
                    const result = wait("result");
                    worker.postMessage({ type: "stack", files, id, settings: {
                        method: "parfait", alignment: "auto", alignment_resampling: resampling,
                    } });
                    const completed = await result;
                    if (completed.previewWidth !== 32 || completed.previewHeight !== 24) {
                        throw new Error("Wrong canvas for the stripe fixture: "
                            + [completed.previewWidth, completed.previewHeight]);
                    }
                    rows.push(Array.from({ length: 12 }, (_, i) => completed.bytes[(12 * 32 + 10 + i) * 4]));
                }
                return rows;
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.ok(Math.max(...legacy) - Math.min(...legacy) > 20, JSON.stringify(legacy));
    assert.ok(cubic.every(value => value >= 125 && value <= 130), JSON.stringify(cubic));
});

test("software WebGPU preserves sole coverage across focus slabs and exposure batches", { timeout: 50_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    const results = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const wait = (type) => new Promise((resolve, reject) => {
                worker.onmessage = ({ data }) => {
                    if (data.type === type) resolve(data);
                    if (data.type.endsWith("-error") || data.type === "unavailable") reject(new Error(data.message));
                };
                worker.onerror = ({ message }) => reject(new Error(message));
            });
            const render = async (width, color) => {
                const canvas = new OffscreenCanvas(width, 32);
                const ctx = canvas.getContext("2d");
                ctx.fillStyle = color;
                ctx.fillRect(0, 0, width, 32);
                return canvas.convertToBlob();
            };
            try {
                await wait("ready");
                worker.postMessage({ type: "preview-viewport", viewport: [64, 32] });
                const [wide, portrait] = await Promise.all([render(64, "#184ab0"), render(16, "#d82a18")]);
                const output = [];
                for (const [id, method, slabSize] of [[1, "parfait", 2], [2, "exposure_fusion", 0]]) {
                    const files = [wide, portrait, portrait, portrait, portrait].map((blob, index) =>
                        new File([blob], "frame-" + index + ".png", { type: "image/png" }));
                    const result = wait("result");
                    worker.postMessage({ type: "stack", id, files, settings: {
                        method, alignment: "auto", slab_size: slabSize,
                        slab_overlap: slabSize ? 1 : 0, pyramid_levels: 3,
                    } });
                    const completed = await result;
                    if (completed.previewWidth !== 64 || completed.previewHeight !== 32) {
                        throw new Error("Expected a full-size preview for the coverage fixture.");
                    }
                    const pixel = (x, y) => {
                        const offset = (y * completed.previewWidth + x) * 4;
                        return Array.from(completed.bytes.slice(offset, offset + 3));
                    };
                    output.push({
                        margin: pixel(2, 16), center: pixel(32, 16),
                        reports: completed.review.frames.slice(1).map(frame => [frame.issue, frame.covered_pixels]),
                    });
                }
                return output;
            } finally {
                worker.terminate();
            }
        })()
    `);
    for (const { margin, center, reports } of results) {
        assert.deepEqual(margin, [24, 74, 176]);
        assert.ok(center[0] > 80, JSON.stringify(center));
        assert.deepEqual(reports, Array.from({ length: 4 }, () => ["different-framing", 512]));
    }
});

test("Inspect source follows the latest hover and previews the original behind the retained result", { timeout: 40_000 }, async (t) => {
    const { page, evaluate, failures } = await openFixture(t);
    const [x, y, modes] = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            reply({ type: "result", id, ...await samplePixels(), geometry: { ...geometry, inspectionBytes: 98304 } });
            await statusIs("Stack complete");
            await activate("mode.inspect-source");
            await until(() => control("viewer.inspected-source"));
            const viewer = control("viewer").getBoundingClientRect();
            const modes = Array.from(document.querySelectorAll('[data-slint-id^="mode."]'),
                control => control.dataset.slintId);
            return [viewer.x + viewer.width / 2, viewer.y + viewer.height / 2, modes];
        })()
    `);
    assert.deepEqual(modes, ["mode.inspect-source", "mode.retouch"]);
    const hover = (x, y) => page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, button: "none" });
    await hover(x, y);
    await evaluate(`until(() => last("inspect-pixel"))`);
    await hover(x + 12, y);
    await hover(x + 24, y);
    const result = await evaluate(`
        (async () => {
            const first = last("inspect-pixel");
            const requestsBeforeReply = requests.filter(r => r.type === "inspect-pixel").length;
            reply({ ...first, type: "inspected-pixel",
                sample: { frame: 0, position: [0, 0], weight: 0.75, transform: [[1, 0, 0], [0, 1, 0]] } });
            await until(() => last("inspect-pixel") !== first);
            const current = last("inspect-pixel");
            reply({ ...current, type: "inspected-pixel",
                sample: { frame: 1, position: [70, 57], weight: 0.68, transform: [[1, 0, 0], [0, 1, 0]] } });
            await until(() => last("preview")?.target === "inspect");
            const original = last("preview");
            await renderOriginal(original);
            await until(() => control("viewer.inspected-source").getAttribute("aria-label").includes("68.0%"));
            return [requestsBeforeReply, current.point[0] - first.point[0], original.file.name,
                control("viewer.inspected-source").getAttribute("aria-label"),
                requests.filter(r => r.type === "preview" && r.target === "inspect").length];
        })()
    `);
    assert.equal(result[0], 1);
    assert.equal(result[1], 24);
    assert.match(result[2], /focus-(near|far)\.png/u);
    assert.equal(result[3], `Frame 2 · 68.0% blend weight · ${result[2]}`);
    assert.equal(result[4], 1);
    const [stackEnd, sourceStart] = await evaluate(`
        [control("viewer").getBoundingClientRect().right,
            control("viewer.inspected-source").getBoundingClientRect().left]
    `);
    assert.ok(Math.abs(sourceStart - stackEnd - 1) < 1, "the panes must meet at the divider");
    await hover(x - 24, y);
    await evaluate(`
        (async () => {
            await until(() => requests.filter(r => r.type === "inspect-pixel").length === 3);
            const current = last("inspect-pixel");
            reply({ ...current, type: "inspected-pixel",
                sample: { frame: 0, position: [60, 57], weight: 0.75, transform: [[1, 0, 0], [0, 1, 0]] } });
            await until(() => last("preview")?.file?.name !== ${JSON.stringify(result[2])});
            await until(() => control("viewer.inspected-source").getAttribute("aria-label") === ${JSON.stringify(`Previous · Frame 2 · ${result[2]}`)});
            await renderOriginal(last("preview"));
            await until(() => control("viewer.inspected-source").getAttribute("aria-label").startsWith("Frame 1 · 75.0%"));
        })()
    `);
    await evaluate(`activate("mode.inspect-source")`);
    await evaluate(`until(() => !control("viewer.inspected-source"))`);
    assert.match(await evaluate('control("result.0").getAttribute("aria-description")'), /Parfait/);
    assert.deepEqual(failures, []);
});

test("source inspection coordinates can be entered and invoked from the keyboard", { timeout: 40_000 }, async (t) => {
    const { page, evaluate, failures } = await openFixture(t);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            reply({ type: "result", id, ...await samplePixels(), geometry: { ...geometry, inspectionBytes: 98304 } });
            await statusIs("Stack complete");
            await activate("mode.inspect-source");
            await until(() => control("inspect.column"));
            control("inspect.column").focus();
            control("inspect.column").select();
        })()
    `);
    await page("Input.insertText", { text: "12" });
    assert.equal(await evaluate('control("inspect.column").value'), "12");
    await pressKey(page, "Tab", "Tab", 9);
    assert.equal(await evaluate('document.activeElement.dataset.slintId'), "inspect.row");
    await evaluate('control("inspect.row").select()');
    await page("Input.insertText", { text: "16" });
    assert.equal(await evaluate('control("inspect.row").value'), "16");
    await pressKey(page, "Tab", "Tab", 9);
    assert.equal(await evaluate('document.activeElement.dataset.slintId'), "inspect.commit");
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => last("inspect-pixel"))');
    assert.deepEqual(await evaluate('last("inspect-pixel").point'), [12, 16]);
    const tree = await page("Accessibility.getFullAXTree");
    assert.ok(tree.nodes.some(node => node.role?.value === "textbox" && node.name?.value === "Pixel column"));
    assert.ok(tree.nodes.some(node => node.role?.value === "button" && node.name?.value === "Inspect pixel"));
    assert.deepEqual(failures, []);
});

test("Open project restores an older settings file through the normal originals workflow", { timeout: 40_000 }, async (t) => {
    const { page, evaluate, failures } = await openFixture(t, `
        window.showDirectoryPicker = async () => window.linkedOriginals;
    `);
    const files = await mkdtemp(join(tmpdir(), "pancake-recipe-"));
    t.after(() => rm(files, { recursive: true, force: true }));
    const recipe = join(files, "stack.json");
    await writeFile(recipe, JSON.stringify({
        version: 1,
        inputs: ["focus-near.png", "focus-far.png"],
        settings: {
            alignment: "translation", alignment_reference: "2", alignment_region: [20, 25, 90, 80],
            kernel_size: 5, max_precision: false, auto_crop: false,
        },
    }));
    await evaluate(`
        (async () => {
            const root = await navigator.storage.getDirectory();
            window.linkedOriginals = await root.getDirectoryHandle("originals", { create: true });
            for (const name of ["focus-far.png", "focus-near.png"]) {
                const handle = await linkedOriginals.getFileHandle(name, { create: true });
                const writer = await handle.createWritable();
                await writer.write(await fetch("/fixtures/" + name).then(response => response.blob()));
                await writer.close();
            }
        })()
    `);
    await page("Page.setInterceptFileChooserDialog", { enabled: true });
    await evaluate('activate("file.menu")');
    assert.equal(await evaluate('Boolean(control("recipe.open") || control("recipe.save"))'), false);
    await evaluate('activate("retouch.open")');
    const { root: { nodeId } } = await page("DOM.getDocument");
    const input = await page("DOM.querySelector", { nodeId, selector: 'input[type="file"][accept*=".pancake"]' });
    await page("DOM.setFileInputFiles", { nodeId: input.nodeId, files: [recipe] });
    await evaluate('activate("project.relink_missing")');
    await evaluate('until(() => control("stack.start")?.matches(":enabled"))');
    await evaluate("stack()");
    assert.deepEqual(await evaluate('last("stack").files.map(file => file.name)'), ["focus-near.png", "focus-far.png"]);
    assert.equal(await evaluate('last("stack").settings.alignment'), "auto");
    assert.equal(await evaluate('last("stack").settings.alignment_reference'), "2");
    assert.deepEqual(await evaluate('last("stack").settings.alignment_region'), [20, 25, 90, 80]);
    assert.equal(await evaluate('last("stack").settings.alignment_resampling'), "bilinear");
    assert.equal(await evaluate('last("stack").settings.auto_crop'), false);
    assert.equal(await evaluate('"max_precision" in last("stack").settings'), false);
    assert.equal(await evaluate('last("stack").settings.kernel_size'), 5);
    assert.deepEqual(failures, []);
});

test("a missing project render rebuilds its verified variant without creating a second result", { timeout: 40_000 }, async (t) => {
    const { page, evaluate, failures } = await openFixture(t, `
        window.showDirectoryPicker = async () => window.linkedOriginals;
    `);
    const directory = await mkdtemp(join(tmpdir(), "pancake-rebuild-"));
    t.after(() => rm(directory, { recursive: true, force: true }));
    const projectFile = join(directory, "rebuild.pancake");
    const inputs = ["focus-near.png", "focus-far.png"];
    const recipe = {
        frames: inputs.map(path => ({ path, included: true })),
        settings: { alignment: "off", auto_crop: false },
    };
    const crop = [0, 0, 192, 128];
    const provenance = {
        sources: inputs.map((_, i) => Array(32).fill(i)),
        pixels: Array(32).fill(7),
    };
    const review = {
        canvas: [192, 128], crop, frames: inputs.map((_, i) => ({
            size: [192, 128], status: i === 0 ? "reference" : "stationary", confidence: 1,
            transform: [[1, 0, 0], [0, 1, 0]], error: null,
        })),
    };
    await writeFile(projectFile, JSON.stringify({
        format: "pancake-stack-project/1", name: "Rebuild", recipe,
        variants: [{ name: "Recorded render", recipe, geometry: { crop, review, provenance } }],
    }));
    await evaluate(`
        (async () => {
            const root = await navigator.storage.getDirectory();
            window.linkedOriginals = await root.getDirectoryHandle("originals", { create: true });
            for (const name of ${JSON.stringify(inputs)}) {
                const handle = await linkedOriginals.getFileHandle(name, { create: true });
                const writer = await handle.createWritable();
                await writer.write(await fetch("/fixtures/" + name).then(response => response.blob()));
                await writer.close();
            }
        })()
    `);
    await page("Page.setInterceptFileChooserDialog", { enabled: true });
    await evaluate('activateFile("retouch.open")');
    const { root: { nodeId } } = await page("DOM.getDocument");
    const input = await page("DOM.querySelector", { nodeId, selector: 'input[type="file"][accept*=".pancake"]' });
    await page("DOM.setFileInputFiles", { nodeId: input.nodeId, files: [projectFile] });
    await evaluate('activate("project.relink_missing")');
    await evaluate('until(() => control("stack.start")?.matches(":enabled"))');
    await evaluate('activate("result.saved-0.rebuild")');
    await evaluate('until(() => last("stack"))');
    assert.deepEqual(await evaluate('last("stack").replay.expected'), { crop, provenance });
    assert.deepEqual(await evaluate('last("stack").files.map(file => file.name)'), inputs);
    await evaluate('complete(last("stack").id)');
    await evaluate('until(() => control("export.start")?.matches(":enabled"))');
    assert.equal(await evaluate('control("results.count").textContent'), "1");
    assert.deepEqual(failures, []);
});

test("a WebGPU capacity refusal saves the current project for desktop CPU", { timeout: 40_000 }, async (t) => {
    const setup = `
        window.desktopProject = null;
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            async createWritable() {
                return {
                    async write(state) { window.desktopProject = JSON.parse(state); },
                    async close() {}, async abort() {},
                };
            },
        });
    `;
    const { page, evaluate, failures } = await openFixture(t, setup);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            reply({ type: "stack-error", id, needsDesktop: true,
                message: "capture.tif exceeds this WebGPU adapter’s buffer limit." });
            await until(() => control("stack.desktop_project"));
            control("stack.desktop_project").focus();
        })()
    `);
    const tree = await page("Accessibility.getFullAXTree");
    assert.ok(tree.nodes.some(node => node.role?.value === "button" &&
        node.name?.value === "Save project…"));
    await pressKey(page, "Enter", "Enter", 13);
    const project = await evaluate('until(() => desktopProject).then(() => desktopProject)');
    assert.deepEqual(project.recipe.frames.map(frame => [frame.path, frame.included]),
        [["focus-far.png", true], ["focus-near.png", true]]);
    assert.equal(project.recipe.settings.device, "cpu");
    assert.deepEqual(failures, []);
});

test("unavailable WebGPU explains the failure and hands the same bracket to desktop", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.desktopProject = null;
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            async createWritable() {
                return {
                    async write(data) { window.desktopProject = JSON.parse(data); },
                    async close() {}, async abort() {},
                };
            },
        });
    `);
    await evaluate(`reply({ type: "unavailable", message: "No suitable graphics adapter found." })`);
    await evaluate('until(() => control("stack.retry-device") && control("dialog.error"))');
    assert.match(await evaluate('control("dialog.error").textContent'), /couldn’t start WebGPU/);
    assert.equal(await evaluate('Boolean(control("stack.desktop_project"))'), false);
    await evaluate('loadFixtureFrames()');
    await evaluate('activate("stack.desktop_project")');
    const project = await evaluate('until(() => desktopProject).then(() => desktopProject)');
    assert.deepEqual(project.recipe.frames.map(frame => frame.path), ["focus-far.png", "focus-near.png"]);
    assert.equal(project.recipe.settings.device, "cpu");
    await evaluate('activate("stack.retry-device")');
    await evaluate('until(() => last("retry-device"))');
    await evaluate(`reply({ type: "ready", maxBufferBytes: 268435456 })`);
    await evaluate('until(() => control("stack.start")?.matches(":enabled") && !control("stack.desktop_project"))');
    assert.deepEqual(failures, []);
});

test("keyboard Retouch submits an exact stroke through the normal editor", { timeout: 40_000 }, async (t) => {
    const { page, evaluate, failures } = await openFixture(t);
    await page("Page.bringToFront");
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0], false);
            reply({ ...fixture, state: { ...fixture.state, workspace_tool: "brush" } });
            await until(() => control("retouch.points")?.matches(":enabled"));
            control("retouch.points").focus();
            control("retouch.points").select();
        })()
    `);
    const points = "10 10, 15 12, 22 16";
    await page("Input.insertText", { text: points });
    assert.equal(await evaluate('control("retouch.points").value'), points);
    await pressKey(page, "Tab", "Tab", 9);
    assert.equal(await evaluate("document.activeElement.dataset.slintId"), "retouch.points.apply");
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => last("retouch-input")?.input?.action === "coordinate-stroke")');
    assert.equal(await evaluate('last("retouch-input").input.text'), points);
    assert.deepEqual(failures, []);
});

test("an unconfirmed or denied download leaves its retained result unsaved", { timeout: 40_000 }, async (t) => {
    const { evaluate, tools, failures } = await openFixture(t, 'window.showSaveFilePicker = undefined;');
    await tools.call("Browser.setDownloadBehavior", { behavior: "deny" });
    assert.equal(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await startExport();
            const request = last("export");
            reply({ type: "export", id: request.id, bytes: new Uint8Array([1, 2, 3]) });
            await until(() => control("export.status")?.textContent === "Download requested for " + request.name);
            return unsaved();
        })()
    `), true);
    assert.deepEqual(failures, []);
});

test("the export save picker constrains TIFF and rejects a mismatched destination before encoding", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = options => {
            window.saveOptions = options;
            return Promise.resolve({ name: "wrong.jpg" });
        };
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await activate("export.start");
            await activate("export.confirm");
            await until(() => window.saveOptions && (last("export") ||
                (control("export.error")?.textContent ?? control("dialog.error")?.textContent)));
            return [saveOptions.types?.[0]?.accept?.["image/tiff"] ?? null,
                saveOptions.excludeAcceptAllOption ?? false, Boolean(last("export")), unsaved()];
        })()
    `), [[".tif", ".tiff"], true, false, true]);
    assert.deepEqual(failures, []);
});

test("a failed write aborts the staging stream without replacing the stack status", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async () => ({
            name: "writable.TIFF",
            createWritable: async () => ({
                write: async () => { throw new Error("Volume is full."); },
                close: async () => { window.committed = true; },
                abort: async () => { window.aborted = true; },
            }),
        });
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await activate("export.start");
            await activate("export.confirm");
            await until(() => last("export"));
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1, 2, 3]) });
            await until(() => [control("export.error"), control("dialog.error")]
                .some(node => node?.textContent.includes("Volume is full.")));
            await activate("export.cancel");
            await statusIs("Stack complete");
            return [Boolean(window.aborted), Boolean(window.committed), control("stack.status")?.textContent, unsaved()];
        })()
    `), [true, false, "Stack complete", true]);
    assert.deepEqual(failures, []);
});

test("export clears the unload guard only after the destination confirms a file write", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = () => Promise.resolve({
            name: "written.tif",
            createWritable: async () => ({
                write: async blob => { window.writtenBytes = blob.size; },
                close: () => new Promise(resolve => { window.confirmWrite = resolve; }),
                abort: async () => {},
            }),
        });
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await startExport();
            const request = last("export");
            reply({ type: "export", id: request.id, bytes: new Uint8Array([1, 2, 3]) });
            await until(() => window.confirmWrite);
            const before = unsaved();
            confirmWrite();
            await until(() => control("export.status")?.textContent === "Saved written.tif");
            return [before, unsaved(), writtenBytes];
        })()
    `), [true, false, 3]);
    assert.deepEqual(failures, []);
});

test("the export picker rejects an original file as the destination", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        const a = { getFile: () => new File(["source"], "original.png"), isSameEntry: handle => handle === a };
        const b = { getFile: () => new File(["source"], "second.png"), isSameEntry: handle => handle === b };
        window.showOpenFilePicker = async () => [a, b];
        window.showSaveFilePicker = async () => a;
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await activate("import.files");
            await until(() => control("frames.count")?.textContent === "2 frames");
            await complete(await stack());
            await activate("export.start");
            await activate("export.confirm");
            await until(() => control("export.error")?.textContent.includes("original source"));
            return [Boolean(last("export")), unsaved()];
        })()
    `), [false, true]);
    assert.deepEqual(failures, []);
});

test("the export picker also protects a matching original brought in without a handle", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async () => ({
            name: "source.png",
            getFile: () => window.original,
        });
    `);
    await evaluate(`
        (async () => {
            const data = await pixels();
            window.original = new File([data], "source.png", { lastModified: 1000 });
            dropFiles([original, new File([data], "second.png", { lastModified: 1000 })]);
            await until(() => control("frames.count")?.textContent === "2 frames");
            await complete(await stack());
            await activate("export.start");
            await activate("export.confirm");
            await until(() => control("export.error")?.textContent.includes("matches an original"));
        })()
    `);
    assert.equal(await evaluate('Boolean(last("export"))'), false);
    assert.deepEqual(failures, []);
});

test("the export preview follows the frozen result and artifact from a source view", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    const observed = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const earlier = await stack();
            await complete(earlier);
            await complete(await stack());
            await activate("frame.0");
            await until(() => control("viewer.live-caption")?.textContent?.startsWith("Source"));
            await activate("result.0.export");
            await until(() => last("export-preview")?.artifact.kind === "image");
            const photo = last("export-preview");
            await activate("export.artifact");
            await activate("export.artifact.depth");
            const first = await samplePixels();
            const display = id => reply({ type: "export-preview", id, bytes: first.bytes,
                width: first.previewWidth, height: first.previewHeight });
            display(photo.id);
            await until(() => last("export-preview")?.artifact.kind === "depth");
            const depth = last("export-preview");
            const acceptedStale = Boolean(control("export.preview"));
            display(depth.id);
            await until(() => control("export.preview"));
            return [photo.result === earlier, depth.result === earlier, acceptedStale,
                control("export.preview").getAttribute("aria-label")];
        })()
    `);
    assert.deepEqual(observed, [true, true, false, "Preview of Relative depth map"]);
    await pressKey(page, "Escape", "Escape", 27);
    await evaluate(`until(() => !control("export.preview") &&
        control("viewer.live-caption")?.textContent?.startsWith("Source") &&
        document.activeElement === control("result.0.export"))`);
    assert.deepEqual(failures, []);
});

test("single-result export defaults to its active viewer tab", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    const [photo, depth, wiggle, currentRow, otherRow, stacked] = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await complete(await stack());
            const draft = async (entry) => {
                await activate(entry);
                await until(() => control("export.name")?.value && control("export.artifact"))
                    .catch(() => { throw new Error(entry + ": " + JSON.stringify([control("export.result")?.textContent,
                        control("export.name")?.value, control("export.artifact")?.getAttribute("aria-valuetext")])); });
                const opened = [control("export.artifact").getAttribute("aria-valuetext"), control("export.name").value];
                await activate("export.cancel");
                await until(() => !control("export.sheet"));
                return opened;
            };
            const photo = await draft("export.start");
            await activate("result-view.depth");
            const depth = await draft("export.start");
            await activate("result-view.wiggle");
            const wiggle = await draft("export.start");
            await activate("result-view.depth");
            const currentRow = await draft("result.1.export");
            const otherRow = await draft("result.0.export");
            await activate("result-view.stack");
            return [photo, depth, wiggle, currentRow, otherRow, await draft("export.start")];
        })()
    `);
    assert.equal(photo[0], "Fused image");
    assert.deepEqual(depth, ["Relative depth map", `${photo[1]}-depth`]);
    assert.deepEqual(wiggle, ["Wiggle animation", `${photo[1]}-wiggle`]);
    assert.deepEqual(currentRow, depth);
    assert.equal(otherRow[0], "Fused image");
    assert.notEqual(otherRow[1], photo[1]);
    assert.deepEqual(stacked, photo);
    assert.deepEqual(failures, []);
});

test("a row exports its own specialist artifact and Export all keeps the retained order", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.directoryPicks = 0;
        window.showDirectoryPicker = async () => {
            directoryPicks++;
            const root = await navigator.storage.getDirectory();
            window.exportFolder = await root.getDirectoryHandle("Photos", { create: true });
            return exportFolder;
        };
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({
                write: async () => {},
                close: async () => {},
            }),
        });
    `);
    const labels = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            await complete(first);
            const second = await stack();
            await complete(second);
            await activate("result.0.export");
            await activate("export.artifact");
            const depth = () => document.querySelector('[role="radio"][aria-label="Relative depth map"]');
            await until(depth);
            depth().click();
            await activate("export.confirm");
            await until(() => last("export")?.artifact.kind === "depth");
            const request = last("export");
            if (request.result !== first) throw new Error("The row must export the earlier result.");
            reply({ type: "export", id: request.id, bytes: new Uint8Array([1]) });
            await until(() => control("export.status")?.textContent.startsWith("Saved "));
            if (!unsaved()) throw new Error("A depth file does not deliver a fused photo.");
            await activate("export.cancel");
            await activate("export.all");
            await activate("export.confirm");
            for (const result of [first, second]) {
                await until(() => last("export")?.result === result && last("export").artifact.kind === "image");
                reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            }
            await until(() => control("export.status")?.textContent.startsWith("Saved 2") && !unsaved());
            await activate("export.cancel");
            await until(() => control("result.0.receipt") && control("result.1.receipt"));
            return [control("result.0.receipt").textContent, control("result.1.receipt").textContent];
        })()
    `);
    assert.equal(await evaluate("directoryPicks"), 1);
    assert.ok((await evaluate("Array.fromAsync(exportFolder.keys())")).every(name => /^focus-far-\d{4}.*\.tif$/.test(name)));
    assert.match(labels[0], /Fused image.*Depth map/u);
    assert.match(labels[1], /^Fused image · Saved /u);
    assert.deepEqual(failures, []);
});

test("Source attribution appears only for the retained result that has it", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
    `);
    const [correctResult, name, secondHasAttribution] = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            await complete(first, { inspectionBytes: 96, depthBytes: 0 });
            await complete(await stack());
            await activate("result.0.export");
            await activate("export.artifact");
            await activate("export.artifact.attribution");
            await activate("export.confirm");
            await until(() => last("export")?.artifact.kind === "source-attribution");
            const request = last("export");
            reply({ type: "export", id: request.id, bytes: new Uint8Array([1]) });
            await until(() => control("export.status")?.textContent.startsWith("Saved "));
            await activate("export.cancel");
            await activate("result.1.export");
            await activate("export.artifact");
            return [request.result === first, request.name, Boolean(control("export.artifact.attribution"))];
        })()
    `);
    assert.equal(correctResult, true);
    assert.match(name, /-sources\.png$/u);
    assert.equal(secondHasAttribution, false);
    assert.deepEqual(failures, []);
});

test("export and continue resumes the original close action after every retained result is saved", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.savedNames = [];
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({
                write: async () => {},
                close: async () => { savedNames.push(suggestedName); },
            }),
        });
    `);
    const saved = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            await complete(first);
            const second = await stack();
            await complete(second);
            await activateFile("project.close");
            await activate("export.before-transition");
            await until(() => control("export.queue")?.textContent === "Result 1 of 2");
            await activate("export.confirm");
            await until(() => last("export")?.result === first);
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            await until(() => control("export.queue")?.textContent === "Result 2 of 2");
            if (!unsaved()) throw new Error("The close action must still protect the other result.");
            await activate("export.confirm");
            await until(() => last("export")?.result === second);
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([2]) });
            await until(() => last("drop-results") && !unsaved());
            return savedNames;
        })()
    `);
    assert.equal(saved.length, 2);
    assert.notEqual(saved[0], saved[1]);
    assert.deepEqual(failures, []);
});

test("replacing an earlier file removes its receipt and keeps the close action waiting for that result", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        const handle = () => ({
            name: "stack.tif",
            isSameEntry(other) { return other === this; },
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
        const firstFolder = handle();
        const secondFolder = handle();
        let picks = 0;
        window.showSaveFilePicker = async () => ++picks <= 2 ? firstFolder : secondFolder;
    `);
    assert.equal(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            await complete(first);
            const second = await stack();
            await complete(second);
            await activateFile("project.close");
            await activate("export.before-transition");
            const write = async result => {
                await activate("export.confirm");
                await until(() => last("export")?.result === result);
                reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            };
            await write(first);
            await write(second);
            await until(() => last("drop-results") || control("export.status")?.textContent.includes("previous export"));
            if (last("drop-results") || !unsaved()) throw new Error("Replacing the only receipt cannot permit leaving.");
            await write(first);
            await until(() => last("drop-results"));
            return !unsaved();
        })()
    `), true);
    assert.deepEqual(failures, []);
});

test("opening a recent folder preserves the current unsaved result", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, 'window.showDirectoryPicker = async () => window.selectedFolder;');
    const result = await evaluate(`
        (async () => {
            const stored = await navigator.storage.getDirectory();
            window.selectedFolder = await stored.getDirectoryHandle("Fern", { create: true });
            const data = await pixels();
            for (const name of ["image-01.png", "image-02.png"]) {
                const file = await selectedFolder.getFileHandle(name, { create: true });
                const writer = await file.createWritable();
                await writer.write(data);
                await writer.close();
            }
            await activateFile("import.folder");
            await until(() => control("frames.count")?.textContent === "2 frames");
            await activate("project.new");
            await loadFixtureFrames();
            await complete(await stack());
            const name = control("result.0").getAttribute("aria-label");
            await activateFile("recent.open");
            await activate("recent.folder.0");
            await until(() => control("project.tab.3")?.getAttribute("aria-selected") === "true");
            const opened = control("frames.count").textContent;
            await activate("project.tab.2");
            await until(() => control("result.0")?.getAttribute("aria-label") === name);
            return [opened, Boolean(control("confirmation.dialog")), unsaved()];
        })()
    `);
    assert.deepEqual(result, ["2 frames", false, true]);
    assert.deepEqual(failures, []);
});

test("Retouch pins an original independently of Compare and keeps the edited export after leaving", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            reply(await retouchState(id, 1, [1, 2], true));
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            const source = control("retouch.source.original.0");
            const before = control("retouch.compare.before");
            if (!source || !before) return false;
            await activate("retouch.compare.before");
            await activate("retouch.source.original.0");
            await until(() => last("retouch-input")?.input?.action === "capture");
            const kept = control("retouch.compare.before")?.getAttribute("aria-pressed") === "true";
            await activate("mode.retouch");
            await activate("export.start");
            return [kept, control("export.artifact")?.getAttribute("aria-valuetext")];
        })()
    `), [true, "Flattened photo"]);
});

test("Retouch opens to a comparison and keeps its project commands in File", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const generation = await stack();
            await complete(generation);
            const projectBeforeRetouch = Boolean(control("retouch.open"));
            await activate("mode.retouch");
            const fixture = await retouchState(generation, 0, [0, 1], false);
            reply(fixture);
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            await activate("retouch.view");
            await activate("retouch.view.changes");
            await until(() => last("retouch-input")?.input?.text === "changes");
            reply({ ...fixture, state: { ...fixture.state, workspace_view: "changes" } });
            await until(() => control("retouch.view")?.getAttribute("aria-valuetext") === "Changes only");
            reply(fixture);
            await until(() => control("retouch.view")?.getAttribute("aria-valuetext") === "Edited image");
            const workspace = [
                projectBeforeRetouch, Boolean(control("retouch.original")),
                Boolean(control("retouch.tool.clone")), Boolean(control("retouch.view")),
                Boolean(control("project.save")), Boolean(control("retouch.donor")),
                Boolean(control("retouch.depth")), Boolean(control("retouch.split")),
                Boolean(control("retouch.rebuild")), Boolean(control("retouch.frame_range")),
                Boolean(control("frames.count")),
            ];
            await activate("file.menu");
            await until(() => control("project.save"));
            return [...workspace, !control("project.save").disabled, Boolean(control("retouch.portable"))];
        })()
    `), [false, true, true, true, false, false, false, false, true, true, false, true, false]);
    assert.deepEqual(failures, []);
});

test("Retouch allows space-drag in either pane and shows actions for the chosen tool", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    const [edited, original] = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            window.retFixture = await retouchState(id, 0, [0, 1], false);
            reply(retFixture);
            await until(() => control("retouch.original") && control("retouch.size"));
            await activate("viewer.zoom_in");
            await until(() => !viewerFit());
            const center = name => {
                const rect = control(name).getBoundingClientRect();
                return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
            };
            return [center("viewer"), center("retouch.original")];
        })()
    `);
    const hover = point => page("Input.dispatchMouseEvent", { ...point, type: "mouseMoved", button: "none" });
    const space = { key: " ", code: "Space", windowsVirtualKeyCode: 32 };
    await page("Input.dispatchMouseEvent", { ...original, type: "mousePressed", button: "left", clickCount: 1 });
    await page("Input.dispatchMouseEvent", { ...original, type: "mouseReleased", button: "left", clickCount: 1 });
    await hover(edited);
    await page("Input.dispatchKeyEvent", { type: "keyDown", text: " ", ...space });
    await evaluate('until(() => getComputedStyle(document.querySelector("#canvas")).cursor === "grab")');
    await hover(original);
    await evaluate('until(() => getComputedStyle(document.querySelector("#canvas")).cursor === "grab")');
    const center = await evaluate('viewerCenter()');
    await page("Input.dispatchMouseEvent", { ...original, type: "mousePressed", button: "left", clickCount: 1 });
    await page("Input.dispatchMouseEvent", { x: original.x + 25, y: original.y, type: "mouseMoved", button: "left", buttons: 1 });
    await page("Input.dispatchMouseEvent", { x: original.x + 25, y: original.y, type: "mouseReleased", button: "left", clickCount: 1 });
    await page("Input.dispatchKeyEvent", { type: "keyUp", ...space });
    await evaluate('until(() => !["grab", "grabbing"].includes(getComputedStyle(document.querySelector("#canvas")).cursor))');
    assert.notDeepEqual(await evaluate('viewerCenter()'), center);
    assert.equal(await evaluate('requests.some(r => r.input?.action === "down")'), false);
    assert.deepEqual(await evaluate(`
        (async () => {
            await activate("retouch.tool.rectangle");
            await until(() => last("retouch-input")?.input?.text === "rectangle");
            reply({ ...retFixture, state: { ...retFixture.state, workspace_tool: "rectangle" } });
            await until(() => !control("retouch.size"));
            const before = control("retouch.rebuild").disabled;
            const selected = { ...retFixture, state: { ...retFixture.state, workspace_tool: "rectangle", selection: true } };
            reply(selected);
            await activate("retouch.rebuild");
            await until(() => last("retouch-restack"));
            const { frames, method, apply } = last("retouch-restack");
            reply(selected);
            await activate("retouch.background");
            await until(() => last("retouch-background"));
            const applyWhileComputing = Boolean(control("retouch.background_apply"));
            reply({ ...selected, state: { ...selected.state, background_preview: true } });
            await until(() => control("retouch.background_apply") && control("retouch.background_cancel"));
            await activate("retouch.background_apply");
            await until(() => last("retouch-input")?.input?.action === "background");
            return [before, frames, method, apply, applyWhileComputing, last("retouch-input").input.text];
        })()
    `), [true, "", "parfait", true, false, "apply"]);
    assert.deepEqual(failures, []);
});

test("Retouch keeps screen sizes across zoom and sends the zoom with a stroke", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    const center = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0], false);
            reply({ ...fixture, state: { ...fixture.state, workspace_tool: "heal" } });
            await activate("retouch.brush_options");
            await until(() => control("retouch.radius"));
            const { x, y, width, height } = control("viewer").getBoundingClientRect();
            return { x: x + width / 2, y: y + height / 2 };
        })()
    `);
    const strokeZoom = async () => {
        const before = await evaluate('requests.filter(r => r.input?.action === "down").length');
        await page("Input.dispatchMouseEvent", { ...center, type: "mousePressed", button: "left", clickCount: 1 });
        await page("Input.dispatchMouseEvent", { ...center, type: "mouseReleased", button: "left", clickCount: 1 });
        return evaluate(`until(() => requests.filter(r => r.input?.action === "down").length > ${before})
            .then(() => requests.findLast(r => r.input?.action === "down").input.zoom ?? null)`);
    };
    const fitZoom = await strokeZoom();
    const before = await evaluate("viewerZoom()");
    await evaluate('activate("viewer.zoom_in")');
    await evaluate(`until(() => viewerZoom() > ${before})`);
    const detailZoom = await strokeZoom();
    assert.ok(fitZoom > 0 && detailZoom > fitZoom, JSON.stringify({ fitZoom, detailZoom }));
    assert.equal(Math.round(detailZoom * 100), await evaluate("viewerZoom()"));

    const { nodes } = await page("Accessibility.getFullAXTree");
    for (const [id, label, size, command] of [
        ["retouch.size", "Brush size", 30, "size"],
        ["retouch.radius", "Detail scale", 4, "radius"],
    ]) {
        const slider = nodes.find(node => node.role?.value === "slider" && node.name?.value === label);
        assert.equal(Number(slider?.value?.value), size);
        assert.match(slider?.description?.value ?? "", /on screen in pixels/);
        await evaluate(`control("${id}").focus()`);
        await pressKey(page, "ArrowRight", "ArrowRight", 39);
        await evaluate(`until(() => last("retouch-input")?.input?.text === "${command}")`);
        assert.equal(await evaluate('last("retouch-input").input.numbers[0]'), size + 1);
    }
    assert.deepEqual(failures, []);
});

test("Retouch keeps the chosen tool settings in its toolbar on a narrow browser", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 780, deviceScaleFactor: 2, mobile: true });
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            reply(fixture);
            await until(() => control("retouch.brush_options"));
            await activate("retouch.brush_options");
            const insideToolbar = id => {
                const rect = control(id)?.getBoundingClientRect();
                const toolbar = control("retouch.toolbar").getBoundingClientRect();
                return Boolean(rect && rect.left >= toolbar.left && rect.right <= toolbar.right
                    && rect.top >= toolbar.top && rect.bottom <= toolbar.bottom);
            };
            await until(() => control("retouch.hardness"));
            const brush = insideToolbar("retouch.hardness") && insideToolbar("retouch.brush_mode");
            await activate("retouch.tool.tone");
            reply({ ...fixture, state: { ...fixture.state, workspace_tool: "tone" } });
            await until(() => control("retouch.exposure"));
            return [brush, insideToolbar("retouch.exposure"), insideToolbar("retouch.saturation"),
                Boolean(control("retouch.hardness")), Boolean(control("retouch.brush_mode"))];
        })()
    `), [true, true, true, false, false]);
    assert.deepEqual(failures, []);
});

test("File opens a verified workfile and relinks the chosen original", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        const clickInput = HTMLInputElement.prototype.click;
        HTMLInputElement.prototype.click = function () {
            const name = this.accept.split(",").includes(".pancake") ? "repair.pancake"
                : this.accept.startsWith("image/") ? "original-b.png" : null;
            if (name === null) return clickInput.call(this);
            Object.defineProperty(this, "files", { value: [new File([new Uint8Array([1])], name)] });
            this.dispatchEvent(new Event("change"));
        };
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await activateFile("retouch.open");
            await until(() => last("retouch-project")?.operation === "open");
            const request = last("retouch-project");
            const stayedInWorkspace = !control("retouch.toolbar");
            const fixture = await retouchState(request.document, 0, [0, 1], false);
            fixture.state.captures = ["original-a.png", "original-b.png"];
            reply({ ...fixture, opening: true });
            await until(() => control("retouch.toolbar") && control("retouch.original"));
            await activate("file.menu");
            await until(() => control("project.save"));
            const canSave = !control("project.save").disabled;
            await activate("retouch.relink");
            await activate("retouch.capture.1");
            await until(() => last("retouch-project")?.operation === "relink");
            const linked = last("retouch-project");
            return [request.file.name, stayedInWorkspace, canSave, linked.frame, linked.file.name];
        })()
    `), ["repair.pancake", true, true, 1, "original-b.png"]);
    assert.deepEqual(failures, []);
});

test("leaving a workspace saves the exact Retouch project revision before its fused images", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({
                write: async () => {},
                close: async () => {},
            }),
        });
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const generation = await stack();
            await complete(generation);
            await activate("mode.retouch");
            const retouch = await retouchState(generation, 4, [4, 1], true);
            reply(retouch);
            await activateFile("project.close");
            await activate("export.before-transition");
            await activate("export.confirm");
            await until(() => last("retouch-export")?.artifact?.kind === "project");
            const project = last("retouch-export");
            const protectedEdit = unsaved() && !last("export") && !last("drop-results");
            reply({ type: "retouch-file", id: project.id, document: generation, revision: 4,
                savePoint: [4, 1], bytes: new Uint8Array([1]) });
            await until(() => last("retouch-saved"));
            reply({ ...retouch, dirty: false });
            await activate("export.confirm");
            await until(() => last("export")?.result === generation);
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            await until(() => last("drop-results"));
            return [project.savePoint, last("retouch-saved").savePoint, protectedEdit, unsaved()];
        })()
    `), [[4, 1], [4, 1], true, false]);
    assert.deepEqual(failures, []);
});

test("replacing a confirmed workfile keeps the other Retouch project in the leave sequence", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        const handle = () => ({
            name: "repair.pancake",
            isSameEntry(other) { return other === this; },
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
        const firstFolder = handle();
        const secondFolder = handle();
        let picks = 0;
        window.showSaveFilePicker = async () => ++picks <= 2 ? firstFolder : secondFolder;
    `);
    assert.equal(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const first = await stack();
            await complete(first);
            const second = await stack();
            await complete(second);
            await activate("mode.retouch");
            reply(await retouchState(first, 4, [4, 1], true));
            reply(await retouchState(second, 5, [5, 1], true));
            await activateFile("project.close");
            await activate("export.before-transition");
            const write = async (generation, revision) => {
                await activate("export.confirm");
                await until(() => last("retouch-export")?.document === generation);
                reply({ type: "retouch-file", id: last("retouch-export").id, document: generation, revision,
                    savePoint: [revision, 1], bytes: new Uint8Array([1]) });
            };
            await write(first, 4);
            await write(second, 5);
            await until(() => control("export.summary")?.textContent.includes("Retouch revision 4"));
            if (!control("export.status")?.textContent.includes("workfile was replaced")) {
                throw new Error("The retry must explain which saved workfile was replaced.");
            }
            await write(first, 4);
            await until(() => control("export.queue")?.textContent === "Result 1 of 2");
            return !last("drop-results") && unsaved();
        })()
    `), true);
    assert.deepEqual(failures, []);
});

test("acknowledging an ordinary project download leaves newer edits protected", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const generation = await stack();
            await complete(generation);
            await startExport();
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            await until(() => !unsaved());
            await activate("export.cancel");
            window.showSaveFilePicker = undefined;
            await activate("mode.retouch");
            const standalone = 0xffffffff;
            reply({ ...await retouchState(standalone, 4, [4, 1], true),
                opening: true, projectName: "Specimen study.pancake" });
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            await activate("mode.retouch");
            await until(() => !control("retouch.status"));
            await activateFile("project.save");
            await until(() => control("export.result")?.textContent === "Save project" &&
                control("export.summary")?.textContent.startsWith("Specimen study.pancake · Retouch revision 4 ·"));
            await activate("export.confirm");
            await until(() => last("retouch-export")?.artifact.kind === "project");
            const request = last("retouch-export");
            reply({ type: "retouch-prepared", id: request.id, document: standalone, before: [4, 1], after: [4, 2] });
            reply(await retouchState(standalone, 4, [4, 2], true));
            reply({ type: "retouch-file", id: request.id, document: standalone, revision: 4,
                savePoint: [4, 2], bytes: new Uint8Array([1]) });
            await until(() => control("export.status")?.textContent.startsWith("Download requested"));
            if (last("retouch-saved")) throw new Error("A download request must not clear the guard.");
            reply(await retouchState(standalone, 5, [5, 1], true));
            await activate("export.acknowledge");
            await until(() => !control("export.acknowledge"));
            return [last("retouch-saved").savePoint, unsaved(), control("export.status").textContent.startsWith("Download requested")];
        })()
    `), [[4, 2], true, true]);
    assert.deepEqual(failures, []);
});

test("a transition waits for explicit acknowledgement of an unconfirmed download", { timeout: 40_000 }, async (t) => {
    const { evaluate, tools, failures } = await openFixture(t, 'window.showSaveFilePicker = undefined;');
    await tools.call("Browser.setDownloadBehavior", { behavior: "deny" });
    assert.equal(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await activateFile("project.close");
            await activate("export.before-transition");
            await activate("export.confirm");
            await until(() => last("export"));
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1]) });
            await until(() => control("export.status")?.textContent.startsWith("Download requested"));
            if (last("drop-results") || !unsaved()) throw new Error("A download request cannot confirm delivery.");
            await activate("export.acknowledge");
            await until(() => last("drop-results"));
            return unsaved();
        })()
    `), false);
    assert.deepEqual(failures, []);
});

test("cancelling an export ignores the stale encoder reply and preserves the draft", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, `
        window.showSaveFilePicker = async () => ({
            name: "cancelled.tif",
            createWritable: async () => { window.writeStarted = true; },
        });
    `);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            await complete(await stack());
            await startExport();
            const request = last("export");
            await activate("export.cancel");
            await until(() => control("export.status")?.textContent === "Export cancelled.");
            reply({ type: "export", id: request.id, bytes: new Uint8Array([1]) });
            await Promise.resolve();
            return [Boolean(window.writeStarted), Boolean(control("export.sheet")), unsaved()];
        })()
    `), [false, true, true]);
    assert.deepEqual(failures, []);
});

test("sponsor prompts count retained successes and honor an opt-out across reloads", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, tools, failures } = await openFixture(t);
    const key = "pancake-prompt:sponsor-after-five-stacks";
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const failed = await stack();
            reply({ type: "stack-error", id: failed, message: "Fixture stack failed" });
            await statusIs("Stack failed");
            for (let n = 0; n < 5; n++) await complete(await stack());
            await activate("sponsor.notice");
            await activate("sponsor.opt_out");
            await activate("sponsor.later");
            await activateFile("project.close");
            await activate("dialog.discard_close");
            await until(() => control("frames.count")?.textContent === "0 frames");
        })()
    `);
    assert.equal(await evaluate(`localStorage.getItem("${key}:opt-out")`), "true");
    const loaded = tools.event("Page.loadEventFired");
    await page("Page.reload");
    await loaded;
    await evaluate(controls + fixtures);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            for (let n = 0; n < 5; n++) await complete(await stack());
            await navigator.locks.request("${key}", () => {});
        })()
    `);
    assert.equal(await evaluate('Boolean(control("sponsor.notice"))'), false);
    assert.deepEqual(failures, []);
});

test("recent folders open independent brackets and clearing history preserves them", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openFixture(t, 'window.showDirectoryPicker = async () => window.selectedFolder;');
    const observed = await evaluate(`
        (async () => {
            const root = await navigator.storage.getDirectory();
            for (const [index, name] of ["first", "second"].entries()) {
                window.selectedFolder = await root.getDirectoryHandle(name, { create: true });
                for (let frame = 0; frame <= index; frame++) {
                    await selectedFolder.getFileHandle(name + frame + ".png", { create: true });
                }
                if (index === 0) await activate("toolbar.import.folder");
                else await activateFile("import.folder");
                await until(() => control("frames.count")?.textContent === (index === 0 ? "1 frame" : "2 frames"));
            }
            await activateFile("recent.open");
            await activate("recent.folder.1");
            await until(() => control("project.tab.3")?.getAttribute("aria-selected") === "true");
            await activateFile("recent.open");
            await until(() => control("recent.folder.1"));
            const folders = names('[data-slint-id^="recent.folder."]').sort();
            await activate("recent.clear");
            await until(() => control("frames.count")?.textContent === "1 frame");
            const retained = Boolean(control("project.tab.1") && control("project.tab.2") && control("project.tab.3"));
            await activateFile("recent.open");
            await until(() => control("recent.empty"));
            return [folders, retained];
        })()
    `);
    assert.deepEqual(observed, [["first", "second"], true]);
    assert.deepEqual(failures, []);
});


test("the real Wasm worker supplies separate thumbnail and high-DPI viewer rasters", { timeout: 40_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t);
    const sizes = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js?sources"), { type: "module" });
            try {
                const fileBlob = await fetch("./fixtures/focus-far.png").then(response => response.blob());
                const file = new File([fileBlob], "frame.png");
                const images = new Map();
                const result = new Promise((resolve, reject) => {
                    worker.addEventListener("error", event => reject(new Error(event.message)), { once: true });
                    worker.addEventListener("message", ({ data }) => {
                        if (data.type === "preview-error") reject(new Error(data.message));
                        if (!data.bytes) return;
                        images.set(data.type, [data.previewWidth, data.previewHeight, data.bytes.length]);
                        if (images.size === 2) resolve([images.get("thumbnail"), images.get("preview")]);
                    });
                });
                worker.postMessage({ type: "thumbnail", id: 1, file });
                worker.postMessage({ type: "preview", id: 2, file, target: "source", viewport: [1590, 1120] });
                return await result;
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.deepEqual(sizes, [[96, 64, 96 * 64 * 4], [192, 128, 192 * 128 * 4]]);
    assert.deepEqual(failures, []);
});

test("the packaged worker preserves methods, checkpoints, crops, and precise codecs on a hardware WebGPU adapter", { timeout: 150_000 }, async (t) => {
    const { evaluate, page, profile, network, origin, failures } = await openBrowser(t);
    const raw = join(profile, "second.dng");
    const rawSource = join(workspace, "tests/data/bayer-pattern.dng");
    await writeFile(raw, await readFile(rawSource));
    const { root } = await page("DOM.getDocument");
    const { nodeId } = await page("DOM.querySelector", { nodeId: root.nodeId, selector: "#files" });
    // A separate file input keeps this worker test independent of the user-facing import test.
    await evaluate('document.body.append(Object.assign(document.createElement("input"), { id: "codec-files", type: "file", multiple: true }))');
    assert.ok(nodeId);
    const fixturePicker = await page("DOM.querySelector", { nodeId: root.nodeId, selector: "#codec-files" });
    const fixture = name => join(workspace, "tests/data", name);
    await page("DOM.setFileInputFiles", {
        nodeId: fixturePicker.nodeId, files: [fixture("tiled-rgb16-zip.tif"), fixture("tiled-rgb16-old-deflate.tif"), rawSource, raw],
    });
    const report = await evaluate(`
        (async () => {
            const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
            if (!adapter || adapter.info.isFallbackAdapter) throw new Error("Chromium needs a hardware WebGPU adapter.");
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const queue = [];
            let notify;
            worker.onmessage = ({ data }) => {
                queue.push(data);
                notify?.();
            };
            const receive = async predicate => {
                for (;;) {
                    const index = queue.findIndex(data => predicate(data) ||
                        ["unavailable", "stack-error", "operation-error", "result-effect-error", "control-error"].includes(data.type));
                    if (index >= 0) {
                        const [data] = queue.splice(index, 1);
                        if (data.message) throw new Error(data.message);
                        return data;
                    }
                    await new Promise(resolve => { notify = resolve; });
                    notify = null;
                }
            };
            const png = async name => {
                const blob = await fetch("./fixtures/" + name).then(response => response.blob());
                return new File([blob], name);
            };
            let serial = 0;
            const begin = (files, method, alignment = "off", auto_crop = false) => {
                const id = ++serial;
                worker.postMessage({ type: "stack", id, files, settings: { method, alignment, auto_crop } });
                return id;
            };
            const result = id => receive(data => data.type === "result" && data.id === id);
            const exported = async id => {
                const request = ++serial;
                worker.postMessage({
                    type: "export", id: request, result: id, name: "stack.tif",
                    artifact: { kind: "image", suffix: "tif", depth: "16", quality: 95 },
                });
                const data = await receive(data => data.type === "export" && data.id === request);
                return Array.from(data.bytes);
            };
            const control = (type, id) => worker.postMessage({ type, id });
            try {
                await receive(data => data.type === "ready");
                worker.postMessage({ type: "preview-viewport", viewport: [192, 128] });
                const files = await Promise.all(["focus-far.png", "focus-near.png"].map(png));
                const baseline = await result(begin(files, "parfait"));
                const raster = await exported(baseline.id);
                const exposure = await result(begin(files, "exposure_fusion", "auto"));
                const diagnostics = [];
                for (const mode of ["depth", "wiggle"]) {
                    const id = ++serial;
                    worker.postMessage({ type: "result-effect", id, result: baseline.id, mode, viewport: [192, 128],
                        turn: 0.125, magnitude: 0.05, pivot: 0.5 });
                    const effect = await receive(data => data.type === "result-effect" && data.id === id);
                    let low = 255, high = 0;
                    for (let i = 0; i < effect.bytes.length; i += 4) {
                        low = Math.min(low, effect.bytes[i]);
                        high = Math.max(high, effect.bytes[i]);
                    }
                    diagnostics.push([effect.width, effect.height, high - low]);
                }
                const live = queue.some(data => data.type === "live-preview" && data.id === baseline.id);
                for (const action of ["resume", "cancel"]) {
                    const id = begin(files, "parfait");
                    await receive(data => data.type === "job-state" && data.id === id && data.snapshot.can_pause);
                    control("pause", id);
                    await receive(data => data.type === "job-state" && data.id === id && data.snapshot.pause_acknowledged);
                    control(action, id);
                    if (action === "resume") await result(id);
                    else await receive(data => data.type === "cancelled" && data.id === id);
                }
                const original = await createImageBitmap(files[0]);
                const canvas = Object.assign(document.createElement("canvas"), { width: original.width, height: original.height });
                canvas.getContext("2d").drawImage(original, 18, 0);
                const shifted = new File([await new Promise(resolve => canvas.toBlob(resolve))], "shifted.png");
                original.close();
                const uncropped = await result(begin([files[0], shifted], "parfait", "auto"));
                const cropped = await result(begin([files[0], shifted], "parfait", "auto", true));
                const [tiffA, tiffB, rawA, rawB] = id("codec-files").files;
                worker.postMessage({ type: "clear" });
                const tiled = await result(begin([tiffA, tiffB], "parfait"));
                const tiledRaster = await exported(tiled.id);
                const developed = await result(begin([rawA, rawB], "parfait"));
                return { raster, exposure: exposure.geometry, diagnostics, live, tiledRaster, developed: developed.geometry,
                    uncropped: uncropped.geometry, cropped: cropped.geometry };
            } finally {
                worker.terminate();
            }
        })()
    `);
    const raster = tiff16Contents(Buffer.from(report.raster));
    assert.equal(report.exposure.width, raster.width);
    assert.equal(report.exposure.height, raster.height);
    assert.ok(report.live);
    assert.ok(report.diagnostics[0][2] > 80, "near and far focus have distinct depth estimates");
    assert.deepEqual(report.diagnostics[1].slice(0, 2), [raster.width, raster.height]);
    assert.ok(report.cropped.width < report.uncropped.width);
    assert.ok(report.cropped.height <= report.uncropped.height);
    const tiled = tiff16Contents(Buffer.from(report.tiledRaster));
    assert.deepEqual([tiled.width, tiled.height], [257, 259]);
    assert.ok(tiled.samples.some(sample => sample > 0 && sample % 257 !== 0));
    assert.ok(report.developed.width >= 16 && report.developed.height >= 16);
    if (process.env.PANCAKE_NATIVE_CLI) {
        const reference = join(profile, "reference.tiff");
        const originals = ["focus-far.png", "focus-near.png"].map(name => join(fixtureFrames, name));
        await promisify(execFile)(process.env.PANCAKE_NATIVE_CLI, [
            "--device", "cpu", "--method", "parfait", "--alignment-mode", "off", "--bit-depth", "16",
            "--output", reference, "--input", ...originals,
        ]);
        const expected = tiff16Contents(await readFile(reference));
        assert.deepEqual([raster.width, raster.height], [expected.width, expected.height]);
        const maxDifference = raster.samples.reduce((largest, code, index) => Math.max(largest, Math.abs(code - expected.samples[index])), 0);
        assert.ok(maxDifference <= 1, `browser and native RGB16 differ by ${maxDifference} codes`);
        t.diagnostic(`Native CPU and Chromium WebGPU differ by at most ${maxDifference} RGB16 code.`);
    }
    assert.deepEqual(failures, []);
    assert.ok(network.filter(({ url }) => url.startsWith("http")).every(({ method, url }) => (
        method === "GET" && new URL(url).origin === origin
    )));
});

test("a 40-frame Auto stack publishes live results and checkpoints on a hardware WebGPU adapter", { timeout: 240_000 }, async (t) => {
    const { evaluate, failures } = await openBrowser(t);
    const report = await evaluate(`
        (async () => {
            const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
            if (!adapter || adapter.info.isFallbackAdapter) throw new Error("Chromium needs a hardware WebGPU adapter.");
            const width = 3072, height = 2048, total = 40;
            const scene = new OffscreenCanvas(width, height);
            const painter = scene.getContext("2d");
            painter.fillStyle = "#626b71";
            painter.fillRect(0, 0, width, height);
            let seed = 771;
            const number = () => {
                seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
                return seed / 0x100000000;
            };
            for (let i = 0; i < 300; ++i) {
                const code = 24 + Math.floor(number() * 205);
                painter.fillStyle = "rgb(" + code + " " + code + " " + code + ")";
                painter.beginPath();
                painter.ellipse(number() * width, number() * height, 5 + number() * 89,
                    7 + number() * 61, number() * 6, 0, 2 * Math.PI);
                painter.fill();
            }
            const capture = new OffscreenCanvas(width, height);
            const context = capture.getContext("2d");
            const originals = [];
            for (let i = 0; i < 8; ++i) {
                context.fillStyle = "#626b71";
                context.fillRect(0, 0, width, height);
                if (i > 0) context.drawImage(scene, 0.65 * (i - 1), -0.37 * (i - 1));
                originals.push(await capture.convertToBlob());
            }
            const files = Array.from({ length: total }, (_, index) =>
                new File([originals[index === 19 ? 0 : 1 + index % 7]], "frame-" + index + ".png"));
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const queue = [];
            let notify;
            worker.onmessage = ({ data }) => { queue.push(data); notify?.(); };
            const receive = async predicate => {
                for (;;) {
                    const index = queue.findIndex(data => predicate(data) || data.type === "unavailable"
                        || data.type.endsWith("-error"));
                    if (index >= 0) {
                        const [data] = queue.splice(index, 1);
                        if (data.message) throw new Error(data.message);
                        return data;
                    }
                    await new Promise(resolve => { notify = resolve; });
                    notify = null;
                }
            };
            const begin = id => worker.postMessage({ type: "stack", id, files, settings: {
                method: "parfait", alignment: "auto", alignment_reference: "auto", alignment_resampling: "cubic",
            } });
            const control = (type, id) => worker.postMessage({ type, id });
            const preview = id => receive(data => data.id === id && data.type === "live-preview");
            try {
                const ready = await receive(data => data.type === "ready");
                worker.postMessage({ type: "preview-viewport", viewport: [640, 480] });
                const start = performance.now();
                begin(1);
                await preview(1);
                const firstPreviewMs = performance.now() - start;
                const paused = performance.now();
                control("pause", 1);
                await receive(data => data.id === 1 && data.type === "job-state" && data.snapshot.pause_acknowledged);
                const pauseAckMs = performance.now() - paused;
                control("resume", 1);
                const completed = await receive(data => data.id === 1 && data.type === "result");
                const stackMs = performance.now() - start;
                begin(2);
                await preview(2);
                const cancelled = performance.now();
                control("cancel", 2);
                await receive(data => data.id === 2 && data.type === "cancelled");
                return { frames: completed.review.frames.length,
                    canvas: completed.review.canvas, flatIssue: completed.review.frames[19].issue,
                    firstPreviewMs, pauseAckMs, stackMs, cancelAckMs: performance.now() - cancelled,
                    maxBufferBytes: ready.maxBufferBytes };
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.equal(report.frames, 40);
    assert.deepEqual(report.canvas, [3072, 2048]);
    assert.equal(report.flatIssue, "low-detail");
    assert.ok(report.firstPreviewMs < report.stackMs);
    assert.deepEqual(failures, []);
    t.diagnostic(JSON.stringify(report));
});

test("browser hover keeps the confirmed raster until the next detailed preview arrives", { timeout: 40_000 }, async (t) => {
    const { evaluate, page, failures } = await openFixture(t);
    await evaluate(`
        (async () => {
            const data = await pixels();
            dropFiles(["frame-a.png", "frame-b.png", "frame-c.png"].map(name => new File([data], name)));
            await until(() => control("frames.count")?.textContent === "3 frames");
            await renderOriginal(last("preview"));
            await until(() => viewerHasImage());
        })()
    `);
    const hover = async name => {
        const [x, y] = await evaluate(`(() => {
            const box = frameNamed(${JSON.stringify(name)}).getBoundingClientRect();
            return [box.x + box.width / 2, box.y + box.height / 2];
        })()`);
        await page("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
        await evaluate(`until(() => last("preview").target === "hover" && last("preview").file.name === ${JSON.stringify(name)})`);
    };
    await hover("frame-b.png");
    await evaluate(`renderOriginal(last("preview")).then(() =>
        until(() => control("viewer.live-caption")?.textContent === "Hover preview · frame-b.png"))`);
    await hover("frame-c.png");
    assert.equal(await evaluate('control("viewer.live-caption").textContent'), "Hover preview · frame-b.png");
    await evaluate(`renderOriginal(last("preview")).then(() =>
        until(() => control("viewer.live-caption")?.textContent === "Hover preview · frame-c.png"))`);
    assert.deepEqual(failures, []);
});

test("Retouch rejects changed files before their first admission", { timeout: 45_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    const actual = await evaluate(`
        (async () => {
            const { default: init, BrowserStacker } = await import(runtimeAsset("engine.js"));
            await init();
            const frame = async (name, color) => {
                const canvas = new OffscreenCanvas(32, 32);
                const context = canvas.getContext("2d");
                context.fillStyle = color;
                context.fillRect(0, 0, canvas.width, canvas.height);
                return new File([await canvas.convertToBlob()], name);
            };
            const near = await frame("near.png", "black");
            const far = await frame("far.png", "white");
            const newNear = new File([far], near.name);
            const stacker = await BrowserStacker.open();
            const task = stacker.start([near, far], JSON.stringify({ method: "parfait" }), () => {});
            const image = await task.done;
            const editor = image.retouch();
            try {
                const recorded = JSON.parse(image.provenance()).sources[0];
                const known = Array.from(editor.known_fingerprint(0));
                let refused = false;
                try {
                    await editor.admit_frame(image, stacker, 0, newNear);
                } catch (error) {
                    refused = String(error).includes("differs");
                }
                const donor = await editor.admit_frame(image, stacker, 0, near);
                return [known.length === 32 && known.every((value, i) => value === recorded[i]), refused, donor];
            } finally {
                editor.free();
                image.free();
                task.free();
                stacker.free();
            }
        })()
    `);
    assert.deepEqual(actual, [true, true, 1]);
});

test("the Retouch worker paints, undoes, saves and reopens the same revision", { timeout: 90_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, [
        "--enable-unsafe-webgpu", "--use-webgpu-adapter=swiftshader",
        "--enable-unsafe-swiftshader", "--use-angle=swiftshader",
    ]);
    const result = await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            try {
                const wait = (...types) => new Promise((resolve, reject) => {
                    worker.onmessage = ({ data }) => {
                        if (types.some(type => typeof type === 'function' ? type(data) : type === data.type)) resolve(data);
                        else if (data.type.endsWith("-error")) reject(new Error(data.message));
                    };
                    worker.onerror = ({ message }) => reject(new Error(message));
                });
                const request = (message, type) => {
                    const done = wait(type);
                    worker.postMessage(message);
                    return done;
                };
                const ready = await wait("ready", "unavailable");
                if (ready.type !== "ready") throw new Error(ready.message);
                const frame = async (name, color) => {
                    const canvas = new OffscreenCanvas(32, 32);
                    const context = canvas.getContext("2d");
                    context.fillStyle = color;
                    context.fillRect(0, 0, 32, 32);
                    return new File([await canvas.convertToBlob()], name, { type: "image/png" });
                };
                const files = [await frame("near.png", "#000000"), await frame("far.png", "#ffffff")];
                const bounds = { document: 7, result: 7, viewport: [32, 32] };
                const settings = { method: "parfait" };
                const stack = await request({ type: "stack", id: 7, settings, files }, "result");
                const recipe = { settings, frames: files.map(file => ({ path: file.name, included: true })) };
                const geometry = { crop: [stack.geometry.x || 0, stack.geometry.y || 0, stack.geometry.width, stack.geometry.height],
                    review: stack.review, provenance: stack.provenance, depth_bytes: stack.geometry.depthBytes };
                const project = { format: "pancake-stack-project/1", name: "Repairs", recipe,
                    variants: [{ name: "Parfait", recipe, geometry }] };
                const started = await request({ type: "retouch-start", project, ...bounds }, "retouch-state");
                const edit = (action, text, numbers = [16, 16, 1]) =>
                    ({ type: "retouch-input", ...bounds, input: { action, text, numbers } });
                const draft = await request(edit("down", ""), "retouch-state");
                if (draft.state.revision !== 0) throw new Error("A draft published a revision.");
                const painted = await request(edit("up", ""), "retouch-state");
                const frameIndex = files.findIndex(file => painted.state.donors.includes(file.name));
                if (frameIndex < 0 || painted.state.donors.length !== 2) {
                    throw new Error("The brush should admit one original from the Parfait stack.");
                }
                const undone = await request(edit("history", "undo"), "retouch-state");
                const redone = await request(edit("history", "redo"), "retouch-state");
                const deliver = (artifact, name, savePoint, id, target = bounds) =>
                    request({ type: "retouch-export", ...target, artifact, name, savePoint, id }, "retouch-file");
                const file = await deliver({ kind: "project" }, "repairs.pancake", redone.savePoint, 9);
                const header = new DataView(file.bytes.buffer, file.bytes.byteOffset, file.bytes.byteLength);
                const manifestEnd = 44 + header.getUint32(8, true);
                if (file.bytes[6] !== 3 || file.bytes.length !== manifestEnd) {
                    throw new Error("A project containing only a source-brush mask has an unexpected image payload. " +
                        [file.bytes[6], file.bytes.length, manifestEnd].join(" / "));
                }
                const open = {
                    type: "retouch-project", document: 8, operation: "open", viewport: [32, 32],
                    file: new File([file.bytes], "repairs.pancake"),
                };
                const missing = await request(open, "retouch-needs-originals");
                if (!missing.message.includes("original")) throw new Error("Open did not ask for its originals.");
                const reopened = await request({ ...open, originals: files }, "retouch-state");
                const relink = {
                    type: "retouch-project", document: 8, operation: "relink",
                    frame: 1 - frameIndex, viewport: [32, 32],
                };
                const refused = await request({ ...relink, file: files[frameIndex] }, "retouch-error");
                const moved = new File([files[1 - frameIndex]], "relocated.png");
                const linked = await request({ ...relink, file: moved }, "retouch-state");
                const comparison = await request({
                    type: "retouch-view", ...bounds, detail: [8, 8, 16, 16],
                }, event => event.type === "retouch-comparison" && event.document === bounds.document && event.detailed);
                const bundle = await deliver({ kind: "patch-bundle" }, "patches.tar", file.savePoint, 10);
                const selected = await request(edit("layer", "select", [0, 0, 0]), "retouch-state");
                if (selected.state.layer !== 0) throw new Error("Selecting the repair layer must expose its mask.");
                const mask = await deliver({ kind: "layer-mask", index: 0 }, "layer-mask.png", selected.savePoint, 12);
                const image = await deliver({ kind: "image", suffix: "tif", depth: "16", quality: 95 }, "retouched.tiff", file.savePoint, 13);
                const layers = await deliver({ kind: "layered-tiff" }, "layers.tif", file.savePoint, 14);
                const rebuild = { ...bounds, document: 10 };
                await request({ type: "retouch-start", ...rebuild }, "retouch-state");
                const rebuilt = await request({
                    type: "retouch-restack", ...rebuild, frames: "", method: "", apply: true,
                }, "retouch-state");
                if (!(rebuilt.bytes[0] > 0 && rebuilt.bytes[0] < 255)) {
                    throw new Error("The default rebuild did not blend both originals with Parfait.");
                }
                const same = (a, b) => a.length === b.length && a.every((value, i) => value === b[i]);
                return [painted.state.layers.length, same(started.bytes, undone.bytes),
                    same(painted.bytes, redone.bytes), same(painted.bytes, reopened.bytes), reopened.dirty,
                    comparison.previewWidth, comparison.previewHeight, comparison.bytes[0] === (frameIndex === 0 ? 0 : 255),
                    new TextDecoder().decode(bundle.bytes.slice(257, 262)), reopened.state.captures.length,
                    refused.message.includes("differs"), linked.state.donors.length,
                    reopened.projectName,
                    Array.from(mask.bytes.slice(0, 8)), Array.from(image.bytes.slice(0, 4)),
                    Array.from(layers.bytes.slice(0, 4))];
            } finally {
                worker.terminate();
            }
        })()
    `);
    assert.deepEqual(result, [1, true, true, true, false, 16, 16, true, "ustar", 2, true, 3, "repairs.pancake",
        [137, 80, 78, 71, 13, 10, 26, 10], [73, 73, 42, 0], [73, 73, 42, 0]]);
});

test("frame review and deliberate repair sources run in the shared browser worker", { timeout: 60_000 }, async (t) => {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    assert.deepEqual(await evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const wait = (expected) => new Promise((resolve, reject) => {
                worker.onmessage = ({ data }) => {
                    if (data.type === expected) resolve(data);
                    else if (data.type.endsWith("-error") || data.type === "unavailable") reject(new Error(data.message));
                };
                worker.onerror = ({ message }) => reject(new Error(message));
            });
            const request = (message, expected) => {
                const result = wait(expected);
                worker.postMessage(message);
                return result;
            };
            try {
                await wait("ready");
                const files = await Promise.all(["focus-near.png", "focus-far.png"].map(async name =>
                    new File([await (await fetch("./fixtures/" + name)).blob()], name)));
                const sourceIds = [100, 101];
                const stack = { type: "stack", files, sourceIds };
                const preflight = await request({
                    ...stack, id: 20, settings: { check_frames: true, review_frame: 1, alignment: "auto", alignment_reference: "2" },
                }, "frame-review");
                await request({ ...stack, id: 21, settings: { method: "parfait" } }, "result");
                await request({ ...stack, id: 22, settings: { method: "exposure_fusion" } }, "result");
                const edit = { document: 21, result: 21, viewport: [192, 128] };
                await request({ ...edit, type: "retouch-start" }, "retouch-state");
                const chosen = await request({ ...edit, type: "retouch-input", input: {
                    action: "capture", text: "", numbers: [1, 0, 0],
                } }, "retouch-state");
                const alternate = await request({ ...edit, type: "retouch-alternate", alternate: 22 }, "retouch-state");
                const subset = await request({ ...edit, type: "retouch-restack", frames: "1", method: "parfait", apply: false }, "retouch-state");
                return [preflight.review.frames[1].status, preflight.preview[0],
                    preflight.bytes.length === 2 * 4 * preflight.preview[1] * preflight.preview[2],
                    chosen.state.pinned_donor, alternate.state.pinned_donor, subset.state.pinned_donor, subset.state.revision];
            } finally {
                worker.terminate();
            }
        })()
    `), ["reference", 1, true, "focus-far.png", "ExposureFusion result", "Parfait · 1 frames", 0]);
});

test("Retouch keeps stacking available until there is a result to edit", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t);
    await evaluate("loadFixtureFrames()");
    assert.deepEqual(await evaluate(`
        [control("mode.retouch").disabled, !control("stack.start").disabled]
    `), [true, true]);
});

test("Retouch keeps editing and saving in reach at phone width", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 390, height: 780, deviceScaleFactor: 1, mobile: true });
    const controls = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 1, [1, 2], true);
            reply(fixture);
            await until(() => control("retouch.size")?.matches(":enabled"));
            const visible = id => {
                const bounds = control(id)?.getBoundingClientRect();
                return Boolean(bounds && bounds.top >= 0 && bounds.bottom <= 780);
            };
            window.retouchFixture = fixture;
            return [
                Math.round(control("viewer").getBoundingClientRect().width),
                visible("retouch.status"), visible("retouch.undo"), visible("retouch.save-now"),
                Boolean(control("retouch.size-input")),
                control("retouch.active-tool")?.textContent,
                control("retouch.dirty")?.textContent,
            ];
        })()
    `);
    assert.deepEqual(controls, [390, true, true, true, true, "Stack brush", "Unsaved edits"]);
    await evaluate('activate("retouch.compare")');
    await evaluate('until(() => control("retouch.original"))');
    assert.ok(await evaluate('control("viewer").getBoundingClientRect().width < 200'));
});

test("Retouch source browsing reaches the end of a bracket without committing intermediate sources", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openFixture(t);
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            const captures = Array.from({length: 32}, (_, index) => (index + 1) + " · Capture " + (index + 1));
            reply({ ...fixture, state: { ...fixture.state, captures } });
            await until(() => control("retouch.donor_original")?.matches(":enabled"));
            control("retouch.donor_original").focus();
        })()
    `);
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate(`until(() => {
        const first = document.querySelector('[aria-label="1 · Capture 1"]');
        if (!first) return false;
        first.focus({preventScroll: true});
        return true;
    })`);
    await pressKey(page, "End", "End", 35);
    await evaluate(`
        until(() => [...document.querySelectorAll('[aria-label="32 · Capture 32"]')].some(node => {
            const bounds = node.getBoundingClientRect();
            return bounds.height > 0 && bounds.top >= 0 && bounds.bottom <= innerHeight;
        }))
    `);
    await evaluate(`document.querySelector('[aria-label="32 · Capture 32"]').focus({preventScroll: true})`);
    assert.notEqual(await evaluate('last("retouch-input")?.input?.action'), "capture");
    await pressKey(page, "Enter", "Enter", 13);
    await evaluate('until(() => last("retouch-input")?.input?.numbers[0] === 31)');
    const choice = await evaluate('until(() => control("retouch.donor_original")).then(() => control("retouch.donor_original").getAttribute("aria-valuetext"))');
    assert.notEqual(choice, "32 · Capture 32", "the picker cannot claim a source before the worker confirms it");
});

test("Retouch offers a visual way to choose the rebuild frames", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t);
    const visible = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            reply({ ...fixture, state: { ...fixture.state, captures: ["1 · focus-far.png", "2 · focus-near.png"] } });
            await until(() => control("retouch.donor_original")?.matches(":enabled"));
            return Boolean(control("retouch.choose_frames"));
        })()
    `);
    assert.equal(visible, true);
    await evaluate(`
        (async () => {
            await activate("retouch.choose_frames");
            await activate("retouch.rebuild_frame.0");
            await activate("retouch.choose_frames.done");
            await activate("retouch.build_donor");
            await until(() => last("retouch-restack")?.frames === "2");
        })()
    `);
});

test("Retouch coordinate editing names its inputs and keeps document shortcuts active", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openFixture(t);
    const labels = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 1, [1, 2], true);
            reply({ ...fixture, state: { ...fixture.state, workspace_tool: "rectangle" } });
            await until(() => control("retouch.region.set"));
            const ids = ["x", "y", "width", "height"];
            const labels = ids.map(id => control("retouch.region.label." + id)?.textContent);
            reply(fixture);
            await until(() => control("retouch.points"));
            labels.push(control("retouch.points.format")?.textContent);
            control("retouch.points").focus();
            return labels;
        })()
    `);
    assert.deepEqual(labels, ["X", "Y", "Width", "Height", "Points (x y, …)"]);
    await pressKey(page, "z", "KeyZ", 90, 2);
    await evaluate('until(() => last("retouch-input")?.input?.text === "undo")');
    await pressKey(page, "s", "KeyS", 83, 2);
    await evaluate('until(() => control("export.sheet")?.getAttribute("aria-label") === "Save project")');
});

test("Retouch shows the sample and keeps brush options open through a tool change", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t);
    assert.deepEqual(await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            reply(fixture);
            await activate("retouch.brush_options");
            await until(() => control("retouch.hardness"));
            reply({ ...fixture, state: { ...fixture.state, workspace_tool: "clone", mode: "clone", sample_point: [30, 60] } });
            await until(() => control("retouch.sample")?.matches(":enabled"));
            return [Boolean(control("retouch.sample-marker")), Boolean(control("retouch.hardness"))];
        })()
    `), [true, true]);
});

test("Retouch layers have distinct rows and mask export names its exact target", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t);
    const layerState = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 2, [2, 3], true);
            reply({ ...fixture, hasLayerMask: true, state: { ...fixture.state, layer: 1, selection: true,
                layers: [1, 2].map(id => ({ id, name: "Pixels", visible: true, opacity: 65535 })) } });
            await until(() => control("retouch.layer.1") && control("retouch.layer.2")
                && control("retouch.export-layer-mask")?.matches(":enabled"));
            const labels = [...document.querySelectorAll('[data-slint-id^="retouch.layer."]')]
                .map(node => node.getAttribute("aria-label"));
            return [labels.includes("1 · Pixels"), labels.includes("2 · Pixels"), Boolean(control("retouch.export-layer-mask"))];
        })()
    `);
    assert.deepEqual(layerState, [true, true, true]);
    await evaluate('activate("retouch.export-layer-mask")');
    await evaluate('until(() => control("export.artifact")?.getAttribute("aria-valuetext") === "Layer mask")');
});

test("Retouch save can leave without a separate automatic-stack export", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
    `);
    const offered = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 1, [1, 2], true);
            window.editFixture = fixture;
            reply(fixture);
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            await activateFile("project.close");
            await until(() => control("export.before-transition"));
            return Boolean(control("retouch.save-only"));
        })()
    `);
    assert.equal(offered, true);
    await evaluate(`
        (async () => {
            await activate("retouch.save-only");
            await activate("export.confirm");
            await until(() => last("retouch-export")?.artifact.kind === "project");
            const job = last("retouch-export");
            reply({ type: "retouch-file", id: job.id, document: job.document, revision: 1,
                savePoint: job.savePoint, bytes: new Uint8Array([1]) });
            await until(() => last("retouch-saved"));
            reply({ ...editFixture, dirty: false });
            await until(() => !control("export.sheet") && !control("retouch.toolbar"));
        })()
    `);
    assert.equal(await evaluate('Boolean(last("export"))'), false);
});

/** Run a real browser Retouch worker over distinguishable originals. */
async function checkRetouchWorker(t, scenario, colors = ["#000000", "#ffffff"]) {
    const { evaluate } = await openBrowser(t, undefined, softwareWebGpu);
    return evaluate(`
        (async () => {
            const worker = new Worker(runtimeAsset("worker.js"), { type: "module" });
            const events = [];
            let receive;
            worker.onmessage = ({ data }) => { events.push(data); receive?.(); };
            const wait = (offset, type) => new Promise((resolve, reject) => {
                const timeout = setTimeout(() => {
                    receive = undefined;
                    reject(new Error("Worker did not publish " + type));
                }, 24000);
                receive = () => {
                    const event = events.slice(offset).find(data => data.type === type || data.type.endsWith("-error"));
                    if (!event) return;
                    clearTimeout(timeout);
                    receive = undefined;
                    if (event.type === type) resolve(event);
                    else reject(new Error(event.message));
                };
                receive();
            });
            const request = (message, type) => {
                const response = wait(events.length, type);
                worker.postMessage(message);
                return response;
            };
            const frame = async (name, color) => {
                const canvas = new OffscreenCanvas(32, 32);
                const context = canvas.getContext("2d");
                context.fillStyle = color;
                context.fillRect(0, 0, 32, 32);
                return new File([await canvas.convertToBlob()], name, { type: "image/png" });
            };
            const bounds = { document: 7, result: 7, viewport: [32, 32] };
            const edit = (action, text, numbers = [0, 0, 0]) =>
                request({ type: "retouch-input", ...bounds, input: { action, text, numbers } }, "retouch-state");
            try {
                await wait(0, "ready");
                const files = [await frame("near.png", ${JSON.stringify(colors[0])}),
                    await frame("far.png", ${JSON.stringify(colors[1])})];
                await request({ type: "stack", id: 7, settings: { method: "parfait" }, files }, "result");
                const start = events.length;
                await request({ type: "retouch-start", ...bounds }, "retouch-state");
                const original = await wait(start, "retouch-comparison");
                ${scenario}
            } finally {
                worker.terminate();
            }
        })()
    `);
}

test("Retouch publishes a new comparison when a source is pinned or reset without zooming", { timeout: 40_000 }, async (t) => {
    assert.deepEqual(await checkRetouchWorker(t, `
        const pin = events.length;
        await edit("capture", "", [1, 0, 0]);
        const pinned = await wait(pin, "retouch-comparison");
        const reset = events.length;
        await edit("unpin-donor", "");
        const restored = await wait(reset, "retouch-comparison");
        return [pinned.bytes[0], restored.bytes[0] === original.bytes[0]];
    `), [255, true]);
});

test("Retouch refreshes both comparison resolutions when the donor changes at zoom", { timeout: 40_000 }, async (t) => {
    assert.deepEqual(await checkRetouchWorker(t, `
        const pin = events.length;
        await request({ type: "retouch-input", ...bounds, detail: [8, 8, 12, 12],
            input: { action: "capture", text: "", numbers: [1, 0, 0] } }, "retouch-state");
        await wait(pin, "retouch-comparison");
        const first = events.slice(pin).find(event => event.type === "retouch-comparison");
        if (first.detailed) return [[first.detailed, first.bytes[0]]];
        const detail = await wait(events.indexOf(first) + 1, "retouch-comparison");
        return [first, detail].map(event => [event.detailed, event.bytes[0]]);
    `), [[false, 255], [true, 255]]);
});

test("Retouch worker exports selection and layer masks independently", { timeout: 40_000 }, async (t) => {
    assert.deepEqual(await checkRetouchWorker(t, `
        await edit("capture", "", [1, 0, 0]);
        await edit("brush", "size", [3, 0, 0]);
        await edit("coordinate-stroke", "21 17");
        const selected = await edit("select-rectangle", "2 2 3 3");
        const pixels = async (artifact, id) => {
            const file = await request({ type: "retouch-export", ...bounds, id,
                artifact, name: artifact.kind + ".png", savePoint: selected.savePoint }, "retouch-file");
            const image = await createImageBitmap(new Blob([file.bytes], { type: "image/png" }));
            const canvas = new OffscreenCanvas(image.width, image.height);
            const painter = canvas.getContext("2d");
            painter.drawImage(image, 0, 0);
            image.close();
            return [painter.getImageData(3, 3, 1, 1).data[0], painter.getImageData(21, 17, 1, 1).data[0]];
        };
        return [await pixels({ kind: "selection-mask" }, 12), await pixels({ kind: "layer-mask", index: 0 }, 13)];
    `), [[255, 0], [0, 255]]);
});

test("Retouch background repair uses the named pinned original", { timeout: 40_000 }, async (t) => {
    const result = await checkRetouchWorker(t, `
        await edit("capture", "", [0, 0, 0]);
        await edit("select-rectangle", "4 4 20 20");
        const preview = await request({ ...bounds, type: "retouch-background" }, "retouch-state");
        return [preview.state.background_preview, preview.state.status];
    `, ["#777777", "#999999"]);
    assert.deepEqual(result, [true, "Previewing smoother background from near.png"]);
});

test("Retouch wheel zoom keeps the inspected detail under the pointer", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openFixture(t);
    const position = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            reply(await retouchState(id, 0, [0, 1], false));
            await until(() => control("retouch.size")?.matches(":enabled"));
            const bounds = control("viewer").getBoundingClientRect();
            return {x: bounds.x + bounds.width / 2 + 45, y: bounds.y + bounds.height / 2 + 24};
        })()
    `);
    await page("Input.dispatchMouseEvent", {type: "mouseMoved", ...position});
    await page("Input.dispatchMouseEvent", {type: "mouseWheel", ...position, deltaX: 0, deltaY: -120});
    const [zoom, center, viewport] = await evaluate(`
        (async () => {
            await until(() => viewerZoom() > 100);
            const bounds = control("viewer").getBoundingClientRect();
            return [viewerZoom() / 100, viewerCenter().map(Number),
                [bounds.x + bounds.width / 2, bounds.y + bounds.height / 2]];
        })()
    `);
    // Use the viewport from the same presentation update as the zoom.
    const dx = position.x - viewport[0];
    const dy = position.y - viewport[1];
    assert.ok(Math.abs(center[0] + dx / zoom - (96 + dx)) <= 1, JSON.stringify(center));
    assert.ok(Math.abs(center[1] + dy / zoom - (64 + dy)) <= 1, JSON.stringify(center));
});

test("Retouch layer opacity previews leave history alone until release", { timeout: 40_000 }, async (t) => {
    const result = await checkRetouchWorker(t, `
        await edit("capture", "", [1, 0, 0]);
        await edit("coordinate-stroke", "16 16");
        const preview = await edit("layer", "opacity-preview", [45, 0, 0]);
        const nextPreview = await edit("layer", "opacity-preview", [35, 0, 0]);
        const applied = await edit("layer", "opacity", [35, 0, 0]);
        return [preview.revision, nextPreview.revision, applied.revision,
            nextPreview.bytes[4 * (16 * 32 + 16)] === applied.bytes[4 * (16 * 32 + 16)]];
    `);
    assert.deepEqual(result, [1, 1, 2, true]);
});

test("Retouch offers to relink a bracket in one file selection", { timeout: 40_000 }, async (t) => {
    const { evaluate } = await openFixture(t, `
        const realClick = HTMLInputElement.prototype.click;
        HTMLInputElement.prototype.click = function () {
            if (!this.multiple || !this.accept.includes("image/")) return realClick.call(this);
            const files = ["focus-far.png", "focus-near.png"].map(name => new File([new Uint8Array([1])], name));
            Object.defineProperty(this, "files", { value: files });
            this.dispatchEvent(new Event("change"));
        };
    `);
    const offered = await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            reply({ ...fixture, state: { ...fixture.state, captures: ["1 · focus-far.png", "2 · focus-near.png"] } });
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            await activate("file.menu");
            await until(() => control("retouch.relink-all"));
            return Boolean(control("retouch.relink-all"));
        })()
    `);
    assert.equal(offered, true);
    await evaluate('activate("retouch.relink-all")');
    await evaluate('until(() => last("retouch-project")?.operation === "relink-all")');
    assert.deepEqual(await evaluate('last("retouch-project").files.map(file => file.name)'), ["focus-far.png", "focus-near.png"]);
});

test("Retouch mask refinements let the photographer choose the radius", { timeout: 40_000 }, async (t) => {
    const { evaluate, page } = await openFixture(t);
    await page("Emulation.setDeviceMetricsOverride", { width: 1500, height: 1300, deviceScaleFactor: 1, mobile: false });
    await evaluate(`
        (async () => {
            await loadFixtureFrames();
            const id = await stack();
            await complete(id);
            await activate("mode.retouch");
            const fixture = await retouchState(id, 0, [0, 1], false);
            reply({ ...fixture, state: { ...fixture.state, selection: true } });
            await until(() => control("retouch.status")?.textContent === "Retouch revision");
            await activate("retouch.mask-options");
            await until(() => control("retouch.mask-radius"));
        })()
    `);
    await evaluate(`
        (async () => {
            const radius = control("retouch.mask-radius");
            radius.focus();
            radius.value = "12";
            radius.dispatchEvent(new Event("input", { bubbles: true }));
            await activate("retouch.selection_options");
            await activate("retouch.selection.feather");
            await until(() => last("retouch-input")?.input.text === "feather");
        })()
    `);
    assert.equal(await evaluate('last("retouch-input").input.numbers[0]'), 12);
});

test("New opens an independent stack and an invalid field does not block navigation", { timeout: 40_000 }, async t => {
    const { evaluate } = await openFixture(t);
    await evaluate('loadFixtureFrames().then(() => activate("advanced"))');
    await evaluate(`(async () => {
        await until(() => control("kernel-size"));
        const field = control("kernel-size");
        field.value = "";
        field.dispatchEvent(new Event("input", { bubbles: true }));
        await until(() => control("stack.start")?.disabled);
        await activateFile("workspace.new");
        await until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true");
        await activate("project.tab.1");
        await until(() => control("frames.count")?.textContent === "2 frames");
        await until(() => control("kernel-size")?.value === "");
    })()`);
});

test("dropping the same two physical files twice keeps two included captures", { timeout: 40_000 }, async t => {
    const { evaluate, page } = await openFixture(t);
    const files = ["focus-far.png", "focus-near.png"].map(name => join(fixtureFrames, name));
    for (let attempt = 0; attempt < 2; attempt++) {
        for (const type of ["dragEnter", "dragOver", "drop"]) {
            await page("Input.dispatchDragEvent", {
                x: 200, y: 150, type, data: { items: [], files, dragOperationsMask: 1 },
            });
        }
        await evaluate('until(() => !control("import.files")?.disabled && Number.parseInt(control("frames.count")?.textContent) >= 2)');
    }
    assert.equal(await evaluate('control("frames.count").textContent'), "2 frames");
});

test("a result keeps its completion name and exposes its frozen settings", { timeout: 40_000 }, async t => {
    const { evaluate } = await openFixture(t);
    const state = await evaluate(`(async () => {
        await loadFixtureFrames();
        await complete(await stack());
        await activate("alignment");
        await complete(await stack());
        await until(() => control("result.1"));
        const second = control("result.1");
        const name = second.getAttribute("aria-label");
        const identity = second.dataset.slintId;
        const settings = second.getAttribute("aria-description");
        await activate("result.0.delete");
        await activate("dialog.delete_result");
        await until(() => control("result.0")?.dataset.slintId === identity);
        return [name, control("result.0").getAttribute("aria-label"), settings];
    })()`);
    assert.match(state[0], /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}/);
    assert.equal(state[0], state[1]);
    assert.match(state[2], /Parfait.*2 frames/s);
});

test("selecting an original disables the toolbar export and keeps row export explicit", { timeout: 40_000 }, async t => {
    const { evaluate } = await openFixture(t);
    await evaluate('loadFixtureFrames().then(stack).then(id => complete(id))');
    await evaluate('activate("frame.0").then(() => until(() => !control("mode.retouch")?.matches(":enabled")))');
    assert.equal(await evaluate('control("export.start")?.matches(":enabled")'), false);
    await evaluate('activate("result.0.export").then(() => until(() => control("export.confirm")))');
});

test("holding the pointer over a result previews the frozen render settings", { timeout: 40_000 }, async t => {
    const { evaluate, page, failures } = await openFixture(t);
    const target = await evaluate(`(async () => {
        await loadFixtureFrames();
        await setAlignment(false);
        await complete(await stack());
        await setAlignment(true);
        const { x, y, width, height } = control("result.0").getBoundingClientRect();
        return { x: x + width / 2, y: y + height / 2 };
    })()`);
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", ...target });
    assert.equal(await evaluate('Boolean(control("result.settings-preview"))'), false);
    const description = await evaluate('until(() => control("result.settings-preview")?.textContent).then(() => control("result.settings-preview").textContent)');
    assert.match(description, /Parfait.*Alignment off/s);
    assert.equal(await evaluate('control("alignment").checked'), true);
    await page("Input.dispatchMouseEvent", { type: "mouseMoved", x: 100, y: 160 });
    await evaluate('until(() => !control("result.settings-preview"))');
    assert.deepEqual(failures, []);
});

test("a plain project save writes linked originals and closes the tab without an export", { timeout: 40_000 }, async t => {
    const { evaluate, page, failures } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({
                write: async data => { window.savedStackDocument = JSON.parse(data); },
                close: async () => {},
            }),
        });
    `);
    await evaluate('loadFixtureFrames().then(stack).then(id => complete(id))');
    const primary = await evaluate('navigator.platform.startsWith("Mac") ? 4 : 2');
    await pressKey(page, "s", "KeyS", 83, primary);
    await evaluate('statusIs("Project saved · originals linked")');
    assert.deepEqual(await evaluate('savedStackDocument.recipe.frames.map(frame => frame.path)'), ["focus-far.png", "focus-near.png"]);
    await evaluate('activateFile("project.close").then(() => until(() => !control("project.tab.1")))');
    assert.equal(await evaluate('Boolean(control("confirmation.dialog") || last("export"))'), false);
    assert.deepEqual(failures, []);
});

test("a plain save still protects subsequent Retouch edits when closing a background tab", { timeout: 40_000 }, async t => {
    const { evaluate } = await openFixture(t, `
        window.showSaveFilePicker = async ({ suggestedName }) => ({
            name: suggestedName,
            createWritable: async () => ({ write: async () => {}, close: async () => {} }),
        });
    `);
    await evaluate(`(async () => {
        await loadFixtureFrames();
        const render = await stack();
        await complete(render);
        await activateFile("project.save");
        await statusIs("Project saved · originals linked");
        await activate("mode.retouch");
        reply(await retouchState(render, 1, [1], true));
        await until(() => control("retouch.status")?.textContent === "Retouch revision");
        await activate("project.new");
        await until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true");
        await activate("project.close.1");
        await until(() => control("export.before-transition.retouch"));
        await activate("dialog.cancel");
        await until(() => control("project.tab.2")?.getAttribute("aria-selected") === "true");
    })()`);
});

test("stopping the current batch render puts it back in the queue", { timeout: 40_000 }, async t => {
    const { evaluate, failures } = await openFixture(t, `
        window.Worker = class extends window.Worker {
            postMessage(data) {
                super.postMessage(data);
                dispatchEvent(new CustomEvent("worker-request", { detail: data }));
            }
        };
        window.showDirectoryPicker = async () => {
            const original = await fetch("/fixtures/focus-far.png").then(response => response.blob());
            const file = name => ({ name, kind: "file", getFile: async () => new File([original], name) });
            const directory = (name, entries) => ({ name, kind: "directory", async *values() { yield* entries; } });
            return directory("Specimens", [directory("Fern", [file("01.png"), file("02.png")])]);
        };
    `);
    await evaluate(`(async () => {
        const request = (type, accepts = () => true) => new Promise(resolve => {
            const matches = data => data.type === type && accepts(data);
            const existing = requests.findLast(matches);
            if (existing) return resolve(existing);
            const received = ({ detail }) => {
                if (!matches(detail)) return;
                removeEventListener("worker-request", received);
                resolve(detail);
            };
            addEventListener("worker-request", received);
        });
        await activateFile("project.import");
        await until(() => control("batch.choose.1")?.checked);
        await activate("batch.start");
        const first = await request("stack");
        await activate("batch.stop");
        await request("cancel", data => data.id === first.id);
        reply({ type: "cancelled", id: first.id });
        await until(() => control("batch.status.1")?.textContent.endsWith(", Interrupted"));
        await activate("batch.resume");
        const resumed = await request("stack", data => data.id !== first.id);
        if (resumed.files.map(file => file.name).join() !== first.files.map(file => file.name).join()) {
            throw new Error("Resuming a stopped job changed its bracket.");
        }
    })()`);
    assert.deepEqual(failures, []);
});

test("ordinary browser export can confirm the downloaded file without exporting it again", { timeout: 40_000 }, async t => {
    const { evaluate, failures } = await openFixture(t, 'window.showSaveFilePicker = undefined;');
    await evaluate(`(async () => {
        await loadFixtureFrames();
        await complete(await stack());
        await startExport();
        reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1, 2, 3]) });
        await until(() => control("export.status")?.textContent.startsWith("Download requested"));
        if (!unsaved()) throw new Error("A request alone should keep the result protected.");
        await activate("export.acknowledge");
        await until(() => !unsaved());
        await activate("export.cancel");
        await activateFile("project.close");
        await until(() => !control("project.tab.1"));
    })()`);
    assert.equal(await evaluate('requests.filter(request => request.type === "export").length'), 1);
    assert.deepEqual(failures, []);
});

test("Export all requests every download from one confirmation without file pickers", { timeout: 40_000 }, async t => {
    const { evaluate, failures } = await openFixture(t, `
        window.showDirectoryPicker = undefined;
        window.showSaveFilePicker = undefined;
    `);
    await evaluate(`(async () => {
        await loadFixtureFrames();
        const first = await stack();
        await complete(first);
        const second = await stack();
        await complete(second);
        await activate("export.all");
        await activate("export.confirm");
        for (const result of [first, second]) {
            await until(() => last("export")?.result === result, 4000);
            reply({ type: "export", id: last("export").id, bytes: new Uint8Array([1, 2, 3]) });
        }
        await until(() => control("export.status")?.textContent.includes("Requested 2 downloads"));
        if (!unsaved()) throw new Error("Download requests alone should keep the results protected.");
        await activate("export.acknowledge");
        await until(() => !unsaved());
    })()`);
    assert.deepEqual(failures, []);
});
