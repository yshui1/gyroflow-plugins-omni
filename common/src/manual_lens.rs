//! The "Generic profile" settings: a lens nobody calibrated, sized from its focal length, in place of the clip's
//! lens profile, spherical or anamorphic (`gyroflow_core::generic_lens`). A SIGMA fp CinemaDNG take gets it per frame
//! through `fsg2` (the camera reports its sensor mode); any other clip gets a lens profile synthesized here.
use gyroflow_core::StabilizationManager;
use gyroflow_core::generic_lens::{ GenericLens, SqueezeDirection };
use gyroflow_core::lens_profile::LensProfile;
use crate::{ fsg2, video_metadata };

/// The anamorphic squeezes of the "Anamorphic squeeze" menu, index 0 = spherical; the index after the last = Custom
pub const SQUEEZE_OPTIONS: [f64; 9] = [1.0, 1.25, 4.0 / 3.0, 1.5, 1.55, 1.6, 1.65, 1.8, 2.0];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ManualLens {
    pub focal_mm: f64,
    /// The corner distortion against an ideal lens (a fraction), None = the typical one for the focal length
    pub corner: Option<f64>,
    /// The width of the sensor area the clip records, in mm, when the clip doesn't report it
    pub sensor_width_mm: f64,
    /// The anamorphic squeeze, 1 for a spherical lens
    pub squeeze: f64,
    /// The squeeze's axis on the recorded sensor, before the video rotation (Vertical: vertical anamorphic, Vertiscope)
    pub direction: SqueezeDirection,
}

impl ManualLens {
    pub fn fsg2_options(&self) -> fsg2::Options {
        fsg2::Options { manual_focal_mm: Some(self.focal_mm), manual_corner: self.corner, squeeze: self.squeeze, direction: self.direction }
    }

    fn generic(&self, sensor_width_mm: f64) -> GenericLens {
        GenericLens { focal_mm: self.focal_mm, sensor_width_mm, corner: self.corner, squeeze: self.squeeze, direction: self.direction }
    }

    /// The de-squeeze of the recorded frame (horizontal, vertical), for the stretch controls
    pub fn stretch(&self) -> (f64, f64) {
        self.generic(self.sensor_width_mm).stretch()
    }

    /// An ideal rectilinear lens in Gyroflow's (OpenCV fisheye) model, with the barrel of `lensfit::generic_rectilinear`,
    /// squeezed along `direction` when anamorphic
    pub fn profile(&self, width: usize, height: usize, sensor_width_mm: f64) -> LensProfile {
        self.generic(sensor_width_mm).profile(width, height)
    }
}

/// The width of the sensor area the clip records, in mm, from its lens metadata: pixel pitch times capture area
/// (Sony), the frame width at the focal length in pixels (SIGMA fp CinemaDNG), or the metadata sidecar's lens
/// profile (SIGMA fp II)
pub fn clip_sensor_width_mm(stab: &StabilizationManager) -> Option<f64> {
    let width = stab.params.read().size.0 as f64;
    let from_frames = {
        let gyro = stab.gyro.read();
        let md = gyro.file_metadata.read();
        let valid = |mm: f64| (mm.is_finite() && mm > 1.0 && mm < 100.0).then_some(mm);
        md.lens_params.values().find_map(|l| {
            let (pitch, area) = (l.pixel_pitch?, l.capture_area_size?);
            valid(pitch.0 as f64 / 1_000_000.0 * area.0 as f64)
        }).or_else(|| md.lens_params.values().find_map(|l| {
            let (mm, px) = (l.focal_length? as f64, l.pixel_focal_length?.0 as f64);
            valid(width * mm / px)
        }))
    };
    from_frames.or_else(|| video_metadata::sidecar_lens(stab).1)
}

/// The focal length (mm) and the sensor width (mm) of the clip's lens metadata, where it has them: per frame, else
/// from the metadata sidecar (SIGMA fp II)
pub fn clip_lens_metadata(stab: &StabilizationManager) -> (Option<f64>, Option<f64>) {
    let focal_mm = {
        let gyro = stab.gyro.read();
        let md = gyro.file_metadata.read();
        md.lens_params.values().find_map(|l| l.focal_length.map(f64::from).filter(|mm| mm.is_finite() && *mm > 0.0))
    };
    (focal_mm.or_else(|| video_metadata::sidecar_lens(stab).0), clip_sensor_width_mm(stab))
}

