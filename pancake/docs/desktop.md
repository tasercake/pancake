# Stack your photos in Pancake Stacker

[Install Pancake Stacker](install.md), then open the desktop app.

## Make a focus stack

1. Shoot the same composition at several focus distances so every part you want sharp is in focus in at least one frame. For a first stack, use a stationary subject, consistent lighting and exposure, and a tripod if you have one.
2. Click **Open files…** and select two or more frames, or use **Open folder…** to add the originals directly inside one folder. Start with JPEGs or TIFFs of the same dimensions. Use **File → Recent folders** to reopen a folder.
3. In the **Stack** inspector, leave **Parfait** selected and click **Start stack**. The result appears in the viewer when processing finishes.
4. Click **1:1** to check fine detail and **Fit** to see the whole image.
5. Open **Export** for the finished result. Confirm its filename and destination and export a **16-bit TIFF** for editing. Choose **JPEG** for a smaller file to share.

## Open a recent project or sample

In an empty tab, the top half of the first tile opens files and the bottom
half opens a folder. Scroll through recent folders and saved projects, newest
first. Each thumbnail shows the latest available stack or a source photo.
Select a folder to import its current photos or a project to resume its saved
settings and results. **File → Recent folders → Clear recent history** removes
both kinds of shortcut and leaves your files alone.

If a card says **Preview unavailable**, you can still open it. A saved
thumbnail can also remain visible after you disconnect a drive. Check the
status under the name. For folders with the same name, look for the parent
folder or open **Details** to compare locations.

Right-click a card, choose **…**, or focus it and press **Shift+F10**.
Reconnect a drive and choose **Try again**, or use **Locate folder…** or
**Locate project…** after a move. Pancake replaces the shortcut only after
the new location opens. **Refresh thumbnail** updates the picture.
**Remove from recents** leaves the files in place. Choose **Undo** to put
the shortcut back.

If a folder contains unreadable photos, check which frames were skipped
before stacking. If all the photos are in subfolders, use **Import bracket
folders…**. If you need a previous export, use **Open files…**. When a
project opens with missing photos, use **Relink originals…** and choose
the folder that now contains them.

Sample stacks come last. Look for the sparkle in the corner. Hover over
a card or focus it with Tab to see **Sample**. Press Enter or click to
download the photos in capture order, then choose **Start stack**.
You can also choose **File → Open samples…** from a working tab.

Pancake fetches the catalog and sample covers online. Only the selected
sample’s originals are downloaded. Desktop keeps them in the local app
profile so you can reopen a saved sample project. Local files and projects
remain available when the catalog is offline. After a failed download, use
**Retry download** to try the selected sample again.

If a save fails, leave the tab open. Free up space or check write access,
then retry the save or choose another destination. Use **Details** to see
the underlying error and copy it for a bug report.

## Work on several brackets

**Open folder…** and **File → Recent folders** open a separate bracket when the current tab has work. Both skip subfolders and recognized Pancake exports. **Add photos…** adds individual files to the current bracket, including a previous export you explicitly select.

Choose **File → New stack** or **+** beside the tabs to open a blank bracket. Each tab keeps its own photos, settings, and results. Use **×** to close a tab.

Choose **File → Import bracket folders…** and pick a parent folder with one
subfolder per focus sweep. The **Batch** inspector opens with the imported
stacks selected and explains which folders were skipped. Uncheck any stacks
you want to leave out. To use existing tabs, open **Batch → Choose projects…**.

Click **Stack 3 projects** (or the count shown) to start, or **Save for later**
to stage the selection. Batch checks the included photos as it processes each
bracket. You can look at another project while a stack runs. **Pause after current** finishes the active stack. **Stop current stack** stops it at a safe boundary and puts it back in the waiting queue.
Click **Resume batch** to continue. If you close Pancake during a stack, its
row shows that it was interrupted and it starts again on resume.

