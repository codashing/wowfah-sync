// wowfah Sync: sends the wowfah Ledger addon's saved file to wowfah.com a few seconds after the game writes it.
// It never runs the file, never reads anything else in the game folder, and holds no Discord sign-in: the
// website gives it a key that can only upload the ledger and fetch the home house's price list.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod site;
mod wow;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt as _, Modifiers, Shortcut, ShortcutState};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tauri_plugin_notification::NotificationExt as _;

const KEYRING_SERVICE: &str = "wowfah-uploader";
const KEYRING_USER: &str = "upload-key";
const POLL_SECONDS: u64 = 10;
const SETTLE_SECONDS: u64 = 4; // the game must have finished writing the file
const PRICES_SECONDS: u64 = 1800; // how often the price list for tooltips is refreshed

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Config {
    /// The game version folder being watched, for example `...\World of Warcraft\_forever_`.
    folder: Option<String>,
    account_name: Option<String>,
    device: Option<String>,
    /// kept so settings written by version 0.1 still load; it now means the schedule is "manual"
    #[serde(default)]
    paused: bool,
    /// when to send a changed file: "saved" (as soon as the game writes it), "1", "5" or "10" (minutes), or "manual"
    #[serde(default)]
    schedule: Option<String>,
    /// path -> "modified:size" of the copy last uploaded
    #[serde(default)]
    uploaded: HashMap<String, String>,
    last_sync: Option<u64>,
    last_message: Option<String>,
    /// false once the key combination for the search box has been switched off; on unless said otherwise
    #[serde(default)]
    hotkey: Option<bool>,
    /// the key combination chosen for the search box, written like "Control+Alt+Shift+KeyF"; the default if none
    #[serde(default)]
    hotkey_keys: Option<String>,
    /// the newest version a notification has already been shown for, so each version is announced once
    #[serde(default)]
    told_version: Option<String>,
}

struct Inner {
    config: Config,
    config_path: PathBuf,
    token: Option<String>,
    linking: bool,
    link_code: Option<String>,
    error: Option<String>,
    /// after a failed upload, the watcher waits until this time before trying again
    retry_at: u64,
    /// when the watcher last looked for a changed file
    last_check: u64,
    /// when the price list for the addon's tooltips was last asked for (0: ask on the next pass)
    prices_at: u64,
    /// the newest price list, kept for the search box and so names need not be sent again
    held: Held,
    /// the list as the search box reads it, best seller first
    catalog: Vec<Entry>,
    /// why there is no price list, when there is none
    prices_note: Option<String>,
}

/// The newest price list as it is kept on disk, beside the settings. It holds only what the website sent this
/// account for its own auction house: prices, and the names of the items in it.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Held {
    #[serde(default)]
    at: u64,
    #[serde(default)]
    house: Option<String>,
    #[serde(default)]
    names_v: Option<String>,
    #[serde(default)]
    names: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    prices: std::collections::BTreeMap<String, Vec<u64>>,
    #[serde(default)]
    history: std::collections::BTreeMap<String, Vec<u64>>,
    #[serde(default)]
    guide: std::collections::BTreeMap<String, Vec<u64>>,
}

/// One item the search box can find.
#[derive(Debug, Clone, Serialize, PartialEq)]
struct Entry {
    id: u32,
    name: String,
    #[serde(skip)]
    lower: String,
    market: u64,
    low: u64,
    sold: u64,
    /// the market price a week ago, 0 if it was not being sold then
    week: u64,
}

const SUGGESTIONS: usize = 8;

/// The search box's list from a held price list: every priced item that has a name, most sold first.
fn catalog_of(held: &Held) -> Vec<Entry> {
    let mut out: Vec<Entry> = held
        .prices
        .iter()
        .filter_map(|(id, v)| {
            let name = held.names.get(id)?;
            let market = *v.first()?;
            if market == 0 {
                return None;
            }
            Some(Entry {
                id: id.parse().ok()?,
                name: name.clone(),
                lower: name.to_lowercase(),
                market,
                low: v.get(1).copied().unwrap_or(0),
                sold: v.get(2).copied().unwrap_or(0),
                week: v.get(3).copied().unwrap_or(0),
            })
        })
        .collect();
    out.sort_by(|a, b| b.sold.cmp(&a.sold).then(a.id.cmp(&b.id)));
    out
}

/// What to offer for some typed text: names that start with it, then names with a word that starts with it, then
/// names that contain it; within each, the most sold first. Two letters at least.
fn suggestions(catalog: &[Entry], text: &str) -> Vec<Entry> {
    let q = text.trim().to_lowercase();
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let word = format!(" {q}");
    let mut ranked: Vec<(u8, &Entry)> = catalog
        .iter()
        .filter_map(|e| {
            if e.lower.starts_with(&q) {
                Some((0, e))
            } else if e.lower.contains(&word) {
                Some((1, e))
            } else if e.lower.contains(&q) {
                Some((2, e))
            } else {
                None
            }
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);        // stable: the catalog is already most sold first
    ranked.into_iter().take(SUGGESTIONS).map(|(_, e)| e.clone()).collect()
}

fn held_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("prices.json")
}

/// Take a price list from the website into the held one. Names arrive only when they have changed, so the held
/// names stay unless new ones came. Returns the held list.
fn take_list(held: &Held, list: site::Prices) -> Held {
    let fresh_names = !list.names.is_empty();
    Held {
        at: list.at,
        house: list.house,
        names_v: if fresh_names || held.names.is_empty() { list.names_v } else { held.names_v.clone() },
        names: if fresh_names { list.names } else { held.names.clone() },
        prices: list.prices,
        history: list.history,
        guide: list.guide,
    }
}

fn pairs<T: Clone>(map: &std::collections::BTreeMap<String, T>) -> Vec<(u32, T)> {
    map.iter().filter_map(|(id, v)| id.parse().ok().map(|id| (id, v.clone()))).collect()
}

