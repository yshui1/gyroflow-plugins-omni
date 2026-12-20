// SPDX-License-Identifier: GPL-3.0-or-later

//! Translation stabilization measured in the host, from the frames it hands the effect (`gyroflow_core`'s
//! `synchronization::optical_motion` tracks them, as the app does with the frames it decodes).
//!
//! The host's buffer isn't the recorded frame: it's scaled, turned upright, de-squeezed or cropped, upside down, in any
//! pixel format and color space. Each is sampled back to the recorded frame, small and gray, through the same mapping the
//! render reads it with (`GyroflowPluginBase::render_geometry_placed`)

use std::ops::Range;
use std::sync::{ Arc, atomic::AtomicBool };
use gyroflow_core::{ StabilizationManager, synchronization::optical_motion::OpticalMotionAnalysis };
use rayon::prelude::*;

/// The width the frames are tracked at
const TRACK_WIDTH: usize = 960;

const SLOWER: &str = "The timeline's frame rate is lower than the clip's, so some frames can't be read. Analyze it on a timeline with the clip's frame rate, then copy the effect";
const RETIMED: &str = "The clip is retimed, so its frames can't be read one by one. Analyze it before changing its speed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelDepth { Byte, Short, Half, Float }
impl PixelDepth {
    pub fn bytes_per_pixel(self) -> usize { match self { Self::Byte => 4, Self::Short | Self::Half => 8, Self::Float => 16 } }
    /// The luma of the RGBA pixel `p`
    #[inline(always)]
    fn luma(self, p: &[u8]) -> f32 {
        let v = |i: usize| -> f32 {
            match self {
                Self::Byte => p[i] as f32 / 255.0,
                Self::Short => u16::from_ne_bytes([p[i * 2], p[i * 2 + 1]]) as f32 / 65535.0,
                Self::Half => half_to_f32(u16::from_ne_bytes([p[i * 2], p[i * 2 + 1]])),
                Self::Float => f32::from_ne_bytes([p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]]),
            }
        };
        let y = 0.2126 * v(0) + 0.7152 * v(1) + 0.0722 * v(2);
        if y.is_finite() { y } else { 0.0 }
    }
}
fn half_to_f32(h: u16) -> f32 {
    let (sign, exponent, mantissa) = ((h >> 15) as u32, ((h >> 10) & 0x1f) as i32, (h & 0x3ff) as f32);
    let v = match exponent {
        0 => mantissa * 2f32.powi(-24),
        31 => f32::MAX,
        e => (1.0 + mantissa / 1024.0) * 2f32.powi(e - 15),
    };
    if sign == 1 { -v } else { v }
}

/// A frame as the host hands it, bottom row first
pub struct HostFrame<'a> {
    pub pixels: &'a [u8],
    /// Width, height, bytes per row
    pub size: (usize, usize, usize),
    pub depth: PixelDepth,
    /// Where the whole clip is in it, which may reach outside (`RenderGeometry::src_rect`), and how it's turned there
    /// (`RenderGeometry::kernel_rotation`)
    pub rect: (isize, isize, usize, usize),
    pub rotation: f64,
}

