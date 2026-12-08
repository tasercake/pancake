# Stack your photos in Pancake Stacker

[Install Pancake Stacker](install.md), then open the desktop app.

## Make a focus stack

1. Shoot the same composition at several focus distances so every part you want sharp is in focus in at least one frame. For a first stack, use a stationary subject, consistent lighting and exposure, and a tripod if you have one.
2. Click **Open files…** and select two or more frames, or choose **File → Open folder…** to load a folder of frames. Start with JPEGs or TIFFs of the same dimensions.
3. In the **Stack** inspector, leave **Parfait** selected and click **Start stack**. The result appears in the viewer when processing finishes.
4. Click **1:1** to check fine detail and **Fit** to see the whole image.
5. Click **Export**. Choose **TIFF** and **16-bit** for a file you can edit further, or **JPEG** for a smaller file to share. Click **Continue…** and choose where to save it.

If you have no stack handy, save both sample frames ([near focus](../../assets/quickstart/focus-near.png) and [far focus](../../assets/quickstart/focus-far.png)) and open them together.

## Watch a stack build

The viewer shows the live composite while the filmstrip marks the source being
processed. **Preview through frame** tells you which frames the displayed image
includes. Click **Hold preview** to freeze the image or click a thumbnail to pin
that source. Use **Back to live** to catch up or open the finished result.
**Pause** pauses processing at the next safe boundary.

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
**Export** saves the fused photo.

For a selected **Parfait** or **Depth map** stack, click **Inspect source**
in the toolbar. Hover over the stack on the left to see the original
frame and corresponding point on the right. Parfait shows the frame with
the largest blend weight and its percentage. Depth map shows the exact
frame selected by fusion. When you stack in slabs, Parfait adds the
contributions of an original that appears in more than one slab.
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

Pancake Stacker starts in the graphite theme. In **Preferences**, you can choose the
light theme or enter an accent as a six-digit color such as `#dabb91`. Pancake Stacker
adjusts the displayed shade for contrast and saves your original choice. The
default accent is white.

## Retouch a finished stack

Select a stack result and click **Retouch**. Click a source thumbnail to bring that
registered frame into the donor view. You can also choose another retained result
made from the same registered captures, import an aligned donor, or generate a
donor from a range such as `2-8,10`.

Choose **Pixels** to replace a region directly or **Detail** to transfer texture.
**Seamless** matches the donor near the repair. For clone and heal, choose
**Set clone anchor**, click the sample, and then paint the destination. Use
**Restore** to bring back the original stack in a painted area. Each completed
stroke can be undone. Open the layer list to revisit a repair's mask, settings,
and opacity.

Hold Space to pan, S to peek at the donor, or B to peek at the original.
Use the bracket keys to change brush size, F to pick a donor at the cursor, and
Escape to cancel a stroke. Shift-drag also pans. The selection appears as an overlay after you draw it. Refine a selection before filling it,
estimating a background repair, or restacking selected frames.

Use **Save project** to keep the editable workfile, or **Recover edits** to open
the most recent local recovery checkpoint. Choose **Export** for a flattened
photo or **Export layered TIFF** to hand off named raster layers and masks.
Saved projects record the original bracket in capture order and verify relocated
files by their content. Select the frame, choose **Relink original**, and select
the capture at its new location. **Save portable project** embeds all decoded
original donors so you can choose any captured frame after moving the project.
Ordinary project saves embed the donors you have already loaded.

**Compare with original** opens synchronized panes at the same zoom and position.
**Export patches and masks** creates a TAR archive with floating-point TIFF patches,
16-bit PNG masks, and a manifest with first-frame placement. For a rendered
handoff, composite the visible patches bottom to top where their masks are nonzero.
The patch colors already account for mask coverage and opacity.

Retouch is available in the browser build with the same editing tools.

## Adjust a stack

**Parfait** combines whole source pixels using focus evidence from nearby detail.
It uses both fine and broad neighborhoods to help preserve texture and reduce
halos. In Advanced settings, **Kernel size** adjusts the size of the focus
neighborhood. **Hybrid** is available in the method list for earlier workflows.

To split a focus stack into groups, open **Advanced settings** and turn on
**Use slabs**. Set **Frames per slab** and the number of frames neighboring
slabs share in **Overlap (frames)**. Overlap must be smaller than the slab
size. Pancake stacks each group in order and fuses the slabs into one image.
Pancake starts with slabbing off.

| If you see… | Try… |
| --- | --- |
| A small shift between frames | Set **Alignment** to **Translation** and stack again. |
| The subject changes size slightly as you refocus | Try **Breathing** alignment. |
| Uneven edges after alignment | Enable **Crop aligned margins** before stacking. |
| Different brightness across a bracket with the same focus | Choose **Exposure fusion** to blend the bracket. |
| A GPU processing error | Open **Preferences**, set **Processing device** to **CPU**, and try again. |

## File formats

Pancake Stacker opens JPEG, PNG, TIFF, BMP, OpenEXR, NumPy arrays (`.npy`), and supported DNG and Canon CR3 raw files. If your camera files fail to open, export the frames from your raw editor as matching 16-bit TIFFs and use those.

The app exports 8- or 16-bit TIFF and PNG, JPEG, and OpenEXR. TIFF export can retain an embedded ICC profile when the profile is identical across all frames.

## Lightroom Classic on macOS

1. Keep Pancake Stacker in a stable location. For a packaged `Pancake Stacker.app`, use **Applications**. For a local build, you can use the standalone `pancake-gui` executable.
2. Open Pancake Stacker and choose **Preferences → Install Lightroom plug-in**. Restart Lightroom Classic if it was open.
3. Select at least two photos in Lightroom Classic. Right-click the selection and open **Export**. Choose **Pancake Stacker (Originals)** for supported source files or **Pancake Stacker (With Lightroom Edits)** for full-size 16-bit sRGB TIFFs. Both commands are also available under **File → Plug-in Extras**.
4. Stack and export in Pancake. Use Lightroom Classic's **Import** command to bring the result back into your catalog.

If you move Pancake Stacker to a different location, open it there and reinstall the plug-in from **Preferences**. Pancake Stacker removes the temporary TIFFs from **With Lightroom Edits** when the instance that uses them closes.
