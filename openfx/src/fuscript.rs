use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use gyroflow_plugin_base::parking_lot::Mutex;
use gyroflow_plugin_base::rfd;
use gyroflow_plugin_base::{ GyroflowPluginBase, HostScaling };
use std::time::{ Duration, Instant };

const FAILED_MSG: &str = "This feature relies on external scripting and is only available in paid Resolve Studio. You have to allow executing scripts:\n
Set \"Preferences -> General -> External scripting using\" to \"Local\".\n\n
It must be the currently displayed video on the timeline.\n
It is also impossible to query file path on a compound clip.\n\nIn any case, you can just select the video or project file using the \"Browse\" button.";

/// How Resolve places clips in the current timeline, as last read with fuscript (see `resolve_scaling`)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolveScalingInfo {
    /// The timeline's Mismatched resolution files setting, `None` when it's one the plugin doesn't follow
    pub timeline: Option<HostScaling>,
    /// The file of the clip under the playhead, and its own Scaling: `Some(None)` when it's one the plugin doesn't
    /// follow, `None` when it follows the timeline's
    pub item_path: String,
    pub item: Option<Option<HostScaling>>,
    /// The pixel aspect of the clip under the playhead (its Clip Attributes PAR), as a stretch of its width: Resolve
    /// de-squeezes the clip by it before the effect. `None` when it can't be told
    pub item_par: Option<f64>,
    /// The files of the timeline's other clips with their pixel aspects (up to 200), for the ones rendered
    /// without the playhead on them: a thumbnail, or a render started right after the project was opened
    pub pars: Vec<(String, f64)>,
}
impl ResolveScalingInfo {
    /// The scaling of the clip of `source_path`: its own when it's the one under the playhead, the timeline's otherwise
    pub fn for_clip(&self, source_path: &str) -> Option<HostScaling> {
        match self.item {
            Some(item) if !source_path.is_empty() && GyroflowPluginBase::same_file(&self.item_path, source_path) => item,
            _ => self.timeline,
        }
    }

    /// The pixel aspect Resolve gives the clip of `source_path` before the effect: the one under the playhead, or else
    /// another one of the timeline
    pub fn par_for_clip(&self, source_path: &str) -> Option<f64> {
        if source_path.is_empty() { return None; }
        if GyroflowPluginBase::same_file(&self.item_path, source_path) { return self.item_par; }
        self.pars.iter().find(|(path, _)| GyroflowPluginBase::same_file(path, source_path)).map(|(_, par)| *par)
    }

    /// A clip's PAR as Resolve's Clip Attributes name it: a number ("1.5", "1.33"), "Square", or "Cinemascope" (2x).
    /// The standard definition ones ("16:9 anamorphic", "4:3 standard definition") and anything else are `None`
    pub fn parse_par(par: &str) -> Option<f64> {
        let par = par.trim();
        if par.eq_ignore_ascii_case("square") { return Some(1.0); }
        if par.eq_ignore_ascii_case("cinemascope") { return Some(2.0); }
        let value = par.trim_end_matches(['x', 'X']).trim().parse::<f64>().ok()?;
        (value.is_finite() && value > 0.1 && value < 10.0).then_some(value)
    }

