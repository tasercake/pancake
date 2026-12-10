const SETTLE_MS = 250;

export class RemoteSplat {
  constructor(video, still, onProgress, onMode, onError) {
    this.video = video;
    this.still = still;
    this.onProgress = onProgress;
    this.onMode = onMode;
    this.onError = onError;
    this.revision = 0;
    this.stillRevision = 0;
    this.pendingIce = [];
    this.frameRevisions = new Map();
    this.closed = false;
  }

  open(asset) {
    const address = new URL("/api/splats/render", location.href);
    address.protocol = location.protocol === "https:" ? "wss:" : "ws:";
    address.search = new URLSearchParams({ id: asset.id, v: asset.ply_version, mesh: asset.mesh_version ?? "" });
    const socket = this.socket = new WebSocket(address);
    const peer = this.peer = new RTCPeerConnection();
    this.moves = peer.createDataChannel("camera", { ordered: false, maxRetransmits: 0 });
    const transceiver = peer.addTransceiver("video", { direction: "recvonly" });
    const codecs = RTCRtpReceiver.getCapabilities("video")?.codecs.filter(({ mimeType, sdpFmtpLine }) =>
      mimeType.toLowerCase() === "video/rtx" || mimeType.toLowerCase() === "video/h264" &&
      /profile-level-id=42[ec]0/i.test(sdpFmtpLine) && sdpFmtpLine.includes("packetization-mode=1"));
    if (codecs?.some(({ mimeType }) => mimeType.toLowerCase() === "video/h264")) {
      transceiver.setCodecPreferences(codecs);
    }
    peer.addEventListener("track", (event) => {
      if (this.closed) return;
      this.video.srcObject = new MediaStream([event.track]);
      this.watchVideo();
      this.video.play().catch((error) => { if (!this.closed) this.fail(error.message); });
    });
    let offerSent = false;
    const localIce = [];
    peer.addEventListener("icecandidate", ({ candidate }) => {
      if (!candidate) return;
      const data = { op: "ice", index: candidate.sdpMLineIndex, candidate: candidate.candidate };
      if (offerSent) this.send(data);
      else localIce.push(data);
    });
    peer.addEventListener("connectionstatechange", () => {
      if (peer.connectionState === "failed") this.fail("The WebRTC viewport connection failed.");
    });
    socket.addEventListener("open", async () => {
      try {
        await peer.setLocalDescription(await peer.createOffer());
        this.send({ op: "offer", sdp: peer.localDescription.sdp });
        offerSent = true;
        for (const data of localIce) this.send(data);
        localIce.length = 0;
      } catch (error) {
        if (!this.closed) this.fail(error.message);
      }
    });
    socket.addEventListener("message", ({ data }) => {
      this.receive(JSON.parse(data)).catch((error) => { if (!this.closed) this.fail(error.message); });
    });
    socket.addEventListener("close", () => this.fail("The server viewport disconnected."));
    socket.addEventListener("error", () => this.fail("Could not connect to the server viewport."));
    return new Promise((resolve, reject) => {
      this.ready = resolve;
      this.rejectReady = reject;
    });
  }

