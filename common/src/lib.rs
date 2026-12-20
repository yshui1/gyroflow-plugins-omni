
use lru::LruCache;
use parking_lot::{ Mutex, RwLock };
use std::cell::Cell;
use std::sync::{ Arc, Weak, atomic::AtomicBool };

pub mod video_metadata;
pub mod inspector_language;
mod cdng;
mod fsg2;
mod lensfit;
mod handoff;
mod manual_lens;
pub mod translation_analysis;
pub use inspector_language::InspectorLanguage;

pub use gyroflow_core::{ StabilizationManager, keyframes::*, stabilization::*, filesystem, gpu::* };
pub use gyroflow_core;

// re-exports
pub use rfd;
pub use parking_lot;
pub use lru;

pub type PluginResult<T> = Result<T, Box<dyn std::error::Error>>;

/// The smoothness a newly loaded video gets (the core's own is 0.5), unless "Save as default" saved one
/// (`default.gyroflow`, see `GyroflowPluginBase::has_default_preset`). The Smoothness slider shows it times 100
pub const DEFAULT_SMOOTHNESS: f64 = 0.12;

#[derive(Debug, Copy, Clone, Hash, PartialEq, PartialOrd, Eq, Ord, serde::Serialize, serde::Deserialize)]
pub enum Params {
    Logo,
    InstanceId,
    ProjectData,
    EmbeddedLensProfile,
    EmbeddedPreset,
    SqueezeBorder,
    ProjectGroup, ProjectGroupEnd,
    LoadCurrent,
    ProjectPath,
    Browse,
    LoadLens,
    OpenGyroflow,
    ReloadProject,
    OpenRecentProject,
    Status,
    AdjustGroup, AdjustGroupEnd,
    Fov,
    Smoothness,
    ZoomLimit,
    LensCorrectionStrength,
    HorizonLockAmount,
    HorizonLockRoll,
    // PositionX,
    // PositionY,
    AdditionalPitch,
    AdditionalYaw,
    InputRotation,
    Rotation,
    VideoSpeed,
    IntegrationMethod,
    SqueezeRatio,
    CustomSqueezeRatio,
    KeyframesGroup, KeyframesGroupEnd,
    UseGyroflowsKeyframes,
    RecalculateKeyframes,
    OutputSizeGroup, OutputSizeGroupEnd,
    OutputWidth,
    OutputHeight,
    OutputSizeToTimeline,
    OutputSizeSwap,
    ToggleOverview,
    DontDrawOutside,
    IncludeProjectData,
    StabilizationSpeedRamp,
    InfoGroup, InfoGroupEnd,
    LoadedProject,
    LoadedPreset,
    LoadedLens,
    CreateCamera,
    Interpolation,
    FusionStartFrame,
    SaveDefault,
    Zooming,
    InputVerticalStretch,
    VerticalSqueezeRatio,
    VerticalStretchControlVersion,
    RollingShutterCompensation,
    RollingShutterReadout,
    LensCamera,
    LensCameraSetting,
    LensFocalLength,
    LensHorizontalSqueeze,
    LensVerticalSqueeze,
    RollingShutterCompensationOnly,
    DistortionAwareBorder,
    Language,
    LensProfileList,
    ResolveScaling,
    HostDesqueeze,
    ManualLensGroup, ManualLensGroupEnd,
    ManualLens,
    ManualFocalLength,
    ManualSensorWidth,
    ManualDistortionAuto,
    ManualDistortion,
    ManualSqueeze,
    ManualCustomSqueeze,
    ManualSqueezeDirection,
    TranslationStabilization,
    AnalyzeTranslation,
    TranslationData,
    ManualLensChoice,
}

/// A legacy or newly loaded OFX instance still needs the clip's readout value.
pub const UNSET_ROLLING_SHUTTER_READOUT: f64 = -1.0;

/// Fixed anamorphic squeeze ratio options (index 10 = custom slider).
pub const ANAMORPHIC_SQUEEZE_OPTIONS: [f64; 10] =
    [1.0, 1.25, 1.3, 4.0 / 3.0, 1.5, 1.6, 1.7, 1.8, 1.85, 2.0];

thread_local! {
    pub static LOG_INITIALIZED: Cell<bool> = Cell::new(false);
}

pub struct GyroflowPluginBase {
    // We should cache managers globally because it's common to have the effect applied to the same clip and cut the clip into multiple pieces
    // We don't want to create a new manager for each piece of the same clip
    // Cache key is specific enough
    pub manager_cache: Mutex<LruCache<String, Arc<StabilizationManager>>>,

    pub context_initialized: bool,
}
impl Default for GyroflowPluginBase {
    fn default() -> Self {
        Self {
            manager_cache: Mutex::new(LruCache::new(std::num::NonZeroUsize::new(8).unwrap())),
            context_initialized: false,
        }
    }
}

impl GyroflowPluginBase {
    /// Marks `data`, a preset or a lens profile loaded with "Load preset/lens profile", as loaded over a project. One loaded
    /// over the video doesn't apply over a project loaded after it: the project made in the app has its settings then
    pub fn mark_loaded_over_project(data: &str) -> String {
        if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(data) {
            if let Some(obj) = json.as_object_mut() {
                obj.insert("plugin_over_project".into(), serde_json::Value::Bool(true));
                if let Ok(s) = serde_json::to_string(&json) {
                    return s;
                }
            }
        }
        data.to_string()
    }
    /// Whether `data`, a preset or a lens profile, was loaded over a project (see `mark_loaded_over_project`)
    pub fn loaded_over_project(data: &str) -> bool {
        serde_json::from_str::<serde_json::Value>(data).ok().and_then(|x| x.get("plugin_over_project")?.as_bool()).unwrap_or_default()
    }

    /// The video file a project was made for, `None` for a preset
    pub fn project_video_file(data: &str) -> Option<String> {
        let json = serde_json::from_str::<serde_json::Value>(data).ok()?;
        json.get("videofile").and_then(|x| x.as_str()).filter(|x| !x.is_empty()).map(|x| x.to_string())
    }

    /// The settings of a project, as the preset the app makes of it by default (see `SettingsSelector.qml` in the app).
    /// The project's video file, motion data, sync points and trim belong to its clip and don't come along
    pub fn project_to_preset(data: &str, name: &str) -> Option<String> {
        let json = serde_json::from_str::<serde_json::Value>(data).ok()?;
        let mut preset = serde_json::Map::new();
        let mut copy = |group: Option<&str>, keys: &[&str]| {
            let (src, dst) = match group {
                Some(group) => (json.get(group), preset.entry(group).or_insert_with(|| serde_json::json!({})).as_object_mut()),
                None => (Some(&json), Some(&mut preset)),
            };
            if let (Some(src), Some(dst)) = (src, dst) {
                for key in keys {
                    if let Some(v) = src.get(*key) {
                        dst.insert(key.to_string(), v.clone());
                    }
                }
            }
        };
        copy(None, &["version", "calibration_data", "light_refraction_coefficient", "keyframes",
                     "background_color", "background_mode", "background_margin", "background_margin_feather"]);
        copy(Some("gyro_source"), &["lpf", "mf", "rotation", "acc_rotation", "gyro_bias", "imu_orientation", "integration_method"]);
        copy(Some("synchronization"), &["initial_offset", "initial_offset_inv", "search_size", "calc_initial_fast", "max_sync_points",
                                        "every_nth_frame", "time_per_syncpoint", "of_method", "offset_method", "pose_method", "auto_sync_points"]);
        copy(Some("stabilization"), &["fov", "method", "smoothing_params", "horizon_lock_amount", "horizon_lock_roll", "horizon_lock_pitch_enabled",
                                      "horizon_lock_pitch", "use_gravity_vectors", "automatic_lock", "turn_threshold", "turn_smoothing_ms", "turn_multiplier",
                                      "tilt_accel_limit", "frame_readout_time", "frame_readout_direction",
                                      "adaptive_zoom_window", "adaptive_zoom_center_offset", "adaptive_zoom_method", "additional_rotation",
                                      "additional_translation", "max_zoom", "max_zoom_iterations", "fixed_zoom", "zoom_limit_whole_clip", "lens_correction_amount",
                                      "output_projection", "video_speed", "video_speed_affects_smoothing", "video_speed_affects_zooming", "video_speed_affects_zooming_limit",
                                      "focal_length_smoothing_enabled", "focal_length_max_zoom_rate", "lens_metadata_delay_frames", "lens_breathing_enabled"]);
        copy(Some("output"), &["output_width", "output_height", "interpolation"]);
        preset.retain(|_, v| !v.as_object().is_some_and(|x| x.is_empty()));
        preset.insert("name".into(), serde_json::Value::String(name.into()));
        serde_json::to_string(&preset).ok()
    }

    /// The footage of the video file `path`, `None` when it can't be read
    pub fn video_footage(path: &str) -> Option<Footage> {
        let url = filesystem::path_to_url(path);
        let mut file = filesystem::open_file(&url, false, false).ok()?;
        let filesize = file.size;
        let md = video_metadata::get_video_metadata(file.get_file(), filesize, &url).ok()?;
        Some(Footage { size: (md.width, md.height), fps: md.fps, duration_ms: md.duration_s * 1000.0 }).filter(Footage::is_known)
    }
    /// The footage the project `data` was made for (a video's data embedded with "Include project data" says it too)
    pub fn project_footage(data: &str) -> Option<Footage> {
        let json = serde_json::from_str::<serde_json::Value>(data).ok()?;
        let info = json.get("video_info")?;
        let num = |key: &str| info.get(key).and_then(|x| x.as_f64());
        Some(Footage { size: (num("width")? as usize, num("height")? as usize), fps: num("fps")?, duration_ms: num("duration_ms")? }).filter(Footage::is_known)
    }

    /// Whether two paths are of the same file, by name when one of them is only a name
    pub fn same_file(a: &str, b: &str) -> bool {
        let normalize = |x: &str| {
            let x = x.trim().replace('\\', "/");
            if cfg!(any(target_os = "windows", target_os = "macos")) { x.to_lowercase() } else { x }
        };
        let (a, b) = (normalize(a), normalize(b));
        if a.contains('/') && b.contains('/') {
            a == b
        } else {
            a.rsplit('/').next() == b.rsplit('/').next()
        }
    }

    pub fn initialize_gpu_context(&mut self) {
        log::info!("GyroflowPluginBase::initialize_gpu_context");
        if !self.context_initialized {
            gyroflow_core::gpu::initialize_contexts();
            self.context_initialized = true;
        }
    }
    pub fn deinitialize_gpu_context(&mut self) {
        log::info!("GyroflowPluginBase::deinitialize_gpu_context");
    }

    pub fn initialize_log(&self, name: &str) {
        LOG_INITIALIZED.with(|x| {
            if !x.get() {
                log_panics::init();

                // #[cfg(target_os = "windows")] { win_dbg_logger::init(); }

                let tmp_log = std::env::temp_dir().join(format!("gyroflow-{name}.log"));

                let log_path = gyroflow_core::settings::data_dir().join(format!("gyroflow-{name}.log"));
                let log_config = [ "mp4parse", "wgpu", "naga", "akaze", "ureq", "rustls", "ofx" ]
                    .into_iter()
                    .fold(simplelog::ConfigBuilder::new(), |mut cfg, x| { cfg.add_filter_ignore_str(x); cfg })
                    .build();

                if let Ok(file_log) = std::fs::File::create(&log_path) {
                    let _ = simplelog::WriteLogger::init(log::LevelFilter::Debug, log_config, file_log);
                    x.set(true);
                } else if let Ok(file_log) = std::fs::File::create(&tmp_log) {
                    let _ = simplelog::WriteLogger::init(log::LevelFilter::Debug, log_config, file_log);
                    x.set(true);
                } else if cfg!(target_os = "linux") {
                    if let Ok(file_log) = std::fs::File::create(&format!("/tmp/gyroflow-{name}.log")) {
                        let _ = simplelog::WriteLogger::init(log::LevelFilter::Debug, log_config, file_log);
                        x.set(true);
                    } else {
                        eprintln!("Failed to create log file: {log_path:?}, {tmp_log:?}, /tmp/gyroflow-ofx.log");
                    }
                }
            }
        });
    }

    pub fn get_center_rect(width: usize, height: usize, org_ratio: f64) -> (usize, usize, usize, usize) {
        // If aspect ratio is different
        let new_ratio = width as f64 / height as f64;
        if (new_ratio - org_ratio).abs() > 0.1 {
            // Get center rect of original aspect ratio
            let rect = if new_ratio > org_ratio {
                ((height as f64 * org_ratio).round() as usize, height)
            } else {
                (width, (width as f64 / org_ratio).round() as usize)
            };
            (
                (width - rect.0) / 2, // x
                (height - rect.1) / 2, // y
                rect.0, // width
                rect.1 // height
            )
        } else {
            (0, 0, width, height)
        }
    }

    /// Whether a "Save as default" preset (`default.gyroflow`) is there, which the core applies to every newly loaded video
    /// (see `StabilizationManager::load_video_file`, which looks in the same two places)
    pub fn has_default_preset() -> bool {
        gyroflow_core::settings::data_dir().join("lens_profiles").join("default.gyroflow").exists()
            || gyroflow_core::lens_profile_database::LensProfileDatabase::get_path().join("default.gyroflow").exists()
    }

    /// A host pixel aspect, `1` where it isn't one (see `GyroflowPluginBaseInstance::host_par`)
    pub fn valid_par(par: f64) -> f64 {
        if par.is_finite() && par > 0.1 && par < 10.0 { par } else { 1.0 }
    }

    /// Resolve the current anamorphic squeeze ratio from the plugin params.
    pub fn get_squeeze(params: &dyn GyroflowPluginParams) -> f64 {
        match params.get_i32(Params::SqueezeRatio) {
            Ok(idx) if idx >= 0 && (idx as usize) < ANAMORPHIC_SQUEEZE_OPTIONS.len() =>
                ANAMORPHIC_SQUEEZE_OPTIONS[idx as usize],
            Ok(10) => params
                .get_f64(Params::CustomSqueezeRatio)
                .unwrap_or(4.0 / 3.0)
                .clamp(1.0, 2.0),
            _ => 1.0,
        }
    }

    /// Initialize the editable control from a newly loaded lens, before the
    /// renderer resets lens stretch to preserve stored-pixel geometry.
    fn set_input_horizontal_stretch(params: &mut dyn GyroflowPluginParams, stretch: f64) -> PluginResult<()> {
        let stretch = if stretch.is_finite() && stretch > 0.0 { stretch.clamp(1.0, 2.0) } else { 1.0 };
        let index = ANAMORPHIC_SQUEEZE_OPTIONS.iter().position(|v| (v - stretch).abs() < 0.000001);
        if index.is_none() {
            params.set_f64(Params::CustomSqueezeRatio, stretch)?;
        }
        params.set_i32(Params::SqueezeRatio, index.unwrap_or(10) as i32)?;
        params.set_enabled(Params::CustomSqueezeRatio, index.is_none())?;
        Ok(())
    }

    fn valid_vertical_stretch(stretch: f64) -> f64 {
        if stretch.is_finite() && stretch > 0.0 { stretch.clamp(1.0, 2.0) } else { 1.0 }
    }

    pub fn get_vertical_stretch(params: &dyn GyroflowPluginParams) -> f64 {
        // Older effects contain only the scalar. Until their first loaded-state
        // refresh migrates it, keep using that value rather than the new 1x default.
        if params.get_string(Params::VerticalStretchControlVersion).unwrap_or_default() == "1" {
            if let Ok(index) = params.get_i32(Params::VerticalSqueezeRatio) {
                if let Some(stretch) = ANAMORPHIC_SQUEEZE_OPTIONS.get(index as usize) {
                    return *stretch;
                }
            }
        }
        Self::valid_vertical_stretch(params.get_f64(Params::InputVerticalStretch).unwrap_or(1.0))
    }

    fn set_input_vertical_stretch(params: &mut dyn GyroflowPluginParams, stretch: f64) -> PluginResult<()> {
        let stretch = Self::valid_vertical_stretch(stretch);
        let index = ANAMORPHIC_SQUEEZE_OPTIONS.iter().position(|v| (v - stretch).abs() < 0.000001);
        if index.is_none() {
            params.set_f64(Params::InputVerticalStretch, stretch)?;
        }
        params.set_i32(Params::VerticalSqueezeRatio, index.unwrap_or(10) as i32)?;
        params.set_string(Params::VerticalStretchControlVersion, "1")?;
        params.set_enabled(Params::InputVerticalStretch, index.is_none())
    }

    /// The custom scalar keeps its original ID. Migrate slider-only 2.2.4
    /// effects once, after the host has restored their saved parameters.
    fn sync_vertical_stretch_control(params: &mut dyn GyroflowPluginParams) -> PluginResult<()> {
        if params.get_string(Params::VerticalStretchControlVersion).unwrap_or_default() != "1" {
            let stretch = Self::get_vertical_stretch(params);
            Self::set_input_vertical_stretch(params, stretch)?;
        }
        params.set_enabled(Params::InputVerticalStretch, params.get_i32(Params::VerticalSqueezeRatio).unwrap_or(0) == 10)
    }

    /// Whether a rotation in degrees is a quarter turn either way, ie. swaps the width and height of the frame
    pub fn is_quarter_turn(rotation: f64) -> bool {
        (rotation.rem_euclid(180.0) - 90.0).abs() < 1.0
    }
    /// `size` turned by `rotation` degrees
    pub fn rotated_size(size: (usize, usize), rotation: f64) -> (usize, usize) {
        if Self::is_quarter_turn(rotation) { (size.1, size.0) } else { size }
    }
    /// The InputRotation of a video file: hosts show the video the right way up, turned by its rotation metadata, and the
    /// input rotation is that turn from the frame Gyroflow stabilizes (the decoded frame, before the metadata is applied)
    pub fn input_rotation_from_metadata(metadata_rotation: i32) -> f64 {
        ((360 - metadata_rotation.rem_euclid(360)) % 360) as f64
    }

    /// Where the clip is in the host's buffers, and how it's turned there.
    ///
    /// `video_size` is the frame Gyroflow stabilizes and `input_rotation` how the host turned it (the InputRotation
    /// parameter). The host fits the turned frame in the input buffer, centered: Resolve's Edit and Color pages hand the
    /// timeline, with the clip letterboxed or pillarboxed in it. The rotation can't be told from the buffer's size there (a
    /// vertical 4K clip in a 4K timeline is a 3840x2160 buffer either way), but with `clip_sized_input` the host hands the
    /// clip at its own size (Resolve's Fusion page, Adobe), so a buffer of the frame's own, unturned shape means the host
    /// didn't turn it, whatever the metadata says.
    ///
    /// With `keep_clip_frame` the stabilized image is drawn where the clip is fitted in the output buffer, at its aspect
    /// (the output size has to be the clip's then, see `GyroflowPluginBaseInstance::output_size_for`), otherwise over the
    /// whole output buffer. Hosts with top-down buffers pass `framebuffer_inverted = false` and get the rotation the kernel
    /// needs for them, which is the other way around (InputRotation is a turn of the image as seen on screen)
    pub fn render_geometry(video_size: (usize, usize), input_rotation: f64, src_size: (usize, usize), out_size: (usize, usize), clip_sized_input: bool, keep_clip_frame: bool, framebuffer_inverted: bool) -> RenderGeometry {
        Self::render_geometry_scaled(video_size, input_rotation, src_size, out_size, clip_sized_input, keep_clip_frame, framebuffer_inverted, HostScaling::Fit)
    }
    /// `render_geometry` for a host that places the clip in its buffers by `scaling`. Fit leaves a clip within 0.1
    /// of the buffer's aspect over all of it (see `get_center_rect`)
    pub fn render_geometry_scaled(video_size: (usize, usize), input_rotation: f64, src_size: (usize, usize), out_size: (usize, usize), clip_sized_input: bool, keep_clip_frame: bool, framebuffer_inverted: bool, scaling: HostScaling) -> RenderGeometry {
        Self::render_geometry_placed(video_size, input_rotation, src_size, out_size, clip_sized_input, keep_clip_frame, framebuffer_inverted, scaling, 1.0)
    }
    /// `render_geometry_scaled` for a host that de-squeezes the clip before the effect by `host_par`, a stretch of its
    /// recorded width (see `GyroflowPluginBaseInstance::host_par`): the clip takes that aspect in the buffers. The rects
    /// map the stabilized frame, in recorded pixels, onto them, so the kernel's last step stretches by the PAR
    pub fn render_geometry_placed(video_size: (usize, usize), input_rotation: f64, src_size: (usize, usize), out_size: (usize, usize), clip_sized_input: bool, keep_clip_frame: bool, framebuffer_inverted: bool, scaling: HostScaling, host_par: f64) -> RenderGeometry {
        let par = Self::valid_par(host_par);
        // The clip as the host places it: its recorded width stretched by the PAR
        let placed = (video_size.0 as f64 * par, video_size.1 as f64);
        let mut input_rotation = input_rotation;
        if clip_sized_input && Self::is_quarter_turn(input_rotation) && (placed.0 - placed.1).abs() > 0.5 && src_size.0 > 0 && src_size.1 > 0 {
            let src = src_size.0 as f64 / src_size.1 as f64;
            if (src / (placed.0 / placed.1) - 1.0).abs() < 0.01 && (src / (placed.1 / placed.0) - 1.0).abs() > 0.01 {
                input_rotation = 0.0;
            }
        }
        let clip_ratio = if Self::is_quarter_turn(input_rotation) { placed.1 / placed.0.max(1e-9) } else { placed.0 / placed.1.max(1e-9) };
        let rect = |w: usize, h: usize| match scaling {
            HostScaling::Fit => { let r = Self::get_center_rect(w, h, clip_ratio); (r.0 as isize, r.1 as isize, r.2, r.3) }
            _ => scaling.clip_rect(w, h, clip_ratio),
        };
        RenderGeometry {
            input_rotation,
            kernel_rotation: if framebuffer_inverted { input_rotation } else { -input_rotation },
            src_rect: rect(src_size.0, src_size.1),
            out_rect: if keep_clip_frame { Some(rect(out_size.0, out_size.1)) } else { None },
        }
    }

    pub fn get_project_path(file_path: &str) -> Option<String> {
        let mut project_path = std::path::Path::new(file_path).with_extension("gyroflow");
        if !project_path.exists() {
            // Find first project path that begins with the file name
            if let Some(parent) = project_path.parent() {
                if let Ok(paths) = std::fs::read_dir(parent) {
                    if let Some(fname) = project_path.with_extension("").file_name().map(|x| x.to_string_lossy().to_string()) {
                        for path in paths {
                            if let Ok(path) = path {
                                let path_fname = path.file_name().to_string_lossy().to_string();
                                if path_fname.starts_with(&fname) && path_fname.ends_with(".gyroflow") {
                                    project_path = path.path();
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        if project_path.exists() {
            Some(project_path.to_string_lossy().to_string())
        } else {
            None
        }
    }

    pub fn get_gyroflow_location() -> Option<String> {
        match gyroflow_core::settings::try_get("exeLocation") {
            Some(serde_json::Value::String(v)) if !v.is_empty() => {
                Some(v)
            },
            _ => {
                if cfg!(target_os = "macos") && std::path::Path::new("/Applications/Gyroflow.app/Contents/MacOS/gyroflow").exists() {
                    Some("/Applications/Gyroflow.app".into())
                } else {
                    None
                }
            }
        }
    }

    pub fn open_gyroflow(project_path: Option<&str>) {
        if cfg!(target_os = "macos") {
            let mut cmd = std::process::Command::new("osascript");
            if let Some(project) = project_path {
                if !project.is_empty() {
                    cmd.args(&["-e", &format!("tell application \"Gyroflow\" to open file \"{}\"", project.replace("/", ":").trim_start_matches(':'))]);
                } else {
                    cmd.args(&["-e", "tell application \"Gyroflow\" to activate"]);
                }
            }
            let _ = cmd.output();
        } else {
            if let Some(v) = Self::get_gyroflow_location() {
                if !v.is_empty() {
                    if let Some(project) = project_path {
                        let result = if !project.is_empty() {
                            if cfg!(target_os = "macos") {
                                std::process::Command::new("open").args(["-a", &v, "--args", "--open", &project]).spawn()
                            } else if cfg!(target_os = "windows") && v.starts_with("shell:") {
                                let mut cmd = std::process::Command::new("cmd.exe");
                                #[cfg(target_os = "windows")]
                                { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); } // CREATE_NO_WINDOW
                                cmd.args(["/c", "start", "", &v, "--open", &project]).spawn()
                            } else {
                                std::process::Command::new(v).args(["--open", &project]).spawn()
                            }
                        } else {
                            if cfg!(target_os = "macos") {
                                std::process::Command::new("open").args(["-a", &v]).spawn()
                            } else if cfg!(target_os = "windows") && v.starts_with("shell:") {
                                let mut cmd = std::process::Command::new("cmd.exe");
                                #[cfg(target_os = "windows")]
                                { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); } // CREATE_NO_WINDOW
                                cmd.args(["/c", "start", "", &v]).spawn()
                            } else {
                                std::process::Command::new(v).spawn()
                            }
                        };
                        if let Err(e) = result {
                            rfd::MessageDialog::new().set_description(format!("Unable to start Gyroflow: {e:?}")).show();
                        }
                    }
                }
            } else {
                rfd::MessageDialog::new().set_description("Unable to find Gyroflow app path. Make sure to run Gyroflow app at least once and that version is at least v1.6.0").show();
            }
        }
    }

    pub fn get_param_definitions() -> [ParameterType; 18] {
        [
            ParameterType::HiddenString { id: "InstanceId" },
            ParameterType::HiddenString { id: "ProjectPath" },
            ParameterType::HiddenString { id: "ProjectData" },
            // What Analyze measured (`translation_analysis`)
            ParameterType::HiddenString { id: "TranslationData" },
            // Who switched the generic profile (`GyroflowPluginBaseInstance::generic_profile_is_automatic`)
            ParameterType::HiddenString { id: "ManualLensChoice" },
            ParameterType::HiddenString { id: "EmbeddedLensProfile" },
            ParameterType::HiddenString { id: "EmbeddedPreset" },
            ParameterType::HiddenString { id: "SqueezeBorder" },
            ParameterType::HiddenString { id: "VerticalStretchControlVersion" },
            ParameterType::Group { id: "ProjectGroup", label: "Gyroflow project", opened: true, parameters: vec![
                ParameterType::Text    { id: "Status",            label: "Status",                   hint: "Status" },
                ParameterType::Button  { id: "LoadCurrent",       label: "Load for current file",    hint: "Try to load project file for current video file, or try to stabilize that video file directly" },
                ParameterType::Button  { id: "Browse",            label: "Browse",                   hint: "Browse for the Gyroflow project file" },
                ParameterType::Button  { id: "LoadLens",          label: "Load preset/lens profile", hint: "Open a lens profile, including a zoom profile, or a preset" },
                ParameterType::Button  { id: "OpenGyroflow",      label: "Open Gyroflow",            hint: "Open project in Gyroflow" },
                ParameterType::Button  { id: "ReloadProject",     label: "Reload project",           hint: "Reload currently loaded project" },
                ParameterType::Button  { id: "OpenRecentProject", label: "Last saved project",       hint: "Load most recently saved project in the Gyroflow app" },
            ] },
            ParameterType::Group { id: "ManualLensGroup", label: "Generic profile", opened: false, parameters: vec![
                ParameterType::Checkbox { id: "ManualLens",           label: "Use generic profile",          hint: "Stabilize with an uncalibrated lens of the focal length below, in place of the clip's lens profile and any profile loaded with Load preset/lens profile. For a lens without a profile, such as one without electronic contacts. Switched on by itself for a clip that has no lens profile but records its focal length, and off when you load a lens profile.", default: false },
                ParameterType::Slider   { id: "ManualFocalLength",    label: "Lens focal (mm)",              hint: "The lens's focal length in mm. Set from the clip's metadata when it has one, unless you switched Use generic profile on yourself.", min: 1.0, max: 1000.0, default: 50.0 },
                ParameterType::Slider   { id: "ManualSensorWidth",    label: "Sensor width (mm)",            hint: "The width of the sensor area the clip records, in mm (36 = full frame, about 23.5 = APS-C / Super 35). The clip's own value is used when it reports one (Sony, SIGMA fp CinemaDNG, SIGMA fp II), and set here unless you switched Use generic profile on yourself.", min: 1.0, max: 100.0, default: 36.0 },
                ParameterType::Checkbox { id: "ManualDistortionAuto", label: "Typical distortion for focal", hint: "The barrel distortion typical of the focal length (from Gyroflow's lens database), for RAW. Off: use Corner distortion, 0 for video the camera already corrected.", default: true },
                ParameterType::Slider   { id: "ManualDistortion",     label: "Corner distortion (%)",        hint: "With Typical distortion off: the frame corner against an ideal lens. Negative = barrel, positive = pincushion, 0 = none.", min: -30.0, max: 10.0, default: 0.0 },
                ParameterType::Select   { id: "ManualSqueeze",        label: "Anamorphic squeeze",           hint: "The squeeze of an anamorphic lens or adapter, None for a spherical lens. Lens focal is then the focal length of the lens's spherical axis. Sets the input stretch for Resolve's scaling.", options: vec!["None (spherical)", "1.25x", "1.33x", "1.5x", "1.55x", "1.6x", "1.65x", "1.8x", "2x", "Custom"], default: "None (spherical)" },
                ParameterType::Slider   { id: "ManualCustomSqueeze",  label: "Custom squeeze",               hint: "The anamorphic squeeze (1.0x - 2.0x), used when Anamorphic squeeze is set to Custom", min: 1.0, max: 2.0, default: 1.3333 },
                ParameterType::Select   { id: "ManualSqueezeDirection", label: "Squeeze direction",          hint: "The axis of the recorded sensor the lens squeezes, before Video rotation. Horizontal: the lens upright on the camera, also with the camera on its side. Vertical: a vertical anamorphic lens, or Vertiscope (the camera turned 90 degrees and the lens turned back on its mount); set Video rotation to turn the frame upright.", options: vec!["Horizontal", "Vertical (Vertiscope)"], default: "Horizontal" },
            ] },
            ParameterType::Group { id: "AdjustGroup", label: "Adjust parameters", opened: true, parameters: vec![
                ParameterType::Slider   { id: "Smoothness",             label: "Smoothness",           hint: "Smoothness",                   min: 1.0,    max: 300.0, default: DEFAULT_SMOOTHNESS * 100.0 },
                ParameterType::Slider   { id: "ZoomLimit",              label: "Zoom limit",           hint: "Zoom limit",                   min: 51.0,   max: 300.0, default: 130.0 },
                ParameterType::Slider   { id: "LensCorrectionStrength", label: "Lens correction",      hint: "Lens correction",              min: 0.0,    max: 100.0, default: 0.0 },
                ParameterType::Slider   { id: "HorizonLockAmount",      label: "Horizon lock",         hint: "Horizon lock amount",          min: 0.0,    max: 100.0, default: 0.0 },
                ParameterType::Slider   { id: "HorizonLockRoll",        label: "Horizon roll",         hint: "Horizon lock roll adjustment", min: -100.0, max: 100.0, default: 0.0 },
                //ParameterType::Slider   { id: "PositionX",              label: "Position offset X",    hint: "Position offset X",            min: -100.0, max: 100.0, default: 0.0 },
                //ParameterType::Slider   { id: "PositionY",              label: "Position offset Y",    hint: "Position offset Y",            min: -100.0, max: 100.0, default: 0.0 },
                ParameterType::Slider   { id: "AdditionalPitch",        label: "Additional pitch",     hint: "Additional pitch rotation",    min: -180.0, max: 180.0, default: 0.0 },
                ParameterType::Slider   { id: "AdditionalYaw",          label: "Additional yaw",       hint: "Additional yaw rotation",      min: -180.0, max: 180.0, default: 0.0 },
                ParameterType::Slider   { id: "Rotation",               label: "Video rotation",       hint: "Video rotation",               min: -360.0, max: 360.0, default: 0.0 },
                ParameterType::Slider   { id: "InputRotation",          label: "Input rotation",       hint: "Input rotation",               min: -360.0, max: 360.0, default: 0.0 },
                ParameterType::Slider   { id: "Fov",                    label: "FOV",                  hint: "FOV",                          min: 0.1,    max: 3.0,   default: 1.0 },
                ParameterType::Slider   { id: "VideoSpeed",             label: "Video speed",          hint: "Use this slider to change video speed or keyframe it, instead of built-in speed changes in the editor", min: 0.0001, max: 1000.0, default: 100.0 },
                ParameterType::Select   { id: "Zooming",                label: "Zooming",              hint: "Static zooming uses one crop for the clip. Dynamic zooming adapts the crop with a 4-second smoothing window.", options: vec!["Static zooming", "Dynamic zooming"], default: "Static zooming" },
                ParameterType::Select   { id: "IntegrationMethod",      label: "Integration method",   hint: "IMU integration method", options: vec!["None", "Complementary", "VQF", "Simple gyro", "Simple gyro + accel", "Mahony", "Madgwick"], default: "VQF" },
                ParameterType::Checkbox { id: "TranslationStabilization", label: "Translation stabilization", hint: "Reduce the shake of the camera's position (footsteps, sway, forward and back bobbing). Click Analyze translation first, or load a project it was analyzed in with the Gyroflow Omni app.", default: false },
                ParameterType::Button   { id: "AnalyzeTranslation",     label: "Analyze translation",  hint: "Measure the shake of the camera's position from the clip, for Translation stabilization. Put this effect first in the node tree: what comes before it changes the picture it measures." },
                ParameterType::Select   { id: "SqueezeRatio",       label: "Input horizontal stretch",       hint: "Initialized from input_horizontal_stretch in the lens profile. Describes the recorded sensor's horizontal axis before video rotation. Used with vertical stretch for anamorphic framing and the crop guide; does not de-squeeze the image.", options: vec!["1.0x (Default)", "1.25x", "1.3x", "1.33x", "1.5x", "1.6x", "1.7x", "1.8x", "1.85x", "2x", "Custom"], default: "1.0x (Default)" },
                ParameterType::Slider   { id: "CustomSqueezeRatio", label: "Custom horizontal stretch", hint: "Custom horizontal stretch (1.0x - 2.0x), used when Input horizontal stretch is set to Custom", min: 1.0, max: 2.0, default: 1.3333 },
                ParameterType::Select   { id: "VerticalSqueezeRatio", label: "Input vertical stretch", hint: "Initialized from input_vertical_stretch in the lens profile. Describes the recorded sensor's vertical axis before video rotation. Used for anamorphic framing and the crop guide; does not de-squeeze the image.", options: vec!["1.0x (Default)", "1.25x", "1.3x", "1.33x", "1.5x", "1.6x", "1.7x", "1.8x", "1.85x", "2x", "Custom"], default: "1.0x (Default)" },
                ParameterType::Slider   { id: "InputVerticalStretch", label: "Custom vertical stretch", hint: "Custom vertical stretch (1.0x - 2.0x), used when Input vertical stretch is set to Custom", min: 1.0, max: 2.0, default: 1.0 },
                ParameterType::Button   { id: "SaveDefault",            label: "Save as default",      hint: "Save the current smoothness, zooming, zoom limit, lens correction, horizon lock, FOV and Inspector language as the defaults for every newly loaded clip (lens_profiles/default.gyroflow)" },
                //ParameterType::Slider   { id: "FusionStartFrame",       label: "Fusion Start Frame",   hint: "Fusion Start Frame (from Project Settings)", min: 0.0, max: 100000.0, default: 0.0 },
            ] },
            ParameterType::Group { id: "KeyframesGroup", label: "Keyframes", opened: false, parameters: vec![
                ParameterType::Checkbox { id: "UseGyroflowsKeyframes", label: "Use Gyroflow's keyframes", hint: "Use internal Gyroflow's keyframes, instead of the editor ones.", default: false },
                ParameterType::Checkbox { id: "StabilizationSpeedRamp",label: "Adjust stabilization to speed", hint: "When you speed ramp the clip, let Gyroflow adjust the stabilization amount to the video speed.", default: true },
                ParameterType::Button   { id: "RecalculateKeyframes",  label: "Recalculate keyframes",         hint: "Recalculate keyframes after adjusting the splines (in Fusion mode)" },
                ParameterType::Button   { id: "CreateCamera",  label: "Create camera", hint: "Create camera layer" },
            ] },
            ParameterType::Group { id: "OutputSizeGroup", label: "Output size", opened: false, parameters: vec![
                ParameterType::Slider   { id: "OutputWidth",    label: "Width",  hint: "Width",  min: 1.0, max: 16384.0, default: 3840.0 },
                ParameterType::Slider   { id: "OutputHeight",   label: "Height", hint: "Height", min: 1.0, max: 16384.0, default: 2160.0 },
                ParameterType::Button   { id: "OutputSizeToTimeline", label: "Fit to timeline", hint: "Set the output size to the timeline dimensions" },
                ParameterType::Button   { id: "OutputSizeSwap",  label: "Swap", hint: "Swap width and height" },
                ParameterType::Select   { id: "Interpolation",   label: "Interpolation", hint: "Scaling interpolation method", options: vec!["Lanczos4", "RobidouxSharp", "Bilinear", "Bicubic", "Robidoux", "Mitchell", "CatmullRom"], default: "Lanczos4" },
            ] },
            ParameterType::Checkbox { id: "ToggleOverview",     label: "Stabilization overview",         hint: "Zooms out the view to see the stabilization results. Disable this before rendering.", default: false },
            ParameterType::Checkbox { id: "DontDrawOutside",    label: "Don't draw outside source clip", hint: "When clip and timeline aspect ratio don't match, draw the final image inside the source clip, instead of drawing outside it.", default: false },
            ParameterType::Checkbox { id: "IncludeProjectData", label: "Embed .gyroflow data in plugin", hint: "If you intend to share the project to someone else, the plugin can embed the Gyroflow project data including gyro data inside the video editor project. This way you don't have to share .gyroflow project files. Enabling this option will make the project bigger.", default: false },
            ParameterType::Group { id: "InfoGroup", label: "Info", opened: true, parameters: vec![
                ParameterType::Text { id: "LoadedProject",      label: "Loaded project",      hint: "Loaded project or video file" },
                ParameterType::Text { id: "LoadedPreset",       label: "Loaded preset",       hint: "Loaded preset" },
                ParameterType::Text { id: "LoadedLens",         label: "Loaded lens profile", hint: "Loaded lens profile" },
            ] },
        ]
    }
}

/// The lens profiles and presets in the Gyroflow lens_profiles folder and its subfolders, as (name shown, path), read once
/// per session. The saved default preset and its backups aren't in it
pub fn lens_profile_library() -> &'static [(String, std::path::PathBuf)] {
    static LIBRARY: std::sync::OnceLock<Vec<(String, std::path::PathBuf)>> = std::sync::OnceLock::new();
    LIBRARY.get_or_init(|| {
        let root = gyroflow_core::settings::data_dir().join("lens_profiles");
        let mut found = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue; };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let ext = path.extension().and_then(|x| x.to_str()).unwrap_or_default().to_ascii_lowercase();
                let is_default = path.file_name().is_some_and(|x| x == "default.gyroflow");
                if (ext == "json" || ext == "gyroflow") && !is_default {
                    let name = path.strip_prefix(&root).unwrap_or(&path).with_extension("").display().to_string().replace('\\', "/");
                    found.push((name, path));
                }
            }
        }
        found.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        found
    })
}

/// See `GyroflowPluginBase::render_geometry`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderGeometry {
    /// How the host turned the clip, in degrees (InputRotation, or 0 when the host evidently didn't turn it)
    pub input_rotation: f64,
    /// The rotation to give the input buffer
    pub kernel_rotation: f64,
    /// Where the clip is in the input buffer. Scaled to fill it (`HostScaling::Crop`), it reaches outside it
    pub src_rect: (isize, isize, usize, usize),
    /// Where the stabilized image goes in the output buffer, `None` for all of it. Like `src_rect`, it can reach outside
    /// it: `GyroflowPluginBaseInstance::timeline_window_rect` gives the part to draw
    pub out_rect: Option<(isize, isize, usize, usize)>,
}

