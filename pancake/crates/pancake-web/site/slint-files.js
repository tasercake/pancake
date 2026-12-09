import contract from "./workspace.json" with { type: "json" };
import { filesFromDrop, filesInFolders, loadFolders, openFolderHistory, plainFiles, saveFolders } from "./local-files.js";
import { downloadSample, readSampleCatalog, readSampleCover } from "./sample-catalog.js";

function supported(name) {
    const dot = name.lastIndexOf(".");
    return dot > 0 && contract.source_extensions.includes(name.slice(dot + 1).toLowerCase());
}

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

export function mountFiles(root, receive) {
    const records = new Map();
    const retouchSources = new Map();
    let nextId = 0;
    let recent = [];
    let preparedRecent;
    let folderMode = "files";
    let stackDatabase;
    let stackWrites = Promise.resolve();
    let samplePicker;
    let sampleLoad;
    let sampleEntries = [];
    const history = typeof window.showDirectoryPicker === "function"
        ? openFolderHistory().then(async (database) => {
            recent = await loadFolders(database);
            publishHistory();
            return database;
        }).catch(() => null)
        : Promise.resolve(null);

    function publishHistory() {
        receive({ type: "recent", folders: recent.map(({ name }) => name) });
    }

    async function rememberFolder(handle) {
        const database = await history;
        if (!database) return;
        const save = async () => {
            const stored = await loadFolders(database);
            const same = await Promise.all(stored.map((entry) => entry.isSameEntry(handle)));
            const updated = [handle, ...stored.filter((_, index) => !same[index])].slice(0, contract.history_limit);
            await saveFolders(database, updated);
            recent = updated;
            publishHistory();
        };
        if (navigator.locks) await navigator.locks.request("pancake-folder-history", save);
        else await save();
    }

    async function clearHistory() {
        try {
            const database = await history;
            const clear = async () => {
                if (database) await saveFolders(database, []);
                recent = [];
                publishHistory();
            };
            if (navigator.locks) await navigator.locks.request("pancake-folder-history", clear);
            else await clear();
        } catch (error) {
            receive({ type: "error", message: diagnostic(error) });
        }
    }

    function fileError(error) {
        receive(error?.name === "AbortError" ? { type: "file-cancelled" }
            : { type: "file-error", message: diagnostic(error) });
    }

    const sampleReply = (reply, pixels) => receive({ type: "sample", reply }, pixels);

    async function importFiles(picked, type = "files", details = {}) {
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
                if (!matched) {
                    matched = { id: ++nextId, file, handle, sample };
                    records.set(matched.id, matched);
                    created.push(matched.id);
                    named.push(matched);
                    candidates.set(file.name, named);
                }
                sources.push({ id: matched.id, name: file.name, path });
            }
            accepted = type === "sample"
                ? sampleReply({ type: "files", sources, ...details })
                : receive({ type, sources, ...details });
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
                : recent[index];
            if (!handle) throw new Error("The recent folder is unavailable.");
            if (index !== null && await handle.requestPermission({ mode: "read" }) !== "granted") {
                throw new Error("Permission to read this folder was declined.");
            }
            await acceptFolder(handle, mode);
        } catch (error) {
            fileError(error);
        }
    }

    async function acceptFolder(handle, mode = "files") {
        const leaves = mode === "bracket-files" ? [] : undefined;
        const picked = await filesInFolders([handle], supported, leaves);
        if (!picked.length && !leaves) throw new Error("The selected folder has no supported images.");
        if (await importFiles(picked, mode, { leaves }) && mode === "files") await rememberFolder(handle);
    }

    // Permission needs the Export and continue gesture, before asynchronous delivery.
    async function prepareRecent(id, index) {
        const request = { id, handle: recent[index] };
        preparedRecent = request;
        try {
            if (!request.handle) throw new Error("The recent folder is unavailable.");
            if (await request.handle.requestPermission({ mode: "read" }) !== "granted") {
                throw new Error("Permission to read this folder was declined.");
            }
            if (preparedRecent === request) receive({ type: "delivery", reply: { stage: "folder-ready", id } });
        } catch (error) {
            await Promise.resolve();
            if (preparedRecent !== request) return;
            preparedRecent = null;
            receive({ type: "delivery", reply: { stage: "folder-error", id, message: diagnostic(error) } });
        }
    }

    function forgetPrepared(id) {
        if (preparedRecent?.id === id) preparedRecent = null;
    }

    async function openPreparedFolder(id) {
        try {
            const handle = preparedRecent?.id === id ? preparedRecent.handle : null;
            forgetPrepared(id);
            if (!handle) throw new Error("The authorized recent folder is unavailable.");
            await acceptFolder(handle);
        } catch (error) {
            await Promise.resolve();
            fileError(error);
        }
    }

    function closeSamples() {
        samplePicker?.abort();
        sampleLoad?.abort();
        samplePicker = undefined;
        sampleLoad = undefined;
        sampleEntries = [];
    }

    async function showSampleCover(entry, index, signal) {
        const blob = await readSampleCover(entry, signal);
        const picture = await createImageBitmap(blob);
        try {
            signal.throwIfAborted();
            const { width, height } = picture;
            if (!width || !height || Math.max(width, height) > 480) return;
            const context = new OffscreenCanvas(width, height).getContext("2d");
            if (!context) return;
            context.drawImage(picture, 0, 0);
            const pixels = new Uint8Array(context.getImageData(0, 0, width, height).data.buffer);
            sampleReply({ type: "cover", index, width, height }, pixels);
        } finally {
            picture.close();
        }
    }

    async function samples() {
        closeSamples();
        const picker = new AbortController();
        samplePicker = picker;
        // The Slint callback must finish before this adapter publishes an event.
        await Promise.resolve();
        try {
            const url = document.querySelector('meta[name="pancake-sample-catalog"]')?.content;
            const entries = await readSampleCatalog(url, picker.signal);
            if (samplePicker !== picker) return;
            sampleEntries = entries;
            sampleReply({
                type: "list",
                entries: entries.map(({ id, title, width, height, downloadBytes, frames }) => ({
                    id, title,
                    detail: `${frames.length} frames · ${width} × ${height} · ${(downloadBytes / 1024 ** 2).toFixed(1)} MiB`,
                })),
                message: entries.length ? "" : "Online samples are currently unavailable.",
            });
            for (const [index, entry] of entries.entries()) {
                if (picker.signal.aborted) break;
                try {
                    await showSampleCover(entry, index, picker.signal);
                } catch {
                    // Keep the entry usable with its text while a cover is unavailable.
                }
            }
        } catch {
            if (samplePicker === picker) {
                sampleReply({ type: "list", entries: [], message: "Could not load the online samples." });
            }
        }
    }

    async function bundledSample(signal) {
        return Promise.all(["focus-far.png", "focus-near.png"].map(async name => {
            const response = await fetch(new URL(`./examples/${name}`, import.meta.url), { signal });
            if (!response.ok) throw new Error("Could not open the bundled sample frames.");
            const file = new File([await response.blob()], name, { type: "image/png", lastModified: 0 });
            return { file, path: name, sample: name };
        }));
    }

    async function openSample(id) {
        if (!samplePicker || sampleLoad) return;
        const load = new AbortController();
        sampleLoad = load;
        await Promise.resolve();
        try {
            const entry = sampleEntries.find(sample => sample.id === id);
            if (id && !entry) throw new Error("This sample is unavailable.");
            const picked = entry
                ? (await downloadSample(entry, load.signal, completed => {
                    sampleReply({ type: "progress", completed, total: entry.frames.length });
                })).map(file => ({
                    file, path: entry.id + "/" + file.name, sample: entry.base.href + file.name,
                }))
                : await bundledSample(load.signal);
            if (sampleLoad === load) {
                await importFiles(picked, "sample", { title: entry?.title ?? "Sample frames" });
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
        input.addEventListener("change", () => {
            const mode = id === "folder" ? folderMode : "files";
            folderMode = "files";
            let picked = plainFiles(input.files);
            input.value = "";
            if (!picked.length) {
                receive({ type: "file-cancelled" });
                return;
            }
            if (id === "folder") {
                if (picked.length > contract.import_limit) {
                    fileError(new Error("Too many entries in the selected folder."));
                    return;
                }
                picked = picked.filter(({ file, path }) => (
                    supported(file.name) && !path.split("/").some((part) => part.startsWith("."))
                ));
                if (!picked.length) {
                    fileError(new Error("The selected folder has no supported images."));
                    return;
                }
            }
            void importFiles(picked, mode).catch(fileError);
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
            void filesFromDrop(event.dataTransfer, supported).then(importFiles).catch(fileError);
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
        openFiles, openFolder, prepareRecent, forgetPrepared, openPreparedFolder,
        samples, openSample, closeSamples, clearHistory, file, chooseDestination, protectSources, retain,
        protectRetouchSource, clearRetouchSources: () => retouchSources.clear(),
        restoreStackSession, storeStackSession, optionalFile: id => records.get(id)?.file ?? null,
    };
}
