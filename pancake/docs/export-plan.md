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
   would be lost. **Export and continue** works through the affected results
   and carries the pending action across confirmed writes. Cancel or a failure
   gives the photographer the workspace back. Explicit discard remains
   available. A browser download can be acknowledged by the photographer while
   its receipt continues to say that a download was requested.

## Deliverables and defaults

| Artifact | Availability | Delivery |
| --- | --- | --- |
| Fused image | Every finished focus stack or exposure fusion | TIFF or PNG at 8 or 16 bits, JPEG at 8 bits with quality, and OpenEXR at 32-bit float. Encode the retained pixels at the actual result dimensions and preserve supported color metadata. |
| Relative depth map | A finished result with a depth grid | Grayscale 16-bit PNG in result crop coordinates. White represents the first focus plane. The sheet describes the data as relative focus depth. |
| Wiggle animation | A finished result with a depth grid | A looping APNG using the shared Wiggle scene renderer and the chosen magnitude, speed, and pivot. Show the emitted dimensions and reject work beyond the safe encoding budget. |
| Multiple retained results | Two or more eligible results, or a leave-workspace continuation | Repeat delivery for a named sequence of results with the chosen recipe. Keep the queue and previous successful receipts visible. A grouped folder or archive can reuse this sequence where the host can commit it safely. |

Source and alignment previews remain available in the viewer. A source
inspection overlay describes attribution of the fused pixel. Its future
machine-readable export should define units, crop origin, frame indexing, and
source binding as its own artifact. Extend the same catalog for future retouch
revisions, layers, project files, aligned intermediates, and editor handoffs.
A resumable project and a flattened image have distinct user actions. The
Lightroom Classic handoff currently uses a written image and Lightroom Import.

## Implementation

### Shared encoders and file contract

- Add `pancake::result_export` as the entry point for a typed `Artifact`, with
  `Image { format, depth, quality }`, `Depth`, and `Wiggle { magnitude, speed,
  pivot }`. Resolve a canonical suffix and accepted aliases per artifact. Use
  the typed artifact for both name validation and encoding. Retain the existing
  CLI `--output` suffix contract for callers that supply an image destination.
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
- CLI diagnostic switches reuse the same artifact functions and stage writes
  independently. Existing fused-image command output and exit behavior remain
  compatible. The diagnostic path validates its destination before rendering.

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
- Track successful fused image delivery independently from specialist receipts.
  Store receipts by result and artifact. A specialist export alone does not
  satisfy the leave guard. Record the browser download state separately and
  allow an explicit acknowledgement when a leave action is pending.
- Route result loss, close during export, cancelled file pickers, stale replies,
  and failures through explicit state transitions. A leave action must either
  finish through its original continuation, remain available while advancing
  a batch, or be dismissed with the current workspace intact.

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

## Verification and integration

| Scenario | Required evidence |
| --- | --- |
| TIFF selected with a JPEG name, including aliases and mixed case | Reject mismatch on each platform. Decode a matching TIFF and JPEG to verify bytes and precision. |
| Existing file, concurrent appearance, source alias, and cancelled write | Existing content survives until replacement is authorized. A confirmed no-clobber path cannot replace a newly created file. Browser tests distinguish native picker confirmation and download requests. |
| Same-method results and source, Depth map, and Wiggle views | Sheet and receipt identify the frozen result and requested artifact. Photo, grayscale depth, and APNG frame count, dimensions, and loop are verified from written bytes. |
| Options, failure, and recovery | JPEG and OpenEXR show effective precision. Cancelling options preserves the previous recipe. Denied writes settle to failure and preserve the chosen input. |
| One and several unsaved results | New, Close, and replacement retain the original continuation. Completion advances through the named sequence. Failed and cancelled operations preserve results. A specialist receipt does not clear an unsaved fused image. |
| Native and browser | Focused Rust tests, native GUI software-renderer tests, Chromium worker and accessibility tests, and native system-picker checks on Linux, macOS, and Windows. Use pinned workspace checks before merge. |

Implement the encoder and shared contract first. Build the Slint sheet, native
adapter, browser adapter, and CLI changes in separate worktrees with file
ownership. Shared contracts can merge while dormant. Activate the sheet when
its adapter is connected and keep the existing action available during
integration. Use the protected branch's required review and CI path. The final
combined check verifies the ordinary entry points, parity, and that the old
full-page export path is retired where the sheet ships.
