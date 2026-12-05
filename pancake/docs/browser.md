# Use Pancake Stacker in the browser

Open a [browser build](../DEVELOPING.md#build-and-verify-the-browser-app) in
a recent browser with WebGPU available. Browser builds run on your device and
keep your source photos and results on the computer.

The browser uses the same [live stack controls](desktop.md#watch-a-stack-build)
as the desktop app. A draft composite appears when its pixels cover the viewer.
If a draft is too small, the current image stays on screen while stacking continues.

1. Click **Open files…**, choose **File → Open folder…**, or drop images or
   folders into the viewer. A folder drop imports supported images from its
   subfolders too. Choose **File → Open sample frames** to try the bundled pair.
2. In the **Stack** inspector, leave **Parfait** selected for focus stacking or
   choose **Exposure fusion** for an exposure bracket. Use **Alignment** when
   frames shift between shots, then click **Start stack**.
3. Click **Compare** and drag the divider to inspect the first source beside
   the result. Use **Fit**, **1:1**, or the zoom buttons to inspect details.
   Click a thumbnail to inspect a source, or a retained result under **Results**
   to return to that stack.
4. Click **Export**, choose a format and bit depth, then click **Continue…**.
   Choose a destination if your browser provides a save dialog. Otherwise,
   Pancake requests a download and keeps the result protected until you choose
   to discard it. **Save view…** saves the viewer as a PNG. **Batch export…**
   delivers a ZIP containing the JPEG, 16-bit PNG, and 16-bit TIFF.

Hover over a thumbnail for a temporary preview, or click to keep that frame
in the viewer. Each thumbnail's hit area extends to the midpoint of the
padding beside it. The viewer returns to the previous image 100 ms after you
move off the thumbnails. Previews cover the viewer in device pixels and keep
smaller originals at their native resolution. Nearby frames load in advance
when the worker is idle.

Shift-click to select a range. Ctrl-click (Command-click on macOS) adds or
removes one frame. To deselect a block, toggle off one end and Shift-click
the other. Open **Source files** to remove the selected frames.

Use **Settings** to change the theme or accent. **Recent folders** can reopen a
folder when the browser supports persistent directory handles and grants access.

The browser build opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays, and
supported DNG and Canon CR3 files. It exports TIFF, PNG, JPEG, and OpenEXR.
TIFF and PNG exports can use 16-bit samples.

A working WebGPU adapter is required. A stack's supported resolution depends
on the adapter's buffer limits, the chosen method, and working memory. The workspace
can retain up to 512 MiB of full-resolution results. Export results you want to
keep before choosing **New**. Resize the source frames if a stack exceeds the
adapter's buffer limit.