  send(message) {
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(message));
  }

  async receive(message) {
    if (this.closed) return;
    switch (message.op) {
      case "error": this.fail(message.message); break;
      case "progress": this.onProgress(message.percent ?? null, message.message); break;
      case "ready":
        this.ready?.(message.bounds);
        this.rejectReady = null;
        break;
      case "answer":
        await this.peer.setRemoteDescription({ type: "answer", sdp: message.sdp });
        for (const candidate of this.pendingIce.splice(0)) await this.peer.addIceCandidate(candidate);
        break;
      case "ice": {
        const candidate = { sdpMLineIndex: message.index, candidate: message.candidate };
        if (this.peer.remoteDescription) await this.peer.addIceCandidate(candidate);
        else this.pendingIce.push(candidate);
        break;
      }
      case "frame":
        this.frameRevisions.set(message.timestamp, message.revision);
        if (this.frameRevisions.size > 120) this.frameRevisions.delete(this.frameRevisions.keys().next().value);
        if (message.revision > this.stillRevision) this.resumePresentedFrame ??= this.presentedFrames ?? 0;
        this.revealMotion();
        break;
      case "still": await this.showStill(message); break;
      case "still-error": this.onMode("Live video"); break;
    }
  }

  watchVideo() {
    this.watch = this.video.requestVideoFrameCallback((_now, frame) => {
      if (this.closed) return;
      this.watchVideo();
      this.presentedTimestamp = frame.rtpTimestamp;
      this.presentedFrames = frame.presentedFrames;
      if (!this.playing) {
        this.playing = true;
        this.video.hidden = false;
        this.first?.(true);
        this.rejectFirst = null;
        if (this.still.hidden) this.onMode("Live video");
      }
      this.revealMotion();
    });
  }

  revealMotion() {
    if (this.still.hidden || this.revision <= this.stillRevision) return;
    const presented = this.frameRevisions.get(this.presentedTimestamp);
    const current = this.presentedTimestamp === undefined
      ? this.resumePresentedFrame !== undefined && this.presentedFrames > this.resumePresentedFrame
      : presented > this.stillRevision;
    if (current) {
      this.still.hidden = true;
      this.onMode("Live video");
    }
  }

  firstPicture() {
    if (this.failure) return Promise.reject(this.failure);
    if (this.playing) return Promise.resolve(true);
    if (this.closed) return Promise.resolve(false);
    return new Promise((resolve, reject) => {
      this.first = resolve;
      this.rejectFirst = reject;
    });
  }

  move(pose) {
    const key = JSON.stringify(pose);
    if (this.closed || key === this.poseKey) return;
    this.poseKey = key;
    const state = { ...pose, revision: ++this.revision };
    this.stillFetch?.abort();
    this.stillQuality = undefined;
    const message = { op: "move", ...state };
    if (this.moves.readyState === "open") {
      if (this.moves.bufferedAmount < 2048) this.moves.send(JSON.stringify(message));
    } else {
      this.send(message);
    }
    clearTimeout(this.settle);
    this.settle = setTimeout(() => this.send({ op: "settle", ...state }), SETTLE_MS);
  }

  async showStill({ revision, quality, url }) {
    if (revision !== this.revision || this.stillQuality === "full" && quality !== "full") return;
    // Keep the current image visible while a new image is fetched and decoded.
    // A full image can overtake the preview on a fast link, so check again when it finishes.
    this.stillFetch ??= new AbortController();
    if (this.stillFetch.signal.aborted) this.stillFetch = new AbortController();
    const { signal } = this.stillFetch;
    let imageURL;
    try {
      if (quality === "full") this.stillQuality = "full";
      const response = await fetch(url, { signal });
      if (!response.ok) return;
      imageURL = URL.createObjectURL(await response.blob());
      const image = new Image();
      image.alt = "";
      image.src = imageURL;
      await image.decode();
      if (signal.aborted || revision !== this.revision || this.closed ||
          quality === "preview" && this.stillRevision === revision && this.still.dataset.quality === "full") return;
      this.still.replaceChildren(image);
      this.still.dataset.quality = quality;
      this.stillRevision = revision;
      this.resumePresentedFrame = undefined;
      this.still.hidden = false;
      this.onMode(quality === "full" ? "Full-resolution still" : "Settling to full resolution");
      if (this.imageURL) URL.revokeObjectURL(this.imageURL);
      this.imageURL = imageURL;
      imageURL = null;
      if (!this.playing) this.first?.(true);
    } catch (error) {
      if (!signal.aborted && !this.closed && revision === this.revision) this.onMode("Live video");
    } finally {
      if (imageURL) URL.revokeObjectURL(imageURL);
    }
  }

  fail(message) {
    if (this.closed) return;
    this.failure = new Error(message);
    this.rejectReady?.(this.failure);
    this.rejectFirst?.(this.failure);
    this.onError(message);
    this.close();
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.ready?.(null);
    this.first?.(false);
    clearTimeout(this.settle);
    this.stillFetch?.abort();
    if (this.watch !== undefined) this.video.cancelVideoFrameCallback(this.watch);
    this.socket?.close();
    this.peer?.close();
    this.video.srcObject = null;
    this.video.hidden = true;
    this.still.hidden = true;
    this.still.replaceChildren();
    delete this.still.dataset.quality;
    if (this.imageURL) URL.revokeObjectURL(this.imageURL);
  }
}
