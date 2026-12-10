# Stack your photos in Pancake Stacker

[Install Pancake Stacker](install.md), then open the desktop app.

## Make a focus stack

1. Shoot the same composition at several focus distances so every part you want sharp is in focus in at least one frame. For a first stack, use a stationary subject, consistent lighting and exposure, and a tripod if you have one.
2. Click **Open files…** and select two or more frames, or click **Open folder…** to load a folder of frames. Start with JPEGs or TIFFs of the same dimensions. Use **File → Recent folders** to reopen a folder.
3. In the **Stack** inspector, leave **Parfait** selected and click **Start stack**. The result appears in the viewer when processing finishes.
4. Click **1:1** to check fine detail and **Fit** to see the whole image.
5. Open **Export** for the finished result. Confirm its filename and destination and export a **16-bit TIFF** for editing. Choose **JPEG** for a smaller file to share.

If you have no stack handy, save both sample frames ([near focus](../../assets/quickstart/focus-near.png) and [far focus](../../assets/quickstart/focus-far.png)) and open them together. The sample frames already share a pixel grid. Set **Alignment** to **Off** before stacking them.

## Work on several brackets

Use **+** beside the project tabs to start another stack in the same window.
Each tab has one bracket, its own settings, and its own results. Use **×**
on a tab to close that project.

Choose **File → Import bracket folders…** and pick a parent folder with one
subfolder per focus sweep. The **Batch** inspector opens with the imported
stacks selected and explains which folders were skipped. Uncheck any stacks
you want to leave out. To use existing tabs, open **Batch → Choose projects…**.

Click **Stack 3 projects** (or the count shown) to start, or **Save for later**
to stage the selection. Batch checks the included photos as it processes each
bracket. You can look at another project while a stack runs. **Pause after
current** finishes the active stack.
Click **Resume batch** to continue. If you close Pancake during a stack, its
row shows that it was interrupted and it starts again on resume.

