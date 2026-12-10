// Observe decoded byte counts regardless of the HTTP content encoding. Keep the
// original response (and URL) for streaming compilation and browser code caching.
export async function fetchStartupWasm(url, report, priority = "auto") {
    const response = await fetch(url, { priority });
    if (response.ok && response.body) {
        let received = 0;
        let reported = 0;
        void response.clone().body.pipeTo(new WritableStream({
            write(chunk) {
                received += chunk.byteLength;
                if (received - reported >= 128 * 1024) {
                    reported = received;
                    report(received);
                }
            },
            close() {
                if (received !== reported) report(received);
            },
        })).catch(() => {
            // The original stream delivers any download failure to Wasm initialization.
        });
    }
    return response;
}
