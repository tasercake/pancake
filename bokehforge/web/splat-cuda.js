// The CUDA host sends lossless RGB H.264 access units over loopback.
const CODEC = "avc1.f40033";
const MAX_PIXELS = 3840 * 2160;

export function supportsLocalCuda(asset) {
  return asset.cuda && typeof VideoDecoder !== "undefined" && typeof MediaStreamTrackGenerator !== "undefined";
}

export class CudaSplatRenderer {
  constructor(video, onFrame, onFailure) {
    this.video = video;
    this.onFrame = onFrame;
    this.onFailure = onFailure;
    this.inFlight = 0;
    this.pts = 0;
    this.closed = false;
  }

  async open(asset, signal) {
    const config = {
      codec: CODEC,
      optimizeForLatency: true,
      hardwareAcceleration: "prefer-software",
      colorSpace: { primaries: "bt709", transfer: "iec61966-2-1", matrix: "rgb", fullRange: true },
    };
    if (!(await VideoDecoder.isConfigSupported(config)).supported) {
      throw new Error("The browser cannot decode the local CUDA stream.");
    }
    signal.throwIfAborted();

    this.track = new MediaStreamTrackGenerator({ kind: "video" });
    this.writer = this.track.writable.getWriter();
    this.video.srcObject = new MediaStream([this.track]);
    this.video.play().catch(() => {});
    this.decoder = new VideoDecoder({
      output: (frame) => {
        if (this.closed || this.writer.desiredSize < 0) frame.close();
        else this.writer.write(frame).catch((error) => this.fail(error));
      },
      error: (error) => this.fail(error),
    });
    this.decoder.configure(config);
    this.decoder.addEventListener("dequeue", () => this.pump());
    const url = new URL("/api/splats/render", location.href);
    url.protocol = "ws:";
    url.search = new URLSearchParams({ id: asset.id, v: asset.ply_version });
    this.socket = new WebSocket(url);
    this.socket.binaryType = "arraybuffer";
    this.socket.addEventListener("error", () => this.fail(new Error("Could not open the local CUDA viewport.")));
    this.socket.addEventListener("close", () => this.fail(new Error("The local CUDA renderer closed.")));
    this.socket.addEventListener("message", (event) => {
      try {
        this.message(event, asset.gaussians);
      } catch (error) {
        this.fail(error);
      }
    });
    return new Promise((resolve, reject) => {
      this.ready = resolve;
      this.rejectReady = reject;
      signal.addEventListener("abort", () => this.close(signal.reason), { once: true });
    });
  }

  firstPicture() {
    if (this.closed) return Promise.reject(new Error("The local CUDA renderer closed."));
    return new Promise((resolve, reject) => {
      const finish = (error) => {
        clearTimeout(timeout);
        this.video.cancelVideoFrameCallback(callback);
        this.rejectPicture = null;
        if (error) reject(error);
        else {
          this.presented = true;
          resolve();
        }
      };
      const callback = this.video.requestVideoFrameCallback(() => finish());
      const timeout = setTimeout(() => finish(new Error("The CUDA viewport could not display a frame.")), 8000);
      this.rejectPicture = finish;
    });
  }

  message({ data }, count) {
    if (this.closed) return;
    if (typeof data === "string") {
      const status = JSON.parse(data);
      if (status.error || status.gaussians !== count) {
        this.fail(new Error(status.error || "The CUDA scene Gaussian count changed."));
      } else {
        this.ready(status.bounds);
        this.rejectReady = null;
      }
      return;
    }
    this.inFlight--;
    const packet = new Uint8Array(data);
    this.decoder.decode(new EncodedVideoChunk({
      type: packet[0] ? "key" : "delta", timestamp: (this.pts++ * 1_000_000) / 60, data: packet.subarray(1),
    }));
    this.onFrame();
    this.pump();
  }

  resize(width, height) {
    const ratio = Math.min(devicePixelRatio || 1, 2);
    this.size = [Math.round(width * ratio), Math.round(height * ratio)];
  }

  render(view) {
    if (!this.size || this.closed) return;
    const [width, height] = this.size;
    if (width * height > MAX_PIXELS || Math.max(width, height) > 4096) {
      this.fail(new Error("This viewport is too large for the local CUDA stream."));
      return;
    }
    view.updateMatrixWorld();
    const m = view.matrixWorldInverse.elements;
    const pose = JSON.stringify({
      size: this.size, position: view.position.toArray(),
      rotation: [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]],
      clip: [view.near, view.far], fov: view.fov,
    });
    this.pending = pose === this.sent ? null : pose;
    this.pump();
  }

  pump() {
    if (this.closed || !this.pending || this.socket.readyState !== WebSocket.OPEN ||
        this.inFlight >= 2 || this.decoder.decodeQueueSize >= 3) return;
    this.socket.send(this.pending);
    this.sent = this.pending;
    this.pending = null;
    this.inFlight++;
  }

  fail(error) {
    if (this.closed) return;
    this.close(error);
    if (this.presented) this.onFailure();
  }

  close(error = new Error("The local CUDA viewport closed.")) {
    if (this.closed) return;
    this.closed = true;
    this.rejectReady?.(error);
    this.rejectPicture?.(error);
    if (this.socket && this.socket.readyState < WebSocket.CLOSING) this.socket.close();
    if (this.decoder && this.decoder.state !== "closed") this.decoder.close();
    this.track?.stop();
    this.writer?.releaseLock();
    if (this.video.srcObject?.getVideoTracks().includes(this.track)) this.video.srcObject = null;
  }
}