/// Ask the website for the price list, keep it for the search box, and leave it for the addon. Says in the window
/// why there is none when there is none.
fn fetch_prices(app: &AppHandle, shared: &Shared) {
    let (token, folder, names_v, config_path) = {
        let mut inner = shared.inner.lock().unwrap();
        inner.prices_at = now();
        // names are asked for again whenever this app holds none, whatever fingerprint it remembers
        let v = if inner.held.names.is_empty() { None } else { inner.held.names_v.clone() };
        (inner.token.clone(), inner.config.folder.clone(), v, inner.config_path.clone())
    };
    let Some(token) = token else { return };
    match site::prices(&token, names_v.as_deref()) {
        Ok(list) => {
            let held = {
                let mut inner = shared.inner.lock().unwrap();
                let held = take_list(&inner.held, list);
                inner.catalog = catalog_of(&held);
                inner.prices_note = if held.prices.is_empty() {
                    Some(if held.house.is_none() {
                        "No price list: your wowfah account has no home auction house yet. Choose one on your account page.".to_string()
                    } else {
                        "The price list for your auction house is empty right now.".to_string()
                    })
                } else {
                    None
                };
                inner.held = held.clone();
                held
            };
            if let Ok(text) = serde_json::to_string(&held) {
                let _ = fs::write(held_path(&config_path), text);
            }
            if let Some(f) = &folder {
                wow::write_price_list(Path::new(f), held.at, held.house.as_deref().unwrap_or(""), &pairs(&held.prices), &pairs(&held.history), &pairs(&held.guide), &pairs(&held.names));
            }
        }
        Err(why) => {
            let mut inner = shared.inner.lock().unwrap();
            // a refusal for asking too soon is not news while a list is already held
            if inner.held.prices.is_empty() {
                inner.prices_note = Some(format!("No price list yet: {why}"));
            }
        }
    }
    announce(app, shared);
}

#[derive(Clone)]
struct Shared {
    inner: Arc<Mutex<Inner>>,
    cancel_link: Arc<AtomicBool>,
    sync_lock: Arc<Mutex<()>>,
}

#[derive(Serialize, Clone)]
struct Status {
    linked: bool,
    linking: bool,
    link_code: Option<String>,
    account_name: Option<String>,
    device: String,
    folder: Option<String>,
    flavour: Option<String>,
    files: Vec<wow::SavedFile>,
    addon_version: Option<String>,
    schedule: String,
    /// when a timed schedule next looks for a changed file
    next_check: Option<u64>,
    autostart: bool,
    /// is the key combination for the search box switched on, and did the system let us have it
    hotkey: bool,
    hotkey_taken: bool,
    hotkey_keys: String,
    last_sync: Option<u64>,
    last_message: Option<String>,
    error: Option<String>,
    version: &'static str,
    /// the price list held for the addon and the search box: how many items, for which house, how old, or why none
    prices_items: usize,
    prices_named: usize,
    prices_house: Option<String>,
    prices_at: Option<u64>,
    prices_note: Option<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

const SCHEDULES: [&str; 5] = ["saved", "1", "5", "10", "manual"];

/// The schedule in force: the saved choice, or "manual" for settings that were paused in version 0.1.
fn schedule_of(c: &Config) -> String {
    match c.schedule.as_deref() {
        Some(s) if SCHEDULES.contains(&s) => s.to_string(),
        _ if c.paused => "manual".to_string(),
        _ => "saved".to_string(),
    }
}

/// Minutes between looks for a timed schedule; None for "saved" and "manual".
fn schedule_minutes(schedule: &str) -> Option<u64> {
    schedule.parse::<u64>().ok().filter(|m| *m > 0)
}

/// Should the watcher look for a changed file now?
fn due(schedule: &str, last_check: u64, now: u64) -> bool {
    match schedule {
        "manual" => false,
        "saved" => true,
        other => match schedule_minutes(other) {
            Some(m) => now.saturating_sub(last_check) >= m * 60,
            None => true,
        },
    }
}

fn device_name() -> String {
    let raw = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || " ._()-".contains(*c)).take(40).collect();
    if clean.trim().is_empty() { "My computer".to_string() } else { clean.trim().to_string() }
}

fn keyring() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| format!("Could not open the system's password store: {e}"))
}

fn load_token() -> Option<String> {
    keyring().ok()?.get_password().ok().filter(|t| t.starts_with("wfu_"))
}

impl Inner {
    fn save(&self) {
        if let Some(dir) = self.config_path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(&self.config) {
            let _ = fs::write(&self.config_path, text);
        }
    }
}

fn status_of(app: &AppHandle, shared: &Shared) -> Status {
    let inner = shared.inner.lock().unwrap();
    let c = &inner.config;
    let (flavour, files, addon_version) = match &c.folder {
        Some(f) => {
            let p = Path::new(f);
            (
                p.file_name().map(|n| n.to_string_lossy().into_owned()),
                wow::saved_files(p),
                wow::addon_version(p),
            )
        }
        None => (None, Vec::new(), None),
    };
    let schedule = schedule_of(c);
    let next_check = schedule_minutes(&schedule).map(|m| inner.last_check + m * 60);
    Status {
        linked: inner.token.is_some(),
        linking: inner.linking,
        link_code: inner.link_code.clone(),
        account_name: c.account_name.clone(),
        device: c.device.clone().unwrap_or_else(device_name),
        folder: c.folder.clone(),
        flavour,
        files,
        addon_version,
        schedule,
        next_check,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        hotkey: c.hotkey.unwrap_or(true),
        hotkey_taken: c.hotkey.unwrap_or(true) && !app.global_shortcut().is_registered(search_keys(c)),
        hotkey_keys: keys_text(c),
        last_sync: c.last_sync,
        last_message: c.last_message.clone(),
        error: inner.error.clone(),
        version: env!("CARGO_PKG_VERSION"),
        prices_items: inner.held.prices.len(),
        prices_named: inner.catalog.len(),
        prices_house: inner.held.house.clone(),
        prices_at: (inner.held.at > 0).then_some(inner.held.at),
        prices_note: inner.prices_note.clone(),
    }
}

