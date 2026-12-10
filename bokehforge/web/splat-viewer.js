import { Box3, MathUtils, Matrix4, PerspectiveCamera, Quaternion, Vector3 } from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { RemoteSplat } from "./splat-remote.js";

const MOVEMENT = new Set(["KeyW", "KeyS", "KeyA", "KeyD", "KeyR", "KeyF", "KeyQ", "KeyE",
  "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Equal", "Minus"]);

export class SplatViewer {
  constructor(viewport, video, still, controls, onError) {
    this.viewport = viewport;
    this.still = still;
    this.video = video;
    this.controls = controls;
    this.onError = onError;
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
    window.addEventListener("resize", () => this.resizeCanvas());
  }

  resizeCanvas() {
    const width = this.viewport.clientWidth;
    const height = this.viewport.clientHeight;
    if (!width || !height) return;
    const ratio = Math.min(devicePixelRatio || 1, 4096 / Math.max(width, height), Math.sqrt(3840 * 2160 / (width * height)));
    this.size = [Math.max(1, Math.floor(width * ratio)), Math.max(1, Math.floor(height * ratio))];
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
    this.remote?.close();
    this.remote = null;
    this.asset = null;
    this.keys.clear();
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

  async load(asset, onProgress, onMode) {
    const keepCamera = this.asset?.id === asset.id;
    if (!keepCamera) this.meshVisible = true;
    this.clear();
    const remote = new RemoteSplat(this.video, this.still, onProgress, onMode, (error) => {
      if (this.remote === remote) this.onError(error);
    });
    this.remote = remote;
    try {
      const bounds = await remote.open(asset);
      if (!bounds || remote !== this.remote) return false;
      this.prepareView(asset, new Box3(new Vector3().fromArray(bounds[0]), new Vector3().fromArray(bounds[1])), keepCamera);
      return await remote.firstPicture();
    } catch (error) {
      remote.close();
      throw error;
    }
  }

  setMeshVisible(visible) {
    this.meshVisible = visible;
    this.invalidate();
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
    if (this.frame) return;
    this.frame = requestAnimationFrame((time) => {
      this.frame = 0;
      if (this.keys.size && this.asset) {
        this.navigate(Math.min(.065, Math.max(.01, (time - this.lastTime) / 1000)));
        this.invalidate();
      }
      this.lastTime = time;
      if (this.asset && this.size) {
        this.remote?.move({
          size: this.size, position: this.camera.position.toArray(), quaternion: this.camera.quaternion.toArray(),
          clip: [this.camera.near, this.camera.far], fov: this.camera.fov, mesh: this.meshVisible,
        });
      }
    });
  }
}
