import { FullSplatRenderer } from "./splat-full.js";

const token = location.hash.slice(1);
const address = new URL("/api/splats/worker", location.href);
address.protocol = location.protocol === "https:" ? "wss:" : "ws:";
address.searchParams.set("session", token);
const socket = new WebSocket(address);
const task = new AbortController();
let renderer;

function send(op, fields) {
  if (socket.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ op, ...fields }));
}

function file(asset, part) {
  const query = new URLSearchParams({ id: asset.id, part, session: token,
    v: part === "ply" ? asset.ply_version : asset.mesh_version });
  return `/api/splats/file?${query}`;
}

socket.addEventListener("close", () => task.abort());
socket.addEventListener("message", async (event) => {
  try {
    const message = JSON.parse(event.data);
    if (message.op === "open") {
      const { asset } = message;
      send("progress", { message: "Starting the server GPU…" });
      renderer = await FullSplatRenderer.create(document.createElement("canvas"),
        () => send("error", { message: "The server GPU was disconnected." }));
      if (!renderer.fitsProjectionBuffer(asset.gaussians)) {
        throw new Error("This asset exceeds the server GPU's full-detail splat buffer.");
      }
      const bounds = await renderer.load(asset, {
        ply: file(asset, "ply"), backing: asset.mesh ? file(asset, "mesh") : null,
      }, task.signal, (percent, message) => send("progress", { percent, message }));
      send("ready", { bounds, adapter: renderer.adapter });
    } else if (message.op === "draw") {
      const pixels = await renderer.capture(message.frame);
      if (!task.signal.aborted) socket.send(pixels);
    }
  } catch (error) {
    if (!task.signal.aborted) send("error", { message: error.message || "The server GPU could not render this view." });
  }
});
