import init, { BrowserView, sponsor_completion } from "./slint-workspace.js";
import contract from "./workspace.json" with { type: "json" };
import { mountAccessibility } from "./slint-accessibility.js";
import { mountFiles } from "./slint-files.js";

const status = document.getElementById("status");
const workspace = document.getElementById("workspace");
const sponsorKey = `pancake-prompt:${contract.sponsor.id}`;
const sponsorOptOut = `${sponsorKey}:opt-out`;
const exportPreference = "pancake-export-image";
const emptyBytes = new Uint8Array();

function preference(key) {
    try { return localStorage.getItem(key) || ""; }
    catch { return ""; }
}

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

async function open() {
    try {
        await init();
        let view;
        let unsaved = false;
        let unsavedRetouch = false;
        let publication = null;
        const retouchExports = new Map();
        let retouchSamples = null;
        let pendingPaint = null;

        function flushRetouchSamples() {
            if (pendingPaint !== null) cancelAnimationFrame(pendingPaint);
            pendingPaint = null;
            if (!retouchSamples) return;
            worker.postMessage(retouchSamples);
            retouchSamples = null;
        }
        let downloadUrl;
        const pending = [];
        const receive = (event, bytes = emptyBytes) => {
            if (view) return view.receive(JSON.stringify(event), bytes);
            pending.push([event, bytes]);
            return false;
        };
        const delivery = (reply) => receive({ type: "delivery", reply });
        const files = mountFiles(workspace, receive);
        const worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });

        function finish(current, outcome, detail = "") {
            if (publication !== current) return;
            publication = null;
            delivery({ stage: "finished", id: current.id, outcome, detail });
        }

        function failExport(current, error) {
            if (error?.name === "AbortError" || current.cancelled) finish(current, "cancelled");
            else finish(current, "failed", diagnostic(error));
        }

        function deliveryStatus(current, message) {
            if (publication === current && !current.cancelled) {
                delivery({ stage: "status", id: current.id, message });
            }
        }

        async function exportStack(command) {
            publication = command;
            try {
                const destination = await files.chooseDestination(command);
                if (publication !== command) return;
                command.destination = destination;
                deliveryStatus(command, "Preparing export…");
                const { id, result, artifact, name } = command;
                worker.postMessage({ type: "export", id, result, artifact, name: destination?.name ?? name });
            } catch (error) {
                failExport(command, error);
            }
        }

        function cancelExport(id) {
            const current = publication;
            if (current?.id !== id) return;
            // Rust owns the pending action while dispatching this callback.
            queueMicrotask(() => {
                if (publication !== current) return;
                if (current.phase === "committing") {
                    deliveryStatus(current, "Finishing export…");
                } else if (current.phase === "writing") {
                    deliveryStatus(current, "Cancelling export…");
                    current.cancelled = true;
                } else {
                    finish(current, "cancelled");
                }
            });
        }

        async function publishFile(current, bytes) {
            try {
                if (!(bytes instanceof Uint8Array) || !bytes.length) {
                    throw new Error("The encoder did not return an export.");
                }
                if (current.destination) {
                    await files.protectSources(current.destination);
                    if (publication !== current) return;
                    current.phase = "writing";
                    deliveryStatus(current, "Writing file…");
                    const blob = new Blob([bytes], { type: current.mime });
                    const writer = await current.destination.createWritable({ mode: "exclusive" });
                    try {
                        if (!current.cancelled) await writer.write(blob);
                        if (current.cancelled) {
                            await writer.abort().catch(() => {});
                            finish(current, "cancelled");
                            return;
                        }
                        current.phase = "committing";
                        await writer.close();
                    } catch (error) {
                        await writer.abort().catch(() => {});
                        throw error;
                    }
                    finish(current, "saved", current.destination.name);
                } else {
                    const blob = new Blob([bytes], { type: current.mime });
                    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
                    downloadUrl = URL.createObjectURL(blob);
                    const link = Object.assign(document.createElement("a"), { href: downloadUrl, download: current.name });
                    document.body.append(link);
                    link.click();
                    link.remove();
                    finish(current, "download", current.name);
                }
            } catch (error) {
                failExport(current, error);
            }
        }

        function retouchStatus(command, message, type = "retouch-status") {
            receive({ type, document: command.document, message });
        }

        async function chooseRetouchFile(command) {
            try {
                const accept = command.operation === "open" ? ".pancake"
                    : command.operation === "import-mask" ? ".png" : "image/*,.tif,.exr,.dng,.cr3";
                const file = await new Promise((resolve) => {
                    const input = Object.assign(document.createElement("input"), { type: "file", accept });
                    input.hidden = true;
                    const settle = (file) => { input.remove(); resolve(file); };
                    input.addEventListener("change", () => settle(input.files[0]), { once: true });
                    input.addEventListener("cancel", () => settle(null), { once: true });
                    document.body.append(input);
                    input.click();
                });
                if (file) worker.postMessage({ ...command, type: "retouch-project", file });
                else retouchStatus(command, "File selection cancelled.");
            } catch (error) {
                retouchStatus(command, diagnostic(error), "retouch-error");
            }
        }

        async function chooseRetouchDestination(command) {
            try {
                const destination = await files.chooseDestination(command);
                retouchExports.set(command.id, { ...command, destination });
                worker.postMessage({ ...command, type: "retouch-export" });
            } catch (error) {
                retouchStatus(command, error.name === "AbortError" ? "Export cancelled." : diagnostic(error),
                    error.name === "AbortError" ? "retouch-status" : "retouch-error");
            }
        }

        async function publishRetouch(event, bytes) {
            const command = retouchExports.get(event.id);
            if (!command) return;
            retouchExports.delete(event.id);
            try {
                const blob = new Blob([bytes], { type: command.mime });
                if (command.destination) {
                    await files.protectSources(command.destination);
                    const writable = await command.destination.createWritable({ mode: "exclusive" });
                    try {
                        await writable.write(blob);
                        await writable.close();
                    } catch (error) {
                        await writable.abort().catch(() => {});
                        throw error;
                    }
                    if (["save", "portable"].includes(command.operation)) {
                        worker.postMessage({ type: "retouch-saved", document: event.document, savePoint: event.savePoint });
                    }
                    retouchStatus(command, `Published revision ${event.revision} · ${command.destination.name || command.name}`);
                } else {
                    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
                    downloadUrl = URL.createObjectURL(blob);
                    const link = Object.assign(document.createElement("a"), { href: downloadUrl, download: command.name });
                    document.body.append(link);
                    link.click();
                    link.remove();
                    retouchStatus(command, `Download requested for ${command.name}.`);
                }
            } catch (error) {
                retouchStatus(command, diagnostic(error), "retouch-error");
            }
        }

        function trackSponsor() {
            const record = () => {
                if (localStorage.getItem(sponsorOptOut) !== null) return;
                const next = sponsor_completion(localStorage.getItem(sponsorKey) ?? "0");
                localStorage.setItem(sponsorKey, String(next));
                if (next === 0) receive({ type: "show-sponsor" });
            };
            void Promise.resolve().then(() => navigator.locks
                ? navigator.locks.request(sponsorKey, record) : record()).catch(() => {});
        }

        function dispatch(serialized) {
            const command = JSON.parse(serialized);
            if (command.type === "retouch-input" && command.input.action === "move") {
                if (retouchSamples?.document !== command.document) flushRetouchSamples();
                retouchSamples ??= { ...command, type: "retouch-samples", samples: [] };
                retouchSamples.samples.push(command.input);
                pendingPaint ??= requestAnimationFrame(flushRetouchSamples);
                return;
            }
            flushRetouchSamples();
            switch (command.type) {
                case "open-files": void files.openFiles(); break;
                case "open-folder": void files.openFolder(command.recent); break;
                case "prepare-recent-export": void files.prepareRecent(command.id, command.recent); break;
                case "forget-prepared-folder": files.forgetPrepared(command.id); break;
                case "open-prepared-folder": void files.openPreparedFolder(command.recent); break;
                case "open-samples": void files.samples(); break;
                case "retain-files": files.retain(command.ids); break;
                case "clear-recent": void files.clearHistory(); break;
                case "open-source-notices": window.open("./source.html", "_blank", "noopener,noreferrer"); break;
                case "export": void exportStack(command); break;
                case "retouch-picker": void chooseRetouchFile(command); break;
                case "retouch-save-picker": void chooseRetouchDestination(command); break;
                case "cancel-export": cancelExport(command.id); break;
                case "store-export-recipe":
                    try { localStorage.setItem(exportPreference, JSON.stringify(command.value)); }
                    catch { /* A preference write does not change the file outcome. */ }
                    break;
                case "unsaved": unsaved = command.value; break;
                case "unsaved-retouch": unsavedRetouch = command.value; break;
                case "stack-completed": trackSponsor(); break;
                case "sponsor-action":
                    if (command.optOut) localStorage.setItem(sponsorOptOut, "true");
                    if (command.link) window.open(contract.sponsor.url, "_blank", "noopener,noreferrer");
                    break;
                case "store-theme": localStorage.setItem("pancake-theme", command.value); break;
                case "store-accent": localStorage.setItem("pancake-accent", command.value); break;
                case "thumbnail":
                case "preview":
                    worker.postMessage({ ...command, file: files.file(command.file) });
                    break;
                case "warm-previews":
                    worker.postMessage({
                        ...command,
                        requests: command.requests.map((preview) => ({ ...preview, file: files.file(preview.file) })),
                    });
                    break;
                case "stack": worker.postMessage({ ...command, sourceIds: command.files, files: command.files.map(files.file) }); break;
                default: worker.postMessage(command);
            }
        }

        worker.addEventListener("message", ({ data: { bytes, ...event } }) => {
            if (event.type === "retouch-file") {
                void publishRetouch(event, bytes);
            } else if (event.type === "export") {
                if (publication?.id === event.id) void publishFile(publication, bytes);
            } else if (event.type === "export-progress") {
                if (publication?.id === event.id && event.total > 1) {
                    deliveryStatus(publication, `Encoding frame ${event.completed} of ${event.total}…`);
                }
            } else if (event.type === "operation-error") {
                if (publication?.id === event.id) finish(publication, "failed", event.message);
            } else {
                receive(event, bytes);
            }
        });
        worker.addEventListener("error", (event) => {
            const message = event.message || "The browser worker is unavailable.";
            if (publication && publication.phase !== "writing" && publication.phase !== "committing") {
                finish(publication, "failed", message);
            }
            receive({ type: "unavailable", message });
        });
        window.addEventListener("beforeunload", (event) => {
            if (unsaved || unsavedRetouch) {
                event.preventDefault();
                event.returnValue = "";
            }
        });
        const publish = mountAccessibility(document.getElementById("accessibility"),
            (node, action, value) => view?.accessibility_action(node, action, value),
            (key) => view?.accessibility_key(key));
        view = await BrowserView.open(publish, dispatch, preference("pancake-theme"), preference("pancake-accent"));
        delivery({
            stage: "configured",
            preference: preference(exportPreference),
            canPick: typeof window.showSaveFilePicker === "function",
        });
        const canvas = document.getElementById("canvas");
        canvas.tabIndex = -1;
        const pointer = (event) => view.retouch_pointer(
            event.pointerType === "pen" && event.pressure > 0 ? event.pressure : 1,
            event.pointerType === "touch",
        );
        canvas.addEventListener("pointerdown", pointer, { capture: true });
        canvas.addEventListener("pointermove", pointer, { capture: true });
        document.addEventListener("keydown", (event) => {
            const target = event.target;
            const editing = target === canvas ? undefined
                : Boolean(target.matches?.('input[type="text"], textarea') || target.isContentEditable);
            if (!event.defaultPrevented && view.shortcut_key(event, editing)) {
                event.preventDefault();
                event.stopPropagation();
            }
        }, { capture: true });
        const fit = () => view.resize(workspace.clientWidth, workspace.clientHeight);
        const layout = new ResizeObserver(fit);
        layout.observe(workspace);
        fit();
        for (const [event, bytes] of pending) receive(event, bytes);
        pending.length = 0;
        status.hidden = true;
        workspace.inert = false;
        return view;
    } catch (error) {
        status.textContent = String(error);
        throw error;
    }
}

// Keep the Slint window alive while its browser event loop is installed.
export const view = await open();
