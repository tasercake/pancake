# Pancake export feature plan

A result becomes available for delivery as soon as processing finishes. Give it
an identity that survives preview changes, describe the exact file before writing
it, and report the actual outcome on that result. Use the same interaction and
encoders in the desktop and browser workspaces. Host adapters handle only the
parts that require a file manager, a system picker, or browser file permissions.

## Photographer workflow

1. Keep the result, sources, and inspection views visible. Give each result a
   distinct method and run label. Show dimensions after crop and enough
   provenance to recognize the result. Keep an earlier completed result
   available while the photographer reviews a source or runs another stack.
2. Offer **Export** in the toolbar, through the keyboard shortcut, and on the
   result row. All three open the same compact sheet for a definite result. The
   sheet identifies the result and artifact, shows the proposed filename and
   destination, and exposes the applicable format options. Closing it restores
   focus and leaves the last committed recipe intact.
3. Suggest an input-derived stem with the method and run number. Start with
   16-bit TIFF for a fused photo and remember the last successful photo recipe.
   Show the actual extension and precision. Offer JPEG quality only for JPEG
   and an integer depth selector only for TIFF and PNG. Identify OpenEXR as
   32-bit float. Keep crop controls with stacking and show the resulting size in
   the export sheet. Show profile handling when it affects delivery.
4. After the host returns a destination, validate the final name against the
   selected format. A mismatch leaves the selected recipe intact and explains
   how to choose a matching name or format. If the name already exists, offer
   **Keep both**, **Replace**, and a way to return to the sheet. Keep both is the
   default. Protect source aliases and recheck publication conditions after
   encoding.
5. Show preparing, writing, cancelled, failed, confirmed saved, and requested
   download as distinct states. Keep the result and draft available after a
   failure. Show the actual path or browser-provided filename on the receipt.
   Expose a reveal action when the host can open a confirmed location. A
   requested download remains distinguishable from a confirmed write.
6. **New**, **Close**, or replacing sources reports how many fused results
   and editable revisions would be lost. Keep the original action pending while
   the photographer saves edits and delivers remaining fused results. Cancel or
   failure gives the photographer the workspace back. Explicit discard remains
   available. A browser download can be acknowledged by the photographer while
   its receipt continues to say that a download was requested.
7. From Retouch, **Export** identifies the open document and revision. It offers
   the edited photo and available interchange files. **Save project** offers an
   editable workfile or a portable copy from the same sheet and says which
   captures it embeds. Keep the dirty flag tied to that revision and its saved
   state so a flattened TIFF cannot dismiss an unsaved edit.

## Deliverables and defaults

| Artifact | Availability | Delivery |
| --- | --- | --- |
| Fused image | Every finished focus stack or exposure fusion | TIFF or PNG at 8 or 16 bits, JPEG at 8 bits with quality, and OpenEXR at 32-bit float. Encode the retained pixels at the actual result dimensions and preserve supported color metadata. |
| Relative depth map | A finished result with a depth grid | Grayscale 16-bit PNG in result crop coordinates. White represents the first focus plane. The sheet describes the data as relative focus depth. |
| Wiggle animation | A finished result with a depth grid | A looping APNG using the shared Wiggle scene renderer and the chosen magnitude, speed, and pivot. Show the emitted dimensions and reject work beyond the safe encoding budget. |
| Source attribution | A finished result with retained per-pixel attribution | A 16-bit RGB data PNG in result crop coordinates, with exact dominant frame indices, Parfait weights when present, and embedded metadata for original-frame registration. |
| Multiple retained results | Two or more retained results, or a leave-workspace continuation | Deliver the fused images in a named sequence. Carry the photo recipe forward and show receipts as files are written. A grouped folder or archive can reuse this sequence where the host can commit it safely. |
| Retouched image | The active Retouch document | The same flat encoders and precision choices, applied to the selected revision. |
| Layered TIFF | The active Retouch document | A 16-bit TIFF with the visible revision's named raster layers and masks for external editors. |
| Patches and masks | The active Retouch document | A TAR with float TIFF patches, 16-bit PNG masks, layer order, and placement in the first-frame canvas. |
| Selection mask | An active area selection | A 16-bit grayscale PNG with placement in the first-frame canvas. |
| Layer mask | The selected repair layer in the chosen revision | A 16-bit grayscale PNG with placement in the first-frame canvas. |
| Editable or portable project | The active Retouch document | A `.pancake` workfile. Editable saves retain history and loaded donors. Fully portable saves embed all original donors and prompt for missing originals before writing. |