/// How the host fits a clip of another aspect in its buffer (Resolve's "Mismatched resolution files" setting, or the
/// clip's own Scaling). The clip is centered either way
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HostScaling {
    /// Scaled to fit, letterboxed or pillarboxed: the whole clip is in the buffer
    #[default]
    Fit,
    /// Scaled to fill the buffer, the rest is cropped
    Crop,
    /// Stretched to the buffer's aspect
    Stretch,
}
impl HostScaling {
    /// From Resolve's `timelineInputResMismatchBehavior`. Center crop with no resizing isn't one: where the clip
    /// lands depends on its size in canonical pixels, which a render scale doesn't keep
    pub fn from_resolve_setting(setting: &str) -> Option<Self> {
        match setting.trim() {
            "scaleToFit" => Some(Self::Fit),
            "scaleToCrop" => Some(Self::Crop),
            "stretch" => Some(Self::Stretch),
            _ => None,
        }
    }
    /// The clip of `clip_ratio` (width / height) in a `width` x `height` buffer, centered
    pub fn clip_rect(self, width: usize, height: usize, clip_ratio: f64) -> (isize, isize, usize, usize) {
        let (w, h) = (width as f64, height as f64);
        let (rw, rh) = match self {
            Self::Stretch => return (0, 0, width, height),
            Self::Fit  => if w / h > clip_ratio { (h * clip_ratio, h) } else { (w, w / clip_ratio) },
            Self::Crop => if w / h > clip_ratio { (w, w / clip_ratio) } else { (h * clip_ratio, h) },
        };
        let (rw, rh) = (rw.round().max(1.0) as usize, rh.round().max(1.0) as usize);
        ((width as isize - rw as isize) / 2, (height as isize - rh as isize) / 2, rw, rh)
    }
}