/// `frame` as the camera recorded it (`video` in size), upright, at `size`: the average of the pixels each covers. What's
/// outside of the buffer is the nearest edge's, which has no corner to track
fn to_recorded(frame: &HostFrame, video: (usize, usize), size: (usize, usize)) -> Vec<f32> {
    let (w, h, stride) = frame.size;
    let bpp = frame.depth.bytes_per_pixel();
    if w == 0 || h == 0 || frame.pixels.len() < stride * (h - 1) + w * bpp || stride < w * bpp { return vec![0.0; size.0 * size.1]; }
    let (sin, cos) = frame.rotation.to_radians().sin_cos();
    let (vw, vh) = (video.0 as f64, video.1 as f64);
    // The turned frame's size, as the kernel has it
    let turned = ((vw * cos - vh * sin).abs(), (vw * sin + vh * cos).abs());
    let scale = (frame.rect.2 as f64 / turned.0.max(1.0), frame.rect.3 as f64 / turned.1.max(1.0));
    let place = |u: f64, v: f64| -> (f64, f64) {
        let (x, y) = (u * vw - vw / 2.0, (1.0 - v) * vh - vh / 2.0);
        ((x * cos - y * sin + turned.0 / 2.0) * scale.0 + frame.rect.0 as f64, (x * sin + y * cos + turned.1 / 2.0) * scale.1 + frame.rect.1 as f64)
    };
    let mut out = vec![0.0f32; size.0 * size.1];
    out.par_chunks_mut(size.0).enumerate().for_each(|(j, row)| {
        for (i, out) in row.iter_mut().enumerate() {
            let a = place(i as f64 / size.0 as f64, j as f64 / size.1 as f64);
            let b = place((i + 1) as f64 / size.0 as f64, (j + 1) as f64 / size.1 as f64);
            let cells = |a: f64, b: f64, n: usize| -> Range<usize> {
                let from = a.min(b).round().clamp(0.0, (n - 1) as f64) as usize;
                from..(a.max(b).round().clamp(0.0, n as f64) as usize).max(from + 1)
            };
            let (xs, ys) = (cells(a.0, b.0, w), cells(a.1, b.1, h));
            let mut sum = 0.0;
            for y in ys.clone() {
                let line = &frame.pixels[y * stride..];
                for x in xs.clone() { sum += frame.depth.luma(&line[x * bpp..(x + 1) * bpp]); }
            }
            *out = sum / (xs.len() * ys.len()) as f32;
        }
    });
    out
}

/// The host's values to the 8 bits the tracker compares, the same for all of the clip: from the first frame, whatever the
/// color space is (scene linear, log, HDR), so its typical tone lands in the middle
#[derive(Clone, Copy, Debug)]
struct Levels { low: f32, range: f32, gamma: f32 }
impl Levels {
    fn of(values: &[f32]) -> Self {
        let mut v = values.to_vec();
        v.sort_by(f32::total_cmp);
        let at = |f: f32| v[((v.len() - 1) as f32 * f) as usize];
        // Some room above: a brighter part of the clip must not be all white
        let (low, high) = (at(0.005), at(0.995));
        let range = ((high - low) * 1.3).max(1e-5);
        let middle = ((at(0.5) - low) / range).clamp(0.01, 0.9);
        Self { low, range, gamma: (0.4f32.ln() / middle.ln()).clamp(0.3, 1.0) }
    }
    fn apply(&self, v: f32) -> u8 { (((v - self.low) / self.range).clamp(0.0, 1.0).powf(self.gamma) * 255.0).round() as u8 }
}

/// When the host shows each frame of the clip: its time may run at the timeline's frame rate, not the clip's
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostTimes { first: f64, step: f64 }
impl HostTimes {
    /// From the frames the host says the clip has, `first` to `last` at `host_fps`, and the clip's own. An
    /// error says to the user why it has no time for each of them
    pub fn new((first, last): (f64, f64), host_fps: f64, frames: usize, fps: f64) -> Result<Self, String> {
        let (length, step) = (last - first + 1.0, host_fps / fps);
        // The same frame rate, or another one set in the clip's attributes. Rates this close (29.97 on 30, 24 on 23.976) are
        // told apart by the rates only: it's a thousand frames until the lengths differ by one
        if (step - 1.0).abs() < 1e-4 || ((length - frames as f64).abs() <= 1.5 && (step - 1.0).abs() > 0.01) {
            return if (length - frames as f64).abs() <= 1.5 { Ok(Self { first, step: 1.0 }) } else { Err(RETIMED.into()) };
        }
        if !step.is_finite() || (length - frames as f64 * step).abs() > 2.0 * step.max(1.0) { return Err(RETIMED.into()); }
        if step < 0.99 { return Err(SLOWER.into()); }
        Ok(Self { first, step })
    }
    /// The first time the frame is shown at. Resolve shows the one a whole time falls into, or is this close before: told
    /// from the pictures it hands for 23.976 and 29.97 fps clips on a 30 fps timeline
    pub fn of(&self, frame: usize) -> f64 {
        const TOLERANCE: f64 = 0.0025;
        if self.step == 1.0 { self.first + frame as f64 } else { self.first + ((frame as f64 - TOLERANCE) * self.step).ceil().max(0.0) }
    }
}

