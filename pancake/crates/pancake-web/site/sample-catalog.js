const maxCatalogBytes = 64 * 1024;
const maxBracketBytes = 48 * 1024 ** 2;
const maxFrameBytes = 6 * 1024 ** 2;
const maxCoverBytes = 512 * 1024;
const sampleId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const framePath = /^frames\/[0-9]{3}\.jpg$/;

function count(value, limit) {
    return Number.isSafeInteger(value) && value > 0 && value <= limit;
}

function request(url, signal) {
    return fetch(url, { credentials: "omit", redirect: "error", signal });
}

async function readJpeg(url, signal, limit, label) {
    const response = await request(url, signal);
    if (!response.ok || response.headers.get("Content-Type")?.split(";")[0] !== "image/jpeg") {
        throw new Error("Could not download " + label + ".");
    }
    if (Number(response.headers.get("Content-Length")) > limit) {
        throw new Error("Invalid " + label + " size.");
    }
    const blob = await response.blob();
    if (!count(blob.size, limit)) throw new Error("Invalid " + label + " size.");
    return blob;
}

/** Read the public catalog while keeping every asset within its own revision directory. */
export async function readSampleCatalog(catalogUrl, signal) {
    const url = new URL(catalogUrl);
    const response = await request(url, signal);
    if (!response.ok || Number(response.headers.get("Content-Length")) > maxCatalogBytes) {
        throw new Error("Could not download the sample catalog.");
    }
    const body = await response.blob();
    if (!count(body.size, maxCatalogBytes)) throw new Error("Invalid sample catalog size.");
    const catalog = JSON.parse(await body.text());
    if (catalog?.schemaVersion !== 1 || !Array.isArray(catalog.stacks) || catalog.stacks.length > 24) {
        throw new Error("Invalid sample catalog.");
    }
    const ids = new Set();
    return catalog.stacks.map(stack => {
        if (!stack || typeof stack.id !== "string" || !sampleId.test(stack.id)
            || ids.has(stack.id) || typeof stack.title !== "string" || !stack.title.trim()
            || typeof stack.path !== "string"
            || !new RegExp("^stacks/" + stack.id + "/r-[a-f0-9]{16}/$").test(stack.path)
            || stack.cover !== "cover.jpg"
            || !count(stack.width, 2048) || !count(stack.height, 2048)
            || !count(stack.downloadBytes, maxBracketBytes)
            || !Array.isArray(stack.frames) || stack.frames.length < 2 || stack.frames.length > 120
            || !stack.frames.every(path => typeof path === "string" && framePath.test(path))
            || new Set(stack.frames).size !== stack.frames.length) {
            throw new Error("Invalid sample catalog entry.");
        }
        ids.add(stack.id);
        return { ...stack, base: new URL(stack.path, url) };
    });
}

/** Download just the small cover used in the picker. */
export function readSampleCover(entry, signal) {
    return readJpeg(new URL(entry.cover, entry.base), signal, maxCoverBytes, "sample cover");
}

/** Return the selected bracket in capture order after every frame is available. */
export async function downloadSample(entry, signal, progress) {
    const files = [];
    let bytes = 0;
    let completed = 0;
    for (let offset = 0; offset < entry.frames.length; offset += 4) {
        signal.throwIfAborted();
        const batch = await Promise.all(entry.frames.slice(offset, offset + 4).map(async path => {
            const blob = await readJpeg(new URL(path, entry.base), signal,
                Math.min(maxFrameBytes, entry.downloadBytes), "sample frame");
            signal.throwIfAborted();
            bytes += blob.size;
            if (bytes > entry.downloadBytes) throw new Error("Invalid sample download size.");
            progress(++completed);
            return new File([blob], path.split("/").at(-1), { type: "image/jpeg", lastModified: 0 });
        }));
        files.push(...batch);
    }
    if (bytes !== entry.downloadBytes) throw new Error("Invalid sample download size.");
    return files;
}
