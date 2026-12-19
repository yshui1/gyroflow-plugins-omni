# Changelog

## Unreleased

- Added **Translation stabilization**: reduces the shake of the camera's position (footsteps, sway, forward and back bobbing), which motion data can't show. It's measured from the video, and the new checkbox switches it. Ported from the NiYien Gyroflow fork.
  - In Resolve, click **Analyze translation** below the checkbox. It reads the whole clip, whatever part of it is on the timeline, shows its progress (on Windows, with Cancel), and the measurement is saved in the Resolve project with the effect. Gyroflow has to be first in the node tree, as the nodes before it change the picture it measures. On a timeline slower than the clip, or on a retimed clip, some frames can't be read and it says so.
  - Or analyze in the Gyroflow Omni app (Motion data > Translation stabilization > Analyze) and save the project. All the plugins apply it.
- A correction the app measured from the video ("Optical correction") now also applies to projects with an anamorphic lens. The plugins work in the recorded pixels with the lens's stretch at 1x, and the rounding alone made them take it for out of date.
- Auto zoom on clips without rolling shutter correction (global shutter cameras such as the A9 III) now accounts for the IBIS/OIS shift on every point of the frame's edge, not only on the first one.
- OpenFX in Resolve: **Resolve scaling** and **De-squeeze before effect** on Auto now work however Resolve was started. The plugin looked for Resolve's `fuscript` in the working directory, which is Resolve's own folder only when it's started from its shortcut. Started by another app, it wasn't found, and without a word the clip was taken to have square pixels, fitted to the timeline: a 2x clip with its PAR set was stabilized, IBIS roll included, in the wrong proportions. `fuscript` is now found next to Resolve's executable, and the log says when it can't be found or Resolve can't be read.
- OpenFX in Resolve: Auto reads the pixel aspect of all the timeline's clips (up to 200), not only of the one under the playhead.
- OpenFX in Resolve: **De-squeeze before effect** on Yes takes the squeeze from the loaded lens profile while the Input stretch controls are at 1x. Loading a profile sets them to 1x with Scale full frame with crop, so Yes did nothing there.

## 1.2.1

- OpenFX in Resolve: anamorphic clips that Resolve de-squeezes before the effect (a Pixel Aspect Ratio set in Clip Attributes, e.g. 1.5) now work. The plugin used to expect the squeezed clip in Resolve's buffer, so with a PAR set it mapped the lens and gyro onto the wrong pixels. The new **De-squeeze before effect** control (Auto, No, Yes) tells it how the clip arrives. Auto reads the clip's PAR from Resolve (Resolve Studio with external scripting set to Local); Yes uses the Input horizontal and vertical stretch. The stabilization stays in the recorded pixels, where the camera's IBIS shift and roll are a plain move of the sensor, and the de-squeeze is applied last. So IBIS is undone the same way whether Resolve de-squeezes before the effect or a Transform does it after, for any squeeze ratio, horizontal or vertical. The crop guide and the zoom limits with Scale full frame with crop follow the clip's place in the buffer.
- Smoothness now defaults to 12 for newly loaded clips (was 50). A default saved with **Save as default** still wins.

## 1.2.0

- OpenFX: Generic profile handles anamorphic lenses. **Anamorphic squeeze** (None, 1.25x, 1.33x, 1.5x, 1.55x, 1.6x, 1.65x, 1.8x, 2x or Custom) and **Squeeze direction** (Horizontal, or Vertical for a vertical anamorphic lens and Vertiscope) give the lens a focal length that many times shorter across the squeeze, on the recorded sensor's axis, the way a calibrated anamorphic profile does. Lens focal (mm) is the spherical axis's. Picking a squeeze sets Input horizontal/vertical stretch for Resolve scaling, as loading a profile does. The method follows the NiYien Gyroflow fork's lens groups (squeeze ratio plus a squeeze direction separate from the lens).
- The generic lens is now built in Gyroflow Omni's core (`gyroflow_core::generic_lens`, `yshui1/gyroflow-omni` b8f45e23), which the app's No distortion, focal length only lens uses too.

## 1.1.0