fn announce(app: &AppHandle, shared: &Shared) {
    let _ = app.emit("status", status_of(app, shared));
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}

/// Upload every saved file that changed since it was last sent. `force` sends them even if unchanged.
fn sync(app: &AppHandle, shared: &Shared, force: bool, notify: bool) {
    let _one_at_a_time = shared.sync_lock.lock().unwrap();
    let (folder, token, uploaded) = {
        let inner = shared.inner.lock().unwrap();
        (inner.config.folder.clone(), inner.token.clone(), inner.config.uploaded.clone())
    };
    let (Some(folder), Some(token)) = (folder, token) else { return };
    let mut new_total = 0u64;
    let mut sent = 0u32;
    let mut problem: Option<String> = None;
    let mut unlinked = false;
    let mut marks: Vec<(String, String)> = Vec::new();
    for file in wow::saved_files(Path::new(&folder)) {
        let mark = format!("{}:{}", file.modified, file.size);
        if !force && uploaded.get(&file.path) == Some(&mark) {
            continue;
        }
        if now().saturating_sub(file.modified) < SETTLE_SECONDS {
            continue; // still being written; the next pass picks it up
        }
        // never more than the site accepts, whatever the file has turned into since it was listed
        if file.size > site::MAX_FILE {
            problem = Some("The saved file is too large to upload.".into());
            marks.push((file.path.clone(), mark));
            continue;
        }
        let read = fs::File::open(&file.path).and_then(|f| {
            let mut bytes = Vec::new();
            f.take(site::MAX_FILE + 1).read_to_end(&mut bytes).map(|_| bytes)
        });
        let body = match read {
            Ok(b) => b,
            Err(e) => {
                problem = Some(format!("Could not read the saved file: {e}"));
                continue;
            }
        };
        match site::upload(&token, &body) {
            Ok(r) => {
                new_total += r.new_records;
                sent += 1;
                marks.push((file.path.clone(), mark));
            }
            Err(site::UploadError::Unlinked) => {
                unlinked = true;
                break;
            }
            Err(site::UploadError::Other(m)) => {
                // "nothing recorded yet" is not worth retrying every ten seconds: remember this copy of the file
                if m.contains("nothing recorded") {
                    marks.push((file.path.clone(), mark));
                }
                problem = Some(m);
            }
        }
    }
    {
        let mut inner = shared.inner.lock().unwrap();
        for (path, mark) in marks {
            inner.config.uploaded.insert(path, mark);
        }
        if unlinked {
            inner.token = None;
            inner.config.account_name = None;
            if let Ok(k) = keyring() {
                let _ = k.delete_credential();
            }
            inner.error = Some("This computer was removed from your wowfah account. Link it again to keep uploading.".into());
        } else if sent > 0 {
            inner.config.last_sync = Some(now());
            inner.prices_at = 0; // the ledger changed, so the items worth a price may have too
            inner.config.last_message = Some(if new_total > 0 {
                format!("{} uploaded.", plural(new_total, "new record", "new records"))
            } else {
                "Up to date. Nothing new since the last upload.".to_string()
            });
            inner.error = None;
        } else if let Some(p) = &problem {
            inner.error = Some(p.clone());
            inner.retry_at = now() + 300;
        } else if force {
            inner.config.last_message = Some("No saved file found yet. Log out of the game or type /reload, then try again.".into());
        }
        inner.save();
    }
    if notify && new_total > 0 {
        let _ = app
            .notification()
            .builder()
            .title("wowfah Sync")
            .body(format!("{} sent to your ledger.", plural(new_total, "new record", "new records")))
            .show();
    }
    if unlinked {
        show_window(app);
    }
    announce(app, shared);
}

// ---- commands the window can call -----------------------------------------------------------------------------

#[tauri::command]
fn get_status(app: AppHandle, shared: State<'_, Shared>) -> Status {
    status_of(&app, &shared)
}

#[tauri::command]
async fn find_game(app: AppHandle, shared: State<'_, Shared>) -> Result<Status, String> {
    let s = shared.inner().clone();
    let found = tauri::async_runtime::spawn_blocking(wow::detect).await.map_err(|e| e.to_string())?;
    {
        let mut inner = s.inner.lock().unwrap();
        match found.into_iter().find(|i| wow::is_forever(&i.flavour)) {
            Some(i) => {
                inner.config.folder = Some(i.path);
                inner.error = None;
            }
            None => inner.error = Some("World of Warcraft: Forever was not found by itself. Choose the folder below.".into()),
        }
        inner.save();
    }
    Ok(status_of(&app, &s))
}

#[tauri::command]
async fn choose_folder(app: AppHandle, shared: State<'_, Shared>) -> Result<Status, String> {
    let s = shared.inner().clone();
    let picked = app.dialog().file().set_title("Choose your World of Warcraft folder").blocking_pick_folder();
    if let Some(path) = picked.and_then(|p| p.into_path().ok()) {
        let found = wow::installs_at(&path);
        let mut inner = s.inner.lock().unwrap();
        match found.into_iter().next() {
            Some(i) => {
                inner.config.folder = Some(i.path);
                inner.error = None;
            }
            None => inner.error = Some("That folder is not a World of Warcraft folder. Pick the one that holds _forever_.".into()),
        }
        inner.save();
    }
    Ok(status_of(&app, &s))
}