**View result** opens that job’s exact render, including when its project tab
was closed. Use Retouch or Export from there. A job with a failed fit or unusable
common coverage shows **Needs review**. Inspect the alignment warning before
exporting. The export sheet asks you to confirm that you reviewed the alignment
and crop for that particular result. Change **Require delivery review**
in Advanced settings when submitting a bracket that may use fallback geometry.
Results with frame findings show a count beside the bracket. If a file prevents a stack, Batch names it
and proceeds to the next bracket. Use **Relink originals…** for missing
photos, then **Retry** to put the stack back in the batch. Click **Resume
batch** when it is paused.
[CLI batch commands](cli.md#work-with-stack-projects-and-queues)

**File → Save stack project…** saves the editable bracket, including processing
order, excluded frames, settings, and named render recipes with their measured
registration. Open it with **File → Open project…**. Use **Saved renders** to
open a local render or rerun its recipe. Use **Relink stack sources…** when the
originals have moved. Confirm the folder containing the same original filenames.
The browser stores the batch and its imported files on the current origin.

Finished images are cached losslessly on this device and loaded at capture
resolution for review and export. A stack recipe can move to another device
with its original images. On a verified rebuild, Pancake checks the original
file contents, uses the saved alignment, and checks that the resulting pixels
and crop match. To use edited replacements or different settings, start a new
render. Older saved variants can still be opened from their retained pixels. Use
**Save project…** inside Retouch for a workfile containing the editable layers,
the rendered base, and the stack recipe.

## Work with the keyboard

Use Tab and Shift+Tab to move among visible controls. Press Enter or Space
to activate a button, use arrow keys in choices and the filmstrip, and
press Escape to close a menu or dialog. Press ? to open the shortcut list.
The desktop and browser share the same workspace controls and accessible names.

In the desktop app, press **Ctrl+W** (**Cmd+W** on macOS) to close the selected
project tab. Press **Ctrl+Shift+W** (**Cmd+Shift+W** on macOS) to close the
window. Both actions ask before discarding unsaved work.

In **Inspect source**, enter a pixel column and row and activate **Inspect
pixel**. In **Retouch**, choose **Rectangle**, enter the column, row, width,
and height, then activate **Set area**. For brush, lasso, or sample tools,
enter the points as column and row pairs, with a comma between points.
Activate **Apply points**, or **Set sample** for Clone and Heal. Coordinates
use the zero-based reference canvas.

Use **File → Save stack recipe…** to record the ordered originals and stack
settings. Use **File → Open stack recipe…** to reuse them. Keep the recipe
with its original frames and load those frames first when using it in the
workspace. Run the same recipe using the [command line](cli.md#preview-and-replay-a-stack).

## Watch a stack build

The viewer shows the live composite while the filmstrip marks the source being
processed. **Start stack** checks that included files open, checks their
dimensions, and records alignment outcomes as they are processed. If a file
cannot be read, Pancake names it so you can relink or exclude it and retry.
When a fit is uncertain, Pancake shows the placement it used. Auto can use a
nearby verified frame's placement across a short gap. Open the warning on the
finished result to see the affected frames and their references.
**Preview through frame** tells you which frames the displayed image
includes. Click **Hold preview** to freeze the image or click a thumbnail to pin
that source. Use **Back to live** to catch up or open the finished result.
**Pause** pauses processing at the next safe boundary.

## Export results

Select a named result under **Results** and open **Export**. The export sheet
shows which result you are delivering and keeps it in view. Enter a filename,
choose a destination, and review the format and effective precision. For a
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
the new image. Retouch workfiles preserve these supported fields with the base.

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

Use **Export all…** to work through the fused images from your retained
results. When you have unsaved work, Pancake asks for confirmation before you
start a new workspace or close a project tab or the workspace. It also asks
before replacing the current source frames from **Recent folders**. Choose
**Keep working**, press Escape, or click outside the dialog to cancel the action.

**Export and continue** delivers the remaining fused images before carrying out
the requested action. If a Retouch project has unsaved edits, **Save and continue**
saves the editable work before exporting those images.

## Inspect result depth and motion

Select a result and use the buttons in the upper-right corner of the viewer.
**Stacked** shows the fused photo. **Depth map** shows predicted relative
depth, with the first focus plane in white and the last in black. For a
natural sense of depth, load the bracket in order from nearest to farthest
focus.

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

Click to select one frame, Shift-click to select a range, or Ctrl-click
(Command-click on macOS) to add or remove individual frames. Shift-click back
toward the anchor to shorten a range. To deselect a block, toggle off one end
and Shift-click the other. Use **Files** to see the full list and remove the
selected frames.

In **Files**, clear a frame’s checkbox to exclude it from the next stack. Check
it again to include it. Select a source to move it earlier or later, or use
**Reverse** to flip the whole focus sweep. This changes the processing order.

**Alignment** defaults to **Auto**. Pancake uses shared detail to choose a
geometric model for each frame. Choose **Off** to stack frames as captured.
Recipes saved with a retired alignment mode open with **Auto** selected.

In the Stack inspector, open **Advanced settings** and choose **Preview
alignment…** under **Alignment details** to inspect a bracket before stacking.
Choose an included photo in the filmstrip or the frame picker. Switch
between **Original** and **With alignment** at the same zoom and turn on
**Show shared crop** when the comparison has usable margins. The details also
show decoded image size and minimum fusion memory for large originals.
With **Alignment Off**, the comparison still previews automatic alignment. For a
completed result, choose **Review alignment** under **Results**, or open its warning and choose
**Compare applied alignment** on the affected frame.

Under **Alignment details**, enter a one-based reference frame number in the
included processing order. You can also enter `auto`, `first`, `middle`, or
`previous`.
To align on a textured part of the subject, enter the region as four percentages
in left, top, right, bottom order, such as `20,20,80,80`. Leave the region
blank to use the whole image. Leave the reference blank to let Pancake choose
an anchor based on shared detail.

In the alignment comparison, enter horizontal and vertical pixel shifts and
choose **Preview shift**. Positive values move the photo right and down. Pan or
zoom in and switch between **Original** and **With alignment** to inspect the
same detail. **Use shift in next stack** sets a shift for one included frame.
Clear **Frame shift** under **Alignment details** to remove it. From a
completed result, **Stack with shift** creates a new variant using that
result's included originals and applied maps. You can repeat the correction
on another frame in the new variant.

Pancake Stacker starts in the graphite theme. In **Preferences**, you can choose the
light theme or enter an accent as a six-digit color such as `#dabb91`. Pancake Stacker
adjusts the displayed shade for contrast and saves your original choice. The
default accent is white.

## Review bracket and stack quality

Open **Quality…** below the viewer after **Preview alignment…** or on a
finished stack. The frame rows show sampled sharpness and isolated brightness
changes within a focus sweep. For a finished Parfait stack with source
attribution, they also show each frame's sampled share of the pixels where it
has the highest blend weight. A frame with a small share can still supply an
important detail.

**Areas to inspect** lists places with weak fine detail, possible movement, or
a local brightness change between nearby frames. Select **Inspect** to highlight and
center an area. The entry names an original worth comparing. From a finished
result, select **Retouch area** to open the same coordinates as a selection,
ready for a repair source or **Rebuild selected area**.

The checks sample visible detail in the common canvas. Flat areas can have
too little evidence to assess, and a flagged area calls for visual review.
A brightness change is measured against the adjacent frames. Exposure fusion
brackets can have intentional differences in brightness.

## Proof a region and compare saved renders

Open **Proof** beside the viewer zoom controls. Select **Draw region** and drag
over the image, or enter the column, row, width, and height in the inspector.
Coordinates start at zero in the untrimmed capture canvas. **Render** processes
the selected rectangle from the currently included originals using their
original pixel spacing. Regional proof uses Parfait with **Slabs** off and
originals of the same upright size. It keeps the surrounding pixels needed by
the focus filter and displays the selected rectangle.

To compare two saved renders in the current project, choose **Saved render A**
and **Saved render B**, then click **Compare**. Use a rectangle inside both
delivered crops. Leave the four fields empty to center a selection in their
shared area. **Show A** and **Show B** keep the same zoom and pan. At **1:1**,
one image pixel occupies one display pixel. Use Fit, zoom, or drag to navigate
the region. **Close proof** or Escape returns to the normal viewer. The proof
limit is 1,048,576 requested pixels.

## Retouch a finished stack

Select a result and click **Retouch**. The edited image and the original stack
open side by side at the same zoom. Hold Space and drag either image to pan.
The **View** menu can show changes or isolate a layer or its mask.

Choose an aligned original or a compatible alternate result under **Repair
source**. It stays beside the edit and supplies the Stack Brush until you
choose another source. To build a foreground source, enter the original frame
range under **Stack selected frames**, choose a method, and click **Build repair
source**. The new source is ready to compare and paint. With a selection,
**Rebuild selected area** applies the chosen frames and method directly as a
layer. **Source options** lets you align a pinned source locally or exclude it
inside a selected area for the next rebuild.

The tool bar puts the brush, clone stamp, healing brush, eraser, restore, and
selection tools above the image. Hover an icon to see its name. The tool bar
shows the active tool's settings. Choose **Use automatic source** when you want
the Stack Brush to suggest an original. To clone or heal, click a clean
sample on the edited image and then paint the repair. **Set sample point** lets
you choose a different spot. Use **Restore original** to paint back part of the
automatic stack. Completed repairs are separate, undoable layers.

Draw a rectangle or lasso around a problem area. To smooth a background, select it, click
**Preview smoother background**, and review the result before applying it.

Use **File → Open project…** or **File → Save project…** to work with editable
projects. **File → Recover edits** opens the latest local checkpoint. Choose
**File → Save portable project…** to include all original frames. To reconnect
a moved file, choose its name under **File → Relink original**. Pancake
verifies the relocated file against its recorded content.

The **Export** sheet names the current Retouch revision and offers the flattened
photo, 16-bit layered TIFF, a patch and mask archive, or a selection or layer
mask when available. Use layered TIFF to hand off named raster layers and masks.
The TAR archive holds floating-point TIFF patches, 16-bit PNG masks, and a
manifest with first-frame placement. For a rendered handoff, composite the
visible patches bottom to top where their masks are nonzero. The patch colors
already account for mask coverage and opacity. Use **Save project** to preserve
editable history after exporting any of these files.

Retouch is available in the browser build with the same editing tools.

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
| A shift, focus breathing, or a small change in viewpoint | Use **Auto** alignment and preview the fit in **Alignment details**. |
| Uneven edges after alignment | Open **Advanced settings** and enable **Crop aligned margins** under **Alignment details** before stacking. |
| Different brightness across a bracket with the same focus | Choose **Exposure fusion** to blend the bracket. |
| A GPU processing error | Open **Preferences**, set **Processing device** to **CPU**, and try again. |

Both methods blend only the pixels each frame covers. Pancake centers frames
with different aspect ratios and preserves their shape. When a single frame
covers a pixel, the stack uses that frame's color. Areas with no source
coverage appear black. Use **Crop aligned margins** under **Alignment details**
to keep the area shared by every frame.

When two **Auto** alignment references disagree, Pancake checks both fits
against the same visible detail in the anchor frame.

If a frame cannot be aligned, Pancake keeps it in the stack at its original
position or a nearby verified placement. Hover over the warning beside the
result for a summary, or select it
to see the affected frames, the references, and what to inspect next. Use
**Alignment details** under **Advanced settings** to change the reference or
request higher precision before stacking again. **Partial coverage** shows how
much of the full canvas each affected frame covers. Choose **Retry this bracket**
to rerun the saved originals and settings after checking the inputs. The prior
result stays available for comparison and export.

## File formats

Pancake Stacker opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays (`.npy`), and supported DNG and Canon CR3 raw files. If your camera files fail to open, export the frames from your raw editor as matching 16-bit TIFFs and use those.

See [Export results](#export-results) for supported deliverables and precision.

### Work at capture resolution

Desktop accepts frames up to 110 megapixels and 32,768 pixels on either
axis. A bracket still needs enough working memory for its selected method,
alignment, and slabs. In **Preview alignment**, the dimensions and memory
estimates can help diagnose a refused job. If your GPU cannot allocate the
original-size image, set **Processing device** in **Preferences** to **CPU**
and run the same bracket. Pancake preserves the capture size, subject to the
alignment crop you choose.

Open a browser handoff with **File → Open project…**. Keep the original
files beside the project in their original relative folders, or choose
**Relink stack sources…** to point Pancake to their location. For
Retouch on large images, save the editable workfile to disk and choose
**Flattened image → 16-bit TIFF** for a full-resolution rendered copy.

## Lightroom Classic on macOS

1. Keep Pancake Stacker in a stable location. For a packaged `Pancake Stacker.app`, use **Applications**. For a local build, you can use the standalone `pancake-gui` executable.
2. Open Pancake Stacker and choose **Preferences → Install Lightroom plug-in**. Restart Lightroom Classic if it was open.
3. Select at least two photos in Lightroom Classic. Right-click the selection and open **Export**. Choose **Pancake Stacker (Originals)** for supported source files or **Pancake Stacker (With Lightroom Edits)** for full-size 16-bit sRGB TIFFs. Both commands are also available under **File → Plug-in Extras**.
4. Stack and export in Pancake. Use Lightroom Classic's **Import** command to bring the result back into your catalog.

If you move Pancake Stacker to a different location, open it there and reinstall the plug-in from **Preferences**. Pancake Stacker removes the temporary TIFFs from **With Lightroom Edits** when the instance that uses them closes.
