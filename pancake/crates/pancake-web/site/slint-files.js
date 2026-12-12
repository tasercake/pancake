import contract from "./workspace.json" with { type: "json" };
import {
    filesFromDrop, filesInFolders, recentHistory, plainFiles, rememberExport, skipExports,
} from "./local-files.js";
import { downloadSample, readSampleCatalog, readSampleCover } from "./sample-catalog.js";

function supported(name) {
    const dot = name.lastIndexOf(".");
    return dot > 0 && contract.source_extensions.includes(name.slice(dot + 1).toLowerCase());
}

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

export function mountFiles(root, receive, requestThumbnail) {
    const records = new Map();
    const refreshes = new Map();
    const retouchSources = new Map();
    let nextId = 0;
    const history = recentHistory(receive);
    const stackSources = new Map();
    const sessionCovers = new Map();
    let folderMode = "files";
    let stackDatabase;
    let stackWrites = Promise.resolve();
    let sampleCatalog;
    let sampleLoad;
    let sampleEntries = [];
    // Use the worker's color-managed display samples. Never decode full originals
    // on the main thread, or keep one image per historical entry in memory.
    function observePreview(event, bytes) {
        const { type, id, previewWidth: width, previewHeight: height } = event;
        if (refreshes.has(id) && type === "thumbnail-error") {
            history.status(refreshes.get(id).visit, "Preview unavailable");
            refreshes.delete(id);
            return true;
        }
        if (type === "cancelled" || type === "stack-error") stackSources.delete(id);
        if (type !== "thumbnail" && type !== "result") return;
        const source = type === "result" ? records.get(stackSources.get(id)) : refreshes.get(id) ?? records.get(id);
        if (type === "result") stackSources.delete(id);
        if (!width || !height || bytes?.length !== width * height * 4) return;
        if (type === "thumbnail" && !source?.first) return;
        const scale = Math.min(1, 360 / Math.max(width, height));
        const w = Math.max(1, Math.round(width * scale)), h = Math.max(1, Math.round(height * scale));
        const pixels = new Uint8Array(w * h * 4);
        for (let y = 0; y < h; y++) {
            for (let x = 0; x < w; x++) {
                const offset = (Math.floor(y / scale) * width + Math.floor(x / scale)) * 4;
                const target = (y * w + x) * 4;
                for (let channel = 0; channel < 4; channel++) pixels[target + channel] = bytes[offset + channel];
            }
        }
        const cover = { width: w, height: h, pixels, rendered: type === "result" };
        if (type === "result") {
            if (event.backing) void history.rendered(event.backing, cover).catch(() => {});
            else sessionCovers.set(id, cover);
        } else {
            source.cover = cover;
        }
        if (source?.visit) void history.preview(source.visit, cover).catch(history.notice);
        if (type === "thumbnail" && refreshes.delete(id)) return true;
    }

    let activeRead;
    const opening = message => receive({ type: "recent-status", action: "opening", message });
    function cancelRead() {
        if (!activeRead) return;
        activeRead.abort();
        activeRead = null;
        opening("");
        receive({type: "file-cancelled"});
    }

    async function openHistory(key, openProject, action = "retry") {
        const read = new AbortController();
        activeRead = read;
        const { signal } = read;
        try {
            const original = history.handle(key);
            if (!original) throw new Error("This shortcut changed in another window.");
            const locate = action === "locate";
            let handle = original;
            if (locate) {
                handle = original.kind === "directory" ? await window.showDirectoryPicker({mode:"read"})
                    : (await window.showOpenFilePicker({multiple:false}))[0];
            } else if (await handle.requestPermission({ mode: "read" }) !== "granted") {
                throw new DOMException("Read permission was declined.", "NotAllowedError");
            }
            signal.throwIfAborted();
            opening(handle.name);
            const replace = locate ? key : undefined;
            if (action === "refresh") {
                if (handle.kind === "directory") {
                    const folder = {subfolders:0, exports:0};
                    const picked = await skipExports(await filesInFolders([handle], supported, {skipped:folder, signal}), folder);
                    signal.throwIfAborted();
                    if (!picked.length) throw new Error("No available source photo.");
                    const id = ++nextId;
                    refreshes.set(id, {first:true, visit:key});
                    requestThumbnail({type:"thumbnail", id, file:picked[0].file});
                } else {
                    const file = await handle.getFile();
                    if (file.size > 32 * 1024 * 1024) throw new Error("Project metadata unavailable.");
                    const state = JSON.parse(await file.text());
                    await history.refreshProject(key, state);
                }
                receive({type:"file-cancelled"});
            } else if (handle.kind === "directory") {
                await acceptFolder(handle, "files", { key, signal, replace });
            } else await openProject(handle, replace, signal, key);
        } catch (error) {
            if (signal.aborted) return;
            if (error?.name === "AbortError") return fileError(error);
            const problem = error.problem || ({
                NotFoundError:"missing", NotAllowedError:"permission", SecurityError:"permission",
                NetworkError:"offline", TimeoutError:"offline", SyntaxError:"invalid",
            })[error.name] || "unavailable";
            receive({type:"recent-status", action:"issue", id:String(key), problem, message: diagnostic(error)});
        } finally {
            if (activeRead === read) { activeRead = null; opening(""); }
        }
    }

    async function recentCommand({action, id}, openProject) {
        // Dispatch returns to Slint before publishing any synchronous callback.
        await Promise.resolve();
        try {
            if (action === "cancel") cancelRead();
            else if (action === "remove") await history.remove(Number(id));
            else if (action === "undo") await history.undo();
            else await openHistory(Number(id), openProject, action);
        } catch { history.notice(); }
    }

    function fileError(error) {
        receive(error?.name === "AbortError" ? { type: "file-cancelled" }
            : { type: "file-error", message: error?.name && error.name !== "Error" ? error.name + " · " + diagnostic(error) : diagnostic(error) });
    }

    const sampleReply = (reply, pixels) => receive({ type: "sample", reply }, pixels);

    // File inputs can omit handles. Compare exact bytes in bounded chunks only for
    // matching file metadata, keeping different files that share a basename.
    async function sameFileBytes(left, right) {
        if (left.size !== right.size || left.lastModified !== right.lastModified) return false;
        const chunk = 1024 * 1024;
        for (let offset = 0; offset < left.size; offset += chunk) {
            const [a, b] = await Promise.all([left, right].map(async file =>
                new Uint8Array(await file.slice(offset, offset + chunk).arrayBuffer())));
            if (!a.every((byte, index) => byte === b[index])) return false;
        }
        return true;
    }

    async function importFiles(picked, type = "files", details = {}, directory, recent) {
        if (picked.length > contract.import_limit) throw new Error("The selection has too many files.");
        const candidates = new Map();
        const known = [...records.values()];
        for (const record of known) {
            if (!candidates.has(record.file.name)) candidates.set(record.file.name, []);
            candidates.get(record.file.name).push(record);
        }
        const created = [];
        let accepted = false;
        try {
            const sources = [];
            for (const record of picked) {
                const { file, path, handle, sample } = record;
                const named = candidates.get(file.name) || [];
                let matched = named.find((other) => other.file === file || (sample && other.sample === sample));
                if (!matched && handle) {
                    for (const other of named) {
                        if (other.handle && await handle.isSameEntry(other.handle)) {
                            matched = other;
                            break;
                        }
                    }
                }
                if (!matched && !sample) {
                    for (const other of named) {
                        if (other.sample || other.path !== path || (other.handle && handle)) continue;
                        if (await sameFileBytes(file, other.file)) {
                            matched = other;
                            if (!other.handle && handle) other.handle = handle;
                            break;
                        }
                    }
                }
                if (!matched) {
                    matched = { id: ++nextId, file, path, handle, sample };
                    records.set(matched.id, matched);
                    created.push(matched.id);
                    named.push(matched);
                    candidates.set(file.name, named);
                }
                sources.push({ id: matched.id, name: file.name, path });
            }
            recent?.signal.throwIfAborted();
            accepted = type === "sample"
                ? sampleReply({ type: "files", sources, ...details })
                : receive({ type, sources, ...details });
            if (accepted && sources.length && directory) {
                // A drop can supply working entries before the browser resolves
                // its optional persistent grant. Never hold up the import for it.
                const cover = sources.map(({ id }) => records.get(id)?.cover).find(Boolean);
                const visit = Promise.resolve(directory).then(handle => history.remember(handle, cover, recent?.replace));
                for (const { id } of sources) {
                    const record = records.get(id);
                    if (record) record.visit = visit;
                }
            }
            return accepted;
        } finally {
            if (!accepted) for (const id of created) records.delete(id);
        }
    }

    async function openFiles() {
        if (!window.showOpenFilePicker) {
            document.getElementById("files").click();
            return;
        }
        try {
            const handles = await window.showOpenFilePicker({ multiple: true, id: "pancake-sources" });
            const files = await Promise.all(handles.map(async (handle) => ({ file: await handle.getFile(), handle })));
            await importFiles(files.map((record) => ({ ...record, path: record.file.name })));
        } catch (error) {
            fileError(error);
        }
    }

    async function openFolder(index, mode = "files") {
        if (!window.showDirectoryPicker && index === null) {
            folderMode = mode;
            document.getElementById("folder").click();
            return;
        }
        try {
            const handle = index === null
                ? await window.showDirectoryPicker({ id: "pancake-sources", mode: "read" })
                : history.folder(index);
            if (!handle) throw new Error("The recent folder is unavailable.");
            if (index !== null && await handle.requestPermission({ mode: "read" }) !== "granted") {
                throw new Error("Permission to read this folder was declined.");
            }
            await acceptFolder(handle, mode);
        } catch (error) {
            fileError(error);
        }
    }

    async function acceptFolder(handle, mode = "files", recent) {
        const leaves = mode === "bracket-files" ? [] : undefined;
        const folder = mode === "files" ? { subfolders: 0, exports: 0 } : undefined;
        const picked = await filesInFolders([handle], supported, { leaves, skipped: folder, signal: recent?.signal });
        const admitted = mode === "relink-files" ? picked : await skipExports(picked, folder ?? { exports: 0 });
        if (!admitted.length && !leaves && !folder) throw new Error("The selected folder has no supported images.");
        if (recent && !admitted.length) {
            const problem = folder.unreadable ? "unavailable" : folder.subfolders ? "subfolders" : folder.exports ? "exports" : "empty";
            throw Object.assign(new Error(folder.failed?.join(", ") || handle.name), {problem});
        }
        await importFiles(admitted, mode, { leaves, folder }, mode === "files" ? handle : null, recent);
    }

    function cancelSample() {
        sampleLoad?.abort();
        sampleLoad = undefined;
    }

    async function showSampleCover(entry, index) {
        const blob = await readSampleCover(entry);
        const picture = await createImageBitmap(blob);
        try {
            const { width, height } = picture;
            if (!width || !height || Math.max(width, height) > 480) return;
            const context = new OffscreenCanvas(width, height).getContext("2d");
            if (!context) return;
            context.drawImage(picture, 0, 0);
            const pixels = new Uint8Array(context.getImageData(0, 0, width, height).data.buffer);
            sampleReply({ type: "cover", id: entry.id, index, width, height }, pixels);
        } finally {
            picture.close();
        }
    }

    async function samples() {
        if (sampleCatalog) return;
        const url = document.querySelector('meta[name="pancake-sample-catalog"]')?.content;
        sampleCatalog = readSampleCatalog(url, AbortSignal.timeout(10_000));
        try {
            sampleEntries = await sampleCatalog;
        } catch {
            sampleCatalog = undefined;
            sampleReply({ type: "list", entries: [], message: "Could not load the sample stacks." });
            return;
        }
        if (!sampleEntries.length) sampleCatalog = undefined;
        sampleReply({
            type: "list",
            entries: sampleEntries.map(({ id, title, width, height, downloadBytes, frames }) => ({
                id, title,
                detail: `${frames.length} frames · ${width} × ${height}\n${(downloadBytes / 1024 ** 2).toFixed(1)} MiB download`,
            })),
            message: sampleEntries.length ? "" : "No sample stacks are currently available.",
        });
        // Covers can arrive independently without delaying the cards or each other.
        await Promise.allSettled(sampleEntries.map(showSampleCover));
    }

    async function openSample(id) {
        if (sampleLoad) return;
        const load = new AbortController();
        sampleLoad = load;
        await Promise.resolve();
        try {
            const entry = sampleEntries.find(sample => sample.id === id);
            if (!entry) throw new Error("This sample is unavailable.");
            const frames = await downloadSample(entry, load.signal, completed => {
                if (sampleLoad === load) sampleReply({ type: "progress", completed, total: entry.frames.length });
            });
            if (sampleLoad === load) {
                const picked = frames.map(file => ({
                    file, path: entry.id + "/" + file.name, sample: entry.base.href + file.name,
                }));
                await importFiles(picked, "sample", { title: entry.title });
            }
        } catch (error) {
            if (sampleLoad === load) {
                load.abort();
                sampleReply({ type: "error", message: diagnostic(error) });
            }
        } finally {
            if (sampleLoad === load) sampleLoad = undefined;
        }
    }

    for (const id of ["files", "folder"]) {
        const input = document.getElementById(id);
        input.addEventListener("cancel", () => {
            folderMode = "files";
            receive({ type: "file-cancelled" });
        });
        input.addEventListener("change", async () => {
            const mode = id === "folder" ? folderMode : "files";
            folderMode = "files";
            const picked = plainFiles(input.files);
            input.value = "";
            try {
                if (id === "files") {
                    if (picked.length) await importFiles(picked);
                    else receive({ type: "file-cancelled" });
                    return;
                }
                if (picked.length > contract.import_limit) throw new Error("Too many entries in the selected folder.");
                const paths = picked.filter(({ path }) => !path.split("/").some(part => part.startsWith(".")));
                const folder = mode === "files" ? { subfolders: 0, exports: 0 } : undefined;
                const nested = new Set();
                const candidates = paths.filter(({ file, path }) => {
                    const parts = path.split("/");
                    if (folder && parts.length > 2) {
                        nested.add(parts[1]);
                        return false;
                    }
                    return supported(file.name);
                });
                if (folder) folder.subfolders = nested.size;
                const admitted = mode === "relink-files" ? candidates : await skipExports(candidates, folder ?? { exports: 0 });
                if (!admitted.length && !folder && mode !== "bracket-files") {
                    throw new Error("The selected folder has no supported images.");
                }
                await importFiles(admitted, mode, { folder });
            } catch (error) { fileError(error); }
        });
    }

    root.addEventListener("dragover", (event) => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
    });
    root.addEventListener("drop", (event) => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        if (receive({ type: "file-opening" })) {
            void filesFromDrop(event.dataTransfer, supported).then(async ({ picked, skipped, directory }) => {
                if (!skipped) return importFiles(picked);
                const admitted = await skipExports(picked, skipped);
                return importFiles(admitted, "files", { folder: skipped }, directory);
            }).catch(fileError);
        }
    });

    function file(id) {
        const local = records.get(id)?.file;
        if (!local) throw new Error("The original file is no longer available.");
        return local;
    }

    function protectRetouchSource(file) {
        const name = file.name.toLowerCase();
        const { size, lastModified } = file;
        const metadata = { size, lastModified };
        retouchSources.set(JSON.stringify([name, size, lastModified]), { name, metadata });
    }

    async function protectSources(destination) {
        const matchingFiles = [];
        for (const { file, handle } of records.values()) {
            if (await handle?.isSameEntry?.(destination)) {
                throw new Error("The export destination is an original source.");
            }
            if (!handle?.isSameEntry && file.name.toLowerCase() === destination.name?.toLowerCase()) {
                matchingFiles.push(file);
            }
        }
        for (const { name, metadata } of retouchSources.values()) {
            if (name === destination.name?.toLowerCase()) matchingFiles.push(metadata);
        }
        if (matchingFiles.length && destination.getFile) {
            const selected = await destination.getFile();
            if (matchingFiles.some(file => file.size === selected.size && file.lastModified === selected.lastModified)) {
                throw new Error("The export destination matches an original source.");
            }
        }
    }

    async function chooseDestination({ name, mime, suffixes }) {
        if (typeof window.showSaveFilePicker !== "function") return null;
        const extensions = suffixes.map(suffix => `.${suffix}`);
        const destination = await window.showSaveFilePicker({
            suggestedName: name,
            id: "pancake-exports",
            types: [{ accept: { [mime]: extensions } }],
            excludeAcceptAllOption: true,
        });
        await protectSources(destination);
        const dot = destination.name?.lastIndexOf(".") ?? -1;
        if (dot < 1 || !extensions.includes(destination.name.slice(dot).toLowerCase())) {
            throw new Error(`Choose a filename ending in ${extensions.join(" or ")} for this format.`);
        }
        return destination;
    }

    function retain(ids) {
        const needed = new Set(ids);
        for (const id of records.keys()) {
            if (!needed.has(id)) records.delete(id);
        }
    }

    function stackStore() {
        stackDatabase ??= new Promise((resolve, reject) => {
            const request = indexedDB.open("pancake-stack-session", 1);
            request.onupgradeneeded = () => request.result.createObjectStore("session");
            request.onerror = () => reject(request.error);
            request.onsuccess = () => resolve(request.result);
        });
        return stackDatabase;
    }

    async function storeEditCopy(key, file) {
        const database = await stackStore();
        await new Promise((resolve, reject) => {
            const transaction = database.transaction("session", "readwrite");
            transaction.oncomplete = resolve;
            transaction.onabort = () => reject(transaction.error);
            const store = transaction.objectStore("session");
            store.put(file, key);
            store.put(key, "latest-edit");
        });
    }

    async function latestEditCopy() {
        const database = await stackStore();
        return new Promise((resolve, reject) => {
            const store = database.transaction("session").objectStore("session");
            const latest = store.get("latest-edit");
            latest.onerror = () => reject(latest.error);
            latest.onsuccess = () => {
                if (!latest.result) { resolve(null); return; }
                const item = store.get(latest.result);
                item.onsuccess = () => resolve(item.result ?? null);
                item.onerror = () => reject(item.error);
            };
        });
    }

    async function restoreStackSession() {
        try {
            const database = await stackStore();
            const saved = await new Promise((resolve, reject) => {
                const request = database.transaction("session").objectStore("session").get("window");
                request.onsuccess = () => resolve(request.result);
                request.onerror = () => reject(request.error);
            });
            if (!saved) return;
            for (const record of saved.files) {
                records.set(record.id, record);
                nextId = Math.max(nextId, record.id);
            }
            receive({ type: "stack-session", state: saved.state });
        } catch (error) {
            receive({ type: "error", message: "Could not restore the stack queue. " + diagnostic(error) });
        }
    }

    function storeStackSession(state, ids, write) {
        const files = ids.map(id => records.get(id)).filter(Boolean)
            .map(({ id, file, sample }) => ({ id, file, sample }));
        stackWrites = stackWrites.then(async () => {
            const database = await stackStore();
            await new Promise((resolve, reject) => {
                const transaction = database.transaction("session", "readwrite");
                transaction.oncomplete = resolve;
                transaction.onabort = () => reject(transaction.error);
                transaction.objectStore("session").put({ state, files }, "window");
            });
            receive({ type: "stack-session-saved", write });
        }).catch(error => {
            receive({ type: "stack-session-write-failed", write, message: diagnostic(error) });
        });
    }

    return {
        openFiles, openFolder, openHistory, observePreview, recentCommand,
        recentPage: command => history.show(command).catch(error => { if (error.name !== "AbortError") history.notice(); }),
        clearHistory: () => Promise.resolve().then(history.clear).catch(history.notice),
        rememberProject: (handle, state, source, render, replace) =>
            history.rememberProject(handle, state, sessionCovers.get(render) ?? records.get(source)?.cover, replace).catch(history.notice),
        dropCovers: ids => ids.forEach(id => sessionCovers.delete(id)),
        firstSource: id => { if (records.has(id)) records.get(id).first = true; },
        stacking: command => stackSources.set(command.id, command.files[0]),
        samples, openSample, cancelSample, file, chooseDestination, protectSources, retain, rememberExport,
        protectRetouchSource, clearRetouchSources: () => retouchSources.clear(),
        restoreStackSession, storeStackSession, storeEditCopy, latestEditCopy, optionalFile: id => records.get(id)?.file ?? null,
        projectOriginals: () => Array.from(records.values(), ({ file }) => file),
    };
}