Source inspection and alignment previews remain available in the viewer.
Source attribution delivers the exact retained data behind source inspection.
Extend the same catalog for future output types such as rendered alignment
intermediates and direct editor handoffs. The Lightroom Classic handoff
currently uses a written image and Lightroom Import.

## Implementation

### Shared encoders and file contract

- Add `pancake::result_export` as the entry point for a typed `Artifact`, with
  `Image { format, depth, quality }`, `Depth`, and `Wiggle { magnitude, speed,
  pivot }`, and `SourceAttribution`. Resolve a canonical suffix, accepted
  aliases, and media type per artifact. Use the typed artifact for both name
  validation and encoding. Retain the existing CLI `--output` suffix contract
  for callers that supply an image destination.
- Extend the existing same-directory staging writer. Distinguish atomic
  publication that refuses an existing entry from explicit replacement.
  Existing entries, including dangling symlinks, count as collisions. Check
  source identities before staging and at commit. Return the actual committed
  path. Finish the encoding and flush before publishing the file.
- Sample depth from the retained grid directly in crop coordinates with 16-bit
  grayscale output. Avoid quantizing a screenshot. Derive Wiggle frames from
  the renderer and encode frames in order with a defined frame rate and loop.
  Use checked dimensions, a fallible output budget for browser bytes, and
  bounded scratch storage. Check cancellation between animation frames and
  before publication. Progress advances on useful work and never implies a
  completed write.
- Stream source attribution from the retained integer samples. Store the
  zero-based winning frame in red, the normalized 16-bit Parfait weight in
  green, and a validity marker in blue. Add versioned PNG text metadata with
  the crop origin and dimensions, ordered original basenames, per-frame
  transforms, and weight interpretation. A CLI request enables source
  inspection for the run and reports when its method or resource budget cannot
  provide the data.
- CLI diagnostic switches reuse the same artifact functions and stage writes
  independently. Existing fused-image command output and exit behavior remain
  compatible. The diagnostic path validates its destination before rendering.
- Retouch's typed delivery contract reuses its existing revision, TIFF, TAR,
  mask, and project encoders. The same contract supplies the sheet options,
  destination rules, MIME types, and worker dispatch. Complete any capture
  loading for a portable workfile in the project worker. Keep Retouch render
  CLI output compatible and add layer, patch, and project destinations that
  use the selected stored revision.

### Shared sheet and result state

- Keep the Slint workspace mounted. Present a compact Frame Desk export sheet
  over the workspace with sensible keyboard focus and visible action labels.
  Use one local draft, one primary action at a time, and accessible error,
  progress, and receipt text. Remove duplicate output controls from Stack when
  the new sheet is connected. Use result context as the third entry point.
- Share request parsing, artifact choice, name suggestions, result labels,
  recipe validation, and delivery state helpers in `pancake-workspace`. Freeze
  native `Arc<StackResult>` or browser generation identity when the sheet or job
  captures a result. Selection changes cannot redirect an in-flight export.
  Give each artifact a recognizable suggested stem and preserve explicit edits.
  Keep artifact availability independent of the current viewer mode. The
  leave guard requires a fused image.
- Track successful fused image delivery independently from specialist receipts.
  Store receipts by result and artifact. A specialist export alone does not
  satisfy the leave guard. Record the browser download state separately and
  allow an explicit acknowledgement when a leave action is pending. Invalidate
  an older receipt if a confirmed write replaced its file. Use filesystem
  identity on native and file-handle identity in the browser where available.
  Recheck the leave queue after a replacement.
- Route result loss, close during export, cancelled file pickers, stale replies,
  and failures through explicit state transitions. A leave action must either
  finish through its original continuation, remain available while advancing
  a batch, or be dismissed with the current workspace intact.
- Keep a Retouch document and revision bound for the lifetime of its sheet.
  Open existing Retouch Export and Save commands on their corresponding
  artifact in that sheet. Keep name and destination visible before recipe
  details and keep reveal usable while long receipts scroll. Record the
  original project save point only after the writer commits. A download
  acknowledgement applies to that same save point when the photographer
  confirms it. An edited photo, layer, patch archive, or mask receipt leaves
  the dirty workfile protected.

### Desktop and browser adapters

- Desktop uses existing GTK and system panels with a format-aware suggestion.
  Handle collisions and filename mismatch in the sheet. Perform encoding and
  publication off the Slint event loop. Deliver progress and settlement through
  the existing Slint event channel. Restrict reveal to verified written paths.
- Browser puts the selected format and suffixes in the save picker, then
  validates the returned handle name independently. Keep source-handle alias
  protection. Close the writable handle before reporting success and abort
  on a failed write. For browsers with downloads only, ask for the exact
  resolved filename and report a download request. The browser owns download
  collision behavior and the final location. Worker messages carry result ID,
  artifact, recipe, and explicit completion state.
