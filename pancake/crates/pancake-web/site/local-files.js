import contract from "./workspace.json" with { type: "json" };

// Browser profiles hold reopenable handles and small display rasters, never original
// file bytes. The primary key is the visit order, separate from handle identity.
function result(request) {
    return new Promise((resolve, reject) => {
        request.onsuccess = () => resolve(request.result);
        request.onerror = () => reject(request.error);
    });
}

function openHistory() {
    const request = indexedDB.open("pancake-files", 2);
    request.onupgradeneeded = ({ oldVersion }) => {
        const db = request.result;
        const visits = db.createObjectStore("visits", { keyPath: "key", autoIncrement: true });
        visits.createIndex("kind", "kind");
        visits.createIndex("identity", ["kind", "name"]);
        db.createObjectStore("covers");
        if (oldVersion === 1) {
            const old = request.transaction.objectStore("recent").get("folders");
            old.onsuccess = () => {
                for (const handle of (old.result || []).reverse()) {
                    visits.add({ handle, kind: "directory", name: handle.name });
                }
                db.deleteObjectStore("recent");
            };
        }
    };
    return result(request);
}

// Skip directly to the requested band without materializing the intervening handles.
function page(store, start, count, query = null) {
    return new Promise((resolve, reject) => {
        if (count <= 0) return resolve([]);
        const rows = [];
        const request = store.openCursor(query, "prev");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            const cursor = request.result;
            if (!cursor) return resolve(rows);
            if (start) {
                cursor.advance(start);
                start = 0;
                return;
            }
            rows.push(cursor.value);
            if (rows.length === count) resolve(rows);
            else cursor.continue();
        };
    });
}

