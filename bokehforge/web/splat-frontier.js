// Spark RAD trees address children by source row, independently of which GPU
// page holds them. Keep a parent until every page containing its children is loaded.
export class SplatFrontier {
  constructor({ count, chunkSize, chunks }, sourceCount) {
    this.count = 0;
    this.size = count;
    this.chunkSize = chunkSize;
    this.pages = new Array(chunks.length);
    this.waiting = new Map();
    this.sourceCount = sourceCount;
    this.indices = new Uint32Array(Math.ceil(sourceCount / 16384) * 16384);
    this.visited = new Uint8Array(count);
    this.rowsVisited = 0;
  }

  append({ chunk, page, numSplats, lodTree }) {
    const expected = Math.min(this.chunkSize, this.size - chunk * this.chunkSize);
    if (this.pages[chunk] || !lodTree || expected !== numSplats || lodTree.length < numSplats * 4) {
      throw new Error("Invalid Gaussian stream page.");
    }
    this.pages[chunk] = { page, lodTree };
    if (chunk === 0) {
      this.count = 1;
      this.rowsVisited = 1;
      this.expand(0, 0);
    }
    const waiting = this.waiting.get(chunk);
    this.waiting.delete(chunk);
    if (waiting) {
      for (let offset = 0; offset < waiting.length; offset += 2) {
        this.expand(waiting[offset], waiting[offset + 1]);
      }
    }
    return chunk === 0 || Boolean(waiting);
  }

  expand(index, slot) {
    const chunk = Math.floor(index / this.chunkSize);
    const row = index - chunk * this.chunkSize;
    const { page, lodTree } = this.pages[chunk];
    this.indices[slot] = page * this.chunkSize + row;
    // Spark 2.4 RAD decoder stores a four-word LoD record per splat.
    const children = lodTree[row * 4 + 2] & 0xffff;
    if (!children) return;
    const first = lodTree[row * 4 + 3];
    const end = first + children;
    if (first <= index || end > this.size) throw new Error("Invalid Gaussian stream hierarchy.");
    const firstPage = Math.floor(first / this.chunkSize);
    const lastPage = Math.floor((end - 1) / this.chunkSize);
    for (let needed = firstPage; needed <= lastPage; needed++) {
      if (this.pages[needed]) continue;
      if (!this.waiting.has(needed)) this.waiting.set(needed, []);
      this.waiting.get(needed).push(index, slot);
      return;
    }
    const append = this.count;
    this.count += children - 1;
    this.rowsVisited += children;
    if (this.count > this.sourceCount || this.rowsVisited > this.size) {
      throw new Error("The Gaussian stream does not match its source PLY.");
    }
    for (let child = first; child < end; child++) {
      if (this.visited[child]) throw new Error("Duplicate Gaussian stream child.");
      this.visited[child] = 1;
      this.expand(child, child === first ? slot : append + child - first - 1);
    }
  }

  verifyComplete() {
    if (this.waiting.size || this.rowsVisited !== this.size || this.count !== this.sourceCount) {
      throw new Error("The Gaussian stream does not contain every source splat.");
    }
  }
}