**View result** opens that job’s exact render, including when its project tab
was closed. Use **Export finished stacks…** in Batch to choose one folder,
format, and precision for the finished jobs awaiting delivery. File names
include the first source's name, the render timestamp, and the job number. Pancake numbers new copies when a
name is taken and records each successful write on its job. Cancelling leaves
the files already saved in place. A completed stack is available
to export even if it used fallback alignment or could not find a common crop.
Batch shows those warnings beside the bracket. If a file prevents a stack,
Batch names it and proceeds to the next bracket. Use **Relink originals…**
for missing photos. Fix the bracket or exclude the unreadable source, then use **Retry** to queue it with its current photos and settings.
Click **Resume batch** when it is paused.
[CLI batch commands](cli.md#work-with-projects-and-queues)

Use **File → Save project…** or **Ctrl+S** (**Cmd+S** on macOS) for the editable bracket. Use **File → Open project…** to resume it. The project keeps source links, processing order,
exclusions, settings, saved renders, and the edit history when saved from
Retouch. Keep the project and its original photos together when you move your
work. Use **Relink originals…** and choose the folder containing the originals
if Pancake needs their new location.

Finished images are cached locally at capture resolution. If a saved image
is missing from the cache, choose **Rebuild result** to recover it using the
verified originals and recorded alignment. For older results without recorded
source identities, choose **Restore settings to render again**.

**Results** names each stack by its completion time in UTC. Hover over a result
to see the settings that produced it. Screen readers can read the same settings
from the result button. On a narrow screen, use the **Results** tab to return to
saved stacks, including ones whose images are unavailable on this device. Select the clock icon beside a result and confirm
**Restore settings** to load its settings, frame order, and exclusions. Press
**Cmd+Z** on macOS or **Ctrl+Z** on Windows and Linux in the Stack workspace to
return to the settings you were using before the restore. The same shortcut undoes the last source edit.

Use the **×** inside a result's tab and confirm **Delete** to remove that result
from the project. Save the project to record these changes in its workfile.

## Work with the keyboard

Use Tab and Shift+Tab to move among visible controls. Press Enter or Space
to activate a button, use arrow keys in choices and the filmstrip, and
press Escape to close a menu or dialog. Press ? to open the shortcut list.
Hover over a button to see its name. Screen readers announce the same names
in the desktop and browser workspaces, including for icon-only buttons.

In the desktop app, press **Ctrl+W** (**Cmd+W** on macOS) to close the selected
project tab. Press **Ctrl+Shift+W** (**Cmd+Shift+W** on macOS) to close the
window. Both actions ask before discarding unsaved work.

In **Inspect source**, focus the image and use the arrow keys to inspect a
pixel. Hold Shift to move farther. The viewer announces the selected original
and the source position.

**Open project…** also opens older settings saved as JSON. Use
**Save project…** to save the opened bracket as a Pancake project.

## Watch a stack build

The viewer shows the live composite while the filmstrip marks the source being
processed. The progress meter advances as Pancake prepares the bracket,
processes each source, and finalizes the image. **Start stack** checks that
included files open, checks their dimensions, and records alignment outcomes. If a file
cannot be read, use **Exclude and retry** to rerun with the other originals. Relink or replace the unreadable photo if you need it in the stack.
When a fit is uncertain, Pancake shows the placement it used. Auto can use a
nearby verified frame's placement across a short gap. On the finished result,
the status below the viewer summarizes alignment or coverage findings.
**Preview through frame** tells you which frames the displayed image
includes. Click **Hold preview** to freeze the image or click a thumbnail to pin
that source. Use **Back to live** to catch up or open the finished result.
**Pause** pauses processing at the next safe boundary. When the finished stack
is selected, use **Export result…** or **Stack again** in the Stack inspector.

## Export results

Select a named result under **Results** and open **Export**. The export sheet
shows the selected artifact. Use the export button on a result row to export it while viewing an original.
Wiggle shows the first frame of the exported animation. Closing the sheet
returns to the previous workspace view. Enter a filename, choose an export
folder for the first delivery, and review the format and effective precision. The suggested filename starts with the first original’s filename stem and includes the result’s completion timestamp.
Pancake remembers the last successful destination. For a
fused image, TIFF and PNG offer 8-bit and 16-bit output, JPEG offers adjustable
quality at 8-bit, and OpenEXR writes 32-bit float linear sRGB. The first included
frame determines the stack’s RGB space. Pancake converts frames with a different
ICC profile before blending and embeds the resulting profile in RGB PNG, TIFF,
and JPEG files. Untagged integer images are treated as sRGB, and untagged float
images are treated as linear sRGB.

Previews convert tagged images to sRGB for display. Rendered PNG, TIFF, and JPEG
carry supported capture and attribution fields from the first included JPEG,
PNG, or TIFF, including camera, date, artist, and copyright when present.
Pancake omits GPS, raw-development instructions, and source XMP/IPTC packets from
the new image. Retouched exports use the supported fields from the stack’s base
image.

A result with depth also offers **Relative depth map** and **Wiggle animation**.
The depth PNG uses the fused image to guide interpolation near visible edges.
The depth file is a 16-bit grayscale PNG in the result's crop. White represents
the first focus plane. A Wiggle animation is a looping PNG that uses the current
magnitude, speed, and pivot. Wiggle exports support results up to about
8.4 megapixels per frame. Use an image viewer with animated PNG support to play
the export.

A result with retained source inspection also offers **Source attribution**.
Its 16-bit RGB data PNG records the dominant frame for each output pixel,
Parfait's contribution weights when available, and the registration back to
the ordered originals. Read the raw samples and embedded PNG metadata to use
the data in other tools. [Source attribution file format](export-plan.md#source-attribution-file).

At an existing filename, choose **Keep both** to save a numbered copy, or
**Replace** to update the existing file. Successful exports show the written
file on the result. Use the reveal action to open its location. If an export
fails, adjust its choices and retry from the same sheet. If you replace the
only recorded file for an earlier result, that result needs delivery again.

**Export all…** writes the project's fused results with one folder, format, and precision. Save the project to keep its editable settings and original links. Export a TIFF, PNG, or JPEG to get a shareable image.

Closing a tab with undelivered renders offers **Save project and close…** or **Export and continue**. **Keep working** and Escape return to the project. For unsaved Retouch work, **Save project only…** keeps the editable projects, and **Save and export…** also offers the remaining fused images.

## Inspect result depth and motion

Select a result and use the buttons in the upper-right corner of the viewer.
**Stacked** shows the fused photo. **Depth map** shows predicted relative
depth.

**Wiggle** renders a circular camera move at the result's full pixel dimensions.
**Magnitude** adjusts the amount of movement and **Speed** adjusts how quickly
it loops. **Pivot depth** sets the depth the camera keeps centered. A pivot of
0% looks at the first focus plane and 100% looks at the last. The motion
preview estimates newly exposed background from visible parts of the photo.
Use the export sheet to choose the fused image or one of its available
diagnostics.

For a selected **Parfait** stack, click **Inspect source**
in the toolbar. Hover over the stack on the left to see the original
frame and corresponding point on the right. Parfait shows the frame with
the largest blend weight and its percentage. When you stack in slabs, Parfait
adds the contributions of an original that appears in more than one slab.
Zoom in on the stack and drag to pan both views together. The inspector
is available when its source-tracking data fits in the working memory budget.

## Browse sources and adjust the workspace

The filmstrip shows source frames in processing order. Hover over a thumbnail
for a temporary preview, or click to keep that frame in the viewer. The viewer
returns to the previous image 100 ms after you move off the thumbnails. Use the
arrow keys to step through frames.

Point at a detail in a source or result and scroll to zoom in or out around
that point. Drag to pan. **Fit** recenters the image.

Click to select one frame, Shift-click to select a range, or Ctrl-click
(Command-click on macOS) to add or remove individual frames. Shift-click back
toward the anchor to shorten a range. To deselect a block, toggle off one end
and Shift-click the other. Use **Files** to see the full list and remove the
selected frames.

The filmstrip names excluded frames and shows how many of the loaded frames
are included. In **Source files**, clear a frame’s checkbox to exclude it.
Use **Include** or **Exclude** to change several frames at once.

**Start stack** uses all included frames by default. When two or more frames
are highlighted, choose **Stack all frames** or the option showing the number
of selected frames. The selection applies to this render and leaves the
project’s inclusions and order intact.

Move selected frames earlier or later as a group, or move them to either end
of the focus sweep. Their relative order and selection carry over. Use
**Reverse** to flip the whole sweep. These commands change processing order.

**Align images** is checked by default. Pancake uses shared detail to choose a
geometric model for each frame and refines the fit at high precision. **Crop to
alignment margins** is also checked by default and keeps the largest rectangle
shared by the frames. Clear it to keep the full canvas. Clear **Align images**
to stack without automatic registration or its default crop.

Pancake chooses the reference automatically and uses the whole image. A loaded
recipe can supply a reference or constrain alignment to a smaller region.
[CLI alignment settings](cli.md#choose-settings)

Pancake Stacker starts in the graphite theme. In **Preferences**, you can choose the
light theme or enter an accent as a six-digit color such as `#dabb91`. Pancake Stacker
adjusts the displayed shade for contrast and saves your original choice. The
default accent is white.

## Review bracket and stack quality

Open **Quality…** below the viewer on a finished stack. The frame rows show
sampled sharpness and isolated brightness changes within a focus sweep. For a
Parfait stack with source attribution, they also show each frame's sampled
share of the pixels where it has the highest blend weight. A frame with a
small share can still supply an important detail.

**Areas to inspect** lists places with weak fine detail, possible movement, or
a local brightness change between nearby frames. Select **Inspect** to highlight and
center an area. The entry names an original worth comparing. From a finished
result, select **Retouch area** to open the same coordinates as a selection,
ready for a repair source or **Rebuild selected area**.

The checks sample visible detail in the common canvas. Flat areas can have
too little evidence to assess, and a flagged area calls for visual review.
A brightness change is measured against the adjacent frames. Exposure fusion
brackets can have intentional differences in brightness.

## Retouch a finished stack

Select a result and click **Retouch**. **After** shows the current edit, **Before**
shows the automatic stack, and **Source** shows the thumbnail you pinned. All
three keep the same zoom and pan. Hold the backslash key while the canvas has
focus to peek at Before. Use **Back to Stack** to return to stacking.

The filmstrip has separate **Originals** and **Stack results** rails. Click a
thumbnail to pin it for repairs. **Suggest source** uses the cursor position
to recommend an original. **Use suggested source** pins that photo. You can
also [stack a selection](#browse-sources-and-adjust-the-workspace) and pin
the resulting image in Retouch as a donor.

Paint with a mouse, finger, pen, or keyboard. Hold Space and drag, switch to
**Hand**, or use two fingers to pan and pinch. To paint or draw with the
keyboard, focus the canvas, move the cursor with the arrow keys, press Enter
to start, and press Enter again to finish. Escape cancels the current gesture.
The brush size is in image pixels. Use the size slider or press `[` and `]`
with the canvas focused. The outline grows on screen as you zoom in.

**Clone** and **Heal** sample the edited image. Use **Set sample point** or
Alt/Option-click on the clean area, then paint. The source stays aligned across
strokes until you resample. **Restore original** paints back the automatic
stack. To adjust a pinned source, click **Align source** and drag its overlay,
or use the arrow keys. Click **Apply alignment** or press Enter to commit it.

Use **Rectangle** or **Lasso** to limit repairs to an area. Drag a rectangle
corner to resize it. **Select all**, **Clear**, and **Overlay** are available
above the canvas. **Refine** previews feathering before you apply it. Tone
controls preview over the selection or the whole image until you apply them.
Undo and redo cover repairs, selection changes, alignment, and applied tone.
Use Ctrl+Z and Ctrl+Shift+Z (Cmd+Z and Cmd+Shift+Z on macOS), or the labeled
toolbar buttons. **Versions** lets you name a revision and reopen it later.

**Save** or Ctrl+S (Cmd+S on macOS) keeps the complete edit history and named
versions. Choose a destination on the first save. Later saves reuse that
confirmed location. Use **File → Save project as…** for a new copy. Earlier
workfiles open with their saved appearance, versions, and undo history. The
first save uses a new file in the repair-history format. **File → Recover
edits** opens the latest available local checkpoint.

Use **Relink originals…** if a project cannot open because its photos moved.
While editing, **File → Relink multiple originals…** verifies the contents of
a group of files. **File → Relink original** matches one capture by content.

**Export edited photo** uses the edited revision after you return to Stack.
The export sheet identifies the revision and previews the flattened image or
the current **Selection mask**. Use **File → Export original stack…** for an
explicit unedited copy. The unsaved badge stays visible until you save the
editable project. [Browser saving](browser.md#save-and-export-retouch-edits)
describes the browser's local storage and download choices.

## Adjust a stack

**Parfait** combines whole source pixels using focus evidence from nearby detail.
At overlapping edges, it uses local texture to limit how much neighboring
focus evidence a defocused area can borrow. It favors cleaner observations
to reduce colored fringes in the transition. Resolved outlines help suppress
defocused copies in the surrounding background. Nearby texture preserves tone
in small, smooth areas such as pores. Parfait checks how far color ramps
extend and gives diffuse edges less weight when there is little resolved
detail. This reduces bright fringes and dark shadow skirts.
The blend smooths source weights across gradual ramps to reduce striping.
The guide limits smoothing across abrupt edges.
In Advanced settings, **Kernel size**
adjusts the size of the focus neighborhood.

Choose **Exposure fusion** to blend frames taken at the same focus distance
with different exposures. **Pyramid levels** adjusts the blend in Advanced settings.

To split a focus stack into groups, open **Advanced settings** and turn on
**Use slabs**. Set **Frames per slab** and the number of frames neighboring
slabs share in **Overlap (frames)**. Overlap must be smaller than the slab
size. Pancake stacks each group in order and fuses the slabs into one image.
Pancake starts with slabbing off.

| If you see… | Try… |
| --- | --- |
| A shift, focus breathing, or a small change in viewpoint | Check **Align images**. |
| Uneven edges after alignment | Check **Crop to alignment margins** before stacking. |
| Different brightness across a bracket with the same focus | Choose **Exposure fusion** to blend the bracket. |
| A GPU processing error | Open **Preferences**, set **Processing device** to **CPU**, and try again. |

Both methods blend only the pixels each frame covers. Pancake centers frames
with different aspect ratios and preserves their shape. When a single frame
covers a pixel, the stack uses that frame's color. Areas with no source
coverage appear black. Use **Crop to alignment margins** to keep the area
shared by every frame.

When two **Auto** alignment references disagree, Pancake checks both fits
against the same visible detail in the anchor frame.

If a frame cannot be aligned, Pancake keeps it in the stack at its original
position or a nearby verified placement.

## File formats

Pancake Stacker opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays (`.npy`), and supported DNG and Canon CR3 raw files. If your camera files fail to open, export the frames from your raw editor as matching 16-bit TIFFs and use those.

See [Export results](#export-results) for supported deliverables and precision.

### Work at capture resolution

Desktop accepts frames up to 110 megapixels and 32,768 pixels on either
axis. A bracket still needs enough working memory for its selected method,
alignment, and slabs. If your GPU cannot allocate the original-size image,
set **Processing device** in **Preferences** to **CPU** and run the same bracket. Pancake preserves the capture size, subject to the
alignment crop you choose.

Open a browser handoff with **File → Open project…**. Keep the original
files beside the project in their original relative folders, or choose
**Relink originals…** to point Pancake to their location. For
Retouch on large images, save the editable project to disk and choose
**Flattened image → 16-bit TIFF** for a full-resolution rendered copy.

## Lightroom Classic on macOS

1. Keep Pancake Stacker in a stable location. For a packaged `Pancake Stacker.app`, use **Applications**. For a local build, you can use the standalone `pancake-gui` executable.
2. Open Pancake Stacker and choose **Preferences → Install Lightroom plug-in**. Restart Lightroom Classic if it was open.
3. Select at least two photos in Lightroom Classic. Right-click the selection and open **Export**. Choose **Pancake Stacker (Originals)** for supported source files or **Pancake Stacker (With Lightroom Edits)** for full-size 16-bit sRGB TIFFs. Both commands are also available under **File → Plug-in Extras**.
4. Stack and export in Pancake. Use Lightroom Classic's **Import** command to bring the result back into your catalog.

If you move Pancake Stacker to a different location, open it there and reinstall the plug-in from **Preferences**. Pancake Stacker removes the temporary TIFFs from **With Lightroom Edits** when the instance that uses them closes.