/// An analysis under way, for the stabilization it was started for
pub struct TranslationAnalysis {
    pub stab: Arc<StabilizationManager>,
    analysis: OpticalMotionAnalysis,
    cancel: Arc<AtomicBool>,
    video: (usize, usize),
    fps: f64,
    size: (usize, usize),
    levels: Option<Levels>,
    /// The clip's frames to analyze, and the next one
    frames: Range<usize>,
    next: usize,
    /// The last one fed, and how many were the same as the one before: the host had no other
    last: Vec<u8>,
    repeated: usize,
    pub started: std::time::Instant,
}

impl TranslationAnalysis {
    /// For the clip's `frames`. An error says why it can't be, to the user
    pub fn start(stab: Arc<StabilizationManager>, frames: Range<usize>) -> Result<Self, String> {
        if !stab.gyro.read().has_motion() { return Err("No gyro data in this file".into()); }
        let (video, fps) = { let p = stab.params.read(); (p.size, p.fps) };
        if video.0 == 0 || video.1 == 0 || !(fps > 0.0) || frames.len() < 10 { return Err("The clip is too short to analyze".into()); }
        let cancel = Arc::new(AtomicBool::new(false));
        let analysis = OpticalMotionAnalysis::from_manager(&stab, cancel.clone())?;
        let width = video.0.min(TRACK_WIDTH);
        let size = (width, ((video.1 as f64 * width as f64 / video.0 as f64 / 2.0).round() * 2.0).max(2.0) as usize);
        Ok(Self { stab, analysis, cancel, video, fps, size, levels: None, next: frames.start, last: Vec::new(), repeated: 0, frames, started: std::time::Instant::now() })
    }

    /// The frame to feed next, `None` once it has all of them
    pub fn next_frame(&self) -> Option<usize> { (self.next < self.frames.end).then_some(self.next) }
    /// Done so far, 0 to 1
    pub fn progress(&self) -> f64 { (self.next - self.frames.start) as f64 / self.frames.len().max(1) as f64 }
    pub fn frame_count(&self) -> usize { self.frames.len() }

    pub fn feed(&mut self, frame: &HostFrame) -> Result<(), String> {
        let recorded = to_recorded(frame, self.video, self.size);
        let levels = *self.levels.get_or_insert_with(|| Levels::of(&recorded));
        let gray: Vec<u8> = recorded.par_iter().map(|v| levels.apply(*v)).collect();
        // Not a frame of its own: the host had no other
        if gray == self.last {
            self.repeated += 1;
            self.next += 1;
            return Ok(());
        }
        let timestamp_us = (self.next as f64 * 1_000_000.0 / self.fps).round() as i64;
        self.analysis.feed_frame(timestamp_us, self.size.0 as u32, self.size.1 as u32, self.size.0, &gray)?;
        self.last = gray;
        self.next += 1;
        Ok(())
    }
    /// The host has no frame here: the clip ends for it
    pub fn end_here(&mut self) { self.frames.end = self.next; }

    /// Measures the translation and puts it into the stabilization, switched on. Returns it as it's kept in the host's
    /// project (`load`)
    pub fn finish(self, cancelled: impl Fn() -> bool) -> Result<String, String> {
        if self.frames.len() < 10 { return Err("The clip is too short to analyze".into()); }
        if self.repeated * 20 > self.frames.len() {
            log::warn!("Translation analysis: {} of {} frames were repeated", self.repeated, self.frames.len());
            return Err(RETIMED.into());
        }
        let measured = self.analysis.finish()?;
        self.stab.set_optical_translation_enabled(true);
        self.stab.measure_translation_of(&measured, || cancelled() || self.cancel.load(std::sync::atomic::Ordering::Relaxed))?;
        let gyro = self.stab.gyro.read();
        let t = gyro.optical_translation.as_deref().ok_or("No movement was measured")?;
        if t.measured_pairs * 4 < t.pairs { return Err("Too little detail in the picture to measure the movement".into()); }
        log::info!("Translation analysis: {} frames in {:.1} s, {} of {} steps measured", self.frames.len(), self.started.elapsed().as_secs_f64(), t.measured_pairs, t.pairs);
        gyroflow_core::util::compress_to_base91_cbor(t).ok_or_else(|| "The measurement couldn't be saved".into())
    }
}

