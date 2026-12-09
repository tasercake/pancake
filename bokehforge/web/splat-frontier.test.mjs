import assert from "node:assert/strict";
import { test } from "node:test";
import { SplatFrontier } from "./splat-frontier.js";

function page(chunk, gpuPage, children) {
  return {
    chunk, page: gpuPage, numSplats: children.length,
    lodTree: new Uint32Array(children.flatMap(([count = 0, start = 0]) => [0, 0, count, start])),
  };
}

test("retains parents until their children are resident and finishes with every leaf", () => {
  const frontier = new SplatFrontier({ count: 9, chunkSize: 4, chunks: [0, 1, 2] }, 5);
  const indices = () => [...frontier.indices.subarray(0, frontier.count)].sort((a, b) => a - b);
  frontier.append(page(0, 0, [[2, 1], [2, 3], [2, 5], []]));
  assert.deepEqual(indices(), [1, 2]);
  assert.throws(() => frontier.verifyComplete(), /every source splat/);
  frontier.append(page(2, 1, [[]]));
  assert.deepEqual(indices(), [1, 2]);
  frontier.append(page(1, 2, [[], [2, 7], [], []]));
  frontier.verifyComplete();
  assert.deepEqual(indices(), [3, 4, 8, 10, 11]);
});

test("rejects a complete hierarchy that dropped a source Gaussian", () => {
  const frontier = new SplatFrontier({ count: 3, chunkSize: 4, chunks: [0] }, 3);
  frontier.append(page(0, 0, [[2, 1], [], []]));
  assert.throws(() => frontier.verifyComplete(), /every source splat/);
});

test("rejects branches that refer to the same leaf", () => {
  const frontier = new SplatFrontier({ count: 5, chunkSize: 8, chunks: [0] }, 3);
  assert.throws(() => frontier.append(page(0, 0, [[2, 1], [1, 3], [1, 3], [], []])), /Duplicate/);
});
