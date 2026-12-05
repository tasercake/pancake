// A ZIP with stored entries lets the browser download a batch as one file.
// The three image encoders already perform any format-specific compression.
const crcTable = Uint32Array.from({ length: 256 }, (_, byte) => {
    for (let bit = 0; bit < 8; bit++) byte = (byte >>> 1) ^ (byte & 1 ? 0xedb88320 : 0);
    return byte;
});

function checksum(bytes) {
    let crc = 0xffffffff;
    for (const byte of bytes) crc = (crc >>> 8) ^ crcTable[(crc ^ byte) & 0xff];
    return (crc ^ 0xffffffff) >>> 0;
}

export function zipImages(files) {
    const local = [];
    const directory = [];
    const encoder = new TextEncoder();
    let offset = 0;
    let directorySize = 0;
    for (const { name, bytes } of files) {
        const filename = encoder.encode(name);
        const crc = checksum(bytes);
        const header = new DataView(new ArrayBuffer(30));
        header.setUint32(0, 0x04034b50, true);
        header.setUint16(4, 20, true);
        header.setUint16(12, 0x21, true); // DOS date 1980-01-01.
        header.setUint32(14, crc, true);
        header.setUint32(18, bytes.byteLength, true);
        header.setUint32(22, bytes.byteLength, true);
        header.setUint16(26, filename.length, true);
        const entry = new DataView(new ArrayBuffer(46));
        entry.setUint32(0, 0x02014b50, true);
        entry.setUint16(4, 20, true);
        new Uint8Array(entry.buffer, 6, 26).set(new Uint8Array(header.buffer, 4, 26));
        entry.setUint32(42, offset, true);
        offset += header.byteLength + filename.length + bytes.byteLength;
        directorySize += entry.byteLength + filename.length;
        if (offset + directorySize + 22 >= 2 ** 32) throw new Error("The batch is too large to download as a ZIP.");
        local.push(header.buffer, filename, bytes);
        directory.push(entry.buffer, filename);
    }
    const end = new DataView(new ArrayBuffer(22));
    end.setUint32(0, 0x06054b50, true);
    end.setUint16(8, files.length, true);
    end.setUint16(10, files.length, true);
    end.setUint32(12, directorySize, true);
    end.setUint32(16, offset, true);
    return new Blob([...local, ...directory, end.buffer], { type: "application/zip" });
}
