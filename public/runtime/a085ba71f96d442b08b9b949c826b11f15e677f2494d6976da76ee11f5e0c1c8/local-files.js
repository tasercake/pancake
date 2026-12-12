import contract from "./workspace.json" with { type: "json" };

// Chromium can reopen folders with the user's permission. Other browsers still
// use the regular directory input without retaining inaccessible path strings.
export function openFolderHistory() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("pancake-files", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("recent");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => resolve(request.result);
    });
}

export function loadFolders(database) {
    return new Promise((resolve, reject) => {
        const request = database.transaction("recent").objectStore("recent").get("folders");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => resolve(request.result || []);
    });
}

export function saveFolders(database, handles) {
    return new Promise((resolve, reject) => {
        const transaction = database.transaction("recent", "readwrite");
        transaction.objectStore("recent").put(handles, "folders");
        transaction.oncomplete = resolve;
        transaction.onabort = () => reject(transaction.error);
    });
}

export function plainFiles(files) {
    return [...files].map((file) => ({ file, path: file.webkitRelativePath || file.name }));
}

// Adapt a dropped directory entry to the same traversal used for picked folders.
function droppedFolder(entry) {
    return {
        name: entry.name,
        kind: "directory",
        async *values() {
            const reader = entry.createReader();
            while (true) {
                // Browsers can return several batches from a single reader.
                const entries = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
                if (!entries.length) return;
                for (const child of entries) {
                    if (child.isDirectory) yield droppedFolder(child);
                    else yield {
                        name: child.name,
                        kind: "file",
                        getFile: () => new Promise((resolve, reject) => child.file(resolve, reject)),
                    };
                }
            }
        },
    };
}

export async function filesFromDrop(transfer, supported) {
    const folders = [];
    const files = [];
    // The drag data is readable only during the drop event. Capture entries
    // and individual files before starting any asynchronous directory reads.
    for (const item of transfer.items) {
        if (item.kind !== "file") continue;
        const entry = item.webkitGetAsEntry?.();
        if (entry?.isDirectory) folders.push(droppedFolder(entry));
        else {
            const file = item.getAsFile();
            if (file) files.push({
                file, path: file.name,
                handle: item.getAsFileSystemHandle?.().catch(() => null),
            });
        }
    }
    if (!folders.length) {
        if (!files.length) return { picked: plainFiles(transfer.files) };
        return { picked: await Promise.all(files.map(async record => ({
            ...record, handle: await record.handle,
        }))) };
    }
    if (folders.length !== 1 || files.length) {
        throw new Error("Drop one folder at a time, or use Import bracket folders.");
    }
    const skipped = { subfolders: 0, exports: 0 };
    const picked = await filesInFolders(folders, supported, { skipped });
    return { picked, skipped };
}

export async function filesInFolders(folders, supported, { leaves, skipped } = {}) {
    const files = [];
    const pending = folders.map((folder) => ({ folder, prefix: folder.name }));
    let examined = 0;
    while (pending.length) {
        const { folder, prefix } = pending.pop();
        let hasChildren = false;
        for await (const child of folder.values()) {
            if (++examined > contract.import_limit) throw new Error("Too many entries in the selected folder.");
            if (child.name.startsWith(".")) continue;
            const path = `${prefix}/${child.name}`;
            if (child.kind === "directory") {
                hasChildren = true;
                if (skipped) skipped.subfolders++;
                else pending.push({ folder: child, prefix: path });
            } else if (supported(child.name)) {
                const handle = typeof child.isSameEntry === "function" ? child : null;
                files.push({ file: await child.getFile(), path, handle });
            }
        }
        if (!hasChildren) leaves?.push(prefix);
    }
    return files;
}

const exportHistoryKey = "pancake-exported-images";
const exportHistoryLimit = 2048;

function exportedImages() {
    try {
        const saved = localStorage.getItem(exportHistoryKey) || "[]";
        if (saved.length > 200_000) return [];
        const records = JSON.parse(saved);
        if (!Array.isArray(records)) return [];
        return records.slice(0, exportHistoryLimit)
            .filter(record => typeof record === "string" && /^[1-9][0-9]*:[a-f0-9]{64}$/.test(record));
    } catch { return []; }
}

// Compare bytes from three separated regions without loading entire large TIFF files.
async function imageSignature(image) {
    const span = Math.min(image.size, 8192);
    const last = image.size - span;
    const offsets = [...new Set([0, Math.floor(last / 2), last])];
    const pieces = await Promise.all(offsets.map(offset => image.slice(offset, offset + span).arrayBuffer()));
    const bytes = new Uint8Array(span * pieces.length);
    pieces.forEach((piece, index) => bytes.set(new Uint8Array(piece), index * span));
    const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
    return `${image.size}:${[...digest].map(byte => byte.toString(16).padStart(2, "0")).join("")}`;
}

// Keep source protection independent of the result tab or suggested download name.
export async function rememberExport(image) {
    if (!image.type.startsWith("image/") || !image.size) return;
    try {
        const signature = await imageSignature(image);
        const record = () => {
            const previous = exportedImages().filter(value => value !== signature);
            localStorage.setItem(exportHistoryKey, JSON.stringify([signature, ...previous].slice(0, exportHistoryLimit)));
        };
        if (navigator.locks) await navigator.locks.request(exportHistoryKey, record);
        else record();
    } catch { /* Export still succeeds when browser storage is unavailable. */ }
}

export async function skipExports(picked, skipped) {
    const signatures = new Set(exportedImages());
    const sizes = new Set([...signatures].map(signature => Number(signature.split(":", 1)[0])));
    const admitted = [];
    for (const record of picked) {
        if (sizes.has(record.file.size) && signatures.has(await imageSignature(record.file).catch(() => ""))) {
            skipped.exports++;
        } else admitted.push(record);
    }
    return admitted;
}
// Keep one pending original per decoder and preserve the engine's requested order.
export function stackDecodeQueue(files, decoders) {
    const slots = decoders.map(decode => ({ decode, index: -1, pending: null }));
    let closed = false;

    function start(slot, index) {
        slot.index = index;
        slot.pending = Promise.resolve().then(() => slot.decode(files[index])).catch(() => undefined);
    }

    function ahead(index) {
        const end = Math.min(files.length, index + slots.length + 1);
        for (let next = index + 1; next < end; ++next) {
            if (slots.some(slot => slot.index === next)) continue;
            const free = slots.find(slot => slot.pending === null);
            if (!free) break;
            start(free, next);
        }
    }

    return {
        async load(index) {
            if (closed || index >= files.length) return undefined;
            if (index === 0) {
                // The owning engine reads the document metadata from the first original.
                ahead(index);
                return undefined;
            }
            const slot = slots.find(slot => slot.index === index)
                ?? slots.find(slot => slot.pending === null)
                ?? slots.find(slot => slot.index < index);
            if (!slot) return undefined;
            if (slot.pending !== null && slot.index !== index) {
                // A staged anchor can bypass this decoder. Finish its old request
                // before giving the same worker another file.
                await slot.pending;
                if (closed) return undefined;
                slot.pending = null;
            }
            if (slot.pending === null) start(slot, index);
            const result = await slot.pending;
            slot.index = -1;
            slot.pending = null;
            if (closed) return undefined;
            ahead(index);
            return result;
        },
        close() {
            closed = true;
            for (const slot of slots) {
                slot.index = -1;
                slot.pending = null;
            }
        },
    };
}