pub enum ParameterType {
    HiddenString { id: &'static str },
    TextBox      { id: &'static str, label: &'static str, hint: &'static str },
    Text         { id: &'static str, label: &'static str, hint: &'static str },
    Slider       { id: &'static str, label: &'static str, hint: &'static str, min: f64, max: f64, default: f64 },
    Checkbox     { id: &'static str, label: &'static str, hint: &'static str, default: bool },
    Button       { id: &'static str, label: &'static str, hint: &'static str },
    Group        { id: &'static str, label: &'static str, opened: bool, parameters: Vec<ParameterType> },
    Select       { id: &'static str, label: &'static str, hint: &'static str, options: Vec<&'static str>, default: &'static str },
}

/// What a stabilization depends on of a video: the frames, at their rate. A copy of the file, renamed or moved, or a
/// transcode of it has the same footage, and the same project stabilizes it
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footage {
    pub size: (usize, usize),
    pub fps: f64,
    pub duration_ms: f64,
}
impl Footage {
    fn is_known(&self) -> bool {
        self.size.0 > 0 && self.size.1 > 0 && self.fps > 0.0 && self.duration_ms > 0.0
    }
    /// Whether it's the same footage, as far as the readers of the plugin and the app agree on it: a frame as wide or as
    /// high (either way up, the other side may be scaled by the pixel aspect), the same frame rate, and the same duration
    /// to a few frames (an edit list's)
    pub fn matches(&self, other: &Footage) -> bool {
        let (a, b) = (self.size, other.size);
        let size = a.0 == b.0 || a.1 == b.1 || a.0 == b.1 || a.1 == b.0;
        size && self.same_timing(other)
    }
    /// Whether it's the same footage at any size, as a transcode of it can be: as `matches`, or of the same aspect
    pub fn matches_scaled(&self, other: &Footage) -> bool {
        let aspect = |s: (usize, usize)| s.0 as f64 / s.1.max(1) as f64;
        let (a, b) = (aspect(self.size), aspect(other.size));
        self.matches(other) || (((a / b - 1.0).abs() < 0.01 || (a * b - 1.0).abs() < 0.01) && self.same_timing(other))
    }
    fn same_timing(&self, other: &Footage) -> bool {
        let fps = (self.fps - other.fps).abs() <= self.fps.max(other.fps) * 0.005;
        let frame_ms = 1000.0 / self.fps.max(other.fps);
        let duration = (self.duration_ms - other.duration_ms).abs() <= (frame_ms * 3.0).max(self.duration_ms.max(other.duration_ms) * 0.002);
        fps && duration
    }
}

#[derive(Debug, Clone)]
pub enum TimeType {
    Frame(f64),
    Milliseconds(f64),
    Microseconds(i64),
    FrameOrMicrosecond((Option<f64>, Option<i64>))
}
pub trait GyroflowPluginParams {
    fn set_enabled(&mut self, param: Params, enabled: bool) -> PluginResult<()>;
    fn set_label(&mut self, param: Params, label: &str) -> PluginResult<()>;
    fn set_hint(&mut self, param: Params, hint: &str) -> PluginResult<()>;
    /// The Inspector language this instance shows, the saved default for hosts without a Language parameter
    /// The Language selection, 0 ("Use default") for hosts without a Language parameter
    fn language_selection(&self) -> i32 { 0 }
    /// The Inspector language this instance shows
    fn language(&self) -> InspectorLanguage { InspectorLanguage::resolve(self.language_selection()) }

    fn set_f64(&mut self, param: Params, value: f64) -> PluginResult<()>;
    fn get_f64(&self, param: Params) -> PluginResult<f64>;
    fn get_f64_at_time(&self, param: Params, time: TimeType) -> PluginResult<f64>;
    fn set_bool(&mut self, param: Params, value: bool) -> PluginResult<()>;
    fn get_bool(&self, param: Params) -> PluginResult<bool>;
    fn get_bool_at_time(&self, param: Params, time: TimeType) -> PluginResult<bool>;
    fn set_string(&mut self, param: Params, value: &str) -> PluginResult<()>;
    fn get_string(&self, param: Params) -> PluginResult<String>;
    fn set_i32(&mut self, param: Params, value: i32) -> PluginResult<()>;
    fn get_i32(&self, param: Params) -> PluginResult<i32>;

    fn is_keyframed(&self, param: Params) -> bool;
    fn get_keyframes(&self, param: Params) -> Vec<(TimeType, f64)>;
    fn clear_keyframes(&mut self, param: Params) -> PluginResult<()>;
    fn set_f64_at_time(&mut self, param: Params, time: TimeType, value: f64) -> PluginResult<()>;
}

#[derive(Default, Clone)]
pub struct KeyframableParams {
    pub use_gyroflows_keyframes: bool,
    pub cached_keyframes: KeyframeManager
}
impl KeyframableParams {
    /// What a stabilization reads of them, to tell whether instances agree on it
    fn checksum(&self) -> (bool, u64) {
        let types = GyroflowPluginBaseInstance::KEYFRAMABLE_PARAMS.map(|x| x.0);
        (self.use_gyroflows_keyframes, self.cached_keyframes.get_checksum_for(&types))
    }
}

/// The keyframable parameters each stabilization reads its keyframes from (see `set_keyframe_provider`), by the
/// stabilization's keyframes, which only the stabilization holds. The `Weak` keeps their address from being reused
static KEYFRAME_PROVIDERS: std::sync::LazyLock<Mutex<Vec<(Weak<RwLock<KeyframeManager>>, Arc<RwLock<KeyframableParams>>)>>> = std::sync::LazyLock::new(Default::default);
type SourceCalibration = (Weak<RwLock<gyroflow_core::lens_profile::LensProfile>>, serde_json::Value);
static SOURCE_CALIBRATIONS: std::sync::LazyLock<Mutex<Vec<SourceCalibration>>> = std::sync::LazyLock::new(Default::default);

/// The keyframable parameters `stab` reads its keyframes from, as set up by `set_keyframe_provider`
fn keyframe_provider(stab: &StabilizationManager) -> Option<Arc<RwLock<KeyframableParams>>> {
    let providers = KEYFRAME_PROVIDERS.lock();
    providers.iter().find(|(x, _)| x.strong_count() > 0 && std::ptr::eq(x.as_ptr(), Arc::as_ptr(&stab.keyframes))).map(|x| x.1.clone())
}

/// The Adobe plugin saves what it needs of it with the project in a layout of its own (see `adobe/src/sequence_data.rs`),
/// so fields can be added here freely
pub struct GyroflowPluginBaseInstance {
    pub keyframable_params: Arc<RwLock<KeyframableParams>>,

    pub managers: LruCache<String, Arc<StabilizationManager>>,

    pub reload_values_from_project: bool,
    /// The adjustments (smoothness, FOV...) came with the effect, copied from another clip or applied as a preset, and
    /// the project loaded next mustn't replace them. Only what belongs to the clip is loaded from it then
    pub keep_adjustments: bool,
    /// Preserve the rotation and stretch controls too when keeping adjustments for a different source.
    pub keep_input_adjustments: bool,
    /// A lens profile was loaded with "Load preset/lens profile" or the profile list: its stretch is loaded into the
    /// stretch controls with it, adjustments kept or not (see `lens_stretch_for`)
    pub load_lens_stretch: bool,

    pub original_video_size: (usize, usize),
    pub original_output_size: (usize, usize),
    pub timeline_size: (usize, usize),
    pub num_frames: usize,
    pub fps: f64,
    pub has_motion: bool,
    /// The instance id, and so the stabilization (see `stab_key`), is the instance's alone. Otherwise it may share them
    /// with the instances copied with it (pasted, duplicated, the pieces of a cut clip): the stabilization is set up for
    /// all of them, and the instance mustn't change it for itself. It gets one of its own first (see `detach`)
    pub ever_changed: bool,
    pub cache_keyframes_every_frame: bool,
    pub framebuffer_inverted: bool,
    pub anamorphic_adjust_size: bool,
    /// The host's output buffer has a size of its own, which the plugin can't change (Resolve's Edit and Color pages hand the timeline)
    pub fixed_output_size: bool,
    /// The output buffer's size at the last render, to fit the output size to again when parameters change
    pub last_out_size: (usize, usize),
    /// Effective fx/fy in recorded pixels. A quarter-turn ray projection must
    /// compensate this anisotropy before fitting back into the host's raw frame.
    pub pixel_focal_ratio: f64,
    /// Anamorphic clips are stabilized to the part of the clip the timeline shows once de-squeezed after the effect
    /// (`timeline_window`), drawn into that part of the clip's rect. For hosts that pass the output rect (OpenFX)
    pub crop_to_timeline_window: bool,
    /// How the host places the clip in its buffers, before the effect and, de-squeezing it, after (see `squeeze_region`)
    pub host_scaling: HostScaling,
    /// The pixel aspect the host gives the clip before the effect, as a stretch of its recorded width (`1` when it hands
    /// recorded pixels; Resolve's clip PAR 1.5 is `1.5`, a vertical squeeze is below `1`). The stabilization stays in
    /// recorded pixels, where the camera's IBIS shift and roll are plain moves of the sensor: only the clip's place in the
    /// host's buffers is stretched by it, so the de-squeeze is the last step whether the host does it before or after
    pub host_par: f64,

    pub opencl_disabled: bool,
}
impl Clone for GyroflowPluginBaseInstance {
    fn clone(&self) -> Self {
        Self {
            managers:                       self.managers.clone(),
            original_output_size:           self.original_output_size,
            original_video_size:            self.original_video_size,
            timeline_size:                  self.timeline_size,
            num_frames:                     self.num_frames,
            fps:                            self.fps,
            has_motion:                     self.has_motion,
            reload_values_from_project:     self.reload_values_from_project,
            keep_adjustments:               self.keep_adjustments,
            keep_input_adjustments:         self.keep_input_adjustments,
            load_lens_stretch:              self.load_lens_stretch,
            ever_changed:                   self.ever_changed,
            opencl_disabled:                self.opencl_disabled,
            cache_keyframes_every_frame:    self.cache_keyframes_every_frame,
            framebuffer_inverted:           self.framebuffer_inverted,
            anamorphic_adjust_size:         self.anamorphic_adjust_size,
            fixed_output_size:              self.fixed_output_size,
            last_out_size:                  self.last_out_size,
            pixel_focal_ratio:              self.pixel_focal_ratio,
            crop_to_timeline_window:        self.crop_to_timeline_window,
            host_scaling:                   self.host_scaling,
            host_par:                       self.host_par,
            keyframable_params:             Arc::new(RwLock::new(self.keyframable_params.read().clone())),
        }
    }
}
impl Default for GyroflowPluginBaseInstance {
    fn default() -> Self {
        Self {
            managers:                       LruCache::new(std::num::NonZeroUsize::new(20).unwrap()),
            original_output_size:           (0, 0),
            original_video_size:            (0, 0),
            timeline_size:                  (0, 0),
            num_frames:                     0,
            fps:                            0.0,
            has_motion:                     false,
            reload_values_from_project:     true,
            keep_adjustments:               false,
            keep_input_adjustments:         false,
            load_lens_stretch:              false,
            ever_changed:                   false,
            opencl_disabled:                false,
            cache_keyframes_every_frame:    true,
            framebuffer_inverted:           false,
            anamorphic_adjust_size:         true,
            fixed_output_size:              false,
            last_out_size:                  (0, 0),
            pixel_focal_ratio:              1.0,
            crop_to_timeline_window:        false,
            host_scaling:                   HostScaling::Fit,
            host_par:                       1.0,
            keyframable_params: Arc::new(RwLock::new(KeyframableParams {
                use_gyroflows_keyframes:  false, // TODO param_set.parameter::<Bool>("UseGyroflowsKeyframes")?.get_value()?,
                cached_keyframes:         KeyframeManager::default()
            })),
        }
    }
}

impl GyroflowPluginBaseInstance {
    pub fn update_loaded_state(&mut self, params: &mut dyn GyroflowPluginParams, loaded: bool) {
        let _ = params.set_enabled(Params::Fov, loaded);
        let _ = params.set_enabled(Params::Smoothness, loaded);
        let _ = params.set_enabled(Params::ZoomLimit, loaded);
        let _ = params.set_enabled(Params::LensCorrectionStrength, loaded);
        let _ = params.set_enabled(Params::RollingShutterCompensation, loaded);
        let _ = params.set_enabled(Params::RollingShutterReadout, loaded);
        let _ = params.set_enabled(Params::RollingShutterCompensationOnly, loaded);
        let _ = params.set_enabled(Params::DistortionAwareBorder, loaded);
        // Only for a project that has it measured
        let translation = loaded && self.managers.iter().next().is_some_and(|(_, stab)| Self::has_translation(stab));
        let _ = params.set_enabled(Params::TranslationStabilization, translation);
        let _ = params.set_enabled(Params::AnalyzeTranslation, loaded);
        let _ = params.set_enabled(Params::HorizonLockAmount, loaded);
        let _ = params.set_enabled(Params::HorizonLockRoll, loaded);
        //let _ = params.set_enabled(Params::PositionX, loaded);
        //let _ = params.set_enabled(Params::PositionY, loaded);
        let _ = params.set_enabled(Params::AdditionalPitch, loaded);
        let _ = params.set_enabled(Params::AdditionalYaw, loaded);
        let _ = params.set_enabled(Params::Rotation, loaded);
        let _ = params.set_enabled(Params::VideoSpeed, loaded);
        let _ = params.set_enabled(Params::Zooming, loaded);
        let _ = params.set_enabled(Params::IntegrationMethod, loaded);
        // Squeeze framing controls work regardless of gyro loading; only the
        // custom value is gated on the "Custom" selection.
        let _ = params.set_enabled(Params::CustomSqueezeRatio,
                                   params.get_i32(Params::SqueezeRatio).unwrap_or(0) == 10);
        let _ = params.set_enabled(Params::ManualCustomSqueeze,
                                   params.get_i32(Params::ManualSqueeze).unwrap_or(0) as usize == manual_lens::SQUEEZE_OPTIONS.len());
        if loaded {
            let _ = GyroflowPluginBase::sync_vertical_stretch_control(params);
        } else {
            let _ = params.set_enabled(Params::InputVerticalStretch, params.get_i32(Params::VerticalSqueezeRatio).unwrap_or(0) == 10);
        }
        let _ = params.set_enabled(Params::ToggleOverview, loaded);
        let _ = params.set_enabled(Params::ReloadProject, loaded);
        let _ = params.set_enabled(Params::OutputWidth, loaded);
        let _ = params.set_enabled(Params::OutputHeight, loaded);
        let _ = params.set_enabled(Params::OutputSizeToTimeline, loaded);
        let _ = params.set_enabled(Params::OutputSizeSwap, loaded);
        let language = params.language();
        let _ = params.set_string(Params::Status, language.text(if loaded { "OK" } else { "Project not loaded" }));
        let _ = params.set_label(Params::OpenGyroflow, language.text(if loaded { "Open in Gyroflow" } else { "Open Gyroflow" }));
        self.update_squeeze_border(params);
    }

    /// Whether the host de-squeezes the clip before the effect (`host_par`)
    pub fn host_desqueezes(&self) -> bool {
        (GyroflowPluginBase::valid_par(self.host_par) - 1.0).abs() > 0.001
    }

    /// The pixel aspect of a clip the host de-squeezes by the lens's squeeze: the stretch controls', or the loaded
    /// profile's where they have none - with the clip scaled to fill the timeline, loading one sets them to 1
    /// (`lens_stretch_for`), and the host would be taken not to de-squeeze at all
    pub fn lens_par(params: &dyn GyroflowPluginParams) -> f64 {
        let (horizontal, vertical) = (GyroflowPluginBase::get_squeeze(params), GyroflowPluginBase::get_vertical_stretch(params));
        if (horizontal - 1.0).abs() > 0.001 || (vertical - 1.0).abs() > 0.001 { return horizontal / vertical; }
        Self::profile_stretch(&params.get_string(Params::EmbeddedLensProfile).unwrap_or_default()).map_or(1.0, |(h, v)| h / v)
    }

    /// The stretch of the host's picture after the effect, (x, y): the lens's squeeze from the stretch controls when the
    /// host hands recorded pixels, none when it de-squeezed the clip before the effect already (`host_par`)
    pub fn stretch_after_effect(&self, params: &dyn GyroflowPluginParams) -> (f64, f64) {
        if self.host_desqueezes() { return (1.0, 1.0); }
        (GyroflowPluginBase::get_squeeze(params), GyroflowPluginBase::get_vertical_stretch(params))
    }

    /// Size in recorded pixels of the centered region of the clip the timeline shows once it's de-squeezed, before the
    /// effect (`host_par`) or after it (see `visible_region`): de-squeezed and turned by Rotation, a clip still narrower
    /// than a timeline it's fitted to is shown whole, pillarboxed. `None` without an anamorphic stretch, or before the
    /// clip and timeline sizes are known
    fn squeeze_region(&self, params: &dyn GyroflowPluginParams) -> Option<(f64, f64)> {
        let (squeeze, vertical_stretch) = self.stretch_after_effect(params);
        if squeeze <= 1.001 && vertical_stretch <= 1.001 && !self.host_desqueezes() { return None; }
        let par = GyroflowPluginBase::valid_par(self.host_par);
        let (clip_w, clip_h) = (self.original_video_size.0 as f64, self.original_video_size.1 as f64);
        let (tl_w, tl_h) = (self.timeline_size.0 as f64, self.timeline_size.1 as f64);
        if !(clip_w > 0.0 && clip_h > 0.0 && tl_w > 0.0 && tl_h > 0.0) { return None; }
        // Undo the output quarter turn, then undo the desqueeze. The result is in recorded coordinates, not host buffers
        let rotation = params.get_f64(Params::Rotation).unwrap_or_default();
        let timeline_aspect = if GyroflowPluginBase::is_quarter_turn(rotation) { tl_h / tl_w } else { tl_w / tl_h };
        // Placed by the host at its aspect after the PAR, then in recorded pixels again
        let (region_w, region_h) = Self::visible_region((clip_w * par, clip_h), timeline_aspect, (squeeze, vertical_stretch), self.host_scaling);
        Some((region_w / par, region_h))
    }

    /// What a timeline of `timeline_aspect` (turned to the clip's orientation) shows of a `clip`, in its pixels: the
    /// host places the clip there by `scaling`, then the de-squeeze stretches that picture by `stretch` (x, y) about
    /// its center, cropped to the timeline
    pub fn visible_region(clip: (f64, f64), timeline_aspect: f64, stretch: (f64, f64), scaling: HostScaling) -> (f64, f64) {
        let (clip_w, clip_h) = clip;
        let clip_aspect = clip_w / clip_h;
        // The clip's size in the timeline, in timeline heights
        let (w, h) = match scaling {
            HostScaling::Fit     => { let s = (timeline_aspect / clip_aspect).min(1.0); (clip_aspect * s, s) }
            HostScaling::Crop    => { let s = (timeline_aspect / clip_aspect).max(1.0); (clip_aspect * s, s) }
            HostScaling::Stretch => (timeline_aspect, 1.0),
        };
        let fw = (timeline_aspect / (w * stretch.0)).min(1.0);
        let fh = (1.0 / (h * stretch.1)).min(1.0);
        (clip_w * fw, clip_h * fh)
    }

    /// The timeline window (`squeeze_region`) as fractions of the clip frame's width and height after Rotation, when
    /// the instance stabilizes to it (`crop_to_timeline_window`): the auto zoom only has to keep that part filled, the
    /// rest of the clip is outside the timeline once it's de-squeezed
    pub fn timeline_window(&self, params: &dyn GyroflowPluginParams) -> Option<(f64, f64)> {
        if !self.crop_to_timeline_window { return None; }
        let (region_w, region_h) = self.squeeze_region(params)?;
        let (fw, fh) = (region_w / self.original_video_size.0 as f64, region_h / self.original_video_size.1 as f64);
        let window = if GyroflowPluginBase::is_quarter_turn(params.get_f64(Params::Rotation).unwrap_or_default()) { (fh, fw) } else { (fw, fh) };
        (window.0 < 0.999 || window.1 < 0.999).then_some(window)
    }

    /// The centered part of `rect`, the clip in the output buffer, the stabilized image is drawn into
    /// (`timeline_window`), or all of it
    pub fn timeline_window_rect(&self, params: &dyn GyroflowPluginParams, rect: (isize, isize, usize, usize)) -> (isize, isize, usize, usize) {
        let Some((fw, fh)) = self.timeline_window(params) else { return rect; };
        let (x, y, w, h) = rect;
        let ww = ((w as f64 * fw).round() as usize).clamp(1, w.max(1));
        let wh = ((h as f64 * fh).round() as usize).clamp(1, h.max(1));
        (x + ((w - ww) / 2) as isize, y + ((h - wh) / 2) as isize, ww, wh)
    }

    /// Centered source-pixel crop that de-squeezes and turns to the timeline
    /// aspect. Both stretch axes refer to recorded pixels, before Rotation.
    /// Published as metadata; with `crop_to_timeline_window` the zoom also fits it.
    pub fn update_squeeze_border(&self, params: &mut dyn GyroflowPluginParams) {
        let border = self.squeeze_region(params).map(|(region_w, region_h)| {
            let (clip_w, clip_h) = (self.original_video_size.0 as f64, self.original_video_size.1 as f64);
            serde_json::json!({
                "x": (clip_w - region_w) / 2.0,
                "y": (clip_h - region_h) / 2.0,
                "w": region_w,
                "h": region_h,
                "squeeze": GyroflowPluginBase::get_squeeze(params),
                "vertical_stretch": GyroflowPluginBase::get_vertical_stretch(params),
            })
        });
        let value = border.map(|v| v.to_string()).unwrap_or_default();
        // Idempotent write: update_loaded_state can be reached from the render
        // path (via set_status), so avoid touching the param when unchanged.
        if params.get_string(Params::SqueezeBorder).unwrap_or_default() != value {
            let _ = params.set_string(Params::SqueezeBorder, &value);
        }
    }

    /// The part of the recorded frame in the host's input buffer, as fractions of it (x, y, w, h): with the clip scaled
    /// to fill the buffer, the rest is cropped and the zoom must keep the image inside what's left (the core's
    /// `source_window`). `None` when the buffer holds all of it
    pub fn source_window(&self, params: &dyn GyroflowPluginParams, video_size: (usize, usize), buffer: (usize, usize)) -> Option<(f64, f64, f64, f64)> {
        if self.host_scaling != HostScaling::Crop || !self.fixed_output_size { return None; }
        if video_size.0 == 0 || video_size.1 == 0 || buffer.0 == 0 || buffer.1 == 0 { return None; }
        let input_rotation = params.get_f64(Params::InputRotation).unwrap_or_default();
        let geometry = GyroflowPluginBase::render_geometry_placed(video_size, input_rotation, buffer, buffer, false, false, true, HostScaling::Crop, self.host_par);
        let (x, y, w, h) = geometry.src_rect;
        let (fw, fh) = ((buffer.0 as f64 / w as f64).min(1.0), (buffer.1 as f64 / h as f64).min(1.0));
        if fw >= 0.999 && fh >= 0.999 { return None; }
        let (fx, fy) = ((-x as f64 / w as f64).max(0.0), (-y as f64 / h as f64).max(0.0));
        // In the recorded frame: the buffer holds the clip turned by the input rotation (centered, so a flip doesn't matter)
        Some(if GyroflowPluginBase::is_quarter_turn(geometry.input_rotation) { (fy, fx, fh, fw) } else { (fx, fy, fw, fh) })
    }

    /// Sets how the host places the clip in its buffers (`host_scaling`). A change moves the timeline window, so the
    /// crop guide is published again and the stabilization fitted to it anew
    pub fn set_host_scaling(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, scaling: HostScaling) -> bool {
        if self.host_scaling == scaling { return false; }
        log::info!("Host scaling: {:?} -> {scaling:?}", self.host_scaling);
        self.host_scaling = scaling;
        self.update_squeeze_border(params);
        self.clear_stab(manager_cache);
        true
    }

    /// Sets the pixel aspect the host gives the clip before the effect (`host_par`). Like the scaling, a change moves the
    /// clip in the buffers and the timeline window, so the crop guide is published again and the stabilization fitted anew
    pub fn set_host_par(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, par: f64) -> bool {
        let par = GyroflowPluginBase::valid_par(par);
        if (self.host_par - par).abs() < 1e-4 { return false; }
        log::info!("Host pixel aspect (de-squeeze before the effect): {} -> {par}", self.host_par);
        self.host_par = par;
        self.update_squeeze_border(params);
        self.clear_stab(manager_cache);
        true
    }

    /// Whether the stabilized image is drawn where the clip is, at its aspect (see `GyroflowPluginBase::render_geometry`):
    /// when asked to with "Don't draw outside source clip", and for a vertical clip in a horizontal timeline the plugin
    /// can't resize. Filling the timeline is what a 4:3 clip in a 16:9 timeline or a horizontal clip in a vertical one is
    /// after, but out of a vertical clip in a horizontal timeline it would keep a third of its height, so it stays pillarboxed
    pub fn keep_clip_frame(&self, params: &dyn GyroflowPluginParams, video_size: (usize, usize), input_rotation: f64, out_size: (usize, usize)) -> bool {
        // The stabilized frame is in recorded pixels: a host that de-squeezed the clip needs it drawn where the clip is,
        // at the clip's aspect there, which stretches it by the PAR
        if GyroflowPluginBase::get_squeeze(params) > 1.001 || GyroflowPluginBase::get_vertical_stretch(params) > 1.001 || self.host_desqueezes() {
            return true;
        }
        // Filling the buffer, the clip is all of it: drawn where it is, the image would reach outside it
        if self.host_scaling != HostScaling::Fit {
            return false;
        }
        if params.get_bool(Params::DontDrawOutside).unwrap_or_default() {
            return true;
        }
        let clip = GyroflowPluginBase::rotated_size(video_size, input_rotation);
        self.fixed_output_size && clip.1 > clip.0 && out_size.0 > out_size.1
    }

    /// The output size to stabilize to: the clip's own frame when the image is drawn where the clip is, the host's buffer
    /// when it has a size of its own, and the plugin's output size otherwise
    pub fn output_size_for(&self, params: &dyn GyroflowPluginParams, video_size: (usize, usize), input_rotation: f64, out_size: (usize, usize)) -> (usize, usize) {
        let size = if self.keep_clip_frame(params, video_size, input_rotation, out_size) {
            let (w, h) = GyroflowPluginBase::rotated_size(video_size, input_rotation);
            // Stabilized to the part the timeline shows (see `timeline_window_rect`), so the zoom fits that
            match self.timeline_window(params) {
                Some((fw, fh)) => (((w as f64 * fw).round() as usize).max(1), ((h as f64 * fh).round() as usize).max(1)),
                None => (w, h),
            }
        } else if self.fixed_output_size && out_size.0 > 0 && out_size.1 > 0 {
            out_size
        } else {
            (params.get_f64(Params::OutputWidth).unwrap_or_default() as usize, params.get_f64(Params::OutputHeight).unwrap_or_default() as usize)
        };
        // The core projects with the sensor's (fx, fy) on both sides of the
        // video rotation. At a quarter turn that otherwise introduces fx/fy
        // in one axis and fy/fx in the other, even when stretch is 1. Its
        // virtual output aspect must cancel that ratio squared. The host rect
        // stays at the recorded, rotated aspect: no desqueeze reaches the host.
        if size.0 > 0 && size.1 > 0 && GyroflowPluginBase::is_quarter_turn(params.get_f64(Params::Rotation).unwrap_or_default()) {
            ((size.0 as f64 * self.pixel_focal_ratio.powi(2)).round().max(1.0) as usize, size.1)
        } else {
            size
        }
    }

    fn read_pixel_focal_ratio(stab: &StabilizationManager) -> f64 {
        let compute = ComputeParams::from_manager(stab);
        let (camera, ..) = FrameTransform::get_lens_data_at_timestamp(&compute, 0.0, false);
        let ratio = camera[(0, 0)] / camera[(1, 1)];
        if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
    }

    /// Makes the output size's aspect `size`'s. The size itself doesn't matter, the output is drawn into whatever rect it
    /// gets, but a different aspect would stretch it. Each change of the output size starts the stabilization over, and
    /// hosts render thumbnails through the plugin at sizes of their own (Resolve: 504x284 for the clip, about the
    /// timeline's aspect, and 161x80 for the node, an aspect of its own), so small ones and near misses are let through
    pub fn ensure_output_aspect(stab: &StabilizationManager, size: (usize, usize)) {
        if size.0.max(size.1) < 320 || size.0 == 0 || size.1 == 0 { return; }
        let current = stab.params.read().output_size;
        let aspect = |s: (usize, usize)| s.0 as f64 / s.1.max(1) as f64;
        if current.0 == 0 || current.1 == 0 || (aspect(current) / aspect(size) - 1.0).abs() > 0.01 {
            stab.set_output_size(size.0, size.1);
        }
    }

    /// Applies the Rotation and InputRotation parameters to the stabilization: the video rotation, and the output size,
    /// which is fitted to the video turned by it and, drawn where the clip is, has the clip's aspect
    pub fn apply_rotation(&self, params: &dyn GyroflowPluginParams, stab: &StabilizationManager, out_size: (usize, usize)) {
        if let Ok(rotation) = params.get_f64(Params::Rotation) {
            stab.params.write().video_rotation = rotation;
        }
        let video_size = stab.params.read().size;
        let input_rotation = params.get_f64(Params::InputRotation).unwrap_or_default();
        let (w, h) = self.output_size_for(params, video_size, input_rotation, out_size);
        if w > 0 && h > 0 {
            stab.set_output_size(w, h);
        }
    }

    fn loaded_lens_name(lens: &gyroflow_core::lens_profile::LensProfile) -> String {
        let mut name = lens.get_display_name();
        if let Some((start, end)) = video_metadata::zoom_focal_range(lens) {
            name.push_str(&format!(" ({start}-{end} mm)"));
        }
        name
    }

    /// Applies the lens profile and the preset loaded with "Load preset/lens profile". Over a project, only the ones loaded
    /// over one: one loaded over the video was before the project was made in the app (see
    /// `GyroflowPluginBase::mark_loaded_over_project`)
    fn apply_embedded_presets(params: &dyn GyroflowPluginParams, stab: &StabilizationManager, over_project: bool) {
        let applies = |d: &str| !d.is_empty() && (!over_project || GyroflowPluginBase::loaded_over_project(d));
        if let Ok(d) = params.get_string(Params::EmbeddedLensProfile) {
            if applies(&d) {
                match stab.load_lens_profile(&d) {
                    Ok(()) if params.get_f64(Params::RollingShutterReadout).is_ok() => {
                        let (readout, direction) = {
                            let lens = stab.lens.read();
                            (lens.frame_readout_time, lens.frame_readout_direction)
                        };
                        if let Some(readout) = readout {
                            use gyroflow_core::stabilization_params::ReadoutDirection;
                            let mut stabilization = stab.params.write();
                            stabilization.frame_readout_time = readout.abs();
                            stabilization.frame_readout_direction = direction.unwrap_or(
                                if readout < 0.0 { ReadoutDirection::BottomToTop } else { ReadoutDirection::TopToBottom },
                            );
                        }
                    }
                    Ok(()) => {}
                    Err(e) => {
                        rfd::MessageDialog::new()
                            .set_description(&format!("Failed to load lens profile: {e:?}"))
                            .show();
                    }
                }
            }
        }
        if let Ok(mut d) = params.get_string(Params::EmbeddedPreset)
            && applies(&d)
        {
            // Earlier versions embedded projects whole. One of this clip still loads whole, of another its settings do
            if let Some(video) = GyroflowPluginBase::project_video_file(&d) {
                let url = |x: &str| if x.contains("://") { x.to_owned() } else { filesystem::path_to_url(x) };
                let current_video = stab.input_file.read().url.clone();
                if !filesystem::get_filename(&url(&video)).eq_ignore_ascii_case(&filesystem::get_filename(&current_video)) {
                    d = GyroflowPluginBase::project_to_preset(&d, "Project").unwrap_or_default();
                }
            }
            if !d.is_empty() {
                let mut is_preset = false;
                if let Err(e) = stab.import_gyroflow_data(d.as_bytes(), true, None, |_|(), Arc::new(AtomicBool::new(false)), &mut is_preset, true) {
                    rfd::MessageDialog::new()
                        .set_description(&format!("Failed to load preset: {e:?}"))
                        .show();
                }
            }
        }
        if params.get_f64(Params::RollingShutterReadout).is_ok() {
            let readout = Self::sony_metadata_readout(stab).or_else(|| {
                if over_project { None } else { video_metadata::sidecar_readout(stab) }
            });
            if let Some((time, direction)) = readout {
                // Apply source readout after the lens profile and preset.
                let mut stabilization = stab.params.write();
                stabilization.frame_readout_time = time;
                stabilization.frame_readout_direction = direction;
            }
        }
    }

    fn sony_metadata_readout(stab: &StabilizationManager) -> Option<(f64, gyroflow_core::stabilization_params::ReadoutDirection)> {
        let gyro = stab.gyro.read();
        // A separate motion-only source does not describe the video's sensor readout.
        if !gyro.all_metadata {
            return None;
        }
        let metadata = gyro.file_metadata.read();
        let is_sony = metadata.detected_source.as_deref()
            .and_then(|source| source.split_whitespace().next()) == Some("Sony");
        let time = metadata.frame_readout_time.filter(|time| is_sony && time.is_finite() && *time > 0.0)?;
        Some((time, metadata.frame_readout_direction))
    }

    fn update_lens_info(params: &mut dyn GyroflowPluginParams, stab: &StabilizationManager) -> PluginResult<()> {
        let sidecar = video_metadata::sidecar_metadata(stab);
        let lens = stab.lens.read();
        let field = |key: &str| sidecar[key].as_str().unwrap_or_default().trim();
        let camera = if lens.camera_brand.trim().is_empty() && lens.camera_model.trim().is_empty() {
            [field("camera_brand"), field("camera_model")]
        } else {
            [lens.camera_brand.trim(), lens.camera_model.trim()]
        }
            .into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" | ");
        let focal_length = lens.focal_length.or_else(|| sidecar["focal_length"].as_f64())
            .map_or_else(String::new, |mm| format!("{mm}mm"));
        let squeeze = |value: f64| {
            if value > 0.0 { format!("{value:?}x") } else { String::new() }
        };
        let camera_setting = if lens.camera_setting.trim().is_empty() {
            field("camera_setting").to_owned()
        } else {
            lens.camera_setting.clone()
        };
        let horizontal_squeeze = squeeze(lens.input_horizontal_stretch);
        let vertical_squeeze = squeeze(lens.input_vertical_stretch);
        drop(lens);
        params.set_string(Params::LensCamera, &camera)?;
        params.set_string(Params::LensCameraSetting, &camera_setting)?;
        params.set_string(Params::LensFocalLength, &focal_length)?;
        params.set_string(Params::LensHorizontalSqueeze, &horizontal_squeeze)?;
        params.set_string(Params::LensVerticalSqueeze, &vertical_squeeze)
    }

    fn rolling_shutter_readout(params: &dyn GyroflowPluginParams, source_readout: f64) -> f64 {
        match params.get_bool(Params::RollingShutterCompensation) {
            Ok(false) => 0.0,
            Ok(true) => params.get_f64(Params::RollingShutterReadout).ok()
                .filter(|value| value.is_finite() && *value >= 0.0).unwrap_or(source_readout),
            Err(_) => source_readout,
        }
    }

    fn rolling_shutter_matches(params: &dyn GyroflowPluginParams, stab: &StabilizationManager) -> bool {
        let readout = stab.params.read().frame_readout_time;
        Self::rolling_shutter_readout(params, readout) == readout
    }

    fn update_rolling_shutter(params: &dyn GyroflowPluginParams, stab: &StabilizationManager) {
        let mut stabilization = stab.params.write();
        let readout = Self::rolling_shutter_readout(params, stabilization.frame_readout_time);
        if readout != stabilization.frame_readout_time {
            stabilization.frame_readout_time = readout;
            drop(stabilization);
            stab.refresh_optical_correction();
            // Zoom limiting can have reduced the smoothed motion using the previous readout time.
            stab.invalidate_blocking_smoothing();
        }
    }

    pub fn initialize_instance_id(&mut self, instance_id: &mut String) {
        if instance_id.is_empty() {
            self.ever_changed = true;
            *instance_id = format!("{}", fastrand::u64(..));
        }
    }

    /// Makes `stab` read the keyframable parameters from this instance's cache (see `cache_keyframes`). Only for a
    /// stabilization the instance has to itself, or sets up for the instances that share it (see `ever_changed`)
    pub fn set_keyframe_provider(&self, stab: &StabilizationManager) {
        let kparams = self.keyframable_params.clone();
        {
            let mut providers = KEYFRAME_PROVIDERS.lock();
            providers.retain(|(x, _)| x.strong_count() > 0 && !std::ptr::eq(x.as_ptr(), Arc::as_ptr(&stab.keyframes)));
            providers.push((Arc::downgrade(&stab.keyframes), kparams.clone()));
        }
        stab.keyframes.write().set_custom_provider(move |kf, typ, timestamp_ms| -> Option<f64> {
            let params = kparams.read();
            if params.use_gyroflows_keyframes && kf.is_keyframed_internally(typ) { return None; }
            params.cached_keyframes.value_at_video_timestamp(typ, timestamp_ms)
        });
    }
    /// The parameters whose values over time `cache_keyframes` caches for the stabilization: the keyframe type of each,
    /// and the scale from the parameter's values to Gyroflow's
    pub const KEYFRAMABLE_PARAMS: [(KeyframeType, Params, f64); 10] = [
        (KeyframeType::Fov,                       Params::Fov,                    1.0),
        (KeyframeType::MaxZoom,                   Params::ZoomLimit,              1.0),
        (KeyframeType::SmoothingParamSmoothness,  Params::Smoothness,             100.0),
        (KeyframeType::LensCorrectionStrength,    Params::LensCorrectionStrength, 100.0),
        (KeyframeType::LockHorizonAmount,         Params::HorizonLockAmount,      1.0),
        (KeyframeType::LockHorizonRoll,           Params::HorizonLockRoll,        1.0),
        (KeyframeType::VideoSpeed,                Params::VideoSpeed,             100.0),
        (KeyframeType::VideoRotation,             Params::Rotation,               1.0),
        //(KeyframeType::ZoomingCenterX,            Params::PositionX,              100.0),
        //(KeyframeType::ZoomingCenterY,            Params::PositionY,              100.0),
        (KeyframeType::AdditionalRotationX,       Params::AdditionalYaw,          1.0),
        (KeyframeType::AdditionalRotationY,       Params::AdditionalPitch,        1.0),
    ];
    /// How much the core understates the zoom, which the zoom limit is compared against. The core counts its fov
    /// relative to the output width spanning the source width with the camera matrix's fx. At a quarter turn the
    /// output's width is the recorded height, imaged with fy: with anisotropic pixels (a vertical anamorphic squeeze)
    /// the zoom that just fills the frame then reads as fy/fx of 100%, and a limit in true zoom must be scaled by it
    ///
    /// The core's 100% is the fov `output_width / width`; the true one is where the stabilized window (`timeline_window`,
    /// the whole clip without one) just fills the frame. With the window `fw x fh` of the clip after Rotation and the
    /// virtual output `output_size_for` fitted into the turned clip by `set_output_size`, the ratio of the two is
    /// `max(fw·r², fh) / r` at a quarter turn (r = fx/fy) and `max(fw, fh)` otherwise
    fn zoom_limit_ratio(&self, params: &dyn GyroflowPluginParams) -> f64 {
        let r = if self.pixel_focal_ratio.is_finite() && self.pixel_focal_ratio > 0.0 { self.pixel_focal_ratio } else { 1.0 };
        let (fw, fh) = self.timeline_window(params).unwrap_or((1.0, 1.0));
        let ratio = if GyroflowPluginBase::is_quarter_turn(params.get_f64(Params::Rotation).unwrap_or_default()) { (fw * r * r).max(fh) / r } else { fw.max(fh) };
        if ratio.is_finite() && ratio > 0.0 { ratio } else { 1.0 }
    }

    /// The value the stabilization gets for parameter value `v` of keyframe type `typ`
    fn cached_value(typ: &KeyframeType, v: f64, scale: f64, offset: f64) -> f64 {
        let value = v / scale + offset;
        // The core takes a zoom limit of 50% or less as no limit at all: one the scaling took there stays a limit
        if *typ == KeyframeType::MaxZoom && v > 50.0 { value.max(50.001) } else { value }
    }

    pub fn cache_keyframes(&mut self, params: &dyn GyroflowPluginParams, use_gyroflows_keyframes: bool, num_frames: usize, fps: f64) {
        let mut mgr = KeyframeManager::new();
        // Vertical clips get their quarter-turn rotation both as the input and the video rotation, and come out upside
        // down when the horizon is locked: lock it 180° around in that case
        let horizon_roll_offset = {
            let input_rot = params.get_f64(Params::InputRotation).unwrap_or(0.0).rem_euclid(360.0);
            let video_rot = params.get_f64(Params::Rotation).unwrap_or(0.0).rem_euclid(360.0);
            if GyroflowPluginBase::is_quarter_turn(input_rot) && (video_rot - input_rot).abs() < 1.0 { 180.0 } else { 0.0 }
        };
        let zoom_limit_ratio = self.zoom_limit_ratio(params);
        for (typ, param, scale) in Self::KEYFRAMABLE_PARAMS {
            let offset = if typ == KeyframeType::LockHorizonRoll { horizon_roll_offset } else { 0.0 };
            let scale = if typ == KeyframeType::MaxZoom { scale * zoom_limit_ratio } else { scale };
            if params.is_keyframed(param) {
                log::info!("param: {:?} is keyframed, cache_keyframes_every_frame: {}", param, self.cache_keyframes_every_frame);
                if self.cache_keyframes_every_frame { // Query every frame
                    for t in 0..num_frames {
                        let time = t as f64;
                        let timestamp_us = ((time / fps * 1_000_000.0)).round() as i64;

                        if let Ok(v) = params.get_f64_at_time(param, TimeType::FrameOrMicrosecond((Some(time), Some(timestamp_us)))) {
                            mgr.set(&typ, timestamp_us, Self::cached_value(&typ, v, scale, offset));
                        }
                    }
                } else {
                    // Cache only the keyframes at their timestamps
                    for (t, v) in params.get_keyframes(param) {
                        let timestamp_us = match t {
                            TimeType::FrameOrMicrosecond((Some(f), None)) |
                            TimeType::Frame(f) => ((f / fps * 1_000_000.0)).round() as i64,
                            TimeType::Milliseconds(ms) => (ms * 1_000.0).round() as i64,
                            TimeType::Microseconds(us) => us,
                            TimeType::FrameOrMicrosecond((_,    Some(timestamp_us))) => timestamp_us,
                            TimeType::FrameOrMicrosecond((None, None)) => unreachable!(),
                        };

                        mgr.set(&typ, timestamp_us, Self::cached_value(&typ, v, scale, offset));
                    }
                }
            } else {
                log::info!("param: {:?} NOT keyframed", param);
                if let Ok(v) = params.get_f64(param) {
                    mgr.set(&typ, 0, Self::cached_value(&typ, v, scale, offset));
                }
            }
        }

        let mut kparams = self.keyframable_params.write();
        kparams.use_gyroflows_keyframes = use_gyroflows_keyframes;
        kparams.cached_keyframes = mgr;
    }
    /// Caches the keyframable parameters again after the values of the `changed` ones changed in a way the host didn't
    /// report as an edit (After Effects doesn't for keyframes removed with the stopwatch, moved or eased in the timeline,
    /// or an undo), and recomputes what depends on them. A shared stabilization isn't for these values anymore, the
    /// instance gets one of its own, set up with them
    pub fn keyframable_params_changed(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, changed: &[Params]) -> PluginResult<()> {
        let use_gyroflows_keyframes = params.get_bool(Params::UseGyroflowsKeyframes).unwrap_or_default();
        if self.ever_changed {
            self.cache_keyframes(params, use_gyroflows_keyframes, self.num_frames, self.fps.max(1.0));
        } else {
            self.detach(params, manager_cache)?;
        }
        for param in changed {
            self.recompute_for(params, *param, use_gyroflows_keyframes);
        }
        Ok(())
    }
    /// Recomputes what depends on `param` in the loaded stabilizations, after its value changed (and was cached again,
    /// for a keyframable one)
    fn recompute_for(&self, params: &dyn GyroflowPluginParams, param: Params, use_gyroflows_keyframes: bool) {
        let managers = self.managers.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>();
        for v in &managers {
            match param {
                Params::Zooming => {
                    v.set_adaptive_zoom(Self::zooming_window(params));
                    v.invalidate_blocking_smoothing();
                }
                Params::IntegrationMethod => {
                    if let Ok(im) = params.get_i32(Params::IntegrationMethod) {
                        let mut gyro = v.gyro.write();
                        gyro.integration_method = im as usize;
                        gyro.apply_transforms();
                    }
                    v.invalidate_blocking_smoothing();
                    v.invalidate_blocking_zooming();
                }
                Params::TranslationStabilization => {
                    Self::apply_translation_param(params, v);
                    v.invalidate_blocking_smoothing();
                    v.invalidate_blocking_zooming();
                },
                Params::Smoothness | Params::ZoomLimit | Params::HorizonLockAmount | Params::HorizonLockRoll |
                Params::AdditionalPitch | Params::AdditionalYaw | Params::RecalculateKeyframes => {
                    v.invalidate_blocking_smoothing();
                    v.invalidate_blocking_zooming();
                },
                //Params::PositionX | Params::PositionY |
                Params::LensCorrectionStrength => {
                    v.invalidate_blocking_zooming();
                },
                Params::RollingShutterCompensation | Params::RollingShutterReadout => {
                    Self::update_rolling_shutter(params, v);
                }
                Params::Rotation | Params::InputRotation => {
                    self.apply_rotation(params, v, self.last_out_size);
                    v.invalidate_blocking_zooming();
                },
                _ => { }
            }
            // The readout and the orientations are what a translation is measured with: another's doesn't apply
            if matches!(param, Params::RollingShutterCompensation | Params::RollingShutterReadout | Params::IntegrationMethod) { v.refresh_optical_correction(); }
            v.invalidate_blocking_undistortion();
            match param {
                Params::VideoSpeed | Params::UseGyroflowsKeyframes | Params::RecalculateKeyframes => {
                    let inverse = !(use_gyroflows_keyframes && v.keyframes.read().is_keyframed_internally(&KeyframeType::VideoSpeed));
                    v.params.write().calculate_ramped_timestamps(&v.keyframes.read(), inverse, inverse);
                },
                _ => { }
            }
        }
    }

    /// What de-squeezes the recorded frame (horizontal, vertical), to tell that a lens which doesn't say so is anamorphic: the
    /// stretch controls, as the user set them, or else the pixel aspect the host gives the clip (`host_par`)
    fn lens_squeeze(&self, params: &dyn GyroflowPluginParams) -> (f64, f64) {
        let controls = (GyroflowPluginBase::get_squeeze(params), GyroflowPluginBase::get_vertical_stretch(params));
        if controls.0 > 1.001 || controls.1 > 1.001 { controls } else { (GyroflowPluginBase::valid_par(self.host_par).max(1.0), 1.0) }
    }

    /// `stab_key`, and the pixel aspect the lens is squeezed by, which is the host's and not in the parameters
    fn key(&self, params: &dyn GyroflowPluginParams) -> PluginResult<String> {
        let key = Self::stab_key(params)?;
        Ok(if self.host_desqueezes() { format!("{key}:par{:.4}", self.host_par) } else { key })
    }

    /// The key of the stabilization the instance renders with, in `managers` and the manager cache: of the project, both input
    /// stretch axes, and the instance id.
    /// The instances that share it share the instance id (see `ever_changed`)
    pub fn stab_key(params: &dyn GyroflowPluginParams) -> PluginResult<String> {
        let path = params.get_string(Params::ProjectPath)?;
        let manual_lens = match Self::manual_lens(params, &path) {
            Some(lens) => format!(":manual{}:{:?}:{}:{}:{:?}", lens.focal_mm, lens.corner, lens.sensor_width_mm, lens.squeeze, lens.direction),
            None => String::new(),
        };
        Ok(format!("{}{}:{}:{}:{}{manual_lens}", path, params.get_string(Params::InstanceId)?, GyroflowPluginBase::get_squeeze(params), GyroflowPluginBase::get_vertical_stretch(params), Self::uses_calibrated_source(params)))
    }

    /// Whether the plugin switches the generic profile for the clips it loads (see `switch_generic_profile`): until the user
    /// switches it or changes its settings ("user"), and again once a lens profile is loaded. On without a word of who did
    /// it, it's from before there was one, and the user's
    fn generic_profile_is_automatic(params: &dyn GyroflowPluginParams) -> bool {
        match params.get_string(Params::ManualLensChoice).unwrap_or_default().as_str() {
            "auto" => true,
            "" => !params.get_bool(Params::ManualLens).unwrap_or(false),
            _ => false,
        }
    }
    /// Switches the generic profile, and keeps who did it
    fn set_generic_profile(params: &mut dyn GyroflowPluginParams, on: bool, choice: &str) -> PluginResult<()> {
        if params.get_bool(Params::ManualLens).unwrap_or(false) != on { params.set_bool(Params::ManualLens, on)?; }
        if params.get_string(Params::ManualLensChoice).unwrap_or_default() != choice { params.set_string(Params::ManualLensChoice, choice)?; }
        Ok(())
    }
    /// Fills the generic profile's focal length and sensor width in from the clip just loaded, unless they're the user's.
    /// `automatic`: also switches it, on for a clip that has no lens but says its focal length, off for any other
    fn switch_generic_profile(params: &mut dyn GyroflowPluginParams, stab: &StabilizationManager, automatic: bool) -> PluginResult<()> {
        if !automatic && params.get_bool(Params::ManualLens).unwrap_or(false) { return Ok(()); }
        let (focal_mm, sensor_width_mm) = manual_lens::clip_lens_metadata(stab);
        for (param, value) in [(Params::ManualFocalLength, focal_mm.map(|mm| (mm * 10.0).round() / 10.0)),
                               (Params::ManualSensorWidth, sensor_width_mm.map(|mm| (mm * 100.0).round() / 100.0))] {
            if let Some(value) = value && params.get_f64(param).ok() != Some(value) {
                params.set_f64(param, value)?;
            }
        }
        if automatic {
            let on = manual_lens::is_default_for(stab, focal_mm, sensor_width_mm);
            if on {
                log::info!("No lens profile for the clip, using the generic one: {focal_mm:?} mm, sensor width {sensor_width_mm:?} mm");
            } else {
                log::info!("The generic profile stays off: {}", if manual_lens::has_lens(stab) { "the clip has a lens profile, or the camera's own lens data" } else { "the clip doesn't tell its focal length, or not well enough" });
            }
            Self::set_generic_profile(params, on, if on { "auto" } else { "" })?;
        }
        Ok(())
    }

    /// Switches the generic profile for the video at `path` before it's loaded to render with, which decides the same again:
    /// for a host that only shows what's set outside of a render. Projects and CinemaDNG takes are left to the render
    pub fn preview_generic_profile(params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, path: &str) -> PluginResult<()> {
        if path.is_empty() || path.ends_with(".gyroflow") || cdng::is_dng_path(path) || !Self::generic_profile_is_automatic(params) { return Ok(()); }
        let mut stab = StabilizationManager::default();
        if let Some((_, v)) = manager_cache.lock().iter().find(|(_, v)| v.lens_profile_db.read().loaded) {
            stab.lens_profile_db = v.lens_profile_db.clone();
        }
        let url = filesystem::path_to_url(path);
        let mut file = filesystem::open_file(&url, false, false).map_err(gyroflow_core::GyroflowCoreError::from)?;
        let filesize = file.size;
        video_metadata::load_video_file(&stab, file.get_file(), filesize, &url)?;
        Self::apply_embedded_presets(params, &stab, false);
        Self::switch_generic_profile(params, &stab, true)
    }

    /// The generic profile, when switched on: it replaces the lens of the clip, of its project and the profile loaded with
    /// "Load preset/lens profile"
    fn manual_lens(params: &dyn GyroflowPluginParams, path: &str) -> Option<manual_lens::ManualLens> {
        if path.is_empty() || !params.get_bool(Params::ManualLens).unwrap_or(false) {
            return None;
        }
        let focal_mm = params.get_f64(Params::ManualFocalLength).ok().filter(|mm| mm.is_finite() && *mm > 0.0)?;
        let corner = (!params.get_bool(Params::ManualDistortionAuto).unwrap_or(true))
            .then(|| params.get_f64(Params::ManualDistortion).unwrap_or(0.0) / 100.0);
        let sensor_width_mm = params.get_f64(Params::ManualSensorWidth).ok().filter(|mm| mm.is_finite() && *mm > 0.0).unwrap_or(36.0);
        let (squeeze, direction) = Self::manual_squeeze(params);
        Some(manual_lens::ManualLens { focal_mm, corner, sensor_width_mm, squeeze, direction })
    }

    /// The generic profile's anamorphic squeeze (1 = spherical) and its axis on the recorded sensor
    pub fn manual_squeeze(params: &dyn GyroflowPluginParams) -> (f64, gyroflow_core::generic_lens::SqueezeDirection) {
        let squeeze = match params.get_i32(Params::ManualSqueeze) {
            Ok(index) if index >= 0 && (index as usize) < manual_lens::SQUEEZE_OPTIONS.len() => manual_lens::SQUEEZE_OPTIONS[index as usize],
            Ok(index) if index as usize == manual_lens::SQUEEZE_OPTIONS.len() =>
                params.get_f64(Params::ManualCustomSqueeze).ok().filter(|v| v.is_finite()).map_or(1.0, |v| v.clamp(1.0, 2.0)),
            _ => 1.0,
        };
        let direction = if params.get_i32(Params::ManualSqueezeDirection).unwrap_or(0) == 1 {
            gyroflow_core::generic_lens::SqueezeDirection::Vertical
        } else {
            gyroflow_core::generic_lens::SqueezeDirection::Horizontal
        };
        (squeeze, direction)
    }

    pub fn distortion_aware_border(params: &dyn GyroflowPluginParams) -> bool {
        params.get_bool(Params::DistortionAwareBorder).unwrap_or(true)
    }

    fn uses_calibrated_source(params: &dyn GyroflowPluginParams) -> bool {
        // Compensation-only builds its own rectangular renderer from the calibrated source.
        Self::distortion_aware_border(params) || params.get_bool(Params::RollingShutterCompensationOnly).unwrap_or_default()
    }

    fn use_rectangular_border(stab: &StabilizationManager) {
        let mut lens = stab.lens.write();
        if let Ok(calibration) = lens.get_json_value() {
            Self::remember_calibration(stab, calibration);
        }
        let mut rectangular = gyroflow_core::lens_profile::LensProfile::default();
        rectangular.calib_dimension = lens.calib_dimension.clone();
        rectangular.fisheye_params.camera_matrix = lens.fisheye_params.camera_matrix.clone();
        // Four explicit zeros select the pinhole path and block per-frame distortion coefficients.
        rectangular.fisheye_params.distortion_coeffs = vec![0.0; 4];
        rectangular.focal_length = lens.focal_length;
        *lens = rectangular;
    }

    fn remember_calibration(stab: &StabilizationManager, calibration: serde_json::Value) {
        let mut calibrations = SOURCE_CALIBRATIONS.lock();
        calibrations.retain(|(owner, _)| owner.strong_count() > 0);
        calibrations.push((Arc::downgrade(&stab.lens), calibration));
    }

    fn source_calibration(stab: &StabilizationManager) -> Option<serde_json::Value> {
        SOURCE_CALIBRATIONS.lock().iter()
            .find(|(owner, _)| std::ptr::eq(owner.as_ptr(), Arc::as_ptr(&stab.lens)))
            .map(|(_, calibration)| calibration.clone())
    }

    fn export_embedded_project(stab: &StabilizationManager) -> PluginResult<String> {
        let data = stab.export_gyroflow_data(gyroflow_core::GyroflowProjectType::WithGyroData, "{}", None)?;
        let Some(calibration) = Self::source_calibration(stab) else { return Ok(data); };
        let mut project: serde_json::Value = serde_json::from_str(&data)?;
        project["calibration_data"] = calibration;
        Ok(serde_json::to_string(&project)?)
    }

    /// The analysis is over: what it measured is in the stabilization and kept in the host's project, or `Err` has why not
    pub fn translation_analysis_finished(&mut self, params: &mut dyn GyroflowPluginParams, result: Result<String, String>) -> PluginResult<()> {
        let language = params.language();
        match result {
            Ok(data) => {
                params.set_enabled(Params::TranslationStabilization, true)?;
                params.set_bool(Params::TranslationStabilization, true)?;
                params.set_string(Params::Status, language.text("OK"))?;
                params.set_string(Params::TranslationData, &data)?;
                let keyframes = params.get_bool(Params::UseGyroflowsKeyframes).unwrap_or_default();
                self.recompute_for(params, Params::TranslationStabilization, keyframes);
            }
            Err(e) if e == "Cancelled" => { }
            Err(e) => {
                log::warn!("Translation analysis: {e}");
                rfd::MessageDialog::new().set_title("Gyroflow (Omni)").set_description(format!("{}: {}", language.text("Analysis failed"), language.text(&e))).show();
            }
        }
        Ok(())
    }

    /// Whether an edit of `param` changes what the instance sets up its stabilization with (see `configure`), which it
    /// may only do to one of its own
    pub fn changes_stabilization(param: Params) -> bool {
        matches!(param,
            Params::Fov | Params::Smoothness | Params::ZoomLimit | Params::LensCorrectionStrength |
            Params::HorizonLockAmount | Params::HorizonLockRoll | Params::AdditionalPitch | Params::AdditionalYaw |
            Params::Rotation | Params::InputRotation | Params::VideoSpeed | Params::Zooming | Params::IntegrationMethod |
            Params::RollingShutterCompensation | Params::RollingShutterReadout |
            Params::UseGyroflowsKeyframes | Params::RecalculateKeyframes |
            Params::OutputWidth | Params::OutputHeight | Params::OutputSizeSwap | Params::OutputSizeToTimeline |
            Params::ToggleOverview | Params::DontDrawOutside | Params::Interpolation |
            Params::TranslationStabilization | Params::AnalyzeTranslation)
    }

    /// Whether the loaded project has a measurement for Translation stabilization
    fn has_translation(stab: &StabilizationManager) -> bool {
        stab.gyro.read().optical_translation.is_some()
    }
    /// Switches it as the parameter has it
    fn apply_translation_param(params: &dyn GyroflowPluginParams, stab: &StabilizationManager) {
        // Without a measurement there's nothing to switch, and the project's own setting stays for the app
        if Self::has_translation(stab) && let Ok(v) = params.get_bool(Params::TranslationStabilization) { stab.set_optical_translation_enabled(v); }
    }

    fn zooming_window(params: &dyn GyroflowPluginParams) -> f64 {
        if params.get_i32(Params::Zooming).unwrap_or_default() == 1 { 4.0 } else { -1.0 }
    }

    fn interpolation(params: &dyn GyroflowPluginParams) -> gyroflow_core::stabilization::Interpolation {
        match params.get_i32(Params::Interpolation) {
            Ok(1) => gyroflow_core::stabilization::Interpolation::RobidouxSharp,
            Ok(2) => gyroflow_core::stabilization::Interpolation::Bilinear,
            Ok(3) => gyroflow_core::stabilization::Interpolation::Bicubic,
            Ok(4) => gyroflow_core::stabilization::Interpolation::Robidoux,
            Ok(5) => gyroflow_core::stabilization::Interpolation::Mitchell,
            Ok(6) => gyroflow_core::stabilization::Interpolation::CatmullRom,
            _     => gyroflow_core::stabilization::Interpolation::Lanczos4,
        }
    }
    /// Sets up the renderer of a new stabilization, loaded or forked
    fn setup_renderer(params: &dyn GyroflowPluginParams, stab: &StabilizationManager) {
        let mut stab = stab.stabilization.write();
        stab.share_wgpu_instances = true;
        stab.interpolation = Self::interpolation(params);
        log::info!("Interpolation: {:?}", stab.interpolation);
    }

    /// Sets up `stab` for the instance with what it applies of its parameters: the overview, the output size and the
    /// rotation, zooming, the keyframable parameters and the integration method. For a stabilization loaded or forked for it, or
    /// one of its own it set up for values it doesn't have anymore (restored from before an undo or a revert).
    /// `recompute` computes the stabilization right away, otherwise its first render does
    fn configure(&mut self, params: &mut dyn GyroflowPluginParams, stab: &StabilizationManager, out_size: (usize, usize), recompute: bool) -> PluginResult<()> {
        {
            let gf_params = stab.params.read();
            self.num_frames = gf_params.frame_count;
            self.fps = gf_params.fps;
        }
        Self::update_rolling_shutter(params, stab);
        // Preserve stored-pixel geometry and the full source framing in anamorphic mode.
        // Use the public core API: upstream has no plugin-specific squeeze_ratio field.
        // The same rays, so what the app measured from the video still applies.
        stab.restate_lens(|stab| {
            stab.set_input_horizontal_stretch(1.0);
            stab.set_input_vertical_stretch(1.0);
        });
        self.pixel_focal_ratio = Self::read_pixel_focal_ratio(stab);
        stab.set_adaptive_zoom(Self::zooming_window(params));
        stab.set_fov_overview(params.get_bool(Params::ToggleOverview)?);
        stab.params.write().framebuffer_inverted = self.framebuffer_inverted;

        stab.init_size();
        // The video rotation from the parameter, which the host restores with the project, and the output size fitted to
        // it, for the output buffer of the last render that wasn't a thumbnail
        self.apply_rotation(params, stab, if self.last_out_size != (0, 0) { self.last_out_size } else { out_size });
        // The timeline's size, not a thumbnail's: the input buffer of the renders that count
        let buffer = if self.timeline_size != (0, 0) { self.timeline_size } else if self.last_out_size != (0, 0) { self.last_out_size } else { out_size };
        let video_size = stab.params.read().size;
        stab.set_source_window(self.source_window(params, video_size, buffer));

        let use_gyroflows_keyframes = params.get_bool(Params::UseGyroflowsKeyframes).unwrap_or_default();
        if !self.ever_changed {
            // Cached anew rather than in place: a stabilization the instance shares may read the ones it has (see
            // `set_keyframe_provider`), and has to keep them (another project picked, loaded under another key)
            self.keyframable_params = Arc::new(RwLock::new(KeyframableParams::default()));
        }
        self.cache_keyframes(params, use_gyroflows_keyframes, self.num_frames, self.fps.max(1.0));
        self.set_keyframe_provider(stab);

        if let Ok(im) = params.get_i32(Params::IntegrationMethod) {
            let mut gyro = stab.gyro.write();
            if recompute || gyro.integration_method != im as usize {
                gyro.integration_method = im as usize;
                gyro.apply_transforms();
            }
        }

        // What Analyze measured in this host project, on the clip as it's set up now
        if let Ok(data) = params.get_string(Params::TranslationData) && translation_analysis::load(stab, &data) {
            let _ = params.set_enabled(Params::TranslationStabilization, true);
        }
        Self::apply_translation_param(params, stab);

        if recompute {
            stab.invalidate_smoothing();
            stab.recompute_blocking();
        } else {
            stab.invalidate_blocking_smoothing();
        }
        let inverse = !(use_gyroflows_keyframes && stab.keyframes.read().is_keyframed_internally(&KeyframeType::VideoSpeed));
        stab.params.write().calculate_ramped_timestamps(&stab.keyframes.read(), inverse, inverse);
        Ok(())
    }

    /// Whether `stab`, shared with other instances, is set up for what this one would set it up with (see `configure`).
    /// The instances only render with it as long as they all agree on it
    fn agrees_with(&mut self, params: &dyn GyroflowPluginParams, stab: &StabilizationManager, out_size: (usize, usize)) -> bool {
        self.pixel_focal_ratio = Self::read_pixel_focal_ratio(stab);
        {
            let gf_params = stab.params.read();
            self.num_frames = gf_params.frame_count;
            self.fps = gf_params.fps;
        }
        // Cached anew rather than in place: the stabilization may read the ones the instance has (see `set_keyframe_provider`)
        let use_gyroflows_keyframes = params.get_bool(Params::UseGyroflowsKeyframes).unwrap_or_default();
        self.keyframable_params = Arc::new(RwLock::new(KeyframableParams::default()));
        self.cache_keyframes(params, use_gyroflows_keyframes, self.num_frames, self.fps.max(1.0));
        let Some(provider) = keyframe_provider(stab) else { return false; };
        let keyframes = provider.read().checksum() == self.keyframable_params.read().checksum();

        let gf_params = stab.params.read();
        let input_rotation = params.get_f64(Params::InputRotation).unwrap_or_default();
        let size = self.output_size_for(params, gf_params.size, input_rotation, if self.last_out_size != (0, 0) { self.last_out_size } else { out_size });
        // Its aspect, the stabilization fits the size to the video's, and not a thumbnail's (see `ensure_output_aspect`)
        let aspect = |s: (usize, usize)| s.0 as f64 / s.1.max(1) as f64;
        let output_size = size.0.max(size.1) < 320 || size.0 == 0 || size.1 == 0 || (aspect(gf_params.output_size) / aspect(size) - 1.0).abs() <= 0.01;
        let overview = gf_params.fov_overview == params.get_bool(Params::ToggleOverview).unwrap_or_default();
        let zooming = gf_params.adaptive_zoom_window == Self::zooming_window(params);
        drop(gf_params);
        let translation = !Self::has_translation(stab) || params.get_bool(Params::TranslationStabilization).map_or(true, |v| stab.optical_translation_settings.read().enabled == v);
        let readout = Self::rolling_shutter_matches(params, stab);
        let integration = params.get_i32(Params::IntegrationMethod).map_or(true, |x| stab.gyro.read().integration_method == x as usize);
        let interpolation = stab.stabilization.read().interpolation as u32 == Self::interpolation(params) as u32;

        keyframes && output_size && overview && zooming && translation && readout && integration && interpolation
    }

    /// Gives the instance a stabilization of its own, under a new instance id, to change from now on. It shared it with
    /// the instances copied with it (see `ever_changed`), which keep it as it is: the loaded one is forked rather than
    /// loaded again, and the stabilization is computed again on its first render
    pub fn detach(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>) -> PluginResult<()> {
        let shared = self.key(params).ok().and_then(|key| self.managers.peek(&key).cloned().or_else(|| manager_cache.lock().peek(&key).cloned()));
        // First, as it can fail: the instance still shares its stabilization then
        params.set_string(Params::InstanceId, &format!("{}", fastrand::u64(..)))?;
        self.ever_changed = true;
        self.managers.clear();
        // The shared stabilization may read its keyframes from these (see `set_keyframe_provider`), and has to keep them
        let keyframable_params = self.keyframable_params.read().clone();
        self.keyframable_params = Arc::new(RwLock::new(keyframable_params));

        if let Some(shared) = shared {
            let key = self.key(params)?;
            log::info!("Forking the shared stabilization for key: {key}");
            let stab = shared.get_cloned();
            if let Some(calibration) = Self::source_calibration(&shared) {
                Self::remember_calibration(&stab, calibration);
            }
            Self::setup_renderer(params, &stab);
            self.configure(params, &stab, self.last_out_size, false)?;
            let stab = Arc::new(stab);
            manager_cache.lock().put(key.clone(), stab.clone());
            self.managers.put(key, stab);
        }
        Ok(())
    }

    /// Update the framing once the host supplies a timeline render. The first
    /// buffer on project open can be a thumbnail with a different aspect.
    pub fn update_timeline_size(&mut self, params: &dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, size: (usize, usize)) {
        let window = self.timeline_window(params);
        self.timeline_size = size;
        // Scaled to fill the timeline, the part of the clip in its buffer (`source_window`) follows its size too
        if self.timeline_window(params) != window || self.host_scaling == HostScaling::Crop {
            // Both the output aspect and the cached zoom-limit values depend on the window.
            self.clear_stab(manager_cache);
        }
    }

    pub fn stab_manager(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, out_size: (usize, usize), open_gyroflow_if_no_data: bool) -> PluginResult<Arc<StabilizationManager>> {
        let path = params.get_string(Params::ProjectPath)?;
        if path.is_empty() {
            self.update_loaded_state(params, false);
            return Err("Path is empty".into());
        }

        if self.timeline_size == (0, 0) {
            self.timeline_size = out_size;
        }
        if out_size.0.max(out_size.1) >= 320 { // not a thumbnail, see `ensure_output_aspect`
            self.last_out_size = out_size;
        }

        let key = self.key(params)?;
        let needs_readout = matches!(params.get_f64(Params::RollingShutterReadout), Ok(UNSET_ROLLING_SHUTTER_READOUT));
        let cloned = if needs_readout { None } else { manager_cache.lock().get(&key).map(Arc::clone) };
        let stab = if let Some(stab) = cloned {
            // First used by this instance: its own, set up before the instance was restored, or shared with the instances
            // copied with it, which set it up
            if !self.managers.contains(&key) {
                self.original_video_size = stab.params.read().size;
                self.update_squeeze_border(params);
                if self.ever_changed {
                    self.configure(params, &stab, out_size, false)?;
                } else if !self.agrees_with(params, &stab, out_size) {
                    log::info!("The shared stabilization is set up for other values, forking it");
                    self.detach(params, manager_cache)?;
                    return self.stab_manager(params, manager_cache, out_size, open_gyroflow_if_no_data);
                }
                // Cache it in this instance as well
                self.managers.put(key.to_owned(), stab.clone());
            } else {
                let readout_changed = !Self::rolling_shutter_matches(params, &stab);
                let zooming_window = Self::zooming_window(params);
                let zooming_changed = stab.params.read().adaptive_zoom_window != zooming_window;
                if readout_changed || zooming_changed {
                    // A restored or edited host value can reach render without a user-edited callback.
                    if !self.ever_changed {
                        self.detach(params, manager_cache)?;
                        return self.stab_manager(params, manager_cache, out_size, open_gyroflow_if_no_data);
                    }
                    if readout_changed {
                        Self::update_rolling_shutter(params, &stab);
                    }
                    if zooming_changed {
                        stab.set_adaptive_zoom(zooming_window);
                        stab.invalidate_blocking_smoothing();
                    }
                }
            }
            stab
        } else {
            log::info!("new stab manager for key: {key}");
            let reload_input_adjustments = self.reload_values_from_project
                && !(self.keep_adjustments && self.keep_input_adjustments);
            // Another clip, or the same one loaded anew, not one that comes back with its project
            let automatic_generic_profile = self.reload_values_from_project && Self::generic_profile_is_automatic(params);
            let mut stab = StabilizationManager::default();
            {
                // Find first lens profile database with loaded profiles
                let lock = manager_cache.lock();
                for (_, v) in lock.iter() {
                    if v.lens_profile_db.read().loaded {
                        stab.lens_profile_db = v.lens_profile_db.clone();
                        break;
                    }
                }
            }
            Self::setup_renderer(params, &stab);

            if !path.ends_with(".gyroflow") {
                let url = filesystem::path_to_url(&path);
                let loaded: PluginResult<_> = if cdng::is_dng_path(&path) {
                    // As the frames have it first, when whether it needs the generic profile is still to be seen
                    let lens = Self::manual_lens(params, &path).filter(|_| !automatic_generic_profile);
                    Self::load_cinemadng(&stab, &path, &lens.map(|l| l.fsg2_options()).unwrap_or_default())
                } else {
                    // A file that can't be opened (moved, or on a volume that isn't mounted) is one that can't be loaded
                    filesystem::open_file(&url, false, false).map_err(gyroflow_core::GyroflowCoreError::from).and_then(|mut file| {
                        let filesize = file.size;
                        video_metadata::load_video_file(&stab, file.get_file(), filesize, &url)
                    }).map_err(Into::into)
                };
                match loaded {
                    Ok(md) => {
                        if out_size != (0, 0) {
                            stab.params.write().output_size = out_size; // Default to timeline output size
                        }
                        // The core loads a saved default preset with the video, and with none leaves its own smoothness
                        if !GyroflowPluginBase::has_default_preset() {
                            stab.set_smoothing_param("smoothness", DEFAULT_SMOOTHNESS);
                        }
                        if let Some(preset_out_size) = stab.input_file.read().preset_output_size {
                            stab.params.write().output_size = preset_out_size;
                        }
                        Self::apply_embedded_presets(params, &stab, false);
                        if reload_input_adjustments {
                            // The host shows the video turned by its rotation metadata, and so does the output by default.
                            // Set for unrotated videos too, a vertical video loaded before must not leave its rotation behind
                            let r = GyroflowPluginBase::input_rotation_from_metadata(md.rotation);
                            params.set_f64(Params::InputRotation, r)?;
                            stab.params.write().video_rotation = r;
                        }
                        if params.get_bool(Params::IncludeProjectData)? {
                            if let Ok(data) = Self::export_embedded_project(&stab) {
                                params.set_string(Params::ProjectData, &data)?;
                            }
                        }
                        params.set_string(Params::LoadedProject, &filesystem::get_filename(&filesystem::path_to_url(&path)))?;
                        if !stab.gyro.read().file_metadata.read().has_accurate_timestamps && open_gyroflow_if_no_data {
                            GyroflowPluginBase::open_gyroflow(params.get_string(Params::ProjectPath).ok().as_deref());
                        }
                    },
                    Err(e) => {
                        let embedded_data = params.get_string(Params::ProjectData)?;
                        if !embedded_data.is_empty() {
                            log::warn!("Failed to load {path}: {e:?}, loading the embedded project data");
                            let mut is_preset = false;
                            stab.import_gyroflow_data(embedded_data.as_bytes(), true, None, |_|(), Arc::new(AtomicBool::new(false)), &mut is_preset, true).map_err(|e| {
                                self.update_loaded_state(params, false);
                                format!("load_gyro_data error: {e}")
                            })?;
                            if params.get_f64(Params::RollingShutterReadout).is_ok() {
                                Self::apply_embedded_presets(params, &stab, false);
                            }
                        } else {
                            log::error!("An error occured: {e:?}");
                            self.update_loaded_state(params, false);
                            params.set_string(Params::Status, params.language().text("Failed to load file info!"))?;
                            params.set_hint(Params::Status, &format!("Error loading {path}: {e:?}."))?;
                            if open_gyroflow_if_no_data {
                                GyroflowPluginBase::open_gyroflow(params.get_string(Params::ProjectPath).ok().as_deref());
                            }
                            return Err(e.into());
                        }
                    }
                }
            } else {
                let project_data = {
                    if params.get_bool(Params::IncludeProjectData)? && !params.get_string(Params::ProjectData)?.is_empty() {
                        params.get_string(Params::ProjectData)?
                    } else if let Ok(data) = std::fs::read_to_string(&path) {
                        if params.get_bool(Params::IncludeProjectData)? {
                            params.set_string(Params::ProjectData, &data)?;
                        } else {
                            params.set_string(Params::ProjectData, "")?;
                        }
                        data
                    } else {
                        "".to_string()
                    }
                };
                let mut is_preset = false;
                stab.import_gyroflow_data(project_data.as_bytes(), true, Some(&filesystem::path_to_url(&path)), |_|(), Arc::new(AtomicBool::new(false)), &mut is_preset, true).map_err(|e| {
                    self.update_loaded_state(params, false);
                    format!("load_gyro_data error: {e}")
                })?;
                // Loaded with "Load preset/lens profile" over the project
                Self::apply_embedded_presets(params, &stab, true);
                params.set_string(Params::LoadedProject, &filesystem::get_filename(&filesystem::path_to_url(&path)))?;

                if reload_input_adjustments {
                    // The host shows the video turned by its rotation metadata (Resolve on all its pages, Premiere and After
                    // Effects). The output rotation is the project's, which the app set from the same metadata or the user changed
                    let url = stab.input_file.read().url.clone();
                    if let Ok(mut file) = filesystem::open_file(&url, false, false) {
                        let filesize = file.size;
                        if let Ok(video_md) = video_metadata::get_video_metadata(file.get_file(), filesize, &url) {
                            params.set_f64(Params::InputRotation, GyroflowPluginBase::input_rotation_from_metadata(video_md.rotation))?;
                        }
                    }
                }
            }

            // The generic profile's focal length and sensor width follow the clip while it's off, ready to be switched
            // on, or while it's the plugin that switches it; on by the user, they are the user's
            Self::switch_generic_profile(params, &stab, automatic_generic_profile)?;
            // Its settings are in the key, and were another clip's, or none
            let key = if automatic_generic_profile { self.key(params)? } else { key };
            // Over the lens of the clip, of its project and the profile loaded with "Load preset/lens profile"
            if let Some(mut lens) = Self::manual_lens(params, &path) {
                // Switched on by itself, nobody told it the squeeze. The controls are still another clip's when they're
                // about to be set for this one
                let automatic = lens.squeeze <= 1.001 && params.get_string(Params::ManualLensChoice).is_ok_and(|x| x == "auto");
                let squeeze = if !automatic || !manual_lens::records_square_pixels(&stab) { (1.0, 1.0) }
                    else if reload_input_adjustments { (GyroflowPluginBase::valid_par(self.host_par).max(1.0), 1.0) }
                    else { self.lens_squeeze(params) };
                use gyroflow_core::generic_lens::SqueezeDirection;
                if squeeze.0 > 1.001 {
                    (lens.squeeze, lens.direction) = (squeeze.0, SqueezeDirection::Horizontal);
                } else if squeeze.1 > 1.001 {
                    (lens.squeeze, lens.direction) = (squeeze.1, SqueezeDirection::Vertical);
                }
                if let Err(e) = manual_lens::apply(&stab, &lens) {
                    log::error!("Failed to apply the generic profile: {e:?}");
                } else if automatic {
                    // The controls stay the user's, as with the camera's lens. The squeeze is in the camera matrix
                    stab.set_input_horizontal_stretch(1.0);
                    stab.set_input_vertical_stretch(1.0);
                }
            }

            let loaded = {
                stab.params.write().calculate_ramped_timestamps(&stab.keyframes.read(), false, true);
                let gf_params = stab.params.read();
                self.original_video_size = gf_params.size;
                self.original_output_size = gf_params.output_size;
                self.num_frames = gf_params.frame_count;
                self.fps = gf_params.fps;
                let loaded = gf_params.duration_ms > 0.0;
                let reload_adjustments = self.reload_values_from_project;
                { let lens = stab.lens.read(); log::info!("Lens after load: {:?} (stretch {}), loaded {loaded}, reload values {}, keep adjustments {}/{}", Self::loaded_lens_name(&lens), lens.input_horizontal_stretch, self.reload_values_from_project, self.keep_adjustments, self.keep_input_adjustments); }
                if loaded && self.reload_values_from_project {
                    self.reload_values_from_project = false;
                    params.set_f64(Params::OutputWidth,            self.original_output_size.0 as f64)?;
                    params.set_f64(Params::OutputHeight,           self.original_output_size.1 as f64)?;
                    if let Some(name) = stab.input_file.read().preset_name.clone() {
                        params.set_string(Params::LoadedPreset, &name)?;
                    }
                    params.set_string(Params::LoadedLens, &Self::loaded_lens_name(&stab.lens.read()))?;
                    if reload_input_adjustments {
                        params.set_f64(Params::Rotation, gf_params.video_rotation)?;
                    }
                    let load_lens_stretch = std::mem::take(&mut self.load_lens_stretch);
                    {
                        let lens = stab.lens.read();
                        log::info!("Loaded lens {:?} (stretch {} x {}), host scaling {:?}, stretch controls {}", Self::loaded_lens_name(&lens), lens.input_horizontal_stretch, lens.input_vertical_stretch, self.host_scaling,
                            if reload_input_adjustments || load_lens_stretch { "set from it" } else { "kept" });
                    }
                    if reload_input_adjustments || load_lens_stretch {
                        let (horizontal, vertical) = {
                            let lens = stab.lens.read();
                            Self::lens_stretch_for(self.host_scaling, (lens.input_horizontal_stretch, lens.input_vertical_stretch))
                        };
                        GyroflowPluginBase::set_input_horizontal_stretch(params, horizontal)?;
                        GyroflowPluginBase::set_input_vertical_stretch(params, vertical)?;
                    }
                }
                // The adjustments, unless they came with the effect
                if loaded && reload_adjustments && !std::mem::take(&mut self.keep_adjustments) {
                    let smooth = stab.smoothing.read();
                    let smoothness = smooth.current().get_parameter("smoothness");
                    params.set_f64(Params::Fov,                    gf_params.fov)?;
                    params.set_f64(Params::Smoothness,             smoothness * 100.0)?;
                    params.set_f64(Params::ZoomLimit,              gf_params.max_zoom.unwrap_or(0.0))?;
                    params.clear_keyframes(Params::LensCorrectionStrength)?;
                    params.set_f64(Params::LensCorrectionStrength, 0.0)?;
                    // Imported correction curves must not override the zero default.
                    stab.keyframes.write().clear_type(&KeyframeType::LensCorrectionStrength);
                    params.set_f64(Params::HorizonLockAmount,      if smooth.horizon_lock.lock_enabled { smooth.horizon_lock.horizonlockpercent } else { 0.0 })?;
                    params.set_f64(Params::HorizonLockRoll,        if smooth.horizon_lock.lock_enabled { smooth.horizon_lock.horizonroll } else { 0.0 })?;
                    params.set_f64(Params::VideoSpeed,             gf_params.video_speed * 100.0)?;
                    //params.set_f64(Params::PositionX,              gf_params.adaptive_zoom_center_offset.0 * 100.0)?;
                    //params.set_f64(Params::PositionY,              gf_params.adaptive_zoom_center_offset.1 * 100.0)?;
                    params.set_f64(Params::AdditionalYaw,          gf_params.additional_rotation.0)?;
                    params.set_f64(Params::AdditionalPitch,        gf_params.additional_rotation.1)?;
                    params.set_i32(Params::IntegrationMethod,      stab.gyro.read().integration_method as i32)?;
                    params.set_bool(Params::TranslationStabilization, Self::has_translation(&stab) && stab.optical_translation_settings.read().enabled)?;
                    // Projects without automatic zoom use the supported static mode.
                    params.set_i32(Params::Zooming,                if gf_params.adaptive_zoom_window > 0.0001 { 1 } else { 0 })?;

                    params.set_i32(Params::Interpolation, match stab.stabilization.read().interpolation {
                        gyroflow_core::stabilization::Interpolation::Lanczos4      => 0,
                        gyroflow_core::stabilization::Interpolation::RobidouxSharp => 1,
                        gyroflow_core::stabilization::Interpolation::Bilinear      => 2,
                        gyroflow_core::stabilization::Interpolation::Bicubic       => 3,
                        gyroflow_core::stabilization::Interpolation::Robidoux      => 4,
                        gyroflow_core::stabilization::Interpolation::Mitchell      => 5,
                        gyroflow_core::stabilization::Interpolation::CatmullRom    => 6,
                    })?;

                    let keyframes = stab.keyframes.read();
                    let all_keys = keyframes.get_all_keys();
                    params.set_bool(Params::UseGyroflowsKeyframes, !all_keys.is_empty())?;

                    for k in all_keys {
                        if let Some(keys) = keyframes.get_keyframes(k) {
                            if !keys.is_empty() {
                                macro_rules! set_keys {
                                    ($name:expr, $scale:expr) => {
                                        params.clear_keyframes($name)?;
                                        for (ts, v) in keys {
                                            let ts = if k == &KeyframeType::VideoSpeed { gf_params.get_source_timestamp_at_ramped_timestamp(*ts) } else { *ts };
                                            let time = (((ts as f64 / 1000.0) * gf_params.fps) / 1000.0).round();
                                            params.set_f64_at_time($name, TimeType::Frame(time), v.value * $scale)?;
                                        }
                                    };
                                }
                                match k {
                                    KeyframeType::Fov                      => { set_keys!(Params::Fov,                    1.0); },
                                    KeyframeType::SmoothingParamSmoothness => { set_keys!(Params::Smoothness,             100.0); },
                                    KeyframeType::MaxZoom                  => { set_keys!(Params::ZoomLimit,              1.0); },
                                    KeyframeType::LensCorrectionStrength   => { set_keys!(Params::LensCorrectionStrength, 100.0); },
                                    KeyframeType::LockHorizonAmount        => { set_keys!(Params::HorizonLockAmount,      1.0); },
                                    KeyframeType::LockHorizonRoll          => { set_keys!(Params::HorizonLockRoll,        1.0); },
                                    KeyframeType::VideoSpeed               => { set_keys!(Params::VideoSpeed,             100.0); },
                                    KeyframeType::VideoRotation            => { set_keys!(Params::Rotation,               1.0); },
                                    //KeyframeType::ZoomingCenterX           => { set_keys!(Params::PositionX,              100.0); },
                                    //KeyframeType::ZoomingCenterY           => { set_keys!(Params::PositionY,              100.0); },
                                    KeyframeType::AdditionalRotationX      => { set_keys!(Params::AdditionalYaw,          1.0); },
                                    KeyframeType::AdditionalRotationY      => { set_keys!(Params::AdditionalPitch,        1.0); },
                                    _ => { }
                                }
                            }
                        }
                    }
                }
                self.has_motion = stab.gyro.read().has_motion();
                loaded
            };

            self.update_loaded_state(params, loaded);

            if loaded && params.get_f64(Params::RollingShutterReadout).is_ok() {
                Self::update_lens_info(params, &stab)?;
                if needs_readout {
                    let readout = stab.params.read().frame_readout_time.abs();
                    params.set_f64(Params::RollingShutterReadout, readout)?;
                }
            }
            // Nothing in the clip tells that a lens the camera describes is anamorphic: the stretch the user set does, or the
            // pixel aspect the host gives the clip
            let set_by_user = GyroflowPluginBase::get_squeeze(params) > 1.001 || GyroflowPluginBase::get_vertical_stretch(params) > 1.001;
            if set_by_user || manual_lens::records_square_pixels(&stab) {
                manual_lens::squeeze_camera_lens(&stab, self.lens_squeeze(params));
            }
            if !Self::uses_calibrated_source(params) {
                Self::use_rectangular_border(&stab);
            }
            self.configure(params, &stab, out_size, true)?;

            let stab = Arc::new(stab);
            // Insert to static global cache
            manager_cache.lock().put(key.to_owned(), stab.clone());
            // Cache it in this instance as well
            self.managers.put(key.to_owned(), stab.clone());
            let _ = params.set_enabled(Params::TranslationStabilization, Self::has_translation(&stab));

            stab
        };

        Ok(stab)
    }

    pub fn clear_stab(&mut self, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>) {
        let local_keys = self.managers.iter().map(|x| x.0.clone()).collect::<Vec<_>>();
        self.managers.clear();

        // If there are no more local references, delete it from global cache
        let mut lock = manager_cache.lock();
        for key in local_keys {
            if let Some(v) = lock.get(&key) {
                if Arc::strong_count(v) == 1 {
                    lock.pop(&key);
                }
            }
        }
    }

    pub fn disable_opencl(&mut self) {
        if !self.opencl_disabled {
            unsafe { std::env::set_var("NO_OPENCL", "1") };
            self.opencl_disabled = true;
        }
    }

    pub fn set_status(&mut self, params: &mut dyn GyroflowPluginParams, status: &str, hint: &str, ok: bool) {
        let language = params.language();
        let (status, hint) = (language.text(status), language.text(hint));
        if params.get_string(Params::Status).unwrap_or_default() != status {
            let _ = params.set_string(Params::Status, status);
            let _ = params.set_hint(Params::Status, hint);
            if ok {
                self.update_loaded_state(params, ok);
            }
        }
    }

    pub fn browse(current_path: &str) -> String {
        let mut d = rfd::FileDialog::new()
            .add_filter("Project and video files", &["mp4", "mov", "mxf", "braw", "r3d", "nev", "insv", "dng", "gyroflow"]);
        if !current_path.is_empty() {
            if let Some(path) = std::path::Path::new(current_path).parent() {
                d = d.set_directory(path);
            }
        }
        if let Some(d) = d.pick_file() {
            d.display().to_string()
        } else {
            String::new()
        }
    }

    /// Points the effect at `path`, a project or a video picked by the user, and loads all of its values. It's read from the
    /// file, again when it's the one loaded: the project data embedded with "Include project data" is a copy of the one
    /// picked before, for when its file is gone, and it's embedded again from this one
    /// A numbered CinemaDNG sequence whose frames carry Gyroflow telemetry in their MakerNote (SIGMA fp with fpSup's
    /// Gyro2, kind 2 records) or IFD0 tag 65000 (Gyroflow Protobuf). The core can't parse DNGs, so the sequence is
    /// converted to Gyroflow Protobuf JSONL and loaded from memory, then pointed back at the real frame.
    fn load_cinemadng(stab: &StabilizationManager, path: &str, lens: &fsg2::Options) -> PluginResult<gyroflow_core::telemetry_parser::util::VideoMetadata> {
        use std::hash::{ Hash, Hasher };
        let sequence = cdng::read_embedded_protobuf_sequence_with(std::path::Path::new(path), lens)?;
        log::info!("CinemaDNG sequence {path}: {} frames, {}x{} @ {:.3} fps, lens data: {}, manual lens: {lens:?}",
            sequence.frame_count, sequence.width, sequence.height, sequence.fps, !sequence.lens_missing);
        if sequence.lens_missing {
            log::warn!("The CinemaDNG frames carry no lens data: load a lens profile, or use a generic profile");
        }
        let metadata = gyroflow_core::telemetry_parser::util::VideoMetadata {
            width: sequence.width,
            height: sequence.height,
            fps: sequence.fps,
            duration_s: sequence.frame_count as f64 / sequence.fps,
            rotation: sequence.rotation,
        };
        // A distinct name per telemetry, so the core's gyro metadata cache never serves another take's data
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        sequence.jsonl.hash(&mut hasher);
        let virtual_path = std::path::Path::new(path).with_extension(format!("cdng-{:016x}.jsonl", hasher.finish()));
        let virtual_url = filesystem::path_to_url(&virtual_path.to_string_lossy());
        let mut stream = std::io::Cursor::new(&sequence.jsonl);
        let md = stab.load_video_file(&mut stream, sequence.jsonl.len() as u64, &virtual_url, Some(metadata), true)?;
        // The core ignores telemetry parse errors; Gyroflow Protobuf has one timing offset per frame
        if stab.gyro.read().file_metadata.read().per_frame_time_offsets.len() != sequence.frame_count {
            return Err("Gyroflow could not parse the telemetry embedded in the CinemaDNG frames".into());
        }
        let source_url = filesystem::path_to_url(path);
        stab.gyro.write().file_url = source_url.clone();
        stab.input_file.write().url = source_url;
        // Not rounded from duration * fps, which can add a phantom frame
        let mut clip_params = stab.params.write();
        clip_params.frame_count = sequence.frame_count;
        clip_params.duration_ms = sequence.frame_count as f64 * 1000.0 / sequence.fps;
        Ok(md)
    }

    fn pick_project(&mut self,params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, path: &str) -> PluginResult<()> {
        params.set_string(Params::ProjectPath, path)?;
        params.set_string(Params::ProjectData, "")?;
        if params.get_f64(Params::RollingShutterReadout).is_ok() {
            params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT)?;
        }
        self.reload_values_from_project = true;
        self.keep_adjustments = false;
        self.clear_stab(manager_cache);
        Ok(())
    }

    /// The video the effect stabilizes now: the one loaded for the project path, or else the one it names
    fn current_video(&self, params: &dyn GyroflowPluginParams) -> String {
        let path = params.get_string(Params::ProjectPath).unwrap_or_default();
        if let Some(stab) = self.key(params).ok().and_then(|key| self.managers.peek(&key)) {
            return stab.input_file.read().url.clone();
        }
        if !path.ends_with(".gyroflow") {
            return path;
        }
        std::fs::read_to_string(&path).ok().and_then(|x| GyroflowPluginBase::project_video_file(&x))
            .or_else(|| params.get_string(Params::ProjectData).ok().and_then(|x| GyroflowPluginBase::project_video_file(&x)))
            .unwrap_or_default()
    }

    /// Loads a lens profile or a preset (or a project), as "Load preset/lens profile" does with the file picked
    pub fn load_lens_or_preset(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, d: &str) -> Result<(), Box<dyn std::error::Error>> {
        if d.is_empty() {
            return Ok(());
        }
        if let Ok(contents) = std::fs::read_to_string(&d) {
            // Over a project, they apply over the projects loaded after it too, not only over the videos
            let over_project = params.get_string(Params::ProjectPath)?.ends_with(".gyroflow");
            let has_lens = d.to_ascii_lowercase().ends_with(".json") || Self::preset_has_lens(&contents);
            let mark = |x: String| if over_project { GyroflowPluginBase::mark_loaded_over_project(&x) } else { x };
            if d.to_ascii_lowercase().ends_with(".json") {
                // Set here, in the host's parameter change, so the Inspector shows it: set from a render, Resolve
                // applies a value without showing it
                if let Some(stretch) = Self::profile_stretch(&contents) {
                    self.set_lens_stretch(params, stretch)?;
                } else {
                    self.load_lens_stretch = true;
                }
                params.set_string(Params::EmbeddedLensProfile, &mark(contents))?;
            } else if let Some(video) = GyroflowPluginBase::project_video_file(&contents) {
                // A project rather than a preset. The one of this clip is loaded as the project, like with "Browse". Of
                // another clip, its settings are the preset: its motion data and sync points would stabilize this clip wrong
                let current_video = self.current_video(params);
                let name = |x: &str| filesystem::get_filename(&if x.contains("://") { x.to_owned() } else { filesystem::path_to_url(x) });
                if !current_video.is_empty() && name(&current_video).eq_ignore_ascii_case(&name(&video)) {
                    self.pick_project(params, manager_cache, &d)?;
                } else {
                    let preset_name = name(&d).trim_end_matches(".gyroflow").to_owned();
                    params.set_string(Params::EmbeddedPreset, &mark(GyroflowPluginBase::project_to_preset(&contents, &preset_name).unwrap_or_default()))?;
                }
            } else {
                params.set_string(Params::EmbeddedPreset, &mark(contents))?;
            }
            // The lens picked is the one to use, over the generic profile
            if has_lens { Self::set_generic_profile(params, false, "")?; }
            if params.get_f64(Params::RollingShutterReadout).is_ok() {
                params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT)?;
                params.set_string(Params::InstanceId, &format!("{}", fastrand::u64(..)))?;
            }
            self.reload_values_from_project = true;
            if !d.to_ascii_lowercase().ends_with(".json") {
                self.load_lens_stretch = true;
            }
        }
        self.clear_stab(&manager_cache);
        Ok(())
    }

    /// Whether a preset or a project brings a calibrated lens
    fn preset_has_lens(preset: &str) -> bool {
        let json = serde_json::from_str::<serde_json::Value>(preset).unwrap_or_default();
        json["calibration_data"]["fisheye_params"]["distortion_coeffs"].as_array().is_some_and(|x| !x.is_empty())
    }

    /// The input stretch (horizontal, vertical) of a lens profile's JSON, `None` when it isn't one
    fn profile_stretch(profile: &str) -> Option<(f64, f64)> {
        let json = serde_json::from_str::<serde_json::Value>(profile).ok()?;
        let obj = json.as_object()?;
        if !obj.contains_key("calib_dimension") && !obj.contains_key("fisheye_params") { return None; }
        let get = |k: &str| obj.get(k).and_then(|x| x.as_f64()).filter(|x| x.is_finite() && *x > 0.01).unwrap_or(1.0);
        Some((get("input_horizontal_stretch"), get("input_vertical_stretch")))
    }

    /// Sets the stretch controls for a loaded profile's `stretch`, by the host's scaling (see `lens_stretch_for`)
    fn set_lens_stretch(&self, params: &mut dyn GyroflowPluginParams, stretch: (f64, f64)) -> PluginResult<()> {
        let (horizontal, vertical) = Self::lens_stretch_for(self.host_scaling, stretch);
        log::info!("Profile stretch {stretch:?}, host scaling {:?}: stretch controls set to {horizontal} x {vertical}", self.host_scaling);
        GyroflowPluginBase::set_input_horizontal_stretch(params, horizontal)?;
        GyroflowPluginBase::set_input_vertical_stretch(params, vertical)
    }

    /// The stretch of the profile loaded with "Load preset/lens profile" or the profile list, set again for the host's
    /// scaling, once it changed (see `set_host_scaling`). Nothing without such a profile
    pub fn refresh_lens_stretch(&self, params: &mut dyn GyroflowPluginParams) -> PluginResult<()> {
        let embedded = params.get_string(Params::EmbeddedLensProfile).unwrap_or_default();
        match Self::profile_stretch(&embedded) {
            Some(stretch) => self.set_lens_stretch(params, stretch),
            None => Ok(()),
        }
    }

    /// The stretch controls for a loaded `lens` (horizontal, vertical): the profile's where the host fits the clip in the
    /// timeline (or stretches it to it), and none where it fills the timeline and crops the rest
    pub fn lens_stretch_for(scaling: HostScaling, stretch: (f64, f64)) -> (f64, f64) {
        match scaling {
            HostScaling::Crop => (1.0, 1.0),
            HostScaling::Fit | HostScaling::Stretch => stretch,
        }
    }

    pub fn param_changed(&mut self, params: &mut dyn GyroflowPluginParams, manager_cache: &Mutex<LruCache<String, Arc<StabilizationManager>>>, param: Params, user_edited: bool) -> Result<(), Box<dyn std::error::Error>> {
        if param == Params::Language {
            // The host relabels the parameters; these are the texts that follow the instance's state
            let language = params.language();
            let status = params.get_string(Params::Status).unwrap_or_default();
            let loaded = language.text(&status) == language.text("OK");
            let _ = params.set_string(Params::Status, language.text(&status));
            let _ = params.set_label(Params::OpenGyroflow, language.text(if loaded { "Open in Gyroflow" } else { "Open Gyroflow" }));
            return Ok(());
        }
        if param == Params::VerticalSqueezeRatio {
            let index = params.get_i32(Params::VerticalSqueezeRatio).unwrap_or(0);
            if user_edited {
                params.set_string(Params::VerticalStretchControlVersion, "1")?;
            }
            params.set_enabled(Params::InputVerticalStretch, index == 10)?;
        }
        if user_edited && !self.ever_changed && Self::changes_stabilization(param) {
            // From now on it's set up for this instance's values, rather than for the ones it shares with its copies
            self.detach(params, manager_cache)?;
        }
        if param == Params::Browse {
            let new_path = Self::browse(&params.get_string(Params::ProjectPath)?);
            if !new_path.is_empty() {
                self.pick_project(params, manager_cache, &new_path)?;
            }
        }
        if param == Params::LoadLens {
            let lens_directory = gyroflow_core::settings::data_dir().join("lens_profiles");
            log::info!("lens directory: {lens_directory:?}");

            let mut d = rfd::FileDialog::new().add_filter("Lens profiles and presets", &["json", "gyroflow"]);
            d = d.set_directory(lens_directory);
            if let Some(d) = d.pick_file() {
                self.load_lens_or_preset(params, manager_cache, &d.display().to_string())?;
            }
        }
        if param == Params::LensProfileList {
            // A menu rather than a value: back to "Select a lens profile…" once loaded, so a saved index never stands for
            // whatever file has its place in a later session's list
            let index = params.get_i32(Params::LensProfileList).unwrap_or(0);
            if index > 0 {
                params.set_i32(Params::LensProfileList, 0)?;
                if let Some((_, path)) = lens_profile_library().get(index as usize - 1) {
                    self.load_lens_or_preset(params, manager_cache, &path.display().to_string())?;
                }
            }
        }
        if param == Params::SaveDefault {
            let result = (|| -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
                let mut stabilization = serde_json::json!({
                    "fov":                    params.get_f64(Params::Fov)?,
                    "max_zoom":               params.get_f64(Params::ZoomLimit)?,
                    "adaptive_zoom_window":   Self::zooming_window(params),
                    "lens_correction_amount": (params.get_f64(Params::LensCorrectionStrength)? / 100.0).clamp(0.0, 1.0),
                    "smoothing_params":       [{ "name": "smoothness", "value": params.get_f64(Params::Smoothness)? / 100.0 }],
                    "horizon_lock_amount":    params.get_f64(Params::HorizonLockAmount)?,
                    "horizon_lock_roll":      params.get_f64(Params::HorizonLockRoll)?,
                });
                // The smoothing method of the loaded clip
                if let Some((_, m)) = self.managers.iter().next() {
                    if let Ok(data) = m.export_gyroflow_data(gyroflow_core::GyroflowProjectType::Simple, "{}", None) {
                        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) {
                            if let Some(method) = json.get("stabilization").and_then(|x| x.get("method")).cloned() {
                                stabilization["method"] = method;
                            }
                        }
                    }
                }
                let mut preset = serde_json::json!({ "title": "Plugin default", "version": 4, "videofile": "", "stabilization": stabilization });
                // "Use default" saves no language: new instances keep following DaVinci Resolve's
                if let Some(language) = InspectorLanguage::saved_for(params.language_selection()) {
                    preset[inspector_language::PRESET_KEY] = language.code().into();
                }
                // The preset the core applies to every newly loaded video (see `StabilizationManager::load_video_file`)
                let dir = gyroflow_core::settings::data_dir().join("lens_profiles");
                std::fs::create_dir_all(&dir)?;
                let path = dir.join("default.gyroflow");
                if path.exists() {
                    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or(0);
                    let _ = std::fs::copy(&path, dir.join(format!("default.gyroflow.bak-{ts}")));
                }
                std::fs::write(&path, serde_json::to_string_pretty(&preset)?)?;
                Ok(path)
            })();
            match result {
                Ok(path) => {
                    log::info!("Saved default preset to {path:?}");
                    InspectorLanguage::remember_default(InspectorLanguage::saved_for(params.language_selection()));
                    rfd::MessageDialog::new().set_description(format!("{}\n\n{}", params.language().text("Default settings saved.\nThey will be applied to the next clips loaded."), path.display())).show();
                },
                Err(e) => {
                    log::error!("Failed to save default preset: {e:?}");
                    rfd::MessageDialog::new().set_description(format!("{}: {e}", params.language().text("Failed to save default settings"))).show();
                }
            }
        }
        if param == Params::OpenGyroflow {
            let path = params.get_string(Params::ProjectPath)?;
            if cdng::is_dng_path(&path) {
                // The app can't read the telemetry in the frames: give it a project carrying the parsed data, which
                // then becomes this effect's source, so edits saved in the app come back with Reload project
                let project = self.stab_manager(params, manager_cache, self.timeline_size, false)
                    .and_then(|stab| handoff::save_project(&stab, std::path::Path::new(&path)));
                match project {
                    Ok(project) => {
                        let project = project.to_string_lossy().into_owned();
                        self.pick_project(params, manager_cache, &project)?;
                        GyroflowPluginBase::open_gyroflow(Some(&project));
                    }
                    Err(e) => {
                        rfd::MessageDialog::new().set_description(format!("Unable to send the CinemaDNG data to Gyroflow: {e}")).show();
                    }
                }
            } else {
                GyroflowPluginBase::open_gyroflow(Some(&path));
            }
        }
        if param == Params::OpenRecentProject {
            let last_project = gyroflow_core::settings::get_str("lastProject", "");
            if !last_project.is_empty() {
                self.pick_project(params, manager_cache, &last_project)?;
            }
        }
        if param == Params::ProjectPath && user_edited {
            // Typed in, the embedded copy is of the project before
            params.set_string(Params::ProjectData, "")?;
            self.keep_adjustments = false;
        }
        if param == Params::ReloadProject {
            // From the file, re-synced in the app maybe, and embedded again. The embedded copy stays when the file is gone
            let path = params.get_string(Params::ProjectPath)?;
            if path.ends_with(".gyroflow") && std::path::Path::new(&path).is_file() {
                params.set_string(Params::ProjectData, "")?;
            }
            self.keep_adjustments = false;
        }
        if param == Params::ManualSqueeze {
            let _ = params.set_enabled(Params::ManualCustomSqueeze, params.get_i32(Params::ManualSqueeze).unwrap_or(0) as usize == manual_lens::SQUEEZE_OPTIONS.len());
        }
        // Switched by the user, or its settings changed while on: theirs from now on
        if user_edited && (param == Params::ManualLens
            || (matches!(param, Params::ManualFocalLength | Params::ManualSensorWidth | Params::ManualDistortionAuto | Params::ManualDistortion
                                | Params::ManualSqueeze | Params::ManualCustomSqueeze | Params::ManualSqueezeDirection)
                && params.get_bool(Params::ManualLens).unwrap_or(false))) {
            params.set_string(Params::ManualLensChoice, "user")?;
        }
        // The generic profile's squeeze goes to the stretch controls, as a loaded profile's does (see `lens_stretch_for`):
        // switched on, or its squeeze changed while on. Switched off, the loaded profile's stretch, when there is one
        if user_edited && matches!(param, Params::ManualLens | Params::ManualSqueeze | Params::ManualCustomSqueeze | Params::ManualSqueezeDirection) {
            let path = params.get_string(Params::ProjectPath).unwrap_or_default();
            match Self::manual_lens(params, &path) {
                Some(lens) => self.set_lens_stretch(params, lens.stretch())?,
                None if param == Params::ManualLens => self.refresh_lens_stretch(params)?,
                None => { }
            }
        }
        if param == Params::ProjectPath || param == Params::ReloadProject || param == Params::DontDrawOutside
            || (param == Params::ManualLens && user_edited)
            || (matches!(param, Params::ManualFocalLength | Params::ManualSensorWidth | Params::ManualDistortionAuto | Params::ManualDistortion
                                | Params::ManualSqueeze | Params::ManualCustomSqueeze | Params::ManualSqueezeDirection)
                && user_edited && params.get_bool(Params::ManualLens).unwrap_or(false)) {
            if (param == Params::ReloadProject || (param == Params::ProjectPath && user_edited))
                && params.get_f64(Params::RollingShutterReadout).is_ok()
            {
                params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT)?;
            }
            if param == Params::ProjectPath || param == Params::ReloadProject {
                self.reload_values_from_project = true;
            }
            self.clear_stab(&manager_cache);
        }
        if matches!(param, Params::SqueezeRatio | Params::CustomSqueezeRatio | Params::VerticalSqueezeRatio | Params::InputVerticalStretch | Params::Rotation | Params::InputRotation | Params::OutputSizeToTimeline) {
            // Publish the source-pixel auto-crop guide.
            let _ = params.set_enabled(Params::CustomSqueezeRatio,
                                       params.get_i32(Params::SqueezeRatio).unwrap_or(0) == 10);
            self.update_squeeze_border(params);
        }
        if matches!(param, Params::SqueezeRatio | Params::CustomSqueezeRatio | Params::VerticalSqueezeRatio | Params::InputVerticalStretch | Params::OutputSizeToTimeline) {
            // Reload the stored zoom settings when anamorphic mode is disabled.
            self.clear_stab(&manager_cache);
        }
        if param == Params::IncludeProjectData {
            let path = params.get_string(Params::ProjectPath)?;
            if params.get_bool(Params::IncludeProjectData).unwrap_or_default() {
                if path.ends_with(".gyroflow") {
                    if let Ok(data) = std::fs::read_to_string(&path) {
                        if StabilizationManager::project_has_motion_data(data.as_bytes()) {
                            params.set_string(Params::ProjectData, &data)?;
                        } else {
                            if let Some((_, stab)) = self.managers.peek_lru() {
                                if let Ok(data) = Self::export_embedded_project(stab) {
                                    params.set_string(Params::ProjectData, &data)?;
                                }
                            }
                        }
                    } else {
                        params.set_string(Params::ProjectData, "")?;
                    }
                } else {
                    if let Some((_, stab)) = self.managers.peek_lru() {
                        if let Ok(data) = Self::export_embedded_project(stab) {
                            params.set_string(Params::ProjectData, &data)?;
                        }
                    }
                }
            } else {
                params.set_string(Params::ProjectData, &"")?;
            }
        }
        if user_edited {
            if param == Params::OutputWidth || param == Params::OutputHeight || param == Params::OutputSizeSwap || param == Params::OutputSizeToTimeline {
                if param == Params::OutputSizeSwap {
                    let (w, h) = (params.get_f64(Params::OutputWidth)?, params.get_f64(Params::OutputHeight)? as _);
                    params.set_f64(Params::OutputWidth, h)?;
                    params.set_f64(Params::OutputHeight, w)?;
                }
                if param == Params::OutputSizeToTimeline {
                    params.set_f64(Params::OutputWidth, self.timeline_size.0 as f64)?;
                    params.set_f64(Params::OutputHeight, self.timeline_size.1 as f64)?;
                }
                let managers = self.managers.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>();
                for v in &managers {
                    self.apply_rotation(params, v, self.last_out_size);
                    v.invalidate_blocking_zooming();
                }
            }
            match param {
                Params::Fov | Params::Smoothness | Params::ZoomLimit | Params::LensCorrectionStrength |
                Params::HorizonLockAmount | Params::HorizonLockRoll |
                //Params::PositionX | Params::PositionY |
                Params::AdditionalPitch | Params::AdditionalYaw |
                Params::Rotation | Params::InputRotation | Params::VideoSpeed | Params::Zooming | Params::IntegrationMethod |
                Params::TranslationStabilization |
                Params::UseGyroflowsKeyframes | Params::RecalculateKeyframes => {

                    params.set_string(Params::Status, params.language().text("Calculating..."))?;
                    let use_gyroflows_keyframes = params.get_bool(Params::UseGyroflowsKeyframes).unwrap_or_default();
                    self.cache_keyframes(params, use_gyroflows_keyframes, self.num_frames, self.fps.max(1.0));
                    self.recompute_for(params, param, use_gyroflows_keyframes);
                    params.set_string(Params::Status, params.language().text("OK"))?;
                },
                Params::RollingShutterCompensation | Params::RollingShutterReadout => {
                    self.recompute_for(params, param, false);
                },
                _ => { }
            }
            if param == Params::ToggleOverview {
                let on = params.get_bool(Params::ToggleOverview)?;
                for (_, v) in self.managers.iter_mut() {
                    v.set_fov_overview(on);
                    v.invalidate_blocking_undistortion();
                }
            }
            if param == Params::Interpolation {
                self.managers.clear();
                manager_cache.lock().clear();
            }
        }

        Ok(())
    }
}

pub fn hash_string(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}

impl std::str::FromStr for Params {
    type Err = serde_json::Error;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(&format!("\"{}\"", s))
    }
}
impl ToString for Params {
    fn to_string(&self) -> String {
        format!("{:?}", self)
    }
}

