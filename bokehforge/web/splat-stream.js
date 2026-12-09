import { PagedSplats, SplatFileType, SplatPager } from "@sparkjsdev/spark";
import { SplatFrontier } from "./splat-frontier.js";

export class SplatStream extends PagedSplats {
  constructor(url) {
    const fetchSource = {
      async fetchRange(signal, offset, bytes) {
        const response = await fetch(`${url}&segment=${offset}-${offset + bytes - 1}`, { signal });
        if (!response.ok) throw new Error("Could not open a Gaussian stream page.");
        return new Uint8Array(await response.arrayBuffer());
      },
    };
    super({ fetchSource, fileType: SplatFileType.RAD });
    this.loadedPages = 0;
    this.complete = false;
  }

  async open(renderer, sourceCount, signal) {
    signal.throwIfAborted();
    const abort = () => {
      this.onFailure?.(signal.reason);
      this.dispose();
    };
    signal.addEventListener("abort", abort, { once: true });
    try {
      const { meta } = await this.getRadMeta();
      signal.throwIfAborted();
      const gl = renderer.getContext();
      const source = meta.comment ? JSON.parse(meta.comment) : {};
      if (!meta.lodTree || meta.chunkSize !== 65536 || meta.count < sourceCount ||
          meta.chunks.length !== Math.ceil(meta.count / meta.chunkSize) ||
          meta.chunks.length > gl.getParameter(gl.MAX_ARRAY_TEXTURE_LAYERS)) {
        throw new Error("This Gaussian stream cannot be opened at full detail.");
      }
      if ((source.input_splat_count ?? sourceCount) !== sourceCount || source.empty_splat_count > 0 ||
          source.input_sh_degree > meta.maxSh) {
        throw new Error("The Gaussian stream does not contain every source splat and color band.");
      }
      this.frontier = new SplatFrontier(meta, sourceCount);
      this.requests = meta.chunks.map((_chunk, chunk) => ({ splats: this, chunk }));
      this.pager = new SplatPager({
        renderer, extSplats: true, maxSh: meta.maxSh, maxSplats: meta.count,
        autoDrive: false, numFetchers: 3, onUpdate: () => this.acceptPages(),
      });
      // Give the first render the connection's full bandwidth.
      await new Promise((resolve, reject) => {
        this.onChange = resolve;
        this.onFailure = reject;
        this.pager.fetchPriority = this.requests.slice(0, 1);
        this.pager.driveFetchers();
      });
    } finally {
      signal.removeEventListener("abort", abort);
    }
  }

  async fetchDecodeChunk(chunk) {
    try {
      return await super.fetchDecodeChunk(chunk);
    } catch (error) {
      this.fail(error);
      throw error;
    }
  }

  refine(onChange, onFailure) {
    this.onChange = onChange;
    this.onFailure = onFailure;
    if (this.complete) return;
    this.pager.fetchPriority = this.requests;
    this.pager.autoDrive = true;
    this.pager.driveFetchers();
  }

  acceptPages() {
    if (this.abortController.signal.aborted || this.complete) return;
    try {
      const updates = this.pager.consumeLodTreeUpdates();
      if (!updates.length) return;
      this.pager.processUploads();
      let changed = false;
      for (const update of updates) {
        changed = this.frontier.append(update) || changed;
        this.loadedPages++;
      }
      if (this.loadedPages === this.requests.length) {
        this.frontier.verifyComplete();
        this.pager.autoDrive = false;
        this.complete = true;
      }
      if (changed) this.update(this.frontier.count, this.frontier.indices);
      if (this.complete) this.frontier = null;
      if (changed || this.complete) this.onChange();
    } catch (error) {
      this.fail(error);
    }
  }

  fail(error) {
    if (this.abortController.signal.aborted) return;
    this.pager.autoDrive = false;
    this.abortController.abort();
    this.onFailure?.(error);
  }

  dispose() {
    super.dispose();
    this.pager?.dispose();
    this.pager = undefined;
  }
}