    /// Parses the output of `SCALING_SCRIPT`: the timeline setting, the item's Scaling and file, then the values of
    /// resolve.SCALE_USE_PROJECT, _CROP, _FIT, _FILL and _STRETCH (`nil` where the API doesn't have them), then the
    /// clip's PAR, then a `PAR|file` line for each of the timeline's clips
    fn parse(stdout: &str) -> Option<Self> {
        let lines = stdout.lines().map(str::trim).collect::<Vec<_>>();
        if lines.len() < 3 { return None; }
        let constant = |i: usize, default: i64| lines.get(3 + i).and_then(|x| x.parse::<f64>().ok()).map(|x| x as i64).unwrap_or(default);
        let (use_project, center_crop, fit, fill, stretch) = (constant(0, 0), constant(1, 1), constant(2, 2), constant(3, 3), constant(4, 4));
        let item = lines[1].parse::<f64>().ok().map(|x| x as i64).and_then(|x| {
            // The Inspector's Crop is a center crop with no resizing, its Fill the project setting's "with crop"
            if x == use_project { None }
            else if x == fit { Some(Some(HostScaling::Fit)) }
            else if x == fill { Some(Some(HostScaling::Crop)) }
            else if x == stretch { Some(Some(HostScaling::Stretch)) }
            else { let _ = center_crop; Some(None) }
        });
        let item_par = lines.get(8).and_then(|x| Self::parse_par(x));
        let pars = lines.iter().skip(9).filter_map(|x| {
            let (par, path) = x.split_once('|')?;
            Some((replace_frame_count(path), Self::parse_par(par)?))
        }).collect();
        Some(Self { timeline: HostScaling::from_resolve_setting(lines[0]), item_path: replace_frame_count(lines[2]), item, item_par, pars })
    }
}

const SCALING_SCRIPT: &str = "r = Resolve(); tl = r:GetProjectManager():GetCurrentProject():GetCurrentTimeline();
    print(tl:GetSetting('timelineInputResMismatchBehavior'));
    it = tl:GetCurrentVideoItem(); mp = it and it:GetMediaPoolItem();
    print(it and it:GetProperty('Scaling') or ''); print(mp and mp:GetClipProperty()['File Path'] or '');
    print(r.SCALE_USE_PROJECT); print(r.SCALE_CROP); print(r.SCALE_FIT); print(r.SCALE_FILL); print(r.SCALE_STRETCH);
    print(mp and mp:GetClipProperty()['PAR'] or '');
    local seen, n = {}, 0;
    for t = 1, tl:GetTrackCount('video') do for _, i in ipairs(tl:GetItemListInTrack('video', t) or {}) do
        local m = n < 200 and i:GetMediaPoolItem();
        local f = m and m:GetClipProperty('File Path') or '';
        if f ~= '' and not seen[f] then seen[f] = true; n = n + 1; print(tostring(m:GetClipProperty('PAR')) .. '|' .. f) end
    end end";

struct ScalingQuery { info: Option<ResolveScalingInfo>, asked: Option<Instant>, running: bool, failed: bool }
static SCALING_QUERY: Mutex<ScalingQuery> = Mutex::new(ScalingQuery { info: None, asked: None, running: false, failed: false });

/// How Resolve places clips in the current timeline, as last read. Every few seconds it's read again in the background
/// (once for all the instances): the setting can change while the effect is shown, and when it does, the clip under
/// the playhead is rendered again. `None` until the first read, and when external scripting isn't available
pub fn resolve_scaling() -> Option<ResolveScalingInfo> {
    const EVERY: Duration = Duration::from_secs(5);
    static NOT_FOUND: std::sync::Once = std::sync::Once::new();
    if !CurrentFileInfo::is_available() {
        NOT_FOUND.call_once(|| log::warn!("fuscript wasn't found next to {:?} or in {:?}: Resolve's scaling and the clips' pixel aspect can't be read", std::env::current_exe(), std::env::current_dir()));
        return None;
    }
    let mut query = SCALING_QUERY.lock();
    let due = query.asked.is_none_or(|t| t.elapsed() >= if query.failed { EVERY * 12 } else { EVERY });
    if due && !query.running {
        query.running = true;
        query.asked = Some(Instant::now());
        std::thread::spawn(|| {
            let read = CurrentFileInfo::get_fuscript().and_then(|fuscript| {
                let mut cmd = std::process::Command::new(fuscript);
                #[cfg(target_os = "windows")]
                { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); } // CREATE_NO_WINDOW
                let out = cmd.args(["-q", "-l", "lua", "-x", SCALING_SCRIPT]).output().ok()?;
                ResolveScalingInfo::parse(&String::from_utf8_lossy(&out.stdout))
            });
            let changed = {
                let mut query = SCALING_QUERY.lock();
                query.running = false;
                query.failed = read.is_none();
                if query.failed { log::warn!("Resolve's scaling and the clips' pixel aspect couldn't be read (is external scripting set to Local?)"); }
                let changed = read.is_some() && query.info != read;
                if read.is_some() { query.info = read.clone(); }
                changed
            };
            if changed {
                log::info!("Resolve scaling: {read:?}");
                CurrentFileInfo::trigger_render();
            }
        });
    }
    query.info.clone()
}

