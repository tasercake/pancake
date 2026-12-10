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
            if (file) files.push(file);
        }
    }
    if (!folders.length) return plainFiles(transfer.files);
    if (folders.length + files.length > contract.import_limit) throw new Error("The selection has too many files.");
    const records = plainFiles(files).concat(await filesInFolders(folders, supported));
    if (!records.length) throw new Error("No supported images in the dropped selection.");
    return records;
}

export async function filesInFolders(folders, supported, leaves) {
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
                pending.push({ folder: child, prefix: path });
            } else if (supported(child.name)) {
                const handle = typeof child.isSameEntry === "function" ? child : null;
                files.push({ file: await child.getFile(), path, handle });
            }
        }
        if (!hasChildren) leaves?.push(prefix);
    }
    return files;
}
