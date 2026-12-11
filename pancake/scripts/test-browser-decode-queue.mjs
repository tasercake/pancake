import assert from "node:assert/strict";
import { test } from "node:test";

import { registerHooks } from "node:module";

// The release build copies the shared contract next to the browser modules.
registerHooks({
    resolve(specifier, context, next) {
        if (specifier === "./workspace.json" && context.parentURL.endsWith("/local-files.js")) {
            return next(new URL("../workspace.json", import.meta.url).href, context);
        }
        return next(specifier, context);
    },
});
const { stackDecodeQueue } = await import("../crates/pancake-web/site/local-files.js");

test("a skipped staged original releases its decoder for later requests", async () => {
    const files = ["first", "staged", "requested", "last"];
    const queue = stackDecodeQueue(files, [async file => file]);
    assert.equal(await queue.load(0), undefined);
    assert.equal(await queue.load(2), "requested");
    assert.equal(await queue.load(3), "last");
    queue.close();
});

test("closing a queue while a skipped decode finishes starts no further decodes", async () => {
    const calls = [];
    let finish;
    const queue = stackDecodeQueue(["first", "staged", "requested"], [file => {
        calls.push(file);
        return new Promise(resolve => { finish = resolve; });
    }]);
    await queue.load(0);
    const loading = queue.load(2);
    queue.close();
    finish("staged");
    assert.equal(await loading, undefined);
    assert.deepEqual(calls, ["staged"]);
});