fn finish_link(app: &AppHandle, shared: &Shared, result: Result<site::Linked, String>) {
    {
        let mut inner = shared.inner.lock().unwrap();
        inner.linking = false;
        inner.link_code = None;
        match result {
            Ok(linked) => match keyring().and_then(|k| k.set_password(&linked.token).map_err(|e| format!("Could not save the key: {e}"))) {
                Ok(()) => {
                    inner.token = Some(linked.token);
                    inner.config.account_name = Some(linked.user);
                    inner.error = None;
                    inner.prices_at = 0;        // a newly linked computer gets its price list on the next pass, not in half an hour
                }
                Err(e) => inner.error = Some(e),
            },
            Err(e) => inner.error = Some(e),
        }
        inner.save();
    }
    show_window(app);
    announce(app, shared);
    sync(app, shared, true, false);
}

#[tauri::command]
fn start_link(app: AppHandle, shared: State<'_, Shared>, with_code: bool) -> Result<(), String> {
    let s = shared.inner().clone();
    let device = {
        let mut inner = s.inner.lock().unwrap();
        if inner.linking {
            return Ok(());
        }
        inner.linking = true;
        inner.link_code = None;
        inner.error = None;
        let d = inner.config.device.clone().unwrap_or_else(device_name);
        inner.config.device = Some(d.clone());
        d
    };
    s.cancel_link.store(false, Ordering::Relaxed);
    announce(&app, &s);
    std::thread::spawn(move || {
        let result = if with_code {
            match site::link_code_start(&device) {
                Ok((start, verifier)) => {
                    s.inner.lock().unwrap().link_code = Some(start.user_code.clone());
                    announce(&app, &s);
                    // the page is this app's own address for it: nothing the site answers with is ever handed to the system to open
                    let _ = open::that(format!("{}/link", site::site()));
                    site::link_code_wait(&start.user_code, &verifier, &s.cancel_link)
                }
                Err(e) => Err(e),
            }
        } else {
            site::link_with_browser(&device, &s.cancel_link)
        };
        finish_link(&app, &s, result);
    });
    Ok(())
}

#[tauri::command]
fn cancel_link(shared: State<'_, Shared>) {
    shared.cancel_link.store(true, Ordering::Relaxed);
}

#[tauri::command]
fn unlink(app: AppHandle, shared: State<'_, Shared>) -> Status {
    {
        let mut inner = shared.inner.lock().unwrap();
        inner.token = None;
        inner.config.account_name = None;
        inner.config.uploaded.clear();
        if let Ok(k) = keyring() {
            let _ = k.delete_credential();
        }
        inner.save();
    }
    status_of(&app, &shared)
}

