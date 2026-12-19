import init, { BrowserView, sponsor_completion } from "./slint-workspace.js";
import contract from "./workspace.json" with { type: "json" };
import { mountAccessibility } from "./slint-accessibility.js";
import { mountFiles } from "./slint-files.js";
import { fetchStartupWasm } from "./startup-wasm.js";

const workspace = document.getElementById("workspace");
const sponsorKey = `pancake-prompt:${contract.sponsor.id}`;
const sponsorOptOut = `${sponsorKey}:opt-out`;
const exportPreference = "pancake-export-image";
const originalAccept = ["image/*", ...contract.source_extensions.map(extension => `.${extension}`)].join(",");
const emptyBytes = new Uint8Array();

function preference(key) {
    try { return localStorage.getItem(key) || ""; }
    catch { return ""; }
}

function diagnostic(error) {
    return error instanceof DOMException ? error.name + " · " + error.message
        : error instanceof Error ? error.message : String(error);
}

function sameSavePoint(left, right) {
    return Array.isArray(left) && Array.isArray(right) && left.length === right.length
        && left.every((value, index) => value === right[index]);
}

async function reserveBatchDestination(folder, fileName) {
    const suffix = fileName.slice(fileName.lastIndexOf("."));
    const stem = fileName.slice(0, -suffix.length);
    for (let index = 1; index <= 1000; ++index) {
        const name = index === 1 ? fileName : `${stem} (${index})${suffix}`;
        try {
            await folder.getFileHandle(name);
            continue;
        } catch (error) {
            if (error.name === "TypeMismatchError") continue;
            if (error.name !== "NotFoundError") throw error;
        }
        const handle = await folder.getFileHandle(name, { create: true });
        const placeholder = await handle.getFile();
        if (placeholder.size !== 0) continue;
        return { folder, handle, placeholder };
    }
    throw new Error("Choose another folder for the batch exports.");
}

async function unchangedBatchDestination({ folder, handle, placeholder }) {
    const current = await folder.getFileHandle(handle.name);
    if (await current.isSameEntry?.(handle) === false) return false;
    const file = await current.getFile();
    return file.size === 0 && file.lastModified === placeholder.lastModified;
}

