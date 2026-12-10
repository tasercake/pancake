import {
  AppBase, AppOptions, ASPECT_MANUAL, Asset, CameraComponentSystem, Color, ContainerHandler, Entity,
  FILLMODE_NONE, GSplatComponentSystem, GSplatHandler, GSPLATDATA_LARGE, GSPLAT_RENDERER_RASTER_GPU_SORT,
  LightComponentSystem, PIXELFORMAT_RGBA8, RenderComponentSystem, RenderTarget, RESOLUTION_FIXED,
  Texture, TextureHandler, WebgpuGraphicsDevice,
} from "playcanvas";

export class FullSplatRenderer {
  static async create(canvas, onError) {
    const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
    if (!adapter || adapter.info.isFallbackAdapter) throw new Error("Stackroom needs hardware WebGPU on the renderer host.");
    const device = new WebgpuGraphicsDevice(canvas, { alpha: false, antialias: false, powerPreference: "high-performance" });
    try {
      await device.initWebGpu();
    } catch (error) {
      device.destroy();
      throw error;
    }
    const app = new AppBase(canvas);
    const options = new AppOptions();
    options.graphicsDevice = device;
    options.componentSystems = [CameraComponentSystem, LightComponentSystem, RenderComponentSystem, GSplatComponentSystem];
    options.resourceHandlers = [ContainerHandler, GSplatHandler, TextureHandler];
    app.init(options);
    device.on("devicelost", onError);
    const renderer = new FullSplatRenderer(app);
    renderer.adapter = {
      vendor: adapter.info.vendor, description: adapter.info.description,
      backend: adapter.info.backend ?? "WebGPU",
    };
    return renderer;
  }

  constructor(app) {
    this.app = app;
    this.fileNumber = 0;
    app.setCanvasFillMode(FILLMODE_NONE);
    app.setCanvasResolution(RESOLUTION_FIXED, 1, 1);
    const params = app.scene.gsplat;
    params.renderer = GSPLAT_RENDERER_RASTER_GPU_SORT;
    params.dataFormat = GSPLATDATA_LARGE;
    params.splatBudget = 0;
    params.minPixelSize = 0;
    params.minContribution = 0;
    params.foveationStrength = 0;
    this.camera = new Entity("View");
    this.camera.addComponent("camera", { clearColor: new Color(25 / 255, 25 / 255, 25 / 255) });
    this.camera.camera.aspectRatioMode = ASPECT_MANUAL;
    app.root.addChild(this.camera);
    app.scene.ambientLight.set(.55, .55, .55);
    const key = new Entity("Key light");
    key.addComponent("light", { type: "directional", color: new Color(1, .96, .92), intensity: 2 });
    key.setEulerAngles(42, 0, -38);
    app.root.addChild(key);
  }

  fitsProjectionBuffer(count) {
    // PlayCanvas 2.24.4 uses 32 bytes of projection storage per Gaussian.
    return count * 32 <= this.app.graphicsDevice.wgpu.limits.maxStorageBufferBindingSize;
  }

  async read(url, type, filename, signal, progress) {
    const response = await fetch(url, { signal });
    if (!response.ok) throw new Error(`Could not open the ${type === "gsplat" ? "Gaussian PLY" : "backing mesh"}.`);
    const contents = type === "gsplat" ? response : await response.arrayBuffer();
    signal.throwIfAborted();
    // PlayCanvas keys in-flight parses by URL. Give each response its own key so a
    // reselected asset cannot join the aborted parse of an earlier response.
    const file = new Asset(filename, type, { url: `${url}#${++this.fileNumber}`, filename, contents }, { reorder: false });
    this.app.assets.add(file);
    let previous;
    if (progress) {
      file.on("progress", (loaded, total) => {
        const percent = total ? Math.min(100, Math.round(100 * loaded / total)) : null;
        if (!signal.aborted && percent !== previous) {
          previous = percent;
          progress(percent);
        }
      });
    }
    try {
      await new Promise((resolve, reject) => {
        file.once("load", resolve);
        file.once("error", reject);
        this.app.assets.load(file);
      });
      signal.throwIfAborted();
      return file;
    } catch (error) {
      this.release(file);
      throw error;
    }
  }

  async load(asset, { ply, backing }, signal, onProgress) {
    const files = [];
    const group = new Entity("Asset");
    try {
      const file = await this.read(ply, "gsplat", "source.ply", signal, onProgress);
      files.push(file);
      if (file.resource.numSplats !== asset.gaussians) throw new Error("The PLY Gaussian count changed. Refresh the library.");
      const node = new Entity("Gaussians");
      node.addComponent("gsplat", { unified: true, asset: file });
      group.addChild(node);
      let mesh;
      if (backing) {
        onProgress(null, "Loading the backing mesh…");
        const glb = await this.read(backing, "container", "backing.glb", signal);
        files.push(glb);
        mesh = glb.resource.instantiateRenderEntity();
        const { translation = [0, 0, 0], rotation = [0, 0, 0], scale = 1 } = asset.mesh_transform ?? {};
        // Match the XYZ local rotation used by saved mesh transforms.
        const [x, y, z] = rotation;
        mesh.rotateLocal(x, 0, 0);
        mesh.rotateLocal(0, y, 0);
        mesh.rotateLocal(0, 0, z);
        mesh.setLocalPosition(...translation);
        mesh.setLocalScale(scale, scale, scale);
        group.addChild(mesh);
      }
      signal.throwIfAborted();
      this.app.root.addChild(group);
      this.loaded = { group, files, mesh };
      const { aabb } = file.resource;
      return [aabb.getMin().toArray(), aabb.getMax().toArray()];
    } catch (error) {
      group.destroy();
      files.forEach((file) => this.release(file));
      throw error;
    }
  }

  release(file) {
    file.unload();
    this.app.assets.remove(file);
    file.off();
  }

  clear() {
    if (!this.loaded) return;
    const { group, files } = this.loaded;
    this.loaded = null;
    group.destroy();
    // Let PlayCanvas retire the old camera's work buffers before unloading
    // the PLY, including when the next view uses the other canvas.
    if (!this.app.graphicsDevice.contextLost) this.draw();
    files.forEach((file) => this.release(file));
  }

  async capture(view) {
    const { width, height } = view;
    if (this.target?.width !== width || this.target?.height !== height) {
      this.target?.destroyTextureBuffers();
      this.target?.destroy();
      const colorBuffer = new Texture(this.app.graphicsDevice, {
        name: "Stackroom viewport", width, height, format: PIXELFORMAT_RGBA8, mipmaps: false,
      });
      this.target = new RenderTarget({ name: "Stackroom viewport", colorBuffer, depth: true });
      this.camera.camera.renderTarget = this.target;
    }
    this.camera.setPosition(...view.position);
    this.camera.setRotation(...view.quaternion);
    this.camera.camera.aspectRatio = view.size[0] / view.size[1];
    this.camera.camera.fov = view.fov;
    [this.camera.camera.nearClip, this.camera.camera.farClip] = view.clip;
    if (this.loaded.mesh) this.loaded.mesh.enabled = view.mesh;
    this.draw();
    return this.target.colorBuffer.read(0, 0, width, height, { immediate: true });
  }

  draw() {
    this.app.update(0);
    this.app.fire("framerender");
    this.app.render();
    this.app.fire("frameend");
  }
}
