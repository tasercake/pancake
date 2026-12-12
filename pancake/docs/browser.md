# Use Pancake Stacker in the browser

Open a [browser build](../DEVELOPING.md#build-and-verify-the-browser-app) in
a recent Chromium browser with WebGL 2 and WebGPU available. Browser builds run on your device and
keep your source photos and results on the computer.

The browser uses the desktop workspace, including
[live stack controls](desktop.md#watch-a-stack-build). Tab moves through the
workspace controls. Hover over a button to see the name that screen readers
announce. A complete draft appears as the stack builds. Drafts with
fewer samples than the original are shown in Fit until the full result is ready.

Use **File → Close project tab** or the close button on a project tab.
Chromium reserves Ctrl+W and Ctrl+Shift+W (Cmd on macOS) for its own tabs
and windows.

1. Click **Open files…** or **Open folder…**, or drop images or one folder
   into the viewer. Folder imports skip subfolders and exports recognized by
   this browser profile.

Choose **…** on a recent card or focus it and press **Shift+F10** for
recovery options. **Grant access…** asks for permission to reopen the item.
If the item has moved, choose **Locate folder…** or **Locate project…**.
Browsers may hide full paths, so same-name items can have distinct numbers.
**Remove from recents** affects just the shortcut. Use **Undo** to restore it.

If browser storage is unavailable, you can still use **Open files…** and
**Open folder…**. Save a copy of your work before leaving the page. If
a write fails, check available space and access, then retry the save. Use **Import bracket folders…** to load subfolders
   as separate stacks. A folder opens a separate bracket if the current tab has work. Pick or drop an image directly to include it even if
   you exported it earlier. The [empty tab gallery](desktop.md#open-a-recent-project-or-sample)
   starts with a split tile for opening files or a folder. Scroll past recent
   projects and folders to find sample stacks marked with a sparkle.
   Select a sample to download its frames in capture order, or choose
   **File → Open samples…** while working on a project.
2. In the **Stack** inspector, leave **Parfait** selected for focus stacking or
   choose **Exposure fusion** for an exposure bracket. **Align images** and
   **Crop to alignment margins** are checked by default. Clear the crop
   checkbox to keep the full canvas. For a focus bracket you can also
   [configure slabbing](desktop.md#adjust-a-stack) in **Advanced settings**.
   **Start stack** uses all included files by default. When multiple frames
   are highlighted, choose whether to stack all included files or the
   highlighted frames.
3. Point at a detail and scroll to zoom around it, or use **Fit**, **1:1**,
   or the zoom buttons to inspect the result.
   Click a thumbnail to inspect a source, or a retained result under **Results**
   to return to that stack. Choose **Rebuild result** when a saved render is
   missing from local storage. The clock icon restores a past stack's settings,
   frame order, and exclusions. Use **Ctrl+Z** or **Cmd+Z** in Stack to undo the restore.
   Use **×** inside a result's tab to delete it after confirming. Read alignment
   and coverage findings below the viewer.
   [Desktop and browser alignment controls](desktop.md#adjust-a-stack)
4. Open **Export** for the named result. Review the artifact preview, filename, and
   effective precision, then export. If your browser offers a save picker,
   choose the destination there. Otherwise Pancake requests a download with
   the proposed filename. After checking the file in Downloads, select
   **Confirm download**.

In **Batch**, choose **Export finished stacks…** to send completed jobs with
the same format and precision. **Export all…** uses the same flow for the
current project. When the browser can grant access to a writable folder,
choose it once for the whole batch. Pancake numbers new copies when a name is
taken. With Downloads, one export requests all the files. Check the file list,
then use **Confirm downloads** to record their delivery.

With a **Parfait** result selected, **Inspect source** opens
the same hover-driven source viewer as the desktop app. [Inspect a stack](desktop.md#inspect-result-depth-and-motion).

Use **Quality…** below the viewer to inspect the bracket or result and open
a flagged area in Retouch. [Review bracket and stack quality](desktop.md#review-bracket-and-stack-quality)

When viewing originals, hover over a thumbnail for a temporary preview.
Click any thumbnail to keep that frame in the viewer. Each thumbnail's hit area extends to the midpoint of the
padding beside it. The viewer returns to the previous image 100 ms after you
move off the thumbnails. Previews cover the viewer in device pixels and keep
smaller originals at their native resolution. Nearby frames load in advance
when the worker is idle.

Shift-click to select a range. Ctrl-click (Command-click on macOS) adds or
removes one frame. To deselect a block, toggle off one end and Shift-click
the other. Open **Source files** to include, exclude, remove, or reorder
selected frames. The filmstrip marks exclusions and counts the included
frames. On a narrow screen, select **Done** to return from the file list.

Use **Settings** to change the theme or accent. The gallery can remember
folders and project files when the browser provides a persistent file or
folder handle. You may need to grant access again. Projects saved through
Downloads have no such handle. Use **File → Open project…** to select them.
**File → Recent folders → Clear recent history** clears the shortcuts in
this browser profile.

Use **File → Save project…** to keep your settings and edits with references
to your photos. The browser remembers its own imported files and finished
images locally. On another browser or device, reopen the project and use
**Relink originals…** to grant access to the original photos.

The browser build opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays, and
supported DNG and Canon CR3 files. It uses the same [export formats and result
options](desktop.md#export-results) as the desktop workspace. A file written
through a save picker gets a confirmed receipt after the write completes. When
Pancake requests a download, your browser manages the location and the final
filename. Check the browser's downloads. Select **Confirm download** in the export sheet when the file is available.

A working WebGPU adapter is required. A stack's supported resolution depends
on the adapter's buffer limits, the chosen method, and working memory. The workspace
can retain up to 512 MiB of full-resolution results. Export results you want to
keep before choosing **New**.

Pancake checks image headers against the browser's limits before blending. If
WebGPU fails to start or the bracket is too large, open your photos and choose
**Save project…** in the Stack inspector. This handoff keeps the source order,
exclusions, and settings and selects CPU processing. Keep the project with the
original photos or relink them in Pancake Stacker. Use **Download desktop app**
if you need to install it.
[Work at capture resolution](desktop.md#work-at-capture-resolution)


## Save and export Retouch edits

Retouch uses the same canvas, source filmstrip, selection tools, and keyboard
shortcuts as the desktop app. On a phone or tablet, use one finger to paint or
draw a selection. Use two fingers to pan or pinch to zoom.

**Save** updates the writable file you previously chose when the browser
still has access. When the browser cannot write that file, Save keeps an
editable copy in this browser's storage. Use **File → Recover edits** to find
the latest local copy or recovery checkpoint. Use **Save project as…** to
pick a new destination, or **File → Download editable project** to take a
portable copy with you. A browser download is reported when requested.

**Export edited photo** uses the selected result's edited revision, including
after **Back to Stack**. **File → Export original stack…** delivers the
automatic result. Saving the editable project clears the unsaved-edits badge.
