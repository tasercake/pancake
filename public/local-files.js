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

export async function filesInFolder(handle, supported) {
    const files = [];
    const pending = [{ folder: handle, prefix: handle.name }];
    let examined = 0;
    while (pending.length) {
        const { folder, prefix } = pending.pop();
        for await (const child of folder.values()) {
            if (++examined > 16384) throw new Error("Too many entries in the selected folder.");
            if (child.name.startsWith(".")) continue;
            const path = `${prefix}/${child.name}`;
            if (child.kind === "directory") pending.push({ folder: child, prefix: path });
            else if (supported(child.name)) files.push({ file: await child.getFile(), path });
        }
    }
    return files;
}