/// Whether the clip has a lens to stabilize with: a calibrated profile (matched, loaded or its project's), or the camera's
/// own distortion data per frame (Sony). A focal length alone, which the core makes a profile "Not calibrated" of, is none
pub fn has_lens(stab: &StabilizationManager) -> bool {
    let calibrated = {
        let lens = stab.lens.read();
        !lens.fisheye_params.distortion_coeffs.is_empty() || lens.has_interpolations()
    };
    calibrated || stab.gyro.read().file_metadata.read().lens_params.values().any(|l| !l.distortion_coefficients.is_empty())
}

/// Whether the generic profile is the lens for a clip by default: it has no other (`has_lens`), and `focal_mm` and
/// `sensor_width_mm` are what its metadata says (`clip_lens_metadata`)
pub fn is_default_for(stab: &StabilizationManager, focal_mm: Option<f64>, sensor_width_mm: Option<f64>) -> bool {
    let Some(focal_mm) = focal_mm else { return false; };
    if has_lens(stab) { return false; }
    // A few mm on a sensor of unknown size is a phone's or an action camera's, nowhere near the full frame it'd be taken for
    if sensor_width_mm.is_none() && focal_mm < 10.0 { return false; }
    // Zooming with the focal length in pixels: the core follows it per frame without a profile, and one focal length doesn't
    let gyro = stab.gyro.read();
    let md = gyro.file_metadata.read();
    !(md.lens_focal_length_varies() && md.lens_params.values().any(|l| l.pixel_focal_length.is_some()))
}

/// Whether the camera's lens data is in square pixels, as far as it tells: a pixel aspect is the lens's squeeze then, not
/// the recording format's (a 1440x1080 recording of a spherical lens)
pub fn records_square_pixels(stab: &StabilizationManager) -> bool {
    let gyro = stab.gyro.read();
    let md = gyro.file_metadata.read();
    md.lens_params.values().find_map(|l| l.valid_pixel_focal_length()).is_none_or(|(fx, fy)| (fx / fy - 1.0).abs() < 0.02)
}

/// Makes the camera's own lens data, where that's the lens, an anamorphic lens's: `stretch` (horizontal, vertical) is what
/// de-squeezes the recorded frame. The camera tells the focal length and distortion of a spherical lens, with no word of
/// the squeeze (Sony); across the squeeze axis the lens images with a focal length that many times shorter. In the
/// recorded pixels, as a calibrated anamorphic profile is used here, its stretch at 1. A profile, which has its squeeze in
/// its own camera matrix, stays as it is. Returns whether it did
pub fn squeeze_camera_lens(stab: &StabilizationManager, stretch: (f64, f64)) -> bool {
    let valid = |s: f64| if s.is_finite() && s > 1.0 { s } else { 1.0 };
    let (h, v) = (valid(stretch.0), valid(stretch.1));
    if h < 1.001 && v < 1.001 { return false; }
    {
        let lens = stab.lens.read();
        if !lens.fisheye_params.distortion_coeffs.is_empty() || lens.has_interpolations()
            || lens.input_horizontal_stretch > 1.001 || lens.input_vertical_stretch > 1.001 { return false; }
    }
    let (width, height) = { let size = stab.params.read().size; (size.0 as f64, size.1 as f64) };
    {
        let mut gyro = stab.gyro.write();
        let mut md = gyro.file_metadata.read().clone();
        let mut squeezed = false;
        for l in md.lens_params.values_mut() {
            // Where the camera has it in mm only, as the core works it out from the pixel pitch and the capture area
            let focal = l.valid_pixel_focal_length().map(|f| (f.0 as f64, f.1 as f64)).or_else(|| {
                if !l.has_geometry() { return None; }
                let (mm, pitch, area) = (l.valid_focal_length()? as f64 * 1_000_000.0, l.pixel_pitch?, l.capture_area_size?);
                Some((mm / (pitch.0 as f64 * area.0 as f64) * width, mm / (pitch.1 as f64 * area.1 as f64) * height))
            });
            if let Some((fx, fy)) = focal {
                l.pixel_focal_length = Some(((fx / h) as f32, (fy / v) as f32));
                squeezed = true;
            }
        }
        if !squeezed { return false; }
        gyro.file_metadata = md.into();
    }
    if let [x, y, ..] = stab.lens.write().fisheye_params.camera_matrix.as_mut_slice() {
        x[0] /= h;
        y[1] /= v;
    }
    log::info!("The camera's lens data taken for an anamorphic lens's, by the input stretch: {h} x {v}");
    true
}

