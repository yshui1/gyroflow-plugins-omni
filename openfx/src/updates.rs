// SPDX-License-Identifier: GPL-3.0-or-later

//! Whether there's a newer release of the plugins or of the Gyroflow (Omni) app, for the notice at the top of the Inspector.
//! Looked for in the background, on GitHub, where the app looks for both too; updating is done in the app

use std::sync::atomic::{ AtomicBool, Ordering::SeqCst };
use std::time::{ Duration, Instant, SystemTime, UNIX_EPOCH };
use gyroflow_plugin_base::{ GyroflowPluginBase, InspectorLanguage };
use gyroflow_plugin_base::gyroflow_core::settings;
use gyroflow_plugin_base::parking_lot::Mutex;

const APP_REPO: &str = "yshui1/gyroflow-omni";
const PLUGINS_REPO: &str = "yshui1/gyroflow-plugins-omni";
/// How often the releases are looked up, and when again after it failed
const CHECK_EVERY: u64 = 12 * 3600;
const RETRY_AFTER: u64 = 3600;
/// How often the app installed is looked at: it's updated while the host is open
const LOOK_EVERY: Duration = Duration::from_secs(60);

type Version = [u64; 4];
/// "v1.2.1", "1.2.1.0" or "1.2.1-dev", a local build of 1.2.1
fn parse(version: &str) -> Option<Version> {
    let version = version.trim().trim_start_matches('v').trim_end_matches("-dev");
    let mut out = [0; 4];
    let parts = version.split('.').collect::<Vec<_>>();
    if parts.len() > out.len() { return None; }
    for (out, x) in out.iter_mut().zip(parts) { *out = x.parse().ok()?; }
    Some(out)
}
/// The `latest` release when it's newer than the `installed` one. Not when either can't be told
fn newer<'a>(latest: &'a str, installed: &str) -> Option<&'a str> {
    (parse(latest)? > parse(installed)?).then(|| latest.trim().trim_start_matches('v'))
}

/// The latest releases, as last looked up. Kept in a file, so the notice is there from the start the next time
#[derive(Clone, Debug, Default, PartialEq)]
struct Latest { app: String, plugins: String, next_check: u64 }
impl Latest {
    fn path() -> std::path::PathBuf { settings::data_dir().join("plugin-updates.json") }
    fn parse(data: &str) -> Option<Self> {
        let json = serde_json::from_str::<serde_json::Value>(data).ok()?;
        let text = |k: &str| json[k].as_str().unwrap_or_default().to_owned();
        Some(Self { app: text("app"), plugins: text("plugins"), next_check: json["next_check"].as_u64().unwrap_or_default() })
    }
    fn load() -> Self { std::fs::read_to_string(Self::path()).ok().and_then(|x| Self::parse(&x)).unwrap_or_default() }
    fn to_json(&self) -> String { serde_json::json!({ "app": self.app, "plugins": self.plugins, "next_check": self.next_check }).to_string() }
    /// Due, or set by a clock that was ahead
    fn is_due(&self, now: u64) -> bool { now >= self.next_check || self.next_check > now + CHECK_EVERY }
    fn look_up(&mut self, now: u64) {
        let (app, plugins) = (latest_release(APP_REPO), latest_release(PLUGINS_REPO));
        self.next_check = now + if app.is_some() && plugins.is_some() { CHECK_EVERY } else { RETRY_AFTER };
        if let Some(x) = app { self.app = x; }
        if let Some(x) = plugins { self.plugins = x; }
        log::info!("Latest releases: Gyroflow {:?}, plugins {:?}", self.app, self.plugins);
        if let Err(e) = std::fs::write(Self::path(), self.to_json()) { log::warn!("The latest releases couldn't be kept: {e}"); }
    }
}

/// The version of the latest release of `repo`. GitHub's "latest" has no drafts and prereleases
fn latest_release(repo: &str) -> Option<String> {
    let body = ureq::get(format!("https://api.github.com/repos/{repo}/releases/latest"))
        .config().timeout_global(Some(Duration::from_secs(15))).build()
        .call().inspect_err(|e| log::info!("{repo}: {e}")).ok()?
        .into_body().read_to_string().ok()?;
    let tag = serde_json::from_str::<serde_json::Value>(&body).ok()?["tag_name"].as_str()?.to_owned();
    parse(&tag).map(|_| tag)
}

/// The version of the app installed, empty when it can't be told
fn installed_app() -> String {
    #[cfg(target_os = "macos")]
    if let Some(app) = GyroflowPluginBase::get_gyroflow_location() {
        let plist = std::path::Path::new(&app).join("Contents/Info.plist");
        if let Ok(out) = std::process::Command::new("/usr/libexec/PlistBuddy").args(["-c", "Print :CFBundleShortVersionString"]).arg(plist).output()
            && out.status.success() {
            return String::from_utf8_lossy(&out.stdout).trim().to_owned();
        }
    }
    // As the app says it when it starts
    if GyroflowPluginBase::get_gyroflow_location().is_none() { return String::new(); }
    std::fs::read_to_string(settings::data_dir().join("settings.json")).ok()
        .and_then(|x| serde_json::from_str::<serde_json::Value>(&x).ok())
        .and_then(|x| Some(x["omniAppVersion"].as_str()?.to_owned())).unwrap_or_default()
}

