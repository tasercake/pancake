# Use Pancake Stacker in the browser

The browser includes the same [regional proof and saved render comparison](desktop.md#proof-a-region-and-compare-saved-renders)
as the desktop workspace. Regional proof uses the included local originals
and runs on the available WebGPU device. Saved comparisons use the exact
retained pixels in the current project.

Open a [browser build](../DEVELOPING.md#build-and-verify-the-browser-app) in
a recent Chromium browser with WebGL 2 and WebGPU available. Browser builds run on your device and
keep your source photos and results on the computer.

The browser uses the desktop workspace, including
[live stack controls](desktop.md#watch-a-stack-build). Tab moves through the
workspace controls, and screen readers can use their Chromium accessibility
labels and actions. A complete draft appears as the stack builds. Drafts with
fewer samples than the original are shown in Fit until the full result is ready.

Use **File → Close project tab** or the close button on a project tab.
Chromium reserves Ctrl+W and Ctrl+Shift+W (Cmd on macOS) for its own tabs
and windows.

1. Click **Open files…** or **Open folder…**, or drop images or
   folders into the viewer. A folder drop imports supported images from its
   subfolders too. The empty viewer shows a gallery of sample focus stacks
   with a photo, frame count, and resolution for each. Select a card to
   download the frames and open the stack in capture order. To open another
   sample while working on a project, choose **File → Open samples…**.
2. In the **Stack** inspector, leave **Parfait** selected for focus stacking or
   choose **Exposure fusion** for an exposure bracket. **Align images** and
   **Crop to alignment margins** are checked by default. Clear the crop
   checkbox to keep the full canvas. For a focus bracket you can also
   [configure slabbing](desktop.md#adjust-a-stack) in **Advanced settings**.
   Click **Start stack**. Pancake checks included files and reports alignment
   findings as it renders. For a comparison before stacking, open **Advanced
   settings** and choose **Preview alignment…** under **Alignment details**.
   [Preview alignment](desktop.md#browse-sources-and-adjust-the-workspace)
3. Use **Fit**, **1:1**, or the zoom buttons to inspect the result.
   Click a thumbnail to inspect a source, or a retained result under **Results**
   to return to that stack. Select the clock icon beside any past stack and
   confirm **Restore settings** to load its recipe, including when its image is
   unavailable locally. Use **Ctrl+Z** or **Cmd+Z** in Stack to undo the restore.
   Use **×** inside a result's tab to delete it after confirming. Read alignment
   and coverage findings below the viewer.
   [Desktop and browser alignment controls](desktop.md#adjust-a-stack)
4. Open **Export** for the named result. Review the artifact, filename, and
   effective precision, then export. If your browser offers a save picker,
   choose the destination there. Otherwise Pancake requests a download with
   the proposed filename.

With a **Parfait** result selected, **Inspect source** opens
the same hover-driven source viewer as the desktop app. [Inspect a stack](desktop.md#inspect-result-depth-and-motion).

Use **Quality…** below the viewer to inspect the bracket or result and open
a flagged area in Retouch. [Review bracket and stack quality](desktop.md#review-bracket-and-stack-quality)

Hover over a thumbnail for a temporary preview, or click to keep that frame
in the viewer. Each thumbnail's hit area extends to the midpoint of the
padding beside it. The viewer returns to the previous image 100 ms after you
move off the thumbnails. Previews cover the viewer in device pixels and keep
smaller originals at their native resolution. Nearby frames load in advance
when the worker is idle.

Shift-click to select a range. Ctrl-click (Command-click on macOS) adds or
removes one frame. To deselect a block, toggle off one end and Shift-click
the other. Open **Source files** to remove the selected frames.

Use **Settings** to change the theme or accent. **File → Recent folders** can
reopen a folder when the browser supports persistent directory handles and grants access.

The browser build opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays, and
supported DNG and Canon CR3 files. It uses the same [export formats and result
options](desktop.md#export-results) as the desktop workspace. A file written
through a save picker gets a confirmed receipt after the write completes. When
Pancake requests a download, your browser manages the location and the final
filename. Check the browser's downloads to verify it completed. If you're
exporting before leaving the workspace, confirm the download in Pancake after
you have checked it.

A working WebGPU adapter is required. A stack's supported resolution depends
on the adapter's buffer limits, the chosen method, and working memory. The workspace
can retain up to 512 MiB of full-resolution results. Export results you want to
keep before choosing **New**.

Pancake checks supported image headers against the browser's limits before
it starts blending. If a bracket is too large, choose **Save desktop
project…** in the Stack inspector. The project keeps the source order,
exclusions, and processing settings, with CPU selected for desktop rendering.
Keep the project with the original photos or relink them in Pancake Stacker.
[Work at capture resolution](desktop.md#work-at-capture-resolution)