export function recentHistory(receive) {
    let generation = 0;
    let folders = [];
    let visible = new Map();
    let pending;
    let band;
    let observer;
    const refresh = () => {
        if (band && band.end > band.start) void show(band).catch(notice);
    };
    window.addEventListener("focus", refresh);
    let removed;
    const notice = () => receive({type: "recent-status", action: "notice",
        message: "Recent history couldn’t be updated. Check browser storage and permissions."});
    const status = (key, message, problem) => receive({type: "recent-status", action: "state", id: String(key), message, problem});
    const removedName = message => receive({type: "recent-status", action: "removed", message});
    const store = db => db.transaction("visits").objectStore("visits");
    async function publish(db) {
        const visits = store(db);
        const [count, menu] = await Promise.all([
            result(visits.count()), page(visits.index("kind"), 0, contract.history_limit, "directory"),
        ]);
        folders = menu.map(entry => entry.handle);
        receive({ type: "recent", count, folders: menu.map(entry => entry.name) });
    }
    const database = Promise.resolve().then(openHistory).then(async db => {
        db.onversionchange = () => db.close();
        await publish(db);
        return db;
    }).catch(() => { notice(); return null; });

    async function show({ start, end }) {
        band = { start, end };
        observer?.disconnect();
        observer = undefined;
        const revision = ++generation;
        const db = await database;
        if (!db || revision !== generation) return;
        // Supersede any cursor still traversing a distant part of the index.
        pending?.abort();
        const tx = db.transaction("visits");
        pending = tx;
        const rows = await page(tx.objectStore("visits"), start, end - start)
            .finally(() => { if (pending === tx) pending = null; });
        if (revision !== generation) return;
        visible = new Map(rows.map(({ key, handle }) => [key, handle]));
        const names = rows.map(row => row.name);
        receive({ type: "recent-page", start, entries: rows.map(({ key, name, kind }) => ({
            id: String(key), title: name, project: kind === "file", location: name,
            detail: (kind === "directory" ? "Folder" : "Project") +
                (names.indexOf(name) !== names.lastIndexOf(name) ? " · #" + key : ""),
        })) });
        rows.forEach(({ key, cover, handle }, index) => {
            const valid = cover?.width > 0 && cover.width <= 360 && cover.height > 0 && cover.height <= 360
                && cover.pixels?.length === cover.width * cover.height * 4;
            if (valid) {
                const { width, height, pixels } = cover;
                receive({ type: "recent-cover", index, id: String(key), width, height }, pixels);
                status(key, "");
            } else status(key, "Preview unavailable");
            // Background work never requests a permission prompt.
            handle?.queryPermission?.({mode:"read"}).then(grant => {
                if (revision !== generation) return;
                if (grant !== "granted") status(key, "", "permission");
                else if (window.FileSystemObserver) {
                    observer ??= new FileSystemObserver(() => { if (revision === generation) refresh(); });
                    return observer.observe(handle, {recursive:false});
                }
            }).catch(() => {});
        });
    }

    // Serialize identity comparisons across tabs. isSameEntry cannot run inside
    // an IndexedDB transaction, and equal basenames need not be the same file.
    async function update(action) {
        const db = await database;
        if (!db) return;
        const run = async () => {
            const key = await action(db);
            await publish(db);
            return key;
        };
        return navigator.locks ? navigator.locks.request("pancake-folder-history", run) : run();
    }

    // Bound both the result cache and the covers embedded in recent visits.
    // Evict only pixels, keeping the handle available at every history depth.
    async function trim(db) {
        const tx = db.transaction(["visits","covers"], "readwrite");
        const visits = tx.objectStore("visits");
        const covers = tx.objectStore("covers");
        // Sweep older profiles incrementally, without loading an unbounded key list.
        const count = result(covers.count());
        const [old] = await page(visits, 256, 1);
        if (old?.cover) { delete old.cover; visits.put(old); }
        const excess = Math.min(128, (await count) - 128);
        if (excess > 0) {
            const keys = await result(covers.getAllKeys(null, excess));
            for (const key of keys) covers.delete(key);
        }
    }

    async function previousVisit(db, handle) {
        const matches = await result(store(db).index("identity").getAllKeys([handle.kind, handle.name]));
        for (const key of matches) {
            const entry = await result(store(db).get(key));
            if (entry && await handle.isSameEntry(entry.handle)) return entry;
        }
    }

    async function remove(key) {
        await update(async db => {
            const visits = db.transaction("visits", "readwrite").objectStore("visits");
            const entry = await result(visits.get(key));
            if (!entry) return;
            await result(visits.delete(key));
            removed = entry;
            removedName(entry.name);
        });
    }

    async function undo() {
        await update(async db => {
            if (removed && !await previousVisit(db, removed.handle)) {
                await result(db.transaction("visits", "readwrite").objectStore("visits").add(removed));
            }
            removed = null;
            removedName("");
        });
    }

    function remember(handle, cover, replace) {
        if (!handle?.isSameEntry || !handle.name) return;
        const { kind, name } = handle;
        return update(async db => {
            const previous = await previousVisit(db, handle);
            const visits = db.transaction("visits", "readwrite").objectStore("visits");
            if (previous) visits.delete(previous.key);
            if (replace && replace !== previous?.key) visits.delete(replace);
            const image = kind === "directory" && previous?.cover?.rendered ? previous.cover : cover;
            const key = await result(visits.add({ handle, kind, name, cover: image ?? previous?.cover }));
            await trim(db);
            return key;
        }).catch(notice); // Private browsing or quota must not fail a successful import/save.
    }

    async function rememberProject(handle, state, source, replace) {
        const db = await database;
        if (!db || !handle?.isSameEntry) return;
        const key = state?.variants?.at(-1)?.backing;
        const cover = key && await result(db.transaction("covers").objectStore("covers").get(key));
        await remember(handle, cover || source, replace);
    }

    // Thumbnail completion is not a visit. Update only the original row and never
    // recreate a cleared entry or replace a render with a late source thumbnail.
    async function preview(visit, cover) {
        const key = await visit;
        const db = await database;
        if (!db || !key) return;
        const visits = db.transaction("visits", "readwrite").objectStore("visits");
        const entry = await result(visits.get(key));
        if (!entry || (!cover.rendered && entry.cover?.rendered)) return;
        // Refresh older cards in the viewport without growing the persistent cache.
        const newer = await result(visits.count(IDBKeyRange.lowerBound(key, true)));
        if (newer < 256) await result(visits.put({ ...entry, cover }));
        const index = [...visible.keys()].indexOf(key);
        if (index >= 0) status(key, "");
        if (index >= 0) receive({ type: "recent-cover", id: String(key), index,
            width: cover.width, height: cover.height }, cover.pixels);
    }

    async function rendered(key, cover) {
        const db = await database;
        if (!db) return;
        if (key) {
            await result(db.transaction("covers", "readwrite").objectStore("covers").put(cover, key));
            await trim(db);
        }
    }

    function clear() {
        generation++;
        observer?.disconnect();
        band = undefined;
        visible.clear();
        removed = null;
        removedName("");
        return update(async db => {
            const tx = db.transaction(["visits", "covers"], "readwrite");
            tx.objectStore("covers").clear();
            await result(tx.objectStore("visits").clear());
        });
    }

    return {
        show, clear, remember, rememberProject, rendered, preview, remove, undo, notice, status,
        async refreshProject(visit, state) {
            const db = await database;
            const key = state?.variants?.at(-1)?.backing;
            const cover = key && await result(db.transaction("covers").objectStore("covers").get(key));
            if (cover) await preview(visit, cover);
            else status(visit, "Preview unavailable");
        },
        folder: index => folders[index], handle: key => visible.get(key),
    };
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
    let directory;
    const files = [];
    // The drag data is readable only during the drop event. Capture entries
    // and individual files before starting any asynchronous directory reads.
    for (const item of transfer.items) {
        if (item.kind !== "file") continue;
        const entry = item.webkitGetAsEntry?.();
        if (entry?.isDirectory) {
            folders.push(droppedFolder(entry));
            directory = item.getAsFileSystemHandle?.().catch(() => null);
        } else {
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
    return { picked, skipped, directory };
}

export async function filesInFolders(folders, supported, { leaves, skipped, signal } = {}) {
    const files = [];
    const pending = folders.map((folder) => ({ folder, prefix: folder.name }));
    let examined = 0;
    while (pending.length) {
        const { folder, prefix } = pending.pop();
        let hasChildren = false;
        for await (const child of folder.values()) {
            signal?.throwIfAborted();
            if (++examined > contract.import_limit) throw new Error("Too many entries in the selected folder.");
            if (child.name.startsWith(".")) continue;
            const path = `${prefix}/${child.name}`;
            if (child.kind === "directory") {
                hasChildren = true;
                if (skipped) skipped.subfolders++;
                else pending.push({ folder: child, prefix: path });
            } else if (supported(child.name)) {
                const handle = typeof child.isSameEntry === "function" ? child : null;
                try {
                    files.push({ file: await child.getFile(), path, handle });
                } catch (error) {
                    if (!skipped || error?.name === "AbortError") throw error;
                    skipped.unreadable = (skipped.unreadable ?? 0) + 1;
                    skipped.failed ??= [];
                    if (skipped.failed.length < 3) skipped.failed.push(child.name);
                }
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