export async function open(startup) {
    let worker;
    try {
        let view;
        let unsaved = false;
        let unsavedRetouch = false;
        let unsavedProjectTabs = false;
        let selectedEditorFile = null;
        const openingProjects = new Map();
        let publication = null;
        let batchFolder = null;
        let retouchSamples = null;
        let pendingPaint = null;

        // A synchronous Wasm render cannot see later worker messages. Keep the next
        // absolute preview here until completion. Stroke samples are never replaced.
        let rendering = null, queued = null, sequence = 0;
        const superseded = new Set();
        function previewKind(command) {
            if (command.type === "retouch-samples" || command.type === "retouch-view") return command.type;
            if (command.input?.action === "align-drag" && command.input.text === "move") return "align";
            if (command.input?.action === "mask" && command.input.text === "preview-feather") return "feather";
            return null;
        }
        function sendPreview(command) {
            rendering = { ...command, previewId: ++sequence };
            worker.postMessage(rendering);
        }
        function flushPreview() {
            if (queued) sendPreview(queued);
            queued = null;
            rendering = null;
        }
        function preview(command) {
            if (!rendering || rendering.document !== command.document ||
                previewKind(rendering) !== previewKind(command)) {
                flushPreview();
                sendPreview(command);
                return;
            }
            if (queued && command.samples) command.samples = queued.samples.concat(command.samples);
            queued = command;
            superseded.add(rendering.previewId);
        }

        function flushRetouchSamples() {
            if (pendingPaint !== null) cancelAnimationFrame(pendingPaint);
            pendingPaint = null;
            if (!retouchSamples) return;
            preview(retouchSamples);
            retouchSamples = null;
        }
        let downloadUrl;
        const confirmedDestinations = new Map();
        const pending = [];
        const receive = (event, bytes = emptyBytes) => {
            if (view) return view.receive(JSON.stringify(event), bytes);
            pending.push([event, bytes]);
            return false;
        };
        const delivery = (reply) => receive({ type: "delivery", reply });
        const editorDestinations = new Map();
        const localEditKeys = new Map();
        let selectedEditorHandle = null;
        let replacedShortcut;
        const files = mountFiles(workspace, receive, command => worker.postMessage(command));
        const workerFailure = "The compute worker couldn’t load. Reload Pancake Stacker or try another browser.";
        try {
            worker = new Worker(new URL("./worker.js", import.meta.url));
        } catch (error) {
            throw new Error(workerFailure, { cause: error });
        }
        const restored = files.restoreStackSession();
        let settleCompute;
        const computeSettled = new Promise(resolve => { settleCompute = resolve; });

        function finish(current, outcome, detail = "", replaced = []) {
            if (publication !== current) return;
            publication = null;
            delivery({ stage: "finished", id: current.id, outcome, detail, replaced });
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

        async function startExport(command) {
            publication = command;
            try {
                let destination;
                if (command.batch != null) {
                    if (batchFolder?.id !== command.batch) {
                        const folder = await window.showDirectoryPicker({ mode: "readwrite", id: "pancake-batch-exports" });
                        if (publication !== command) return;
                        batchFolder = { id: command.batch, folder };
                    }
                    command.directory = batchFolder.folder;
                } else if (command.quickProject && !command.downloadProject) {
                    const known = editorDestinations.get(command.document);
                    if (known) {
                        const allowed = await known.handle.requestPermission?.({ mode: "readwrite" });
                        if (allowed === "granted" && await unchangedEdit(known)) {
                            command.prior = known;
                            destination = known.handle;
                        } else {
                            command.localProject = true;
                        }
                    } else if (typeof window.showSaveFilePicker === "function") {
                        destination = await files.chooseDestination(command);
                    } else {
                        command.localProject = true;
                    }
                } else if (!command.download_batch && !command.downloadProject) {
                    destination = await files.chooseDestination(command);
                }
                // Local saves skip the picker. Yield before replying to the Slint callback.
                await Promise.resolve();
                if (publication !== command) return;
                command.destination = destination;
                deliveryStatus(command, "Preparing export…");
                const { id, result, artifact, name, document, savePoint } = command;
                const targetName = destination?.name ?? name;
                if (document === undefined) {
                    worker.postMessage({ type: "export", id, result, artifact, name: targetName });
                } else {
                    worker.postMessage({ type: "retouch-export", id, result, document,
                        artifact, savePoint, localProject: command.localProject || command.downloadProject, name: targetName });
                }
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
                    if (current.document !== undefined) worker.postMessage({ type: "cancel-retouch-export", id });
                    finish(current, "cancelled");
                }
            });
        }

        async function unchangedEdit({ handle, file }) {
            try {
                const actual = await handle.getFile();
                return file.size === actual.size && file.lastModified === actual.lastModified;
            } catch {
                return false;
            }
        }

        async function publishFile(current, bytes) {
            let reserved = null;
            let committed = false;
            try {
                if (!(bytes instanceof Uint8Array) || !bytes.length) {
                    throw new Error("The encoder did not return an export.");
                }
                const blob = new Blob([bytes], { type: current.mime });
                if (current.directory) {
                    reserved = await reserveBatchDestination(current.directory, current.name);
                    if (publication !== current) return;
                    current.destination = reserved.handle;
                }
                if (current.localProject) {
                    current.phase = "committing";
                    let key = localEditKeys.get(current.document);
                    if (!key) {
                        key = "edit/" + crypto.randomUUID();
                        localEditKeys.set(current.document, key);
                    }
                    await files.storeEditCopy(key, new File([blob], current.name, { type: current.mime }));
                    finish(current, "saved-local", "this browser");
                } else if (current.destination) {
                    await files.protectSources(current.destination);
                    const replaced = [];
                    for (const [id, handle] of confirmedDestinations) {
                        if (handle === current.destination || await handle.isSameEntry?.(current.destination)) {
                            replaced.push(id);
                        }
                    }
                    if (publication !== current) return;
                    current.phase = "writing";
                    deliveryStatus(current, "Writing file…");
                    const writer = await current.destination.createWritable({ mode: "exclusive" });
                    try {
                        if (!current.cancelled) await writer.write(blob);
                        if (current.cancelled) {
                            await writer.abort().catch(() => {});
                            finish(current, "cancelled");
                            return;
                        }
                        if (current.prior && !await unchangedEdit(current.prior)) {
                            throw new Error("This project file changed outside Pancake.");
                        }
                        if (reserved && !await unchangedBatchDestination(reserved)) {
                            throw new Error("Another file now occupies this export name. Export again to keep both.");
                        }
                        if (current.cancelled) {
                            await writer.abort().catch(() => {});
                            finish(current, "cancelled");
                            return;
                        }
                        current.phase = "committing";
                        await writer.close();
                        committed = true;
                    } catch (error) {
                        await writer.abort().catch(() => {});
                        throw error;
                    }
                    for (const id of replaced) confirmedDestinations.delete(id);
                    confirmedDestinations.set(current.id, current.destination);
                    if (current.artifact.kind === "project" && current.document !== undefined) {
                        const saved = typeof current.destination.getFile === "function"
                            ? await current.destination.getFile().catch(() => null) : null;
                        void files.rememberProject(current.destination);
                        if (saved) editorDestinations.set(current.document, { handle: current.destination, file: saved });
                    }
                    await files.rememberExport(blob);
                    finish(current, "saved", current.destination.name, replaced);
                } else {
                    current.phase = "committing";
                    download(blob, current.name);
                    await files.rememberExport(blob);
                    finish(current, "download", current.name);
                }
            } catch (error) {
                failExport(current, error);
            } finally {
                if (reserved && !committed && reserved.folder.removeEntry) {
                    try {
                        if (await unchangedBatchDestination(reserved)) await reserved.folder.removeEntry(reserved.handle.name);
                    } catch { /* The uncommitted placeholder was changed or removed externally. */ }
                }
            }
        }

        function retouchStatus(command, message, type = "retouch-status") {
            receive({ type, document: command.document, message });
        }

        function chooseFile(accept, multiple = false) {
            return new Promise((resolve) => {
                const input = Object.assign(document.createElement("input"), { type: "file", accept, multiple });
                input.hidden = true;
                const settle = (file) => { input.remove(); resolve(file); };
                input.addEventListener("change", () => {
                    if (input.files.length === 0) settle(null);
                    else settle(multiple ? Array.from(input.files) : input.files[0]);
                }, { once: true });
                input.addEventListener("cancel", () => settle(null), { once: true });
                document.body.append(input);
                input.click();
            });
        }

        function chooseProjectOriginals() {
            return new Promise(resolve => {
                const input = Object.assign(document.createElement("input"), { type: "file", webkitdirectory: true });
                input.hidden = true;
                const settle = (files) => { input.remove(); resolve(files); };
                input.addEventListener("change", () => settle(Array.from(input.files)), { once: true });
                input.addEventListener("cancel", () => settle([]), { once: true });
                document.body.append(input);
                input.click();
            });
        }

        async function relinkEditProject(command) {
            const pending = openingProjects.get(command.document);
            if (!pending) {
                retouchStatus(command, "Open the project again to relink its originals.", "retouch-error");
                return;
            }
            const chosen = await chooseProjectOriginals();
            if (!chosen.length) {
                retouchStatus(command, "Choose the folder containing the original photos.", "retouch-needs-originals");
                return;
            }
            if (chosen.length > contract.import_limit) {
                retouchStatus(command, "Choose a smaller folder containing the original photos.", "retouch-needs-originals");
                return;
            }
            for (const file of chosen) files.protectRetouchSource(file);
            const available = [...new Set([...pending.originals, ...chosen])];
            if (available.length > 2 * contract.import_limit) {
                retouchStatus(command, "Reopen the project and choose only its original photos.", "retouch-needs-originals");
                return;
            }
            pending.originals = available;
            worker.postMessage({ ...pending, viewport: command.viewport });
        }

        function download(blob, name) {
            if (downloadUrl) URL.revokeObjectURL(downloadUrl);
            downloadUrl = URL.createObjectURL(blob);
            const link = Object.assign(document.createElement("a"), { href: downloadUrl, download: name });
            document.body.append(link);
            link.click();
            link.remove();
        }

        async function chooseRetouchFile(command, recent, replace, signal, key) {
            try {
                const accept = command.operation === "open" ? ".pancake,.json"
                    : command.operation === "import-mask" ? ".png" : originalAccept;
                const handles = recent ? [recent] : command.operation === "open" && typeof window.showOpenFilePicker === "function"
                    ? await window.showOpenFilePicker({ id: "pancake-projects", types: [
                        { accept: { "application/octet-stream": [".pancake", ".json"] } },
                    ] })
                    : [];
                const handle = handles[0];
                const file = handle ? await handle.getFile() : await chooseFile(accept, command.operation === "relink-all");
                if (file) {
                    if (command.operation === "open") {
                        const header = await file.slice(0, 8).text();
                        signal?.throwIfAborted();
                        if (!header.trimStart().startsWith("{")) {
                            if (recent && !header.startsWith("PCAKE\0")) {
                                throw Object.assign(new Error("Unrecognized workfile header."), {problem:"invalid"});
                            }
                            replacedShortcut = replace;
                            selectedEditorFile = file;
                            selectedEditorHandle = header.charCodeAt(6) >= 4 ? handle : null;
                            receive({ type: "open-edit-tab", name: file.name });
                            selectedEditorFile = null;
                            selectedEditorHandle = null;
                            replacedShortcut = undefined;
                        } else {
                            if (file.size > 32 * 1024 * 1024) throw new Error("The project metadata is too large.");
                            const state = await availableRenders(await file.text());
                            signal?.throwIfAborted();
                            if (receive({ type: "stack-project-file", state, recent: key?.toString() })) {
                                void files.rememberProject(handle, JSON.parse(state), undefined, undefined, replace);
                            }
                        }
                    } else if (Array.isArray(file)) {
                        for (const original of file) files.protectRetouchSource(original);
                        worker.postMessage({ ...command, type: "retouch-project", files: file });
                    } else {
                        files.protectRetouchSource(file);
                        worker.postMessage({ ...command, type: "retouch-project", file });
                    }
                } else retouchStatus(command, "File selection cancelled.");
            } catch (error) {
                if (recent) throw error;
                if (error?.name === "AbortError") retouchStatus(command, "File selection cancelled.");
                else retouchStatus(command, diagnostic(error), "retouch-error");
            }
        }

        async function availableRenders(serialized) {
            let data;
            try { data = JSON.parse(serialized); }
            catch { return serialized; }
            if (!Array.isArray(data?.variants) || data.variants.length > 128) return serialized;
            let directory;
            try {
                const root = await navigator.storage.getDirectory();
                directory = await root.getDirectoryHandle("pancake-stack-results");
            } catch {
                directory = null;
            }
            await Promise.all(data.variants.map(async variant => {
                if (!variant?.backing) return;
                try {
                    if (!directory) throw new Error("Local result storage is unavailable.");
                    await directory.getFileHandle(variant.backing);
                } catch {
                    delete variant.backing;
                }
            }));
            return JSON.stringify(data);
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

        async function saveStackProject({ name, state, source, render }) {
            try {
                const target = await files.chooseDestination({
                    name, mime: "application/octet-stream", suffixes: ["pancake"],
                });
                if (target) {
                    const stream = await target.createWritable();
                    try {
                        await stream.write(state);
                        await stream.close();
                    } catch (error) {
                        await stream.abort().catch(() => {});
                        throw error;
                    }
                    void files.rememberProject(target, JSON.parse(state), source, render);
                    receive({ type: "stack-project-saved", confirmed: true, message: "Project saved · originals linked" });
                } else {
                    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
                    downloadUrl = URL.createObjectURL(new Blob([state], { type: "application/octet-stream" }));
                    const link = Object.assign(document.createElement("a"), { href: downloadUrl, download: name });
                    document.body.append(link);
                    link.click();
                    link.remove();
                    receive({ type: "stack-project-saved", message: "Download requested. Check your downloads for the project." });
                }
            } catch (error) {
                const cancelled = error?.name === "AbortError";
                receive({ type: "stack-project-saved", message: cancelled ? "Project save cancelled." : "Project save failed",
                    failure: cancelled ? undefined : diagnostic(error) });
            }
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
            if (previewKind(command)) return preview(command);
            // Flush prior work before an ordered command, including pointer-up and undo.
            if (command.type.startsWith("retouch-") || command.type === "clear") flushPreview();
            switch (command.type) {
                case "recent-page": void files.recentPage(command); break;
                case "recent-command":
                case "open-history":
                    void files.recentCommand(command.type === "open-history" ? {action:"retry", id:command.recent} : command,
                        (handle, replace, signal, key) => chooseRetouchFile({ operation: "open" }, handle, replace, signal, key));
                    break;
                case "open-files": void files.openFiles(); break;
                case "open-folder": void files.openFolder(command.recent); break;
                case "open-brackets": void files.openFolder(null, "bracket-files"); break;
                case "relink-stack": void files.openFolder(null, "relink-files"); break;
                case "store-stack-session": files.storeStackSession(command.state, command.ids, command.write); break;
                case "save-project": void saveStackProject(command); break;
                case "unsaved-project-tabs": unsavedProjectTabs = command.value; break;
                case "open-tab-editor": {
                    if (selectedEditorFile) {
                        const open = { ...command, type: "retouch-project", operation: "open", file: selectedEditorFile,
                            originals: files.projectOriginals() };
                        if (selectedEditorHandle) {
                            editorDestinations.set(command.document, { handle: selectedEditorHandle, file: selectedEditorFile, replacedShortcut });
                        }
                        openingProjects.set(command.document, open);
                        worker.postMessage(open);
                    }
                    break;
                }
                case "relink-edit-project": void relinkEditProject(command); break;
                case "restore-result":
                    worker.postMessage({ ...command, sourceIds: command.files, files: command.files.map(files.optionalFile) });
                    break;
                case "forget-batch-folder":
                    if (batchFolder?.id === command.id) batchFolder = null;
                    break;
                case "open-samples": void files.samples(); break;
                case "load-sample": void files.openSample(command.id); break;
                case "cancel-sample": files.cancelSample(); break;
                case "retain-files": files.retain(command.ids); break;
                case "retain-delivery-receipts": {
                    const retained = new Set(command.ids);
                    for (const id of confirmedDestinations.keys()) {
                        if (!retained.has(id)) confirmedDestinations.delete(id);
                    }
                    break;
                }
                case "clear":
                    openingProjects.clear();
                    files.clearRetouchSources();
                    confirmedDestinations.clear();
                    editorDestinations.clear();
                    localEditKeys.clear();
                    worker.postMessage(command);
                    break;
                case "drop-results":
                    files.dropCovers(command.ids);
                    for (const document of command.documents || []) {
                        openingProjects.delete(document);
                        editorDestinations.delete(document);
                        localEditKeys.delete(document);
                    }
                    worker.postMessage(command);
                    break;
                case "clear-recent": void files.clearHistory(); break;
                case "open-source-notices": window.open("./source.html", "_blank", "noopener,noreferrer"); break;
                case "open-desktop-downloads":
                    window.open("https://github.com/bureauofmissingtools/pancake/releases/latest", "_blank", "noopener,noreferrer");
                    break;
                case "export":
                    if (command.download_batch || (command.batch != null && batchFolder?.id === command.batch)) {
                        // Rust can advance the queue while handling a previous file's receipt.
                        queueMicrotask(() => { void startExport(command); });
                    } else {
                        void startExport(command);
                    }
                    break;
                case "retouch-picker": void chooseRetouchFile(command); break;
                case "retouch-recover":
                    void files.latestEditCopy().catch(() => null).then(local =>
                        worker.postMessage({ ...command, local }));
                    break;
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
                    if (command.first) files.firstSource(command.file);
                    worker.postMessage({ ...command, file: files.file(command.file) });
                    break;
                case "warm-previews":
                    worker.postMessage({
                        ...command,
                        requests: command.requests.map((preview) => ({ ...preview, file: files.file(preview.file) })),
                    });
                    break;
                case "stack": {
                    files.stacking(command);
                    const originals = command.files.map(files.optionalFile);
                    if (command.background && originals.some(file => !file)) {
                        queueMicrotask(() => receive({
                            type: "stack-error", id: command.id, needsRelink: true,
                            message: "An original is unavailable. Relink the bracket folder.",
                        }));
                    } else {
                        worker.postMessage({ ...command, sourceIds: command.files,
                            files: command.background ? originals : command.files.map(files.file) });
                    }
                    break;
                }
                default: worker.postMessage(command);
            }
        }

        worker.addEventListener("message", ({ data: { bytes, ...event } }) => {
            if (event.type === "retouch-settled") {
                superseded.delete(event.previewId);
                if (rendering?.previewId === event.previewId) {
                    rendering = null;
                    if (queued) sendPreview(queued);
                    queued = null;
                }
                return;
            }
            if (superseded.has(event.previewId)) return;
            if (event.type === "startup-download") {
                startup.download("engine", event.received);
            } else if (event.type === "retouch-prepared") {
                if (publication?.id === event.id && publication.document === event.document &&
                    sameSavePoint(publication.savePoint, event.before)) {
                    publication.savePoint = event.after;
                }
                delivery({ stage: "retouch-prepared", document: event.document, before: event.before, after: event.after });
            } else if (event.type === "retouch-file") {
                if (publication?.id === event.id && publication.document === event.document) {
                    if (!sameSavePoint(publication.savePoint, event.savePoint)) {
                        finish(publication, "failed", "The Retouch export no longer matches this revision.");
                    } else {
                        void publishFile(publication, bytes);
                    }
                }
            } else if (event.type === "export") {
                if (publication?.id === event.id) void publishFile(publication, bytes);
            } else if (event.type === "export-progress") {
                if (publication?.id === event.id && event.total > 1) {
                    const status = publication.artifact.kind === "wiggle"
                        ? `Encoding frame ${event.completed} of ${event.total}…`
                        : `Encoding ${Math.floor(100 * event.completed / event.total)}%…`;
                    deliveryStatus(publication, status);
                }
            } else if (event.type === "operation-error") {
                if (publication?.id === event.id) finish(publication, "failed", event.message);
            } else {
                if (event.type === "retouch-state" && event.opening) {
                    const destination = editorDestinations.get(event.document);
                    void files.rememberProject(destination?.handle, undefined, undefined, undefined, destination?.replacedShortcut);
                    openingProjects.delete(event.document);
                }
                if (files.observePreview(event, bytes)) return;
                receive(event, bytes);
                if (event.type === "version") startup.preparing("engine");
                if (event.type === "ready") {
                    startup.ready("engine");
                    settleCompute();
                } else if (event.type === "unavailable") {
                    startup.computeFailed(event.message);
                    settleCompute();
                }
            }
        });
        worker.addEventListener("error", (event) => {
            const message = event.message || workerFailure;
            if (publication && publication.phase !== "writing" && publication.phase !== "committing") {
                finish(publication, "failed", message);
            }
            // A dead worker cannot even decode previews or handle Retry WebGPU.
            settleCompute(workerFailure);
            if (view) receive({ type: "unavailable", message });
        });
        window.addEventListener("beforeunload", (event) => {
            if (unsaved || unsavedRetouch || unsavedProjectTabs) {
                event.preventDefault();
                event.returnValue = "";
            }
        });
        const publish = mountAccessibility(document.getElementById("accessibility"),
            (node, action, value) => view?.accessibility_action(node, action, value),
            (key) => view?.accessibility_key(key));
        const module = fetchStartupWasm(new URL("./slint-workspace_bg.wasm", import.meta.url),
            bytes => startup.download("workspace", bytes));
        await init({ module_or_path: module });
        startup.preparing("workspace");
        await restored;
        let width = workspace.clientWidth;
        let height = workspace.clientHeight;
        const wordmark = new URL("./pancake-stacker-wordmark.png", document.baseURI);
        view = await BrowserView.open(publish, dispatch, preference("pancake-theme"),
            preference("pancake-accent"), width, height, wordmark.href);
        delivery({
            stage: "configured",
            preference: preference(exportPreference),
            canPick: typeof window.showSaveFilePicker === "function",
            canPickFolder: typeof window.showDirectoryPicker === "function",
        });
        const canvas = document.getElementById("canvas");
        canvas.tabIndex = -1;
        const pointer = (event) => view.retouch_pointer(
            event.pointerType === "pen" && event.pressure > 0 ? event.pressure : 1,
        );
        canvas.addEventListener("pointerdown", pointer, { capture: true });
        canvas.addEventListener("pointermove", pointer, { capture: true });
        document.addEventListener("keydown", (event) => {
            if (workspace.inert) return;
            const target = event.target;
            const editing = target === canvas ? undefined
                : Boolean(target.matches?.('input[type="text"], textarea') || target.isContentEditable);
            if (!event.defaultPrevented && view.shortcut_key(event, editing)) {
                event.preventDefault();
                event.stopPropagation();
            }
        }, { capture: true });
        const fit = () => {
            const nextWidth = workspace.clientWidth;
            const nextHeight = workspace.clientHeight;
            if (nextWidth === width && nextHeight === height) return;
            width = nextWidth;
            height = nextHeight;
            view.resize(width, height);
        };
        const layout = new ResizeObserver(fit);
        layout.observe(workspace);
        fit();
        for (const [event, bytes] of pending) receive(event, bytes);
        pending.length = 0;
        // Let Slint submit a frame with restored state and the engine's outcome
        // before removing the cover. Yield to the compositor after submission.
        const failed = await computeSettled;
        if (failed) throw new Error(failed);
        await new Promise(resolve => view.notify_first_frame(resolve));
        await new Promise(resolve => requestAnimationFrame(resolve));
        startup.ready("workspace");
        void files.samples();
    } catch (error) {
        worker?.terminate();
        throw error;
    }
}