/// Replaces the lens with the generic one, sized on the clip's own sensor area when it reports it
pub fn apply(stab: &StabilizationManager, lens: &ManualLens) -> crate::PluginResult<()> {
    let (width, height) = stab.params.read().size;
    if width == 0 || height == 0 { return Err("The clip has no size".into()); }
    let sensor_width_mm = clip_sensor_width_mm(stab).unwrap_or(lens.sensor_width_mm);
    let profile = lens.profile(width, height, sensor_width_mm);
    log::info!("Generic profile {lens:?} on {width}x{height}: sensor width {sensor_width_mm:.2} mm, fx {:.1}, fy {:.1}, coefficients {:?}",
        profile.fisheye_params.camera_matrix[0][0], profile.fisheye_params.camera_matrix[1][1], profile.fisheye_params.distortion_coeffs);
    stab.load_lens_profile(&profile.get_json_value()?.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gyroflow_core::filesystem;

    /// Image radius in pixels of a ray `theta` off the axis, in the OpenCV fisheye model
    fn radius(fx: f64, k: &[f64], theta: f64) -> f64 {
        let t2 = theta * theta;
        fx * theta * (1.0 + k[0] * t2 + k[1] * t2 * t2 + k[2] * t2.powi(3) + k[3] * t2.powi(4))
    }

    #[test]
    fn full_frame_profile_from_the_focal_length() {
        let lens = ManualLens { focal_mm: 80.0, corner: Some(0.0), sensor_width_mm: 36.0, squeeze: 1.0, direction: SqueezeDirection::Horizontal };
        let profile = lens.profile(3840, 2160, 36.0);
        assert!((profile.fisheye_params.camera_matrix[0][0] - 3840.0 * 80.0 / 36.0).abs() < 1e-9);
        // No corner distortion: rectilinear, the corner where tan(theta) * fx puts it
        let fx = profile.fisheye_params.camera_matrix[0][0];
        let corner = (1920.0f64).hypot(1080.0);
        let theta = (corner / fx).atan();
        assert!((radius(fx, &profile.fisheye_params.distortion_coeffs, theta) - corner).abs() < 0.01);
    }

    /// A 1.5x anamorphic on a full frame 3:2 recording: the spherical axis's focal from the pixel pitch, the squeeze
    /// axis's 1.5x shorter, the stretch controls' de-squeeze along that axis
    #[test]
    fn anamorphic_profile_squeezes_one_axis() {
        for (direction, stretch) in [(SqueezeDirection::Horizontal, (1.5, 1.0)), (SqueezeDirection::Vertical, (1.0, 1.5))] {
            let lens = ManualLens { focal_mm: 50.0, corner: None, sensor_width_mm: 36.0, squeeze: 1.5, direction };
            assert_eq!(lens.stretch(), stretch);
            let profile = lens.profile(6000, 4000, 36.0);
            let f = 6000.0 * 50.0 / 36.0;
            // In the recorded pixels: the plugin keeps the core's stretch at 1, the host de-squeezes after the effect
            let (fx, fy) = gyroflow_core::generic_lens::effective_focal_px(&profile, 6000, 4000, false);
            assert!((fx - f / stretch.0).abs() < 1e-9 && (fy - f / stretch.1).abs() < 1e-9, "{direction:?}: {fx} {fy}");
            assert_eq!((profile.input_horizontal_stretch, profile.input_vertical_stretch), stretch);
        }
    }

    /// Through the core as the plugin renders (stretch 1, the host de-squeezes after the effect): fx/fy is the squeeze's,
    /// fx shorter for a horizontal squeeze, fy for a vertical one (Vertiscope)
    #[test]
    fn anamorphic_profile_through_the_core() {
        for (direction, ratio) in [(SqueezeDirection::Horizontal, 1.0 / 1.5), (SqueezeDirection::Vertical, 1.5)] {
            let stab = StabilizationManager::default();
            stab.params.write().size = (6000, 4000);
            apply(&stab, &ManualLens { focal_mm: 50.0, corner: None, sensor_width_mm: 36.0, squeeze: 1.5, direction }).unwrap();
            assert_eq!(stab.lens.read().input_horizontal_stretch * stab.lens.read().input_vertical_stretch, 1.5, "{direction:?}: the profile's stretch");
            stab.set_input_horizontal_stretch(1.0);
            stab.set_input_vertical_stretch(1.0);
            let r = crate::GyroflowPluginBaseInstance::read_pixel_focal_ratio(&stab);
            assert!((r - ratio).abs() < 1e-6, "{direction:?}: fx/fy {r}");
        }
    }

    /// GYROFLOW_MANUAL_LENS_SONY_DIR=<folder of Sony clips of one zoom lens>, GYROFLOW_MANUAL_LENS_PROFILE=<its zoom profile>:
    /// the manual lens at each clip's own focal length against the calibration
    #[test]
    #[ignore = "requires Sony clips and their calibrated zoom profile"]
    fn sony_manual_lens_against_the_calibrated_zoom_profile() {
        let dir = std::env::var("GYROFLOW_MANUAL_LENS_SONY_DIR").expect("set GYROFLOW_MANUAL_LENS_SONY_DIR");
        let calibration = std::env::var("GYROFLOW_MANUAL_LENS_PROFILE").expect("set GYROFLOW_MANUAL_LENS_PROFILE");
        let mut clips: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mp4"))).collect();
        clips.sort();
        assert!(!clips.is_empty());
        for clip in clips {
            let path = clip.to_string_lossy().into_owned();
            let url = filesystem::path_to_url(&path);
            let stab = StabilizationManager::default();
            let mut file = filesystem::open_file(&url, false, false).unwrap();
            let size = file.size;
            crate::video_metadata::load_video_file(&stab, file.get_file(), size, &url).unwrap();
            let focal_mm = stab.gyro.read().file_metadata.read().lens_params.values().find_map(|l| l.focal_length).unwrap() as f64;
            let sensor_mm = clip_sensor_width_mm(&stab).expect("Sony clips report their sensor area");

            for corner in [None, Some(0.0)] {
                apply(&stab, &ManualLens { focal_mm, corner, sensor_width_mm: 36.0, squeeze: 1.0, direction: SqueezeDirection::Horizontal }).unwrap();
                let manual = stab.lens.read().clone();
                let (fx, k) = (manual.fisheye_params.camera_matrix[0][0], manual.fisheye_params.distortion_coeffs.clone());

                let reference = StabilizationManager::default();
                *reference.params.write() = stab.params.read().clone();
                reference.load_lens_profile(&calibration).unwrap();
                let calibrated = reference.lens.read().get_interpolated_lens_at(focal_mm);
                let (cfx, ck) = (calibrated.fisheye_params.camera_matrix[0][0], calibrated.fisheye_params.distortion_coeffs.clone());

                // Where the calibration's ray lands against the manual lens's, at image radii the calibration covers (its
                // high-order coefficients run away towards the corners of this one)
                let errors: Vec<String> = [500.0, 1000.0, 1500.0, 1920.0].iter().map(|&px: &f64| {
                    let (mut lo, mut hi) = (0.0, 1.5);
                    for _ in 0..60 { let mid = (lo + hi) / 2.0; if radius(cfx, &ck, mid) < px { lo = mid } else { hi = mid } }
                    format!("{px:.0} px {:+.1}", radius(fx, &k, lo) - px)
                }).collect();
                println!("{} {focal_mm:>5.1} mm, sensor {sensor_mm:.2} mm, {}: fx {fx:.0} vs calibrated {cfx:.0} ({:+.2} %), radius error {}",
                    clip.file_name().unwrap().to_string_lossy(), if corner.is_none() { "typical distortion" } else { "no distortion     " },
                    (fx / cfx - 1.0) * 100.0, errors.join(", "));
                assert!((fx / cfx - 1.0).abs() < 0.05, "focal within 5 % of the calibration");
            }
        }
    }
}