#[macro_export]
macro_rules! define_params {
    ($name:ident {
        strings: [ $($str_enum:ident  => $str_field:ident: $str_host_type:ty,)* ],
        bools:   [ $($bool_enum:ident => $bool_field:ident: $bool_host_type:ty,)* ],
        f64s:    [ $($f64_enum:ident  => $f64_field:ident: $f64_host_type:ty,)* ],
        i32s:    [ $($i32_enum:ident  => $i32_field:ident: $i32_host_type:ty,)* ],

        get_string:  $gstr_s:ident   $gstr_p:ident                    $gstr_block:block,
        set_string:  $sstr_s:ident   $sstr_p:ident,   $sstr_v:ident   $sstr_block:block,
        get_bool:    $gbool_s:ident  $gbool_p:ident                   $gbool_block:block,
        set_bool:    $sbool_s:ident  $sbool_p:ident,  $sbool_v:ident  $sbool_block:block,
        get_f64:     $gf64_s:ident   $gf64_p:ident                    $gf64_block:block,
        set_f64:     $sf64_s:ident   $sf64_p:ident,   $sf64_v:ident   $sf64_block:block,
        get_i32:     $gi32_s:ident   $gi32_p:ident                    $gi32_block:block,
        set_i32:     $si32_s:ident   $si32_p:ident,   $si32_v:ident   $si32_block:block,
        set_label:   $slabel_s:ident $slabel_p:ident, $slabel_v:ident $slabel_block:block,
        set_hint:    $shint_s:ident  $shint_p:ident,  $shint_v:ident  $shint_block:block,
        set_enabled: $sen_s:ident    $sen_p:ident,    $sen_v:ident    $sen_block:block,
        get_bool_at_time: $gtbool_s:ident  $gtbool_p:ident, $gtbool_t:ident                $gtbool_block:block,
        get_f64_at_time:  $gtf64_s:ident   $gtf64_p:ident,  $gtf64_t:ident                 $gtf64_block:block,
        set_f64_at_time:  $stf64_s:ident  $stf64_p:ident,  $stf64_t:ident, $stf64_v:ident $stf64_block:block,
        is_keyframed: $iskeyframe_s:ident  $iskeyframe_p:ident $iskeyframe_block:block,
        get_keyframes: $gkeyframes_s:ident $gkeyframes_p:ident $gkeyframes_block:block,
        clear_keyframes: $clr_s:ident      $clr_p:ident $clr_block:block,

        $($additional_fields:ident: $additional_fields_t:ty,)*
    }) => {
        #[derive(Default)]
        pub struct ParamsAdditionalFields {
            $( pub $additional_fields: $additional_fields_t, )*
        }
        pub struct $name {
            $( $str_field: $str_host_type, )*
            $( $bool_field: $bool_host_type, )*
            $( $f64_field: $f64_host_type, )*
            $( $i32_field: $i32_host_type, )*

            pub fields: ParamsAdditionalFields,
        }
        impl GyroflowPluginParams for $name {
            fn get_string(&self, param: Params) -> $crate::PluginResult<String> {
                let $gstr_s = &self.fields;
                match param {
                    $( Params::$str_enum => { let $gstr_p = &self.$str_field; $gstr_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_string(&mut self, param: Params, value: &str) -> $crate::PluginResult<()> {
                let mut $sstr_s = &mut self.fields;
                match param {
                    $( Params::$str_enum => { let $sstr_p = &mut self.$str_field; let $sstr_v = value; $sstr_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_bool(&self, param: Params) -> $crate::PluginResult<bool> {
                let $gbool_s = &self.fields;
                match param {
                    $( Params::$bool_enum => { let $gbool_p = &self.$bool_field; $gbool_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_bool(&mut self, param: Params, value: bool) -> $crate::PluginResult<()> {
                let mut $sbool_s = &mut self.fields;
                match param {
                    $( Params::$bool_enum => { let $sbool_p = &mut self.$bool_field; let $sbool_v = value; $sbool_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_f64(&self, param: Params) -> $crate::PluginResult<f64> {
                let $gf64_s = &self.fields;
                match param {
                    $( Params::$f64_enum => { let $gf64_p = &self.$f64_field; $gf64_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_f64(&mut self, param: Params, value: f64) -> $crate::PluginResult<()> {
                let mut $sf64_s = &mut self.fields;
                match param {
                    $( Params::$f64_enum => { let $sf64_p = &mut self.$f64_field; let $sf64_v = value; $sf64_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_i32(&self, param: Params) -> $crate::PluginResult<i32> {
                let $gi32_s = &self.fields;
                match param {
                    $( Params::$i32_enum => { let $gi32_p = &self.$i32_field; $gi32_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_i32(&mut self, param: Params, value: i32) -> $crate::PluginResult<()> {
                let mut $si32_s = &mut self.fields;
                match param {
                    $( Params::$i32_enum => { let $si32_p = &mut self.$i32_field; let $si32_v = value; $si32_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_label(&mut self, param: Params, label: &str) -> $crate::PluginResult<()> {
                let mut $slabel_s = &mut self.fields;
                let $slabel_v = label;
                match param {
                    $( Params::$str_enum  => { let $slabel_p = &mut self.$str_field;  $slabel_block }, )*
                    $( Params::$bool_enum => { let $slabel_p = &mut self.$bool_field; $slabel_block }, )*
                    $( Params::$f64_enum  => { let $slabel_p = &mut self.$f64_field;  $slabel_block }, )*
                    $( Params::$i32_enum  => { let $slabel_p = &mut self.$i32_field;  $slabel_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn language_selection(&self) -> i32 {
                $( if Params::$i32_enum == Params::Language {
                    return self.get_i32(Params::Language).unwrap_or(0);
                } )*
                0
            }
            fn set_hint(&mut self, param: Params, hint: &str) -> $crate::PluginResult<()> {
                let mut $shint_s = &mut self.fields;
                let $shint_v = hint;
                match param {
                    $( Params::$str_enum  => { let $shint_p = &mut self.$str_field;  $shint_block }, )*
                    $( Params::$bool_enum => { let $shint_p = &mut self.$bool_field; $shint_block }, )*
                    $( Params::$f64_enum  => { let $shint_p = &mut self.$f64_field;  $shint_block }, )*
                    $( Params::$i32_enum  => { let $shint_p = &mut self.$i32_field;  $shint_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_enabled(&mut self, param: Params, enabled: bool) -> $crate::PluginResult<()> {
                let mut $sen_s = &mut self.fields;
                let $sen_v = enabled;
                match param {
                    $( Params::$str_enum  => { let $sen_p = &mut self.$str_field;  $sen_block }, )*
                    $( Params::$bool_enum => { let $sen_p = &mut self.$bool_field; $sen_block }, )*
                    $( Params::$f64_enum  => { let $sen_p = &mut self.$f64_field;  $sen_block }, )*
                    $( Params::$i32_enum  => { let $sen_p = &mut self.$i32_field;  $sen_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_f64_at_time(&self, param: Params, time: TimeType) -> $crate::PluginResult<f64> {
                let $gtf64_s = &self.fields;
                match param {
                    $( Params::$f64_enum => { let $gtf64_p = &self.$f64_field; let $gtf64_t = time; $gtf64_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_bool_at_time(&self, param: Params, time: TimeType) -> $crate::PluginResult<bool> {
                let $gtbool_s = &self.fields;
                match param {
                    $( Params::$bool_enum => { let $gtbool_p = &self.$bool_field; let $gtbool_t = time; $gtbool_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn clear_keyframes(&mut self, param: Params) -> $crate::PluginResult<()> {
                let mut $clr_s = &mut self.fields;
                match param {
                    $( Params::$f64_enum => { let $clr_p = &mut self.$f64_field; $clr_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn is_keyframed(&self, param: Params) -> bool {
                let $iskeyframe_s = &self.fields;
                match param {
                    $( Params::$f64_enum => { let $iskeyframe_p = &self.$f64_field; $iskeyframe_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn get_keyframes(&self, param: Params) -> Vec<(TimeType, f64)> {
                let $gkeyframes_s = &self.fields;
                match param {
                    $( Params::$f64_enum => { let $gkeyframes_p = &self.$f64_field; $gkeyframes_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
            fn set_f64_at_time(&mut self, param: Params, time: TimeType, value: f64) -> $crate::PluginResult<()> {
                let mut $stf64_s = &mut self.fields;
                match param {
                    $( Params::$f64_enum => { let $stf64_p = &mut self.$f64_field; let $stf64_t = time; let $stf64_v = value; $stf64_block }, )*
                    _ => panic!("Wrong parameter type"),
                }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// GYROFLOW_FP_DNG_DIR=<folder of a SIGMA fp CinemaDNG take recorded with fpSup's Gyro2>
    #[test]
    #[ignore = "requires a SIGMA fp CinemaDNG take with embedded gyro data"]
    fn sigma_fp_cinemadng_loads_and_hands_off() {
        let dir = std::env::var("GYROFLOW_FP_DNG_DIR").expect("set GYROFLOW_FP_DNG_DIR");
        let mut frames: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
            .filter(|p| cdng::is_dng_path(&p.to_string_lossy())).collect();
        frames.sort();
        // Any frame of the take selects the whole take
        let path = frames[frames.len() / 2].to_string_lossy().into_owned();
        let stab = StabilizationManager::default();
        GyroflowPluginBaseInstance::load_cinemadng(&stab, &path, &fsg2::Options::default()).unwrap();
        {
            let params = stab.params.read();
            assert_eq!(params.frame_count, frames.len());
            assert!(params.fps > 0.0 && params.size.0 > 0 && params.size.1 > 0);
            let gyro = stab.gyro.read();
            assert!(gyro.file_metadata.read().has_accurate_timestamps);
            assert!(gyro.quaternions.len() > frames.len());
            assert_eq!(stab.input_file.read().url, filesystem::path_to_url(&path));
        }

        // The app gets the parsed data, and the project reloads in the plugin without the DNGs' private data
        let project = handoff::project_data(&stab, std::path::Path::new(&path)).unwrap();
        assert!(StabilizationManager::project_has_motion_data(project.as_bytes()));
        let reloaded = StabilizationManager::default();
        let mut is_preset = false;
        reloaded.import_gyroflow_data(project.as_bytes(), true, None, |_| (), Arc::new(AtomicBool::new(false)), &mut is_preset, true).unwrap();
        assert_eq!(reloaded.gyro.read().quaternions.len(), stab.gyro.read().quaternions.len());

        // A take shot on a lens without contacts gets a camera matrix for every frame from the manual focal
        if stab.gyro.read().file_metadata.read().lens_params.is_empty() {
            let manual = StabilizationManager::default();
            let lens = fsg2::Options { manual_focal_mm: Some(35.0), ..Default::default() };
            GyroflowPluginBaseInstance::load_cinemadng(&manual, &path, &lens).unwrap();
            let gyro = manual.gyro.read();
            let md = gyro.file_metadata.read();
            assert_eq!(md.lens_params.len(), frames.len());
            let first = md.lens_params.values().next().unwrap();
            println!("manual 35 mm: focal {:?}, pixel focal {:?}, coefficients {:?}", first.focal_length, first.pixel_focal_length, first.distortion_coefficients);
            assert_eq!(first.focal_length, Some(35.0));
            drop(md); drop(gyro);
            let sensor = manual_lens::clip_sensor_width_mm(&manual).unwrap();
            println!("sensor width from the frames: {sensor:.2} mm");
            assert!((30.0..37.0).contains(&sensor));
        }
    }

    #[test]
    fn generic_profile_applies_when_switched_on() {
        use manual_lens::ManualLens;
        let dng = "C:/take/A001_000001.DNG";
        let mut params = TestParams::default();
        params.strings.insert(Params::ProjectPath, dng.into());
        params.bools.insert(Params::ManualDistortionAuto, true);
        params.f64s.insert(Params::ManualFocalLength, 80.0);
        params.f64s.insert(Params::ManualSensorWidth, 36.0);
        assert_eq!(GyroflowPluginBaseInstance::manual_lens(&params, dng), None, "off by default");
        let off_key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();

        params.bools.insert(Params::ManualLens, true);
        assert_eq!(GyroflowPluginBaseInstance::manual_lens(&params, dng), Some(ManualLens { focal_mm: 80.0, corner: None, sensor_width_mm: 36.0, squeeze: 1.0, direction: gyroflow_core::generic_lens::SqueezeDirection::Horizontal }));
        let on_key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();
        assert_ne!(on_key, off_key, "switching it on loads the clip again");

        params.bools.insert(Params::ManualDistortionAuto, false);
        params.f64s.insert(Params::ManualDistortion, -5.0);
        assert_eq!(GyroflowPluginBaseInstance::manual_lens(&params, dng).unwrap().corner, Some(-0.05));
        assert_ne!(GyroflowPluginBaseInstance::stab_key(&params).unwrap(), on_key, "a change loads the clip again");

        // Anamorphic: a squeeze from the menu or Custom, along either axis of the sensor
        use gyroflow_core::generic_lens::SqueezeDirection;
        let spherical_key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();
        params.i32s.insert(Params::ManualSqueeze, 3);
        assert_eq!(GyroflowPluginBaseInstance::manual_squeeze(&params), (1.5, SqueezeDirection::Horizontal));
        let squeezed_key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();
        assert_ne!(squeezed_key, spherical_key, "a squeeze loads the clip again");
        params.i32s.insert(Params::ManualSqueezeDirection, 1);
        assert_eq!(GyroflowPluginBaseInstance::manual_lens(&params, dng).unwrap().stretch(), (1.0, 1.5), "Vertiscope de-squeezes the recorded height");
        assert_ne!(GyroflowPluginBaseInstance::stab_key(&params).unwrap(), squeezed_key, "so does the direction");
        params.i32s.insert(Params::ManualSqueeze, manual_lens::SQUEEZE_OPTIONS.len() as i32);
        params.f64s.insert(Params::ManualCustomSqueeze, 1.42);
        assert_eq!(GyroflowPluginBaseInstance::manual_squeeze(&params).0, 1.42);
        params.f64s.insert(Params::ManualCustomSqueeze, 3.0);
        assert_eq!(GyroflowPluginBaseInstance::manual_squeeze(&params).0, 2.0, "clamped like the stretch controls");

        assert!(GyroflowPluginBaseInstance::manual_lens(&params, "C:/clip/A001.MP4").is_some(), "any clip");
        assert!(GyroflowPluginBaseInstance::manual_lens(&params, "C:/clip/A001.gyroflow").is_some(), "over a project's lens");
        params.strings.insert(Params::EmbeddedLensProfile, "{\"calibrated_by\":\"me\"}".into());
        assert!(GyroflowPluginBaseInstance::manual_lens(&params, dng).is_some(), "over a loaded lens profile");
    }

    /// Parameters as a host keeps them, none keyframed
    #[derive(Default, Clone)]
    struct TestParams {
        strings: HashMap<Params, String>,
        bools: HashMap<Params, bool>,
        f64s: HashMap<Params, f64>,
        i32s: HashMap<Params, i32>,
        enabled: HashMap<Params, bool>,
    }
    impl GyroflowPluginParams for TestParams {
        fn set_enabled(&mut self, p: Params, enabled: bool) -> PluginResult<()> { self.enabled.insert(p, enabled); Ok(()) }
        fn set_label(&mut self, _: Params, _: &str) -> PluginResult<()> { Ok(()) }
        fn set_hint(&mut self, _: Params, _: &str) -> PluginResult<()> { Ok(()) }
        fn language(&self) -> InspectorLanguage { InspectorLanguage::English }
        fn set_f64(&mut self, p: Params, v: f64) -> PluginResult<()> { self.f64s.insert(p, v); Ok(()) }
        fn get_f64(&self, p: Params) -> PluginResult<f64> {
            if p == Params::RollingShutterReadout {
                return self.f64s.get(&p).copied().ok_or_else(|| "not set".into());
            }
            Ok(self.f64s.get(&p).copied().unwrap_or_default())
        }
        fn get_f64_at_time(&self, p: Params, _: TimeType) -> PluginResult<f64> { self.get_f64(p) }
        fn set_bool(&mut self, p: Params, v: bool) -> PluginResult<()> { self.bools.insert(p, v); Ok(()) }
        fn get_bool(&self, p: Params) -> PluginResult<bool> {
            if matches!(p, Params::RollingShutterCompensation | Params::RollingShutterCompensationOnly | Params::DistortionAwareBorder) {
                return self.bools.get(&p).copied().ok_or_else(|| "not set".into());
            }
            Ok(self.bools.get(&p).copied().unwrap_or_default())
        }
        fn get_bool_at_time(&self, p: Params, _: TimeType) -> PluginResult<bool> { self.get_bool(p) }
        fn set_string(&mut self, p: Params, v: &str) -> PluginResult<()> { self.strings.insert(p, v.into()); Ok(()) }
        fn get_string(&self, p: Params) -> PluginResult<String> { Ok(self.strings.get(&p).cloned().unwrap_or_default()) }
        fn set_i32(&mut self, p: Params, v: i32) -> PluginResult<()> { self.i32s.insert(p, v); Ok(()) }
        fn get_i32(&self, p: Params) -> PluginResult<i32> { self.i32s.get(&p).copied().ok_or_else(|| "not set".into()) }
        fn is_keyframed(&self, _: Params) -> bool { false }
        fn get_keyframes(&self, _: Params) -> Vec<(TimeType, f64)> { Vec::new() }
        fn clear_keyframes(&mut self, _: Params) -> PluginResult<()> { Ok(()) }
        fn set_f64_at_time(&mut self, _: Params, _: TimeType, _: f64) -> PluginResult<()> { Ok(()) }
    }

    type Cache = Mutex<LruCache<String, Arc<StabilizationManager>>>;

    fn cache() -> Cache {
        Mutex::new(LruCache::new(std::num::NonZeroUsize::new(8).unwrap()))
    }
    fn params() -> TestParams {
        let mut params = TestParams::default();
        params.strings.insert(Params::ProjectPath, format!("D:/clips/{}.gyroflow", fastrand::u64(..)));
        params.strings.insert(Params::InstanceId, format!("{}", fastrand::u64(..)));
        params.f64s.insert(Params::Smoothness, 50.0);
        params
    }
    /// An instance with a stabilization set up for `params` in `cache`, as if it loaded it
    fn loaded(params: &mut TestParams, cache: &Cache, ever_changed: bool) -> (GyroflowPluginBaseInstance, Arc<StabilizationManager>) {
        let mut inst = GyroflowPluginBaseInstance { ever_changed, ..Default::default() };
        let stab = StabilizationManager::default();
        GyroflowPluginBaseInstance::setup_renderer(params, &stab);
        inst.configure(params, &stab, (0, 0), false).unwrap();
        let stab = Arc::new(stab);
        let key = GyroflowPluginBaseInstance::stab_key(params).unwrap();
        cache.lock().put(key.clone(), stab.clone());
        inst.managers.put(key, stab.clone());
        (inst, stab)
    }
    fn reads_from(stab: &StabilizationManager, inst: &GyroflowPluginBaseInstance) -> bool {
        keyframe_provider(stab).is_some_and(|x| Arc::ptr_eq(&x, &inst.keyframable_params))
    }
    fn id(params: &TestParams) -> String {
        params.get_string(Params::InstanceId).unwrap()
    }

    #[test]
    fn lens_horizontal_stretch_initializes_presets_and_custom_values() {
        let mut params = params();
        // The supplied Sony ILCE-9M3 / Aivascope profile uses 1.5.
        let stab = StabilizationManager::default();
        stab.load_lens_profile(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, stab.lens.read().input_horizontal_stretch).unwrap();
        assert_eq!(params.get_i32(Params::SqueezeRatio).unwrap(), 4);
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.5);
        let mut inst = GyroflowPluginBaseInstance {
            original_video_size: (5760, 2160),
            timeline_size: (1920, 1080),
            ..Default::default()
        };
        // Fitted to the 16:9 timeline the 8:3 clip is letterboxed; de-squeezed, the timeline shows 2/3 of its width
        inst.update_squeeze_border(&mut params);
        let border: serde_json::Value = serde_json::from_str(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap();
        assert_eq!(border["w"], 3840.0);
        assert_eq!(border["x"], 960.0);
        assert_eq!(border["h"], 2160.0);
        // Scaled to fill its height, 4/9 of it
        inst.host_scaling = HostScaling::Crop;
        inst.update_squeeze_border(&mut params);
        let border: serde_json::Value = serde_json::from_str(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap();
        assert_eq!(border["w"], 2560.0);
        assert_eq!(border["x"], 1600.0);
        inst.host_scaling = HostScaling::Fit;

        // Rendering setup must preserve a subsequent manual override.
        params.set_i32(Params::SqueezeRatio, 10).unwrap();
        params.set_f64(Params::CustomSqueezeRatio, 1.47).unwrap();
        stab.init_from_video_data(1000.0, 24.0, 24, (5760, 2160));
        inst.configure(&mut params, &stab, (1920, 1080), false).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.47);

        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.42).unwrap();
        assert_eq!(params.get_i32(Params::SqueezeRatio).unwrap(), 10);
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.42);
        // Returning to a spherical lens clears the previous anamorphic value.
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.0).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.0);
        for (input, expected) in [(f64::NAN, 1.0), (0.0, 1.0), (-1.0, 1.0), (3.0, 2.0)] {
            GyroflowPluginBase::set_input_horizontal_stretch(&mut params, input).unwrap();
            assert_eq!(GyroflowPluginBase::get_squeeze(&params), expected);
        }
    }

    #[test]
    fn vertical_lens_stretch_initializes_and_preserves_manual_values() {
        let mut params = params();
        let stab = StabilizationManager::default();
        stab.load_lens_profile(include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json")).unwrap();
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, stab.lens.read().input_horizontal_stretch).unwrap();
        GyroflowPluginBase::set_input_vertical_stretch(&mut params, stab.lens.read().input_vertical_stretch).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.0);
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.5);
        assert_eq!(params.get_i32(Params::VerticalSqueezeRatio).unwrap(), 4);
        assert_eq!(params.enabled[&Params::InputVerticalStretch], false);

        let mut inst = GyroflowPluginBaseInstance { fixed_output_size: true, ..Default::default() };
        assert!(inst.keep_clip_frame(&params, (3840, 2160), 270.0, (1080, 1920)));
        assert_eq!(inst.output_size_for(&params, (3840, 2160), 270.0, (1080, 1920)), (2160, 3840));
        let key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();
        params.set_i32(Params::VerticalSqueezeRatio, 10).unwrap();
        params.set_f64(Params::InputVerticalStretch, 1.42).unwrap();
        assert_ne!(key, GyroflowPluginBaseInstance::stab_key(&params).unwrap());
        stab.init_from_video_data(1000.0, 24.0, 24, (3840, 2160));
        inst.configure(&mut params, &stab, (1080, 1920), false).unwrap();
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.42);
        assert_eq!(stab.params.read().size, (3840, 2160));
        assert_eq!(stab.lens.read().input_vertical_stretch, 1.0);
        assert_eq!(stab.lens.read().input_horizontal_stretch, 1.0);

        // Loading a spherical profile resets the editable value; absent values
        // from older hosts/projects and invalid values use the neutral stretch.
        for (input, expected) in [(1.0, 1.0), (f64::NAN, 1.0), (0.0, 1.0), (-1.0, 1.0), (3.0, 2.0)] {
            GyroflowPluginBase::set_input_vertical_stretch(&mut params, input).unwrap();
            assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), expected);
        }
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&TestParams::default()), 1.0);
    }

    #[test]
    fn anamorphic_quarter_turn_preserves_squeezed_pixel_proportions() {
        for lens in [include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json"), include_str!("../tests/fixtures/sony_aivascope_1_5x.json")] {
            for rotation in [0.0, 90.0, 180.0, 270.0] {
                for correction in [0.0, 100.0] {
                    let mut params = params();
                    params.set_f64(Params::Rotation, rotation).unwrap();
                    params.set_f64(Params::InputRotation, rotation).unwrap();
                    params.set_f64(Params::Fov, 1.0).unwrap();
                    params.set_f64(Params::LensCorrectionStrength, correction).unwrap();
                    let stab = StabilizationManager::default();
                    stab.init_from_video_data(1000.0, 24.0, 24, (3840, 2160));
                    stab.load_lens_profile(lens).unwrap();
                    GyroflowPluginBase::set_input_horizontal_stretch(&mut params, stab.lens.read().input_horizontal_stretch).unwrap();
                    GyroflowPluginBase::set_input_vertical_stretch(&mut params, stab.lens.read().input_vertical_stretch).unwrap();
                    let mut inst = GyroflowPluginBaseInstance { fixed_output_size: true, framebuffer_inverted: true, ..Default::default() };
                    let size = GyroflowPluginBase::rotated_size((384, 216), rotation);
                    inst.configure(&mut params, &stab, size, true).unwrap();
                    let geometry = GyroflowPluginBase::render_geometry((3840, 2160), rotation, size, size, false, true, true);
                    let buffers = Buffers {
                        input: BufferDescription { size: (size.0, size.1, size.0 * 4), rect: Some(geometry.src_rect), rotation: Some(geometry.kernel_rotation as f32), ..Default::default() },
                        output: BufferDescription { size: (size.0, size.1, size.0 * 4), rect: geometry.out_rect, ..Default::default() },
                    };
                    let frame = stab.stabilization.read().get_frame_transform_at::<RGBA8>(0, None, &buffers);
                    let kp = frame.kernel_params;
                    let cp = ComputeParams::from_manager(&stab);
                    let out_c = [kp.output_width as f32 / 2.0, kp.output_height as f32 / 2.0].into();
                    let out_f = [kp.f[0] / kp.fov, kp.f[1] / kp.fov].into();
                    let map = |x, y| Stabilization::undistort_coord([x, y].into(), &kp, &frame.matrices, &cp.distortion_model, None, &[], &out_c, &out_f).unwrap();
                    let x = size.0 as f32 / 2.0;
                    let y = size.1 as f32 / 2.0;
                    let horizontal = map(x + 2.0, y) - map(x - 2.0, y);
                    let vertical = map(x, y + 2.0) - map(x, y - 2.0);
                    let ratio = horizontal.norm() / vertical.norm();
                    assert!((ratio - 1.0).abs() < 0.002, "rotation {rotation}: pixel aspect changed to {ratio}");
                    assert!(horizontal.dot(&vertical).abs() / (horizontal.norm() * vertical.norm()) < 0.002);
                }
            }
        }
    }

    #[test]
    fn vertical_presets_custom_edits_and_slider_only_restore() {
        let cache = cache();
        let mut inst = GyroflowPluginBaseInstance::default();
        let mut params = params();
        // An instance saved by the slider-only build has no dropdown value.
        params.set_f64(Params::InputVerticalStretch, 1.5).unwrap();
        inst.update_loaded_state(&mut params, true);
        assert_eq!(params.get_i32(Params::VerticalSqueezeRatio).unwrap(), 4);
        assert!(!params.enabled[&Params::InputVerticalStretch]);
        for (index, stretch) in ANAMORPHIC_SQUEEZE_OPTIONS.into_iter().enumerate() {
            params.set_i32(Params::VerticalSqueezeRatio, index as i32).unwrap();
            inst.param_changed(&mut params, &cache, Params::VerticalSqueezeRatio, true).unwrap();
            assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), stretch);
            assert!(!params.enabled[&Params::InputVerticalStretch]);
        }
        params.set_i32(Params::VerticalSqueezeRatio, 10).unwrap();
        inst.param_changed(&mut params, &cache, Params::VerticalSqueezeRatio, true).unwrap();
        assert!(params.enabled[&Params::InputVerticalStretch]);
        params.set_f64(Params::InputVerticalStretch, 1.42).unwrap();
        inst.param_changed(&mut params, &cache, Params::InputVerticalStretch, true).unwrap();
        inst.update_loaded_state(&mut params, true);
        assert_eq!(params.get_i32(Params::VerticalSqueezeRatio).unwrap(), 10);
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.42);
        assert!(params.enabled[&Params::InputVerticalStretch]);
        params.set_i32(Params::VerticalSqueezeRatio, 4).unwrap();
        inst.param_changed(&mut params, &cache, Params::VerticalSqueezeRatio, true).unwrap();
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.5);
        params.set_i32(Params::VerticalSqueezeRatio, 10).unwrap();
        inst.param_changed(&mut params, &cache, Params::VerticalSqueezeRatio, true).unwrap();
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.42);
        GyroflowPluginBase::set_input_vertical_stretch(&mut params, 1.0).unwrap();
        assert_eq!(params.get_i32(Params::VerticalSqueezeRatio).unwrap(), 0);
        assert!(!params.enabled[&Params::InputVerticalStretch]);
    }

    #[test]
    fn ofx_load_preserves_recorded_bounds_on_both_axes() {
        {
            for (lens, rotation, timeline, expected_input) in [
                (include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json"), 270.0, (3240, 3840), (540, 0, 2160, 3840)),
                (include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json"), 90.0, (1080, 1920), (0, 0, 1080, 1920)),
                (include_str!("../tests/fixtures/sony_aivascope_1_5x.json"), 0.0, (1920, 1080), (0, 0, 1920, 1080)),
            ] {
                let mut params = params();
                params.set_f64(Params::InputRotation, rotation).unwrap();
                params.set_f64(Params::Fov, 1.0).unwrap();
                params.set_i32(Params::Interpolation, 2).unwrap();
                params.set_bool(Params::IncludeProjectData, true).unwrap();
                params.set_string(Params::ProjectData, &serde_json::json!({
                    "version": 4,
                    "video_info": { "width": 3840, "height": 2160, "rotation": rotation, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
                    "calibration_data": serde_json::from_str::<serde_json::Value>(lens).unwrap(),
                }).to_string()).unwrap();
                // Match OFX's actual host contract: the pixels have not been
                // desqueezed before entering the plugin, including on Color/Edit.
                let mut inst = GyroflowPluginBaseInstance {
                    fixed_output_size: true,
                    framebuffer_inverted: true,
                    anamorphic_adjust_size: false,
                    reload_values_from_project: true,
                    ..Default::default()
                };
                let stab = inst.stab_manager(&mut params, &cache(), timeline, false).unwrap();
                assert_eq!(stab.params.read().size, (3840, 2160));
                assert_eq!(inst.original_video_size, (3840, 2160));
                let geometry = GyroflowPluginBase::render_geometry(stab.params.read().size, rotation, timeline, timeline, false, true, true);
                assert_eq!(geometry.src_rect, expected_input);
                assert_eq!(geometry.out_rect, Some(expected_input));
                let actual = stab.params.read().output_size;
                let expected = inst.output_size_for(&params, (3840, 2160), rotation, timeline);
                // The core may uniformly resize its virtual canvas to the input;
                // its aspect, not its absolute dimensions, defines pixel sampling.
                assert!(((actual.0 as f64 / actual.1 as f64) / (expected.0 as f64 / expected.1 as f64) - 1.0).abs() < 0.001);
                {
                    // Real CPU sampling, with black pillarboxes in Resolve's input
                    // buffer. A source-rectangle error samples those bars as video.
                    let size = (timeline.0 / 10, timeline.1 / 10, timeline.0 / 10 * 4);
                    let geometry = GyroflowPluginBase::render_geometry((3840, 2160), rotation, (size.0, size.1), (size.0, size.1), false, true, true);
                    let (x, y, w, h) = geometry.src_rect; let (x, y) = (x as usize, y as usize);
                    let mut input = vec![0u8; size.2 * size.1];
                    for row in y..y + h {
                        input[row * size.2 + x * 4..row * size.2 + (x + w) * 4].fill(255);
                    }
                    let mut output = vec![0u8; input.len()];
                    stab.stabilization.write().set_device(-1);
                    stab.process_pixels::<RGBA8>(0, None, &mut Buffers {
                        input: BufferDescription { size, rect: Some(geometry.src_rect), rotation: Some(geometry.kernel_rotation as f32), data: BufferSource::Cpu { buffer: &mut input }, texture_copy: false },
                        output: BufferDescription { size, rect: geometry.out_rect, data: BufferSource::Cpu { buffer: &mut output }, ..Default::default() },
                    }).unwrap();
                    // Ignore the outermost interpolation footprint, checking both
                    // edges and the interior all the way up and down the image.
                    for row in y + 2..y + h - 2 {
                        for col in x + 2..x + w - 2 {
                            assert!(output[row * size.2 + col * 4] > 240, "sampled black host border at {col},{row}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cpu_reads_a_clip_scaled_to_fill_the_buffer() {
        // A 16:9 clip scaled to fill a 2.4:1 timeline (Resolve's "Scale full frame with crop"): its rect in the buffer
        // reaches above and below it. The core maps the whole rect and reads only the rows inside the buffer
        let mut params = params();
        params.set_f64(Params::Fov, 1.0).unwrap();
        params.set_i32(Params::Interpolation, 2).unwrap();
        params.set_bool(Params::IncludeProjectData, true).unwrap();
        params.set_string(Params::ProjectData, &serde_json::json!({
            "version": 4,
            "video_info": { "width": 3840, "height": 2160, "rotation": 0.0, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
            "calibration_data": serde_json::from_str::<serde_json::Value>(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap(),
        }).to_string()).unwrap();
        let mut inst = GyroflowPluginBaseInstance { fixed_output_size: true, framebuffer_inverted: true, anamorphic_adjust_size: false, reload_values_from_project: true, ..Default::default() };
        let stab = inst.stab_manager(&mut params, &cache(), (5184, 2160), false).unwrap();
        stab.set_output_size(3840, 2160);
        let size = (518, 216, 518 * 4);
        let geometry = GyroflowPluginBase::render_geometry_scaled((3840, 2160), 0.0, (size.0, size.1), (size.0, size.1), false, true, true, HostScaling::Crop);
        assert_eq!(geometry.src_rect, (0, -37, 518, 291));
        // The top half of the buffer white, the bottom black
        let mut input = vec![0u8; size.2 * size.1];
        input[..size.2 * size.1 / 2].fill(255);
        let mut output = vec![0u8; input.len()];
        stab.stabilization.write().set_device(-1);
        stab.process_pixels::<RGBA8>(0, None, &mut Buffers {
            input: BufferDescription { size, rect: Some(geometry.src_rect), rotation: Some(geometry.kernel_rotation as f32), data: BufferSource::Cpu { buffer: &mut input }, texture_copy: false },
            output: BufferDescription { size, rect: geometry.out_rect, data: BufferSource::Cpu { buffer: &mut output }, ..Default::default() },
        }).unwrap();
        // Drawn back into the same rect, each row lands where it was: no squash, no rows of the bars or past the buffer
        let at = |row: usize, col: usize| output[row * size.2 + col * 4];
        for col in [20, size.0 / 2, size.0 - 20] {
            for row in 4..size.1 / 2 - 4 { assert!(at(row, col) > 240, "white row {row} at {col}: {}", at(row, col)); }
            for row in size.1 / 2 + 4..size.1 - 4 { assert!(at(row, col) < 15, "black row {row} at {col}: {}", at(row, col)); }
        }
    }

    #[test]
    fn zoom_fits_the_part_of_a_cropped_clip_in_the_buffer() {
        // The 1.5x Sony clip, 3840x2160 recorded, scaled to fill a 5184x2160 timeline and de-squeezed after: the buffer
        // holds rows 280..1880 (1600 of them) and the timeline shows 2560x1600 of the clip. Without motion the zoom
        // lands on that window, not on the whole frame, whose rows outside the buffer Resolve cropped
        let fov_for = |scaling: HostScaling| {
            let mut params = params();
            params.set_i32(Params::Interpolation, 2).unwrap();
            params.set_bool(Params::IncludeProjectData, true).unwrap();
            params.set_string(Params::ProjectData, &serde_json::json!({
                "version": 4,
                "video_info": { "width": 3840, "height": 2160, "rotation": 0.0, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
                "calibration_data": serde_json::from_str::<serde_json::Value>(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap(),
            }).to_string()).unwrap();
            let mut inst = GyroflowPluginBaseInstance { fixed_output_size: true, framebuffer_inverted: true, anamorphic_adjust_size: false, reload_values_from_project: true,
                crop_to_timeline_window: true, host_scaling: scaling, timeline_size: (5184, 2160), ..Default::default() };
            let c = cache();
            let mut stab = inst.stab_manager(&mut params, &c, (5184, 2160), false).unwrap();
            if scaling == HostScaling::Crop {
                // Filling the timeline, a loaded profile leaves the stretch at none (see `lens_stretch_for`): set by hand here
                assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.0);
                GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.5).unwrap();
                stab = inst.stab_manager(&mut params, &c, (5184, 2160), false).unwrap();
            }
            assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.5);
            let window = inst.source_window(&params, (3840, 2160), (5184, 2160));
            assert_eq!(stab.params.read().source_window, window);
            stab.recompute_blocking();
            let p = stab.params.read();
            (p.output_size, p.fovs.first().copied().unwrap_or(1.0), window)
        };
        let (output, fov, window) = fov_for(HostScaling::Crop);
        let band = 2160.0 / (5184.0 / 3840.0 * 2160.0);
        assert!(window.is_some_and(|w| (w.3 - band).abs() < 1e-3), "{window:?}");
        // The window's aspect, 2560x1600; fitted in the band of rows by its height, the core's fov (of the frame's width) is 2/3
        assert!((output.0 as f64 / output.1 as f64 - 1.6).abs() < 0.01, "{output:?}");
        assert!((fov - 2.0 / 3.0).abs() < 0.01, "fov {fov}");
        // Fitted, the whole frame is there: the 16:9 clip, de-squeezed, overflows the timeline's width only, and the
        // zoom fits that window, all of the frame's height, 90% of its width
        let (_, fov_fit, window_fit) = fov_for(HostScaling::Fit);
        assert_eq!(window_fit, None);
        assert!((fov_fit - 0.9).abs() < 0.01, "fov {fov_fit}");
    }

    #[test]
    fn anamorphic_stabilizes_to_the_timeline_window() {
        // Vertical 1.5x: 3840x2160 recorded, turned to 2160x3840, de-squeezed to 3240x3840 after the effect, of which a
        // 2880x3840 timeline shows the middle 2880: 1920 of the clip's 2160 columns
        let mut vparams = params();
        vparams.set_f64(Params::InputVerticalStretch, 1.5).unwrap();
        vparams.set_f64(Params::Rotation, 270.0).unwrap();
        let mut inst = GyroflowPluginBaseInstance { original_video_size: (3840, 2160), timeline_size: (2880, 3840), fixed_output_size: true, crop_to_timeline_window: true, ..Default::default() };
        let (fw, fh) = inst.timeline_window(&vparams).unwrap();
        assert!((fw - 1920.0 / 2160.0).abs() < 1e-9 && fh == 1.0, "{fw} {fh}");
        assert_eq!(inst.timeline_window_rect(&vparams, (360, 0, 2160, 3840)), (480, 0, 1920, 3840));
        assert_eq!(inst.output_size_for(&vparams, (3840, 2160), 270.0, (2880, 3840)), (1920, 3840));
        inst.pixel_focal_ratio = 1.5;
        assert_eq!(inst.output_size_for(&vparams, (3840, 2160), 270.0, (2880, 3840)), (4320, 3840));
        // A timeline as wide as the de-squeezed clip shows all of it
        inst.timeline_size = (3240, 3840);
        assert_eq!(inst.timeline_window(&vparams), None);
        assert_eq!(inst.timeline_window_rect(&vparams, (0, 0, 3240, 3840)), (0, 0, 3240, 3840));

        // Horizontal 1.5x in 16:9: 5760x2160 de-squeezed, the timeline shows 3840 of it, 2560 recorded columns
        let mut hparams = self::params();
        hparams.set_i32(Params::SqueezeRatio, 4).unwrap();
        let inst = GyroflowPluginBaseInstance { original_video_size: (3840, 2160), timeline_size: (1920, 1080), fixed_output_size: true, crop_to_timeline_window: true, ..Default::default() };
        assert_eq!(inst.timeline_window_rect(&hparams, (0, 0, 1920, 1080)), (320, 0, 1280, 1080));
        assert_eq!(inst.output_size_for(&hparams, (3840, 2160), 0.0, (1920, 1080)), (2560, 2160));
        // Hosts that don't pass the rect keep the whole clip frame
        let inst = GyroflowPluginBaseInstance { crop_to_timeline_window: false, ..inst };
        assert_eq!(inst.timeline_window(&hparams), None);
        assert_eq!(inst.output_size_for(&hparams, (3840, 2160), 0.0, (1920, 1080)), (3840, 2160));
    }

    #[test]
    fn anamorphic_window_follows_the_host_scaling() {
        // Sony FX5 with a 1.55x lens: 4992x3328 recorded (1.5:1), 7738x3328 de-squeezed (2.325:1), in a 5184x2160 timeline
        let mut params = params();
        params.set_i32(Params::SqueezeRatio, 10).unwrap();
        params.set_f64(Params::CustomSqueezeRatio, 1.55).unwrap();
        let mut inst = GyroflowPluginBaseInstance { original_video_size: (4992, 3328), timeline_size: (5184, 2160), fixed_output_size: true, crop_to_timeline_window: true, ..Default::default() };

        // Fitted, the clip is pillarboxed at 3240x2160 before the effect and 5022x2160 after the de-squeeze: still
        // narrower than the timeline, so all of it is shown, none of its height is cut
        let geometry = GyroflowPluginBase::render_geometry_scaled((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Fit);
        assert_eq!(geometry.src_rect, (972, 0, 3240, 2160));
        assert_eq!(inst.timeline_window(&params), None);
        assert_eq!(inst.timeline_window_rect(&params, geometry.out_rect.unwrap()), (972, 0, 3240, 2160));
        assert_eq!(inst.output_size_for(&params, (4992, 3328), 0.0, (5184, 2160)), (4992, 3328));

        // Scaled to fill, the clip is 5184x3456 before the effect, 648 rows above and below the buffer: the core maps
        // all of it and reads the rows inside. The de-squeeze widens that to 8035, of which the timeline shows 5184
        let geometry = GyroflowPluginBase::render_geometry_scaled((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Crop);
        assert_eq!(geometry.src_rect, (0, -648, 5184, 3456));
        assert_eq!(geometry.out_rect, Some((0, -648, 5184, 3456)));
        assert!(inst.set_host_scaling(&mut params, &Mutex::new(LruCache::new(std::num::NonZeroUsize::new(1).unwrap())), HostScaling::Crop));
        let (fw, fh) = inst.timeline_window(&params).unwrap();
        assert!((fw - 2160.0 * 2.4 / (3456.0 * 1.5 * 1.55)).abs() < 1e-9 && (fh - 2160.0 / 3456.0).abs() < 1e-9, "{fw} {fh}");
        // The window is inside the buffer, where the stabilized image is drawn
        assert_eq!(inst.timeline_window_rect(&params, geometry.out_rect.unwrap()), (919, 0, 3345, 2160));
        assert_eq!(inst.output_size_for(&params, (4992, 3328), 0.0, (5184, 2160)), (3221, 2080));

        // Of the clip only rows 648..2808 of 3456 are in the buffer: the zoom must keep the image inside them
        assert_eq!(inst.source_window(&params, (4992, 3328), (5184, 2160)), Some((0.0, 0.1875, 1.0, 0.625)));
        // Turned upright in the buffer, its cropped columns are the recorded rows
        params.set_f64(Params::InputRotation, 90.0).unwrap();
        assert_eq!(inst.source_window(&params, (4992, 3328), (2160, 5184)), Some((0.0, 0.1875, 1.0, 0.625)));
        params.set_f64(Params::InputRotation, 0.0).unwrap();
        // The whole clip in the buffer
        inst.host_scaling = HostScaling::Fit;
        assert_eq!(inst.source_window(&params, (4992, 3328), (5184, 2160)), None);
        inst.host_scaling = HostScaling::Crop;

        // Stretched to the timeline, then de-squeezed: the middle 1/1.55 of the width
        inst.host_scaling = HostScaling::Stretch;
        let (fw, fh) = inst.timeline_window(&params).unwrap();
        assert!((fw - 1.0 / 1.55).abs() < 1e-9 && fh == 1.0, "{fw} {fh}");
        let geometry = GyroflowPluginBase::render_geometry_scaled((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Stretch);
        assert_eq!(geometry.src_rect, (0, 0, 5184, 2160));

        // Without a squeeze, a clip filling the buffer is drawn over all of it
        let plain = self::params();
        inst.host_scaling = HostScaling::Crop;
        assert!(!inst.keep_clip_frame(&plain, (4992, 3328), 0.0, (5184, 2160)));
        assert_eq!(inst.output_size_for(&plain, (4992, 3328), 0.0, (5184, 2160)), (5184, 2160));
    }

    #[test]
    fn clip_desqueezed_before_the_effect() {
        // Sony FX5 with a 1.5x lens, the clip's PAR set to 1.5 in Resolve: 4992x3328 recorded, placed in the 5184x2160
        // timeline as a 7488x3328 (2.25:1) picture. The stabilization stays in recorded pixels, only its place stretches
        let mut params = params();
        params.set_i32(Params::SqueezeRatio, 10).unwrap();
        params.set_f64(Params::CustomSqueezeRatio, 1.5).unwrap();
        let cache = Mutex::new(LruCache::new(std::num::NonZeroUsize::new(1).unwrap()));
        let mut inst = GyroflowPluginBaseInstance { original_video_size: (4992, 3328), timeline_size: (5184, 2160), fixed_output_size: true, crop_to_timeline_window: true, ..Default::default() };
        assert_eq!(inst.stretch_after_effect(&params), (1.5, 1.0));
        assert!(inst.set_host_par(&mut params, &cache, 1.5));
        assert!(!inst.set_host_par(&mut params, &cache, 1.5));
        // Nothing is left to de-squeeze after the effect
        assert_eq!(inst.stretch_after_effect(&params), (1.0, 1.0));

        // Fitted: pillarboxed at 4860x2160, all of it shown. The 4992x3328 stabilized frame is drawn into that rect,
        // which stretches it by 1.5
        let geometry = GyroflowPluginBase::render_geometry_placed((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Fit, 1.5);
        assert_eq!(geometry.src_rect, (162, 0, 4860, 2160));
        assert_eq!(geometry.out_rect, Some((162, 0, 4860, 2160)));
        assert_eq!(inst.timeline_window(&params), None);
        assert_eq!(inst.output_size_for(&params, (4992, 3328), 0.0, (5184, 2160)), (4992, 3328));
        assert_eq!(inst.source_window(&params, (4992, 3328), (5184, 2160)), None);

        // Scaled to fill: 5184x2304, 72 rows above and below the buffer. The timeline shows 3120 of the 3328 recorded
        // rows, all the width, and the 4992x3120 stabilized frame is stretched by 1.5 into the 5184x2160 window
        let geometry = GyroflowPluginBase::render_geometry_placed((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Crop, 1.5);
        assert_eq!(geometry.src_rect, (0, -72, 5184, 2304));
        assert!(inst.set_host_scaling(&mut params, &cache, HostScaling::Crop));
        let (fw, fh) = inst.timeline_window(&params).unwrap();
        assert!((fw - 1.0).abs() < 1e-9 && (fh - 0.9375).abs() < 1e-9, "{fw} {fh}");
        assert_eq!(inst.timeline_window_rect(&params, geometry.out_rect.unwrap()), (0, 0, 5184, 2160));
        assert_eq!(inst.output_size_for(&params, (4992, 3328), 0.0, (5184, 2160)), (4992, 3120));
        assert_eq!(inst.source_window(&params, (4992, 3328), (5184, 2160)), Some((0.0, 0.03125, 1.0, 0.9375)));

        // Turned upright in the buffer, the PAR still stretches the recorded width, now the buffer's height
        let geometry = GyroflowPluginBase::render_geometry_placed((4992, 3328), 90.0, (2160, 5184), (2160, 5184), false, true, true, HostScaling::Crop, 1.5);
        assert_eq!(geometry.src_rect, (-72, 0, 2304, 5184));

        // Even with no squeeze set on the lens, a de-squeezed clip is drawn where it is, at its aspect
        let plain = self::params();
        assert!(inst.keep_clip_frame(&plain, (4992, 3328), 0.0, (5184, 2160)));
        // And a PAR of 1 is the recorded-pixel case, exactly as before
        assert!(inst.set_host_par(&mut params, &cache, 1.0));
        assert_eq!(GyroflowPluginBase::render_geometry_placed((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Crop, 1.0),
                   GyroflowPluginBase::render_geometry_scaled((4992, 3328), 0.0, (5184, 2160), (5184, 2160), false, true, true, HostScaling::Crop));
        assert!(!inst.keep_clip_frame(&plain, (4992, 3328), 0.0, (5184, 2160)));
    }

    #[test]
    fn lens_par_falls_back_to_the_profile() {
        let mut params = params();
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.0).unwrap();
        GyroflowPluginBase::set_input_vertical_stretch(&mut params, 1.0).unwrap();
        params.set_string(Params::EmbeddedLensProfile, "").unwrap();
        assert_eq!(GyroflowPluginBaseInstance::lens_par(&params), 1.0);
        params.set_string(Params::EmbeddedLensProfile, r#"{"calib_dimension":{"w":9984,"h":3328},"input_horizontal_stretch":2.0,"input_vertical_stretch":1.0}"#).unwrap();
        assert_eq!(GyroflowPluginBaseInstance::lens_par(&params), 2.0);
        // Set by hand, the controls win
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.5).unwrap();
        assert_eq!(GyroflowPluginBaseInstance::lens_par(&params), 1.5);
    }

    #[test]
    fn resolve_scaling_setting_names() {
        assert_eq!(HostScaling::from_resolve_setting("scaleToFit"), Some(HostScaling::Fit));
        assert_eq!(HostScaling::from_resolve_setting("scaleToCrop"), Some(HostScaling::Crop));
        assert_eq!(HostScaling::from_resolve_setting("stretch"), Some(HostScaling::Stretch));
        assert_eq!(HostScaling::from_resolve_setting("centerCrop"), None);
        // A wider clip is letterboxed or, filling, loses its sides
        assert_eq!(HostScaling::Fit.clip_rect(1920, 1080, 2.4), (0, 140, 1920, 800));
        assert_eq!(HostScaling::Crop.clip_rect(1920, 1080, 2.4), (-336, 0, 2592, 1080));
    }

    #[test]
    fn quarter_turn_anamorphic_zoom_limit_is_in_true_zoom() {
        let max_zoom = |inst: &GyroflowPluginBaseInstance| inst.keyframable_params.read().cached_keyframes.value_at_video_timestamp(&KeyframeType::MaxZoom, 0.0).unwrap();
        let mut params = params();
        let mut inst = GyroflowPluginBaseInstance { pixel_focal_ratio: 1.5, ..Default::default() };
        for (rotation, limit, expected) in [
            (270.0, 130.0, 130.0 / 1.5), (90.0, 130.0, 130.0 / 1.5), (-90.0, 300.0, 200.0),
            // No quarter turn: the core's zoom is the true one, anisotropic pixels or not
            (0.0, 130.0, 130.0), (180.0, 130.0, 130.0),
            // A limit stays a limit, and no limit stays none
            (270.0, 60.0, 50.001), (270.0, 0.0, 0.0),
        ] {
            params.set_f64(Params::Rotation, rotation).unwrap();
            params.set_f64(Params::ZoomLimit, limit).unwrap();
            inst.cache_keyframes(&params, false, 24, 24.0);
            assert!((max_zoom(&inst) - expected).abs() < 1e-9, "rotation {rotation}, limit {limit}: {}", max_zoom(&inst));
        }
        inst.pixel_focal_ratio = 1.0;
        params.set_f64(Params::Rotation, 270.0).unwrap();
        params.set_f64(Params::ZoomLimit, 130.0).unwrap();
        inst.cache_keyframes(&params, false, 24, 24.0);
        assert_eq!(max_zoom(&inst), 130.0);
        // fx < fy (a horizontal squeeze turned upright): the virtual output fits by height, the core overstates instead
        inst.pixel_focal_ratio = 1.0 / 1.5;
        inst.cache_keyframes(&params, false, 24, 24.0);
        assert!((max_zoom(&inst) - 130.0 / 1.5).abs() < 1e-9, "{}", max_zoom(&inst));

        // Stabilized to the timeline window: the core's 100% is the whole clip, the true one the window
        let mut wparams = self::params();
        wparams.set_f64(Params::InputVerticalStretch, 1.5).unwrap();
        wparams.set_f64(Params::Rotation, 270.0).unwrap();
        wparams.set_f64(Params::ZoomLimit, 130.0).unwrap();
        let mut inst = GyroflowPluginBaseInstance { original_video_size: (3840, 2160), timeline_size: (2880, 3840), crop_to_timeline_window: true, pixel_focal_ratio: 1.5, ..Default::default() };
        inst.cache_keyframes(&wparams, false, 24, 24.0);
        let fw = 1920.0 / 2160.0;
        assert!((max_zoom(&inst) - 130.0 / (fw * 1.5)).abs() < 1e-9, "{}", max_zoom(&inst));
        // Horizontal 1.5x in 16:9, not turned: the window is 2/3 of the clip's width and the virtual output fits by its
        // height, so the core's 100% is already the window's
        let mut hparams = self::params();
        hparams.set_i32(Params::SqueezeRatio, 4).unwrap();
        hparams.set_f64(Params::ZoomLimit, 130.0).unwrap();
        let mut inst = GyroflowPluginBaseInstance { original_video_size: (3840, 2160), timeline_size: (1920, 1080), crop_to_timeline_window: true, pixel_focal_ratio: 1.0 / 1.5, ..Default::default() };
        inst.cache_keyframes(&hparams, false, 24, 24.0);
        assert!((max_zoom(&inst) - 130.0).abs() < 1e-9, "{}", max_zoom(&inst));
    }

    #[test]
    #[ignore = "requires GYROFLOW_VERTICAL_SAMPLE pointing to the supplied Sony clip"]
    fn sony_vertical_sample_cpu_edges() {
        let mut params = params();
        params.set_string(Params::ProjectPath, &std::env::var("GYROFLOW_VERTICAL_SAMPLE").expect("set GYROFLOW_VERTICAL_SAMPLE")).unwrap();
        params.set_string(Params::EmbeddedLensProfile, include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json")).unwrap();
        params.set_f64(Params::Fov, 1.0).unwrap();
        params.set_f64(Params::ZoomLimit, 130.0).unwrap();
        params.set_i32(Params::Zooming, 1).unwrap();
        params.set_i32(Params::Interpolation, 2).unwrap();
        // Unset test params read as 0, and a video speed of 0 leaves no correction to test the edges with
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        let mut inst = GyroflowPluginBaseInstance {
            fixed_output_size: true,
            framebuffer_inverted: true,
            anamorphic_adjust_size: false,
            reload_values_from_project: true,
            keep_adjustments: true,
            ..Default::default()
        };
        let stab = inst.stab_manager(&mut params, &cache(), (3240, 3840), false).unwrap();
        assert_eq!(stab.params.read().size, (3840, 2160));
        assert_eq!(params.get_f64(Params::InputRotation).unwrap(), 270.0);
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&params), 1.5);
        let geometry = GyroflowPluginBase::render_geometry((3840, 2160), 270.0, (324, 384), (324, 384), false, true, true);
        let size = (324, 384, 324 * 4);
        let (x, y, w, h) = geometry.src_rect; let (x, y) = (x as usize, y as usize);
        let mut input = vec![0u8; size.2 * size.1];
        for row in y..y + h {
            input[row * size.2 + x * 4..row * size.2 + (x + w) * 4].fill(255);
        }
        stab.stabilization.write().set_device(-1);
        for frame in [0, 75, 150, 225, 299] {
            let mut output = vec![0u8; input.len()];
            let timestamp = (frame as f64 / inst.fps * 1_000_000.0).round() as i64;
            stab.process_pixels::<RGBA8>(timestamp, None, &mut Buffers {
                input: BufferDescription { size, rect: Some(geometry.src_rect), rotation: Some(geometry.kernel_rotation as f32), data: BufferSource::Cpu { buffer: &mut input }, texture_copy: false },
                output: BufferDescription { size, rect: geometry.out_rect, data: BufferSource::Cpu { buffer: &mut output }, ..Default::default() },
            }).unwrap();
            let mut dark = 0;
            for row in y + 2..y + h - 2 {
                for col in x + 2..x + w - 2 {
                    dark += usize::from(output[row * size.2 + col * 4] < 240);
                }
            }
            assert_eq!(dark, 0, "black host-border samples at frame {frame}");
        }
    }

    #[test]
    fn rotated_vertical_stretch_border_uses_recorded_source_coordinates() {
        let mut params = params();
        params.set_f64(Params::InputVerticalStretch, 1.5).unwrap();
        let mut inst = GyroflowPluginBaseInstance {
            original_video_size: (3840, 2160),
            timeline_size: (3240, 3840),
            ..Default::default()
        };
        let assert_border = |params: &TestParams, expected: [f64; 4]| {
            let border: serde_json::Value = serde_json::from_str(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap();
            for (name, expected) in ["x", "y", "w", "h"].into_iter().zip(expected) {
                assert!((border[name].as_f64().unwrap() - expected).abs() < 1e-6, "{name}: {border}");
            }
            assert_eq!(border["vertical_stretch"], 1.5);
        };
        for rotation in [90.0, 270.0, -90.0] {
            params.set_f64(Params::Rotation, rotation).unwrap();
            inst.timeline_size = (3240, 3840);
            inst.update_squeeze_border(&mut params);
            assert_border(&params, [0.0, 0.0, 3840.0, 2160.0]);
            inst.timeline_size = (1080, 1920);
            inst.update_squeeze_border(&mut params);
            assert_border(&params, [0.0, 360.0, 3840.0, 1440.0]);
            // Upright in a horizontal timeline, the clip is pillarboxed and still is de-squeezed: all of it is shown
            inst.timeline_size = (1920, 1080);
            inst.update_squeeze_border(&mut params);
            assert_border(&params, [0.0, 0.0, 3840.0, 2160.0]);
            // Scaled to fill the timeline's width, 81/256 of the turned clip's height is shown, and stretched, 2/3 of its width
            inst.host_scaling = HostScaling::Crop;
            inst.update_squeeze_border(&mut params);
            assert_border(&params, [1312.5, 360.0, 1215.0, 1440.0]);
            inst.host_scaling = HostScaling::Fit;
        }
        for rotation in [0.0, 180.0] {
            params.set_f64(Params::Rotation, rotation).unwrap();
            inst.timeline_size = (3840, 3240);
            inst.update_squeeze_border(&mut params);
            assert_border(&params, [0.0, 0.0, 3840.0, 2160.0]);
        }
        // InputRotation only locates pixels in host buffers; it must not change
        // the output-oriented guide (Fusion may supply an unturned input).
        params.set_f64(Params::InputRotation, 270.0).unwrap();
        inst.update_squeeze_border(&mut params);
        assert_border(&params, [0.0, 0.0, 3840.0, 2160.0]);
        params.set_f64(Params::InputVerticalStretch, 1.0).unwrap();
        inst.update_squeeze_border(&mut params);
        assert!(params.get_string(Params::SqueezeBorder).unwrap().is_empty());
    }

    #[test]
    fn anamorphic_framing_preserves_upstream_rotation_and_border() {
        let mut params = params();
        params.i32s.insert(Params::SqueezeRatio, 3);
        let mut inst = GyroflowPluginBaseInstance {
            original_video_size: (3840, 2160),
            timeline_size: (1920, 1080),
            fixed_output_size: true,
            ..Default::default()
        };
        inst.update_squeeze_border(&mut params);
        let border: serde_json::Value = serde_json::from_str(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap();
        assert_eq!(border["w"], 2880.0);
        assert_eq!(border["x"], 480.0);
        assert_eq!(inst.output_size_for(&params, (3840, 2160), 90.0, (1920, 1080)), (2160, 3840));
        let geometry = GyroflowPluginBase::render_geometry((3840, 2160), 90.0, (1920, 1080), (1920, 1080), false, true, true);
        assert_eq!(geometry.src_rect, (656, 0, 608, 1080));
        assert_eq!(geometry.out_rect, Some(geometry.src_rect));

        let stab = StabilizationManager::default();
        stab.init_from_video_data(1000.0, 24.0, 24, (3840, 2160));
        params.f64s.insert(Params::InputRotation, 90.0);
        params.f64s.insert(Params::Rotation, 90.0);
        inst.configure(&mut params, &stab, (1920, 1080), false).unwrap();
        assert_eq!(stab.params.read().adaptive_zoom_window, -1.0);
        assert_eq!(stab.params.read().output_size, (2160, 3840));

        let anamorphic_key = GyroflowPluginBaseInstance::stab_key(&params).unwrap();
        params.i32s.insert(Params::SqueezeRatio, 0);
        assert_ne!(GyroflowPluginBaseInstance::stab_key(&params).unwrap(), anamorphic_key);
        inst.update_squeeze_border(&mut params);
        assert!(params.get_string(Params::SqueezeBorder).unwrap().is_empty());
        assert_eq!(inst.output_size_for(&params, (3840, 2160), 0.0, (1920, 1080)), (1920, 1080));
    }

    #[test]
    fn copies_share_the_stabilization_while_they_agree() {
        let cache = cache();
        let mut params_a = params();
        let (a, shared) = loaded(&mut params_a, &cache, false);

        // A copy, with the same values
        let mut params_b = params_a.clone();
        let mut b = GyroflowPluginBaseInstance::default();
        let stab = b.stab_manager(&mut params_b, &cache, (1920, 1080), false).unwrap();
        assert!(Arc::ptr_eq(&stab, &shared));
        assert_eq!(id(&params_b), id(&params_a));
        assert!(!b.ever_changed);
        // As the one that loaded it set it up
        assert!(reads_from(&shared, &a));
    }

    #[test]
    fn a_copy_set_up_for_other_values_forks_the_stabilization() {
        let changes: [fn(&mut TestParams); 3] = [
            |p| { p.bools.insert(Params::ToggleOverview, true); },
            |p| { p.f64s.insert(Params::Smoothness, 80.0); },
            |p| { p.i32s.insert(Params::Zooming, 1); },
        ];
        for change in changes {
            let cache = cache();
            let mut params_a = params();
            let (a, shared) = loaded(&mut params_a, &cache, false);

            let mut params_b = params_a.clone();
            change(&mut params_b);
            let mut b = GyroflowPluginBaseInstance::default();
            let stab = b.stab_manager(&mut params_b, &cache, (1920, 1080), false).unwrap();
            assert!(!Arc::ptr_eq(&stab, &shared));
            assert_ne!(id(&params_b), id(&params_a));
            assert!(b.ever_changed && reads_from(&stab, &b));
            assert_eq!(stab.params.read().fov_overview, params_b.get_bool(Params::ToggleOverview).unwrap());
            assert_eq!(stab.params.read().adaptive_zoom_window, GyroflowPluginBaseInstance::zooming_window(&params_b));
            assert_eq!(shared.params.read().adaptive_zoom_window, -1.0);
            // The shared one as it was
            assert!(!shared.params.read().fov_overview && reads_from(&shared, &a));
            assert!(cache.lock().contains(&GyroflowPluginBaseInstance::stab_key(&params_a).unwrap()));
        }
    }

    #[test]
    fn border_preference_survives_rolling_shutter_only_override() {
        let mut params = params();
        let cache = cache();
        let lens: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        let original = &lens["fisheye_params"]["distortion_coeffs"];
        params.set_bool(Params::IncludeProjectData, true).unwrap();
        params.set_string(Params::ProjectData, &serde_json::json!({
            "version": 4,
            "video_info": { "width": 5760, "height": 2160, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
            "calibration_data": lens,
        }).to_string()).unwrap();
        let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() };
        let size = (1920, 720);
        let calibrated = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert_eq!(serde_json::json!(calibrated.lens.read().fisheye_params.distortion_coeffs), *original);

        params.set_bool(Params::DistortionAwareBorder, false).unwrap();
        let rectangular = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert_eq!(rectangular.lens.read().fisheye_params.distortion_coeffs, vec![0.0; 4]);
        let embedded = GyroflowPluginBaseInstance::export_embedded_project(&rectangular).unwrap();
        let embedded: serde_json::Value = serde_json::from_str(&embedded).unwrap();
        assert_eq!(embedded["calibration_data"]["fisheye_params"]["distortion_coeffs"], *original);

        params.set_bool(Params::RollingShutterCompensationOnly, true).unwrap();
        let source = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert!(Arc::ptr_eq(&source, &calibrated));
        assert!(!params.get_bool(Params::DistortionAwareBorder).unwrap());
        params.set_bool(Params::RollingShutterCompensationOnly, false).unwrap();
        let restored = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert!(Arc::ptr_eq(&restored, &rectangular));
    }

    #[test]
    fn zooming_edits_and_restore_work_with_anamorphic_framing() {
        let cache = cache();
        let mut params = params();
        params.i32s.insert(Params::SqueezeRatio, 5);
        let (mut inst, stab) = loaded(&mut params, &cache, true);
        assert_eq!(stab.params.read().adaptive_zoom_window, -1.0);

        params.i32s.insert(Params::Zooming, 1);
        inst.param_changed(&mut params, &cache, Params::Zooming, true).unwrap();
        assert_eq!(stab.params.read().adaptive_zoom_window, 4.0);

        // A host restoring an earlier value must reconfigure the cached manager.
        params.i32s.insert(Params::Zooming, 0);
        let mut restored = GyroflowPluginBaseInstance::default();
        let stab = restored.stab_manager(&mut params, &cache, (1920, 1080), false).unwrap();
        assert_eq!(stab.params.read().adaptive_zoom_window, -1.0);
    }

    #[test]
    fn sony_video_readout_takes_precedence_over_manual_lens() {
        use gyroflow_core::{gyro_source::FileMetadata, stabilization_params::ReadoutDirection};

        let mut params = params();
        params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT).unwrap();
        let mut lens: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        lens["frame_readout_time"] = serde_json::json!(18.418);
        params.set_string(Params::EmbeddedLensProfile, &lens.to_string()).unwrap();

        for (source, time, is_video, expected_time, expected_direction) in [
            ("Sony ILME-FX5", Some(8.566), true, 8.566, ReadoutDirection::BottomToTop),
            ("Sony ILME-FX5", Some(8.566), false, 18.418, ReadoutDirection::TopToBottom),
            ("Sony ILME-FX5", None, true, 18.418, ReadoutDirection::TopToBottom),
            ("Canon", Some(8.566), true, 18.418, ReadoutDirection::TopToBottom),
        ] {
            let stab = StabilizationManager::default();
            {
                let mut gyro = stab.gyro.write();
                gyro.all_metadata = is_video;
                gyro.file_metadata = FileMetadata {
                    detected_source: Some(source.into()),
                    frame_readout_time: time,
                    frame_readout_direction: ReadoutDirection::BottomToTop,
                    ..Default::default()
                }.into();
            }
            GyroflowPluginBaseInstance::apply_embedded_presets(&params, &stab, false);
            assert_eq!(stab.lens.read().frame_readout_time, Some(18.418));
            let stabilization = stab.params.read();
            assert_eq!(stabilization.frame_readout_time, expected_time);
            assert_eq!(stabilization.frame_readout_direction as i32, expected_direction as i32);
        }
    }

    #[test]
    #[ignore = "requires a Sony clip with embedded readout metadata"]
    fn sony_clip_initializes_ofx_readout_from_metadata() {
        let mut params = params();
        let path = std::env::var("GYROFLOW_SONY_READOUT_SAMPLE").unwrap();
        let expected: f64 = std::env::var("GYROFLOW_SONY_READOUT_MS").unwrap().parse().unwrap();
        params.set_string(Params::ProjectPath, &path).unwrap();
        params.set_bool(Params::RollingShutterCompensation, true).unwrap();
        params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        let mut lens: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        lens["frame_readout_time"] = serde_json::json!(99.0);
        params.set_string(Params::EmbeddedLensProfile, &lens.to_string()).unwrap();

        let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() };
        let stab = instance.stab_manager(&mut params, &cache(), (1920, 1080), false).unwrap();
        assert_eq!(params.get_f64(Params::RollingShutterReadout).unwrap(), expected);
        assert_eq!(stab.params.read().frame_readout_time, expected);
        assert_eq!(stab.lens.read().frame_readout_time, Some(99.0));
    }

    #[test]
    fn lens_stretch_follows_host_scaling() {
        let stab = StabilizationManager::default();
        stab.load_lens_profile(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        let lens = stab.lens.read();
        let stretch = (lens.input_horizontal_stretch, lens.input_vertical_stretch);
        assert!(stretch.0 > 1.0);
        assert_eq!(GyroflowPluginBaseInstance::lens_stretch_for(HostScaling::Fit, stretch), stretch);
        assert_eq!(GyroflowPluginBaseInstance::lens_stretch_for(HostScaling::Stretch, stretch), stretch);
        assert_eq!(GyroflowPluginBaseInstance::lens_stretch_for(HostScaling::Crop, stretch), (1.0, 1.0));
        assert_eq!(GyroflowPluginBaseInstance::profile_stretch(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")), Some(stretch));
        assert_eq!(GyroflowPluginBaseInstance::profile_stretch("{\"title\": \"a preset\"}"), None);

        // Set as the profile is loaded, for the scaling of the moment, and again when the scaling changes
        let dir = std::env::temp_dir().join(format!("gyroflow-stretch-{}", fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        let profile = dir.join("profile.json");
        std::fs::write(&profile, include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        let mut params = params();
        let mut inst = GyroflowPluginBaseInstance { keep_adjustments: true, keep_input_adjustments: true, ..Default::default() };
        inst.load_lens_or_preset(&mut params, &cache(), &profile.display().to_string()).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), stretch.0);
        inst.host_scaling = HostScaling::Crop;
        inst.refresh_lens_stretch(&mut params).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.0);
        inst.host_scaling = HostScaling::Fit;
        inst.refresh_lens_stretch(&mut params).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), stretch.0);
        inst.host_scaling = HostScaling::Crop;
        inst.load_lens_or_preset(&mut params, &cache(), &profile.display().to_string()).unwrap();
        assert_eq!(GyroflowPluginBase::get_squeeze(&params), 1.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GYROFLOW_ANAMORPHIC_SONY_CLIP=<a Sony clip>, GYROFLOW_ANAMORPHIC_SONY_PROFILE=<an anamorphic profile of its lens>
    #[test]
    #[ignore = "requires a Sony clip and an anamorphic profile of its lens"]
    fn loaded_lens_profile_sets_the_stretch_of_a_pasted_effect() {
        let path = std::env::var("GYROFLOW_ANAMORPHIC_SONY_CLIP").unwrap();
        let profile = std::env::var("GYROFLOW_ANAMORPHIC_SONY_PROFILE").unwrap();
        let stretch: f64 = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&profile).unwrap()).unwrap()["input_horizontal_stretch"].as_f64().unwrap();
        assert!(stretch > 1.0);
        for (scaling, expected) in [(HostScaling::Fit, stretch), (HostScaling::Crop, 1.0)] {
            let mut params = params();
            params.set_string(Params::ProjectPath, &path).unwrap();
            params.set_f64(Params::VideoSpeed, 100.0).unwrap();
            let c = cache();
            // Pasted from another clip, the effect keeps its adjustments, the stretch controls among them
            let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: true, keep_adjustments: true, keep_input_adjustments: true, fixed_output_size: true, host_scaling: scaling, ..Default::default() };
            instance.stab_manager(&mut params, &c, (5184, 2160), false).unwrap();
            GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.33).unwrap();
            instance.load_lens_or_preset(&mut params, &c, &profile).unwrap();
            instance.stab_manager(&mut params, &c, (5184, 2160), false).unwrap();
            assert_eq!(GyroflowPluginBase::get_squeeze(&params), expected, "{scaling:?}");
        }
    }

    /// The generic profile switches on for a clip without a lens that says its focal length, off as a lens is loaded, and
    /// stays as the user left it
    #[test]
    fn generic_profile_switches_itself() {
        let dir = std::env::temp_dir().join(format!("gyroflow-generic-{}", fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = |name: &str, sidecar: Option<serde_json::Value>| {
            let path = dir.join(name);
            std::fs::write(&path, include_bytes!("../tests/fixtures/video-timing.mp4")).unwrap();
            if let Some(x) = sidecar { std::fs::write(path.with_extension("JSON"), x.to_string()).unwrap(); }
            path.display().to_string()
        };
        let sidecar = |mm: f64, fx: f64| serde_json::json!({ "focal_length": mm, "calib_dimension": { "w": 3600, "h": 2400 }, "fisheye_params": { "camera_matrix": [[fx, 0.0, 1800.0], [0.0, fx, 1200.0], [0.0, 0.0, 1.0]] } });
        let (a, b) = (clip("a.MOV", Some(sidecar(85.0, 8500.0))), clip("b.MOV", Some(sidecar(35.0, 5000.0))));
        let (no_focal, phone) = (clip("c.MOV", None), clip("d.MOV", Some(serde_json::json!({ "focal_length": 6.9 }))));
        let (lens, preset, empty_preset) = (dir.join("lens.json"), dir.join("preset.gyroflow"), dir.join("empty.gyroflow"));
        let profile = include_str!("../tests/fixtures/sony_aivascope_1_5x.json");
        std::fs::write(&lens, profile).unwrap();
        std::fs::write(&preset, serde_json::json!({ "version": 4, "calibration_data": serde_json::from_str::<serde_json::Value>(profile).unwrap() }).to_string()).unwrap();
        std::fs::write(&empty_preset, serde_json::json!({ "version": 4, "stabilization": { "fov": 1.1 } }).to_string()).unwrap();

        let size = (16, 16);
        let on = |p: &TestParams| (p.get_bool(Params::ManualLens).unwrap(), p.get_string(Params::ManualLensChoice).unwrap());
        let is_generic = |stab: &StabilizationManager| stab.lens.read().lens_model.starts_with("Generic profile");
        let new = |path: &str| {
            let mut p = params();
            p.set_string(Params::ProjectPath, path).unwrap();
            p.set_f64(Params::VideoSpeed, 100.0).unwrap();
            p.set_f64(Params::ManualFocalLength, 50.0).unwrap();
            p.set_f64(Params::ManualSensorWidth, 36.0).unwrap();
            p
        };

        // On, with the clip's focal length and sensor width, and rendered from the same stabilization the next time
        let c = cache();
        let (mut p, mut inst) = (new(&a), GyroflowPluginBaseInstance::default());
        let stab = inst.stab_manager(&mut p, &c, size, false).unwrap();
        assert_eq!(on(&p), (true, "auto".into()));
        assert_eq!((p.get_f64(Params::ManualFocalLength).unwrap(), p.get_f64(Params::ManualSensorWidth).unwrap()), (85.0, 36.0));
        assert!(is_generic(&stab) && is_generic(&inst.stab_manager(&mut p, &c, size, false).unwrap()));
        assert!(inst.managers.contains(&GyroflowPluginBaseInstance::stab_key(&p).unwrap()));

        // The same decided before the render, for the Inspector to show it
        for (path, expected) in [(&a, (true, "auto", 85.0)), (&no_focal, (false, "", 50.0))] {
            let mut p = new("");
            GyroflowPluginBaseInstance::preview_generic_profile(&mut p, &c, path).unwrap();
            let decided = |p: &TestParams| (on(p), p.get_f64(Params::ManualFocalLength).unwrap());
            assert_eq!(decided(&p), ((expected.0, expected.1.into()), expected.2), "{path}");
            p.set_string(Params::ProjectPath, path).unwrap();
            let stab = GyroflowPluginBaseInstance::default().stab_manager(&mut p, &c, size, false).unwrap();
            assert_eq!((decided(&p), is_generic(&stab)), (((expected.0, expected.1.into()), expected.2), expected.0), "{path}");
        }

        // On another clip with the effect's values: that clip's focal length, and off where there's none to go by
        for (path, expected) in [(&b, (true, "auto", 35.0)), (&no_focal, (false, "", 35.0)), (&a, (true, "auto", 85.0)), (&phone, (false, "", 6.9))] {
            p.set_string(Params::ProjectPath, path).unwrap();
            (inst.reload_values_from_project, inst.keep_adjustments) = (true, true);
            let stab = inst.stab_manager(&mut p, &c, size, false).unwrap();
            assert_eq!((on(&p), p.get_f64(Params::ManualFocalLength).unwrap()), ((expected.0, expected.1.into()), expected.2), "{path}");
            assert_eq!(is_generic(&stab), expected.0, "{path}");
        }

        // A lens profile, or a preset with one, switches it off, whoever switched it on. One without a lens doesn't
        for (file, stays) in [(&lens, false), (&preset, false), (&empty_preset, true)] {
            for by_user in [false, true] {
                let (mut p, mut inst) = (new(&a), GyroflowPluginBaseInstance::default());
                inst.stab_manager(&mut p, &c, size, false).unwrap();
                if by_user { inst.param_changed(&mut p, &c, Params::ManualLens, true).unwrap(); }
                inst.load_lens_or_preset(&mut p, &c, &file.display().to_string()).unwrap();
                let stab = inst.stab_manager(&mut p, &c, size, false).unwrap();
                assert_eq!((on(&p).0, is_generic(&stab)), (stays, stays), "{file:?}, by the user: {by_user}");
                if !stays { assert!(!stab.lens.read().fisheye_params.distortion_coeffs.is_empty(), "{file:?}"); }
            }
        }

        // Switched off by the user, it stays off as the clip is loaded again
        let (mut p, mut inst) = (new(&a), GyroflowPluginBaseInstance::default());
        inst.stab_manager(&mut p, &c, size, false).unwrap();
        p.set_bool(Params::ManualLens, false).unwrap();
        inst.param_changed(&mut p, &c, Params::ManualLens, true).unwrap();
        inst.param_changed(&mut p, &c, Params::ReloadProject, true).unwrap();
        assert!(!is_generic(&inst.stab_manager(&mut p, &c, size, false).unwrap()));
        assert_eq!(on(&p), (false, "user".into()));
        // So does a focal length the user set while on
        let (mut p, mut inst) = (new(&a), GyroflowPluginBaseInstance::default());
        inst.stab_manager(&mut p, &c, size, false).unwrap();
        p.set_f64(Params::ManualFocalLength, 90.0).unwrap();
        inst.param_changed(&mut p, &c, Params::ManualFocalLength, true).unwrap();
        inst.param_changed(&mut p, &c, Params::ReloadProject, true).unwrap();
        inst.stab_manager(&mut p, &c, size, false).unwrap();
        assert_eq!((on(&p), p.get_f64(Params::ManualFocalLength).unwrap()), ((true, "user".into()), 90.0));

        // An effect that comes back with its project is as it was saved, also from before this
        for saved in [false, true] {
            let (mut p, mut inst) = (new(&a), GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() });
            p.set_bool(Params::ManualLens, saved).unwrap();
            assert_eq!(is_generic(&inst.stab_manager(&mut p, &c, size, false).unwrap()), saved);
            assert_eq!(on(&p), (saved, String::new()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The lens a clip's own metadata makes: the camera's distortion data is a lens, a focal length alone isn't
    #[test]
    fn generic_profile_is_for_clips_without_a_lens() {
        use gyroflow_core::gyro_source::{ FileMetadata, LensParams };
        let with = |frames: Vec<LensParams>| {
            let stab = StabilizationManager::default();
            stab.params.write().size = (3840, 2160);
            stab.gyro.write().file_metadata = FileMetadata { lens_params: frames.into_iter().enumerate().map(|(i, x)| (i as i64 * 40_000, x)).collect(), ..Default::default() }.into();
            let (focal, sensor) = manual_lens::clip_lens_metadata(&stab);
            (manual_lens::is_default_for(&stab, focal, sensor), stab)
        };
        let mm = |f: f32| LensParams { focal_length: Some(f), ..Default::default() };
        let px = |f: f32| LensParams { focal_length: Some(f), pixel_focal_length: Some((f * 100.0, f * 100.0)), ..Default::default() };
        assert!(!with(vec![]).0);
        assert!(with(vec![mm(35.0), mm(35.0)]).0);
        assert!(with(vec![px(35.0), px(35.0)]).0);
        assert!(with(vec![mm(24.0), mm(35.0)]).0, "the core scales the profile with the zoom");
        assert!(!with(vec![px(24.0), px(35.0)]).0, "the core follows the zoom without one");
        assert!(!with(vec![LensParams { distortion_coefficients: vec![0.1; 4], ..px(35.0) }]).0, "the camera's own distortion");
        let (_, stab) = with(vec![mm(35.0)]);
        stab.load_lens_profile(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        assert!(!manual_lens::is_default_for(&stab, Some(35.0), None), "a matched profile");
    }

    /// The camera's lens data (spherical, fx = fy) with the input stretch set: the focal length across the squeeze is that
    /// many times shorter, in the recorded pixels. Not a profile's, which has it in its own matrix
    #[test]
    fn input_stretch_makes_the_cameras_lens_anamorphic() {
        use gyroflow_core::gyro_source::{ FileMetadata, LensParams };
        let stab = |pixel_focal: bool| {
            let stab = StabilizationManager::default();
            stab.init_from_video_data(1000.0, 25.0, 25, (4992, 3328));
            // FX5 with a Blazar Talon 50 mm 1.55x
            let frame = LensParams {
                focal_length: Some(50.0), pixel_pitch: Some((7200, 7200)), capture_area_size: Some((4992.0, 3328.0)),
                pixel_focal_length: pixel_focal.then_some((6945.6, 6945.6)), principal_point: Some((2496.4, 1664.3)), ..Default::default()
            };
            stab.gyro.write().file_metadata = FileMetadata { lens_params: (0..25).map(|i| (i * 40_000, frame.clone())).collect(), ..Default::default() }.into();
            stab.lens.write().load_from_json_value(&serde_json::json!({ "calib_dimension": { "w": 4992, "h": 3328 }, "distortion_model": "sony",
                "fisheye_params": { "camera_matrix": [[6945.6, 0.0, 2496.0], [0.0, 6945.6, 1664.0], [0.0, 0.0, 1.0]], "distortion_coeffs": [] } })).unwrap();
            stab
        };
        let focal = |stab: &StabilizationManager| { let (k, ..) = FrameTransform::get_lens_data_at_timestamp(&ComputeParams::from_manager(stab), 400.0, false); (k[(0, 0)], k[(1, 1)], k[(0, 2)]) };
        for pixel_focal in [true, false] {
            let f = focal(&stab(pixel_focal)).0;
            assert!((f - 6945.0).abs() < 2.0, "{f}");
            for stretch in [(1.55, 1.0), (1.0, 1.5), (1.0, 1.0), (f64::NAN, 0.0)] {
                let stab = stab(pixel_focal);
                let (h, v) = (if stretch.0 > 1.0 { stretch.0 } else { 1.0 }, if stretch.1 > 1.0 { stretch.1 } else { 1.0 });
                assert_eq!(manual_lens::squeeze_camera_lens(&stab, stretch), h > 1.0 || v > 1.0);
                let got = focal(&stab);
                assert!((got.0 - f / h).abs() < 0.01 && (got.1 - f / v).abs() < 0.01 && (got.2 - 2496.4).abs() < 0.1, "{stretch:?}: {got:?}");
                assert!((GyroflowPluginBaseInstance::read_pixel_focal_ratio(&stab) - v / h).abs() < 1e-5);
            }
        }
        let stab = stab(true);
        stab.load_lens_profile(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        let before = focal(&stab);
        assert!(!manual_lens::squeeze_camera_lens(&stab, (1.5, 1.0)));
        assert_eq!(focal(&stab), before);
    }

    /// The pixel aspect Resolve gives the clip squeezes a lens that says nothing of one, the generic profile as it switches
    /// itself on here, unless the stretch is set by hand
    #[test]
    fn the_hosts_pixel_aspect_squeezes_the_lens() {
        let dir = std::env::temp_dir().join(format!("gyroflow-par-{}", fastrand::u64(..)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.MOV");
        std::fs::write(&path, include_bytes!("../tests/fixtures/video-timing.mp4")).unwrap();
        std::fs::write(path.with_extension("JSON"), serde_json::json!({ "focal_length": 50.0, "calib_dimension": { "w": 3600, "h": 2400 }, "fisheye_params": { "camera_matrix": [[5000.0, 0.0, 1800.0], [0.0, 5000.0, 1200.0], [0.0, 0.0, 1.0]] } }).to_string()).unwrap();
        let cache = cache();
        let mut params = params();
        params.set_string(Params::ProjectPath, &path.display().to_string()).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        let mut inst = GyroflowPluginBaseInstance::default();
        let mut ratio = |params: &mut TestParams, par: f64| {
            inst.set_host_par(params, &cache, par);
            let stab = inst.stab_manager(params, &cache, (16, 16), false).unwrap();
            assert!(stab.lens.read().lens_model.starts_with("Generic"), "{}", stab.lens.read().lens_model);
            1.0 / inst.pixel_focal_ratio
        };
        // As the aspect becomes known after the first render, and changes
        for par in [1.0, 1.56, 2.0, 1.0] {
            let got = ratio(&mut params, par);
            assert!((got - par).abs() < 1e-3, "{par}: {got}");
            assert_eq!((GyroflowPluginBase::get_squeeze(&params), GyroflowPluginBase::get_vertical_stretch(&params)), (1.0, 1.0), "the controls stay");
        }
        // The user's stretch over it, also the vertical one
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.5).unwrap();
        assert!((ratio(&mut params, 1.56) - 1.5).abs() < 1e-3);
        GyroflowPluginBase::set_input_horizontal_stretch(&mut params, 1.0).unwrap();
        GyroflowPluginBase::set_input_vertical_stretch(&mut params, 1.5).unwrap();
        assert!((ratio(&mut params, 1.56) - 1.0 / 1.5).abs() < 1e-3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// GYROFLOW_BUILTIN_LENS_CLIP=<a Sony clip with the lens's distortion data>, GYROFLOW_BUILTIN_LENS_PAR=<the pixel aspect
    /// the host gives it>, GYROFLOW_NO_LENS_PROFILES=1 to match none of the profiles installed and of the library
    #[test]
    #[ignore = "requires a Sony clip with lens distortion metadata"]
    fn generic_profile_stays_off_over_the_cameras_lens_data() {
        let mut params = params();
        params.set_string(Params::ProjectPath, &std::env::var("GYROFLOW_BUILTIN_LENS_CLIP").unwrap()).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        let par = std::env::var("GYROFLOW_BUILTIN_LENS_PAR").ok().and_then(|x| x.parse().ok()).unwrap_or(1.0);
        let mut inst = GyroflowPluginBaseInstance { host_par: par, ..Default::default() };
        let cache = cache();
        if std::env::var("GYROFLOW_NO_LENS_PROFILES").is_ok() {
            // The database of a stabilization in the cache is the one used
            let other = StabilizationManager::default();
            other.lens_profile_db.write().loaded = true;
            cache.lock().put("other".into(), Arc::new(other));
        }
        let stab = inst.stab_manager(&mut params, &cache, (3840, 2160), false).unwrap();
        println!("squeeze {:.3}, model {:?}: {}; focal {} mm, sensor width {} mm", 1.0 / inst.pixel_focal_ratio, stab.lens.read().distortion_model, stab.lens.read().get_display_name(), params.get_f64(Params::ManualFocalLength).unwrap(), params.get_f64(Params::ManualSensorWidth).unwrap());
        assert!(!params.get_bool(Params::ManualLens).unwrap());
        assert!(!stab.lens.read().lens_model.starts_with("Generic profile"));
    }

    /// GYROFLOW_GENERIC_SONY_CLIP=<a Sony clip>, GYROFLOW_GENERIC_SONY_PROFILE=<a calibrated profile of its lens>
    #[test]
    #[ignore = "requires a Sony clip and a calibrated profile of its lens"]
    fn generic_profile_fills_from_the_clip_and_overrides_a_loaded_profile() {
        let path = std::env::var("GYROFLOW_GENERIC_SONY_CLIP").unwrap();
        let profile = std::fs::read_to_string(std::env::var("GYROFLOW_GENERIC_SONY_PROFILE").unwrap()).unwrap();
        let mut params = params();
        params.set_string(Params::ProjectPath, &path).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        params.set_string(Params::EmbeddedLensProfile, &profile).unwrap();
        params.set_bool(Params::ManualDistortionAuto, false).unwrap();
        params.set_f64(Params::ManualFocalLength, 50.0).unwrap();
        params.set_f64(Params::ManualSensorWidth, 36.0).unwrap();

        // Off: the loaded profile, and the clip's focal length and sensor width ready in the settings
        let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() };
        let stab = instance.stab_manager(&mut params, &cache(), (3840, 2160), false).unwrap();
        let calibrated_fx = stab.lens.read().fisheye_params.camera_matrix[0][0];
        assert!(!stab.lens.read().lens_model.starts_with("Generic profile"));
        let focal = params.get_f64(Params::ManualFocalLength).unwrap();
        let sensor = params.get_f64(Params::ManualSensorWidth).unwrap();
        println!("off: {} fx {calibrated_fx:.0}; filled in: focal {focal} mm, sensor width {sensor} mm", stab.lens.read().lens_model);
        assert_ne!(focal, 50.0);
        assert!((sensor - 31.22).abs() < 0.01, "{sensor}");

        // On: the generic profile, over the loaded one
        params.set_bool(Params::ManualLens, true).unwrap();
        instance.param_changed(&mut params, &cache(), Params::ManualLens, true).unwrap();
        let stab = instance.stab_manager(&mut params, &cache(), (3840, 2160), false).unwrap();
        let lens = stab.lens.read();
        let fx = lens.fisheye_params.camera_matrix[0][0];
        println!("on: {} fx {fx:.0}", lens.lens_model);
        assert!(lens.lens_model.starts_with("Generic profile"));
        assert!((fx - 3840.0 * focal / sensor).abs() < 1.0);
        drop(lens);

        // Off again: the loaded profile is back
        params.set_bool(Params::ManualLens, false).unwrap();
        instance.param_changed(&mut params, &cache(), Params::ManualLens, true).unwrap();
        let stab = instance.stab_manager(&mut params, &cache(), (3840, 2160), false).unwrap();
        assert_eq!(stab.lens.read().fisheye_params.camera_matrix[0][0], calibrated_fx);
    }

    /// GYROFLOW_GENERIC_SIGMA_FP2_CLIP=<a SIGMA fp II .MOV with its .JSON sidecar, e.g. A001_216_20261124.MOV (85mm F2)>
    #[test]
    #[ignore = "requires a SIGMA fp II clip and its metadata sidecar"]
    fn generic_profile_fills_from_the_sigma_fp2_sidecar() {
        let path = std::env::var("GYROFLOW_GENERIC_SIGMA_FP2_CLIP").unwrap();
        let mut params = params();
        params.set_string(Params::ProjectPath, &path).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        params.set_bool(Params::ManualDistortionAuto, false).unwrap();
        params.set_f64(Params::ManualFocalLength, 50.0).unwrap();
        params.set_f64(Params::ManualSensorWidth, 36.0).unwrap();

        let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() };
        let stab = instance.stab_manager(&mut params, &cache(), (5348, 4012), false).unwrap();
        let (sidecar_focal, sidecar_sensor) = video_metadata::sidecar_lens(&stab);
        let focal = params.get_f64(Params::ManualFocalLength).unwrap();
        let sensor = params.get_f64(Params::ManualSensorWidth).unwrap();
        println!("sidecar: {sidecar_focal:?} mm, sensor {sidecar_sensor:?} mm; filled in: focal {focal} mm, sensor width {sensor} mm");
        assert_eq!(Some(focal), sidecar_focal);
        assert!((sensor - (sidecar_sensor.unwrap() * 100.0).round() / 100.0).abs() < 1e-9);

        // On: the generic profile reproduces the camera's own focal length in pixels
        params.set_bool(Params::ManualLens, true).unwrap();
        instance.param_changed(&mut params, &cache(), Params::ManualLens, true).unwrap();
        let stab = instance.stab_manager(&mut params, &cache(), (5348, 4012), false).unwrap();
        let lens = stab.lens.read();
        let (width, fx) = (stab.params.read().size.0 as f64, lens.fisheye_params.camera_matrix[0][0]);
        let camera_fx = video_metadata::sidecar_metadata(&stab)["fisheye_params"]["camera_matrix"][0][0].as_f64().unwrap()
            * width / video_metadata::sidecar_metadata(&stab)["calib_dimension"]["w"].as_f64().unwrap();
        println!("on: {} fx {fx:.1} (camera {camera_fx:.1})", lens.lens_model);
        assert!(lens.lens_model.starts_with("Generic profile"));
        assert!((fx / camera_fx - 1.0).abs() < 0.001);
    }

    #[test]
    fn clip_json_initializes_ofx_readout_and_preserves_a_manual_value() {
        use gyroflow_core::stabilization_params::ReadoutDirection;

        let directory = std::env::temp_dir().join(format!("gyroflow-readout-{}", fastrand::u64(..)));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("clip.MOV");
        let sidecar = path.with_extension("JSON");
        std::fs::write(&path, include_bytes!("../tests/fixtures/video-timing.mp4")).unwrap();
        std::fs::write(&sidecar, br#"{"frame_readout_time":15.237,"frame_readout_direction":"RightToLeft"}"#).unwrap();

        let mut params = params();
        params.set_string(Params::ProjectPath, &path.to_string_lossy()).unwrap();
        params.set_bool(Params::RollingShutterCompensation, true).unwrap();
        params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        let mut lens: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        lens["frame_readout_time"] = serde_json::json!(18.418);
        params.set_string(Params::EmbeddedLensProfile, &lens.to_string()).unwrap();
        let size = (16, 16);
        let stab = GyroflowPluginBaseInstance::default().stab_manager(&mut params, &cache(), size, false).unwrap();
        assert_eq!(params.get_f64(Params::RollingShutterReadout).unwrap(), 15.237);
        assert_eq!(stab.params.read().frame_readout_time, 15.237);
        assert!(matches!(stab.params.read().frame_readout_direction, ReadoutDirection::RightToLeft));

        params.set_f64(Params::RollingShutterReadout, 9.75).unwrap();
        let stab = GyroflowPluginBaseInstance::default().stab_manager(&mut params, &cache(), size, false).unwrap();
        assert_eq!(params.get_f64(Params::RollingShutterReadout).unwrap(), 9.75);
        assert_eq!(stab.params.read().frame_readout_time, 9.75);
        assert!(matches!(stab.params.read().frame_readout_direction, ReadoutDirection::RightToLeft));

        std::fs::remove_file(sidecar).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn manual_lens_readout_and_inspector_controls() {
        use gyroflow_core::stabilization_params::ReadoutDirection;

        let cache = cache();
        let mut params = params();
        params.set_bool(Params::IncludeProjectData, true).unwrap();
        params.set_bool(Params::RollingShutterCompensation, true).unwrap();
        params.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT).unwrap();
        params.set_f64(Params::VideoSpeed, 100.0).unwrap();
        params.set_string(Params::ProjectData, &serde_json::json!({
            "version": 4,
            "video_info": { "width": 5760, "height": 2160, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
            "stabilization": { "frame_readout_time": 7.0 },
        }).to_string()).unwrap();
        let mut lens: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        lens["frame_readout_time"] = serde_json::json!(-12.5);
        lens["camera_setting"] = serde_json::json!("Open gate");
        lens["focal_length"] = serde_json::json!(43.0);
        lens["input_horizontal_stretch"] = serde_json::json!(2.0);
        params.set_string(Params::EmbeddedLensProfile, &GyroflowPluginBase::mark_loaded_over_project(&lens.to_string())).unwrap();
        let mut instance = GyroflowPluginBaseInstance { reload_values_from_project: false, ..Default::default() };
        let size = (1920, 1080);
        let stab = instance.stab_manager(&mut params, &cache, size, false).unwrap();

        assert_eq!(params.get_f64(Params::RollingShutterReadout).unwrap(), 12.5);
        assert_eq!(stab.params.read().frame_readout_time, 12.5);
        assert!(matches!(stab.params.read().frame_readout_direction, ReadoutDirection::BottomToTop));
        for (param, value) in [
            (Params::LensCamera, "Sony | ILCE-9M3"),
            (Params::LensCameraSetting, "Open gate"),
            (Params::LensFocalLength, "43mm"),
            (Params::LensHorizontalSqueeze, "2.0x"),
            (Params::LensVerticalSqueeze, "1.0x"),
        ] {
            assert_eq!(params.get_string(param).unwrap(), value);
        }

        let render_matrix_count = |manager: &StabilizationManager| {
            let size = (192, 72, 192 * 4);
            let mut input = vec![255; size.1 * size.2];
            let mut output = vec![0; input.len()];
            let mut buffers = Buffers {
                input: BufferDescription { size, data: BufferSource::Cpu { buffer: &mut input }, ..Default::default() },
                output: BufferDescription { size, data: BufferSource::Cpu { buffer: &mut output }, ..Default::default() },
            };
            manager.stabilization.write().set_device(-1);
            manager.process_pixels::<RGBA8>(0, None, &mut buffers).unwrap();
            manager.stabilization.read().get_frame_transform_at::<RGBA8>(0, None, &buffers).matrices.len()
        };
        assert!(render_matrix_count(&stab) > 1);

        // Resolve can supply a changed value on a cached instance without a user-edited callback.
        params.set_bool(Params::RollingShutterCompensation, false).unwrap();
        let disabled = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert_eq!(disabled.params.read().frame_readout_time, 0.0);
        assert_eq!(render_matrix_count(&disabled), 1);
        assert_eq!(stab.params.read().frame_readout_time, 12.5);
        assert_eq!(params.get_f64(Params::RollingShutterReadout).unwrap(), 12.5);

        params.set_f64(Params::RollingShutterReadout, 9.75).unwrap();
        instance.param_changed(&mut params, &cache, Params::RollingShutterReadout, true).unwrap();
        params.set_bool(Params::RollingShutterCompensation, true).unwrap();
        instance.param_changed(&mut params, &cache, Params::RollingShutterCompensation, true).unwrap();
        assert_eq!(disabled.params.read().frame_readout_time, 9.75);
        assert!(render_matrix_count(&disabled) > 1);

        params.set_bool(Params::RollingShutterCompensation, false).unwrap();
        let same_manager = instance.stab_manager(&mut params, &cache, size, false).unwrap();
        assert!(Arc::ptr_eq(&same_manager, &disabled));
        assert_eq!(render_matrix_count(&same_manager), 1);

        params.set_bool(Params::RollingShutterCompensation, true).unwrap();
        let reopened = instance.stab_manager(&mut params, &self::cache(), size, false).unwrap();
        assert_eq!(reopened.params.read().frame_readout_time, 9.75);
    }

    #[test]
    fn ofx_source_change_keeps_adjustments_and_loads_destination_metadata() {
        let mut copied = params();
        copied.set_bool(Params::IncludeProjectData, true).unwrap();
        copied.set_f64(Params::RollingShutterReadout, UNSET_ROLLING_SHUTTER_READOUT).unwrap();
        copied.set_string(Params::ProjectData, &serde_json::json!({
            "version": 4,
            "video_info": { "width": 3840, "height": 2160, "rotation": 270.0, "fps": 25.0, "duration_ms": 1000.0, "num_frames": 25 },
            "calibration_data": serde_json::from_str::<serde_json::Value>(include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json")).unwrap(),
            "stabilization": { "frame_readout_time": 12.5 },
        }).to_string()).unwrap();
        let adjustments = [
            (Params::Smoothness, 84.0),
            (Params::LensCorrectionStrength, 37.0),
            (Params::Rotation, 90.0),
            (Params::InputRotation, 90.0),
            (Params::InputVerticalStretch, 1.42),
            (Params::CustomSqueezeRatio, 1.27),
            (Params::VideoSpeed, 100.0),
        ];
        for (param, value) in adjustments {
            copied.set_f64(param, value).unwrap();
        }
        copied.set_i32(Params::SqueezeRatio, 10).unwrap();
        copied.set_string(Params::VerticalStretchControlVersion, "1").unwrap();
        copied.set_i32(Params::VerticalSqueezeRatio, 10).unwrap();
        copied.set_i32(Params::Zooming, 1).unwrap();
        let mut fresh = copied.clone();
        let mut instance = GyroflowPluginBaseInstance {
            reload_values_from_project: true,
            keep_adjustments: true,
            keep_input_adjustments: true,
            ..Default::default()
        };
        let destination = instance.stab_manager(&mut copied, &cache(), (1920, 1080), false).unwrap();
        for (param, value) in adjustments {
            assert_eq!(copied.get_f64(param).unwrap(), value, "{param:?}");
        }
        assert_eq!(GyroflowPluginBase::get_squeeze(&copied), 1.27);
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&copied), 1.42);
        assert_eq!(copied.get_i32(Params::Zooming).unwrap(), 1);
        assert_eq!(destination.params.read().size, (3840, 2160));
        assert_eq!(instance.fps, 25.0);
        assert_eq!(copied.get_f64(Params::RollingShutterReadout).unwrap(), 12.5);
        assert!(!instance.keep_adjustments);

        let mut instance = GyroflowPluginBaseInstance {
            keep_input_adjustments: true,
            ..Default::default()
        };
        instance.stab_manager(&mut fresh, &cache(), (1920, 1080), false).unwrap();
        assert_eq!(fresh.get_f64(Params::LensCorrectionStrength).unwrap(), 0.0);
        assert_eq!(GyroflowPluginBase::get_vertical_stretch(&fresh), 1.5);
    }

    #[test]
    fn reopened_anamorphic_effect_recovers_from_thumbnail_framing() {
        let cache = cache();
        let mut params = params();
        params.set_bool(Params::IncludeProjectData, true).unwrap();
        params.set_string(Params::ProjectData, &serde_json::json!({
            "version": 4,
            "video_info": { "width": 3840, "height": 2160, "rotation": 270.0, "fps": 24.0, "duration_ms": 1000.0, "num_frames": 24 },
            "calibration_data": serde_json::from_str::<serde_json::Value>(include_str!("../tests/fixtures/sony_aivascope_vertical_1_5x.json")).unwrap(),
        }).to_string()).unwrap();
        params.set_f64(Params::Rotation, 270.0).unwrap();
        params.set_f64(Params::InputRotation, 270.0).unwrap();
        params.set_f64(Params::InputVerticalStretch, 1.5).unwrap();
        params.set_f64(Params::ZoomLimit, 130.0).unwrap();
        params.set_i32(Params::Zooming, 1).unwrap();

        let restored_instance = || GyroflowPluginBaseInstance {
            fixed_output_size: true,
            crop_to_timeline_window: true,
            anamorphic_adjust_size: false,
            reload_values_from_project: false,
            ..Default::default()
        };
        let mut restored = restored_instance();
        let thumbnail = restored.stab_manager(&mut params, &cache, (80, 161), false).unwrap();
        let thumbnail_aspect = thumbnail.params.read().output_size;
        let thumbnail_limit = restored.zoom_limit_ratio(&params);
        assert!(restored.timeline_window(&params).is_some());

        let timeline = (3240, 3840);
        restored.update_timeline_size(&params, &cache, timeline);
        let stab = restored.stab_manager(&mut params, &cache, timeline, false).unwrap();
        let aspect = stab.params.read().output_size;
        assert_ne!(thumbnail_aspect, aspect);
        assert_ne!(thumbnail_limit, restored.zoom_limit_ratio(&params));
        assert_eq!(restored.timeline_window(&params), None);
        let border: serde_json::Value = serde_json::from_str(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap();
        assert_eq!((border["w"].as_f64(), border["h"].as_f64()), (Some(3840.0), Some(2160.0)));
        assert_eq!(params.get_i32(Params::Zooming).unwrap(), 1);

        // Another restored instance can attach to the manager without reimporting the project.
        let mut shared = restored_instance();
        params.set_string(Params::SqueezeBorder, "{}").unwrap();
        let cached = shared.stab_manager(&mut params, &cache, timeline, false).unwrap();
        assert!(Arc::ptr_eq(&stab, &cached));
        assert_eq!(shared.original_video_size, (3840, 2160));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&params.get_string(Params::SqueezeBorder).unwrap()).unwrap(), border);
    }

    #[test]
    fn edits_of_a_copy_leave_the_shared_stabilization_alone() {
        for param in [Params::Smoothness, Params::ToggleOverview, Params::OutputWidth] {
            let cache = cache();
            let mut params_a = params();
            let (a, shared) = loaded(&mut params_a, &cache, false);
            let checksum = a.keyframable_params.read().checksum();

            let mut params_b = params_a.clone();
            let mut b = GyroflowPluginBaseInstance::default();
            b.stab_manager(&mut params_b, &cache, (1920, 1080), false).unwrap();
            params_b.f64s.insert(Params::Smoothness, 80.0);
            params_b.bools.insert(Params::ToggleOverview, true);
            params_b.f64s.insert(Params::OutputWidth, 1080.0);
            b.param_changed(&mut params_b, &cache, param, true).unwrap();

            assert!(b.ever_changed);
            assert_ne!(id(&params_b), id(&params_a));
            assert!(b.managers.iter().all(|(_, x)| !Arc::ptr_eq(x, &shared)));
            assert!(reads_from(&shared, &a) && a.keyframable_params.read().checksum() == checksum);
            assert!(!shared.params.read().fov_overview);
        }
    }

    #[test]
    fn keyframes_changed_without_an_edit_fork_a_copy() {
        let cache = cache();
        let mut params_a = params();
        let (a, shared) = loaded(&mut params_a, &cache, false);
        let checksum = a.keyframable_params.read().checksum();

        let mut params_b = params_a.clone();
        let mut b = GyroflowPluginBaseInstance::default();
        b.stab_manager(&mut params_b, &cache, (1920, 1080), false).unwrap();
        params_b.f64s.insert(Params::Fov, 1.5);
        b.keyframable_params_changed(&mut params_b, &cache, &[Params::Fov]).unwrap();

        assert!(b.ever_changed);
        let stab = b.stab_manager(&mut params_b, &cache, (1920, 1080), false).unwrap();
        assert!(!Arc::ptr_eq(&stab, &shared) && reads_from(&stab, &b));
        assert_ne!(b.keyframable_params.read().checksum(), checksum);
        assert!(reads_from(&shared, &a) && a.keyframable_params.read().checksum() == checksum);
    }

    #[test]
    fn an_instance_of_its_own_sets_up_its_stabilization_again() {
        let cache = cache();
        let mut params = params();
        let (_, stab) = loaded(&mut params, &cache, true);

        // Restored from before an undo or a revert, with other values than it had when it set it up
        params.bools.insert(Params::ToggleOverview, true);
        let mut restored = GyroflowPluginBaseInstance { ever_changed: true, ..Default::default() };
        let found = restored.stab_manager(&mut params, &cache, (1920, 1080), false).unwrap();
        assert!(Arc::ptr_eq(&found, &stab));
        assert!(stab.params.read().fov_overview && reads_from(&stab, &restored));
    }

    #[test]
    fn a_shared_instance_sets_up_another_stabilization_without_changing_the_shared_one() {
        let cache = cache();
        let mut params = params();
        let (mut a, shared) = loaded(&mut params, &cache, false);
        let checksum = keyframe_provider(&shared).unwrap().read().checksum();

        // Another project picked, loaded under another key, with values of its own
        params.f64s.insert(Params::Smoothness, 80.0);
        let other = StabilizationManager::default();
        a.configure(&mut params, &other, (0, 0), false).unwrap();
        assert!(reads_from(&other, &a));
        assert_eq!(keyframe_provider(&shared).unwrap().read().checksum(), checksum);
    }

    #[test]
    fn detaches_without_a_loaded_stabilization() {
        let cache = cache();
        let mut params = params();
        let before = id(&params);
        let mut inst = GyroflowPluginBaseInstance::default();
        inst.detach(&mut params, &cache).unwrap();
        assert!(inst.ever_changed && inst.managers.is_empty() && cache.lock().is_empty());
        assert_ne!(id(&params), before);
    }

    #[test]
    fn zoom_profile_is_embedded_with_its_per_frame_projection() {
        let mut params = params();
        let stab = StabilizationManager::default();
        stab.init_from_video_data(1000.0, 24.0, 24, (3840, 2160));
        stab.set_size(3840, 2160);
        let mut profile: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/sony_aivascope_1_5x.json")).unwrap();
        profile["input_horizontal_stretch"] = serde_json::json!(1.0);
        profile["input_vertical_stretch"] = serde_json::json!(1.0);
        profile["calib_dimension"] = serde_json::json!({ "w": 3840, "h": 2160 });
        profile["orig_dimension"] = profile["calib_dimension"].clone();
        profile["interpolations"] = serde_json::json!({
            "28": { "camera_matrix": [[3100.0, 0.0, 1920.0], [0.0, 3100.0, 1080.0], [0.0, 0.0, 1.0]],
                    "distortion_coeffs": [0.25, 0.0, 0.0, 0.0], "focal_length": 28 },
            "49": { "camera_matrix": [[5200.0, 0.0, 1920.0], [0.0, 5200.0, 1080.0], [0.0, 0.0, 1.0]],
                    "distortion_coeffs": [0.50, 0.0, 0.0, 0.0], "focal_length": 49 },
            "75": { "camera_matrix": [[7800.0, 0.0, 1920.0], [0.0, 7800.0, 1080.0], [0.0, 0.0, 1.0]],
                    "distortion_coeffs": [0.75, 0.0, 0.0, 0.0], "focal_length": 75 }
        });
        params.set_string(Params::EmbeddedLensProfile, &profile.to_string()).unwrap();
        GyroflowPluginBaseInstance::apply_embedded_presets(&params, &stab, false);
        assert!(GyroflowPluginBaseInstance::loaded_lens_name(&stab.lens.read()).ends_with("(28-75 mm)"));
        let mut metadata = gyroflow_core::gyro_source::FileMetadata::default();
        metadata.lens_positions.extend([(0, 28.0), (250_000, 40.0), (500_000, 75.0)]);
        let check = |stab: &StabilizationManager| {
            let compute = ComputeParams::from_manager(stab);
            for (timestamp, mm, fx) in [(0.0, 28.0, 3100.0), (250.0, 40.0, 4300.0), (500.0, 75.0, 7800.0)] {
                let (camera, coeffs, _, _, _, focal, source) = FrameTransform::get_lens_data_at_timestamp_with_metadata(&compute, &metadata, timestamp, false);
                assert_eq!(focal, Some(mm));
                assert!(source.per_frame);
                assert!((camera[(0, 0)] - fx).abs() < 1e-6);
                if mm == 40.0 {
                    assert!((coeffs[0] - (0.25 + 0.25 * 12.0 / 21.0)).abs() < 1e-6);
                }
            }
        };
        check(&stab);
        let project = stab.export_gyroflow_data(gyroflow_core::GyroflowProjectType::WithGyroData, "{}", None).unwrap();
        let reopened = StabilizationManager::default();
        reopened.import_gyroflow_data(project.as_bytes(), true, None, |_| (), Arc::new(AtomicBool::new(false)), &mut false, true).unwrap();
        reopened.set_size(3840, 2160);
        check(&reopened);
    }

    /// A project with a translation measured in the app, on an anamorphic lens: the plugin puts the lens's stretch at 1 and
    /// still applies it, and its checkbox switches it
    #[test]
    fn a_projects_translation_applies_and_is_switched_by_the_parameter() {
        use gyroflow_core::gyro_source::{ FileMetadata, OpticalTranslation, Quat64, TimeQuat, TranslationSample, optical_correction };
        use gyroflow_core::synchronization::optical_motion::{ context_checksum, measurement_params };
        let app = StabilizationManager::default();
        app.init_from_video_data(4000.0, 25.0, 100, (4992, 3328));
        app.lens.write().load_from_json_value(&serde_json::json!({
            "calib_dimension": { "w": 7738, "h": 3328 }, "distortion_model": "opencv_fisheye", "input_horizontal_stretch": 1.55,
            "fisheye_params": { "camera_matrix": [[9700.0, 0.0, 3869.0], [0.0, 9800.0, 1664.0], [0.0, 0.0, 1.0]], "distortion_coeffs": [0.1, 0.02, 0.0, 0.0] }
        }));
        let quats: TimeQuat = (0..=400i64).map(|i| (i * 10_000, Quat64::from_euler_angles(0.0, 0.01 * (i as f64 * 0.05).sin(), 0.0))).collect();
        {
            let mut gyro = app.gyro.write();
            gyro.duration_ms = 4000.0;
            gyro.integration_method = 0;
            gyro.file_metadata = FileMetadata { quaternions: quats, ..Default::default() }.into();
        }
        app.recompute_gyro();
        app.set_optical_translation_enabled(true);
        let walk = |t: f64| 0.01 * (t * 15.0).sin();
        let mut t = OpticalTranslation::new((0..100).map(|i| TranslationSample {
            timestamp_us: i * 40_000, frame: i as u32, focal_length_over_short_side: 2.9, track_age_s: 10.0, far_beta: 1.0, auto_beta: 1.0, weight: 1.0,
            layer_motion: [(walk(i as f64 * 0.04) - walk((i - 1) as f64 * 0.04)) as f32, 0.0], ..Default::default()
        }).collect(), Default::default());
        t.quats_checksum = optical_correction::checksum(&app.gyro.read().quaternions);
        t.context_checksum = context_checksum(&measurement_params(&app));
        app.set_optical_translation(Some(t));
        app.recompute_blocking();
        let active = |stab: &StabilizationManager| stab.gyro.read().optical_translation.as_ref().unwrap().is_active();
        assert!(active(&app));

        let project = app.export_gyroflow_data(gyroflow_core::GyroflowProjectType::WithGyroData, "{}", None).unwrap();
        let stab = StabilizationManager::default();
        stab.import_gyroflow_data(project.as_bytes(), true, None, |_| (), Arc::new(AtomicBool::new(false)), &mut false, true).unwrap();
        let mut params = params();
        params.i32s.insert(Params::IntegrationMethod, 0);
        params.set_bool(Params::TranslationStabilization, true).unwrap();
        let mut inst = GyroflowPluginBaseInstance::default();
        inst.configure(&mut params, &stab, (0, 0), true).unwrap();
        assert_eq!(stab.lens.read().input_horizontal_stretch, 1.0);
        assert!(active(&stab), "measured with the lens's stretch, applied without");
        let shift = |stab: &StabilizationManager| stab.gyro.read().optical_translation.as_ref().unwrap().max_shift();
        // Not the same amount: the zoom limit isn't, and so the smoothing it's planned for
        assert!(shift(&app) > 0.02 && shift(&stab) > 0.02, "{} {}", shift(&app), shift(&stab));

        inst.managers.put("x".into(), Arc::new(stab));
        params.set_bool(Params::TranslationStabilization, false).unwrap();
        inst.recompute_for(&params, Params::TranslationStabilization, false);
        let stab = inst.managers.peek("x").unwrap().clone();
        stab.recompute_blocking();
        assert!(!active(&stab));
        inst.update_loaded_state(&mut params, true);
        assert!(params.enabled[&Params::TranslationStabilization]);
        // Really another lens: not this measurement's
        params.set_bool(Params::TranslationStabilization, true).unwrap();
        inst.recompute_for(&params, Params::TranslationStabilization, false);
        stab.recompute_blocking();
        assert!(active(&stab));
        stab.lens.write().fisheye_params.camera_matrix[0][0] *= 1.1;
        stab.recompute_blocking();
        assert!(!active(&stab));
    }

    #[test]
    fn transcodes_are_the_same_footage() {
        let original = Footage { size: (3840, 2160), fps: 25.0, duration_ms: 10_000.0 };
        assert!(original.matches_scaled(&Footage { size: (1920, 1080), fps: 25.0, duration_ms: 10_040.0 }));
        assert!(original.matches_scaled(&Footage { size: (1080, 1920), ..original }));
        assert!(!original.matches(&Footage { size: (1920, 1080), ..original }));
        assert!(!original.matches_scaled(&Footage { size: (1440, 1080), ..original }));
        assert!(!original.matches_scaled(&Footage { size: (1920, 1080), fps: 30.0, ..original }));
        assert!(!original.matches_scaled(&Footage { size: (1920, 1080), duration_ms: 12_000.0, ..original }));
    }
}