- Remember a successful destination through platform capabilities. Native
  paths can be shown and revealed. The browser can report a filename and reuse
  the picker ID, or show the browser download location as the destination class.
  Update a remembered recipe only on an accepted delivery action. Show an
  explicit failure state beside the retry action.

## Source attribution file

Read the 16-bit RGB samples as unsigned integers. Blue is 65,535 for a valid
sample and zero for a missing sample. Red indexes the zero-based `frames` array
of original basenames. Green divided by 65,535 gives the retained normalized
Parfait weight. The manifest records its encoding as `parfait-normalized-u16`.

Read the JSON in the PNG international text entry `pancake-source-attribution`.
The `schema` field is `pancake-source-attribution-v1`. Add the first two values
of `crop` (`[x, y, width, height]`) to the exported pixel coordinates to recover
the first-frame canvas coordinate. Apply the corresponding `canvas_to_original`
matrix in pixel-center coordinates. The two rows are `[a, b, tx]` and
`[c, d, ty]`, giving `(a*x + b*y + tx, c*x + d*y + ty)` in the original raster.
Use frame indices to distinguish originals with the same basename.

## Audit findings and acceptance criteria

| Priority | Audit finding | Acceptance criteria |
| --- | --- | --- |
| Critical | The filename could claim a different format from the file bytes. | Desktop and browser validate typed filenames, including the name the browser picker returns, against the chosen encoder. Compatible aliases are accepted. The CLI preserves format-by-suffix for photos and validates diagnostic destinations. |
| Critical | The Linux save path could silently replace a file. | Native publication on Linux, macOS, and Windows refuses an occupied target unless the photographer explicitly chooses **Replace**. **Keep both** preserves the existing file. A browser with a save picker uses the system's replacement confirmation. Download naming and conflicts are managed by the browser. |
| High | Export lost result identity and did not offer its diagnostic views as artifacts. | Each entry point binds to a named run and offers its eligible data. The current preview mode never substitutes a screenshot for a retained artifact. |
| High | Format and precision appeared in several places and did not represent effective encoding. | One sheet shows the filename extension, actual precision, applicable JPEG quality, result size, and profile behavior. Stack controls continue to own crop geometry. |
| High | Completion and errors were difficult to distinguish or recover from. | Keep the frozen result and editable draft through cancellation or failure. Confirm a native write only after commit, or a browser write after the handle closes. Label a requested download separately and show the actual name or path on a receipt. |
| High | Saving during New, Close, or source replacement dropped the original action. | Queue the unsaved fused results with the pending action. Continue after all required deliveries. A browser that cannot observe a download can accept an explicit user confirmation. Cancellation and failure keep the workspace available. |

## Verification and integration

| Scenario | Required evidence |
| --- | --- |
| TIFF selected with a JPEG name, including aliases and mixed case | Reject mismatch on each platform. Decode a matching TIFF and JPEG to verify bytes and precision. |
| Existing file, concurrent appearance, source alias, and cancelled write | Existing content survives until replacement is authorized. A confirmed no-clobber path cannot replace a newly created file. Browser tests distinguish native picker confirmation and download requests. |
| Same-method results and source, Depth map, and Wiggle views | Sheet and receipt identify the frozen result and requested artifact. Verify photo precision, grayscale depth, APNG frame count and loop, and source attribution data and geometry from the written bytes. |
| Options, failure, and recovery | JPEG and OpenEXR show effective precision. Cancelling options preserves the previous recipe. Denied writes settle to failure and preserve the chosen input. |
| One and several unsaved results | New, Close, and replacement retain the original continuation. Completion advances through the named sequence. Failed and cancelled operations preserve results. A specialist receipt does not clear an unsaved fused image. |
| Retouch or standalone projects | Export targets the named revision even if there is no stack row. Verify flat and layered TIFF, TAR and masks, and a reopened project. Reject a mismatched suffix for every type. A flattened export keeps unsaved edits protected. A successful project save can advance the pending transition. |
| Native and browser | Focused Rust tests, native GUI software-renderer tests, Chromium worker and accessibility tests, and native system-picker checks on Linux, macOS, and Windows. Use pinned workspace checks before merge. |

Implement the encoder and shared contract first. Build the Slint sheet, native
adapter, browser adapter, and CLI changes in separate worktrees with file
ownership. Shared contracts can merge while dormant. Activate the sheet when
its adapter is connected and keep the existing action available during
integration. Use the protected branch's required review and CI path. The final
combined check verifies the ordinary entry points, parity, and that the old
full-page export path is retired where the sheet ships.
