import assert from "node:assert/strict";
import { test } from "node:test";

import { downloadSample, readSampleCatalog } from "../crates/pancake-web/site/sample-catalog.js";

const catalogUrl = "https://demos.example/pancake/v1/catalog.json";
const frameBytes = [Uint8Array.of(1, 2), Uint8Array.of(3, 4, 5)];
const sample = {
    id: "hopper",
    title: "Hopper",
    path: "stacks/hopper/r-0123456789abcdef/",
    cover: "cover.jpg",
    width: 2048,
    height: 1536,
    downloadBytes: 5,
    frames: ["frames/002.jpg", "frames/001.jpg"],
};

const catalog = (stack = sample) => ({ schemaVersion: 1, stacks: [stack] });
const jpeg = bytes => new Response(bytes, { headers: { "Content-Type": "image/jpeg" } });

test("the sample catalog resolves only versioned media inside the catalog origin", async t => {
    const request = t.mock.method(globalThis, "fetch", async () => Response.json(catalog()));
    const [entry] = await readSampleCatalog(catalogUrl);
    assert.equal(request.mock.calls[0].arguments[0].href, catalogUrl);
    assert.equal(request.mock.calls[0].arguments[1].credentials, "omit");
    assert.equal(entry.base.href, "https://demos.example/pancake/v1/stacks/hopper/r-0123456789abcdef/");
    assert.deepEqual(entry.frames, sample.frames);

    for (const data of [
        { ...catalog(), schemaVersion: 2 },
        catalog({ ...sample, path: "https://elsewhere.example/" }),
        catalog({ ...sample, cover: "../cover.jpg" }),
        catalog({ ...sample, frames: ["frames/001.jpg", "frames/001.jpg"] }),
        { ...catalog(), stacks: [sample, sample] },
    ]) {
        request.mock.mockImplementation(async () => Response.json(data));
        await assert.rejects(readSampleCatalog(catalogUrl), /Invalid sample catalog/);
    }
});

test("downloads are admitted in capture order even if later frames arrive first", async t => {
    const first = Promise.withResolvers();
    t.mock.method(globalThis, "fetch", async url => {
        if (url.href === catalogUrl) return Response.json(catalog());
        if (url.pathname.endsWith("002.jpg")) return first.promise;
        return jpeg(frameBytes[1]);
    });
    const [entry] = await readSampleCatalog(catalogUrl);
    const second = Promise.withResolvers();
    const progress = [];
    const result = downloadSample(entry, new AbortController().signal, completed => {
        progress.push(completed);
        second.resolve();
    });
    await second.promise;
    first.resolve(jpeg(frameBytes[0]));
    const files = await result;
    assert.deepEqual(progress, [1, 2]);
    assert.deepEqual(files.map(file => [file.name, file.size]), [["002.jpg", 2], ["001.jpg", 3]]);
});

test("a missing or truncated frame fails the entire bracket", async t => {
    const request = t.mock.method(globalThis, "fetch", async () => Response.json(catalog()));
    const [entry] = await readSampleCatalog(catalogUrl);
    const signal = new AbortController().signal;
    request.mock.mockImplementation(async () => new Response(null, { status: 404 }));
    await assert.rejects(downloadSample(entry, signal, () => {}), /Could not download sample frame/);
    request.mock.mockImplementation(async () => jpeg(Uint8Array.of(1)));
    await assert.rejects(downloadSample(entry, signal, () => {}), /size/);
});

test("cancelling one fetch cancels the bracket instead of admitting any remaining frames", async t => {
    const started = Promise.withResolvers();
    const controller = new AbortController();
    t.mock.method(globalThis, "fetch", async (url, { signal } = {}) => {
        if (url.href === catalogUrl) return Response.json(catalog());
        started.resolve();
        return new Promise((_, reject) => {
            signal.addEventListener("abort", () => reject(signal.reason), { once: true });
        });
    });
    const [entry] = await readSampleCatalog(catalogUrl);
    const result = downloadSample(entry, controller.signal, () => assert.fail("Unexpected progress"));
    await started.promise;
    controller.abort();
    await assert.rejects(result, { name: "AbortError" });
});
