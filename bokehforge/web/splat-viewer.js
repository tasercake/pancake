import { SparkRenderer, SplatFileType, SplatMesh } from "@sparkjsdev/spark";
import {
  Box3, Color, DirectionalLight, HemisphereLight, MathUtils, Matrix4, PerspectiveCamera,
  Quaternion, Scene, Vector3, WebGLRenderer,
} from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { CudaSplatRenderer, supportsLocalCuda } from "./splat-cuda.js";
import { SplatStream } from "./splat-stream.js";

const MOVEMENT = new Set(["KeyW", "KeyS", "KeyA", "KeyD", "KeyR", "KeyF", "KeyQ", "KeyE",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Equal", "Minus"]);

function fileURL(id, part, version) {
  const query = new URLSearchParams({ id, part });
  if (version) query.set("v", version);
  return `/api/splats/file?${query}`;
}

async function requestFile(id, part, version, signal) {
  const response = await fetch(fileURL(id, part, version), { signal });
  if (!response.ok) throw new Error(`Could not open the ${part === "mesh" ? "backing mesh" : "Gaussian PLY"}.`);
  return response;
}

function decoderStream(body, reportError) {
  const reader = body.getReader();
  // Spark expects EOF from the stream supplied to its decoding worker. Keep
  // fetch errors here so a cancelled read can release the decoder as well.
  return new ReadableStream({
    async pull(controller) {
      try {
        const result = await reader.read();
        if (!result.done) {
          controller.enqueue(result.value);
          return;
        }
      } catch (error) {
        reportError(error);
      }
      reader.releaseLock();
      controller.close();
    },
  });
}

function disposeMesh(mesh) {
  const disposed = new Set();
  const release = (resource) => {
    if (resource && !disposed.has(resource)) {
      disposed.add(resource);
      resource.dispose();
    }
  };
  mesh.traverse((object) => {
    release(object.geometry);
    for (const material of [object.material ?? []].flat()) {
      for (const texture of Object.values(material)) {
        if (texture?.isTexture) release(texture);
      }
      release(material);
    }
  });
}

export class SplatViewer {
  constructor(viewport, canvas, fullCanvas, video, controls, onError, onFallback) {
    this.viewport = viewport;
    this.canvas = canvas;
    this.fullCanvas = fullCanvas;
    this.video = video;
    this.controls = controls;
    this.onFallback = onFallback;
    this.cudaFailures = new Set();
    this.camera = new PerspectiveCamera(50, 1, .001, 1000);
    this.target = new Vector3();
    this.radius = 1;
    this.distance = 1;
    this.keys = new Set();
    this.lastTime = 0;
    this.mode = "orbit";
    this.frame = 0;
    this.resize = new ResizeObserver(() => this.resizeCanvas());
    this.resize.observe(viewport);
    this.setOrbit();
    this.bindCameraControls();
    canvas.addEventListener("webglcontextlost", (event) => {
      event.preventDefault();
      if (this.backend === "WebGL") onError("The WebGL context was lost. Reload Stackroom to reopen the viewer.");
    });
  }

  supportsWebGPU() {
    this.hardwareWebGPU ??= navigator.gpu?.requestAdapter({ powerPreference: "high-performance" })
      .then((adapter) => Boolean(adapter && !adapter.info?.isFallbackAdapter), () => false) ?? Promise.resolve(false);
    return this.hardwareWebGPU;
  }

  setupSpark() {
    if (this.spark) return;
    this.renderer = new WebGLRenderer({ canvas: this.canvas, antialias: false, powerPreference: "high-performance" });
    this.renderer.setPixelRatio(Math.min(devicePixelRatio || 1, 2));
    this.scene = new Scene();
    this.scene.background = new Color("#191919");
    this.spark = new SparkRenderer({
      renderer: this.renderer, autoUpdate: false, enableLod: false, enableDriveLod: false, minSortIntervalMs: 24,
      onDirty: () => { if (this.backend === "WebGL") this.invalidate(); },
    });
    this.scene.add(this.spark, new HemisphereLight(0xffffff, 0xb6b6b6, 1.6));
    const key = new DirectionalLight(0xfff5ea, 2);
    key.position.set(4, 6, 5);
    this.scene.add(key);
  }

  setupFull(webgpu) {
    const key = webgpu ? "webgpuDevice" : "webglDevice";
    if (!this[key]) {
      const canvas = webgpu ? this.fullCanvas : document.createElement("canvas");
      if (!webgpu) {
        canvas.hidden = true;
        canvas.setAttribute("aria-hidden", "true");
        this.fullCanvas.after(canvas);
      }
      this[key] = import("./splat-full.js").then(({ FullSplatRenderer }) =>
        FullSplatRenderer.create(canvas, webgpu, () => {
          this[key] = Promise.resolve(null);
          if (this.full?.canvas === canvas) this.onFallback();
        }, () => {
          if (this.full?.canvas === canvas) this.invalidate();
        })).catch(() => null);
    }
    return this[key];
  }

  resizeCanvas() {
    const width = this.viewport.clientWidth, height = this.viewport.clientHeight;
    if (!width || !height) return;
    if (this.backend === "CUDA") this.cuda.resize(width, height);
    else if (this.full) this.full.resize(width, height);
    else this.renderer?.setSize(width, height, false);
    this.camera.aspect = width / height;
    this.camera.updateProjectionMatrix();
    this.invalidate();
  }

  setOrbit() {
    this.orbit?.dispose();
    this.orbit = new OrbitControls(this.camera, this.viewport);
    this.orbit.enableDamping = false;
    this.orbit.screenSpacePanning = true;
    this.orbit.enabled = this.mode === "orbit";
    this.orbit.target.copy(this.target);
    this.orbit.addEventListener("change", () => this.invalidate());
  }

  clear() {
    this.abort?.abort();
    this.asset = null;
    this.backend = null;
    this.canvas.hidden = true;
    this.fullCanvas.hidden = true;
    this.video.hidden = true;
    this.cuda?.close();
    this.cuda = null;
    if (this.full) {
      this.full.canvas.hidden = true;
      this.full.clear();
      this.full = null;
    }
    this.clearSpark();
  }

  clearSpark() {
    this.reportStreamFrame = null;
    if (this.spark) this.spark.autoUpdate = false;
    if (this.splats) {
      this.scene.remove(this.splats);
      this.splats.dispose();
      this.splats = null;
    }
    this.spark?.clearSplats();
    if (this.mesh) {
      this.scene.remove(this.mesh);
      disposeMesh(this.mesh);
      this.mesh = null;
    }
  }

  prepareView(asset, bounds, keepCamera) {
    const size = bounds.getSize(new Vector3());
    if (!Number.isFinite(size.length()) || bounds.isEmpty()) throw new Error("This PLY has no finite Gaussian bounds.");
    this.asset = asset;
    bounds.getCenter(this.target);
    this.radius = Math.max(size.length() / 2, 1e-5);
    if (asset.orbit_center) {
      const pivot = new Vector3().fromArray(asset.orbit_center);
      this.radius += this.target.distanceTo(pivot);
      this.target.copy(pivot);
    }
    this.camera.near = this.radius / 100000;
    this.camera.far = this.radius * 1000;
    this.camera.up.set(0, asset.up === "z" ? 0 : 1, asset.up === "z" ? 1 : 0);
    this.resizeCanvas();
    if (!keepCamera) {
      this.distance = this.radius;
      this.setOrbit();
      this.reset();
    }
    this.setMeshVisible(this.meshVisible);
  }

  async load(asset, onProgress, onDetail) {
    const keepCamera = this.asset?.id === asset.id;
    if (!keepCamera) {
      this.meshVisible = true;
      this.failedStreamVersion = undefined;
    }
    this.clear();
    const task = new AbortController();
    this.abort = task;
    try {
      if (supportsLocalCuda(asset) && !this.cudaFailures.has(asset.id)) {
        if (await this.loadCuda(asset, task.signal, keepCamera, onProgress)) {
          onDetail(null);
          return true;
        }
      }
      if (task.signal.aborted) return false;
      const stream = asset.stream;
      if (stream && this.failedStreamVersion !== stream.version) {
        try {
          this.setupSpark();
          return await this.loadSpark(asset, task.signal, keepCamera, onProgress, onDetail, stream);
        } catch (error) {
          if (task.signal.aborted) return false;
          console.warn("Could not refine the Gaussian stream.", error);
          this.failedStreamVersion = stream.version;
          this.clearSpark();
          this.backend = null;
          this.canvas.hidden = true;
        }
      }
      onProgress(null, "Loading the original splats…");
      let full = null;
      if (await this.supportsWebGPU() && !task.signal.aborted) {
        onProgress(null, "Preparing the full-detail renderer…");
        full = await this.setupFull(true);
      }
      if (task.signal.aborted) return false;
      if (asset.sh_degree > 3 && !full?.fitsProjectionBuffer(asset.gaussians)) {
        onProgress(null, "Preparing the full-detail renderer…");
        full = await this.setupFull(false);
        if (task.signal.aborted) return false;
      }
      if (full?.fitsProjectionBuffer(asset.gaussians)) {
        const [lower, upper] = await full.load(asset, {
          ply: fileURL(asset.id, "ply", asset.ply_version),
          backing: asset.mesh ? fileURL(asset.id, "mesh", asset.mesh_version) : null,
        }, task.signal, onProgress);
        if (task.signal.aborted) return false;
        this.full = full;
        this.backend = full.webgpu ? "WebGPU" : "WebGL 2 (PlayCanvas)";
        full.canvas.hidden = false;
        this.prepareView(asset, new Box3(new Vector3().fromArray(lower), new Vector3().fromArray(upper)), keepCamera);
        onProgress(null, "Rendering full-detail Gaussians…");
        const ready = await this.firstFrame(task.signal);
        if (ready) onDetail(null);
        return ready;
      }
      if (asset.sh_degree > 3) throw new Error("This asset requires PlayCanvas with WebGPU or WebGL 2.");
      this.setupSpark();
      return await this.loadSpark(asset, task.signal, keepCamera, onProgress, onDetail);
    } catch (error) {
      if (task.signal.aborted) return false;
      this.clear();
      throw error;
    }
  }

  async loadCuda(asset, signal, keepCamera, onProgress) {
    const renderer = new CudaSplatRenderer(this.video, () => this.advanceCudaCamera(), () => {
      this.cudaFailures.add(asset.id);
      this.onFallback();
    });
    this.cuda = renderer;
    onProgress(null, "Loading the original splats on the local GPU…");
    try {
      const [lower, upper] = await renderer.open(asset, signal);
      signal.throwIfAborted();
      this.backend = "CUDA";
      this.video.hidden = false;
      this.prepareView(asset, new Box3(new Vector3().fromArray(lower), new Vector3().fromArray(upper)), keepCamera);
      await renderer.firstPicture();
      return !signal.aborted;
    } catch {
      renderer.close();
      if (!signal.aborted) {
        this.cudaFailures.add(asset.id);
        this.backend = null;
        this.video.hidden = true;
      }
      return false;
    }
  }

  advanceCudaCamera() {
    if (!this.keys.size || !this.asset) return;
    const time = performance.now();
    this.navigate(Math.min(.065, Math.max(.005, (time - this.lastTime) / 1000)));
    this.lastTime = time;
    this.invalidate();
  }

  async loadSpark(asset, signal, keepCamera, onProgress, onDetail, stream) {
    let paged;
    let splats;
    let mesh;
    let refineStream;
    let streamError;
    let addedToScene = false;
    const backing = asset.mesh ? requestFile(asset.id, "mesh", asset.mesh_version, signal)
      .then((response) => response.arrayBuffer())
      .then((bytes) => ({ bytes }), (error) => ({ error })) : null;
    try {
      if (stream) {
        onProgress(null, "Loading splat stream…");
        paged = new SplatStream(fileURL(asset.id, "stream", stream.version));
        await paged.open(this.renderer, asset.gaussians, signal);
        if (signal.aborted) return false;
        splats = new SplatMesh({ paged, enableLod: false });
      } else {
        const response = await requestFile(asset.id, "ply", asset.ply_version, signal);
        let previousPercent;
        splats = new SplatMesh({
          stream: decoderStream(response.body, (error) => { streamError = error; }),
          streamLength: Number(response.headers.get("Content-Length")) || asset.bytes,
          fileType: SplatFileType.PLY, extSplats: true, lod: false, nonLod: true,
          onProgress: ({ loaded, total }) => {
            const percent = total ? Math.min(100, Math.round(100 * loaded / total)) : null;
            if (!signal.aborted && percent !== previousPercent) {
              previousPercent = percent;
              onProgress(percent);
            }
          },
        });
        await splats.initialized;
        if (signal.aborted) return false;
        if (streamError) throw streamError;
      }
      if (backing) {
        onProgress(null, "Loading the backing mesh");
        const { bytes, error } = await backing;
        if (signal.aborted) return false;
        if (error) throw error;
        mesh = (await new GLTFLoader().parseAsync(bytes, "")).scene;
        const { translation = [0, 0, 0], rotation = [0, 0, 0], scale = 1 } = asset.mesh_transform ?? {};
        mesh.position.fromArray(translation);
        mesh.rotation.set(...rotation.map(MathUtils.degToRad));
        mesh.scale.setScalar(scale);
      }
      if (signal.aborted) return false;

      let bounds;
      if (paged) {
        const [lower, upper] = stream.bounds;
        bounds = new Box3(new Vector3().fromArray(lower), new Vector3().fromArray(upper));
      } else {
        bounds = splats.getBoundingBox();
      }
      this.scene.add(splats);
      this.splats = splats;
      if (mesh) {
        this.scene.add(mesh);
        this.mesh = mesh;
      }
      addedToScene = true;
      this.backend = "WebGL";
      this.canvas.hidden = false;
      this.prepareView(asset, bounds, keepCamera);
      onProgress(null, "Sorting Gaussian splats for the first view");
      if (paged) {
        let lastCount;
        let completeVersion = paged.complete ? splats.mappingVersion : Infinity;
        this.reportStreamFrame = (mapping) => {
          if (mapping.mappingVersion >= completeVersion) {
            this.reportStreamFrame = null;
            onDetail(null);
          } else if (mapping.count !== lastCount) {
            lastCount = mapping.count;
            onDetail(mapping.count);
          }
        };
        refineStream = () => paged.refine(() => {
          splats.updateMappingVersion();
          if (paged.complete) completeVersion = splats.mappingVersion;
          this.invalidate();
        }, (error) => {
          if (signal.aborted) return;
          console.warn("Could not refine the Gaussian stream.", error);
          this.failedStreamVersion = stream.version;
          this.onFallback();
        });
      }
      await this.spark.update({ scene: this.scene, camera: this.camera });
      if (signal.aborted) return false;
      this.spark.autoUpdate = true;
      const ready = await this.firstFrame(signal);
      if (ready) {
        if (refineStream) refineStream();
        else onDetail(null);
      }
      return ready;
    } finally {
      if (!addedToScene) {
        if (splats) splats.dispose();
        else paged?.dispose();
        if (mesh) disposeMesh(mesh);
      }
    }
  }

  setMeshVisible(visible) {
    this.meshVisible = visible;
    if (this.mesh) this.mesh.visible = visible;
    this.full?.setMeshVisible(visible);
    this.invalidate();
  }

  firstFrame(signal) {
    return new Promise((resolve) => {
      const finish = () => {
        clearTimeout(timeout);
        signal.removeEventListener("abort", finish);
        if (this.onFirstFrame === ready) this.onFirstFrame = null;
        resolve(!signal.aborted);
      };
      const ready = () => {
        this.onFirstFrame = null;
        if (this.full) this.full.finishFrame().then(finish, finish);
        else finish();
      };
      // Let users navigate even if the saved camera initially sees no splats.
      const timeout = setTimeout(finish, 8000);
      signal.addEventListener("abort", finish, { once: true });
      this.onFirstFrame = ready;
      this.invalidate();
    });
  }

  setFov(fov) {
    this.camera.fov = fov;
    this.camera.updateProjectionMatrix();
    this.controls.fov.value = String(Math.round(fov));
    this.invalidate();
  }

  fit(direction, viewUp) {
    if (!this.asset) return;
    const zUp = this.asset.up === "z";
    const back = new Vector3().fromArray(direction ?? this.asset.direction ?? (zUp ? [1.3, -3.7, 2.4] : [0, 0, 1]));
    if (back.lengthSq() === 0) back.set(0, zUp ? -1 : 0, zUp ? 0 : 1);
    const halfFov = MathUtils.degToRad(this.camera.fov / 2);
    const limitingFov = Math.min(halfFov, Math.atan(Math.tan(halfFov) * this.camera.aspect));
    this.distance = 1.1 * this.radius / Math.sin(limitingFov);
    const position = this.target.clone().addScaledVector(back.normalize(), this.distance);
    const orientation = viewUp && new Quaternion().setFromRotationMatrix(new Matrix4().lookAt(position, this.target, viewUp));
    this.orbit.target.copy(this.target);
    this.placeCamera(position, orientation);
  }

  showPole(sign) {
    const back = this.camera.up.clone().multiplyScalar(sign);
    const viewUp = back.clone().cross(new Vector3(1, 0, 0));
    this.fit(back.toArray(), viewUp);
  }

  reset() {
    this.applyView(0);
  }

  applyView(index) {
    if (!this.asset) return;
    const view = this.asset.views[index];
    if (!view) {
      this.setFov(50);
      this.fit();
      return;
    }
    const halfFov = MathUtils.degToRad(view.fov / 2);
    const fitAspect = Math.max(1, view.aspect / this.camera.aspect);
    this.setFov(Math.min(150, MathUtils.radToDeg(2 * Math.atan(Math.tan(halfFov) * fitAspect))));
    const position = new Vector3().fromArray(view.position);
    const [w, x, y, z] = view.quaternion;
    const orientation = new Quaternion(x, y, z, w).normalize();
    const forward = new Vector3(0, 0, -1).applyQuaternion(orientation);
    const towardSubject = new Vector3().subVectors(this.target, position).dot(forward);
    this.distance = Math.max(towardSubject, this.radius * .08);
    this.orbit.target.copy(position).addScaledVector(forward, this.distance);
    this.placeCamera(position, orientation);
  }

  placeCamera(position, orientation) {
    this.camera.position.copy(position);
    this.orbit.update();
    if (orientation) {
      // OrbitControls nudges exact poles to avoid a singularity when dragging.
      this.camera.position.copy(position);
      this.camera.quaternion.copy(orientation);
    }
    this.invalidate();
  }

  setMode(mode) {
    if (mode === this.mode) return;
    this.mode = mode;
    this.keys.clear();
    this.orbit.enabled = mode === "orbit";
    if (this.orbit.enabled) {
      const forward = this.camera.getWorldDirection(new Vector3());
      this.orbit.target.copy(this.camera.position).addScaledVector(forward, this.distance);
      this.orbit.update();
    } else {
      this.distance = this.camera.position.distanceTo(this.orbit.target);
    }
    this.invalidate();
  }

  bindCameraControls() {
    const element = this.viewport;
    let pointer = null;
    element.addEventListener("pointerdown", (event) => {
      element.focus({ preventScroll: true });
      if (this.mode !== "fly" || event.button !== 0) return;
      pointer = { id: event.pointerId, x: event.clientX, y: event.clientY };
      element.setPointerCapture(pointer.id);
    });
    element.addEventListener("pointermove", (event) => {
      if (this.mode !== "fly" || event.pointerId !== pointer?.id) return;
      this.camera.rotateY((pointer.x - event.clientX) * .003);
      this.camera.rotateX((pointer.y - event.clientY) * .003);
      pointer.x = event.clientX;
      pointer.y = event.clientY;
      this.invalidate();
    });
    for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
      element.addEventListener(type, (event) => {
        if (event.pointerId === pointer?.id) pointer = null;
      });
    }
    element.addEventListener("wheel", (event) => {
      if (this.mode !== "fly") return;
      event.preventDefault();
      this.camera.translateZ(Math.sign(event.deltaY) * this.distance * .12);
      this.invalidate();
    }, { passive: false });
    element.addEventListener("keydown", (event) => {
      if (event.ctrlKey || event.metaKey || event.altKey || !MOVEMENT.has(event.code)) return;
      event.preventDefault();
      const first = !this.keys.has(event.code);
      this.keys.add(event.code);
      if (first && this.asset) {
        this.lastTime = performance.now();
        this.navigate(.03);
        if (this.backend === "CUDA") {
          requestAnimationFrame(() => {
            if (this.backend === "CUDA" && performance.now() - this.lastTime >= 5) this.advanceCudaCamera();
          });
        }
      }
      this.invalidate();
    });
    element.addEventListener("keyup", (event) => this.keys.delete(event.code));
    element.addEventListener("blur", () => this.keys.clear());
  }

  navigate(dt) {
    const held = (key) => this.keys.has(key) ? 1 : 0;
    const yaw = held("ArrowLeft") - held("ArrowRight");
    const pitch = held("ArrowUp") - held("ArrowDown");
    const side = held("KeyD") - held("KeyA");
    const rise = held("KeyR") - held("KeyF");
    const depth = held("KeyS") + held("Minus") - held("KeyW") - held("Equal");
    if (this.mode === "orbit") {
      const offset = this.camera.position.clone().sub(this.orbit.target);
      const speed = Math.max(this.radius * .02, offset.length()) * dt;
      if (yaw || pitch) {
        offset.applyAxisAngle(this.camera.up, yaw * dt);
        if (pitch) {
          const polar = offset.angleTo(this.camera.up);
          const right = this.camera.up.clone().cross(offset).normalize();
          if (!right.lengthSq()) right.set(1, 0, 0).applyQuaternion(this.camera.quaternion);
          offset.applyAxisAngle(right, MathUtils.clamp(polar + pitch * dt, 0, Math.PI) - polar);
        }
      }
      const pan = new Vector3(side * speed, rise * speed, 0).applyQuaternion(this.camera.quaternion);
      this.orbit.target.add(pan);
      this.camera.position.copy(this.orbit.target).addScaledVector(offset, Math.exp(depth * dt));
      this.orbit.update();
    } else {
      const speed = this.distance * .8 * dt;
      this.camera.translateX(side * speed).translateY(rise * speed).translateZ(depth * speed);
      this.camera.rotateY(yaw * dt).rotateX(pitch * dt).rotateZ((held("KeyQ") - held("KeyE")) * dt);
    }
  }

  invalidate() {
    if (this.backend === "CUDA") {
      if (!this.cudaFrame) {
        this.cudaFrame = true;
        queueMicrotask(() => {
          this.cudaFrame = false;
          if (this.backend === "CUDA") this.cuda.render(this.camera);
        });
      }
      return;
    }
    if (this.frame) return;
    this.frame = requestAnimationFrame((time) => {
      this.frame = 0;
      if (this.keys.size && this.asset) {
        this.navigate(Math.min(.065, Math.max(.01, (time - this.lastTime) / 1000)));
        this.invalidate();
      }
      this.lastTime = time;
      if (this.full) {
        this.full.render(this.camera);
        if (this.full.readyToDraw) this.onFirstFrame?.();
      } else if (this.backend === "WebGL") {
        this.renderer.render(this.scene, this.camera);
        if (this.onFirstFrame || this.reportStreamFrame) {
          const mapping = this.spark.display.mapping.find(({ node }) => node === this.splats);
          if (mapping) {
            this.reportStreamFrame?.(mapping);
            if (this.spark.activeSplats > 0) this.onFirstFrame?.();
          }
        }
      }
    });
  }
}
