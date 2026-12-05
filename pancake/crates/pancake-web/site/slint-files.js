import contract from "./workspace.json" with { type: "json" };
import { filesFromDrop, filesInFolders, loadFolders, openFolderHistory, plainFiles, saveFolders } from "./local-files.js";

function supported(name) {
    const dot = name.lastIndexOf(".");
    return dot > 0 && contract.source_extensions.includes(name.slice(dot + 1).toLowerCase());
}

function diagnostic(error) {
    return error instanceof Error ? error.message : String(error);
}

export function mountFiles(root, receive) {
    const records = new Map();
    let nextId = 0;
    let recent = [];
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

    async function importFiles(picked) {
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
            accepted = receive({ type: "files", sources });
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

    async function openFolder(index) {
        if (!window.showDirectoryPicker && index === null) {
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
            const picked = await filesInFolders([handle], supported);
            if (!picked.length) throw new Error("The selected folder has no supported images.");
            if (await importFiles(picked)) await rememberFolder(handle);
        } catch (error) {
            fileError(error);
        }
    }

    async function samples() {
        try {
            const picked = await Promise.all(["focus-far.png", "focus-near.png"].map(async (name) => {
                const response = await fetch(new URL(`./examples/${name}`, import.meta.url));
                if (!response.ok) throw new Error("Could not open the sample frames.");
                const file = new File([await response.blob()], name, { type: "image/png", lastModified: 0 });
                return { file, path: name, sample: name };
            }));
            await importFiles(picked);
        } catch (error) {
            fileError(error);
        }
    }

    for (const id of ["files", "folder"]) {
        const input = document.getElementById(id);
        input.addEventListener("cancel", () => receive({ type: "file-cancelled" }));
        input.addEventListener("change", () => {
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
            void importFiles(picked).catch(fileError);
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

    async function chooseDestination(name, originals) {
        if (!window.showSaveFilePicker) return null;
        const destination = await window.showSaveFilePicker({ suggestedName: name, id: "pancake-exports" });
        for (const id of originals) {
            if (await records.get(id)?.handle?.isSameEntry(destination)) {
                throw new Error("The export destination is an original source.");
            }
        }
        return destination;
    }

    function retain(ids) {
        const needed = new Set(ids);
        for (const id of records.keys()) {
            if (!needed.has(id)) records.delete(id);
        }
    }

    return { openFiles, openFolder, samples, clearHistory, file, chooseDestination, retain };
}