/// Puts a measurement kept in the host's project (`TranslationAnalysis::finish`) into `stab`, set up as it's going to be
/// rendered. Only one of this very clip, lens and timing: false for another's, which stays out
pub fn load(stab: &StabilizationManager, data: &str) -> bool {
    if data.is_empty() { return false; }
    let Ok(t) = gyroflow_core::util::decompress_from_base91_cbor::<gyroflow_core::gyro_source::OpticalTranslation>(data) else {
        log::warn!("The saved translation measurement can't be read");
        return false;
    };
    let applies = stab.translation_applies(&t);
    if applies { stab.set_optical_translation(Some(t)); } else { log::info!("The saved translation was measured on another clip, lens or timing"); }
    applies
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recorded picture no turn or flip maps onto itself
    fn scene(u: f64, v: f64) -> f32 { (0.1 + 0.5 * u + 0.3 * v * v + if u < 0.3 && v < 0.2 { 0.1 } else { 0.0 }) as f32 }

    /// What a host hands for it: turned clockwise on screen by `rotation`, over `rect` of the buffer (in rows from the top),
    /// stored bottom row first
    fn hosted(rotation: i32, rect: (isize, isize, usize, usize), size: (usize, usize), depth: PixelDepth) -> Vec<u8> {
        let mut out = Vec::with_capacity(size.0 * size.1 * depth.bytes_per_pixel());
        for row in (0..size.1).rev() {
            for x in 0..size.0 {
                let (s, t) = ((x as f64 + 0.5 - rect.0 as f64) / rect.2 as f64, (row as f64 + 0.5 - rect.1 as f64) / rect.3 as f64);
                let (u, v) = match rotation { 90 => (t, 1.0 - s), 180 => (1.0 - s, 1.0 - t), 270 => (1.0 - t, s), _ => (s, t) };
                let y = if (0.0..1.0).contains(&s) && (0.0..1.0).contains(&t) { scene(u, v) } else { 0.0 };
                for c in [y, y, y, 1.0] {
                    match depth {
                        PixelDepth::Byte => out.push((c * 255.0).round() as u8),
                        PixelDepth::Short => out.extend(((c * 65535.0).round() as u16).to_ne_bytes()),
                        PixelDepth::Half => out.extend({ let e = c.log2().floor() as i32; ((((e + 15) as u16) << 10) | (((c / 2f32.powi(e) - 1.0) * 1024.0).round() as u16).min(1023)).to_ne_bytes() }),
                        PixelDepth::Float => out.extend(c.to_ne_bytes()),
                    }
                }
            }
        }
        out
    }

    #[test]
    fn the_hosts_frame_comes_back_as_it_was_recorded() {
        use crate::{ GyroflowPluginBase, HostScaling };
        let video = (1600, 900);
        for (rotation, buffer, scaling, par) in [
            (0, (800, 450), HostScaling::Fit, 1.0), (0, (800, 600), HostScaling::Fit, 1.0), (90, (450, 800), HostScaling::Fit, 1.0),
            (180, (800, 450), HostScaling::Fit, 1.0), (270, (800, 800), HostScaling::Fit, 1.0),
            (0, (800, 450), HostScaling::Fit, 1.5), (90, (800, 800), HostScaling::Fit, 1.5), (0, (800, 600), HostScaling::Stretch, 1.5), (0, (800, 600), HostScaling::Crop, 1.5),
        ] {
            // The render's own mapping. `InputRotation` is a turn of the image as it's seen
            let g = GyroflowPluginBase::render_geometry_placed(video, rotation as f64, buffer, buffer, false, true, true, scaling, par);
            for depth in [PixelDepth::Byte, PixelDepth::Short, PixelDepth::Float] {
                let top = buffer.1 as isize - g.src_rect.1 - g.src_rect.3 as isize;
                let pixels = hosted(if rotation == 90 { 270 } else if rotation == 270 { 90 } else { rotation }, (g.src_rect.0, top, g.src_rect.2, g.src_rect.3), buffer, depth);
                let got = to_recorded(&HostFrame { pixels: &pixels, size: (buffer.0, buffer.1, buffer.0 * depth.bytes_per_pixel()), depth, rect: g.src_rect, rotation: g.kernel_rotation }, video, (160, 90));
                for j in 5..85 { for i in 5..155 {
                    let (u, v) = ((i as f64 + 0.5) / 160.0, (j as f64 + 0.5) / 90.0);
                    if (u - 0.3).abs() < 0.03 || (v - 0.2).abs() < 0.03 { continue; }
                    // What the host cropped away isn't there to read
                    if scaling == HostScaling::Crop && (u - 0.5).abs() * g.src_rect.2 as f64 > buffer.0 as f64 / 2.0 - 10.0 { continue; }
                    let want = scene(u, v);
                    assert!((got[j * 160 + i] - want).abs() < 0.02, "{rotation} {buffer:?} {scaling:?} {par} {depth:?} at {i},{j}: {} for {want}", got[j * 160 + i]);
                } }
            }
        }
    }

    #[test]
    fn host_times_follow_the_timelines_frame_rate() {
        let same = HostTimes::new((0.0, 815.0), 23.976, 816, 23.976).unwrap();
        assert_eq!((same.of(0), same.of(815)), (0.0, 815.0));
        // Another frame rate set in the clip's attributes: the same frames, shown slower
        assert_eq!(HostTimes::new((0.0, 815.0), 23.976, 816, 59.94), Ok(same));
        // The clip on a 30 fps timeline: every frame once, each within the clip
        let faster = HostTimes::new((0.0, 1020.0), 30.0, 816, 23.976).unwrap();
        let shown: Vec<f64> = (0..816).map(|i| faster.of(i)).collect();
        assert!(shown.windows(2).all(|w| w[1] > w[0]) && shown[815] <= 1020.0);
        assert!(shown.iter().enumerate().all(|(i, t)| (t * 23.976 / 30.0 + 0.0025).floor() as usize == i));
        // Nearly the same: Resolve repeats the third frame of a 29.97 fps clip on a 30 fps timeline
        let near = HostTimes::new((0.0, 649.0), 30.0, 650, 30000.0 / 1001.0).unwrap();
        assert_eq!([0, 1, 2, 3, 4].map(|i| near.of(i)), [0.0, 1.0, 2.0, 4.0, 5.0]);
        // And leaves out one in a thousand the other way around
        assert!(HostTimes::new((0.0, 1998.0), 23.976023976, 2000, 24.0).is_ok());
        // Slowed down on the timeline
        assert_eq!(HostTimes::new((0.0, 1631.0), 23.976, 816, 23.976), Err(RETIMED.to_string()));
        // Some of the frames are never shown on a slower timeline
        assert!(HostTimes::new((0.0, 399.0), 23.976, 1000, 59.94).is_err());
    }

    #[test]
    fn half_floats_and_levels() {
        for v in [0.0f32, 0.1, 0.5, 1.0, 4.0] {
            let bits = if v == 0.0 { 0 } else { let e = v.log2().floor() as i32; (((e + 15) as u16) << 10) | ((v / 2f32.powi(e) - 1.0) * 1024.0).round() as u16 };
            assert!((half_to_f32(bits) - v).abs() <= v * 0.001);
        }
        // A dark linear picture uses the range like a graded one
        for scale in [0.02, 1.0, 20.0] {
            let v: Vec<f32> = (0..1000).map(|i| (i as f32 / 1000.0).powi(2) * scale).collect();
            let l = Levels::of(&v);
            let middle = l.apply(v[500]);
            assert!(middle > 80 && middle < 130, "{scale}: {middle}");
            assert!(l.apply(v[999]) > 200 && l.apply(v[0]) < 10);
        }
    }
}