/// What there is to update to
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Updates { app: Option<String>, plugin: Option<String> }
impl Updates {
    fn new(latest: &Latest, installed_app: &str, plugin: &str) -> Self {
        Self { app: newer(&latest.app, installed_app).map(Into::into), plugin: newer(&latest.plugins, plugin).map(Into::into) }
    }
    /// The notice's text, `None` when everything is up to date
    pub fn notice(&self, language: InspectorLanguage) -> Option<String> {
        let parts = [("Gyroflow app", &self.app), ("Plugin", &self.plugin)].into_iter()
            .filter_map(|(name, version)| Some(format!("{} {}", language.text(name), version.as_ref()?))).collect::<Vec<_>>();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

struct State { updates: Updates, looked: Instant }
static STATE: Mutex<Option<State>> = Mutex::new(None);
static LOOKING: AtomicBool = AtomicBool::new(false);

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or_default() }

/// What's known now, from the last time at first. It never waits for the network: that's a thread's, and what it finds is
/// there the next time this is called
pub fn available() -> Updates {
    let (updates, due) = {
        let mut state = STATE.lock();
        let first = state.is_none();
        let state = state.get_or_insert_with(|| State { updates: Updates::new(&Latest::load(), &installed_app(), env!("CARGO_PKG_VERSION")), looked: Instant::now() });
        (state.updates.clone(), first || state.looked.elapsed() >= LOOK_EVERY)
    };
    if due && !LOOKING.swap(true, SeqCst) {
        std::thread::spawn(|| {
            let mut latest = Latest::load();
            if latest.is_due(now()) { latest.look_up(now()); }
            let updates = Updates::new(&latest, &installed_app(), env!("CARGO_PKG_VERSION"));
            *STATE.lock() = Some(State { updates, looked: Instant::now() });
            LOOKING.store(false, SeqCst);
        });
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_releases_are_updates() {
        assert_eq!(newer("v1.2.2", "1.2.1"), Some("1.2.2"));
        assert_eq!(newer("v1.10.0", "1.9.3"), Some("1.10.0"));
        for (latest, installed) in [("v1.2.1", "1.2.1"), ("v1.2.1", "1.2.1.0"), ("v1.2.1", "1.2.1-dev"), ("v1.2.0", "1.2.1"), ("v1.2.0", "1.6.3"),
                                    ("", "1.2.1"), ("v1.3.0", ""), ("v1.3.0-beta", "1.2.1"), ("nightly", "1.2.1")] {
            assert_eq!(newer(latest, installed), None, "{latest} over {installed}");
        }
    }

    #[test]
    fn the_notice_names_what_is_out_of_date() {
        let latest = Latest { app: "v1.3.0".into(), plugins: "v1.2.2".into(), next_check: 0 };
        let notice = |app: &str, plugin: &str, language| Updates::new(&latest, app, plugin).notice(language);
        assert_eq!(notice("1.2.0", "1.2.1", InspectorLanguage::English).unwrap(), "Gyroflow app 1.3.0, Plugin 1.2.2");
        assert_eq!(notice("1.3.0", "1.2.1", InspectorLanguage::English).unwrap(), "Plugin 1.2.2");
        assert_eq!(notice("1.2.0", "1.2.2", InspectorLanguage::Chinese).unwrap(), "Gyroflow 应用 1.3.0");
        assert_eq!(notice("1.3.0", "1.2.2", InspectorLanguage::English), None);
        // The app isn't there, or doesn't say its version
        assert_eq!(notice("", "1.2.2", InspectorLanguage::English), None);
        assert_eq!(Updates::new(&Latest::default(), "1.2.0", "1.2.1").notice(InspectorLanguage::English), None);
    }

    #[test]
    fn releases_are_looked_up_twice_a_day() {
        let latest = Latest { app: "v1.3.0".into(), plugins: "v1.2.2".into(), next_check: 1_000_000 };
        assert_eq!(Latest::parse(&latest.to_json()), Some(latest.clone()));
        assert!(!latest.is_due(999_999) && latest.is_due(1_000_000));
        assert!(latest.is_due(1_000_000 - CHECK_EVERY - 1), "the clock was ahead");
        assert!(Latest::default().is_due(now()));
        assert_eq!(Latest::parse("not json"), None);
    }

    /// The real releases, and the app installed here
    #[test]
    #[ignore = "asks GitHub"]
    fn the_releases_on_github() {
        let (app, plugins) = (latest_release(APP_REPO).unwrap(), latest_release(PLUGINS_REPO).unwrap());
        println!("Latest: app {app}, plugins {plugins}; installed app {:?}", installed_app());
        assert!(parse(&app).is_some() && parse(&plugins).is_some());
    }
}