- OpenFX in Resolve: added **Resolve scaling** (Auto, Scale entire image to fit, Scale full frame with crop, Stretch frame to all corners). Auto reads the timeline's Mismatched resolution files setting and the clip's own Inspector Scaling through fuscript every few seconds (Resolve Studio with external scripting set to Local), and uses Fit when it can't. With crop, the clip fills Resolve's buffer and reaches past it; the plugin used to take the middle of the buffer for the whole clip there, so the lens and gyro were applied to the wrong pixels. It now maps the whole clip, reads the part inside the buffer, and keeps the auto zoom inside that part (the core's new `source_window`): with the zoom fitted to the whole frame, shake pulled rows Resolve had cropped into view as a band at the edge. This needs Gyroflow Omni's core (`gyroflow-omni` branch `CropSourceRect`), whose kernels read a source rect that reaches outside the input buffer.
- OpenFX: fixed anamorphic clips that, de-squeezed, are still narrower than the timeline (a 1.55x 4992x3328 clip, 2.325:1, in a 5184x2160 timeline). Fitted, Resolve shows all of such a clip, pillarboxed, but the plugin cut its height to the timeline's aspect: thin black bands at the top and bottom and a zoom fitted to the wrong window. The timeline window now follows how Resolve places the clip and stretches it.
- OpenFX: Generic profile reads SIGMA fp II takes' metadata sidecar (the `.JSON` lens profile the camera writes beside each take). While Use generic profile is off, focal length and sensor width come from it when the clip has no per-frame lens data.
- OpenFX: loading a lens profile (Load preset/lens profile, or the lens profile library) sets Input horizontal and vertical stretch from it again, also on an effect copied from another clip, where they used to keep their old values. The stretch follows Resolve scaling: the profile's with Scale entire image to fit (and Stretch frame to all corners), 1.0x with Scale full frame with crop. It's set as the profile loads, so the Inspector shows it, and set again when you change Resolve scaling. Auto reads Resolve's setting at that moment.
- An anamorphic lens profile in your lens_profiles folder now autoloads for Sony clips. Their built-in lens metadata was always used instead, and it knows nothing of the squeeze. A profile whose identifier matches the clip's camera, lens, focal length, size and frame rate, and that has a stretch, now wins over the metadata. Spherical lenses keep using the metadata.
- The plugins now build on Gyroflow Omni's core (`yshui1/gyroflow-omni`, branch `anamorphic-ibis-skew`, which builds on `CropSourceRect`) instead of upstream Gyroflow `eb695f0`: upstream 1.7.1 plus Omni's core changes.

## 1.0.0

- Gyroflow (Omni) now has its own version line, starting at **1.0.0** for the OpenFX, Adobe and frei0r plugins (the OpenFX effect label reads `Gyroflow (Omni) 1.0.0`). Releases are published at `yshui1/gyroflow-plugins-omni`, which is where the Gyroflow (Omni) app installs and checks plugin updates from. The OpenFX descriptor version and identifier `xyz.gyroflow.omni` are unchanged, so saved Resolve projects keep loading.
- OpenFX: added **Generic profile**, an uncalibrated lens built from a focal length. It has a Use generic profile switch (off by default), Lens focal (mm), Sensor width (mm), and typical or set corner distortion. It works on video clips, SIGMA fp CinemaDNG takes and projects. When on, it replaces the clip's lens and any loaded lens profile. While it's off, focal length and sensor width are filled in from the clip's metadata (Sony, SIGMA fp). Checked against a calibrated zoom profile on Sony A9III clips at 17.5–38.7 mm: the focal length is within 1 %. The Rolling Shutter group now starts collapsed.
- Load SIGMA fp CinemaDNG takes with gyro data embedded by fpSup Gyro2 (ported from ijigen/gyroflow-plugins `feature/cdng-makernote`). The plugin reads FSG2 records from each frame's MakerNote (v1 tail block or v2 tag `0x4653`) and Gyroflow Protobuf in IFD0 tag 65000. It also reads per-frame lens data and Vd frame timing. Browse accepts `.dng`. Resolve's `name_[0001-0157].dng` sequence paths resolve to the first frame. Open in Gyroflow hands the app a project with the parsed data.
- Fixed a Resolve project-open crash when OpenFX sends a parameter change before Gyroflow Omni has registered its instance data.
- Accept matching Sigma FP2 CSV gyro logs as synced when they cover the MOV clip and extend up to 300 ms past it. Keep the original gyro timestamps.
- OpenFX in Resolve: rebuild anamorphic framing and zoom from the timeline render after project reopen, even when Resolve renders a thumbnail first. Restore the source dimensions and refresh the crop guide when reusing a cached stabilization.
- Removed the "Disable Gyroflow's stretch" parameter. The plugin always keeps the recorded (squeezed) pixels and the host de-squeezes after the effect, as anamorphic mode already did whether the box was checked or not. Embedded project data no longer carries the `plugin_disable_stretch` flag, and Adobe hosts no longer set it from the media's pixel aspect.
- OpenFX: anamorphic clips are now stabilized to the part of the clip the timeline shows once de-squeezed (the SqueezeBorder region), not the whole de-squeezed frame. The auto zoom fits that window and the stabilized image is drawn into it, so a vertical 1.5x clip in a 2880x3840 timeline is no longer zoomed about 12% more than needed, and raising FOV crops right away. This restores the border-fitted zoom lost when the plugin moved to the upstream core.
- Fixed the zoom limit on 90/270-degree anamorphic footage: the core measured zoom against the recorded horizontal focal length, understating it by fx/fy (about 1.5x on a 1.5x vertical squeeze), so a 130% limit allowed close to 200%. The limit passed to the core is now scaled to the true zoom of the stabilized window, for either squeeze axis, and stays a limit (above the core's 50% "off" threshold). The Sony vertical sample test now sets the video speed, so it checks edges with real stabilization correction.

- Removed the cross-axis stretch disabling change after reported Resolve crashes, restoring the known-good independent controls. Restored the package version to 2.2.7 and kept the library/short name Gyroflow (Omni); only the long effect label includes the version. Future version changes require an explicit request.

- Fixed implicit anamorphic scaling on 90/270-degree footage after disabling stretch: the virtual output aspect now compensates the effective recorded-pixel focal ratio, while the host source/output rectangles retain their squeezed proportions. This shares the corrected geometry with rendering and zoom calculation. Added pixel-proportion regressions for both anamorphic axes at all quarter turns, with lens correction at 0% and 100%, alongside border-sampling tests with Disable stretch both on and off.

- Input vertical stretch now matches the horizontal preset dropdown and optional Custom slider. Effects saved with the slider-only control migrate their value on load, and selecting a preset preserves the custom value. OFX no longer enlarges the recorded source dimensions when Disable Gyroflow's stretch is checked: buffer fitting and zoom bounds use the actual recorded frame, avoiding sampling Resolve's side bars as image content. Added load-path and CPU pixel regressions for vertical/horizontal profiles and rotated buffers.

- Added Input vertical stretch (1x-2x), initialized from the lens profile's `input_vertical_stretch`. Either stretch axis enables anamorphic framing. The source-pixel crop guide now accounts for both axes and quarter-turn video rotation, fitting both width and height to the timeline aspect. Vertical edits are saved with the effect and separated in the stabilization cache.

- Renamed Input Squeeze ratio to Input horizontal stretch. Fresh lens/project loads initialize it from the lens profile's `input_horizontal_stretch`, selecting a preset or Custom within the supported 1x-2x range. Manual edits and saved effect values remain available; parameter IDs and crop-guide rendering behavior are unchanged.

- Lens correction now defaults to 0 for new instances and fresh project/preset loads, ignoring imported correction values and curves. Saved effect settings and subsequent user edits remain available.

- Added a Zooming selector before Integration method with Static zooming and Dynamic zooming (4-second smoothing). Static is the default; imported No zooming settings map to Static. Both modes work with anamorphic framing and participate in recalculation and instance isolation.
- Renamed the effect display name to `Gyroflow (Omni)` in OpenFX, Adobe, frei0r, and Shotcut, and the repository to `gyroflow-plugins-omni`. The OpenFX bundle folder is now `GyroflowOmni.ofx.bundle` on all platforms; the binary is named `GyroflowOmni.ofx` to match the bundle, as required for host discovery. Omni uses the distinct OpenFX identifier `xyz.gyroflow.omni` so it can coexist with the original Gyroflow plugin. Existing effects using `xyz.gyroflow` continue to refer to the original plugin.
- Added Nikon NRAW (`.NEV`) and Nikon R3D NE (`.R3D`) container metadata loading, including NRAW files renamed to `.R3D`, across the shared plugin loader and frei0r.
- Added `.NEV` to the file picker and Nikon metadata handling to footage matching and project rotation lookup. Existing BRAW timing uses the core path unchanged.
- Validated all three supplied Nikon ZR samples: 6060x3410 at 24000/1001 fps, 147/147/15 frames. The current parser extracts no IMU samples, so direct loading alone cannot provide gyro stabilization; RAW image decoding remains the editor's responsibility.
- Merged upstream `gyroflow/gyroflow-plugins` through `8a239ce` (2026-10-29), including core and dependency updates, preset persistence, instance isolation, and rotation fixes.
- Adapted anamorphic source framing to upstream's rotation-aware geometry and public core API. The squeeze border remains a guide; Zooming and FOV control the rendered crop.
- Separate stabilization cache entries by squeeze ratio so anamorphic settings cannot affect an instance using another ratio.

## [2.2.0] - 2026-08-09

### Added

- Added anamorphic input squeeze-ratio controls to the shared plugin parameter model used by the OpenFX and Adobe plugins.
- Added preset ratios from `1.0x` through `2.0x`, plus a custom `1.0x`–`2.0x` slider.
- Added the hidden `SqueezeBorder` metadata parameter, which publishes a centered source-pixel auto-crop guide as JSON.

### Changed

- Anamorphic mode preserves the raw image without applying lens-profile de-squeezing or changing the rendered output.
- Active squeeze ratios use the full source dimensions for the internal fit and avoid zooming in; the published border is a guide for host integrations and does not crop the image by itself.