#[tauri::command]
async fn sync_now(app: AppHandle, shared: State<'_, Shared>) -> Result<Status, String> {
    let s = shared.inner().clone();
    let a = app.clone();
    let s2 = s.clone();
    tauri::async_runtime::spawn_blocking(move || {
        sync(&a, &s2, true, false);
        // the button refreshes prices too, unless they were fetched in the last ten minutes (the site would refuse)
        let due = { let inner = s2.inner.lock().unwrap(); inner.token.is_some() && now().saturating_sub(inner.prices_at) >= 600 };
        if due {
            fetch_prices(&a, &s2);
        }
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(status_of(&app, &s))
}

#[tauri::command]
fn set_schedule(app: AppHandle, shared: State<'_, Shared>, schedule: String) -> Status {
    if SCHEDULES.contains(&schedule.as_str()) {
        let mut inner = shared.inner.lock().unwrap();
        inner.config.schedule = Some(schedule);
        inner.config.paused = false;
        inner.last_check = now();
        inner.save();
    }
    status_of(&app, &shared)
}

#[tauri::command]
fn set_autostart(app: AppHandle, shared: State<'_, Shared>, on: bool) -> Status {
    let auto = app.autolaunch();
    let _ = if on { auto.enable() } else { auto.disable() };
    status_of(&app, &shared)
}

#[tauri::command]
async fn install_addon(app: AppHandle, shared: State<'_, Shared>) -> Result<Status, String> {
    let s = shared.inner().clone();
    let folder = s.inner.lock().unwrap().config.folder.clone().ok_or("Choose your World of Warcraft folder first.")?;
    let result = tauri::async_runtime::spawn_blocking(move || {
        let bytes = site::download_addon()?;
        wow::install_addon(Path::new(&folder), &bytes)
    })
    .await
    .map_err(|e| e.to_string())?;
    {
        let mut inner = s.inner.lock().unwrap();
        match result {
            Ok(_) => {
                inner.error = None;
                inner.config.last_message = Some("Addon installed. If the game is open, type /reload to load it.".into());
            }
            Err(e) => inner.error = Some(e),
        }
        inner.save();
    }
    Ok(status_of(&app, &s))
}

/// The newest version of this app on the website, if it is newer than the one running.
#[tauri::command]
async fn newer_app() -> Option<String> {
    let latest = tauri::async_runtime::spawn_blocking(site::latest_sync_version).await.ok().flatten()?;
    newer(&latest, env!("CARGO_PKG_VERSION")).then_some(latest)
}

/// Is version `a` newer than version `b`? Both are numbers separated by dots.
fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u32> { v.split('.').map(|n| n.parse().unwrap_or(0)).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..3 {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

#[tauri::command]
async fn latest_addon() -> Option<String> {
    tauri::async_runtime::spawn_blocking(site::latest_addon_version).await.ok().flatten()
}

/// The pages of wowfah.com this app may open in the browser. Nothing else is ever opened: not an address typed
/// into the search box, not one handed in by the window.
const PAGES: [&str; 11] = ["/ledger", "/account", "/addon", "/privacy", "/ledger/auctions", "/market", "/deals", "/movers", "/alerts", "/watchlist", "/sync"];

fn open_page(page: &str) {
    if PAGES.contains(&page) {
        let _ = open::that(format!("{}{}", site::site(), page));
    }
}

#[tauri::command]
fn open_site(page: String) {
    open_page(&page);
}

/// What was typed in the search box, made safe to put after `?q=`: trimmed, control characters dropped, at most
/// 80 characters, and every byte that is not a plain letter or digit percent-encoded. The result is only ever
/// appended to the site's own search address.
fn search_address(text: &str) -> Option<String> {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().take(80).collect();
    if clean.is_empty() {
        return None;
    }
    let mut q = String::new();
    for b in clean.bytes() {
        if b.is_ascii_alphanumeric() {
            q.push(b as char);
        } else {
            q.push_str(&format!("%{b:02X}"));
        }
    }
    Some(format!("{}/search?q={}", site::site(), q))
}

/// Three modifier keys held together: no version of Windows or macOS, no browser and no default World of Warcraft
/// key binding uses this, and it is not a combination that types a character on any keyboard layout.
const DEFAULT_KEYS: &str = "Control+Alt+Shift+KeyF";

/// Combinations the system, common programs or the game already use. They are refused, so the search box can
/// never take over something the player relies on.
const TAKEN_KEYS: [&str; 44] = [
    "Control+Alt+Delete", "Control+Shift+Escape", "Alt+Shift+Tab", "Control+Shift+Tab", "Control+Alt+Tab",
    "Control+Shift+KeyT", "Control+Shift+KeyN", "Control+Shift+KeyI", "Control+Shift+KeyJ", "Control+Shift+KeyC",
    "Control+Shift+KeyV", "Control+Shift+KeyB", "Control+Shift+KeyP", "Control+Shift+KeyW", "Control+Shift+KeyR",
    "Control+Shift+KeyZ", "Control+Shift+KeyS", "Control+Shift+KeyM", "Control+Shift+KeyD", "Control+Shift+KeyO",
    "Control+Shift+KeyF", "Control+Shift+KeyG", "Control+Shift+KeyE", "Control+Shift+KeyA", "Control+Shift+KeyL",
    "Control+Shift+KeyK", "Control+Shift+KeyH", "Control+Shift+KeyU",
    "Control+Alt+F12", "Control+Alt+KeyS", "Control+Alt+KeyD", "Control+Alt+KeyM",
    "Shift+Super+Digit3", "Shift+Super+Digit4", "Shift+Super+Digit5", "Shift+Super+KeyT", "Shift+Super+KeyN",
    "Shift+Super+KeyZ", "Shift+Super+KeyQ", "Alt+Super+Escape", "Alt+Super+KeyD", "Alt+Super+KeyW",
    "Control+Super+KeyQ", "Control+Super+KeyF",
];

/// Check a combination typed in the window and write it one way, or say why it will not do.
/// At least two of Control, Alt, Shift and Super (Windows key or Command), not Shift alone with one other on a
/// combination from the taken list, and exactly one letter, digit or function key.
fn valid_keys(text: &str) -> Result<String, &'static str> {
    let (mut ctrl, mut alt, mut shift, mut sup, mut key) = (false, false, false, false, None::<String>);
    for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part {
            "Control" | "Ctrl" => ctrl = true,
            "Alt" | "Option" => alt = true,
            "Shift" => shift = true,
            "Super" | "Meta" | "Command" | "Cmd" => sup = true,
            k => {
                let b = k.as_bytes();
                let letter = k.len() == 4 && k.starts_with("Key") && b[3].is_ascii_uppercase();
                let digit = k.len() == 6 && k.starts_with("Digit") && b[5].is_ascii_digit();
                let function = k.starts_with('F') && k[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) && !k[1..].starts_with('0');
                if key.is_some() || !(letter || digit || function) {
                    return Err("Use a letter, a number or a function key, with Ctrl, Alt or Shift held down.");
                }
                key = Some(k.to_string());
            }
        }
    }
    let Some(key) = key else { return Err("Hold the modifier keys and press a letter, a number or a function key.") };
    let held = [ctrl, alt, shift, sup].iter().filter(|x| **x).count();
    if held < 2 || !(ctrl || alt || sup) {
        return Err("Hold at least two of Ctrl, Alt and Shift, so it cannot clash with typing or a single shortcut.");
    }
    // Ctrl with Alt alone is how some keyboards type symbols (AltGr), so it needs Shift as well
    if ctrl && alt && !shift && !sup && !key.starts_with('F') {
        return Err("Ctrl and Alt together type symbols on some keyboards. Add Shift, or use a function key.");
    }
    let mut out = String::new();
    for (on, name) in [(ctrl, "Control"), (alt, "Alt"), (shift, "Shift"), (sup, "Super")] {
        if on {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key);
    if TAKEN_KEYS.contains(&out.as_str()) {
        return Err("Windows, macOS, browsers or other common programs already use that combination. Choose another.");
    }
    Ok(out)
}

fn keys_text(c: &Config) -> String {
    c.hotkey_keys.as_deref().and_then(|k| valid_keys(k).ok()).unwrap_or_else(|| DEFAULT_KEYS.to_string())
}

fn search_keys(c: &Config) -> Shortcut {
    keys_text(c).parse::<Shortcut>().unwrap_or_else(|_| Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT), Code::KeyF))
}

/// The small search box: type an item, press Enter, and the website opens on it.
fn show_search(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("search") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = w.emit("search-shown", ());
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "search", WebviewUrl::App("search.html".into()))
        .title("Search wowfah")
        .inner_size(560.0, 132.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .center()
        .focused(true)
        .build();
}

#[tauri::command]
fn search_site(app: AppHandle, text: String) {
    if let Some(address) = search_address(&text) {
        let _ = open::that(address);
    }
    if let Some(w) = app.get_webview_window("search") {
        let _ = w.hide();
    }
}

/// Results as you type, from the price list this app already holds. Nothing is asked of the website.
#[tauri::command]
fn suggest(app: AppHandle, shared: State<'_, Shared>, text: String) -> Vec<Entry> {
    let found = {
        let inner = shared.inner.lock().unwrap();
        suggestions(&inner.catalog, &text)
    };
    if let Some(w) = app.get_webview_window("search") {
        let _ = w.set_size(tauri::LogicalSize::new(560.0, 132.0 + found.len() as f64 * 46.0 + if found.is_empty() { 0.0 } else { 10.0 }));
    }
    found
}

/// Open one item's page on the site. Only a number is ever put in the address.
#[tauri::command]
fn open_item(app: AppHandle, id: u32) {
    let _ = open::that(format!("{}/item/{}", site::site(), id));
    if let Some(w) = app.get_webview_window("search") {
        let _ = w.hide();
    }
}

#[tauri::command]
fn hide_search(app: AppHandle) {
    if let Some(w) = app.get_webview_window("search") {
        let _ = w.hide();
    }
}

#[tauri::command]
fn set_hotkey(app: AppHandle, shared: State<'_, Shared>, on: bool) -> Status {
    let combo = {
        let mut inner = shared.inner.lock().unwrap();
        inner.config.hotkey = Some(on);
        inner.save();
        search_keys(&inner.config)
    };
    let keys = app.global_shortcut();
    if on && !keys.is_registered(combo) {
        let _ = keys.register(combo);
    } else if !on && keys.is_registered(combo) {
        let _ = keys.unregister(combo);
    }
    status_of(&app, &shared)
}

/// Choose the key combination for the search box. A combination that is refused, or that another program already
/// holds, leaves the old one working and comes back as an error for the window to show.
#[tauri::command]
fn set_search_keys(app: AppHandle, shared: State<'_, Shared>, keys: String) -> Result<Status, String> {
    let wanted = valid_keys(&keys).map_err(str::to_string)?;
    let new: Shortcut = wanted.parse().map_err(|_| "That combination is not one this computer can use.".to_string())?;
    let (old, on) = {
        let inner = shared.inner.lock().unwrap();
        (search_keys(&inner.config), inner.config.hotkey.unwrap_or(true))
    };
    let global = app.global_shortcut();
    if on && new != old {
        global.register(new).map_err(|_| "Another program is already using that combination. Choose another.".to_string())?;
        if global.is_registered(old) {
            let _ = global.unregister(old);
        }
    }
    {
        let mut inner = shared.inner.lock().unwrap();
        inner.config.hotkey_keys = Some(wanted);
        inner.save();
    }
    Ok(status_of(&app, &shared))
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_window(app)))
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _keys, event| {
                    if event.state() == ShortcutState::Pressed {
                        show_search(app);
                    }
                })
                .build(),
        )
        .setup(|app| {
            let handle = app.handle().clone();
            let config_path = app.path().app_config_dir()?.join("settings.json");
            let config: Config = fs::read_to_string(&config_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
            let first_run = config.folder.is_none();
            let shared = Shared {
                inner: Arc::new(Mutex::new({
                    // the list held from last time, so the search box works before the first download of this run
                    let held: Held = fs::read_to_string(held_path(&config_path)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                    let catalog = catalog_of(&held);
                    Inner { config, config_path, token: load_token(), linking: false, link_code: None, error: None, retry_at: 0, last_check: now(), prices_at: 0, held, catalog, prices_note: None }
                })),
                cancel_link: Arc::new(AtomicBool::new(false)),
                sync_lock: Arc::new(Mutex::new(())),
            };
            app.manage(shared.clone());

            // tray icon: the app lives here once it is set up
            let open_item = MenuItem::with_id(app, "open", "Open wowfah Sync", true, None::<&str>)?;
            let sync_item = MenuItem::with_id(app, "sync", "Sync now", true, None::<&str>)?;
            let search_item = MenuItem::with_id(app, "search", "Search wowfah", true, None::<&str>)?;
            let market_item = MenuItem::with_id(app, "page:/market", "My market", true, None::<&str>)?;
            let deals_item = MenuItem::with_id(app, "page:/deals", "Deals", true, None::<&str>)?;
            let movers_item = MenuItem::with_id(app, "page:/movers", "Price movers", true, None::<&str>)?;
            let ledger_item = MenuItem::with_id(app, "page:/ledger", "My ledger", true, None::<&str>)?;
            let auctions_item = MenuItem::with_id(app, "page:/ledger/auctions", "My auctions", true, None::<&str>)?;
            let watch_item = MenuItem::with_id(app, "page:/watchlist", "My watchlist", true, None::<&str>)?;
            let alerts_item = MenuItem::with_id(app, "page:/alerts", "Price alerts", true, None::<&str>)?;
            let newer_item = MenuItem::with_id(app, "page:/sync", "Check for a newer version", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let (line1, line2, line3) = (PredefinedMenuItem::separator(app)?, PredefinedMenuItem::separator(app)?, PredefinedMenuItem::separator(app)?);
            let menu = Menu::with_items(app, &[&open_item, &sync_item, &line1, &search_item, &market_item, &deals_item, &movers_item, &line2,
                &ledger_item, &auctions_item, &watch_item, &alerts_item, &line3, &newer_item, &quit_item])?;
            // the key combination for the search box, unless it has been switched off. Another program may already
            // hold it: then it simply does not work here, and the window says so.
            let combo = {
                let inner = shared.inner.lock().unwrap();
                inner.config.hotkey.unwrap_or(true).then(|| search_keys(&inner.config))
            };
            if let Some(combo) = combo {
                let _ = app.global_shortcut().register(combo);
            }
            let tray_shared = shared.clone();
            let mut tray = TrayIconBuilder::new().menu(&menu).tooltip("wowfah Sync");
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.on_menu_event(move |app, event| match event.id.as_ref() {
                "open" => show_window(app),
                "sync" => {
                    let (a, s) = (app.clone(), tray_shared.clone());
                    std::thread::spawn(move || sync(&a, &s, true, true));
                }
                "search" => show_search(app),
                "quit" => app.exit(0),
                id => {
                    if let Some(page) = id.strip_prefix("page:") {
                        open_page(page);
                    }
                }
            })
            .on_tray_icon_event(|tray, event| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                    show_window(tray.app_handle());
                }
            })
            .build(app)?;

            // started with Windows: stay in the tray unless there is something to set up
            let hidden = std::env::args().any(|a| a == "--hidden");
            let ready = { shared.inner.lock().unwrap().token.is_some() } && !first_run;
            if hidden && ready {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            if first_run {
                let found = wow::detect();
                if let Some(i) = found.into_iter().find(|i| wow::is_forever(&i.flavour)) {
                    let mut inner = shared.inner.lock().unwrap();
                    inner.config.folder = Some(i.path);
                    inner.save();
                }
            }

            // A newer version on the website: say so with one notification for each version, since this app mostly sits
            // in the tray with its window shut. Looked up a little after starting and then four times a day. Nothing is
            // downloaded or installed here: the notification points at the window, which opens the download page.
            let (told_app, told) = (app.handle().clone(), shared.clone());
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(90));
                loop {
                    if let Some(latest) = site::latest_sync_version().filter(|v| newer(v, env!("CARGO_PKG_VERSION"))) {
                        let first = {
                            let mut inner = told.inner.lock().unwrap();
                            let first = inner.config.told_version.as_deref() != Some(latest.as_str());
                            if first {
                                inner.config.told_version = Some(latest.clone());
                                inner.save();
                            }
                            first
                        };
                        if first {
                            let _ = told_app
                                .notification()
                                .builder()
                                .title("wowfah Sync")
                                .body(format!("Version {latest} is out. Open wowfah Sync to get it."))
                                .show();
                        }
                    }
                    std::thread::sleep(Duration::from_secs(6 * 3600));
                }
            });

            // the watcher: look at the saved file when the schedule says so, and upload it if the game has rewritten it
            let watch = shared.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_secs(POLL_SECONDS));
                // let the addon know whether this app is linked, so it can offer its Save and sync button
                let (folder, linked, uploaded) = {
                    let inner = watch.inner.lock().unwrap();
                    (inner.config.folder.clone(), inner.token.is_some(), inner.config.last_sync)
                };
                if let Some(f) = &folder {
                    wow::mark_app(Path::new(f), env!("CARGO_PKG_VERSION"), linked, now(), uploaded);
                }
                // the addon's file loses its prices whenever the addon is installed or updated: put back what is held,
                // or ask for a list now if none is held and the site would allow it
                if let (Some(f), true) = (&folder, linked) {
                    if !wow::has_prices(Path::new(f)) {
                        let held = watch.inner.lock().unwrap().held.clone();
                        if !held.prices.is_empty() {
                            wow::write_price_list(Path::new(f), held.at, held.house.as_deref().unwrap_or(""), &pairs(&held.prices), &pairs(&held.history), &pairs(&held.guide), &pairs(&held.names));
                        } else {
                            let mut inner = watch.inner.lock().unwrap();
                            if now().saturating_sub(inner.prices_at) >= 600 {
                                inner.prices_at = 0;
                            }
                        }
                    }
                }
                // prices on the account's own auction house, for the addon's item tooltips and this app's search box
                let ask = {
                    let inner = watch.inner.lock().unwrap();
                    inner.token.is_some() && !inner.linking && now().saturating_sub(inner.prices_at) >= PRICES_SECONDS
                };
                if ask {
                    fetch_prices(&handle, &watch);
                }
                let go = {
                    let mut inner = watch.inner.lock().unwrap();
                    let ready = inner.token.is_some() && inner.config.folder.is_some() && !inner.linking && now() >= inner.retry_at;
                    let go = ready && due(&schedule_of(&inner.config), inner.last_check, now());
                    if go {
                        inner.last_check = now();
                    }
                    go
                };
                if go {
                    sync(&handle, &watch, false, true);
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // closing the window keeps the app running in the tray
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status, find_game, choose_folder, start_link, cancel_link, unlink, sync_now, set_schedule, set_autostart,
            install_addon, latest_addon, newer_app, open_site, search_site, suggest, open_item, hide_search, set_hotkey, set_search_keys
        ])
        .run(tauri::generate_context!())
        .expect("wowfah Sync could not start");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(names: &[(&str, &str)], prices: &[(&str, [u64; 4])]) -> Held {
        Held {
            at: 10,
            house: Some("EU Normal Alliance".into()),
            names_v: Some("aa".into()),
            names: names.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            prices: prices.iter().map(|(k, v)| (k.to_string(), v.to_vec())).collect(),
            history: Default::default(),
            guide: Default::default(),
        }
    }

    #[test]
    fn the_search_box_offers_names_that_start_with_the_text_first() {
        let h = held(
            &[("1", "Silk Cloth"), ("2", "Bolt of Silk Cloth"), ("3", "Silken Thread"), ("4", "Spidersilk Boots"), ("5", "Linen Cloth"), ("6", "No Price")],
            &[("1", [300, 240, 30, 250]), ("2", [900, 800, 500, 0]), ("3", [50, 40, 900, 50]), ("4", [9000, 8000, 2, 0]), ("5", [20, 18, 9000, 20]), ("6", [0, 0, 0, 0]), ("7", [5, 5, 5, 5])],
        );
        let c = catalog_of(&h);
        assert_eq!(c.len(), 5);                                   // no price or no name: not offered
        assert_eq!(c[0].id, 5);                                   // most sold first
        let ids = |t: &str| suggestions(&c, t).iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(ids("silk"), vec![3, 1, 2, 4]);                // starts with it (most sold first), then a word that starts with it, then contains it
        assert_eq!(ids("  SILK c"), vec![1, 2]);
        assert_eq!(ids("s"), Vec::<u32>::new());                  // two letters at least
        assert_eq!(ids("zz"), Vec::<u32>::new());
        let one = &suggestions(&c, "silk cloth")[0];
        assert_eq!((one.market, one.low, one.sold, one.week), (300, 240, 30, 250));
    }

    #[test]
    fn names_are_kept_when_a_list_arrives_without_them() {
        let h = held(&[("1", "Silk Cloth")], &[("1", [300, 240, 30, 250])]);
        let later = site::Prices { house: Some("EU Normal Alliance".into()), at: 20, prices: [("1".to_string(), vec![310, 250, 31, 250])].into_iter().collect(), names_v: Some("aa".into()), ..Default::default() };
        let kept = take_list(&h, later);
        assert_eq!((kept.at, kept.names.len(), kept.names_v.as_deref()), (20, 1, Some("aa")));
        let renamed = site::Prices { at: 30, names: [("1".to_string(), "Silk".to_string())].into_iter().collect(), names_v: Some("bb".into()), ..Default::default() };
        let kept = take_list(&kept, renamed);
        assert_eq!((kept.names.get("1").map(String::as_str), kept.names_v.as_deref()), (Some("Silk"), Some("bb")));
    }

    #[test]
    fn search_text_can_only_become_a_search_on_the_site() {
        assert_eq!(search_address("  Arcanite   Bar "), Some("https://wowfah.com/search?q=Arcanite%20Bar".into()));
        assert_eq!(search_address("a&b=c#d/../e?f"), Some("https://wowfah.com/search?q=a%26b%3Dc%23d%2F%2E%2E%2Fe%3Ff".into()));
        assert_eq!(search_address("https://evil.example/x"), Some("https://wowfah.com/search?q=https%3A%2F%2Fevil%2Eexample%2Fx".into()));
        assert_eq!(search_address("Teufelssaurierleder ü"), Some("https://wowfah.com/search?q=Teufelssaurierleder%20%C3%BC".into()));
        assert_eq!(search_address(" \n\t "), None);
        assert_eq!(search_address("a\r\nHost: x"), Some("https://wowfah.com/search?q=aHost%3A%20x".into()));
        let long = search_address(&"x".repeat(500)).unwrap();
        assert_eq!(long.len(), "https://wowfah.com/search?q=".len() + 80);
    }

    #[test]
    fn key_combinations_are_checked() {
        assert_eq!(valid_keys(DEFAULT_KEYS), Ok(DEFAULT_KEYS.to_string()));
        assert!(DEFAULT_KEYS.parse::<Shortcut>().is_ok());
        assert_eq!(valid_keys("Shift+Alt+KeyW"), Ok("Alt+Shift+KeyW".to_string()));       // written one way
        assert_eq!(valid_keys("Ctrl+Alt+F9"), Ok("Control+Alt+F9".to_string()));
        assert!("Control+Alt+F9".parse::<Shortcut>().is_ok() && "Alt+Shift+Super+Digit7".parse::<Shortcut>().is_ok());
        assert!(valid_keys("Control+KeyC").is_err());              // one modifier: clashes with ordinary shortcuts
        assert!(valid_keys("Shift+KeyA").is_err());                // that is just typing
        assert!(valid_keys("Control+Alt+KeyE").is_err());          // types a symbol on many keyboards
        assert!(valid_keys("Control+Shift+KeyT").is_err());        // browsers: reopen a tab
        assert!(valid_keys("Control+Shift+Escape").is_err());      // not a key we accept at all
        assert!(valid_keys("Shift+Super+Digit4").is_err());        // macOS screenshot
        assert!(valid_keys("Control+Alt+Shift").is_err());         // no key
        assert!(valid_keys("Control+Alt+Shift+KeyF+KeyG").is_err());
        assert!(valid_keys("Control+Alt+Shift+F0").is_err() && valid_keys("Control+Alt+Shift+F25").is_err());
        assert!(valid_keys("Control+Alt+Shift+Enter; rm").is_err());
        for k in TAKEN_KEYS {
            assert!(valid_keys(k).is_err(), "{k}");
        }
    }

    #[test]
    fn only_listed_pages_can_be_opened() {
        assert!(PAGES.contains(&"/deals") && PAGES.contains(&"/market"));
        assert!(!PAGES.contains(&"https://evil.example") && !PAGES.contains(&"/../etc") && !PAGES.contains(&"//evil.example"));
    }

    #[test]
    fn knows_a_newer_version() {
        assert!(newer("0.3.2", "0.3.1") && newer("0.4.0", "0.3.9") && newer("1.0", "0.9.9") && newer("0.3.10", "0.3.9"));
        assert!(!newer("0.3.1", "0.3.1") && !newer("0.3.0", "0.3.1") && !newer("junk", "0.3.1"));
    }

    #[test]
    fn manual_never_runs_by_itself() {
        assert!(!due("manual", 0, 1_000_000));
    }

    #[test]
    fn saved_looks_on_every_pass() {
        assert!(due("saved", 100, 100));
    }

    #[test]
    fn timed_schedules_wait_their_minutes() {
        assert!(!due("5", 1000, 1000 + 299));
        assert!(due("5", 1000, 1000 + 300));
        assert!(!due("10", 1000, 1000 + 599));
        assert!(due("1", 1000, 1060));
    }

    #[test]
    fn old_settings_keep_their_meaning() {
        let mut c = Config::default();
        assert_eq!(schedule_of(&c), "saved");
        c.paused = true;
        assert_eq!(schedule_of(&c), "manual");
        c.schedule = Some("10".into());
        assert_eq!(schedule_of(&c), "10");
        c.schedule = Some("every second".into());
        c.paused = false;
        assert_eq!(schedule_of(&c), "saved");
    }
}
