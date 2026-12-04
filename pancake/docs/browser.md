# Use Pancake Stacker in the browser

Open a [browser build](../DEVELOPING.md#build-and-verify-the-browser-app) in
a recent browser with WebGPU available. Browser builds run on your device and
keep your source photos and results on the computer.

1. Click **Open files…** or drop at least two frames into the workspace. You can
   also click **Open sample frames** to try the bundled pair.
2. Leave **Parfait** selected for focus stacking, or choose **Exposure fusion**
   for an exposure bracket. Use **Alignment** when frames shift between shots.
3. Click **Start stack**. Choose any frame in the filmstrip and click **Compare**
   to inspect that original alongside the finished image.
4. Click **Export…**, then choose **TIFF** and **16-bit** for an image you can
   edit further. The browser saves the file as a download.

The browser build opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays, and
supported DNG and Canon CR3 files. It exports TIFF, PNG, JPEG, and OpenEXR.
TIFF and PNG exports can use 16-bit samples.

A working WebGPU adapter is required. A stack's supported resolution depends
on the adapter's buffer limits, the chosen method, and working memory. Resize
the source frames if the app reports a resource limit.