pub fn replace_frame_count(input: &str) -> String {
    use regex::Regex;
    let re = Regex::new(r"\[(\d+)-(\d+)\]").unwrap();

    // Resolve reports an image sequence as shot_[0001-0100].dng: the first frame. Leave bracketed folder names alone
    let filename_start = input.rfind(|c| c == '/' || c == '\\').map_or(0, |index| index + 1);
    let (parent, filename) = input.split_at(filename_start);
    format!("{parent}{}", re.replace_all(filename, |caps: &regex::Captures| caps[1].to_owned()))
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct CurrentFileInfo {
    pub file_path: String,
    pub project_path: Option<String>,
    pub fps: f64,
    pub duration_s: f64,
    pub frame_count: usize,
    pub width: usize,
    pub height: usize,
    pub pixel_aspect_ratio: String
}
impl CurrentFileInfo {
    /// Resolve's script interpreter, found from its executable. Its working directory is only Resolve's own folder when
    /// it was started by its shortcut: started by another app, or by opening a project file, it has that one's
    pub fn get_fuscript() -> Option<std::path::PathBuf> {
        let exe_dir = std::env::current_exe().ok().and_then(|x| x.parent().map(|x| x.to_path_buf()));
        Self::find_fuscript(exe_dir.as_deref())
    }
    fn find_fuscript(exe_dir: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
        let places: &[&str] = if cfg!(target_os = "windows") {
            &["fuscript.exe"]
        } else if cfg!(target_os = "macos") {
            &["../Libraries/Fusion/fuscript"]
        } else if cfg!(target_os = "linux") {
            &["../libs/Fusion/fuscript", "./libs/Fusion/fuscript"]
        } else {
            &[]
        };
        // Then in the working directory, where it was looked for before
        exe_dir.into_iter().chain([std::path::Path::new("")])
            .flat_map(|dir| places.iter().map(move |x| dir.join(x)))
            .find(|x| x.exists())
    }
    pub fn is_available() -> bool {
        Self::get_fuscript().is_some()
    }
    /// Makes Resolve render the clip under the playhead again, by setting one of its properties to what it is
    pub fn trigger_render() {
        let Some(fuscript) = Self::get_fuscript() else { return; };
        let mut cmd = std::process::Command::new(fuscript);
        #[cfg(target_os = "windows")]
        { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); } // CREATE_NO_WINDOW
        let script = "c = Resolve():GetProjectManager():GetCurrentProject():GetCurrentTimeline():GetCurrentVideoItem();
                          c:SetProperty('FlipX', c:GetProperty('FlipX'))";
        let _ = cmd.args(["-q", "-l", "lua", "-x", script]).spawn();
    }
    pub fn query(current_file_info: Arc<Mutex<Option<Self>>>, current_file_info_pending: Arc<AtomicBool>) {
        std::thread::spawn(move || {
            let Some(fuscript) = Self::get_fuscript() else { return; };
            let mut cmd = std::process::Command::new(fuscript);
            #[cfg(target_os = "windows")]
            { use std::os::windows::process::CommandExt; cmd.creation_flags(0x08000000); } // CREATE_NO_WINDOW

            let script = "p = Resolve():GetProjectManager():GetCurrentProject():GetCurrentTimeline():GetCurrentVideoItem():GetMediaPoolItem():GetClipProperty();
                              print(p['FPS']);print(p['Frames']);print(p['Duration']);print(p['PAR']);print(p['Resolution']);print(p['File Path']);";
            if let Ok(out) = cmd.args(["-q", "-l", "lua", "-x", &script]).output() {
                let stdout = String::from_utf8(out.stdout).unwrap_or_default();
                let stderr = String::from_utf8(out.stderr).unwrap_or_default();
                // There is a weird bug in DaVinci Resolve fuscript that it complains about
                // missing python2 even regardless of explicitly specified `-l lua` argument.
                // The error message itself is a subject to localization, so it can't be hardcoded in whole.
                // See https://github.com/gyroflow/gyroflow-plugins/issues/24
                fn is_missing_python2(line: &str) -> bool {
                    line.starts_with("sh:") && line.contains("python2:")
                }
                let errors = stderr.trim().lines()
                        .filter(|line| !is_missing_python2(line))
                        .collect::<Vec<_>>();
                let lines = stdout.trim().lines().collect::<Vec<_>>();
                if errors.is_empty() && lines.len() == 6 {
                    let fps = lines[0].parse::<f64>().unwrap_or_default();
                    let frame_count = lines[1].parse::<usize>().unwrap_or_default();
                    let duration_s = Self::parse_duration(lines[2], fps);
                    let par = lines[3];
                    let resolution = lines[4].split("x").filter_map(|x| x.parse::<usize>().ok()).collect::<Vec<_>>();
                    let file_path = replace_frame_count(lines[5]);
                    if fps > 0.0 && frame_count > 0 && duration_s > 0.0 && !file_path.is_empty() {
                        let info = Self {
                            file_path: file_path.to_string(),
                            fps,
                            duration_s,
                            frame_count,
                            width: *resolution.get(0).unwrap_or(&0),
                            height: *resolution.get(1).unwrap_or(&0),
                            pixel_aspect_ratio: par.to_string(),
                            project_path: gyroflow_plugin_base::GyroflowPluginBase::get_project_path(&file_path)
                        };
                        log::debug!("{info:#?}");
                        *current_file_info.lock() = Some(info);
                        current_file_info_pending.store(true, SeqCst);

                        // Trigger render
                        let script = "c = Resolve():GetProjectManager():GetCurrentProject():GetCurrentTimeline():GetCurrentVideoItem();
                                          c:SetProperty('FlipX', c:GetProperty('FlipX'))";
                        let _ = cmd.args(["-x", &script]).spawn();
                    }
                } else {
                    log::debug!("fuscript stdout: {stdout}");
                    log::debug!("fuscript stderr: {stderr}");
                    rfd::MessageDialog::new()
                        .set_title("Failed to query current video file path.")
                        .set_description(FAILED_MSG)
                        .set_level(rfd::MessageLevel::Warning)
                        .show();
                }
            }
        });
    }

    fn parse_duration(v: &str, fps: f64) -> f64 {
        let parts = v.replace(";", ":").split(':').filter_map(|x| x.parse::<f64>().ok()).collect::<Vec<_>>();
        if parts.len() == 4 {
            parts[0] * 60.0 * 60.0 + // h
            parts[1] * 60.0 + // m
            parts[2] + // s
            parts[3] / fps.max(1.0)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ replace_frame_count, CurrentFileInfo, ResolveScalingInfo, HostScaling };

    /// Resolve started by another app has that app's working directory (OmniCineControl, 2026-12-11): the PAR of 2x clips
    /// was never read, and they were stabilized as if they were square
    #[test]
    #[cfg(target_os = "windows")]
    fn finds_fuscript_next_to_resolve() {
        let dir = std::env::temp_dir().join(format!("gyroflow-fuscript-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(CurrentFileInfo::find_fuscript(Some(&dir)), None);
        std::fs::write(dir.join("fuscript.exe"), b"").unwrap();
        assert_eq!(CurrentFileInfo::find_fuscript(Some(&dir)), Some(dir.join("fuscript.exe")));
        assert_eq!(CurrentFileInfo::find_fuscript(None), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_pixel_aspect_of_the_other_clips() {
        let info = ResolveScalingInfo::parse("scaleToCrop\n0\nC:/a.mxf\n0\n1\n2\n3\n4\n2.0\n1.5|C:/a.mxf\n2.0|C:/b.mxf\nSquare|C:/c.mxf\nnil|C:/d.mxf\n").unwrap();
        assert_eq!(info.par_for_clip("C:/a.mxf"), Some(2.0)); // the clip under the playhead first
        assert_eq!(info.par_for_clip("C:/b.mxf"), Some(2.0));
        assert_eq!(info.par_for_clip("C:/c.mxf"), Some(1.0));
        assert_eq!(info.par_for_clip("C:/d.mxf"), None);
        assert_eq!(info.par_for_clip(""), None);
    }

    #[test]
    fn reads_the_pixel_aspect_of_the_clip() {
        assert_eq!(ResolveScalingInfo::parse_par("1.5"), Some(1.5));
        assert_eq!(ResolveScalingInfo::parse_par(" 1.33 "), Some(1.33));
        assert_eq!(ResolveScalingInfo::parse_par("2.0x"), Some(2.0));
        assert_eq!(ResolveScalingInfo::parse_par("Square"), Some(1.0));
        assert_eq!(ResolveScalingInfo::parse_par("Cinemascope"), Some(2.0));
        assert_eq!(ResolveScalingInfo::parse_par("16:9 anamorphic"), None);
        assert_eq!(ResolveScalingInfo::parse_par(""), None);
        let info = ResolveScalingInfo::parse("scaleToCrop\n0\nC:/a.mxf\n0\n1\n2\n3\n4\n1.5\n").unwrap();
        assert_eq!(info.par_for_clip("C:/a.mxf"), Some(1.5));
        assert_eq!(info.par_for_clip("C:/b.mxf"), None);
        // Older output, without the PAR line
        assert_eq!(ResolveScalingInfo::parse("scaleToCrop\n0\nC:/a.mxf\n0\n1\n2\n3\n4\n").unwrap().par_for_clip("C:/a.mxf"), None);
    }

    #[test]
    fn reads_the_scaling_of_the_clip() {
        let out = "scaleToCrop\n0\nC:\\Raw\\A004C021.mxf\n0\n1\n2\n3\n4\n";
        let info = ResolveScalingInfo::parse(out).unwrap();
        assert_eq!(info.timeline, Some(HostScaling::Crop));
        assert_eq!(info.item, None);
        assert_eq!(info.for_clip("C:\\Raw\\A004C021.mxf"), Some(HostScaling::Crop));
        // The clip's own Fit, for it only
        let info = ResolveScalingInfo::parse("scaleToCrop\n2\nC:/a.mxf\nnil\nnil\nnil\nnil\nnil\n").unwrap();
        assert_eq!(info.for_clip("C:/a.mxf"), Some(HostScaling::Fit));
        assert_eq!(info.for_clip("C:/b.mxf"), Some(HostScaling::Crop));
        // Fill is the scaling with crop, Crop a center crop, which isn't followed
        assert_eq!(ResolveScalingInfo::parse("scaleToFit\n3\nC:/a.mxf\n").unwrap().for_clip("C:/a.mxf"), Some(HostScaling::Crop));
        assert_eq!(ResolveScalingInfo::parse("scaleToFit\n1\nC:/a.mxf\n").unwrap().for_clip("C:/a.mxf"), None);
        assert_eq!(ResolveScalingInfo::parse("centerCrop\n\n\n").unwrap().for_clip(""), None);
        assert_eq!(ResolveScalingInfo::parse(""), None);
    }

    #[test]
    fn only_replaces_a_range_in_the_filename() {
        assert_eq!(replace_frame_count("/Archive [2024-2025]/shot_[0001-0100].dng"), "/Archive [2024-2025]/shot_0001.dng");
        assert_eq!(replace_frame_count(r"C:\Archive [2024-2025]\shot_[0001-0100].dng"), r"C:\Archive [2024-2025]\shot_0001.dng");
    }
}
